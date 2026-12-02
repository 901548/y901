# Y901 框架验收凭证

本验收矩阵汇总的是带日期的运行记录，不表示每次提交均重新执行。Windows 数字口径最近更新于 2026-12-02：
默认测试 **1578 passed / 0 failed / 71 ignored**；包含 ignored 的完整运行 **1649 passed / 0 failed**。
唯一计数数据源为 [numbers.txt](evidence/numbers.txt)，baseline 见
[test-baseline.txt](evidence/test-baseline.txt)。Linux 数字在 2026-12-02 全量复测；
Linux 复测结果为 **1537 passed / 0 failed / 35 ignored / 225 targets**，证据见下方新日志及
[linux-numbers.txt](evidence/linux-numbers.txt)。

## 结果

| 口径 | 数量 |
|---|---|
| `cargo test --workspace --offline`（默认，跳过 `#[ignore]`） | **1578 passed / 0 failed / 71 ignored** |
| `cargo test --workspace --offline -- --include-ignored` | **1649 passed / 0 failed** |

`include_ignored=1649`（唯一来源 `docs/evidence/numbers.txt`；该数来自实际 `--include-ignored` 运行，而非默认通过数与 ignored 数相加的推算）。

`#[ignore]` 用例的构成见下表（总数以 `docs/evidence/numbers.txt` 为准）。

| 类别 | 已核对数量 | 用例 |
|---|---:|---|
| GPU / D3D11 依赖 | **13** | `snapshot_harness` ×10、`soft_matches_d3d_within_antialiasing_tolerance`、`pixel_statistics_and_png_baseline`、`rebuild_reuploads_atlas` |
| DirectWrite 对拍 | **2** | `compare_with_directwrite_l1_l2`、`l2_best_shift_diagnostic` |
| 性能基准 | **30** | ui 12（`perf_bench` ×6、`perf_dispatch_alloc` ×3、`layout_bench`、`perf_alloc`、`rev_snapshot`）、win32 8（`perf_bench` ×3、`present_bench`、`breakdown_rasterize_vs_atlas_insert`、`cold_start_500_cjk_glyphs`、`all_phases_reference_cost`、`soft_fill_rate_1280x800`）、render 10（`cjk_cold_start` ×3、`mip_latin` ×3、`perf_texture_alloc` ×3、`which_method_is_closer_to_supersampled_truth`） |
| 调试探针 | **5** | `debug_print_glyphs`、`debug_crossings_for_a`、`debug_print_cjk_frames`、`occupancy_matches_glyph_count_sanity`、`probe_orientation_and_channels` |
| 压力测试 | **1** | `forced_eviction_thrash_measurement`（图集 eviction 抖动） |
| **本表已分类合计** | **51** | 依据当前列出的名称计算；与全仓 ignored=71 相差 20 条未在本分类表盘点（其中 2 条是 `layout_profile` 的剖析用例）。总数以 `docs/evidence/numbers.txt` 为准。 |

## GPU 像素验收用例（真机 D3D11，全部 ok）

> **三个口径别混淆**（此前标题只写"8 个/7 个"，与另外两个数互相矛盾）：
> 本表列的是 **8 条按像素/解析真值断言的用例**；`snapshot_harness.rs` **文件里共 10 条
> `#[ignore]`**（另有 2 条是纯诊断/确定性自检）；全仓 `ignored=71` 是**所有 crate 的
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
| 默认测试 | **1578 passed / 0 failed / 71 ignored**（225 个测试目标） |
| `--include-ignored` | **1649 passed / 0 failed** |
| clippy / fmt / `missing_docs` | 0 warning / clean / 0 |
| 像素哈希 | `0xF7455CCE7781A864` / 400×220 |
| `cargo audit` | 0 漏洞 |

### Web（真实无头 Chrome / CDP + Firefox/WebKit Playwright）

