# 性能设计与基线

本文记录 Y901 的性能模型、可复现的本地基线，以及当前没有验证的性能边界。
历史版本的测试日志和机器信息归档在 Git 标签 `v0.14.0`，不属于当前版本证据。

## 目标

- 输入到上屏路径避免不必要的堆分配。
- 静止画面不重绘；局部变化只处理和上传脏矩形。
- CPU 软光栅、D3D11、EGL/GLES3 和 WebGL2 共用同一份场景数据模型。
- 文本 shaping、布局和字形图集都有有界缓存，不允许每帧重新整形。
- 性能结论必须有可重复命令、固定输入和机器条件；共享 CI 不比较绝对墙钟时间。

## 主要机制

| 区域 | 策略 |
|---|---|
| 控件树 | 保留模式、显式失效、局部布局缓存 |
| 布局 | `LayoutCache` 的 fresh 条件包含 constraints、layout_version、dirty、scale bits 与 font_revision；比例行盒缓存有 64 条 / 4 MiB / 单条 1 MiB 预算 |
| 渲染 | 软件光栅器 + 96 字节实例流 + 裁剪/脏区 |
| 字形 | 固定 2048² RGBA 字形 atlas、16,384 条元数据上限、LRU、按字体/字号/整形上下文分桶 |
| 文本 | 行盒缓存，键包含文本、样式、宽度和 shaping 参数；Soft/Win32 shaped 缓存 64 槽 / 4 MiB / 单条 1 MiB |
| Web | 持久帧缓冲、脏矩形 `putImageData`、可选 WebGL2 上屏 |
| 多窗口 | 独立 session，共享只读字体和渲染资源 |

## 微基准基线（2026-12-26）

测试对象是仓库内置的无依赖微基准 `crates/y901/benches/framework.rs`：

```powershell
cargo bench --locked -p y901 --bench framework --features shaping
```

环境与配置：

- 日期：2026-12-26（Asia/Shanghai）。
- 操作系统：Windows 11 家庭版 26200（x86_64）。
- CPU：13th Gen Intel Core i7-13650HX，14 核 / 20 逻辑处理器。
- 工具链：rustc 1.92.0、cargo 1.92.0。
- profile：Cargo `bench`（release 优化）。
- 轮次：完整模式，每项 20 次预热后执行 200 次；启用 `shaping` feature。
- 输出列：`us_per_op` 是**一次 harness iteration** 的平均时间；某些 iteration
  内部包含多个字符或 256 个图元，不能直接当作单个元素的成本。
- 测量是本地单机快照，不是 CI 绝对时间门槛；噪声、后台负载和工具链变化都会影响数值。

| 基准 | 迭代数 | 总耗时 (ms) | 每次迭代 (µs) | 说明 |
|---|---:|---:|---:|---|
| `ui.layout.100_widgets` | 200 | 0.030 | 0.152 | 稳定缓存的 100 控件树布局请求（缓存命中） |
| `ui.layout.100_widgets.width_change` | 200 | 8.072 | 40.359 | 视口宽度在 1280/1279 间交替，强制 100 控件树重新布局 |
| `ui.text_buffer.edit_undo` | 200 | 0.045 | 0.227 | 文本替换、词移动、撤销组合 |
| `ui.tree.add_remove_1_of_100` | 200 | 0.775 | 3.876 | 100 控件树中交替增删 1 个 Button（`add_node`/`remove_node`），不含随后 relayout |
| `render.glyph_raster.16px` | 200 | 60.167 | 300.837 | 对固定拉丁文本逐字符光栅化 |
| `render.glyph_cache_hit` | 200 | 1.026 | 5.131 | 预热后的字形缓存命中（定时区间内为 100% 命中场景） |
| `render.soft.fill_rect_256` | 200 | 245.769 | 1228.847 | 512×512 软缓冲清屏并填充 256 个半透明矩形 |
| `render.soft.draw_text` | 200 | 2.913 | 14.564 | 512×128 软缓冲绘制固定文本 |
| `render.soft.frame_512x512` | 200 | 42.580 | 212.900 | 512×512 整帧：清屏、64 个半透明矩形与一段文本 |
| `render.soft.dirty_frame_64x64` | 200 | 1.918 | 9.588 | 同一缓冲上仅清理并重绘 64×64 脏区 |
| `render.text_layout_cache_hit.mixed` | 200 | 0.021 | 0.103 | 预热后的混合脚本 shaped 文本布局缓存命中 |
| `render.gpu_scene.record_256` | 200 | 0.855 | 4.277 | 录制 256 个矩形并完成 `GpuScene::finish`；不包含 GPU 上屏 |
| `render.gpu_upload.d3d_atlas_patch_stage` | 200 | 0.273 | 1.363 | 把字形图集脏矩形按行压紧到连续 patch 缓冲区；不含驱动传输 |
| `ui.theme.style_lookup_40` | 200 | 0.079 | 0.396 | 8 个角色 × 5 个状态的主题查找 |
| `render.shape.mixed_sentence` | 200 | 23.124 | 115.619 | 拉丁/阿拉伯/天城文/中文混合句子 shaping |

