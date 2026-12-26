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
| 布局 | `LayoutCache` 的 fresh 条件包含 constraints、layout_version、dirty、scale bits 与 font_revision |
| 渲染 | 软件光栅器 + 96 字节实例流 + 裁剪/脏区 |
| 字形 | 字形 atlas、LRU、按字体/字号/整形上下文分桶 |
| 文本 | 行盒缓存，键包含文本、样式、宽度和 shaping 参数 |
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
| `ui.layout.100_widgets` | 200 | 0.015 | 0.077 | 稳定缓存的 100 控件树布局请求（缓存命中） |
| `ui.layout.100_widgets.width_change` | 200 | 5.234 | 26.172 | 视口宽度在 1280/1279 间交替，强制 100 控件树重新布局 |
| `ui.text_buffer.edit_undo` | 200 | 0.053 | 0.264 | 文本替换、词移动、撤销组合 |
| `ui.tree.add_remove_1_of_100` | 200 | 0.812 | 4.061 | 100 控件树中交替增删 1 个 Button（`add_node`/`remove_node`），不含随后 relayout |
| `render.glyph_raster.16px` | 200 | 60.835 | 304.177 | 对固定拉丁文本逐字符光栅化 |
| `render.glyph_cache_hit` | 200 | 1.038 | 5.188 | 预热后的字形缓存命中（定时区间内为 100% 命中场景） |
| `render.soft.fill_rect_256` | 200 | 247.856 | 1239.281 | 512×512 软缓冲清屏并填充 256 个半透明矩形 |
| `render.soft.draw_text` | 200 | 3.077 | 15.387 | 512×128 软缓冲绘制固定文本 |
| `render.soft.frame_512x512` | 200 | 41.714 | 208.572 | 512×512 整帧：清屏、64 个半透明矩形与一段文本 |
| `render.soft.dirty_frame_64x64` | 200 | 1.867 | 9.335 | 同一缓冲上仅清理并重绘 64×64 脏区 |
| `render.text_layout_cache_hit.mixed` | 200 | 0.021 | 0.102 | 预热后的混合脚本 shaped 文本布局缓存命中 |
| `render.gpu_scene.record_256` | 200 | 0.855 | 4.275 | 录制 256 个矩形并完成 `GpuScene::finish`；不包含 GPU 上屏 |
| `render.gpu_upload.d3d_atlas_patch_stage` | 200 | 0.295 | 1.476 | 把字形图集脏矩形按行压紧到连续 patch 缓冲区；不含驱动传输 |
| `ui.theme.style_lookup_40` | 200 | 0.083 | 0.417 | 8 个角色 × 5 个状态的主题查找 |
| `render.shape.mixed_sentence` | 200 | 26.067 | 130.336 | 拉丁/阿拉伯/天城文/中文混合句子 shaping |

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

快速烟雾模式（CI 使用，仅验证 harness 可运行、数值有限，不用于性能结论）：

```powershell
cargo bench --locked -p y901 --bench framework -- --smoke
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
- [RENDERER.md](RENDERER.md)
- [FRAMEWORK.md](FRAMEWORK.md)
- [WASM.md](WASM.md)
