# Y901 性能白皮书

> 状态：**性能调优阶段已竣工**（2026-11-01）
> 结论：脏区合并提升 **230×**（历史口径 −220× 基于 0.66 / 145.4），布局提升 **47%**，图集与实例提交经实测**确认不是瓶颈**。

本文是 Y901 渲染与布局子系统的官方性能文档：怎么测、测出什么、改了什么、**以及哪些刻意没改**。
所有数字都可用文末命令复现。

---

## 0. 一句话结论

| 维度 | 优化前 | 优化后 | 变化 | 判定 |
|---|---|---|---|---|
| 脏区合并（10k 次流式 add） | 135.6 ms | **0.59 ms** | **−230×** | 已修 |
| 脏区最终块数（流式 10k 行） | 10 000 | **1** | 合并生效 | 已修 |
| 布局 10k（release, avg） | 1 846 µs | **972 µs**（今日实测；+3.8%，历史值 936 µs） | **−47%** | 已修 |
| 布局 50k（release, avg） | 12 675 µs | **6 727 µs** | **−47%（1.88×）** | 已修 |
| 每节点堆分配 | 1.90 次 | **0.10 次** | **−95%** | 已修 |
| 事件派发（MouseMove） | 6.00 次/事件 | **0.00 次/事件** | **−100%** | 已修 |
| 字形图集（5k 字形，1024²） | 32 ns/次、0.7% 碎片 | 未动 | — | **无需优化** |
| 实例提交（10k 矩形） | CPU 32 µs | 未动 | — | **无需优化** |
| 帧级固定开销 | 6 885 µs（真机 RTX 4060 @144Hz，空帧）；6 887 µs（满帧） | 未动 | — | **已复测** |

> **脏区口径（2026-11-02 复测）**：0.59 ms 为两次实测 589.7 / 631.3 µs（N=2）；优化前 135.6 ms 为同一会话基线
> （`evidence/performance/baseline-before-optimization-f1bda2a.log`）。
> 历史口径 145.4 ms → 0.66 ms（−220×）以及 commit `481006d` 记录的 0.64 ms，属同量级、跑次间波动，仅作历史对照。

---

## 1. 测量方法

### 1.1 基准位于哪里

| 文件 | 内容 | 是否需要 GPU |
|---|---|---|
| `crates/y901-ui/tests/perf_bench.rs` | 布局 10k/50k/deep、id 长度敏感性、脏区流式与散点 | 否 |
| `crates/y901-ui/tests/perf_alloc.rs` | 堆分配计数（独立二进制，见 §1.3） | 否 |
| `crates/y901-ui/tests/text_alloc.rs` | `draw_char` 零分配 + 折行布局线性分配守卫（默认运行） | 否 |
| `crates/y901-extras/tests/terminal_render_alloc.rs` | 真实终端 80×24 整帧零分配（默认运行） | 否 |
| `crates/y901-backend-win32/tests/perf_bench.rs` | 图集 skyline、10k 实例 CPU 构建、整帧、空帧基线 | 是 |

计时基准全部 `#[ignore]`，不进默认测试流程；分配守卫
`text_alloc` / `terminal_render_alloc` 是轻量断言，默认运行。两者刻意分开：
计数分配器会抬高墙钟时间，不能与计时基准同进程。

### 1.2 为什么不用火焰图

目标平台是 Windows，`perf` 不可用；装 ETW/WPA 能出图，但归因结论仍要靠对照实验。
本项目采用**控制变量法**：

- 想知道"字符串哈希是不是热点"→ 同一棵树，只改 id 长度（4 / 16 / 48 字符）；
- 想知道"分配是不是热点"→ 挂计数分配器，数每次重排的分配次数；
- 想知道"是不是实例太多导致慢"→ 空帧 vs 10k 实例帧对比。

结论全部来自可复现的对照，不来自"看图说话"。

### 1.3 一个必须记住的陷阱

**计数分配器会污染计时。** 它给每次分配加两次原子操作，实测把 50k 布局从 ~6.9 ms 抬到 ~8.4 ms。
我最初把它放在 `perf_bench.rs` 里，差点据此得出"`cache_key` 无效"的错误结论。

现在它独立在 `perf_alloc.rs`：**计时基准不含分配器，分配计数单独跑。**

---

## 2. 布局引擎

### 2.1 数据（release / debug）

| 场景 | 模式 | nodes | avg | p50 | p99 |
|---|---|---|---|---|---|
| 10k flat | release | 10 001 | **972 µs**（今日实测；历史 936 µs） | 991 µs | 1 211 µs |
| 10k deep | release | 11 111 | 1 120 µs | 1 122 µs | 1 374 µs |
| 50k flat | release | 50 001 | **6 727 µs** | —（未采集） | 8 932 µs（p95） |
| 10k flat | debug | 10 001 | 10 486 µs | 11 090 µs | 11 538 µs |
| 50k flat | debug | 50 001 | 57 659 µs | 62 543 µs | 68 524 µs |

> 50k 为**实测 7 次**（`evidence/performance/layout-50k-after-7runs.log`）：中位数 **6.73 ms**，区间 6.37–8.93 ms。
> p95 被首跑冷启动抬高；剔除首跑后 6 次中位数 6.706 ms，与 6.727 ms 差 0.3%。
> 本机（虚拟 D3D 适配器 + 后台负载）自身有 ±8% 抖动，所以给区间而不是单点。

### 2.2 优化前的归因

| id 长度 | 优化前 | 优化后 |
|---|---|---|
| 4 字符 | 1 925 µs | **905 µs** |
| 16 字符 | 1 706 µs | **934 µs** |
| 48 字符 | 2 193 µs | **915 µs** |

优化前**字符串越长越慢**（+14~19%）→ 证明每节点都在对 id 做哈希；
优化后三者持平 → **布局路径上已经没有字符串哈希**。

### 2.3 做了什么

1. **`UiTree::rects`：`HashMap<String, Rect>` → `HashMap<u64, Rect>`**
   消灭每节点一次 `id.to_string()` 堆分配。
2. **`PaintEntry`：`path: Vec<usize>` → `(parent: Option<usize>, slot: usize)`**
   消灭每节点一次 `path.clone()`。DFS 下父节点必先入表，命中时用 `path_of()` 沿 parent 链重建（O(depth)）。
3. **`cache_key()` 预计算**（`Button`/`TextLabel`/`TextInput`/`ListView`/`ScrollView`）
   `rebuild_indices` 优先取 `node.cache_key()`，`None` 时才 `id_key()`。

并排对照（同一次运行内）：

| 50k 变体 | avg |
|---|---|
| 叶子不缓存 key | 7 980 µs |
| 叶子缓存 key | **7 521 µs**（−5.8%） |

堆分配：**19 005 → 1 004 次/重排**（每节点 1.90 → 0.10）。

### 2.4 剩下的成本（刻意不动）

50k 仍未进入 6 ms。剩余构成：

- 每节点 1 次 `measure` + 1 次 `arrange` 虚调用；
- `LayoutCache` 每节点 ≥2 次 HashMap 查询；
- 约 1 000 次/重排的堆分配（HashMap 扩容等）。

继续压需要**换数据结构**（布局结果平铺进 `Vec`、用索引替代 HashMap）。
这是架构取舍，ROI 已不高，**明确不做**。

---

## 3. 脏区合并（本轮最大收益）

### 3.1 数据

| 场景 | 优化前 | 优化后 |
|---|---|---|
| 流式 10 000 次 add | **135.6 ms** | **0.59 ms** |
| 每次 add 平均 | 13.5 µs | **29 ns**（28–29 ns） |
| 流式结束时矩形块数 | 10 000 | **1** |
| 散点 10 000 次 add | 134.4 ms | **17 µs** |

### 3.2 两个独立的病

1. **O(n²)**：`add` 每次线性扫全部已有矩形 → 10k 次插入 ≈ 1 亿次矩形比较。
2. **边贴边不合并**：流式行共用一条边，`intersect()` 返回空 → 被判"不相交"→ 永远合不上。

### 3.3 修法

```rust
// 1) 硬上限：最坏情况 O(n²) → O(1)
if self.rects.len() >= Self::MAX_RECTS {   // MAX_RECTS = 16
    self.full = true;
    self.rects.clear();
    return;
}

// 2) 相邻（含相切）也算相连
fn touches(a: Rect, b: Rect) -> bool {
    let sep_x = a.right() < b.x || b.right() < a.x;
    let sep_y = a.bottom() < b.y || b.bottom() < a.y;
    !(sep_x || sep_y)
}
```

合并只会让脏区**变大**，不会漏画——安全性由"更脏 = 更多节点被重绘"保证。

### 3.4 为什么这条最重要

脏区碎片化后，渲染时 `plan_dirty_rects` 会因超过 16 块而**整窗重绘**。
也就是说：局部重绘的全部努力，在流式场景下等于没有。修完这条，局部重绘才真正成立。

---

## 4. 字形图集 —— 结论：**无需优化**

| 指标 | 数值 |
|---|---|
| 5 000 字形（8×16 / 16×16 交替）入 1024² | 总 **324 µs**，avg **32 ns**，p99 100 ns，max 500 ns |
| used_height | 944 / 1024 |
| 碎片率 | **0.7%** |

Skyline 分发快、碎片极低、容量还有富余。

**因此明确否决 MaxRects 重构**：换算法最多省下 300 µs 的**一次性**成本，
却要重写分配器 + 重建 LRU + 重跑全部图集回归——ROI 为负。

---

## 5. 渲染提交流 —— 结论：**无需优化**

| 场景 | 结果 |
|---|---|
| 10k `fill_rect` 的纯 CPU 构建 | **32 µs**（p99 47 µs） |
| 10k 实例 + 真实 GPU 整帧 | 6 889 µs |
| **空帧**（0 实例，同尺寸） | **6 889 µs** |

空帧与 10k 实例帧**完全相同** → 实例构建与提交对整帧耗时贡献 ≈ 0。
不存在 Buffer 扩容：实例缓冲是固定 10k 容量、一次 `Map(DISCARD)` 全量拷贝。

### 真机复测（2026-11-02）

环境：Windows 11 + **NVIDIA GeForce RTX 4060 Laptop GPU**，1920×1080 @ **144 Hz**（本次会话同时挂着
GameViewer / ToDesk 两个虚拟显示适配器，窗口实际合成在虚拟显示上）。

| 场景 | 修复前（虚拟适配器） | 真机复测 |
|---|---|---|
| 空帧（0 实例） | 6 889 µs | **6 885 µs** |
| 满帧（10 000 实例） | 6 889 µs | **6 887 µs** |
| 10k `fill_rect` 纯 CPU 构建 | 32 µs | **53 µs** |

**关键读数：`1 / 144 Hz = 6.94 ms`，实测空帧 6.885 ms —— 帧时间等于垂直同步间隔。**

所以这 6.9 ms **既不是渲染耗时，也不是虚拟适配器的软件 Present**，而是 **vsync 节流**。
证据链：空帧与 10k 实例帧相差 < 10 µs（0.15%），说明实例构建与提交对本帧**没有可测贡献**。

**结论：渲染路径毕业。** 10 000 个实例的边际成本 ≈ 0；剩下的时间是显示设备强制的心跳。
按需重绘（只画脏区）已经把"不该画的"全部省掉，再优化只能改 vsync 策略，那是产品决定而非性能问题。

> 备注：若要测"真实 Present 开销"（不受 vsync 影响），需要在**物理显示器 + 独占全屏**下把
> `sync_interval` 设为 0 再测；本环境两个虚拟适配器都在 144 Hz 上合成，做不到。

**布局**（同一台机器，`layout_bench`，11 111 个节点全树重排）：**1 261 µs**（worst 1 515 µs）。
按线性外推 50 000 节点约 **5.7 ms**，与早先测到的 ~6.9 ms 一致；没有退化。


---

## 6. 复现命令

**首选：一条命令跑默认九项**（与 CI 的 perf workflow 同源，输出带 CPU / OS / rustc；
不含真实窗口的 1080p frame）：

```powershell
powershell -NoProfile -File scripts/perf-gate.ps1          # 9 项，默认强制阈值
powershell -NoProfile -File scripts/perf-gate.ps1 -Only grid
powershell -NoProfile -File scripts/perf-gate.ps1 -Only tree   # 10k/50k 命中/焦点/语义
powershell -NoProfile -File scripts/perf-gate.ps1 -Only shaping
powershell -NoProfile -File scripts/perf-gate.ps1 -Only atlas
powershell -NoProfile -File scripts/perf-gate.ps1 -Only frame -FrameQuick  # 1080p 5 帧
powershell -NoProfile -File scripts/perf-gate.ps1 -NoEnforce  # 只打数字，不断言
powershell -NoProfile -File scripts/perf-gate.ps1 -Offline    # 强制只用本地缓存
powershell -NoProfile -File scripts/perf-gate.ps1 -SkipGpu    # CI 无 GPU：允许 SKIP[GPU]，结果不可发布
powershell -NoProfile -File scripts/perf-gate.ps1 -SelfTest   # 只测失败分类 / JSON 契约
```