| 检查 | 结果 |
|---|---|
| `scripts/web-smoke.ps1` 全量真实 Chrome smoke | **PASS（21 步）**（渲染、HiDPI、ResizeObserver、剪贴板、真实 Ctrl+C/V、Meta/Cmd、Space、AltGr、点击/键盘、焦点隔离、blur/focus、单/双指触摸 pointer、pointercancel、高频 pointermove 合并 48→1、HiDPI 滚轮、同帧滚轮合并 32→1 且 delta 累加、IME / 密码 IME AXTree、compositionend 去重、keyup/repeat、FileDrop 元数据、ARIA 镜像、ARIA 节点委托 click 激活真实控件（命令恰 +1、焦点仍 `y901-ime`）、焦点代理、Tab 遍历、表格 / TreeView / ListView / Tabs / ComboBox / MenuBar / ContextMenu / Dialog 键盘与焦点、多 canvas/runtime 隔离与重挂载、非安全上下文剪贴板双向回环、CDP 剪贴板权限拒绝下 `writeText` reject 被捕获且 `unhandledrejection=0`、开发者统一诊断快照 / 按需帧统计 / 关闭即清空旧样本、可点击语义树标签（`role:` / `action:` / `state:` / `prop:` / `@focused`）、`queryTree` 字符串 / 对象 / 谓词查询、`filterTree` 与 `role:` 过滤隐藏 / 清空恢复、选中节点派发显式 action（页面按钮与 API 都使 Host 命令恰 +1，未知节点 / 未声明 action / 缺参或错类型参数被拒绝且无副作用）、Tabs `select(index)` 切页、ContextMenu / Overlay 带参 action、Web Tick 心跳 / Spinner-Skeleton 像素变化、可选 WebGL2 上屏与 2D 逐像素对拍、`WEBGL_lose_context` 资源重建与恢复前后逐像素对拍） |
| `y901-backend-web --features a11y` 单测 | **97 passed / 0 failed** |
| `y901-backend-web --features webgl` 单测 | **82 lib + 8 golden passed / 0 failed** |
| binding golden | **8 passed / 0 failed** |
| Firefox / WebKit Playwright 矩阵 | **PASS**：Firefox 159.0 全链路；WebKit 27.2 通过交互 / Tab+ARIA / ARIA 节点激活（`ariaActivate=save/1`）/ Fullscreen 进入退出 / 多实例 / WebGL2 恢复；WebKit 外写系统剪贴板为明确 **SKIP**（MiniBrowser，不是 Safari）。无手势 Fullscreen 拒绝子项因 Playwright 自动激活而 **SKIP**，仅 Chrome/CDP 覆盖 |
| 本轮复合控件 / 浮层 / 触摸 / ARIA 激活 / 指针与滚轮合并 / 剪贴板 / 多实例 / WebGL2 证据 | [web-composites-keyboard-2026-12-01.log](evidence/cross-platform/web-composites-keyboard-2026-12-01.log) / [web-overlays-keyboard-2026-12-01.log](evidence/cross-platform/web-overlays-keyboard-2026-12-01.log) / [web-touch-2026-12-01.log](evidence/cross-platform/web-touch-2026-12-01.log) / [web-aria-activation-2026-12-02.log](evidence/cross-platform/web-aria-activation-2026-12-02.log) / [web-pointer-coalesce-2026-12-02.log](evidence/cross-platform/web-pointer-coalesce-2026-12-02.log) / [web-wheel-coalesce-2026-12-02.log](evidence/cross-platform/web-wheel-coalesce-2026-12-02.log) / [web-clipboard-multitouch-2026-12-01.log](evidence/cross-platform/web-clipboard-multitouch-2026-12-01.log) / [web-clipboard-degrade-2026-12-02.log](evidence/cross-platform/web-clipboard-degrade-2026-12-02.log) / [web-smoke-2026-12-01-multi.log](evidence/cross-platform/web-smoke-2026-12-01-multi.log) / [web-smoke-2026-12-01-webgl.log](evidence/cross-platform/web-smoke-2026-12-01-webgl.log) / [web-smoke-2026-12-01-webgl-context-recovery.log](evidence/cross-platform/web-smoke-2026-12-01-webgl-context-recovery.log) |
| 开发者调试 / 语义树标签与 action 派发证据 | [web-debug-devtools-2026-12-02.log](evidence/cross-platform/web-debug-devtools-2026-12-02.log) / [web-param-action-2026-12-02.log](evidence/cross-platform/web-param-action-2026-12-02.log) |
| Web Tick 心跳证据 | [web-smoke-2026-12-02-web-tick.log](evidence/cross-platform/web-smoke-2026-12-02-web-tick.log) |
| 跨浏览器证据 | [web-cross-browser-2026-12-01.log](evidence/cross-platform/web-cross-browser-2026-12-01.log) / [web-cross-browser-2026-12-02-clipboard-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-clipboard-fix.log) / [web-cross-browser-2026-12-02-pointer-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log) / [web-cross-browser-2026-12-02-wheel-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log) / [web-cross-browser-2026-12-02-aria-activation.log](evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log) |

