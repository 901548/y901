# Y901 框架验收凭证

本验收矩阵汇总的是带日期的运行记录，不表示每次提交均重新执行。Windows 数字口径最近更新于 2026-12-03：
默认测试 **1645 passed / 0 failed / 77 ignored**；包含 ignored 的完整运行 **1722 passed / 0 failed**。
唯一计数数据源为 [numbers.txt](evidence/numbers.txt)，baseline 见
[test-baseline.txt](evidence/test-baseline.txt)。Linux 数字在 2026-12-03 全量复测；
Linux 复测结果为 **1606 passed / 0 failed / 40 ignored / 229 targets**，证据见下方新日志及
[linux-numbers.txt](evidence/linux-numbers.txt)。

2026-12-03 三平台 GPU 适配后，Windows 继续使用 D3D11 实例化场景；X11 新增运行期
`dlopen` EGL/GLES3 实例化场景与整窗 CPU 回退；Web 的可选 `webgl` 路径不再只是纹理
上屏，而是与桌面共用 96 字节实例布局。Web GPU 验收使用有界像素比较（单通道容差 2、
显著差异 ≤3%），不再声称 GPU SDF/gamma 抗锯齿与 CPU 光栅逐像素相等。
X11 最终收口了 EGL current context/surface 生命周期：窗口销毁后动态调用
`eglReleaseThread`（不可用时回退 `eglMakeCurrent(NO_*)`），每帧提交先绑定本窗口
上下文，Drop 时切回自身上下文再删 GL 资源，因此连续建窗与同线程多窗口不再泄漏
current 资源或串写别的 surface。Web 的瞬态图集/图片上传失败不再永久禁用场景，
下一帧会请求全量图片重传；片元 shader 编译失败也会释放已创建的顶点 shader。

## 结果

| 口径 | 数量 |
|---|---|
| `cargo test --workspace --offline`（默认，跳过 `#[ignore]`） | **1645 passed / 0 failed / 77 ignored** |
| `cargo test --workspace --offline -- --include-ignored` | **1722 passed / 0 failed** |

`include_ignored=1722`（唯一来源 `docs/evidence/numbers.txt`；该数来自实际 `--include-ignored` 运行，而非默认通过数与 ignored 数相加的推算）。

`#[ignore]` 用例的构成见下表（总数以 `docs/evidence/numbers.txt` 为准）。

| 类别 | 已核对数量 | 用例 |
|---|---:|---|
| GPU / D3D11 依赖 | **13** | `snapshot_harness` ×10、`soft_matches_d3d_within_antialiasing_tolerance`、`pixel_statistics_and_png_baseline`、`rebuild_reuploads_atlas` |
| DirectWrite 对拍 | **2** | `compare_with_directwrite_l1_l2`、`l2_best_shift_diagnostic` |
| 性能基准 | **35** | ui 14（`perf_bench` ×7、`perf_dispatch_alloc` ×4、`layout_bench`、`perf_alloc`、`rev_snapshot`）、widgets 1（`text_area_large_document_perf`）、win32 8（`perf_bench` ×3、`present_bench`、`breakdown_rasterize_vs_atlas_insert`、`cold_start_500_cjk_glyphs`、`all_phases_reference_cost`、`soft_fill_rate_1280x800`）、render 12（`cjk_cold_start` ×3、`mip_latin` ×3、`perf_texture_alloc` ×3、`which_method_is_closer_to_supersampled_truth`、`soft_text_perf` ×2） |
| 调试探针 | **5** | `debug_print_glyphs`、`debug_crossings_for_a`、`debug_print_cjk_frames`、`occupancy_matches_glyph_count_sanity`、`probe_orientation_and_channels` |
| 压力测试 | **1** | `forced_eviction_thrash_measurement`（图集 eviction 抖动） |
| 真实窗口 / GDI | **1** | `native_popup_window_geometry_input_focus_and_cleanup`（owner / 扩展样式 / 跨客户区点击 / 失焦销毁 / HWND 无残留） |
| **本表已分类合计** | **57** | 依据当前列出的名称计算；与全仓 ignored=77 相差 20 条未在本分类表盘点（其中 2 条是 `layout_profile` 的剖析用例）。总数以 `docs/evidence/numbers.txt` 为准。 |

## GPU 像素验收用例（真机 D3D11，全部 ok）

> **三个口径别混淆**（此前标题只写"8 个/7 个"，与另外两个数互相矛盾）：
> 本表列的是 **8 条按像素/解析真值断言的用例**；`snapshot_harness.rs` **文件里共 10 条
> `#[ignore]`**（另有 2 条是纯诊断/确定性自检）；全仓 `ignored=77` 是**所有 crate 的
> `#[ignore]` 总数**（含性能基准、DirectWrite 对拍、调试探针），不是本表。


