# Y901 框架基准原始记录

本文保存 `crates/y901/benches/framework.rs` 在本地 Windows 工作树上的原始
测量输出，供 [PERFORMANCE.md](../PERFORMANCE.md) 与发布审计引用。
这些数字是单机快照，不是跨机器绝对门槛；CI 只运行 `--smoke` 验证 harness
可执行、输出有限且不崩溃。

## 1. 运行条件

- 日期：2026-12-27 02:23（Asia/Shanghai）。
- 工作区：本地 Y901 工作树，分支 `main`，基线提交
  `9f56f56a54992d85f78dc4a855e34dffd696311c` 加本轮累计未提交修改。
- 操作系统：Windows 11 家庭版中文版 10.0.26200，x86_64。
- CPU：13th Gen Intel Core i7-13650HX，14 核 / 20 逻辑处理器。
- 工具链：`rustc 1.92.0 (ded5c06cf 2025-12-08)`，
  `cargo 1.92.0 (344c4567c 2025-10-21)`。
- Profile：Cargo `bench`（release 优化）。
- Target：独立非 C 盘目录（记为 `$env:Y901_BENCH_TARGET`，不把本机绝对路径写入仓库），
  `CARGO_INCREMENTAL=0`；未使用 C 盘。
- 命令：

```powershell
$env:CARGO_TARGET_DIR = '<独立非 C 盘 benchmark target 目录>'
$env:CARGO_INCREMENTAL = '0'
cargo bench --locked -p y901 --bench framework --features shaping
```

- 轮次：完整模式；通用基准为 20 次预热、200 次测量，规模基准按控件数量降低
  迭代次数（50,000 widgets 为 2 次测量）。
- 原始输出文件：`$env:CARGO_TARGET_DIR/bench-after.txt`（本机采集文件不入库）
  （该文件是本地构建产物，不进入仓库）。

## 2. 原始输出

```text
benchmark	iterations	total_ms	us_per_op
ui.layout.100_widgets	200	0.030	0.152
ui.layout.100_widgets.width_change	200	8.072	40.359
ui.layout.100.cached	200	0.023	0.113
ui.layout.100.cold	200	6.999	34.996
ui.layout.100.width_change	200	5.016	25.081
ui.layout.1000.cached	100	0.008	0.083
ui.layout.1000.cold	100	29.349	293.489
ui.layout.1000.width_change	100	25.050	250.504
ui.layout.5000.cached	20	0.002	0.075
ui.layout.5000.cold	20	33.138	1656.890
ui.layout.5000.width_change	20	31.318	1565.905
ui.layout.10000.cached	10	0.001	0.100
ui.layout.10000.cold	10	44.987	4498.690
ui.layout.10000.width_change	10	47.212	4721.190
ui.layout.20000.cached	5	0.004	0.760
ui.layout.20000.cold	5	62.632	12526.400
ui.layout.20000.width_change	5	61.784	12356.780
ui.layout.50000.cached	2	0.005	2.300
ui.layout.50000.cold	2	76.336	38167.900
ui.layout.50000.width_change	2	71.584	35792.250
ui.text_buffer.edit_undo	200	0.045	0.227
ui.tree.add_remove_1_of_100	200	0.775	3.876
ui.render.full.100	200	121.033	605.165
ui.render.partial.100	200	7.553	37.765
ui.render.full.1000	100	87.472	874.725
ui.render.partial.1000	100	6.369	63.694
ui.render.full.5000	20	16.908	845.410
ui.render.partial.5000	20	1.343	67.160
ui.render.full.10000	10	15.125	1512.490
ui.render.partial.10000	10	1.000	99.990
ui.render.full.20000	5	4.449	889.760
ui.render.partial.20000	5	0.790	157.900
ui.render.full.50000	2	2.110	1055.050
ui.render.partial.50000	2	0.490	245.150
ui.event.pointer_move.100	200	0.130	0.650
ui.update.single_state.100	200	147.257	736.286
ui.update.bulk_100.100	200	215.031	1075.158
ui.event.pointer_move.1000	100	0.122	1.218
ui.update.single_state.1000	100	97.585	975.846
ui.update.bulk_100.1000	100	131.279	1312.791
ui.event.pointer_move.5000	20	0.103	5.145
ui.update.single_state.5000	20	48.998	2449.915
ui.update.bulk_100.5000	20	53.316	2665.795
ui.event.pointer_move.10000	10	0.123	12.340
ui.update.single_state.10000	10	61.178	6117.850
ui.update.bulk_100.10000	10	52.184	5218.360
ui.event.pointer_move.20000	5	0.199	39.720
ui.update.single_state.20000	5	69.957	13991.460
ui.update.bulk_100.20000	5	67.698	13539.680
ui.event.pointer_move.50000	2	0.343	171.500
ui.update.single_state.50000	2	69.965	34982.550
ui.update.bulk_100.50000	2	67.990	33994.850
ui.scroll.list_10000_rows	20	8.809	440.445
ui.scroll.list_100000_rows	10	4.311	431.130
render.glyph_raster.16px	200	60.167	300.837
render.glyph_cache_hit	200	1.026	5.131
render.soft.fill_rect_256	200	245.769	1228.847
render.soft.draw_text	200	2.913	14.564
render.soft.draw_text_long	200	10.849	54.244
render.soft.frame_512x512	200	42.580	212.900
render.soft.dirty_frame_64x64	200	1.918	9.588
render.text_layout_cache_hit.mixed	200	0.021	0.103
render.gpu_scene.record_256	200	0.855	4.277
render.gpu_scene.text_long	200	3.762	18.809
render.gpu_upload.d3d_atlas_patch_stage	200	0.273	1.363
ui.theme.style_lookup_40	200	0.079	0.396
render.shape.mixed_sentence	200	23.124	115.619

memory_metric	value	unit
soft.framebuffer_512x512	1048576	bytes
soft.glyph_atlas_2048x2048	16777216	bytes
soft.defined_buffers_total	17825792	bytes
fixture.glyph_cache_entries	38	items
fixture.glyph_atlas_occupancy_ppm	1237	ppm
fixture.text_layout_cache_entries	1	items
```