### Linux（Ubuntu 22.04 / WSL2 + Xvfb；scripts/linux-verify.sh）

| 检查 | 结果 |
|---|---|
| Linux 默认测试（`xvfb-run cargo test --workspace`） | **1537 passed / 0 failed / 35 ignored**（225 个测试目标） |
| Linux x11 `check --all-targets` | exit 0 |
| Linux x11 `golden` | 37 passed / 0 failed |
| Linux `xvfb-run real_window` | 23 passed / 0 failed / 2 ignored（含 XDND 四步链路、Leave 不关窗、FocusIn/FocusOut、wheel/side buttons、repeat、TARGETS ATOM） |
| Linux x11 `clippy --all-targets -- -D warnings` | exit 0（补上 Windows 门禁看不到的 `#[cfg(unix)]` 代码） |
| Linux `render stroke_round_aa` / `extras sgr_reverse` / `ui+widgets` / `full workspace` | 全部 exit 0（脚本汇总 11/11） |

> 该表当前值来自 2026-12-02 全量复测；更早的 2026-11-22 **第三次**复测
> （TextArea 加入后重跑）为 1054 项，比第二次的 1035 多 19 条（18 条 TextArea
> 用例 + 1 条 doctest）。
> 更早的首次 1031（Web ARIA 接线前）见 git 历史与本文件旧版本。