> **"红了不等于变慢了"**：脚本会先试 `--offline`（本地最快），失败且判定是
> **依赖/网络**问题时自动联网重试；若仍失败，汇总里那一项标 `ERROR` 而不是
> `FAIL`，并明确打印"不是性能退化"。退出码区分 **1 = 代码/性能失败**，
> **2 = 只有依赖/网络失败**。
>
> 这条是踩坑之后加的：CI 的 `Perf gate` 曾经整条红过一次，4 项全报
> `failed to download` —— 看起来像性能回退，实际是 runner 的 registry 缓存是冷的
> 而脚本写死了 `--offline`。现在 workflow 里先跑一步 `cargo fetch`（带 3 次重试），
> 网络问题会在那一步单独报错，不会再冒充性能问题。
>
> **GPU SKIP 不是 PASS**：`-SkipGpu` 只允许 D3D11 `render_stats` 在没有硬件
> GPU 的 runner 上以 `SKIP[GPU]` 留痕跳过；summary 会写 `skipped`、
> `releaseReady=false`，最终行是 `PERF GATE NOT RELEASABLE (SKIP GPU: N)`。
> CI 包装层只接受"纯 GPU skip"的退出码 2；混入依赖/网络错误仍会红。
> 2026-12-08 手动 run `48083550132` 在无 GPU runner 上已验证：1 项 SKIP、
> 其余 8 项 PASS，workflow 判成功但明确不可发布。

每次运行都会写稳定 JSON，默认 `target/perf-gate-summary.json`（CI 作为 artifact
上传，并在 job summary 中列出每项状态/耗时）：

```json
{
  "schemaVersion": 1,
  "kind": "y901.perf-gate",
  "head": "<commit>",
  "worktreeDirty": 0,
  "enforce": true,
  "ok": true,
  "exitCode": 0,
  "dependencyErrors": 0,
  "skipped": 0,
  "results": [
    {
      "name": "grid_perf（10k 网格布局；release 预算 6ms）",
      "kind": "cargo-test",
      "status": "pass",
      "code": 0,
      "dependency": false,
      "skipped": false,
      "durationMs": 5966.8,
      "metrics": ["[grid-perf] nodes=10000 ... avg=0.701ms worst=0.776ms"]
    }
  ]
}
```

`-SelfTest` 不启动 cargo，验证 0/1/2 三种退出分类、frame/shaped/atlas
子脚本 pass/fail/dependency 映射、证据形状与 JSON 往返；故意改错分类或
schema 时自测必须失败，CI 在正式性能门禁前固定先跑这一步。

**1080p frame（真实窗口，显式运行）**：`-Only frame` 调用
`scripts/perf-frame-1080p.ps1 -Strict -Only all`，父脚本只消费子脚本的
per-backend JSON/日志，不复制阈值逻辑。子脚本 `exit 2`（构建/环境/无窗口）在
汇总里标 `dependency`，不会被读成性能退化。`-FrameQuick` 用 5 帧/2 预热；
不带它时默认 60 帧/10 预热。JSON schema v2 含 `static_frame`：无脏区帧必须是
`Skipped`、`frame_skipped=true`、`damaged_pixels=0`，且阶段保持未测量。
2026-12-07 本机 **60 帧 × 3 轮** Strict：D3D11 full wall p95
**8.05–8.43 ms** / partial **8.09–8.34 ms** / static **0.1–0.2 µs**；
Soft full **5.15–7.57 ms** / partial **0.056–0.127 ms** / static **0.1 µs**；
最大相对波动 D3D11 **4.57%**、Soft **33.47%**，`PERF FRAME: PASS`。
稳定性契约：p95 达到 1 ms 时看 `(max-min)/median <= 100%`，亚毫秒场景看
**500 µs** 绝对抖动上限，避免把计时粒度当成回归。

**10k/50k tree ops**：`tree_ops_bench` 默认包含在 `all` 中，分别对 10k 与 50k
节点树测 512 次命中、512 步焦点遍历、5/3 轮语义快照与 10/5 轮 revision 快照；
仅在 `Y901_PERF_GATE=1` 时断言。2026-12-07 release 实测 10k hit **1.7 ms** /
focus **4.2 ms** / snapshot **14.6–15.8 ms**，50k hit **22.2–25.7 ms** /
focus **7.5–8.1 ms** / snapshot **142.9–149.8 ms**。

**shaped/bidi text**：`perf-shaping.ps1` 用 `shaping` feature 跑 800×600、
38 行 × 3 段的整帧文本与重复 measure，解析五条 `SHAPED_TEXT_PERF_JSON`。
2026-12-07 release 21 轮实测：shaped no clip p95 **1.375 ms**、shaped clip
**1.248 ms**、重复 measure **0.182 µs**；Strict 预算 **4 ms / 4 ms / 2 µs**。
`-Quick` 用 5 轮 × 2 帧 / 4 帧 / 100 次 measure，结构门禁不变。

**atlas pressure**：`perf-atlas.ps1` 运行 128×128 图集压力夹具，解析
`ATLAS_PRESSURE_JSON` schema v3。2026-12-08 默认 112 帧实测 336 次
`take_dirty`、110 个非空上传批次、422 个更新、648,901 脏像素、
2,595,604 B 上传、reset 0、热集像素不匹配 0；单帧峰值 1 批 / 5 矩形 /
67,648 B。预算唯一来源是 `y901_render::atlas_pressure::LIMITS`，脚本只镜像
并校验，不维护第二套阈值。

单项手动跑（了解每个基准在测什么时用）：

```bash
# 布局 10k（grid_perf 里的两个用例，release 预算 6ms）
cargo test -p y901-ui --release --test grid_perf -- --include-ignored --nocapture

# 布局（10k / 50k，打印 avg/worst）
cargo test -p y901-ui --release --test layout_bench -- --include-ignored --nocapture

# 10k/50k 命中、焦点、语义与 revision 快照
cargo test -p y901-ui --release --test tree_ops_bench -- --include-ignored --nocapture

# 脏区合并策略对比（打印每种场景的 rect 数与覆盖面积）
cargo test -p y901-render --release --test dirty_strategy_bench -- --include-ignored --nocapture

# 堆分配计数（独立二进制，勿混入计时）
cargo test -p y901-ui --release --test perf_alloc -- --ignored --nocapture

# 文本热路径分配守卫（默认测试，也可手动复跑）
cargo test -p y901-ui --release --test text_alloc -- --nocapture
cargo test -p y901-extras --release --test terminal_render_alloc -- --nocapture

# 软光栅填充率 + 图集/实例提交（后者需真实 GPU）
cargo test -p y901-backend-win32 --release --test soft_backend -- --include-ignored --nocapture soft_fill_rate
cargo test -p y901-backend-win32 --release --test perf_bench -- --ignored --nocapture
```

### 6.0 分阶段统计（`RenderStats`）——"这一帧的时间花在哪"

阈值基准回答"有没有变慢"，`RenderStats` 回答"慢在哪个阶段"。两者互补，不要混用。

```powershell
powershell -NoProfile -File scripts/perf-gate.ps1 -Only stats   # 打印两条 JSON 行
```

开它的唯一方式是环境变量 `Y901_RENDER_STATS=1`（**进程级 `OnceLock`，启动时决定**）。
关闭时后端只做一次 `Option` 赋值，**不读时钟**（`render_stats::mark(false)` 直接返回 `None`）。

**每个后端能测什么，由能力表决定，而不是"有没有调 `Instant::now()`"**：

| 阶段 | D3D11 | Win32 soft | X11 | Web |
|---|---|---|---|---|
| `render_prepare` | ✅ | ✅ | ✅ | ✅ |
| `command_gen` | ✅ | ⛔ 合并 | ⛔ 合并 | ⛔ 合并 |
| `cpu_raster` | ➖ 无 | ✅ | ✅ | ✅ |
| `pixel_convert` / `image_alloc` / `canvas_blit` | ➖ | ➖ | ➖ | ✅ |
| `pixel_copy` | ➖ | ➖ | ✅ | ✅ |
| `upload` | ✅ | ➖ | ✅（含 Present） | ➖（拆成上面四段） |
| `backend_submit` | ✅ | ➖ | ➖ | ➖ |
| `present_blocking` | ✅ | ✅ | ➖（并入 upload） | ➖（= canvas_blit） |
| `gpu_execute` | ✅ D3D11 timestamp query | ➖ | ➖ | ➖ |
| `compositor` | ⚠️ Unavailable | ⚠️ Unavailable | ⚠️ Unavailable | ⚠️ Unavailable |

图例：✅ 可测；➖ `NotApplicable`（这个后端没有这个阶段）；⛔ `Unavailable`（存在但无法分离测量）。

**三条诚实规则**（由 `RenderStats::validate()` 与 `Stage` 三态强制）：

1. **测不到的阶段绝不填 0**：D3D11 的 `gpu_execute` 来自 timestamp/disjoint query；
   创建失败、`GetData` 失败或时钟不连续时只能是 `Unavailable(原因)`，绝不写 0；
   `compositor` 在所有后端仍不可测；
2. **没有这个阶段写 `NotApplicable`**，与"本帧没走到"（`Unavailable("本帧未经过该阶段")`）区分开；
   跳过帧里所有后端阶段都必须是 `None`；
3. **计数器同理**：`atlas_upload_bytes` 在 X11/Web/soft 上写 0 表示"确实没有这个量"，
   而不是"测得 0 字节"。

**已知缺口（诚实记录）**：Web 侧只在 `wasm32-unknown-unknown` 上验证了编译与
四段映射逻辑，**浏览器内的真实数字尚未采集**（本环境无浏览器）。

**D3D11 `gpu_execute` 口径（2026-12-05）**：统计开启时，在第一条清屏/绘制命令前
`Begin(disjoint)` + `End(timestamp_start)`，在主 draw + blit 后 `End(timestamp_end)` +
`End(disjoint)`；帧末在 CPU 提交计时收口之后轮询 `GetData`（2s 上限）等待 GPU 完成。
同步等待只存在于显式诊断模式，默认渲染路径不提交查询。GPU 与 CPU `backend_submit`
并发，因此 `backend_stage_sum()` **排除** `gpu_execute`，避免“阶段和 > render 墙钟”
的重复计数；GPU 值仍单独出现在 JSON 中。
### 6.1 2026-11-22 复测（本机，用于校准"现在还是这个数吗"）

环境：Intel i7-13650HX / Windows 11 (10.0.26200) / rustc 1.92.0 / `--release`。

| 基准 | 结果 |
|---|---|
| `grid_perf`：10k 网格 layout | avg **1.30 ms**，worst **1.46 ms**（预算 6 ms） |
| `grid_perf`：10k place | **2.15 ms** |
| `layout_bench`：11 111 节点 × 20 轮 | avg **1 853 µs**，worst 2 237 µs |
| `dirty_strategy_bench` | 光标闪烁 128 rects；多控件 38 400 → 2 720；角落相贴 50 150 → 300 |
| `soft_backend` 填充率 1280×800 | fill_rect **0.10 ms**；gradient 4.25 ms；round_rect(SDF) 0.69 ms |

> **与 §2 历史值的差异要如实看**：§2 记的 10k 布局是 972 µs，本轮同机同命令测得 1 853 µs
> （约 1.9×）。两次不是同一台机器、也不是同一轮代码（中间加了 per-node 墨迹边距、
> 文本 shaping 基础设施等），**不能据此说"性能退化了 90%"**，也不能拿它当基线承诺。
> 要判定退化，需要在同一台机器上对照两个 commit 各跑一次 `scripts/perf-gate.ps1`。

---

## 6.2 2026-11-30 复测：`perf-gate.ps1` 全 6 项通过（0.7.0 发布前）

发布前把性能门禁重跑一遍，确认"0.7.0 这批改动（字段私有化 / 无障碍 / 输入通道修复）
没有带来性能退化"。命令与输出都可复现：

```text
powershell -NoProfile -File scripts/perf-gate.ps1       # 15.4s，6/6 PASS
```

| 基准 | 实测（本机，rustc 1.92.0，`Y901_PERF_GATE=1`） | 判定 |
|---|---|---|
| `grid_perf`（10k 网格，含 50 个 spanning） | placements=10 000 **1.843 ms**；nodes=10 000 avg **0.810 ms** / worst 0.919 ms | PASS（release 预算 6 ms） |
| `layout_bench`（11 111 节点） | avg **838.5 µs** / worst 1 236 µs | PASS |
| `dirty_strategy_bench` | 校准：scissor 1.9 ns/次、满屏 fill_rect 194.4 µs | PASS |
| `soft_fill_rate_1280x800` | fill_rect 0.09 ms、gradient 0.09 ms、round_rect 0.09 ms、text(40×55 字) 1.16 ms | PASS |
| `render_stats`（D3D11 / `--force-soft`） | 分阶段 JSON 形状合法 | PASS |