完整规模基准（100–50,000 widgets 的冷布局、宽度变化、单/批量更新、局部/全量
重绘、事件、虚拟列表滚动、长文本与内存指标）及全部原始行见
[performance/BENCHMARKS.md](performance/BENCHMARKS.md)。其中 50,000 widgets 的
冷布局约 38.2 ms、局部重绘 245.15 µs、全量重绘 1,055.05 µs；单控件状态更新
约 35.0 ms，主要成本来自 `with_node_mut` 的保守整窗失效。该 Windows 数据是
优化前基线；当前工作树已新增 additive 的 state-only 事务入口，并在相同 WSL2
环境完成前后复测，见下文“状态更新事务优化复测”。

同次运行的显式缓冲区与缓存状态（独立 `memory_metric value unit` 段）：

| 指标 | 值 | 单位 | 说明 |
|---|---:|---|---|
| `soft.framebuffer_512x512` | 1,048,576 | bytes | 512×512 BGRA 帧缓冲 |
| `soft.glyph_atlas_2048x2048` | 16,777,216 | bytes | 2048×2048 RGBA 字形图集 |
| `soft.defined_buffers_total` | 17,825,792 | bytes | 仅上述两个已知缓冲之和，不是进程 RSS |
| `fixture.glyph_cache_entries` | 38 | items | 固定文本光栅化后的字形缓存项 |
| `fixture.glyph_atlas_occupancy_ppm` | 1,237 | ppm | 约 0.1237% 图集面积占用 |
| `fixture.text_layout_cache_entries` | 1 | items | 单次布局后的 `ProportionalEngine` 缓存项 |

指标解释与边界：

- `render.soft.frame_512x512` / `render.soft.dirty_frame_64x64` 是纯 CPU 光栅
  时间，不等同于包含窗口提交、合成器与显示的端到端帧延迟。
- `render.gpu_upload.d3d_atlas_patch_stage` 只测 D3D11 局部图集上传前的 CPU
  行拷贝；`UpdateSubresource`/`texSubImage2D` 的设备传输与实际 GPU 时间不在
  本基准内。
- 字形缓存与文本布局缓存基准在预热后执行，代表缓存命中延迟，不是对真实应用
  命中率的统计；`soft.defined_buffers_total` 也不包含文本 shaping/layout 缓存、
  纹理、驱动内存或分配器开销。

### 状态更新事务优化复测（2026-12-27，WSL2）

旧 [`UiTree::with_node_mut`](../crates/y901-ui/src/tree.rs) 为保持兼容语义，
回调后仍使布局缓存失效、请求重排并整窗标脏。针对 `Button::set_selected`
这类只改变视觉/语义状态、不改变几何或结构的热路径，当前工作树新增 additive
`UiTree::with_node_state_mut` 与 `UiTree::with_popup_state_mut`：不请求重排，
按目标矩形加子树墨迹边距局部标脏，并同步刷新语义 revision。目标隐藏、未布局、
未索引或属于原生浮层时保守退化为整窗标脏；旧入口行为保持不变。

复测环境与命令：

- 时间：2026-12-27 21:15–21:19 UTC（2026-12-28 05:15–05:19 Asia/Shanghai）。
- 环境：WSL2 Ubuntu 22.04.5 LTS，Linux
  `6.6.87.2-microsoft-standard-WSL2` x86_64；CPU 为
  13th Gen Intel Core i7-13650HX（20 逻辑处理器）。
- 工具链：rustc 1.92.0、cargo 1.92.0；Cargo `bench` profile，启用 `shaping`。
- Target：WSL 内存盘上的独立非 C 盘 target（不写 C 盘），关闭
  `CARGO_INCREMENTAL` 与 Cargo debuginfo；未清理任何既有 target。
- 命令：

```powershell
wsl.exe -d Ubuntu-22.04 -- bash -lc 'cd <worktree> && DISPLAY=:98 \
  CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
  CARGO_PROFILE_BENCH_DEBUG=0 \
  CARGO_TARGET_DIR=<WSL 内存盘独立 target> \
  cargo bench --locked -p y901 --bench framework --features shaping'
```

优化前基线在修改源码与基准前用同一环境、同一 target 与同一命令采集；优化后
在完成实现与回归测试后复测：