| 用例 | 验证内容 |
|---|---|
| `snapshot_harness_is_deterministic` | 同一棵树两次绘制哈希相等 |
| `gradient_matches_math_at_45_degrees` | 45° 渐变逐像素对齐解析解（1106 点，≤0.0050） |
| `round_rect_sdf_matches_math` | 圆角矩形 SDF（内部 22840 / 边界带 708） |
| `round_stroke_draws_ring_only` | 描边只在轮廓带（1430），内部不被填充（3494） |
| `gradient_round_rect_matches_math` | 圆角渐变叠加（2652 点，≤0.0089 + 四角裁切） |
| `invalidate_rect_partial_equals_full` | 局部标脏重绘 == 整窗重绘（逐字节 0 差异） |
| `two_disjoint_dirty_rects_match_full_redraw` | 两块不相邻脏区 == 整窗重绘（逐字节 0 差异） |
| `grid_with_images_is_not_blank_on_gpu` | Grid + 4 图片不再整帧空白（62 381 种颜色；四象限主色命中） |

2026-11-22 复跑（Windows 本机 150% DPI）：`snapshot_harness` 的 10 条 `#[ignore]` 用例全部 ok。
其中 `invalidate_rect_partial_equals_full` 在复跑时先红（740 字节差异，首个差异在行底线下一行）：
用例把流式行框写死为 20px，而 150% 下 16 号字的物理行高是 24px，行框比字形矮 4px，
溢出的像素落在框架 2px 最小外扩之外。根因是**用例的 DPI 假设过期**（注释按 125% 写的），
不是渲染错；现已改为按 `TextMetrics::line_height` 取行框高度，100%/125%/150% 通用。

## 双平台验证矩阵（Windows 2026-11-26；Linux 2026-11-26）

Windows 门禁与 Linux 验收是**两套独立证据**：`gate.ps1` 只跑在 Windows 上，
`#[cfg(unix)]` 代码与 X11 运行时只能靠 `scripts/linux-verify.sh`（Xvfb）覆盖。
两张表分开写，是为了让"哪边的数就是哪边的"一眼可查（混在一行会被 doc 检查判为口径不明）。

### Windows（gate.ps1）