## 3. 状态更新优化前后复测（2026-12-27，WSL2）

为验证新增的 state-only 树事务入口，保持第 2 节 Windows 原始记录不变，在同一
台主机、同一 WSL2 Linux 环境与同一独立内存盘 target 上进行优化前后对照。

实现与契约：

- 旧 `UiTree::with_node_mut` 保持“布局缓存失效 + 请求重排 + 整窗标脏”的兼容
  语义。
- 新增 additive `UiTree::with_node_state_mut` / `with_popup_state_mut`：用于
  `selected`、`checked`、悬停/按下等不改几何与结构的状态更新；不请求重排，按
  目标矩形加子树墨迹边距局部标脏，并同步刷新语义 revision。
- 隐藏、未布局、未索引或原生浮层目标保守退化为整窗标脏；调试构建检查回调未
  改变 id、子结构、布局版本或布局/索引相关状态。
- 脏区清屏后的局部重绘与全量重绘逐像素一致性由
  `crates/y901/tests/widget_layout_render.rs::button_selected_state_update_repaints_locally_without_relayout`
  验证。

运行条件：

- 时间：2026-12-27 21:15–21:19 UTC（2026-12-28 05:15–05:19 Asia/Shanghai）。
- 环境：WSL2 Ubuntu 22.04.5 LTS，Linux
  `6.6.87.2-microsoft-standard-WSL2` x86_64；CPU 为
  13th Gen Intel Core i7-13650HX（20 逻辑处理器）。
- 工具链：rustc 1.92.0、cargo 1.92.0；Cargo `bench` profile，启用 `shaping`。
- Target：WSL 内存盘独立非 C 盘 target，`CARGO_INCREMENTAL=0` 并关闭
  Cargo debuginfo；未清理任何既有 target。优化前后均使用同一 target。
- 命令：

```powershell
wsl.exe -d Ubuntu-22.04 -- bash -lc 'cd <worktree> && DISPLAY=:98 \
  CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
  CARGO_PROFILE_BENCH_DEBUG=0 \
  CARGO_TARGET_DIR=<WSL 内存盘独立 target> \
  cargo bench --locked -p y901 --bench framework --features shaping'
```

- 优化前基线在修改源码与基准前采集；优化后为完成实现、单测、集成测试与
  Clippy 后复测。原始输出保存在本机非仓库临时 target 目录中，不入库。

```text
benchmark               before_us_per_op    after_us_per_op    speedup
ui.update.single_state.100             638.416            32.559    19.6x
ui.update.bulk_100.100                 820.606           741.285     1.1x
ui.update.single_state.1000            850.534            36.051    23.6x
ui.update.bulk_100.1000               1047.774           781.319     1.3x
ui.update.single_state.5000           1886.035            49.175    38.4x
ui.update.bulk_100.5000               2040.577           810.744     2.5x
ui.update.single_state.10000          3898.690            81.808    47.7x
ui.update.bulk_100.10000              4299.827           884.468     4.9x
ui.update.single_state.20000         10172.389           121.357    83.8x
ui.update.bulk_100.20000              9836.188           966.631    10.2x
ui.update.single_state.50000         27037.464           715.415    37.8x
ui.update.bulk_100.50000             25004.649          1678.765    14.9x
```