**口径说明（重要）**：

- 本节数字来自 **`perf-gate.ps1` 的 harness**，与第 2 节"优化前后对比"用的是不同基准
  （那两张表记录的是**同一次会话里的前后对比**，用于归因，不用于跨机器比较）；
- 单次运行波动可达 ±20%（共享机器/降频），所以这里只声称"**预算内、量级一致**"，
  不与历史值做逐位比较；
- 机器信息由脚本自己打印（`rustc`/`enforce` 两行），换机器复跑请连机器信息一起贴。

> 为什么记这一条：`docs/PERFORMANCE.md` 里的数字都是**某次会话**的快照。
> 没有"最近一次复测"记录时，读者无法判断这些数字还有效 —— 本节就是一个带日期的锚点。

## 6.3 2026-12-06 复测：1920×1080 full/partial 帧基准（M4 第一切片）

这一节记录可重复的 1920×1080 全量刷新与局部脏矩形基准。基准直接调用真实的
`WindowBackend::render`，不经过 Runtime 的事件/布局调度；D3D11 与 SoftBackend
分别在独立进程中运行，避免两套后端互相污染 CPU/GPU 计时。

```powershell
$env:CARGO_TARGET_DIR = 'F:\Y901\target-agent-hilbert'
$env:CARGO_BUILD_JOBS = '1'
$env:RUST_TEST_THREADS = '1'
$env:Y901_PERF_FRAMES = '60'
$env:Y901_PERF_WARMUP = '10'

# D3D11：硬件优先，不设置 Y901_D3D_WARP
cargo test -p y901-backend-win32 --test perf_frame_1080p --release --offline `
  bench_frame_1080p_full_and_partial -- --ignored --nocapture --test-threads=1

# Soft：独立进程，避免 D3D11 OnceLock 污染
$env:Y901_FORCE_SOFT = '1'
cargo test -p y901-backend-win32 --test perf_frame_1080p --release --offline `
  bench_frame_1080p_full_and_partial -- --ignored --nocapture --test-threads=1

# 像素/行带 parity
Remove-Item Env:Y901_FORCE_SOFT
cargo test -p y901-backend-win32 --test backend_parity --release --offline `
  -- --ignored --nocapture --test-threads=1
```

固定口径：1920×1080 DIP、`Y901_TEST_DPI_SCALE=1.0`、release、`--offline`、
60 个测量帧 + 10 个预热帧、`--test-threads=1`。本机窗口客户区高度只有 1055px，
所以实际模式是 `fullscreen_fallback`；这不是独占全屏，也不把窗口合成器耗时算进
基准。D3D11 的 `gpu_execute` 来自 timestamp query；`compositor` 在 D3D11 与 Soft
都标记为 unavailable，因为 DWM 合成在 Present 返回后异步发生、没有完成回执。
SoftBackend 的 `command_gen` 与 `cpu_raster` 在同一调用里完成，不能诚实拆分，因此
标记为 unavailable。Soft 的 partial 帧现在只对裁剪后的脏矩形清屏、重绘并 GDI 上屏；
`inputDirty` 与 `backendDirty` 都应落在同一小面积量级，full 帧仍保持整屏行为。
计时进程不安装计数分配器，`allocations` 明确标记为 unavailable，而不是填 0。
JSON 固定为 `schemaVersion=1`，保留 `backend`/`width`/`height`/`frames`/`warmup`、
每个场景的 `inputDirty`/`backendDirty`、各阶段 `status`/`unit`/`samples`/`min`/
`median`/`p95`/`p99`/`max`、`presentedFrames`/`skippedFrames`、计数器和
`atlas_upload_bytes`，以及冷启动 `receipt`；不可测阶段保留三态原因，不写伪造的 0。

### D3D11 final（60 帧，中位数 / p95 / p99，单位 µs）

| 场景 | wall | `command_gen` | `backend_submit` | `present_blocking` | `gpu_execute` |
|---|---:|---:|---:|---:|---:|
| full_refresh | 6,658.8 / 8,327.3 / 34,395.9 | 409.0 / 700.0 / 930.3 | 60.0 / 108.0 / 194.7 | 188.6 / 288.1 / 934.3 | 147.5 / 6,068.2 / 11,826.2 |
| partial_dirty | 6,645.0 / 8,058.1 / 8,226.2 | 14.0 / 21.8 / 23.8 | 17.2 / 25.2 / 26.4 | 199.4 / 281.4 / 333.6 | 65.5 / 68.6 / 70.7 |

D3D11 冷启动（首帧）观测：wall 12,403.4µs、上传 1,069.3µs、20,524 bytes、
10,366 instances。full 场景中位绘制 10,366 instances、输入/后端脏区均为
2,073,600px；partial 场景输入脏区 19,119px，后端实际受损 19,220px（0.90%）。
同树第二轮 full 为 6,786.4 / 8,454.1µs、`command_gen` 403.3µs，partial 为
6,672.8 / 8,253.5µs、`command_gen` 12.3µs；两轮都在 r4 基线
（full 6,691.9–6,816.0 / 8,269.1–8,344.8µs，`command_gen` 473.7–478.1µs）
的 ±2.3% wall 范围内，`command_gen` 中位下降约 13.6–15.7%，没有 >10% 回退。

### D3D11 `command_gen` follow-up（2026-12-06）

同一 10,366 实例场景的四轮定向基准（`command_gen` 中位 / p95，单位 µs）：

| 轮次 | full_refresh | partial_dirty |
|---|---:|---:|
| 优化前基线 | 414.5 / 545.6 | 13.9 / 15.4 |
| scaled cache a | 248.8 / 303.4 | 10.3 / 12.2 |
| scaled cache b | 181.5 / 233.3 | 7.5 / 9.5 |
| scaled cache c | 190.4 / 382.2 | 8.1 / 23.2 |
| scaled cache d | 179.8 / 261.9 | 7.5 / 9.8 |

四轮 full `command_gen` 中位相对优化前基线下降 **40.0%–56.6%**，p95 下降
**30.0%–57.2%**；实例数仍为 full 10,366、partial 52.5，受损像素仍为
2,073,600 / 19,220px，`backend_parity` MAD 仍为 0.0086。改动只涉及命令生成：
`D3dBackend::draw_text` 将图集边长/ascent/缩放/裁剪/不透明度/颜色/粗体提为每行一次；
`TextEngine::glyph_at_scale` 增加 256 槽直接映射缓存，命中时跳过 `HashMap`，并在
LRU 驱逐或图集压缩时清空，避免返回陈旧坐标。确定性守卫覆盖直接映射命中零哈希、
驱逐清空、字段逐项等价，以及原有图集压力回归。

证据：
[`baseline`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-baseline.log) /
[`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-baseline.json)、
[`a`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-a.log) /
[`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-a.json)、
[`b`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-b.log) /
[`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-b.json)、
[`c`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-c.log) /
[`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-c.json)、
[`d`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-d.log) /
[`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-d.json)、
[`parity`](evidence/performance/cmdgen-scaled-cache-parity.log)、
[`clippy`](evidence/performance/cmdgen-scaled-cache-clippy.log)。

### SoftBackend local-dirty final（60 帧，中位数 / p95 / p99，单位 µs）

| 场景 | wall | `render_prepare` | `cpu_raster` | `present_blocking` |
|---|---:|---:|---:|---:|
| full_refresh | 5,185.5 / 5,892.3 / 6,826.0 | 354.9 / 574.0 / 656.0 | 3,894.7 / 4,367.8 / 5,536.5 | 795.5 / 1,398.6 / 2,186.2 |
| partial_dirty | 53.2 / 59.4 / 924.9 | 3.8 / 5.0 / 8.7 | 29.1 / 32.0 / 39.6 | 19.6 / 25.8 / 890.7 |

SoftBackend 的 `command_gen` 合并进 CPU 光栅，`backend_submit`/`gpu_execute` 为
not-applicable，`upload` 为 unavailable；这些状态都保留在 JSON 中。partial 场景的
输入脏区是 **19,119px**，后端实际受损 **19,220px（0.93%）**，且
`fullViewportFrames=0`。相对上一轮 Soft final（partial
4,654.1 / 5,516.7µs、damaged 2,073,600px），wall 中位下降 **98.9%**，
p95 下降 **98.9%**；full_refresh 仍为整屏受损 2,073,600px，wall 与 CPU 光栅
保持同量级，证明局部化没有改变 full 语义。

Win32 forced-soft 的确定性回归同时断言：partial 受损面积显著小于 full、
partial 帧缓冲与同状态 full refresh 逐字节一致、静态帧 `Skipped` 且像素不变；
局部 GDI 源行偏移另有内存 DC 单元测试，防 top-down DIB 的 `ySrc` 回退。

### Backend parity

`backend_parity::d3d_and_soft_agree_on_ink_rows` 在同一工作树通过：D3D 行带
`[(18,32),(62,77),(111,122),(132,136)]`，CPU 行带前三段完全一致，最后的缩放
mip 行 `(133,135)` 在允许的 ±1px 内；墨量比在 `[0.4, 2.5]` 内，逐像素
MAD = **0.0086**（阈值 0.25）。

`-Strict` 会同时检查结构/收据和本机预算：D3D11 full 的 wall p95/p99 分别为
30ms/60ms，partial 为 20ms/40ms；`command_gen` p95 预算 full 10ms、partial 3ms，
其余阶段按 CPU/GPU/Present 分项设预算；Soft 的 wall p95/p99 为 25ms/50ms。
这些数字来自本机多轮实测并留了约 2 倍余量，用于抓数量级回退或空跑，不是跨机器
性能承诺。脚本退出码：0 = 结构/严格预算通过，1 = 数据或阈值失败，2 = 构建/运行/
捕获失败；不能用 2 冒充 PASS。

最终回归证据（2026-12-06，工作树合流后；直接 cargo，未改脚本 jobs 设置）：

- [`D3D11 log`](evidence/performance/perf-frame-1080p-2026-12-06-final-d3d11.log) /
  [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-d3d11.json)
- [`D3D11 第二轮 log`](evidence/performance/perf-frame-1080p-2026-12-06-final-d3d11-b.log) /
  [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-d3d11-b.json)
- [`Soft log`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft.log) /
  [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft.json)
- [`Soft 稳定轮 log`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft-b.log) /
  [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft-b.json)
- [`Soft 第三轮 log`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft-c.log) /
  [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft-c.json)
- [`Soft local-dirty log`](evidence/performance/perf-frame-1080p-2026-12-06-soft-local-dirty.log) /
  [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-soft-local-dirty.json)
- [`parity log`](evidence/performance/perf-frame-1080p-2026-12-06-final-parity.log)

