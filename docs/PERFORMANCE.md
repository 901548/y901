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

## 微基准基线（2026-12-22）

测试对象是仓库内置的无依赖微基准 `crates/y901/benches/framework.rs`：

```powershell
cargo bench --locked -p y901 --bench framework --features shaping
```

环境与配置：

- 日期：2026-12-22（Asia/Shanghai）。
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
| `ui.layout.100_widgets` | 200 | 0.012 | 0.060 | 稳定缓存的 100 控件树布局请求；不等于冷布局成本 |
| `ui.text_buffer.edit_undo` | 200 | 0.108 | 0.541 | 文本替换、词移动、撤销组合 |
| `ui.tree.add_remove_1_of_100` | 200 | 0.938 | 4.688 | 100 控件树中交替增删 1 个 Button（`add_node`/`remove_node`），不含随后 relayout |
| `render.glyph_raster.16px` | 200 | 72.917 | 364.583 | 对固定拉丁文本逐字符光栅化 |
| `render.glyph_cache_hit` | 200 | 1.039 | 5.194 | 预热后的字形缓存命中 |
| `render.soft.fill_rect_256` | 200 | 269.118 | 1345.591 | 512×512 软缓冲清屏并填充 256 个半透明矩形 |
| `render.soft.draw_text` | 200 | 3.140 | 15.698 | 512×128 软缓冲绘制固定文本 |
| `render.gpu_scene.record_256` | 200 | 0.893 | 4.465 | 仅录制 256 个矩形到 `GpuScene`，不包含 GPU 上屏 |
| `ui.theme.style_lookup_40` | 200 | 0.081 | 0.405 | 8 个角色 × 5 个状态的主题查找 |
| `render.shape.mixed_sentence` | 200 | 32.065 | 160.324 | 拉丁/阿拉伯/天城文/中文混合句子 shaping |

快速烟雾模式（CI 使用，仅验证 harness 可运行、数值有限，不用于性能结论）：

```powershell
cargo bench --locked -p y901 --bench framework -- --smoke
```

## Web release 体积基线

`scripts/web-build.ps1 -Profile release` 使用 `opt-level=z`，并用 wasm-bindgen
移除 `name` 与 `producers` 段。以下为 2026-12-19、rustc 1.92.0 的实测值；
脚本按每项约 20–30% 的回归余量执行硬门禁，超限时构建失败。

| Bundle | 实测 wasm | Release 预算 |
|---|---:|---:|
| `www/pkg` | 1,233,673 B（1.18 MiB） | 1.5 MiB |
| `www/pkg-a11y` | 1,527,984 B（1.46 MiB） | 1.75 MiB |
| `www/pkg-shaping` | 1,914,748 B（1.83 MiB） | 2.25 MiB |
| `www/pkg-webgl` | 1,299,487 B（1.24 MiB） | 1.5 MiB |

`www/pkg-a11y-editable` 是实验性包，不进入发布预算矩阵。`-DevTools` 与
`-Profile release` 组合会直接失败，调试导出不得进入发布产物。

## 已知成本与未验证项

- 未启用 `shaping` 时文本走等宽 cell 兼容路径，速度更稳但不支持比例排版。
- 启用 `shaping` 后，首次整形和字体回退有冷启动成本，后续依赖缓存。
- 浏览器整屏动画仍受 CPU 软光栅限制；静止和多窗口局部更新是主要优化目标。
- 本轮没有在真实 GPU 设备上测量 D3D11、EGL/GLES3 或 WebGL2 的帧时间；上述
  `render.gpu_scene.record_256` 只测 CPU 侧场景录制。真实 GPU、浏览器和读屏器
  性能验收为 **NOT VERIFIED**。
- 彩色字形、复杂脚本和极长文本仍未做穷尽性能验证。

相关文档：

- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [RENDERER.md](RENDERER.md)
- [FRAMEWORK.md](FRAMEWORK.md)
- [WASM.md](WASM.md)