| 检查 | 结果 |
|---|---|
| 默认测试 | **1645 passed / 0 failed / 77 ignored**（229 个测试目标） |
| `--include-ignored` | **1722 passed / 0 failed** |
| clippy / fmt / `missing_docs` | 0 warning / clean / 0 |
| 像素哈希 | `0xF7455CCE7781A864` / 400×220 |
| `cargo audit` | 0 漏洞 |
| TextArea 大文档 | 20k 逻辑行 / 60,001 可视行，全量重排三轮中位数 **4.3653ms**（首轮 6.5257ms，再降 33.1%）；行定位 16–18ns；证据 [perf-textarea-large-document-final2-2026-12-03.log](evidence/perf-textarea-large-document-final2-2026-12-03.log) |
| 软渲染文字 | sized 整屏：无裁剪 **1.362ms → 0.920ms**（−32.5%），带裁剪 **1.365ms → 0.924ms**（−32.3%）；shaped **32.880ms → 1.044ms**（无裁剪，−96.8%，31.5×）/ **33.525ms → 1.051ms**（带裁剪，−96.9%，31.9×）；平坦文本单次 shaped 度量 **0.259ms → 0.067µs**。证据 [sized](evidence/perf-soft-text-glyphcache-2026-12-03-run1.log) / [shaped](evidence/perf-shaped-text-glyphcache-2026-12-03-run1.log) / [度量](evidence/perf-shaped-measure-cache-single-2026-12-03-runs.log) |
| Win32 批次/脏区复用 | `build_batches` 写入复用 `Vec<Batch>`，单测验证 gap/image/gap 顺序、零长度标记与容量足够时指针不移动；`render_batched_timed` 直接借用脏区列表，不再每帧 `clone`；诊断开关改为 `OnceLock` 缓存。证据 [win32-hotpath-reuse-2026-12-03.log](evidence/win32-hotpath-reuse-2026-12-03.log) |
| 完整门禁 | **GATE OK (CACHED DB 0.4d; offline audit)**（1645 passed / 0 failed；GitHub advisory-db 刷新失败后回退 0.4 天缓存，0 漏洞，7 条允许 warning）；证据 [gate-x11-popup-grab-retry-v0.9.0.log](evidence/gate-x11-popup-grab-retry-v0.9.0.log) |
| 打包 | **12/12 crate 可打包**；证据 [packaging-tree-aria-final-2026-12-03.log](evidence/packaging-tree-aria-final-2026-12-03.log) |
| 发布结果 | **`0.9.0` 已发布**：release commit `0f72999`、tag `v0.9.0` 已推送，12/12 crate 在 crates.io 为 `0.9.0` 且未 yank，[GitHub Release](https://github.com/901548/y901/releases/tag/v0.9.0) 已创建；发布前自动项全 PASS。证据 [publish-v0.9.0-2026-12-04.log](evidence/publish-v0.9.0-2026-12-04.log)、[crates-io-v0.9.0-2026-12-04.log](evidence/crates-io-v0.9.0-2026-12-04.log)、[github-release-v0.9.0-2026-12-04.log](evidence/github-release-v0.9.0-2026-12-04.log)、[release-readiness-x11-popup-grab-retry-v0.9.0-offline.log](evidence/release-readiness-x11-popup-grab-retry-v0.9.0-offline.log) |
| 发布后验证 | 外部 consumer 默认依赖图不含终端依赖，`terminal` feature 正常编译；docs.rs `0.9.0` 文档页 HTTP 200。证据 [downstream-consumer-v0.9.0-2026-12-04.log](evidence/downstream-consumer-v0.9.0-2026-12-04.log)、[docsrs-v0.9.0-2026-12-04.log](evidence/docsrs-v0.9.0-2026-12-04.log) |

### Web（真实无头 Chrome / CDP + Firefox/WebKit Playwright）

| 检查 | 结果 |
|---|---|
| `scripts/web-smoke.ps1` 全量真实 Chrome smoke | **PASS（21 步）**（渲染、HiDPI、ResizeObserver、剪贴板、真实 Ctrl+C/V、Meta/Cmd、Space、AltGr、点击/键盘、焦点隔离、blur/focus、单/双指触摸 pointer、pointercancel、高频 pointermove 合并 48→1、HiDPI 滚轮、同帧滚轮合并 32→1 且 delta 累加、IME / 密码 IME AXTree、compositionend 去重、keyup/repeat、FileDrop 元数据、ARIA 镜像、ARIA 节点委托 click 激活真实控件（命令恰 +1、焦点仍 `y901-ime`）、`treeitem` 默认激活先选择再展开/折叠（可见项 2→4→2）且焦点不离开 IME、焦点代理、Tab 遍历、表格 / TreeView / ListView / Tabs / ComboBox / MenuBar / ContextMenu / Dialog 键盘与焦点、多 canvas/runtime 隔离与重挂载、非安全上下文剪贴板双向回环、CDP 剪贴板权限拒绝下 `writeText` reject 被捕获且 `unhandledrejection=0`、开发者统一诊断快照 / 按需帧统计 / 关闭即清空旧样本、可点击语义树标签（`role:` / `action:` / `state:` / `prop:` / `@focused`）、`queryTree` 字符串 / 对象 / 谓词查询、`filterTree` 与 `role:` 过滤隐藏 / 清空恢复、选中节点派发显式 action（页面按钮与 API 都使 Host 命令恰 +1，未知节点 / 未声明 action / 缺参或错类型参数被拒绝且无副作用）、容量 64 的事件/命令轨迹（滚轮、`save` 命令、页面按钮清空）、Tabs `select(index)` 切页、ContextMenu / Overlay 带参 action、Web Tick 心跳 / Spinner-Skeleton 像素变化、可选 WebGL2 实例化场景（场景就绪、空闲零 GPU 提交、输入后实例/实际绘制/批次/图集计数非零）、有界像素对拍、`WEBGL_lose_context` 资源重建与恢复后回到 GPU 场景） |
| 2026-12-03 最终 Chrome smoke 证据 | [web-smoke-tree-aria-final-2026-12-03.log](evidence/cross-platform/web-smoke-tree-aria-final-2026-12-03.log) |
| `y901-backend-web --features a11y` 单测 | **109 lib + 8 golden passed / 0 failed**；证据 [web-feature-tests-tree-aria-final-2026-12-03.log](evidence/web-feature-tests-tree-aria-final-2026-12-03.log) | <!-- counts-exempt -->
| `y901-backend-web --features webgl` 单测 | **92 lib + 8 golden passed / 0 failed**；证据 [web-feature-tests-tree-aria-final-2026-12-03.log](evidence/web-feature-tests-tree-aria-final-2026-12-03.log) | <!-- counts-exempt -->
| binding golden | **8 passed / 0 failed** |
| Firefox / WebKit Playwright 矩阵 | **PASS**：Firefox 159.0 与 WebKit 27.2 均通过交互 / Tab+ARIA / ARIA 节点激活（`ariaActivate=save/1`）/ Fullscreen 进入退出 / 多实例，以及当前 WebGL2 实例化场景（157 实例 / 1 批次、空闲 `gpuFrames`/`uploadedFrames` 增量为 0、真实输入后回到场景、`WEBGL_lose_context` 丢失/恢复/重建 1 次）。WebKit 外写系统剪贴板为明确 **SKIP**（MiniBrowser，不是 Safari）。无手势 Fullscreen 拒绝子项因 Playwright 自动激活而 **SKIP**，仅 Chrome/CDP 覆盖。treeitem 默认展开/折叠仍只在 Chrome/CDP 覆盖。当前场景复验 [web-cross-browser-2026-12-03-tree-aria-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log) |
| 本轮复合控件 / 浮层 / 触摸 / ARIA 激活 / 指针与滚轮合并 / 剪贴板 / 多实例 / WebGL2 证据 | [web-composites-keyboard-2026-12-01.log](evidence/cross-platform/web-composites-keyboard-2026-12-01.log) / [web-overlays-keyboard-2026-12-01.log](evidence/cross-platform/web-overlays-keyboard-2026-12-01.log) / [web-touch-2026-12-01.log](evidence/cross-platform/web-touch-2026-12-01.log) / [web-aria-activation-2026-12-02.log](evidence/cross-platform/web-aria-activation-2026-12-02.log) / [web-pointer-coalesce-2026-12-02.log](evidence/cross-platform/web-pointer-coalesce-2026-12-02.log) / [web-wheel-coalesce-2026-12-02.log](evidence/cross-platform/web-wheel-coalesce-2026-12-02.log) / [web-clipboard-multitouch-2026-12-01.log](evidence/cross-platform/web-clipboard-multitouch-2026-12-01.log) / [web-clipboard-degrade-2026-12-02.log](evidence/cross-platform/web-clipboard-degrade-2026-12-02.log) / [web-smoke-2026-12-01-multi.log](evidence/cross-platform/web-smoke-2026-12-01-multi.log) / [web-smoke-2026-12-01-webgl.log](evidence/cross-platform/web-smoke-2026-12-01-webgl.log) / [web-smoke-2026-12-01-webgl-context-recovery.log](evidence/cross-platform/web-smoke-2026-12-01-webgl-context-recovery.log) |
| 开发者调试 / 语义树标签 / action 派发 / 事件轨迹证据 | [web-debug-devtools-2026-12-02.log](evidence/cross-platform/web-debug-devtools-2026-12-02.log) / [web-param-action-2026-12-02.log](evidence/cross-platform/web-param-action-2026-12-02.log) / [web-smoke-2026-12-02-trace.log](evidence/cross-platform/web-smoke-2026-12-02-trace.log) |
| Web GPU 场景证据 | 真实 Chrome + SwiftShader：`renderer=webgl2`、`first=full`、空闲 `gpuFrames`/`uploadedFrames` 不增长、输入后 157 实例/157 绘制/1 批次/616 B 图集上传；丢失/恢复 `lost=1 restored=1 rebuilds=1`，恢复后回到场景。恢复前后显著差异 1.70%，WebGL2/2D 为 1.92%（单通道容差 2，阈值 3%）；多纹理页实测 5 批次 / 74 绘制，与 2D 差异 1.3646% [web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log) |
| Web 多纹理批次证据 | `webgl-batches.html` 在真实 Chrome 中实测 `renderer=webgl2`、`batches=5`（期望 ≥5）、`drawn=74`，文本输入 `admin → adminZ`；WebGL2 与 2D 基线显著差异 **1.3646%**（单通道容差 2，阈值 3%）。证据 [web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log) |
| Web 2D 通道与纹理回退证据 | 2D 使用 `chunks_exact(4)` BGRA→RGBA（32 位变体在宿主机与 Node/V8 都更慢，已弃用）；WebGL2 场景 shader 编译失败时保留同一上下文的 BGRA 纹理上屏；[wasm32 微基准](evidence/web-bgra-swap-microbench-2026-12-02.log) / [历史纹理路径复验](evidence/cross-platform/web-smoke-2026-12-02-terminal-split.log) |
| Web Tick 心跳证据 | [web-smoke-2026-12-02-web-tick.log](evidence/cross-platform/web-smoke-2026-12-02-web-tick.log) |
| 跨浏览器证据 | [web-cross-browser-2026-12-03-tree-aria-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log) / [web-cross-browser-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-gpu-batches-final.log) / [web-cross-browser-2026-12-03-gpu-scene-cache.log](evidence/cross-platform/web-cross-browser-2026-12-03-gpu-scene-cache.log) / [web-cross-browser-2026-12-02-bgra-swizzle.log](evidence/cross-platform/web-cross-browser-2026-12-02-bgra-swizzle.log) / [web-cross-browser-2026-12-01.log](evidence/cross-platform/web-cross-browser-2026-12-01.log) / [web-cross-browser-2026-12-02-clipboard-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-clipboard-fix.log) / [web-cross-browser-2026-12-02-pointer-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log) / [web-cross-browser-2026-12-02-wheel-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log) / [web-cross-browser-2026-12-02-aria-activation.log](evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log) |

### Linux（Ubuntu 22.04 / WSL2 + Xvfb；scripts/linux-verify.sh）

| 检查 | 结果 |
|---|---|
| Linux 默认测试（`xvfb-run cargo test --workspace`） | **1606 passed / 0 failed / 40 ignored**（229 个测试目标） |
| Linux x11 `check --all-targets` | exit 0 |
| Linux x11 `golden` | 37 passed / 0 failed |
| Linux `xvfb-run real_window` | 25 passed / 0 failed / 2 ignored（含 XDND 四步链路、Leave 不关窗、FocusIn/FocusOut、wheel/side buttons、repeat、TARGETS ATOM、X11 原生弹层独立窗口 / 指针抓取 / 鼠标回灌 / 抓取冲突退避重试与自动恢复 / 失焦关闭 / 资源清理） |
| Linux X11 原生弹层专项 | 独立 `override-redirect` 窗口，`TranslateCoordinates` 位置无漂移，打开后持有 `GrabPointer`，弹层内外 ButtonPress/Release 坐标回灌正确，抓取冲突时继续显示并跳过全局抓取，按 100ms→2s 退避重试，外部释放后自动恢复抓取，主窗口失焦关闭，关闭后抓取释放且窗口资源清理；证据 [linux-x11-native-popup-grab-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-grab-2026-12-03.log)、[linux-verify-2026-12-04.log](evidence/cross-platform/linux-verify-2026-12-04.log) |
| Linux X11 GPU 场景 | `gpu_scene_x11` **4 passed / 0 failed**（弹层合入后复验）、`protocol_and_resize` **10 passed / 0 failed**；llvmpipe + Xvfb 下覆盖多纹理批次、真实提交到达 X server、连续重建 5 个窗口与双窗口像素隔离；GPU 证据 [linux-x11-native-popup-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-gpu-2026-12-03.log)，`protocol/resize` 见 [linux-x11-tree-aria-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-tree-aria-gpu-2026-12-03.log) |
| Linux x11 `clippy --all-targets -- -D warnings` | exit 0（补上 Windows 门禁看不到的 `#[cfg(unix)]` 代码） |
| Linux `render stroke_round_aa` / `extras sgr_reverse` / `ui+widgets` / `full workspace` | 全部 exit 0（脚本汇总 11/11） |
| Linux `y901-render --features shaping --lib` 定向 | **142 passed / 0 failed / 1 ignored**；覆盖 shaped 布局缓存、LUT 键、字形贴图与 SIMD/标量逐像素对拍，证据 [linux-shaping-glyphcache-2026-12-03.log](evidence/cross-platform/linux-shaping-glyphcache-2026-12-03.log) | <!-- counts-exempt -->

> 该表当前值来自 2026-12-03 全量复测；2026-12-04 追加的 9 步快速复验
> （`real_window` 25+2 ignored，含抓取冲突自动恢复）不替换全量计数。
> 更早的 2026-11-22 **第三次**复测
> （TextArea 加入后重跑）为 1054 项，比第二次的 1035 多 19 条（18 条 TextArea
> 用例 + 1 条 doctest）。
> 更早的首次 1031（Web ARIA 接线前）见 git 历史与本文件旧版本。

> Linux 当前最终证据：[`linux-verify-2026-12-03.log`](evidence/cross-platform/linux-verify-2026-12-03.log)
> 与 [`linux-x11-tree-aria-gpu-2026-12-03.log`](evidence/cross-platform/linux-x11-tree-aria-gpu-2026-12-03.log)
> 以及 [`linux-shaping-glyphcache-2026-12-03.log`](evidence/cross-platform/linux-shaping-glyphcache-2026-12-03.log)；
> 下方“Linux 本轮证据”长链保留上一轮 layout-cache 快照，用于历史追溯。

Linux 历史证据（更早）：[`linux-verify-2026-11-29-column-headers.log`](evidence/cross-platform/linux-verify-2026-11-29-column-headers.log)，上一轮 [`linux-verify-2026-11-29-table-active-cell.log`](evidence/cross-platform/linux-verify-2026-11-29-table-active-cell.log)，上一轮 [`linux-verify-2026-11-29-perf-guards.log`](evidence/cross-platform/linux-verify-2026-11-29-perf-guards.log)，上一轮 [`linux-verify-2026-11-29-textarea-listview.log`](evidence/cross-platform/linux-verify-2026-11-29-textarea-listview.log)，上一轮 [`linux-verify-2026-11-28-table-tree-a11y.log`](evidence/cross-platform/linux-verify-2026-11-28-table-tree-a11y.log)，上一轮 [`linux-verify-2026-11-28-live-regions.log`](evidence/cross-platform/linux-verify-2026-11-28-live-regions.log)，上一轮 [`linux-verify-2026-11-28-a11y-labels.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-labels.log)，上一轮 [`linux-verify-2026-11-28-a11y-semantics.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-semantics.log)，上一轮 [`linux-verify-2026-11-28-tab-indent.log`](evidence/cross-platform/linux-verify-2026-11-28-tab-indent.log)，上一轮 [`linux-verify-2026-11-28-textinput-mip.log`](evidence/cross-platform/linux-verify-2026-11-28-textinput-mip.log)，上一轮 [`linux-verify-2026-11-28-frame-step.log`](evidence/cross-platform/linux-verify-2026-11-28-frame-step.log)，上一轮 [`linux-verify-2026-11-28-selection-paste.log`](evidence/cross-platform/linux-verify-2026-11-28-selection-paste.log)，上一轮 [`linux-verify-2026-11-28-table-columns.log`](evidence/cross-platform/linux-verify-2026-11-28-table-columns.log)，上一轮 [`linux-verify-2026-11-28-scroll-stick.log`](evidence/cross-platform/linux-verify-2026-11-28-scroll-stick.log)，上一轮 [`linux-verify-2026-11-28-virtualization.log`](evidence/cross-platform/linux-verify-2026-11-28-virtualization.log)，上一轮 [`linux-verify-2026-11-28-encode-props.log`](evidence/cross-platform/linux-verify-2026-11-28-encode-props.log)，上一轮 [`linux-verify-2026-11-28-zwj.log`](evidence/cross-platform/linux-verify-2026-11-28-zwj.log)，上一轮 [`linux-verify-2026-11-28-layout-props.log`](evidence/cross-platform/linux-verify-2026-11-28-layout-props.log)，上一轮 [`linux-verify-2026-11-27-dirty-bounds.log`](evidence/cross-platform/linux-verify-2026-11-27-dirty-bounds.log)，上一轮 [`linux-verify-2026-11-27-core-props.log`](evidence/cross-platform/linux-verify-2026-11-27-core-props.log)，上一轮 [`linux-verify-2026-11-27-win32-close.log`](evidence/cross-platform/linux-verify-2026-11-27-win32-close.log)，上一轮 [`linux-verify-2026-11-27-invalidation.log`](evidence/cross-platform/linux-verify-2026-11-27-invalidation.log)，上一轮 [`linux-verify-2026-11-27-hygiene.log`](evidence/cross-platform/linux-verify-2026-11-27-hygiene.log)，上一轮 [`linux-verify-2026-11-27-text-edit.log`](evidence/cross-platform/linux-verify-2026-11-27-text-edit.log)，上一轮 [`linux-verify-2026-11-27-cluster.log`](evidence/cross-platform/linux-verify-2026-11-27-cluster.log)，上一轮 [`linux-verify-2026-11-27-a11y.log`](evidence/cross-platform/linux-verify-2026-11-27-a11y.log)，上一轮 [`linux-verify-2026-11-27-lf.log`](evidence/cross-platform/linux-verify-2026-11-27-lf.log)。上一轮 [`linux-verify-2026-11-27-collector.log`](evidence/cross-platform/linux-verify-2026-11-27-collector.log)。上一轮 [`linux-verify-2026-11-27-ci-fix.log`](evidence/cross-platform/linux-verify-2026-11-27-ci-fix.log)。上一轮 [`linux-verify-2026-11-27-atlas-overflow.log`](evidence/cross-platform/linux-verify-2026-11-27-atlas-overflow.log)。上一轮 [`linux-verify-2026-11-26-popup-hit.log`](evidence/cross-platform/linux-verify-2026-11-26-popup-hit.log)。上一轮 [`linux-verify-2026-11-26-instance-capacity.log`](evidence/cross-platform/linux-verify-2026-11-26-instance-capacity.log)。上一轮 [`linux-verify-2026-11-26-soft-stats.log`](evidence/cross-platform/linux-verify-2026-11-26-soft-stats.log)（RenderStats A6：Win32 `--force-soft` 软路径埋点；Linux 侧用于确认无回归）。
Linux 本轮证据：[`linux-verify-soft-text-layout-cache-2026-12-03.log`](evidence/cross-platform/linux-verify-soft-text-layout-cache-2026-12-03.log)；上一轮 [`linux-verify-soft-text-atomic-2026-12-03.log`](evidence/cross-platform/linux-verify-soft-text-atomic-2026-12-03.log)，上一轮 [`linux-verify-2026-12-02.log`](evidence/cross-platform/linux-verify-2026-12-02.log)，上一轮 [`linux-verify-2026-12-01.log`](evidence/cross-platform/linux-verify-2026-12-01.log)，上一轮 [`linux-verify-2026-11-30.log`](evidence/cross-platform/linux-verify-2026-11-30.log)，上一轮 [`linux-verify-2026-11-29-column-headers.log`](evidence/cross-platform/linux-verify-2026-11-29-column-headers.log)，上一轮 [`linux-verify-2026-11-29-table-active-cell.log`](evidence/cross-platform/linux-verify-2026-11-29-table-active-cell.log)，上一轮 [`linux-verify-2026-11-29-perf-guards.log`](evidence/cross-platform/linux-verify-2026-11-29-perf-guards.log)，上一轮 [`linux-verify-2026-11-29-textarea-listview.log`](evidence/cross-platform/linux-verify-2026-11-29-textarea-listview.log)，上一轮 [`linux-verify-2026-11-28-table-tree-a11y.log`](evidence/cross-platform/linux-verify-2026-11-28-table-tree-a11y.log)，上一轮 [`linux-verify-2026-11-28-live-regions.log`](evidence/cross-platform/linux-verify-2026-11-28-live-regions.log)，上一轮 [`linux-verify-2026-11-28-a11y-labels.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-labels.log)，上一轮 [`linux-verify-2026-11-28-a11y-semantics.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-semantics.log)，上一轮 [`linux-verify-2026-11-28-tab-indent.log`](evidence/cross-platform/linux-verify-2026-11-28-tab-indent.log)，上一轮 [`linux-verify-2026-11-28-textinput-mip.log`](evidence/cross-platform/linux-verify-2026-11-28-textinput-mip.log)，上一轮 [`linux-verify-2026-11-28-frame-step.log`](evidence/cross-platform/linux-verify-2026-11-28-frame-step.log)，上一轮 [`linux-verify-2026-11-28-selection-paste.log`](evidence/cross-platform/linux-verify-2026-11-28-selection-paste.log)，上一轮 [`linux-verify-2026-11-28-table-columns.log`](evidence/cross-platform/linux-verify-2026-11-28-table-columns.log)，上一轮 [`linux-verify-2026-11-28-scroll-stick.log`](evidence/cross-platform/linux-verify-2026-11-28-scroll-stick.log)，上一轮 [`linux-verify-2026-11-28-virtualization.log`](evidence/cross-platform/linux-verify-2026-11-28-virtualization.log)，上一轮 [`linux-verify-2026-11-28-encode-props.log`](evidence/cross-platform/linux-verify-2026-11-28-encode-props.log)，上一轮 [`linux-verify-2026-11-28-zwj.log`](evidence/cross-platform/linux-verify-2026-11-28-zwj.log)，上一轮 [`linux-verify-2026-11-28-layout-props.log`](evidence/cross-platform/linux-verify-2026-11-28-layout-props.log)，上一轮 [`linux-verify-2026-11-27-dirty-bounds.log`](evidence/cross-platform/linux-verify-2026-11-27-dirty-bounds.log)，上一轮 [`linux-verify-2026-11-27-core-props.log`](evidence/cross-platform/linux-verify-2026-11-27-core-props.log)，上一轮 [`linux-verify-2026-11-27-win32-close.log`](evidence/cross-platform/linux-verify-2026-11-27-win32-close.log)，上一轮 [`linux-verify-2026-11-27-invalidation.log`](evidence/cross-platform/linux-verify-2026-11-27-invalidation.log)，上一轮 [`linux-verify-2026-11-27-hygiene.log`](evidence/cross-platform/linux-verify-2026-11-27-hygiene.log)，上一轮 [`linux-verify-2026-11-27-text-edit.log`](evidence/cross-platform/linux-verify-2026-11-27-text-edit.log)，上一轮 [`linux-verify-2026-11-27-cluster.log`](evidence/cross-platform/linux-verify-2026-11-27-cluster.log)，上一轮 [`linux-verify-2026-11-27-a11y.log`](evidence/cross-platform/linux-verify-2026-11-27-a11y.log)，上一轮 [`linux-verify-2026-11-27-lf.log`](evidence/cross-platform/linux-verify-2026-11-27-lf.log)。上一轮 [`linux-verify-2026-11-27-collector.log`](evidence/cross-platform/linux-verify-2026-11-27-collector.log)。上一轮 [`linux-verify-2026-11-27-ci-fix.log`](evidence/cross-platform/linux-verify-2026-11-27-ci-fix.log)。上一轮 [`linux-verify-2026-11-27-atlas-overflow.log`](evidence/cross-platform/linux-verify-2026-11-27-atlas-overflow.log)。上一轮 [`linux-verify-2026-11-26-popup-hit.log`](evidence/cross-platform/linux-verify-2026-11-26-popup-hit.log)。上一轮 [`linux-verify-2026-11-26-instance-capacity.log`](evidence/cross-platform/linux-verify-2026-11-26-instance-capacity.log)。上一轮 [`linux-verify-2026-11-26-soft-stats.log`](evidence/cross-platform/linux-verify-2026-11-26-soft-stats.log)（RenderStats A6：Win32 `--force-soft` 软路径埋点；Linux 侧用于确认无回归）。
同日的更早记录（按时间倒序，均在同目录）：`linux-verify-2026-11-26-web-stats.log`（A5 Web）、`linux-verify-2026-11-26-x11-stats.log`（A4 X11）、`linux-verify-2026-11-26-x11-encode.log`（X11 编码器长度）、`linux-verify-2026-11-26-atlas.log`（图集帧边界）、`linux-verify-2026-11-26-x11-deadline.log`（读取层 deadline）、`linux-verify-2026-11-26-x11-read.log`（半包重组 / `bytes_after`）、`linux-verify-2026-11-26-x11.log`（resize）、`linux-verify-2026-11-23.log`、`linux-verify-2026-11-22-s6.log`、`linux-verify-2026-11-22.log`。
命令：`CARGO_FLAGS=--offline bash scripts/linux-verify.sh`（Ubuntu 22.04 / WSL2 + Xvfb）。
2026-11-20 的历史记录保留为 [`linux-full-2026-11-20.log`](evidence/cross-platform/linux-full-2026-11-20.log)、
[`linux-verify-2026-11-20.log`](evidence/cross-platform/linux-verify-2026-11-20.log)，不可视为本轮证据。更早的 CentOS 7.9 记录见 [`linux-verify-2026-11-19.log`](evidence/cross-platform/linux-verify-2026-11-19.log)。

## Clippy

`cargo clippy --workspace --all-targets --offline`：**0 error / 0 warning**

## 性能

详见 **[PERFORMANCE.md](PERFORMANCE.md)**（官方白皮书）：
脏区合并 −230×、布局 −47%、图集与实例提交经实测确认不是瓶颈。

## 浮层架构（最终形态）

- 唯一机制：`UiTree::popups` + `ctx.request_popup` / `request_modal_popup`
- `Layer` 枚举、`Widget::layer()`、`layer_present`、`deferred` 回放**已删除**
- 绘制顺序 = 树序（父先子后、兄弟按序）；"画在最上层"由 popups 提供
- 模态语义 = `Widget::is_modal()`（与绘制层级解耦）
- 闭合环：浮层内容 `is_open() == false` → 浮层层自动塌
- Win32 / X11 实验性原生弹层：`Options::native_popups(true)` 与
  `PopupHosting::NativeWhenClipped` 只把最上层非模态、越出客户区的浮层交给
  独立表面；主窗口不重复绘制，鼠标坐标回灌同一棵树，失焦关闭，失败回退
  窗口内 Overlay。Win32 使用 owner-owned `WS_EX_NOACTIVATE` HWND，真实
  `ComboBox` 越界项可点击回写；X11 使用独立 `override-redirect` 窗口、连接与
  软光栅器，位置经 `TranslateCoordinates` 换算。两者都不复制控件 / 焦点 /
  语义树。Web 仍使用窗口内 Overlay。验收见
  `native_popup.rs`、`native_popup_win32.rs`、X11 `real_window.rs` 与
  `evidence/native-popup-win32-2026-12-03.log`、
  `evidence/cross-platform/linux-x11-native-popup-2026-12-03.log`