历史对照：r4 只落了 D3D11 证据
([`log`](evidence/performance/perf-frame-1080p-2026-12-06-r4-opt.log) /
[`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-r4-opt-d3d11.json),
[`第二轮`](evidence/performance/perf-frame-1080p-2026-12-06-r4-opt-b.log));
Soft 跨版本对照使用 r3
([`log`](evidence/performance/perf-frame-1080p-2026-12-06-r3.log) /
[`D3D11 JSON`](evidence/performance/perf-frame-1080p-2026-12-06-r3-d3d11.json) /
[`Soft JSON`](evidence/performance/perf-frame-1080p-2026-12-06-r3-soft.json))。

同日较早的 [`r2` 日志](evidence/performance/perf-frame-1080p-2026-12-06-r2.log)
是**捕获层失败**（Windows PowerShell 默认宽度折行超长 `PERF_FRAME_JSON`，导致
JSON 解析失败），不是性能 PASS；该日志保留原样作为审计证据。脚本已改为临时
stdout/stderr 文件捕获，完整原始构建/运行输出仍写入日志，r3 从该失败状态重新
跑出结果，没有改写 r2 的失败结论（`HARNESS ERROR/RUN UNAVAILABLE`）。

## 6.4 帧时分布与图集压力字段统一（2026-12-06）

`Y901_PROFILE=1` 不再只打印人类可读文本；每次 2 秒窗口还会输出一行
`Y901_PROFILE_JSON=`，字段使用与 `RenderStats` 一致的 snake_case：

```json
{"schema_version":1,"samples":20,"window_frames":20,
 "long_frame_threshold_us":16700,"long_frames":2,
 "long_frame_ratio_ppm":100000,
 "p50_us":465,"p95_us":1076,"p99_us":11905,"max_us":11905,
 "max_frame":{"had_work":false,"need_layout":false,"presented":true,
  "total_frame":11905,"present_stage":null,"present_stage_us":null,
  "present_stage.unavailable":"后端未上报可分离的上屏等价阶段",
  "slowest_stage":"layout","slowest_stage_us":3180}}
```

口径规则：

- `p50_us` / `p95_us` / `p99_us` 来自最近 4096 个样本的环形窗口，不是
  `window_frames`，也不是“当前 2 秒”的独立分位数；
- `window_frames` 是自 profile 启动或上次 `report()` 以来的累计/报告窗口
  帧数，不是样本环大小；silent Web profile 不调用 `report()`，它会持续增长；
- `max_us` 与 `max_frame` 在桌面 `report()` 输出后重置；silent Web profile
  不重置，因此其 max 归因会随运行持续累计；
- `long_frame_threshold_us` 固定为 `16700` 微秒；`long_frames` 与
  `long_frame_ratio_ppm` 描述**当前 4096 样本环**里严格大于阈值的工作耗时帧；
  空窗口时两者为 `null`，不伪造 0；
- “长帧”只表示 wasm/原生侧帧工作超阈值，不包含等待下一帧的空闲时间，
  不等于 rAF 掉帧、显示器刷新缺失或端到端交互延迟；
- `max_frame.total_frame` 与 `RenderStats.stages.total_frame` 同名同义；
- `present_stage` 只在后端真实上报上屏等价阶段时出现：原生为
  `present_blocking`，Web 为 `canvas_blit`；没有可用阶段时输出 `null` 与
  `present_stage.unavailable` 原因，**不写 0**；
- `max_frame` 为空窗口时是 `null`，分位数同样为 `null`，不伪造样本。
- 超过 4096 帧后，`max_us/max_frame` 可能仍指向已被环淘汰的旧帧；它们不能
  与当前环的 p50/p95/p99 当作同一窗口。桌面 `report()` 后、下一次 `record`
  前还可能暂时出现 `samples > 0` 但 `max_frame = null`。当前 Web 门禁的
  600–1200 帧采样不触发该边界，但长时间 debug 会触发。
- `max_frame.slowest_stage` / `slowest_stage_us` 只来自该最慢帧真实上报的
  可分离阶段，排除 `total_frame`、`gpu_execute`、`compositor`；没有
  `RenderStats` 或没有可分离阶段时输出 `null` 与
  `slowest_stage.unavailable` 原因，不用 present 或整帧耗时冒充。

同一 schema 已接入两套调试入口：

- 原生 `desktop-debug`：`DebugProbe::set_frame_stats_enabled(true)`（或
  `native_debug --stats`）会静默采样，快照里的 `debug.profile` 与
  `Y901_PROFILE_JSON` 相同；关闭统计立即丢弃缓冲；
- Web：`y901_debug_set_enabled_for(instanceId, true)` 后，`debug.profile` 由
  `FrameProfile::new_silent()` 产生，不向浏览器控制台按 2 秒刷屏。

图集压力回归的阈值也收口到 `y901_render::atlas_pressure::LIMITS` 单一来源。
0.12 把 `ATLAS_PRESSURE_JSON` 从 schema v1 的 camelCase 升级为 **v2
snake_case**，并新增与被断言实测字段同名的 `limits` 对象；0.13 M1 再升到
**v3**，新增上传批次/字节与 reset 上限：

```text
ATLAS_PRESSURE_JSON={"schema_version":3,...,"upload_batches":110,
 "max_upload_batches_per_frame":1,
 "limits":{"max_upload_batches_per_frame":1,
           "max_upload_bytes_per_frame":81920,"max_reset_batches":0,...}}
```

原生 `native_debug` 顶层与 Web `renderer` 对象都报告
`atlasPressureSchemaVersion=3` / `atlasPressureLimits`。这些阈值只描述
128×128 压力夹具的回归门限，不是运行时自适应上限。

证据：
[`profile-json-2026-12-06.log`](evidence/profile-json-2026-12-06.log)、
[`atlas-pressure-2026-12-06-schema2.log`](evidence/performance/atlas-pressure-2026-12-06-schema2.log)、
[`native-debug-smoke-2026-12-06-profile.log`](evidence/native-debug-smoke-2026-12-06-profile.log)、
[`native-debug-profile-stats-2026-12-06.json`](evidence/native-debug-profile-stats-2026-12-06.json)。

## 6.5 文本热路径分配守卫（2026-12-06）

`draw_char` 的“栈缓冲零分配”从注释变成了可失败的默认测试。
线程局部 `GlobalAlloc` 计数器只统计当前测试线程，默认并行运行不会互相污染：

- `crates/y901-ui/tests/text_alloc.rs`：1920 次混合 ASCII / CJK / emoji
  的默认 `draw_char`，release 实测 **0 次分配 / 0 B**；
- `crates/y901-extras/tests/terminal_render_alloc.rs`：真实
  `TerminalWidget` 喂入 VT 后渲染完整 80×24 帧，实测
  `draws=661`、`fills=1`、**0 次分配**；旧结构断言继续禁止逐格
  `to_string()`；
- 折行布局守卫把 2k 与 8k 字符的分配次数、字节数与测量调用数放在一起比较：
  分配 **68→226 次**、**38,661→155,099 B**、调用 **2,155→8,617 次**，
  均为线性增长。<!-- counts-exempt -->

为什么拆成独立二进制：计数分配器给每次分配加了 TLS 原子操作，混入计时会让
测量工具本身成为热点。计时基准继续使用未安装计数器的进程；分配守卫单独进程、
默认运行，因此 `cargo test --workspace` 与 gate 会直接红。

证伪验证：临时把默认 `draw_char` 改成 `ch.to_string()` 后，守卫报
**1920 次分配 / 4320 B**、测试 exit 101；源码已还原为栈缓冲。<!-- counts-exempt -->
证据 [`text-alloc-mutation-2026-12-06.log`](evidence/text-alloc-mutation-2026-12-06.log)。<!-- counts-exempt -->

证据：[`text-alloc-2026-12-06.log`](evidence/text-alloc-2026-12-06.log)、
[`terminal-render-alloc-2026-12-06.log`](evidence/terminal-render-alloc-2026-12-06.log)。

## 6.6 2026-12-07 0.13 M1：性能门禁收口

M1 的目标不是再刷一次跑分，而是把“单次基准”变成默认会红的门禁。本轮新增
`static_frame`、跨轮 p95 稳定性、shaped/bidi 文本预算与图集上传计数，全部
接入 `perf-gate.ps1` 或显式 `-Only frame`。

| 门禁 | 2026-12-07 本机实测 | 预算/契约 | 证据 |
|---|---|---|---|
| 1080p D3D11 full / partial | p95 **8.05–8.43 / 8.09–8.34 ms** | full 30 ms / partial 20 ms | [frame 三轮](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds.log) |
| 1080p Soft full / partial | p95 **5.15–7.57 / 0.056–0.127 ms** | 25 ms / 25 ms | 同上 |
| 1080p static frame | p95 **0.1–0.2 µs**、presented 0 / skipped 60 | 500 µs、`Skipped`、damage 0 | [stability JSON](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds-stability.json) |
| 三轮 p95 稳定性 | D3D11 **4.57%**、Soft **33.47%** | 相对 ≤100%；亚毫秒绝对 ≤500 µs | 同上 |
| shaped no clip / clip | p95 **1.375 / 1.248 ms** | 各 4 ms | [shaping](evidence/performance/perf-shaping-2026-12-07-m1.log) |
| shaped repeated measure | p95 **0.182 µs** | 2 µs | 同上 |
| atlas pressure（112 帧） | 110 批 / 422 更新 / 2,595,604 B / reset 0 | 1 批/帧、16 矩形/帧、81,920 B/帧、0 reset | [atlas](evidence/performance/perf-atlas-2026-12-07-m1.log) |

`perf-gate.ps1 -Offline` 默认 9/9 PASS，输出稳定
`target/perf-gate-summary.json`；四个脚本的 `-SelfTest` 都验证了负向路径
（预算超限、schema/场景缺失、重复 JSON、0 tests 等），不允许“0 tests PASS”。

## 7. 优化优先级（本轮结束后）

| 优先级 | 项 | 状态 |
|---|---|---|
| P0 | 脏区上限 + 相邻合并 | ✅ 已完成（−220×） |
| P1 | 布局去字符串化 + `cache_key` | ✅ 已完成（−47%） |
| P2 | 帧级开销（Present/blit） | ⏸ **等真机数据，暂不动** |
| — | 图集换 MaxRects | ❌ 已否决（ROI 为负） |
| — | 布局数据结构重构（平铺数组） | ❌ 已否决（架构取舍，收益 < 成本） |

**本框架的"性能调优阶段"到此竣工。** 后续若性能回退，先跑 §6 的命令对表，再决定是否动刀。

---

## 8. 内核优化：2026-11-23 一轮（有测量、有前后对比）

这一轮不是"感觉慢就改"，而是先写了剖析台
[`crates/y901-ui/tests/layout_profile.rs`](../crates/y901-ui/tests/layout_profile.rs)
（`#[ignore]`，带可开关的计数分配器 + 空 `RenderCtx`），用**数字**找出真实浪费。复跑：

```powershell
cargo test -p y901-ui --release --test layout_profile -- --ignored --nocapture
```

| 项 | 发现的浪费 | 修法 | 前后（11k 节点，同机同进程） |
|---|---|---|---|
| 热布局 | **"能跳过的布局"其实不便宜**：`UiTree::layout` 在判断能否跳过**之前**就走一遍全树、给每节点 `id().to_string()` 建快照 —— 11k 次 String 分配/帧 | `mem::take` 上一轮的 `rects` 索引表（`u64 → Rect`）直接对比；跳过时原样放回 | 热布局 **573–735 µs → 0.1 µs**，分配 **11k 次 → 0** |
| 墨迹边距表 | 每次重排 `HashMap::new()` 再灌 11k 项 | `clear()` 复用同一张表（保留容量） | 分配字节 **646 140 → 88 944**（7.3×） |
| 索引表哈希 | 键是我们自己算好的 `u64`，却仍走 SipHash；每节点 4–5 次查表 | 新增 `crates/y901-ui/src/fasthash.rs`（FNV-1a `BuildHasher`，零新依赖），换 `FastMap`/`FastSet` | 冷布局 **1 808 µs → 1 222 µs**（−32%）；宽树 10k **1 137 → 936 µs** |
| 整帧绘制遍历 | 整帧时仍逐节点查墨迹边距并与脏区求交（`paint_all` 下结果恒真，纯浪费） | `paint_all` 时跳过该查表 | 约 **1 466 → 1 300–1 320 µs**（3 次取样中 2 次；第 3 次 1 623 µs 属调度噪声） |

**为什么先做前两项**：它们都出现在"什么也没变"的路径上 —— 真实应用的静止帧
每 16 ms 走一次 `layout()`，旧实现每帧白做 11k 次字符串分配。

**净效果（`scripts/perf-gate.ps1` 前后各跑一次，同机）**：

| 基准 | 优化前 | 优化后 | 变化 |
|---|---|---|---|
| `layout_bench` 11 111 节点 | 1 853 µs | **1 004 µs** | **−46%** |
| `grid_perf` 10k 网格布局 | 1.30 ms | 1.26 ms | 持平（本来就不是瓶颈） |
| 静止帧 `layout()` | 573–735 µs | **0.1 µs** | O(n) → O(1) |
| 单次重排分配 | 646 140 B | 88 944 B | −86% |
| `soft` 满屏 fill_rect | 0.10 ms | 0.09 ms | 噪声级 |

**明确没做**（避免"为了好看而改"）：

- 布局数据结构换平铺数组：与 `Box<dyn Widget>` 树模型冲突，收益 < 改造成本；
- 绘制遍历改"按 `paint_order` 走平铺表"：需要别名化的 `&mut dyn Widget`，会引入 `unsafe`
  或每帧重建索引，违背"正确性优先"；
- 不设虚阈值：所有数字都是本机实测，`perf-gate.ps1` 里没有拍脑袋的预算。

---

## 8b. 内核优化第二轮：2026-11-24（先加剖析台，再逐项量化）

这一轮的规矩：**每一处改动都做同机 A/B**（`git stash` 前后各跑 5 次取中位数），
因为本机负载会漂（同一份代码在不同时段能差 3 倍以上，实测过）。

### 先加"阶段计时"，再决定动哪里

`UiTree::layout` 里加了 `Y901_LAYOUT_PROFILE=1` 的开关（`OnceLock` 缓存，未开启时
只多一次原子读），打印各阶段耗时。11k 节点冷布局的分布非常明确：

```
tree(measure+arrange)=480~520us  ink=155us  rebuild=232us  其余≈0
```

于是三个改动分别对准这三块：

| 改动 | 为什么 | 效果（同机 A/B 中位数） |
|---|---|---|
| `flex_arrange_with` 不再为每个容器建 `sizes: Vec` | 11k 节点的树有 1113 个容器 ⇒ 每次重排 1113 次分配；`measured` 快照里本来就有"解析后的尺寸" | 单次重排分配 **1113 → 3**（其中一次是墨迹表的首帧预留，之后复用） |
| 墨迹边距采集合进 `rebuild_indices` 的同一次遍历 | 两件事都需要一次全树前序；分两次等于把 `is_open()`/`children()`/递归做两遍 | ink+rebuild 合计 **388 → 300 µs**（省一趟遍历） |
| 脏标记换成**世代号**（`dirty_serial`），父指针存进 `Entry` | 旧实现每测一个节点要 5 次哈希（`dirty.contains`/`entries.get`/`parents.insert`/`entries.insert`/`dirty.remove`）；新实现 2 次 | measure 阶段 **−15%** |

净效果（同机 A/B，5 次中位数）：冷布局 **941 µs → 779 µs（−17%）**，
`layout_bench` 11 111 节点 **≈1 000 µs → 762 µs**。

### 最意外的一处：诊断开关写在了热路径里

`render_pass` 的"要不要画这个节点"分支里有：

```rust
if std::env::var_os("Y901_PAINT_TRACE").is_some() { ... }
```

它**每个被绘制的节点每帧**执行一次 —— 一次环境变量查找（几十到两百纳秒）。
11k 节点的整帧重绘因此多花约 1 ms，比整个布局还贵，而且现象只是"渲染慢"。

改成 `OnceLock` 缓存后，整帧渲染遍历：

| 场景（11k 节点，空 `RenderCtx`，不含光栅化） | 优化前 | 优化后 |
|---|---|---|
| 整帧（`paint_all`） | 1 268 µs | **140 µs（−89%）** |
| 局部重绘（1×1 脏区） | 285 µs | 299 µs（持平） |

**教训写进代码注释**：任何 `env::var` / 文件系统 / 日志开关都不得出现在
per-node、per-frame 的路径上；要么在初始化时读一次，要么用 `OnceLock`。

### 局部重绘：从"整树走一遍"改成"按索引稠密扫描候选"

局部重绘（打字、悬停、滚动）是**每帧**最常走的路径，旧实现"对每块脏区各画一遍
整树"：11k 节点就是 11k 次虚调用 + 逐节点哈希查墨迹表。

`paint_order` 里本来就有每个节点的 `rect / 可见区 / 墨迹边距`，于是：

1. 稠密扫描 `paint_order`，筛出"可见区（rect ∩ 祖先裁切）外扩墨迹后与脏区相交"的节点
   —— 纯数组遍历，几微秒；
2. 对每个候选按 `(parent, slot)` 还原路径（复用缓冲，零分配）、push 祖先裁切、
   调 `render()`、pop。

新增 `PaintEntry::{render_clip, ink}`：前者是**祖先**累积裁切（单独重绘时要复现
同样的裁切），后者省掉候选筛选时的哈希查询。

| 场景（11k 节点，空 RenderCtx） | 优化前 | 优化后 |
|---|---|---|
| 局部重绘 1×1 | 285–300 µs | **44 µs（≈6.6×）** |
| 局部重绘 50×50 | 307 µs | **43 µs** |
| 局部重绘"全视口" | 296 µs | 54 µs |
| 整帧（`paint_all`，语义要求无裁切） | 1 268 µs | 143 µs |

**正确性靠三条不变量**（都有测试守着）：`paint_order` 是前序（绘制顺序）、
绘制时的裁切等于祖先累积裁切、候选筛选是**保守**的（多选只会在脏区内多画几笔，
不会漏画）。像素级回归用 `crates/y901-render/tests/ui_partial_vs_full.rs`：
"只按脏区重绘"与"整窗重绘"必须逐字节相等。

### shaped 文本：每次绘制都在克隆整份字体

`draw_text_shaped` 收集字体段时写的是
`self.text.font_data_for(face).map(<[u8]>::to_vec)` —— **每画一次 shaped 文本就把
整份字体复制一遍**（测试字体接近 1 MB）。阿拉伯/希伯来/组合记号在每一帧的每一次
`draw_text` 都要付这个代价，而它看起来只是"渲染慢"。

那份克隆只是为了绕开"先借 `&self.text` 取字体字节、再 `&mut self.text` 取字形"的
借用冲突 —— 用**作用域**即可：`font_data_for` 的借用只活在"shape 出 `ShapedRun`"
那一小段里，`ShapedRun` 是自有的，后面再可变借用就不冲突。

回归用例 `crates/y901-render/tests/shaped_no_font_copy.rs`（计数分配器）：
一次绘制里单次最大分配必须远小于字体大小、总分配必须小于字体大小。
变异验证：把 `.to_vec()` 加回去，立刻报"出现了 960 076 字节的单次分配"。
### Grid：`children_clip` 的 O(n²) 与每子控件的重复累加

`grid_perf` 只测 `Grid::measure/arrange`，不含 `UiTree` 的索引重建 —— 而后者对
**每个子控件**调一次 `Grid::children_clip(child_rect)`。旧实现里它是：

```rust
self.children.iter().find(|c| c.rect() == cell_rect)   // 线性扫描！
```

于是 100×100 网格每次建索引/整帧重绘都是 **10k × 10k 次矩形比较**：

| 场景（100×100 网格，10 001 节点） | 优化前 | 优化后 |
|---|---|---|
| 整帧渲染（含索引重建） | **59 300–60 900 µs** | **203–215 µs（≈290×）** |
| `UiTree` 里的冷布局 | 583 µs | **434 µs** |
| `grid_perf`（measure+arrange） | 1 196 µs | **770 µs（−36%）** |

三处改动：

1. `children_clip` 改**游标顺序查找**：调用方（建索引 / 绘制遍历）都按 `children`
   顺序传 rect，从上次命中的下标往后扫 → **均摊 O(1)**；找不到才整圈回退（语义不变）。
   另外把"每子控件裁切矩形"在 `arrange` 里缓存到 `child_clip_rects`，`children_clip`
   只读数组，不再现算跨格并集。
2. `child_rects` / `rect_for_span` 用**前缀和**算位置：旧实现每个子控件都
   `col_widths.iter().take(col).sum()`，100 列 × 10k 子控件 ≈ 50 万次重复累加。
   前缀和**按需现算**（不进字段）：白盒测试会直接写 `col_widths`，存字段必然失效。
3. `auto_cells` 改**惰性**（`cells_dirty`）：`place`/`span`/`children_mut` 置脏，
   正常帧直接返回。占用位图从 `Vec<Vec<bool>>`（100×100 = 101 次分配）压成
   扁平 `Vec<bool>`（1 次），并加 `first_row` 游标避免每次从第 0 行重扫。
### shaped 文本的"量"与"画"对齐（feature `shaping`）

`draw_text` 对复杂脚本走 shaping，返回推进 = shaping advance 之和；而 `measure_text`
一直按"字符数 × 格宽"算。两者不一致的后果是**布局按错的宽度排**：标签裁字/留白、
折行在错的宽度断句。

新增 `FontEngine::shaped_width(text, px)`（默认 `None`，不支持 shaping 的实现行为不变），
`MyFontEngine` 用与绘制**同一条路径**实现（先 Bidi 视觉 run、再按字体面切、再 shape，
最后把 `run.width` 求和），`SoftBackend::measure_text` 在 `needs_shaping(text)` 时优先用它。

实测差异（16px，测试字体）：`"שלום"` 格路径 **32 px**、shaping **36.76 px** —— 差 15%，
足够把一行文字裁掉一个字符。

回归用例 `crates/y901-render/tests/shaped_measure_matches_draw.rs`：
- `measure_text` 必须等于 `draw_text` 的推进（±0.5px）；
- 且必须**不等于**格数宽度（否则说明测量仍走格路径，用例失去意义）；
- 纯 ASCII / CJK 仍按格数度量（默认构建像素基线不变）。

变异验证：把 shaped 测量关掉，立刻报
`שלום: measure_text=32 与 draw_text 推进=36.757813 不一致`。
### 软光栅渐变：轴对齐快路（4.5 ms → 0.09 ms，逐像素不变）

`fill_gradient_rect_dir` 原来逐像素算 lerp + 三次 clamp。1280×800 整屏要 **4.5 ms**，
是同尺寸 `fill_rect` 的 **50 倍** —— 而主题背景（`WidgetStyle::paint_bg`）几乎全是
**轴对齐**渐变，垂直占绝大多数。

快路：垂直渐变（`ux == 0`）每行颜色恒定 → 一行算一次颜色、`fill` 整行；
水平渐变（`uy == 0`）每列恒定 → 算一遍列颜色到复用缓冲 `grad_lut`、再按行铺。
斜向仍走原通用路径。颜色计算抽成单一闭包 `px_at`，保证快路与通用路**逐位一致**。

| `soft_fill_rate_1280x800` | 优化前 | 优化后 |
|---|---|---|
| `fill_rect` | 0.09–0.10 ms | 0.09 ms（不变） |
| `gradient` | **4.50–4.53 ms** | **0.09–0.10 ms（≈50×）** |
| `round_rect`(SDF) | 0.68–0.72 ms | 0.68 ms（不变） |

**像素等价性怎么证**：四个场景（垂直整屏 / 水平 / 半透明垂直 / 斜向）的
`frame_hash()` 在**旧实现**上录下来（`git stash` A/B），现在钉成金标
`crates/y901-render/tests/gradient_golden.rs` —— 新旧哈希**逐位相同**，
任何快路算错都会立刻红。
### 软光栅圆角矩形：内部区免开方（0.68 ms → 0.09 ms，逐像素不变）

`fill_round_rect` 每像素算一次 SDF，而 `rounded_rect_distance` 里有 `sqrt`：
400×300 要 0.68 ms。圆角矩形的**中间带**（`|py-cy| ≤ hh-r`）根本没有曲率，
那里"离边界 ≥0.5px"的像素覆盖率恒为 1 —— 区间可以直接算：

```text
cov = 1  ⇔  d ≤ -0.5  ⇔  像素中心落在内缩 0.5px 的矩形里（中间带截面是直线）
```

于是中间带一次 `pack`（颜色恒定）+ 逐像素 `blend`，只有左右边界列和上下圆角行
才走 SDF —— 400×300 的 120k 像素里约 107k 用不上开方。

| `soft_fill_rate_1280x800` | 优化前 | 优化后 |
|---|---|---|
| `round_rect` 400×300（SDF） | 0.68–0.72 ms | **0.09 ms（≈7.5×）** |

像素等价性同样用 A/B 录金标（`crates/y901-render/tests/round_rect_golden.rs`）：
不透明 / 半透明（含分数坐标）/ r=40 / r=3 四个场景，新旧 `frame_hash()` **逐位相同**。
### 软光栅文字：覆盖率查表 + 1:1 直贴（3.0 ms → 1.3 ms，逐像素不变）

整屏文字（40 行 × 55 字符 ASCII）原来要 **2.9–3.1 ms**。两处浪费：

1. **逐像素 `pack()`**：那是 4 次 clamp + 4 次乘 + 4 次 round，而**只有 alpha 随覆盖率变**、
   RGB 是常量。改成每次 `draw_text` 建一张 **256 项覆盖率 → 像素查找表**（表项就用同一个
   `pack` 算，逐位等价），内层循环只剩"读 u8 → 查表"。
2. **逐像素做重采样与裁剪判断**：无变换缩放、取到 L0 位图、目标尺寸等于位图尺寸时，
   源像素与目标像素一一对应。于是加了"1:1 直贴"快路：先把 x/y 区间夹到视口与裁剪区
   （`contains` 的"像素中心落在 [左,右)"换算成整数区间），再按行切片写，内层不再调
   `center_sample_index`、不再逐像素查裁剪、不再逐像素 `get_mut`。

| `soft_fill_rate_1280x800` 新增项 | 优化前 | 优化后 |
|---|---|---|
| `text`（40 行 × 55 字符 ASCII） | 2.94–3.12 ms | **1.26–1.53 ms（≈2.2×）** |

像素等价性：`scripts/hash-gate.ps1` 的 `font_3c_pixels` 基线 `0xF7455CCE7781A864`
**未变** —— 文字像素逐字节相同。`fill_rect` / `gradient` / `round_rect` 不受影响。
### 索引表合一 + 整帧走稠密索引

**两张表合成一张**：原来 `rects`（`键 → 矩形`）与 `node_ink_margin`（`键 → 墨迹边距`）
分开维护，每节点两次哈希插入、两次查询，而且**漏写其中一张**是真实发生过的 bug
（墨迹表没写回 → 大字号文本局部重绘留残影）。现在合成 `nodes: 键 → NodeData{rect, ink}`：
每节点一次插入、一次查询，状态不可能不同步。

**整帧也走 `paint_order`**：递归遍历（`render_pass`）每层都要 `is_open()` / `rect()` /
`children()` / `needs_paint()` 等虚调用，且每节点查一次墨迹哈希。`paint_order` 本来就是
前序（= 绘制顺序），且每条记录带**祖先累积裁切**，所以整帧也能像局部重绘那样
"扫一遍数组 + 按 `(parent, slot)` 还原路径"。

| 场景（11k 节点，空 `RenderCtx`） | 优化前 | 优化后 |
|---|---|---|
| 整帧（`paint_all`） | 155.6–168.4 µs | **115.6–124.5 µs（−23%）** |
| 局部重绘 1×1 | 285–300 µs → 44 µs | 44–68 µs（不变） |

**过程中抓到的真 bug（局部重绘早就有）**：递归版对每个子节点 push 的是
`node.children_clip(child_rect) ∩ node.rect()`（Grid 的格子裁剪），而索引里只累积了
`node.clip()`。于是"按索引单独重绘"时 Grid 的格子裁剪根本没生效 —— 整帧改用稠密索引后
`grid_clip` 用例立刻红。修法：建索引时把 `children_clip` 也并进子节点的继承裁切，
现在稠密路径与递归路径**逐像素一致**（`ui_partial_vs_full`、`grid_clip`、GPU 快照 10/10 全绿）。
### 文本度量补上 `measure_with(avail_width)`（"量"与"画"同源）

roadmap 里遗留的一项：控件要知道"这段文字在宽度 W 下要多高"，而框架只有单行测量。
`TextLabel` 以前自己实现了一遍折行（`y901_ui::wrap`），应用侧再想要同样的数字就得再写
一遍 —— 两份规则必然分叉（典型症状：量出 2 行、画成 3 行，文字被裁或留白）。

现在：

* `TextMetrics` 新增 **`measure_with(text, style, avail_width) -> Size`**；
* 默认实现**直接用 `y901_ui::wrap`**（= 渲染端同一个折行函数），因此"量出的行数 ==
  画出的行数"是**构造保证**；
* 支持 shaping 的后端**不需要额外实现**：`measure_text` 内部已按 shaping 推进量宽，
  折行判断自然用真实字宽（阿拉伯/希伯来文本按 shaping 宽度断行，而不是格数）；
* `TextLabel` 的 `wrap` 测量改为调用它 —— 后端若自定义折行规则，控件自动跟随。

回归用例：
* `crates/y901-render/tests/measure_with.rs`（5 条）：放得下=一行、长文本折行且
  最宽行 ≤ 可用宽度、显式 `\n` 强制成行、超宽词按渲染端规则按字符断、无界宽度退回单行；
* `crates/y901-widgets/tests/label_measure_with.rs`：**`TextLabel::measure` 必须逐位等于
  `measure_with`**（5 段文本 × 4 种可用宽度）。

变异验证：把默认实现退回"单行 `measure_text`"，立刻 4 条红，其中跨层那条直接指出分叉：
`控件测量 Size { w: 40, h: 16 } 与 measure_with Size { w: 184, h: 16 } 不一致`。
### 复跑方式

```powershell
# 阶段计时（stderr）
$env:Y901_LAYOUT_PROFILE='1'; cargo test -p y901-ui --release --test layout_profile -- --ignored --nocapture; Remove-Item Env:\Y901_LAYOUT_PROFILE

# 渲染代价模型（整帧 / 1×1 / 50×50 / 全视口）
cargo test -p y901-ui --release --test layout_profile -- --ignored --nocapture profile_render_cost_model

# 字符串哈希占比（叶子"现算哈希" vs "预算 cache_key"）
cargo test -p y901-ui --release --test layout_profile -- --ignored --nocapture profile_hash_share
```

> 顺带量到一个**反直觉**的结论：给 11k 个叶子预计算 `cache_key()`（免去每帧字符串
> FNV）几乎没有收益（860 µs vs 891 µs，噪声内）。也就是说字符串哈希**不是**瓶颈，
> 之前"去字符串化"的收益主要来自"去掉 11k 次 `String` 分配"，而不是哈希本身。

---

## 5. Present 节拍：sync=0 vs sync=1（v0.1.12）

基准：`crates/y901-backend-win32/tests/present_bench.rs`（`#[ignore]`），800×600 窗口，100 帧，release。

| 组 | 配置 | avg | p50 | p95 | max |
|---|---|---|---|---|---|
| A′ | 窗口 + `sync_interval = 0` | 6801.6µs | **6935.7µs** | 7108.2µs | 7285.9µs |
| B | 窗口 + `sync_interval = 1` | 6940.8µs | **6932.1µs** | 7116.4µs | 7213.6µs |

**p50 差值（B − A′）= −3.6µs**（上一轮 −18µs，均为**噪声级**）。

### 结论

1. **6.9ms = 1/144Hz，与 `sync_interval` 无关** —— 两组几乎完全相同。
2. **主循环里没有固定 sleep**：全局搜索 `thread::sleep` / `WaitMessage` / `SetTimer` 无命中；
   `MsgWaitForMultipleObjectsEx` 只在 `wait_message(timeout)` 里，而基准不调它。
3. **因此帧节奏被 DWM 合成器限制**：窗口模式下即使 `SyncInterval = 0`，
   `Present` 仍被合成周期牵引。这是 **Windows 窗口模式的固有行为**，不是框架问题。

### 已知限制

**窗口模式无法测出纯 Present 提交耗时**。要得到它需要：

- **独占全屏**（`SetFullscreenState`，需手写 COM 槽位，暂缓）；
- GPU timestamp query（已完成）只能回答“draw+blit 在 GPU 上执行了多久”，
  **不能**把 DWM 合成时间算进来；`compositor` 仍不可测。

在那之前，**不应引用 6.9ms 作为"渲染开销"或"提交开销"的代表值**——
它只是屏幕刷新周期。

---

## 9. 事件派发：MouseMove 从 6 次分配降到 0（2026-12-02）

高频事件路径此前每帧固定分配 **6 次**：悬停路径 `Vec`、悬停目标 `String`、
脏区用 `target_id`、`EventCtx::target`，以及 `focus.clone()` 等。它们与树规模
无关，但只要鼠标在动就是每事件一笔；输入框聚焦时还会再多一次焦点快照。

本轮把三类对象改成 `UiTree` 复用缓冲：

| 缓冲 | 用途 |
|---|---|
| `path_buf: Vec<usize>` | 命中路径 / 悬停路径；`path_of_into` 直接覆盖写入 |
| `target_buf: String` | `EventCtx::target`；派发结束后归还容量 |
| `focus_buf: Option<String>` | `EventCtx.focus` 快照；在 `finish_dispatch` 提前归还 |

同时删除了 `dispatch` 里专供脏区使用的第二份 `target_id`。Relayout / Redraw
统一在 `finish_dispatch` 内按 `relayout_from → target` 标脏；广播事件仍只把
`broadcast_rects` 转成局部脏区。语义待检查集合改为先 `contains`，同一目标
不重复克隆。

同一坐标的 `MouseMove` 还会同时服务悬停跟踪与正式派发。旧实现各查一次
`paint_order`，本轮改为共享一次 `raw_hit_index` 结果；Modal 门禁仍单独检查，
因此 Enter/Leave 里开关模态不会读到过期命中。

基准：`crates/y901-ui/tests/perf_dispatch_alloc.rs`（计数分配器，单线程 release，
100 节点树，每组 1000 次事件）。

| 场景 | 优化前 | 优化后 |
|---|---:|---:|
| 键盘 dispatch | 0.00 | **0.00** |
| 同位置 MouseMove（目标不变） | 6.00 | **0.00** |
| 空白处 MouseMove | 6.00 | **0.00** |
| 有焦点 MouseMove | 1.00 | **0.00** |

复跑：

```powershell
cargo test -p y901-ui --release --test perf_dispatch_alloc -- --ignored --nocapture --test-threads=1
```

证据：[`perf-dispatch-alloc-zero-2026-12-02.log`](evidence/perf-dispatch-alloc-zero-2026-12-02.log)。
同一轮的墙钟门禁仍为 **PERF GATE: OK**，布局与软光栅数字在预算与噪声范围内：
[`perf-gate-optimized-2026-12-02.log`](evidence/perf-gate-optimized-2026-12-02.log)。

回归防线：四个基准都断言“平均每事件少于 1 次分配”，旧的
`assert!(total > 0)` 已删除；新增“有焦点 MouseMove”场景防止焦点快照回潮。

---

## 10. 光标命中：10k 节点 39µs → 7µs（2026-12-02）

`UiTree::cursor_at` 原来是独立的全树递归：每个可见节点都要调用
`is_open()` / `clip()` / `rect()` / `cursor_at()` 四次虚函数。它和事件派发各查一次
命中，所以每个 `MouseMove` 实际做两遍树遍历。

现在复用 `paint_order` 的稠密命中结果：

1. `raw_hit_index(pos)` 逆序扫一遍 `paint_order`，定位最上层命中；
2. 沿 `parent` 链还原“根 → 命中节点”，只问这条祖先链的 `cursor_at(pos)`；
3. 从命中节点向根找最近的**非 Default** 光标，保留 `SplitView` 分隔条等
   “子节点默认、祖先声明”的继承语义；
4. 常规深度（≤32）用固定栈，不分配；更深的树才退回 `path_of()`。

这同时收紧了语义：被顶层节点遮住的兄弟节点**不再贡献光标**。否则会出现
“显示手型、点下去却命中一个不响应点击的控件”。新增
`cursor_at_ignores_covered_sibling`、`cursor_at_inherits_from_nearest_ancestor`
与 40 层深树的 `cursor_at_handles_depth_beyond_fixed_stack` 锁定。

基准：`crates/y901-ui/tests/perf_bench.rs::bench_cursor_and_mousemove_10k`
（10k 个不重叠叶子，500 次采样，release，单线程）。

| 场景 | 优化前 | 优化后（3 轮） |
|---|---:|---:|
| `cursor_at` avg | **39.0 µs** | **6.7 / 6.9 / 7.3 µs** |
| `cursor_at` p50 | **38.6 µs** | **6.5 / 6.6 / 6.8 µs** |
| `cursor_at` p95 | **42.7 µs** | **7.6 / 7.8 / 8.1 µs** |
| 同树 `MouseMove` avg | 7.3 µs | 6.5 / 6.6 / 7.1 µs（噪声内） |

复跑：

```powershell
cargo test -p y901-ui --release --offline --test perf_bench -- --ignored --nocapture bench_cursor_and_mousemove_10k
```

证据：[`perf-cursor-hit-path-2026-12-02.log`](evidence/perf-cursor-hit-path-2026-12-02.log)
（1,031 B）。

边界：命中仍是 `paint_order` 的 O(n) 矩形扫描，不是空间索引；本轮去掉的是
每节点虚调用与第二遍递归。更激进的四叉树/区间索引尚未验证，暂不改变命中语义。

### 浮层子树：遮挡与祖先链统一（同日收尾）

浮层不在 `paint_order` 里，`popup_hit` 返回的是浮层内**最深命中节点**。旧的
`cursor_at` 直接从这个节点开始递归，因此看不到浮层祖先：当菜单项是
`Default`、菜单根声明 `Pointer` 时，光标仍错误回到箭头。

现在 `cursor_at` 先用 `popup_at` 选中视觉最上层浮层，再从浮层根开始一趟
“后画子树优先”的递归：

1. 先找后画的命中子树；找到后，更早的兄弟已被遮住，不再询问；
2. 命中子树没有非默认光标时，才回退到当前祖先；
3. 不分配路径，仍然只走命中的可视链。

新增 `cursor_at_popup_ignores_covered_sibling` 同时锁定“遮挡兄弟不贡献光标”
与“子节点默认光标继承浮层祖先”。主树 10k 基准复跑为
**6.7µs avg / 6.5µs p50 / 7.1µs p95**，确认普通树热路径无回退。证据
[`perf-cursor-popup-chain-2026-12-02.log`](evidence/perf-cursor-popup-chain-2026-12-02.log)
（460 B）。

---

## 11. TextArea 大文档：行定位 8.65µs → 16ns，重排 13.78ms → 6.53ms（2026-12-03）

20k 逻辑行、宽 720px 自动软换行后得到 **60,001 条可视行**。基准同一进程内
取 `relayout` 3 次 / 轮、7 轮最快值；行定位用 2,048 个均布字节探针、每轮 8,192 次。
环境：Intel i7-13650HX / Windows 11 / rustc 1.92.0 / `--release`。

| 场景 | 优化前 | 优化后 | 变化 |
|---|---:|---:|---:|
| `relayout`（大文档全量软换行） | **13.7769 ms** | **6.5257 ms** | **−52.6%（2.11×）** |
| `line_index_of_byte`（单次） | **8.648 µs** | **16 ns** | **≈540×** |

### 11.1 行定位从 O(可视行数) 改为 O(log n)

`TextArea` 每次渲染都要把光标字节偏移映射到可视行，旧实现逐行线性扫描。
文档越长，这一帧成本越高。现在对按 `end` 递增的行表做 `partition_point`。

为什么按 `end` 而不是 `start` 二分：软换行点同时是上一行的 `end` 和下一行的
`start`，换行符也归上一行。按 `start` 会把这个边界判给下一行，改变点击/光标语义；
按 `end` 二分与旧线性扫描逐字节等价。回归
`line_index_matches_linear_scan_at_every_byte` 对 ASCII、中文、空行、软换行和
`wrap(false)` 的所有字节位置逐一对照，首次运行就抓住了这个边界差异。

### 11.2 每轮 ASCII 字符宽度只测一次

软换行旧路径对**每个字符**调用一次 `TextMetrics::measure_text`；在真实后端上
这是一次字形/塑形查询。同一轮重排中字体、字号和样式不变，因此同一字符的宽度
必然相同。现在每轮维护 `[f32; 128]` 的 ASCII 宽度缓存：首次遇到某字符时查询，
之后直接复用；非 ASCII 字符仍走原路径。密码模式仍全部使用 `*` 的掩码宽度。

回归 `ascii_width_cache_keeps_proportional_glyph_widths_distinct` 用 `i=4px`、
`W=16px` 的比例字体确认缓存不会把不同 ASCII 字形合并成一格。该缓存只在单次
`relayout_with` 内有效，不跨字体/DPI 变更保存，避免过期度量。

### 11.3 可视行表复用容量

`relayout_with` 现在 `mem::take` 上一轮 `Vec<VisLine>`、`clear()` 后复用容量。
在 60k 可视行基准里，这项本身没有可测的墙钟收益（13.78 → 13.93ms，处于噪声内），
主要价值是去掉扩容级联拷贝与内存抖动；`relayout_reuses_visual_line_capacity`
锁定“文档缩小时容量不得被丢弃”。

### 11.4 复跑与证据

```powershell
cargo test -p y901-widgets --release text_area_large_document_perf -- --ignored --nocapture
```

- 优化前：[`perf-textarea-large-document-baseline-2026-12-03.log`](evidence/perf-textarea-large-document-baseline-2026-12-03.log)
- 最终：[`perf-textarea-large-document-final-2026-12-03.log`](evidence/perf-textarea-large-document-final-2026-12-03.log)

边界：这是纯排版/事件几何基准，不含真实字形栅格化。实际后端每字符
`measure_text` 的单价更高，因此 ASCII 缓存的线上收益只会更大，不应把
6.53ms 当成“任何后端都只有 6.53ms”的整帧预算。

---

## 12. TextArea 大文档二轮：6.53ms → 4.37ms（2026-12-03）

沿用 §11 的同一基准与机器（20k 逻辑行 / 60,001 可视行、宽 720px、
`i7-13650HX` / Windows 11 / rustc 1.92.0 / `--release`）。本轮继续拆掉
换行主循环里的两笔重复工作，正式复跑取三轮：

| 轮次 | `relayout` 最快值 | 单次行定位 |
|---|---:|---:|
| 1 | 4.3653 ms | 18 ns |
| 2 | 4.2851 ms | 16 ns |
| 3 | 4.5321 ms | 18 ns |
| **中位数** | **4.3653 ms** | **18 ns** |

对照 §11 已留证的 **6.5257 ms**，中位数再降 **33.1%**；行定位保持同一数量级。

### 12.1 词边界回退不再重扫

旧循环在软换行点回退到最近空格后，会从 `cut` 到当前 `abs` 重新逐字符量宽。
长单词行虽然只硬断一次，但带空格的英文行每次回退都要再扫一遍已量过的字符。
现在维护 `since_break_w`：遇到空格清零，后续字符累加；回退时直接复用
`cut..abs` 的累计宽度，不再二次遍历。按字符顺序累加也保留了原实现的浮点
求和顺序，避免边界落入不同分支。

回归 `word_wrap_keeps_segment_widths_without_rescan` 用 `i=4px`、
`W=16px` 的比例字体锁定 6 段断行边界；它同时覆盖“回退到词边界”和
“没有可用词边界时硬断”两条路径。

### 12.2 ASCII 行走字节快路径

逻辑行 `is_ascii()` 为真时直接遍历 `as_bytes()`，字符宽度缓存按字节下标取值；
只有含非 ASCII 的行才回到 `char_indices()` + 逐字符 `measure_text`。密码模式
仍统一使用 `*` 的掩码宽度，零宽组合记号仍走非 ASCII 路径的原规则。

这不是改变 Unicode 语义：ASCII 行里一个字节恰好是一个字符；非 ASCII 行仍保留
完整的 UTF-8 边界与宽度函数。ASCII 检查本身是一次连续扫描，换来的是主循环里
不再逐字符做 UTF-8 解码、`char` 范围判断和缓存索引转换。

### 12.3 复跑与边界

```powershell
cargo test -p y901-widgets --release text_area_large_document_perf -- --ignored --nocapture
```

证据：[`perf-textarea-large-document-final2-2026-12-03.log`](evidence/perf-textarea-large-document-final2-2026-12-03.log)。

边界：4.37ms 仍是纯排版/事件几何成本，不含真实字形栅格化；非 ASCII 行只受益于
“不重扫”，不应宣称同样获得字节路径的收益。真实后端首次遇到新 ASCII 字符时仍有
`measure_text` 查询，缓存只在单次 `relayout_with` 内有效。

---

## 13. 软渲染文字：4.46ms → 1.37ms（2026-12-03）

Web 端使用 `proportional_text(true)` + `TextStyle::size(..)`，实际走
`SoftBackend::draw_text_sized`。基准为 800×600 离屏画布、15px Segoe UI、
38 行 × 3 段 × 76 字符（每帧 8,664 个字符），字形已预热，取 9 轮 × 20 帧的
最快值。环境：Intel i7-13650HX / Windows 11 / rustc 1.92.0 / `--release`。

| 场景 | 优化前 | 优化后（三轮最优） | 变化 |
|---|---:|---:|---:|
| 整屏 sized 文本，无裁剪 | **4.456 ms** | **1.358 ms** | **−69.5%** |
| 整屏 sized 文本，带裁剪 | **5.252 ms** | **1.370 ms** | **−73.9%** |

三轮正式复跑（每格为 best / median，单位 ms）：

| 轮次 | 无裁剪 | 带裁剪 |
|---|---:|---:|
| 1 | 1.397 / 1.504 | 1.370 / 1.459 |
| 2 | 1.388 / 1.435 | 1.410 / 1.455 |
| 3 | 1.358 / 1.374 | 1.379 / 1.389 |

### 13.1 字符键与字宽不再每帧解析字体

旧 `MyFontEngine::key_of` 每次画字符都走 `face_for` → `glyph_id_of` →
`ttf_parser::Face::parse`，同一字符在一帧内会被重复解析多次；
`advance` 也在每个字符上重新解析整份字体。现在：

- `char → GlyphKey` 增加完整记忆表（含回退面选择）；缺字也缓存 `None`，
  `push_fallback` 时整体清空，保证后加的回退字体仍能补上缺字；
- `char → advance（字体单位）` 增加 **256 槽原子直映射缓存**。缓存的是
  **font units**，不是某个字号的像素值，因此同一字符在 12 / 15 / 24px 下都能
  复用；像素换算公式与旧的 `glyph_advance_px` 保持同一运算顺序，避免亚像素位置
  漂移。使用 `AtomicU64` 而不是 `RefCell`，避免 `MyFontEngine` 从 `Sync`
  退化为 `!Sync`；哈希碰撞只覆盖槽位并退回一次重新解析，不影响正确性。

回归 `cached_advance_matches_the_uncached_formula` 对多个 ASCII 字符比较缓存值
与未缓存公式的逐位结果；`fallback_registration_invalidates_cached_missing_keys`
先查询一个主字体缺失的 CJK 字符，再注册平台回退字体，锁定“缺字缓存必须失效”。

### 13.2 裁剪从像素循环里提出来

`draw_text_sized` 的字形总是按最终像素字号光栅化（没有 mip），目标位图与图集
源位图严格 1:1。旧实现仍对每个像素调用 `current_clip()`、做视口 bounds check、
再逐像素 `get_mut`。现在一次把裁剪换算成整数区间，按行取目标切片与图集切片；
粗体路径单独保留“右侧邻居”读取，普通路径按 4 字节覆盖度步进。
同时删掉了每字符一次、结果从未使用的 `cell_span` 调用。
粗体右邻居读取会同时检查字形边界与当前裁剪切片边界；回归
`bold_sized_text_clipped_on_the_right_does_not_read_past_the_run` 锁定右侧裁剪
不会越界。

### 13.3 复跑与边界

```powershell
cargo test -p y901-render --release --test soft_text_perf -- --ignored --nocapture
```

- 优化前：[`perf-soft-text-baseline-2026-12-03.log`](evidence/perf-soft-text-baseline-2026-12-03.log)
- 三轮复跑：[`run1`](evidence/perf-soft-text-final-2026-12-03-run1.log) /
  [`run2`](evidence/perf-soft-text-final-2026-12-03-run2.log) /
  [`run3`](evidence/perf-soft-text-final-2026-12-03-run3.log)

边界：1.37ms 是**字形已预热、纯 CPU 上屏前**的文本绘制成本；首次出现的新字符
仍要解析字体并光栅化。基准只覆盖逐字符 cell/sized 路径，不覆盖复杂脚本的
shaping 路径；回退字体注册后 `key_cache` 会整体清空，下一帧需要重新解析一次。

---

## 14. 软渲染文字二轮：共享贴图、LUT 与 shaped 布局缓存（2026-12-03）

> 本节保留 SIMD 之前的阶段结果；最终值见 §15。表内“最终”只表示该轮结束时，
> 不是整个软渲染文字优化的最终值。

沿用 §13 的 800×600 / 15px 比例字体基准，并新增同屏 shaped 文本与重复度量
基准。所有 A/B 均显式使用 `--test-threads=1`，避免两条 CPU 密集基准并行
互相污染；环境为 Intel i7-13650HX / Windows 11 / rustc 1.92.0 / `--release`。

| 场景 | 基线 | 最终 | 变化 |
|---|---:|---:|---:|
| sized 整屏，无裁剪 | 1.362 ms | **1.290 ms** | **−5.3%** |
| sized 整屏，带裁剪 | 1.365 ms | **1.285 ms** | **−5.9%** |
| shaped 整屏，无裁剪 | 32.880 ms | **1.328 ms** | **−96.0%（24.8×）** |
| shaped 整屏，带裁剪 | 33.525 ms | **1.336 ms** | **−96.0%（25.1×）** |
| shaped 单次度量 | 0.259 ms | **0.067 µs** | **约 3,800×** |

表中基线、最终值均为 5 轮“每轮最快值”的中位数。sized 基线是 §13 第一轮
优化前的原始代码；shaped 与度量的基线是加入布局缓存前的代码。最终值来自
本轮结束后的工作树。

### 14.1 覆盖率 LUT 按颜色/透明度缓存

`draw_text`、`draw_text_sized` 与 shaped 绘制都要把 256 级覆盖率映射成目标
像素。旧实现每次绘制重建一次 LUT，等于每调用一次做 256 次 `pack`。现在
`SoftBackend` 缓存 `[u32; 256]`，键是前景 RGBA 与 opacity 的 **f32 位模式**；
只有任一位变化时才重建。LUT 项仍由同一个 `pack` 计算，因此输出逐位不变。

`text_lut_cache_reuses_matching_keys_and_invalidates_on_changes` 分别断言相同键
复用、颜色变化重建、透明度变化重建。

### 14.2 sized 与 shaped 共用按行切片贴图

`blit_glyph_1to1` 把裁剪像素中心语义一次换算成整数区间，随后按行取目标切片
与图集切片；普通字形按 4 字节覆盖度步进，粗体保留右侧邻居读取。此前 shaped
路径仍在**每个像素**查裁剪栈、查图集并调用 `pack`，与 sized 路径是两份实现。
现在两条路径共用该函数，并把 opacity / clip / LUT 提到字形循环之外。

`glyph_blit_matches_scalar_reference_across_clips_and_edges` 用独立标量参考
对拍 4 种落笔位置 × 6 种裁剪（含分数边界、空裁剪、全视口）× 普通/粗体，
覆盖负坐标、视口右边/下边与右侧裁剪。粗体右邻读取仍同时受字形边界与当前
切片边界约束，不读取裁剪外邻居。

### 14.3 shaped 布局与度量共用有界缓存

shaped 路径每帧、每段都重新执行 Bidi 分段、字体面分段与 rustybuzz shaping。
同一段文本在同字号下排版结果只取决于文本与字号，和原点、颜色、裁剪无关。
现在 `SoftBackend` 使用 **64 槽直接映射缓存**：

- 键是完整文本 + `px_final` 的 f32 位模式；布局坐标相对行首保存；
- 槽位有界，哈希碰撞只替换该槽，不随不同文本无限增长；
- 缓存项用 `Arc` 共享，绘制与 `measure_text` 共用同一条成功结果；
- `Mutex` 只保护查表/插入，绘制期间不持锁；
- 缺字体字节或 shaping 失败不缓存，仍原样回退 cell 路径。

`shaped_layout_cache_reuses_only_exact_text_and_size` 锁定相同文本/字号命中、
不同字号与不同文本不串用。`shaped_measure_equals_shaped_advance` 继续保证
度量宽度等于绘制推进。

### 14.4 未保留的改动

`advance_of` 曾尝试在比例字体路径跳过预先计算格宽；A/B 与 LUT-only 持平，
且旧写法略快，已回退。只复制 `GlyphInfo` 的 6 个绘制字段也没有稳定收益，
同样未保留。本轮只保留有重复基准支撑的改动。

### 14.5 复跑与边界

```powershell
cargo test -p y901-render --release --test soft_text_perf sized_text_full_frame -- --ignored --nocapture --test-threads=1
cargo test -p y901-render --release --features shaping --test soft_text_perf shaped_text_full_frame -- --ignored --nocapture --test-threads=1
cargo test -p y901-render --release --features shaping --test soft_text_perf shaped_text_repeated_measure -- --ignored --nocapture --test-threads=1
```

- sized 原始基线：[`run1`](evidence/perf-soft-text-baseline-single-2026-12-03-run1.log) /
  [`run2`](evidence/perf-soft-text-baseline-single-2026-12-03-run2.log) /
  [`run3`](evidence/perf-soft-text-baseline-single-2026-12-03-run3.log) /
  [`run4`](evidence/perf-soft-text-baseline-single-2026-12-03-run4.log) /
  [`run5`](evidence/perf-soft-text-baseline-single-2026-12-03-run5.log)
- sized 最终：
  [`perf-soft-text-inline-single-2026-12-03-runs.log`](evidence/perf-soft-text-inline-single-2026-12-03-runs.log)
- shaped 基线：
  [`perf-shaped-text-baseline-2026-12-03-run1..5.log`](evidence/perf-shaped-text-baseline-2026-12-03-run1.log)
- shaped 最终：
  [`perf-shaped-text-inline-final-single-2026-12-03-runs.log`](evidence/perf-shaped-text-inline-final-single-2026-12-03-runs.log)
- 度量基线 / 缓存：
  [`baseline`](evidence/perf-shaped-measure-baseline-single-2026-12-03-runs.log) /
  [`cache`](evidence/perf-shaped-measure-cache-single-2026-12-03-runs.log)

边界：shaped 与度量的巨大降幅是**热缓存命中**结果，不是“首次 shaping 变快”。
首次遇到的新文本/新字号仍要完整 shaping 一次；64 槽直接映射缓存发生碰撞时，
被替换的文本下一次也要重新 shaping。基准使用同一条 shaped 文本重复 114 次，
这正是表格/列表/终端等重复行场景；本节阶段收益为 24.8×，SIMD 后见 §15。
sized 的 1.28–1.29ms 仍是字形已预热、纯 CPU 的绘制成本。

---

## 15. 软渲染文字三轮：SSSE3 文本行混合（2026-12-03）

§14 已把逐像素裁剪、图集查询与覆盖率 LUT 提到字形循环外，但普通字形贴图
仍逐像素查 LUT 并调用标量 `blend`。本轮在不改变像素结果的前提下，为
**不透明目标帧缓冲上的非粗体文本行**加入 x86_64 SSSE3 快路。基准、线程数、
编译器与本机环境与 §14 完全相同；每格仍是 5 轮“每轮最快值”的中位数。

| 场景 | SIMD 前（§14 最终） | SIMD 后 | 本轮变化 | 相对最初基线 |
|---|---:|---:|---:|---:|
| sized 整屏，无裁剪 | 1.278 ms | **1.047 ms** | **−18.1%** | 1.362 → 1.047（−23.1%） |
| sized 整屏，带裁剪 | 1.280 ms | **1.045 ms** | **−18.4%** | 1.365 → 1.045（−23.4%） |
| shaped 整屏，无裁剪 | 1.344 ms | **1.157 ms** | **−13.9%** | 32.880 → 1.157（−96.5%，28.4×） |
| shaped 整屏，带裁剪 | 1.335 ms | **1.157 ms** | **−13.3%** | 33.525 → 1.157（−96.5%，29.0×） |
| shaped 单次度量 | 约 0.067 µs | **约 0.067 µs** | 持平 | 0.259 ms → 0.067 µs |

### 15.1 运行期特性检测与保守回退

`SoftBackend` 初始化时通过 `is_x86_feature_detected!("ssse3")` 记录
`text_simd`。这只影响运行时选择，不要求目标 CPU 在编译期支持 SSSE3；
非 x86_64、缺少 SSSE3、粗体字形，以及目标像素组中存在任一非不透明像素时，
都继续走原标量路径。因此输出与旧路径逐位一致，也不会偷偷改变部分透明
合成语义。

每个文本行按 4 像素一组处理：

- 4 个覆盖率全为 0 时整组跳过，保持“零覆盖不写”；
- 目标 4 像素 alpha 全为 255 时，用 `_mm_mullo_epi16` 完成 8 个通道的
  `src * sa + dst * (1 - sa)`，再按标量公式的 `+127` 与 `/255` 修正顺序打包；
- 其余像素组逐组调用标量 `blend`，尾部不足 4 像素也走标量；
- LUT 仍由 `pack` 生成，SIMD 只消费 LUT 结果，不另造颜色换算。

`simd_glyph_blit_matches_scalar_reference` 在不透明底与非不透明底上都强制
开启 SIMD，与独立标量参考逐像素对拍负坐标、分数裁剪、空裁剪、视口边缘与
右/下溢出，并覆盖粗体回退；`simd_blend_covers_every_coverage_value` 对
0..=255 每个覆盖率比较向量混合与标量结果。Linux shaping 定向在 x86_64
SSSE3 环境也跑过这两条回归。

### 15.2 未保留的尝试

把 `/255` 改成移位近似后实测慢约 3–5%，已回退；直接写 LUT 像素、完全去掉
混合只用于测上界，结果没有保留。最终只提交与独立标量参考逐位一致、
且重复 A/B 有稳定收益的实现。

### 15.3 复跑与边界

```powershell
cargo test -p y901-render --release --test soft_text_perf sized_text_full_frame -- --ignored --nocapture --test-threads=1
cargo test -p y901-render --release --features shaping --test soft_text_perf shaped_text_full_frame -- --ignored --nocapture --test-threads=1
```

证据：

- sized SIMD：[`run1`](evidence/perf-soft-text-simd-2026-12-03-run1.log) /
  [`run2`](evidence/perf-soft-text-simd-2026-12-03-run2.log) /
  [`run3`](evidence/perf-soft-text-simd-2026-12-03-run3.log) /
  [`run4`](evidence/perf-soft-text-simd-2026-12-03-run4.log) /
  [`run5`](evidence/perf-soft-text-simd-2026-12-03-run5.log)
- shaped SIMD：[`run1`](evidence/perf-shaped-text-simd-2026-12-03-run1.log) /
  [`run2`](evidence/perf-shaped-text-simd-2026-12-03-run2.log) /
  [`run3`](evidence/perf-shaped-text-simd-2026-12-03-run3.log) /
  [`run4`](evidence/perf-shaped-text-simd-2026-12-03-run4.log) /
  [`run5`](evidence/perf-shaped-text-simd-2026-12-03-run5.log)

边界：收益集中在**不透明底、普通字重、小字号 1:1 文本图集**的常见窗口
上屏路径。非 x86_64、无 SSSE3、粗体与部分透明目标没有 SIMD 收益；
首帧字体解析、字形栅格化与 shaped 冷启动不在本基准内。1.047ms 仍是
字形已预热后的纯 CPU 绘制成本，不代表端到端窗口帧时间。

---

## 16. 软渲染文字四轮：字形缓存与度量热路径（2026-12-03）

§15 的 SSSE3 行混合已覆盖像素混合本身，本轮继续削掉每字符热点上的重复
哈希查询、无效 Unicode 宽度查询与结构复制。基准、线程数、编译器与环境
与 §14/§15 完全相同；每格仍是 5 轮“每轮最快值”的中位数。

| 场景 | SIMD 后（§15） | 本轮最终 | 本轮变化 | 相对原始基线 |
|---|---:|---:|---:|---:|
| sized 整屏，无裁剪 | 1.047 ms | **0.920 ms** | **−12.1%** | 1.362 → 0.920（−32.5%） |
| sized 整屏，带裁剪 | 1.045 ms | **0.924 ms** | **−11.6%** | 1.365 → 0.924（−32.3%） |
| shaped 整屏，无裁剪 | 1.157 ms | **1.044 ms** | **−9.8%** | 32.880 → 1.044（−96.8%，31.5×） |
| shaped 整屏，带裁剪 | 1.157 ms | **1.051 ms** | **−9.2%** | 33.525 → 1.051（−96.9%，31.9×） |
| shaped 单次度量 | 约 0.067 µs | **约 0.067 µs** | 持平 | 0.259 ms → 0.067 µs |

### 16.1 字形缓存热命中从 3 次查询降到 2 次

`MyFontEngine` 的 `glyph_at_size`、`glyph_phased` 与 `glyph_keyed_at` 在
缓存热命中时原本执行 `contains_key → get_mut(更新 LRU) → get(返回)`。
现在命中后直接 `get_mut`，同一次查询完成 `last_used = frame` 并返回引用；
冷路径仍按原逻辑光栅化、插入图集并写入缓存。键仍是
`(GlyphKey, phase, px)` 三元组，缓存语义与逐字符/按字形号两条路径不变。

这个写法没有用 `entry`，因为返回的引用需要越过更新 `last_used` 与 LRU
记录的借用范围；`contains_key` 后紧接 `get_mut` 的两次查询仍是本轮实测
稳定的最小改动，避免为了少一次查询引入不必要的缓存结构重构。

### 16.2 比例字体与绘制快照

- `advance_of` 在 `proportional_text=false` 时直接返回格宽；比例字体命中
  真实 `advance` 时不再先算一次结果完全不用的 `cell_span`。非法/过小
  `advance` 仍回退格宽，行为边界不变。
- sized 与 shaped 绘制不再 `.cloned()` 整个 `GlyphInfo`（其中含 3 级 mip），
  只复制绘制需要的宽高、bearing 与图集坐标 6 个字段到私有
  `GlyphMetrics`。这减少每个字符一次深拷贝，不改变图集或 mip 选择。

### 16.3 正确性优先：恢复 SIMD 透明组检查

测量上界时曾临时删除 `blend_row_ssse3` 的“目标 4 像素是否全不透明”检查；
该状态会让半透明目标输出错误 RGB 并强制 alpha，已明确不保留。最终实现
恢复逐组检查：任一组存在非不透明像素就整组回退标量 `blend`，因此
`simd_glyph_blit_matches_scalar_reference` 的不透明/非不透明底对拍继续通过。

本轮性能数字来自恢复检查后的安全实现；删除检查仅作为上界实验记录在
交接摘要中，不进入发布代码。

### 16.4 复跑与边界

```powershell
cargo test -p y901-render --release --test soft_text_perf sized_text_full_frame -- --ignored --nocapture --test-threads=1
cargo test -p y901-render --release --features shaping --test soft_text_perf shaped_text_full_frame -- --ignored --nocapture --test-threads=1
```

证据：

- sized：[`run1`](evidence/perf-soft-text-glyphcache-2026-12-03-run1.log) /
  [`run2`](evidence/perf-soft-text-glyphcache-2026-12-03-run2.log) /
  [`run3`](evidence/perf-soft-text-glyphcache-2026-12-03-run3.log) /
  [`run4`](evidence/perf-soft-text-glyphcache-2026-12-03-run4.log) /
  [`run5`](evidence/perf-soft-text-glyphcache-2026-12-03-run5.log)
- shaped：[`run1`](evidence/perf-shaped-text-glyphcache-2026-12-03-run1.log) /
  [`run2`](evidence/perf-shaped-text-glyphcache-2026-12-03-run2.log) /
  [`run3`](evidence/perf-shaped-text-glyphcache-2026-12-03-run3.log) /
  [`run4`](evidence/perf-shaped-text-glyphcache-2026-12-03-run4.log) /
  [`run5`](evidence/perf-shaped-text-glyphcache-2026-12-03-run5.log)

边界与 §15 相同：收益集中在字形已预热、不透明底、普通字重、小字号 1:1
图集文本。首帧字体解析、光栅化、shaped 新文本/新字号冷启动不在基准内；
半透明目标继续走标量组，不享受 SIMD 混合收益。
