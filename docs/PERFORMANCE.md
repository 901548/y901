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
| `crates/y901-backend-win32/tests/perf_bench.rs` | 图集 skyline、10k 实例 CPU 构建、整帧、空帧基线 | 是 |

全部 `#[ignore]`，不进默认测试流程（**当轮口径**默认 824 个测试保持秒级）。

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

**首选：一条命令跑全部四项**（与 CI 的 perf workflow 同源，输出带 CPU / OS / rustc）：

```powershell
powershell -NoProfile -File scripts/perf-gate.ps1          # 4 项，默认强制阈值
powershell -NoProfile -File scripts/perf-gate.ps1 -Only grid
powershell -NoProfile -File scripts/perf-gate.ps1 -NoEnforce  # 只打数字，不断言
powershell -NoProfile -File scripts/perf-gate.ps1 -Offline    # 强制只用本地缓存
```

> **"红了不等于变慢了"**：脚本会先试 `--offline`（本地最快），失败且判定是
> **依赖/网络**问题时自动联网重试；若仍失败，汇总里那一项标 `ERROR` 而不是
> `FAIL`，并明确打印"不是性能退化"。
>
> 这条是踩坑之后加的：CI 的 `Perf gate` 曾经整条红过一次，4 项全报
> `failed to download` —— 看起来像性能回退，实际是 runner 的 registry 缓存是冷的
> 而脚本写死了 `--offline`。现在 workflow 里先跑一步 `cargo fetch`（带 3 次重试），
> 网络问题会在那一步单独报错，不会再冒充性能问题。

单项手动跑（了解每个基准在测什么时用）：

```bash
# 布局 10k（grid_perf 里的两个用例，release 预算 6ms）
cargo test -p y901-ui --release --test grid_perf -- --include-ignored --nocapture

# 布局（10k / 50k，打印 avg/worst）
cargo test -p y901-ui --release --test layout_bench -- --include-ignored --nocapture

# 脏区合并策略对比（打印每种场景的 rect 数与覆盖面积）
cargo test -p y901-render --release --test dirty_strategy_bench -- --include-ignored --nocapture

# 堆分配计数（独立二进制，勿混入计时）
cargo test -p y901-ui --release --test perf_alloc -- --ignored --nocapture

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
| `gpu_execute` | ⚠️ 永远 Unavailable | ➖ | ➖ | ➖ |
| `compositor` | ⚠️ Unavailable | ⚠️ Unavailable | ⚠️ Unavailable | ⚠️ Unavailable |

图例：✅ 可测；➖ `NotApplicable`（这个后端没有这个阶段）；⛔ `Unavailable`（存在但无法分离测量）。

**三条诚实规则**（由 `RenderStats::validate()` 与 `Stage` 三态强制）：

1. **测不到的阶段绝不填 0**：`gpu_execute` 在本阶段没有 timestamp query，只能是
   `Unavailable(原因)`；填 `Measured(0)` 会被 `validate()` 拒绝；
2. **没有这个阶段写 `NotApplicable`**，与"本帧没走到"（`Unavailable("本帧未经过该阶段")`）区分开；
   跳过帧里所有后端阶段都必须是 `None`；
3. **计数器同理**：`atlas_upload_bytes` 在 X11/Web/soft 上写 0 表示"确实没有这个量"，
   而不是"测得 0 字节"。

**已知缺口（诚实记录）**：Web 侧只在 `wasm32-unknown-unknown` 上验证了编译与
四段映射逻辑，**浏览器内的真实数字尚未采集**（本环境无浏览器）。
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
- 或 **GPU timestamp query**（区分 submit 与 present，改动更深，暂缓）。

在那之前，**不应引用 6.9ms 作为"渲染开销"或"提交开销"的代表值**——
它只是屏幕刷新周期。