Linux 本轮证据：[`linux-verify-2026-11-29-column-headers.log`](evidence/cross-platform/linux-verify-2026-11-29-column-headers.log)，上一轮 [`linux-verify-2026-11-29-table-active-cell.log`](evidence/cross-platform/linux-verify-2026-11-29-table-active-cell.log)，上一轮 [`linux-verify-2026-11-29-perf-guards.log`](evidence/cross-platform/linux-verify-2026-11-29-perf-guards.log)，上一轮 [`linux-verify-2026-11-29-textarea-listview.log`](evidence/cross-platform/linux-verify-2026-11-29-textarea-listview.log)，上一轮 [`linux-verify-2026-11-28-table-tree-a11y.log`](evidence/cross-platform/linux-verify-2026-11-28-table-tree-a11y.log)，上一轮 [`linux-verify-2026-11-28-live-regions.log`](evidence/cross-platform/linux-verify-2026-11-28-live-regions.log)，上一轮 [`linux-verify-2026-11-28-a11y-labels.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-labels.log)，上一轮 [`linux-verify-2026-11-28-a11y-semantics.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-semantics.log)，上一轮 [`linux-verify-2026-11-28-tab-indent.log`](evidence/cross-platform/linux-verify-2026-11-28-tab-indent.log)，上一轮 [`linux-verify-2026-11-28-textinput-mip.log`](evidence/cross-platform/linux-verify-2026-11-28-textinput-mip.log)，上一轮 [`linux-verify-2026-11-28-frame-step.log`](evidence/cross-platform/linux-verify-2026-11-28-frame-step.log)，上一轮 [`linux-verify-2026-11-28-selection-paste.log`](evidence/cross-platform/linux-verify-2026-11-28-selection-paste.log)，上一轮 [`linux-verify-2026-11-28-table-columns.log`](evidence/cross-platform/linux-verify-2026-11-28-table-columns.log)，上一轮 [`linux-verify-2026-11-28-scroll-stick.log`](evidence/cross-platform/linux-verify-2026-11-28-scroll-stick.log)，上一轮 [`linux-verify-2026-11-28-virtualization.log`](evidence/cross-platform/linux-verify-2026-11-28-virtualization.log)，上一轮 [`linux-verify-2026-11-28-encode-props.log`](evidence/cross-platform/linux-verify-2026-11-28-encode-props.log)，上一轮 [`linux-verify-2026-11-28-zwj.log`](evidence/cross-platform/linux-verify-2026-11-28-zwj.log)，上一轮 [`linux-verify-2026-11-28-layout-props.log`](evidence/cross-platform/linux-verify-2026-11-28-layout-props.log)，上一轮 [`linux-verify-2026-11-27-dirty-bounds.log`](evidence/cross-platform/linux-verify-2026-11-27-dirty-bounds.log)，上一轮 [`linux-verify-2026-11-27-core-props.log`](evidence/cross-platform/linux-verify-2026-11-27-core-props.log)，上一轮 [`linux-verify-2026-11-27-win32-close.log`](evidence/cross-platform/linux-verify-2026-11-27-win32-close.log)，上一轮 [`linux-verify-2026-11-27-invalidation.log`](evidence/cross-platform/linux-verify-2026-11-27-invalidation.log)，上一轮 [`linux-verify-2026-11-27-hygiene.log`](evidence/cross-platform/linux-verify-2026-11-27-hygiene.log)，上一轮 [`linux-verify-2026-11-27-text-edit.log`](evidence/cross-platform/linux-verify-2026-11-27-text-edit.log)，上一轮 [`linux-verify-2026-11-27-cluster.log`](evidence/cross-platform/linux-verify-2026-11-27-cluster.log)，上一轮 [`linux-verify-2026-11-27-a11y.log`](evidence/cross-platform/linux-verify-2026-11-27-a11y.log)，上一轮 [`linux-verify-2026-11-27-lf.log`](evidence/cross-platform/linux-verify-2026-11-27-lf.log)。上一轮 [`linux-verify-2026-11-27-collector.log`](evidence/cross-platform/linux-verify-2026-11-27-collector.log)。上一轮 [`linux-verify-2026-11-27-ci-fix.log`](evidence/cross-platform/linux-verify-2026-11-27-ci-fix.log)。上一轮 [`linux-verify-2026-11-27-atlas-overflow.log`](evidence/cross-platform/linux-verify-2026-11-27-atlas-overflow.log)。上一轮 [`linux-verify-2026-11-26-popup-hit.log`](evidence/cross-platform/linux-verify-2026-11-26-popup-hit.log)。上一轮 [`linux-verify-2026-11-26-instance-capacity.log`](evidence/cross-platform/linux-verify-2026-11-26-instance-capacity.log)。上一轮 [`linux-verify-2026-11-26-soft-stats.log`](evidence/cross-platform/linux-verify-2026-11-26-soft-stats.log)（RenderStats A6：Win32 `--force-soft` 软路径埋点；Linux 侧用于确认无回归）。
Linux 本轮证据：[`linux-verify-2026-12-02.log`](evidence/cross-platform/linux-verify-2026-12-02.log)；上一轮 [`linux-verify-2026-12-01.log`](evidence/cross-platform/linux-verify-2026-12-01.log)，上一轮 [`linux-verify-2026-11-30.log`](evidence/cross-platform/linux-verify-2026-11-30.log)，上一轮 [`linux-verify-2026-11-29-column-headers.log`](evidence/cross-platform/linux-verify-2026-11-29-column-headers.log)，上一轮 [`linux-verify-2026-11-29-table-active-cell.log`](evidence/cross-platform/linux-verify-2026-11-29-table-active-cell.log)，上一轮 [`linux-verify-2026-11-29-perf-guards.log`](evidence/cross-platform/linux-verify-2026-11-29-perf-guards.log)，上一轮 [`linux-verify-2026-11-29-textarea-listview.log`](evidence/cross-platform/linux-verify-2026-11-29-textarea-listview.log)，上一轮 [`linux-verify-2026-11-28-table-tree-a11y.log`](evidence/cross-platform/linux-verify-2026-11-28-table-tree-a11y.log)，上一轮 [`linux-verify-2026-11-28-live-regions.log`](evidence/cross-platform/linux-verify-2026-11-28-live-regions.log)，上一轮 [`linux-verify-2026-11-28-a11y-labels.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-labels.log)，上一轮 [`linux-verify-2026-11-28-a11y-semantics.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-semantics.log)，上一轮 [`linux-verify-2026-11-28-tab-indent.log`](evidence/cross-platform/linux-verify-2026-11-28-tab-indent.log)，上一轮 [`linux-verify-2026-11-28-textinput-mip.log`](evidence/cross-platform/linux-verify-2026-11-28-textinput-mip.log)，上一轮 [`linux-verify-2026-11-28-frame-step.log`](evidence/cross-platform/linux-verify-2026-11-28-frame-step.log)，上一轮 [`linux-verify-2026-11-28-selection-paste.log`](evidence/cross-platform/linux-verify-2026-11-28-selection-paste.log)，上一轮 [`linux-verify-2026-11-28-table-columns.log`](evidence/cross-platform/linux-verify-2026-11-28-table-columns.log)，上一轮 [`linux-verify-2026-11-28-scroll-stick.log`](evidence/cross-platform/linux-verify-2026-11-28-scroll-stick.log)，上一轮 [`linux-verify-2026-11-28-virtualization.log`](evidence/cross-platform/linux-verify-2026-11-28-virtualization.log)，上一轮 [`linux-verify-2026-11-28-encode-props.log`](evidence/cross-platform/linux-verify-2026-11-28-encode-props.log)，上一轮 [`linux-verify-2026-11-28-zwj.log`](evidence/cross-platform/linux-verify-2026-11-28-zwj.log)，上一轮 [`linux-verify-2026-11-28-layout-props.log`](evidence/cross-platform/linux-verify-2026-11-28-layout-props.log)，上一轮 [`linux-verify-2026-11-27-dirty-bounds.log`](evidence/cross-platform/linux-verify-2026-11-27-dirty-bounds.log)，上一轮 [`linux-verify-2026-11-27-core-props.log`](evidence/cross-platform/linux-verify-2026-11-27-core-props.log)，上一轮 [`linux-verify-2026-11-27-win32-close.log`](evidence/cross-platform/linux-verify-2026-11-27-win32-close.log)，上一轮 [`linux-verify-2026-11-27-invalidation.log`](evidence/cross-platform/linux-verify-2026-11-27-invalidation.log)，上一轮 [`linux-verify-2026-11-27-hygiene.log`](evidence/cross-platform/linux-verify-2026-11-27-hygiene.log)，上一轮 [`linux-verify-2026-11-27-text-edit.log`](evidence/cross-platform/linux-verify-2026-11-27-text-edit.log)，上一轮 [`linux-verify-2026-11-27-cluster.log`](evidence/cross-platform/linux-verify-2026-11-27-cluster.log)，上一轮 [`linux-verify-2026-11-27-a11y.log`](evidence/cross-platform/linux-verify-2026-11-27-a11y.log)，上一轮 [`linux-verify-2026-11-27-lf.log`](evidence/cross-platform/linux-verify-2026-11-27-lf.log)。上一轮 [`linux-verify-2026-11-27-collector.log`](evidence/cross-platform/linux-verify-2026-11-27-collector.log)。上一轮 [`linux-verify-2026-11-27-ci-fix.log`](evidence/cross-platform/linux-verify-2026-11-27-ci-fix.log)。上一轮 [`linux-verify-2026-11-27-atlas-overflow.log`](evidence/cross-platform/linux-verify-2026-11-27-atlas-overflow.log)。上一轮 [`linux-verify-2026-11-26-popup-hit.log`](evidence/cross-platform/linux-verify-2026-11-26-popup-hit.log)。上一轮 [`linux-verify-2026-11-26-instance-capacity.log`](evidence/cross-platform/linux-verify-2026-11-26-instance-capacity.log)。上一轮 [`linux-verify-2026-11-26-soft-stats.log`](evidence/cross-platform/linux-verify-2026-11-26-soft-stats.log)（RenderStats A6：Win32 `--force-soft` 软路径埋点；Linux 侧用于确认无回归）。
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