解读与边界：

- 单控件状态更新从数百微秒/毫秒级降到约 33–715 µs；批量 100 控件在 100
  widgets 时变化较小（旧路径本身只重排/整窗一次，新路径仍执行 100 次树查找与
  语义刷新），树越大则避免整树重排的收益越明显。
- `ui.update.*` 测量“树事务 + `UiTree::render` 提交到保留式 `SoftBackend`”，
  不含后端 `clear_rects`、窗口呈现或 GPU 上传；这些边界与 `ui.render.*`
  规模基准一致。
- 50,000 widgets 仅 2 次测量，优化前 20,000 到 50,000 的比率不完全线性符合
  短样本噪声，不能把单次倍率当作稳定硬指标；方向与量级与消除整树重排一致。
- 新入口仍执行 O(n) 树查找/语义刷新与候选扫描，并非 O(1) 状态更新。
- 这是 WSL2/Linux 同环境前后对照，不与第 2 节 Windows 11 绝对时间混算；真实
  GPU、窗口合成与呈现帧延迟仍为 **NOT VERIFIED**。

## 4. 结果解读

- 缓存命中的布局保持在亚微秒到低微秒级；冷布局随控件数量近似线性增长，
  50,000 widgets 首次布局约 38.2 ms。
- 局部重绘显著低于全量重绘；50,000 widgets 场景为 245.15 µs 对 1,055.05 µs。
  这验证了 Render Candidate 筛选与脏区路径有效，但尚不足以支持引入 Tile
  Index / BVH；若后续增长明显超过线性，再按真实 profile 决策。
- 第 2 节 Windows 数据中的单控件状态更新包含 `with_node_mut` 后的保守整窗
  失效与重排请求，50,000 widgets 约 35 ms，属于优化前基线。当前工作树已通过
  additive state-only 入口优化，并在第 3 节给出 WSL2 同环境前后对照；旧入口
  仍保留兼容语义，且真实设备帧时间仍未验收。
- 优化前批量更新 100 个控件只比单个更新略高，说明当时主要成本是保守失效而非
  控件数量；优化后批量路径仍受逐目标树查找与语义刷新约束，详见第 3 节。
- 虚拟列表滚动在 10k 与 100k 行时维持在约 0.43–0.44 ms，验证了虚拟化路径
  不随总行数线性退化。
- 显式缓冲区总计 17,825,792 B 只包含 512×512 CPU 帧缓冲和 2048×2048 字形图集，
  不包含文本 shaping/layout 缓存、纹理、驱动内存或进程 RSS。
- GPU 场景与图集 patch 条目只测量 CPU 录制/打包，不包含 D3D11/EGL/WebGL2
  设备传输、呈现延迟或真实驱动耗时。

## 5. 未验证与边界

- 未执行真实 GPU 帧时间、窗口到呈现延迟、多显示器 DPI 抖动、读屏器、真实 IME
  或浏览器交互性能验收（**NOT VERIFIED**）。
- 未进行 100k+ 普通控件树、超长多段落富文本、海量颜色字体、复杂脚本长文档的
  穷尽压测。
- 缓存容量边界（2026-12-27）是估算 retained bytes 的单实例契约（shaped 布局
  4 MiB / 单条 1 MiB、比例布局 4 MiB / 单条 1 MiB、字体引擎/coverage 高水位
  等），不是进程 RSS 硬上限；本轮没有新增长期内存压力或 RSS 原始数据。
- 本记录不是性能回归硬门禁；CI 的 `--smoke` 只验证 harness 可运行且数值有限。
  后续优化必须使用同一机器、同一命令重新测量，并保留前后原始输出。

## 6. CI smoke 复核（2026-12-27）

- 命令：

```powershell
$env:CARGO_TARGET_DIR = '<独立非 C 盘 benchmark target 目录>'
$env:CARGO_INCREMENTAL = '0'
cargo bench --locked -p y901 --bench framework --features shaping -- --smoke
```

- 环境：与第 1 节相同的 Windows 11 / rustc 1.92.0 工作机，D 盘独立 target，
  未使用 C 盘 target。
- 结果：通过（退出码 0），输出 34 条 `benchmark` 行与 6 条 `memory_metric` 行；
  所有指标均为有限值。
- 边界：smoke 模式采用较小迭代数，只验证基准 harness、shaping feature 与
  内存指标路径可运行，不与第 2 节完整模式数据作优化前后对比，也不替代真实
  GPU/平台性能验收。

相关文档：

- [../PERFORMANCE.md](../PERFORMANCE.md)
- [../audit/PROJECT_AUDIT.md](../audit/PROJECT_AUDIT.md)
- [../ROADMAP.md](../ROADMAP.md)