| 基准（widgets） | 优化前 (µs/op) | 优化后 (µs/op) | 加速比 |
|---|---:|---:|---:|
| `ui.update.single_state.100` | 638.416 | 32.559 | 19.6× |
| `ui.update.bulk_100.100` | 820.606 | 741.285 | 1.1× |
| `ui.update.single_state.1000` | 850.534 | 36.051 | 23.6× |
| `ui.update.bulk_100.1000` | 1047.774 | 781.319 | 1.3× |
| `ui.update.single_state.5000` | 1886.035 | 49.175 | 38.4× |
| `ui.update.bulk_100.5000` | 2040.577 | 810.744 | 2.5× |
| `ui.update.single_state.10000` | 3898.690 | 81.808 | 47.7× |
| `ui.update.bulk_100.10000` | 4299.827 | 884.468 | 4.9× |
| `ui.update.single_state.20000` | 10172.389 | 121.357 | 83.8× |
| `ui.update.bulk_100.20000` | 9836.188 | 966.631 | 10.2× |
| `ui.update.single_state.50000` | 27037.464 | 715.415 | 37.8× |
| `ui.update.bulk_100.50000` | 25004.649 | 1678.765 | 14.9× |

边界说明：

- 这是同一台主机上的 WSL2/Linux 前后对照，不与上表 Windows 11 绝对时间直接
  混算；50,000 widgets 仅执行 2 次测量，单项波动应保守解读。
- `ui.update.*` 测量“树事务 + `UiTree::render` 提交到保留式 `SoftBackend`”，
  不包含后端 `clear_rects`、窗口呈现、GPU 上传或真实设备帧延迟。脏区清屏后的
  局部/全量逐像素一致性由集成测试
  `button_selected_state_update_repaints_locally_without_relayout` 验证。
- 新入口仍做全树索引/语义查询，因此耗时随控件数近似线性增长；它减少的是
  不必要的重排与整窗失效，不代表状态更新是 O(1)。
- 真实 GPU/窗口呈现耗时与高 DPI 多显示器性能仍为 **NOT VERIFIED**。

快速烟雾模式（CI 使用，仅验证 harness 可运行、数值有限，不用于性能结论）：

```powershell
cargo bench --locked -p y901 --bench framework --features shaping -- --smoke
```

## Web release 体积基线

`scripts/web-build.ps1 -Profile release` 使用 `opt-level=z`、`LTO=fat` 与
`codegen-units=1`，并用 wasm-bindgen（0.2.129）移除 `name` 与 `producers` 段。
以下为 2026-12-26、Windows 11 x86_64、rustc 1.92.0 在 `0.16.0` 发布源码上的
实测值；脚本按每项约 15–20% 的回归余量执行硬门禁，超限时构建失败。

| Bundle | 实测 wasm | Release 预算 |
|---|---:|---:|
| `www/pkg` | 1,582,476 B（1.51 MiB） | 1.75 MiB |
| `www/pkg-a11y` | 1,919,322 B（1.83 MiB） | 2.1 MiB |
| `www/pkg-shaping` | 2,208,175 B（2.11 MiB） | 2.5 MiB |
| `www/pkg-webgl` | 1,678,258 B（1.60 MiB） | 1.9 MiB |

启用 LTO 与单 CGU 前，同样输入的四项为 1,673,686 / 2,034,231 / 2,358,579 /
1,771,435 B；release 优化使体积分别下降约 5.4% / 5.6% / 6.4% / 5.3%。
`0.15.0` 的旧基线（1,233,673 / 1,527,984 / 1,914,748 / 1,299,487 B）属于
上一发布版本；`0.16.0` 新增了 13-crate 工程面、控件/Theme/a11y/WebGL 路径，
因此预算按当前实测基线重设，而不是继续套用旧版本数字。

`www/pkg-a11y-editable` 是实验性包，不进入发布预算矩阵。`-DevTools` 与
`-Profile release` 组合会直接失败，调试导出不得进入发布产物。

## 缓存容量边界与退化行为（2026-12-27）

下表是当前工作树中文本、字体与布局缓存的**单实例**容量契约。预算按估算
retained bytes 计算（`size_of` + `String`/`Vec` capacity + 关联载荷），用于
防止无界增长，并避免单条超长文本把热缓存整体冲刷掉。它不是进程 RSS 硬上限：
不包含分配器元数据、`Arc` 共享字体资源、GPU/驱动内存、窗口帧缓冲或控件树
自身状态；多窗口与多控件会按实例数累加。

| 结构 | 容量边界 | 超限/退化行为 |
|---|---|---|
| UI `TextLayoutCache`（单控件） | 1 条，估算 ≤ 2 MiB | 超限新布局仍正常返回，但不替换既有缓存项；后续调用重新计算 |
| UI `ProportionalEngine` `LayoutCache` | 默认 64 条，总 ≤ 4 MiB，单条 ≤ 1 MiB | 单条超限不缓存；总预算超限按 LRU 淘汰最旧项；`clear_layout_cache` 同步清零字节账本 |
| Soft/Win32 shaped 布局缓存 | 64 槽，总 ≤ 4 MiB，单条 ≤ 1 MiB（共享常量） | 单条超限仍返回本次布局但不入缓存；总预算超限按 `last_used` 淘汰最旧项；同槽哈希碰撞在有空槽时继续保留 |
| 字体引擎 `key_cache`（`char → GlyphKey`） | 4096 项 | 到达高水位整体清空并重新解析 |
| 字体引擎字形元数据缓存 | 16,384 项；图集固定 2048×2048 RGBA（16 MiB） | 先按既有 LRU 驱逐；当前帧 pinned 且无法驱逐时拒绝新字形（返回 `None`） |
| fallback plan 缓存 | 8 条，总 ≤ 2 MiB，单条 ≤ 512 KiB | 超限计划仍返回正确结果但不缓存；总预算超限按 FIFO 淘汰最旧项 |
| sequence support 缓存 | 1024 条，单条键 ≤ 4 KiB | 超限 key 不缓存；条目满时整体清空 |
| script layout 缓存 | 256 条 | 条目满时整体清空 |
| styled face chain 缓存 | 32 条，总 ≤ 1 MiB，单条 ≤ 64 KiB | 超限请求仍解析并返回但不缓存；总预算超限按 FIFO 淘汰最旧项 |
| Soft coverage 缓存 | 4096 项 | 到达高水位整体清空 |
| 文本编辑撤销历史 | 4 MiB 文本字节 | 超出后裁掉最旧快照（至少保留 1 条） |

退化语义与边界：

- 超预算的布局/计划仍在**本次调用**返回正确结果，只放弃缓存；缓存未命中
  表现为下一次调用重新 shaping/布局，不改变布局正确性或 caret/selection 几何。
- 预算单位是**估算 retained bytes**，不是实测分配量或进程 RSS；缓存实际占用
  可能因分配器取整、容量增长策略和共享 `Arc`（如 `FontContext`/`FaceSlot`、
  `ProportionalEngine` 外部 metrics）偏离估算。
- 状态均为**按实例**限制：每个 shaped 后端实例（每窗口/每后端）各自最多保留
  4 MiB 的 shaped 布局缓存；多控件各自持有的 `TextLayoutCache` 也按控件计数，
  因此长期进程内存上限需要按窗口数/控件数单独评估，不能由本表直接推出。
- 缺字/替身**完整计数表**（`missing_glyph_counts`/`substituted_glyph_counts`）
  按既有诊断契约保留精确计数，仅日志条数受限；它们随遇到的**不同字符/字符对**
  增长，不随绘制次数增长。
- 已由单测直接覆盖预算退化的路径：`proportional.rs` 的
  `layout_cache_enforces_byte_budget_and_skips_oversized_entries` /
  `layout_cache_replacement_rechecks_total_byte_budget`、
  `text_layout.rs` 的 `oversized_entry_does_not_replace_existing_layout_cache_entry`、
  `soft.rs` 的
  `shaped_layout_cache_budget_rejects_oversized_entry_and_evicts_oldest` /
  `coverage_cache_clears_at_high_water_mark`、`font_engine/engine.rs` 的
  `glyph_key_cache_resets_at_capacity_instead_of_growing` /
  `sequence_probe_cache_skips_oversized_cluster_keys` /
  `glyph_cache_capacity_rejects_new_glyph_when_all_entries_are_frame_pinned`。
- **未验证**：真实长期常驻进程的 RSS/分配器压力曲线、多窗口/多控件实例累计
  上限、GPU/驱动侧资源上限，以及 Win32 shaped 缓存测试在真实 Windows 上的
  运行（本轮仅完成 `x86_64-pc-windows-msvc` 编译检查）。

## 已知成本与未验证项

- 未启用 `shaping` 时文本走等宽 cell 兼容路径，速度更稳但不支持比例排版。
- 启用 `shaping` 后，首次整形和字体回退有冷启动成本，后续依赖缓存。
- 浏览器整屏动画仍受 CPU 软光栅限制；静止和多窗口局部更新是主要优化目标。
- 本轮没有在真实 GPU 设备上测量 D3D11、EGL/GLES3 或 WebGL2 的帧时间；上述
  `render.gpu_scene.record_256` 与 `render.gpu_upload.d3d_atlas_patch_stage`
  只测 CPU 侧场景录制与上传前 patch 打包，不包含设备传输或呈现。真实 GPU
  上传/上屏、窗口到呈现的帧延迟、浏览器和读屏器性能验收为 **NOT VERIFIED**。
- 彩色字形、复杂脚本和极长文本仍未做穷尽性能验证。

相关文档：

- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [performance/BENCHMARKS.md](performance/BENCHMARKS.md)
- [RENDERER.md](RENDERER.md)
- [FRAMEWORK.md](FRAMEWORK.md)
- [WASM.md](WASM.md)
