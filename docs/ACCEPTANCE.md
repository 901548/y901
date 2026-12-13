# Y901 框架验收凭证

本验收矩阵汇总的是带日期的运行记录，不表示每次提交均重新执行。Windows/Linux/Web
最新发布就绪快照更新于 2026-12-13；代码与证据在干净树上冻结，到 annotated tag
的后续提交仅改 `docs/` 与 README：

- Windows 干净证据树（`numbers.txt` 绑定 `HEAD=fb274a7`、`WORKTREE_DIRTY=0`）
  默认测试 **2797 passed / 0 failed / 101 ignored / 271 targets**，包含 ignored 的
  完整运行 **2898 passed / 0 failed**，inventory **233 binaries / 2888 tests**。<!-- counts-exempt -->
- Linux 当前工作树（干净证据树，0.14，`HEAD=640e74a0`，`WORKTREE_DIRTY=0`，Xvfb + llvmpipe 全量 workspace 测试）为 **2715 passed / 0 failed / 48 ignored / 271 targets**，`real_window` **76 passed / 2 ignored**；`scripts/linux-verify.sh` **16/16 步 `EXIT_0` / `LINUX VERIFY: OK`**，`SKIP_COUNT=0`。
- 严格门禁 `gate.ps1 -Online -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence`
  输出 **`GATE OK`**，无 GPU skip；真实 Chrome 严格 Web smoke 末行
  **`WEB SMOKE: PASS`**（真实 GPU WebGL2），Workbench release smoke、Win32 UIA
  **9/9**、enforced Web perf（2D + WebGL2）与 `cargo deny` **0 vulnerabilities**
  全部通过。
- Firefox **159.0** 与 WebKit **27.2** MiniBrowser 跨浏览器矩阵均
  `releasePass=true`、`skips=[]`；WebKit 不是 Safari/macOS。
- Win32 微软拼音 **`WIN32_IME_SMOKE_OK`**（10 项 checks、候选窗绑定、切焦清空、
  提交、候选跟随、Ctrl+A、Backspace）；NVDA 2026.2 扬声器回环 + ASR
  **`NVDA_AUDIO_SMOKE_OK`**（WAV 非静音，脚本/NVDA/demo/WAV 哈希绑定）。
- Safari/macOS 只认 tag 提交上的 GitHub Actions `Safari Web` artifact；本机
  Windows WebKit 结果不冒充 Safari。物理多显示器、Narrator/Orca/VoiceOver、
  真实 macOS 人工检查与 docs.rs 发布后检查为 **NOT RUN**。

唯一计数数据源为 [numbers.txt](evidence/numbers.txt)，baseline 见
[test-baseline.txt](evidence/test-baseline.txt)。M3 干净树 `894507f` 的
2204/44/269 是历史快照。<!-- counts-exempt -->

2026-12-10 的 X11/Web 修复追加复验（同一脏工作树，当时 **173** 个脏条目；该项为
历史记录，`numbers.txt` 已由 2026-12-11 快照重写）：真实 `xvfb-run` 下 X11 全量
**301 passed / 0 failed / 7 ignored**<!-- counts-exempt -->
（`real_window` **73 passed / 2 ignored**）；Win32 lib **193 passed / 2 ignored**；<!-- counts-exempt -->
`cargo check --workspace --all-targets` 与 `y901-ui`/`y901-widgets`/`y901-a11y`
全部通过；真实 Chrome 严格 Web smoke 末行 `WEB SMOKE: PASS`，Workbench release
smoke `PASS`，release bundle **1,405,074 / 1,835,008 B** 且无调试导出。以上仍不是
发布证据。<!-- counts-exempt -->

追加 M3 会话生命周期复验（同一脏工作树，NON-RELEASE）：Win32 lib
**195 passed / 2 ignored**、`session_runtime` **7 passed / 0 failed**；<!-- counts-exempt -->
X11 lib **169 passed / 0 failed**、`session_runtime --include-ignored` 在<!-- counts-exempt -->
真实 Xvfb 下 **9 passed / 0 failed**。<!-- counts-exempt --> 新增覆盖 Win32 旧空入口 no-op、
Win32/X11 单窗口与双窗口 close veto 汇总，以及两端 `on_exit` 一次性守卫。
本轮又补了协调器 Abort 路径的平台 `on_exit` 恰好一次计数（Win32/X11 各一条）。
同一轮还修复了 gate 检查与入队分离的退出竞态、协调器 `finish` 的未退出窗口
`Abort` 收尾，以及属性更新 panic 前的最终 Tick/命令清理；
`window_session_contract` **16 passed**。Linux `linux-verify.sh` 已将
`session_runtime --include-ignored` 纳入第 16 步，私有 Xvfb 下 **9 passed / 0 failed**。
这些仍是聚焦回归，不替代全量或发布证据。<!-- counts-exempt -->

> 2026-12-10 的 NVDA 音频/ASR 与 Win32 微软拼音归档产生于 provenance 加固前，
> 当前严格 `check-release-readiness.ps1` 会分别因缺少 HEAD/脚本/NVDA/demo/WAV
> 哈希和 IME result provenance 而 FAIL；发布模式还要求 NVDA 日志中的本机 WAV
> 存在且实际 SHA-256 匹配。它们是功能层真机结果，不是发布证据；必须在干净树
> 重跑并生成新日期文件。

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
| `cargo test --workspace --offline`（默认，跳过 `#[ignore]`） | **2797 passed / 0 failed / 101 ignored** |
| `cargo test --workspace --offline -- --include-ignored` | **2898 passed / 0 failed** |

`include_ignored=2898`（唯一来源 `docs/evidence/numbers.txt`；该数来自实际 `--include-ignored` 运行，而非默认通过数与 ignored 数相加的推算）。

`#[ignore]` 用例的构成见下表（总数以 `docs/evidence/numbers.txt` 为准）。

| 类别 | 已核对数量 | 用例 |
|---|---:|---|
| GPU / D3D11 依赖 | **13** | `snapshot_harness` ×10、`soft_matches_d3d_within_antialiasing_tolerance`、`pixel_statistics_and_png_baseline`、`rebuild_reuploads_atlas` |
| DirectWrite 对拍 | **2** | `compare_with_directwrite_l1_l2`、`l2_best_shift_diagnostic` |
| 性能基准 | **35** | ui 14（`perf_bench` ×7、`perf_dispatch_alloc` ×4、`layout_bench`、`perf_alloc`、`rev_snapshot`）、widgets 1（`text_area_large_document_perf`）、win32 8（`perf_bench` ×3、`present_bench`、`breakdown_rasterize_vs_atlas_insert`、`cold_start_500_cjk_glyphs`、`all_phases_reference_cost`、`soft_fill_rate_1280x800`）、render 12（`cjk_cold_start` ×3、`mip_latin` ×3、`perf_texture_alloc` ×3、`which_method_is_closer_to_supersampled_truth`、`soft_text_perf` ×2） |
| 调试探针 | **5** | `debug_print_glyphs`、`debug_crossings_for_a`、`debug_print_cjk_frames`、`occupancy_matches_glyph_count_sanity`、`probe_orientation_and_channels` |
| 压力测试 | **1** | `forced_eviction_thrash_measurement`（图集 eviction 抖动） |
| 真实窗口 / GDI | **1** | `native_popup_window_geometry_input_focus_and_cleanup`（owner / 扩展样式 / 跨客户区点击 / 失焦销毁 / HWND 无残留） |
| **本表已分类合计** | **57** | 依据当前列出的名称计算；与全仓 ignored=90 相差 33 条未在本分类表盘点（其中 2 条是 `layout_profile` 的剖析用例）。总数以 `docs/evidence/numbers.txt` 为准。 |

## GPU 像素验收用例（真机 D3D11，全部 ok）

> **三个口径别混淆**（此前标题只写"8 个/7 个"，与另外两个数互相矛盾）：
> 本表列的是 **8 条按像素/解析真值断言的用例**；`snapshot_harness.rs` **文件里共 10 条
> `#[ignore]`**（另有 2 条是纯诊断/确定性自检）；全仓 `ignored=101` 是**所有 crate 的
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

> 本矩阵的 UIA / AT-SPI / ARIA 条目证明机器可读语义树、动作回派与参数/坐标契约；
> 真实 Orca/NVDA 语音播报仍按 [A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md) 人工验收，
> 本轮没有宣称人工听感通过。
> 2026-12-06 的 Win32 UIA、X11 AT-SPI、Web strict ARIA 参数、1080p 帧基准与
> WASM all-targets 增量集中见下方“2026-12-06 验收增量”一节。

### Windows（gate.ps1）

| 检查 | 结果 |
|---|---|
| 默认测试 | **2797 passed / 0 failed / 101 ignored**（271 个测试目标） |
| `--include-ignored` | **2898 passed / 0 failed** |
| CommandPalette Web ARIA | dialog 直接子节点只有 textbox 查询框与 listbox；option 嵌在 listbox 下，`aria-activedescendant` 由 listbox 承载；workbench 真实 Chrome DOM 断言 `directOptions=0` / `listboxOptions=4`；`y901-backend-web --features a11y` 与 `y901-a11y` 单测全过；提交 `34213a9` 的 main CI `47985615631` **11/11 全绿** |
| Widget ID 全局唯一性 | `UiTree::duplicate_ids()` 同时扫描主树与全部浮层；`add_node` / `insert_node` / `open_popup` / `open_modal_popup` 拒绝主树冲突、浮层冲突与新子树内部重复；关闭浮层后 id 可复用。8 条 `id_conflicts` 回归通过 |
| Web action Debug 脱敏 | `A11yActionWithArgs` 的 `Debug` 固定把 `args` 输出为 `<redacted>`，`target` / `name` 保持可读；字段、构造器与派发契约不变，1 条回归通过 |
| Windows 会话生命周期 | `WM_QUERYENDSESSION` 默认放行、应用守卫可同步否决并收到注销/应用关闭标志、关键关机不可否决；`WM_ENDSESSION(TRUE)` 产生 `RawEvent::SessionEnd`，`Host::on_session_end` 后执行最终 Tick/命令收尾；`WM_ENDSESSION(FALSE)` 撤回未消费事件；`WM_QUIT` 前同轮事件会先 drain。`WM_NCDESTROY` 不再污染后续窗口消息队列，HWND 与生命周期身份不匹配时 `try_close` / `close` / `Drop` / 全屏切换都不会触碰复用的新窗口。`wm_session` 14 条 + `wm_close` 6 条 + `window_session_contract` 8 条回归通过 |
| D3D11 GPU 阶段计时 | `Y901_RENDER_STATS=1` 时在 draw+blit 前后使用 `D3D11_QUERY_TIMESTAMP` + `DISJOINT`，帧末在 CPU 提交计时收口后轮询 `GetData`（2s 上限）；真实 D3D11 帧 `gpu_execute` 为 `Measured` 且非 0，`compositor` 仍为 `Unavailable`；查询失败写入 `frame_unavailable` 而不是 0。vtable 槽位（Device 24 / Context 27/28/29）、tick 换算、disjoint/零频率/倒序拒绝、设备重建清理与并发求和口径均有单测 |
| 文本 / 数值输入事件 | `TextInput` / `TextArea` 的变更与提交回调/命令、程序侧回写不回声、重复提交拦截通过；`NumberInput` 的 Enter/失焦/RPC 变更、值不变仍确认、无缓冲确认当前值、非法/`Esc` 不通知、步进只发最终值通过 |
| Slider 键盘与滚轮 | `←`/`↓`、`→`/`↑`、`Shift`×10、`Home`/`End`、`PageUp`/`PageDown` 10% 与 `KeyRepeat` 通过；`Ctrl` 快捷键放行；滚轮按控件内/外、零增量、`Shift`×10、边界消费与 `Ctrl` 放行通过；`.step()` 与语义 `value_step` 同步、非法/负数/超大值收敛通过 |
| 切换 / 选择控件变化事件 | `Checkbox` / `Switch` 的鼠标、键盘与无障碍动作均回调并发出 `bool` 命令，长按不重复；`RadioGroup` / `Tabs` 的鼠标、方向键、`Home` / `End` 与无障碍 `select` 均发出一次 `{"index": usize}`；同值重选、越界动作与初始状态静默；虚拟标签/单选项经 `UiTree` 委托点击的命令参数通过 |
| 表单交互控件禁用态 | `Checkbox` / `Switch` / `RadioGroup` / `Tabs` / `Slider` / `ComboBox` 的 `.disabled(true)` 均退出 Tab 顺序并拒绝鼠标、滚轮、键盘、`KeyRepeat` 与无障碍动作；不触发回调/命令；顶层与虚拟子项语义报告 `disabled`；渲染使用 `State::Disabled`；`Tabs` 仍推进动画 `Tick`，程序侧 `select()` / `set_value()` 仍可更新状态（11 条集成测试） |
| FormField 表单字段 | 标签 / 帮助 / 错误文字折行与动态高度、必填星号、点击标签聚焦、空错误文案清除、运行时切换无效态、`Role::FORM_FIELD`、AccessKit `required` / `invalid`、ARIA `aria-required` / `aria-invalid`、可穿过两层 `Flex` 的首个可聚焦后代语义投影、RPC `snapshot_json` 新字段均通过；密码子控件的 `sensitive` 现在由外层 group 继承，group 的 RPC / AccessKit / ARIA 描述固定为脱敏占位且不含错误原文（15 条集成测试 + 2 条 a11y 单测 + 1 条 doctest） |
| Form 聚合校验 | 字段注册顺序、重复/空或仅空白 id 注册忽略、同字段首错、未注册字段追加与写回、空白必填、Unicode scalar 长度、空或仅空白错误文案、报告替换、错误写回与真实重排、首个可聚焦无效字段、缺失 / 非表单字段 / 不可聚焦目标跳过、两层 `Flex` 焦点穿透、浮层字段写回与模态焦点保护、`summary` / `summary_with` / JSON、重复写回幂等、`clear` 延迟写回与 `reset` 均通过（10 条集成测试 + 1 条 FormField 访问器测试 + 2 条模块 doctest） |
| Form Linux 定向验证 | `cargo test -p y901-widgets --test form --test form_field` 在 WSL/Linux 下 **19 passed / 0 failed**；`cargo clippy -p y901-widgets --all-targets -- -D warnings` 通过；证据 [linux-form-validation-2026-12-04.log](evidence/cross-platform/linux-form-validation-2026-12-04.log) |
| Form wasm32 编译 | `cargo check -p y901-widgets --target wasm32-unknown-unknown` 与 `cargo check -p y901 --target wasm32-unknown-unknown` 均通过；门禁 wasm release 产物 **499,390 B**；证据 [wasm-form-validation-2026-12-04.log](evidence/wasm-form-validation-2026-12-04.log) |
| Table v2 列宽拖拽 | 表头边界命中 + `ResizeHorizontal` 光标、指针捕获、总宽不变重分配、`min_width` / `max_width`、锁定列、零位移不误触排序、`Alt+←/→` 键盘路径、持久化命令、窄窗口压缩；真实 `UiTree` 光标命中测试通过 |
| Table v2 多键排序 | `multi_sort(true)` 下按表头 / `Enter` 追加或切换键；稳定键链排序、非法/重复键整次拒绝、完整 `sort_keys` 命令与语义属性通过 |
| Table v2 行过滤 | `set_visible_rows` 越界/重复整次拒绝、可见行几何与键盘导航、隐藏选中清空、单行开关全部可见时归一化、排序保留、`set_rows` 清过滤、零可见行仍可排序、语义 `visible_rows` / `filtered` 通过 |
| Table v2 多选 | `multi_select(true)` 下单击替换、`Ctrl+单击` 切换、`Shift+单击` 可见范围、`Ctrl+Shift+单击` 并集；`Space` 切换、`Ctrl+A` 全选可见行、`Shift+方向键/Home/End/PageUp/PageDown` 扩展；数据下标集合、过滤隐藏行清理、`rows` / `selected_count` 命令与 `Semantics::selected` 通过 |
| ListView 多选 | `multi_select(true)` 下单击替换、`Ctrl+单击` 切换、`Shift+单击` 锚点范围、`Ctrl+Shift+单击` 并集；`Space` 切换、`Ctrl+A` 全选、`Shift+方向键/Home/End/PageUp/PageDown` 扩展；`select_many` 越界整次拒绝、关闭多选收缩到活动行、`on_selection_changed` 完整集合、虚拟行 `Semantics::selected` 与活动项可见性通过 |
| ListView 行过滤 | `set_visible_rows` 越界/重复整次拒绝、空集合全部隐藏、单行开关全部可见时归一化；显示/数据下标换算、可见行几何与动态前缀和、指针/键盘按可见顺序、隐藏选中清理、`set_len` 清过滤、`visible_rows` / `filtered` 语义与 `posinset` / `setsize` 通过 |
| 鼠标修饰键 / Win32 Space | `UiEvent::MouseDown` / `MouseUp` 的 `modifiers` 在 Win32 / X11 / Web 间贯通；Win32 `VK_SPACE` 产生一次 `Key::Char(' ')`，紧随 `WM_CHAR(' ')` 去重，Space 激活与文本单空格回归通过 |
| clippy / fmt / `missing_docs` | 0 warning / clean / 0 |
| 像素哈希 | `0xF7455CCE7781A864` / 400×220 |
| `cargo audit` | 0 漏洞 |
| TextArea 大文档 | 20k 逻辑行 / 60,001 可视行，全量重排三轮中位数 **4.3653ms**（首轮 6.5257ms，再降 33.1%）；行定位 16–18ns；证据 [perf-textarea-large-document-final2-2026-12-03.log](evidence/perf-textarea-large-document-final2-2026-12-03.log) |
| 软渲染文字 | sized 整屏：无裁剪 **1.362ms → 0.920ms**（−32.5%），带裁剪 **1.365ms → 0.924ms**（−32.3%）；shaped **32.880ms → 1.044ms**（无裁剪，−96.8%，31.5×）/ **33.525ms → 1.051ms**（带裁剪，−96.9%，31.9×）；平坦文本单次 shaped 度量 **0.259ms → 0.067µs**。证据 [sized](evidence/perf-soft-text-glyphcache-2026-12-03-run1.log) / [shaped](evidence/perf-shaped-text-glyphcache-2026-12-03-run1.log) / [度量](evidence/perf-shaped-measure-cache-single-2026-12-03-runs.log) |
| 文本热路径分配 | `draw_char` 1920 次混合 ASCII/CJK/emoji 绘制 **0 次分配**；真实 `TerminalWidget` 80×24 整帧 **0 次分配**；2k→8k 字符折行分配 **68→226 次 / 38,661→155,099 B**，测量调用 **2,155→8,617 次**，保持线性。默认测试即门禁；证据 [text_alloc](evidence/text-alloc-2026-12-06.log) / [terminal_render_alloc](evidence/terminal-render-alloc-2026-12-06.log) | <!-- counts-exempt -->
| Win32 批次/脏区复用 | `build_batches` 写入复用 `Vec<Batch>`，单测验证 gap/image/gap 顺序、零长度标记与容量足够时指针不移动；`render_batched_timed` 直接借用脏区列表，不再每帧 `clone`；诊断开关改为 `OnceLock` 缓存。证据 [win32-hotpath-reuse-2026-12-03.log](evidence/win32-hotpath-reuse-2026-12-03.log) |
| 完整门禁（2026-12-06 P1 后） | **`GATE OK (CACHED DB 1.2d; offline audit)`**：2082 passed / 0 failed / 90 ignored、inventory 226/2163、clippy 0 warning、像素哈希未变、wasm 499,390 B 在预算内、missing_docs 0、rustdoc clean、架构/文档数字/14 条变异自测通过、0 漏洞。GitHub 网络阻断导致 advisory DB 刷新失败；技术项全绿，但不是严格在线 release gate；证据 [gate-2026-12-06-p1-web-lifecycle.log](evidence/gate-2026-12-06-p1-web-lifecycle.log) | <!-- counts-exempt -->
| 发布就绪（2026-12-06，历史日志） | **FAILED / BLOCKED，不可作当前发布证据**：该次 fmt / 版本 / semver / packaging 12/12 / `cargo semver-checks` / crates.io 凭据 / UIA+AT-SPI 机器树取证 PASS；`gate` cached audit 非严格 OK、`cargo deny` 因 GitHub 不可达失败；`a11y-smoke` 未绑定 HEAD/干净树，NVDA 仅为机器音频回环 + ASR，真人 Orca/NVDA 仍为 SKIP/BLOCKED；未提交工作树、未创建 annotated tag、12/12 crate 未上传、Linux 日志为旧脏树 `WORKTREE_DIRTY=436`；证据 [release-readiness-2026-12-06.log](evidence/release-readiness-2026-12-06.log) | <!-- counts-exempt -->
| 完整门禁（2026-12-05 历史快照；0.11.0 工作树） | **历史 `GATE OK`（在线 audit）**；旧日志实际为 **1900 passed / 0 failed / 77 ignored / 243 targets**，不是当前 2082/90 口径；证据 [gate-2026-12-05-a11y-wm-final.log](evidence/gate-2026-12-05-a11y-wm-final.log) |
| 发布就绪（2026-12-05 历史快照；0.11.0 工作树） | **历史快照：当时自动项全部通过**（11 项：fmt / 版本 / semver 纪律 / 门禁 / packaging 12/12 / `cargo deny` / `cargo semver-checks` 基线 `v0.10.0` / crates.io 凭据 / UIA+AT-SPI 取证 / NVDA 实机播报 / Linux 证据新鲜度；人耳主观听感 SKIP）；2026-12-06 当前 readiness 已重跑，结果为 `FAILED / BLOCKED`（gate cached audit、`cargo deny` 网络失败，以及工作树未提交 / 无 tag / 未上传 / Linux 脏树）；当前结果见上一行；历史证据 [release-readiness-2026-12-05-a11y-wm-final-full2.log](evidence/release-readiness-2026-12-05-a11y-wm-final-full2.log) |
| 打包 | **12/12 crate 可打包**；证据 [packaging-tree-aria-final-2026-12-03.log](evidence/packaging-tree-aria-final-2026-12-03.log) |
| 发布结果（0.12.0） | **`0.12.0` 已发布**：代码候选 A `be8634e`、证据/tag 提交 B `923b917`、annotated tag `v0.12.0`（tag object `3924ccad`）已推送；12/12 crate 在 crates.io 为 `0.12.0` 且未 yank，[GitHub Release](https://github.com/901548/y901/releases/tag/v0.12.0) 已发布；发布提交 CI `47808493716` 全绿。证据 [publish](evidence/publish-v0.12.0-2026-12-07.log)、[crates.io](evidence/crates-io-v0.12.0-2026-12-07.log)、[GitHub Release](evidence/github-release-v0.12.0-2026-12-07.log)、[CI](evidence/ci-923b917-2026-12-07.log) |
| 发布后验证（0.12.0） | 仓库外 consumer 从 crates.io 解析 `y901 = "0.12.0"` 并编译通过；docs.rs `0.12.0` 文档页 12/12 HTTP 200。证据 [downstream-consumer](evidence/downstream-consumer-v0.12.0-2026-12-07.log)、[docs.rs](evidence/docsrs-v0.12.0-2026-12-07.log) |
| 发布结果（0.10.0 历史） | **`0.10.0` 已发布**：release commit `93b8f61`、annotated tag `v0.10.0`（tag object `165790dd`）已推送，12/12 crate 在 crates.io 为 `0.10.0` 且未 yank，[GitHub Release](https://github.com/901548/y901/releases/tag/v0.10.0) 已创建；发布前自动项全 PASS。证据 [publish-v0.10.0-2026-12-04.log](evidence/publish-v0.10.0-2026-12-04.log)、[crates-io-v0.10.0-2026-12-04.log](evidence/crates-io-v0.10.0-2026-12-04.log)、[github-release-v0.10.0-2026-12-04.log](evidence/github-release-v0.10.0-2026-12-04.log) |
| 发布后验证（0.10.0 历史） | 仓库外 consumer 从 crates.io 解析 `y901 = "0.10.0"` 并编译通过；docs.rs `0.10.0` 文档页 HTTP 200。证据 [downstream-consumer-v0.10.0-2026-12-04.log](evidence/downstream-consumer-v0.10.0-2026-12-04.log)、[docsrs-v0.10.0-2026-12-04.log](evidence/docsrs-v0.10.0-2026-12-04.log) |

### Web（真实 Chrome 有头/无头 CDP + Firefox/WebKit Playwright）

> **2026-12-06 最终复跑（现行口径）**：`web-smoke.ps1` 日志含 **32 个阶段**
> （6 个构建/绑定 + 26 个浏览器阶段）并已 PASS，末行 `WEB SMOKE: PASS`
> （[web-smoke-2026-12-06-ime-b2-axtree.log](evidence/cross-platform/web-smoke-2026-12-06-ime-b2-axtree.log)）。
> 上一轮 25 个浏览器检查点与更早的 22 阶段日志仅保留历史对照。

| 检查 | 结果 |
|---|---|
| `scripts/web-smoke.ps1` 全量真实 Chrome smoke（当前） | **M5-A 最终复跑 PASS（2026-12-06）**：末行 `WEB SMOKE: PASS`；在 B2 AXTree 基础上新增 ARIA 镜像可编辑语义断言（`aria-readonly=false` / `aria-multiline=true`，镜像 `focused=false`，原生代理 `focused=true`）；渲染 / HiDPI / 剪贴板 / 单行 IME / 多行 TextArea IME 组字与全选替换 / ARIA 拓扑与内容恢复 / 焦点遍历 / 多实例 / Fullscreen / WebGL2 场景与多纹理批次，以及严格 action 参数、UI trace、Web Tick、权限拒绝降级均通过。 | [web-smoke-2026-12-06-mirror-editable-semantics.log](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log) |
| Web ARIA 文本镜像可编辑语义（M5-A，2026-12-06） | **PASS**：textbox 镜像声明 `aria-readonly="false"`（禁用控件为 `true`），多行节点声明 `aria-multiline="true"`；真实 Chrome AXTree 断言镜像 `role=textbox`、`name=备注`、`multiline=true`、`readonly=false`、`focused=false`，真实焦点仍在 `#y901-ime-multiline`。镜像 AX value 的换行会被 Chrome 折叠为空格，完整正文仍以原生代理为准。**不是** `contenteditable` 镜像 | [web-smoke-2026-12-06-mirror-editable-semantics.log](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log) |
| `scripts/nvda-web-smoke.ps1` 真实 NVDA + 真实 Chrome（2026-12-06） | **PASS（末行 `NVDA_WEB_SMOKE_OK`）**：真实 NVDA 2026.2 对真实非 headless Chrome 的多行 `TextArea` 代理产生 `speech.speak` 事件，实际播报含“备注 / 编辑框 / 多行 / 当前值”“切换目标 / 当前值：tail”“替换 完成 / 已选择”；同时保留 CDP 的 AXTree value/`multiline`/`focused` 与 input↔textarea 往返断言。**不是**人耳主观听感、Safari/macOS 或真实 OS 输入法候选窗验收 | [a11y-nvda-web-2026-12-06.log](evidence/cross-platform/a11y-nvda-web-2026-12-06.log)、[a11y-nvda-web-run-2026-12-06.log](evidence/cross-platform/a11y-nvda-web-run-2026-12-06.log) |
| Web IME B2 多行全文/选区代理（2026-12-06） | **PASS**：非敏感 `TextArea` 使用独立隐藏 `<textarea>`；组字 `ni → 你`、插入换行、`Ctrl+A` 全选替换、单行/多行代理往返切换均核对 value/selection；切焦先迁焦点再隐藏旧代理。Chrome `getPartialAXTree` 断言 `role=textbox`、`name=备注`、完整 value、`multiline=true`、`focused=true`。证据 [ime-b2-focused-2026-12-06.log](evidence/ime-b2-focused-2026-12-06.log)、[ime-b2-axtree-2026-12-06.log](evidence/ime-b2-axtree-2026-12-06.log) | <!-- counts-exempt -->
| `scripts/web-smoke.ps1` 上一轮快照（历史） | **25 个浏览器检查点 PASS**；保留作生命周期 P1 与严格调试参数的历史对照，不作为本轮最终复跑证据。 | [web-smoke-2026-12-06-p1-lifecycle.log](evidence/cross-platform/web-smoke-2026-12-06-p1-lifecycle.log) |
| Web 生命周期 / 严格调试参数（2026-12-06） | **PASS**：`create_runtime()` 创建即登记 registry；`quit` / `dispose` 帧内延迟到 microtask 收尾，rAF 停止、registry 清空、IME 桥删除、canvas 保留；无参探针在多实例下拒绝歧义；`set_text` 夹带额外字段被“只接受参数”拒绝且零命令副作用；UI action trace 记录 2 条真实 action、清空后不被 `Tick` 冲刷；`EVENT_SECRET_901` / `COMMAND_SECRET_901` 零泄漏。证据 [debug-trace 严格参数](evidence/cross-platform/web-debug-action-trace-browser-2026-12-06-strict.log)、[Chrome smoke](evidence/cross-platform/web-smoke-2026-12-06-final.log) | <!-- counts-exempt -->
| 模板生命周期 smoke（2026-12-06 B2） | **PASS**：按模板 `Cargo.lock` 匹配 `wasm-bindgen`，构建 wasm 后验证默认 runtime 注册、`quit` 后 `y901_debug_runtimes()` 为空、`y901_tree_probe_for('default')` / `debug_snapshot_for('default')` 报找不到 runtime、`#y901-ime` 与 `#y901-ime-multiline` 删除、canvas 保留；结果 `runtimesAfter=0 imeGone=True imeMultilineGone=True canvasStayed=True`。证据 [web-template-smoke-2026-12-06-ime-b2.log](evidence/web-template-smoke-2026-12-06-ime-b2.log) | <!-- counts-exempt -->
| Windows 原生 debug smoke（2026-12-06） | **PASS**：stats-on / stats-off、语义树、脱敏查询、真实 secret 查询与弹层查询在真实 D3D11 后端依次通过，末行 `NATIVE DEBUG SMOKE: PASS`。证据 [native-debug-smoke-2026-12-06-final.log](evidence/native-debug-smoke-2026-12-06-final.log) | <!-- counts-exempt -->
| 原生 / Web profile 字段统一（2026-12-06） | **PASS**：`Y901_PROFILE` 输出 `Y901_PROFILE_JSON`（`schema_version=1`、`p50_us` / `p95_us` / `p99_us` / `max_us`、`max_frame.total_frame` / `present_stage`）；原生 probe `--stats` 与 Web debug 统计开关都产生同一 schema 的 `debug.profile`，关闭即丢弃；Win32 软后端 smoke 断言 `present_stage=present_blocking`（直接 JSON：`samples=1` / `present_stage_us=78`）。证据 [profile-json-2026-12-06.log](evidence/profile-json-2026-12-06.log)、[native-debug-smoke-2026-12-06-profile.log](evidence/native-debug-smoke-2026-12-06-profile.log)、[native-debug-profile-stats-2026-12-06.json](evidence/native-debug-profile-stats-2026-12-06.json) | <!-- counts-exempt -->
| 图集压力 schema v2（2026-12-06） | **PASS**：`ATLAS_PRESSURE_JSON` 使用 snake_case schema v2，`limits` 与实测字段同名；阈值单一来源 `y901_render::atlas_pressure::LIMITS`；128×128 夹具 112 帧、热集重光栅化 0、单帧驱逐峰值 16、单帧脏区峰值 5、整图重打包 37 帧。证据 [atlas-pressure-2026-12-06-schema2.log](evidence/performance/atlas-pressure-2026-12-06-schema2.log) | <!-- counts-exempt -->
| Web release bundle（2026-12-06 M5-A） | `www/pkg` **1,210,753 / 1,310,720 B**、`pkg-a11y` **1,433,796 / 1,572,864 B**、`pkg-shaping` **1,873,569 / 2,097,152 B**、`pkg-webgl` **1,302,167 / 1,310,720 B**，`[wasm-budget] PASS`。证据 [wasm-budgets-2026-12-06-m5a.log](evidence/wasm-budgets-2026-12-06-m5a.log) | <!-- counts-exempt -->
| Web release bundle（2026-12-07 M1） | **PASS**：release bindgen 去掉 wasm name/producers 段（dev 保留 name），`www/pkg-webgl` 从 1,306,673 B 降到 **1,133,002 / 1,245,184 B**（回收 **173,671 B**），默认 `www/pkg` 1,213,275 → **1,058,993 B**；`web-smoke` 产出 WebGL 后强制复查预算，`check-wasm-budgets.ps1 -SelfTest` 覆盖解析与零/负/超限/精确边界。证据 [wasm-budgets-2026-12-07-m1.log](evidence/wasm-budgets-2026-12-07-m1.log)、[web-build-release-2026-12-07-m1.log](evidence/web-build-release-2026-12-07-m1.log) | <!-- counts-exempt -->
| Workbench release Web bundle（2026-12-09 初次，2026-12-10 当前复验） | **NON-RELEASE PASS**：`scripts/workbench-web-build.ps1` 按 Workbench 自己的 `Cargo.lock` 选择 wasm-bindgen，构建 release + `a11y` 到 `web/pkg-release`，去掉 name/producers 段并检查 `bundle_budget_workbench`。初次实测 1,413,367 B；本轮收紧 probe/export 隔离后为 **1,405,074 / 1,835,008 B**，`[wasm-budget] PASS`，JS/WASM 均不含 renderer/event/tree/debug/clipboard/text probe。`gate.ps1 -ReleaseEvidence` 已接入；默认框架 CI 的 `wasm-shaping-bundle` 不包含 Workbench。debug smoke 的 4.6 MB 不是发布体积证据。证据 [workbench wasm budget](evidence/wasm-budget-workbench-2026-12-09.log)、[release smoke](evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。 | <!-- counts-exempt -->
| Workbench release Web smoke（2026-12-10，工作树） | **NON-RELEASE PASS**：真实 Chrome 加载 `index.html?profile=release` 的 `web/pkg-release`，五个核心 ARIA DOM 节点、canvas 真实像素、单窗口工具栏不存在、Ctrl+K 打开/关闭与焦点归还全部通过。`workbench-release` 探针不调用树 / debug snapshot / renderer 探针，并断言 `y901_tree_probe*`、`y901_debug_*` 与页面调试桥均不存在；`gate.ps1 -WebSmoke -ReleaseEvidence` 与静态守卫已锁定 `-Profile release -SkipBuild`，默认框架 CI 不包含 Workbench。本地 `gate.ps1 -WebSmoke -ReleaseEvidence` 复用同一产物并固定日志 `target/workbench-web-release-smoke.log`，PrePublish readiness 缺 PASS 标记即失败。2026-12-10 本机以 `-SkipGpu` 实跑时已输出 `[gate] ok: Workbench release Web smoke passed`；整门禁仅因工作树未冻结、numbers 无法绑定 `WORKTREE_DIRTY=0` 而停止，不能作为发布证据。debug 与 release 两条 smoke 均 PASS。证据 [workbench release smoke](evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。 | <!-- counts-exempt -->
| 原生 Safari release 门禁（2026-12-10，工作树） | **NOT RUN**：`.github/workflows/safari.yml` 与 `scripts/web-safari-smoke.mjs` 固定 `macos-15-intel`，通过 Apple `safaridriver` 加载 Workbench release，验证核心 ARIA、release 无调试导出、canvas 像素、Ctrl+K 与焦点归还；没有 SKIP 分支。`check-safari-evidence.mjs --require-release` 还要求当前 HEAD、GitHub Actions 数值 run/attempt、24 小时时效和两张真实 PNG（完整 chunk/CRC、尺寸、哈希、非纯色）；探针/契约 `--self-test` 全绿，但尚未取得 macOS CI artifact，因此 Safari/macOS 不能作为发布通过。 | <!-- counts-exempt -->
| NVDA 音频/ASR（2026-12-10，工作树） | **NON-RELEASE / 待新证据**：功能层曾得到真实 NVDA 2026.2 + 默认扬声器回环 + Whisper 中文识别 PASS，末行 `NVDA_AUDIO_SMOKE_OK`；但归档缺少 `HEAD`、`WORKTREE_DIRTY`、脚本/NVDA/demo/WAV 哈希。严格 readiness 现在会拒绝，发布模式还要求 `wav=` 指向的本机 WAV 存在且实际 SHA-256 匹配；必须在干净树重跑 `scripts/nvda-a11y-audio-smoke.ps1 -Asr`。 | [音频证据（仅功能层）](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-10.log) |
| Win32 微软拼音真机（2026-12-10，工作树） | **NON-RELEASE / 待新证据**：真实 `SendInput` 驱动微软拼音的十项 checks、候选窗 PID/TID 与截图均曾通过，末行 `WIN32_IME_SMOKE_OK`；但归档 result JSON 缺少 `provenance.head`、`worktreeDirty`、`scriptSha256`、`executableSha256`，严格 readiness 现在会拒绝。必须在干净树重跑 `scripts/win32-ime-acceptance.ps1`。 | [结果 JSON（仅功能层）](evidence/cross-platform/win32-ime-result-2026-12-10.json) |
| 1080p frame + tree ops（2026-12-07 M1） | **PASS**：`perf-gate.ps1 -Only frame` 完整 60 帧 D3D11/Soft 均 PASS（D3D11 full p95 6.89–6.95 ms / partial 7.27–7.42 ms；Soft full 4.90–4.97 ms / partial 0.058–0.076 ms）；默认 `perf-gate.ps1 -Offline` 含 10k/50k tree ops 全绿（10k hit 1.7 ms / focus 4.2 ms / snapshot 14.6–15.8 ms；50k 22.2–25.7 / 7.5–8.1 / 142.9–149.8 ms）。证据 [perf-gate-2026-12-07-m1.log](evidence/performance/perf-gate-2026-12-07-m1.log)、[perf-gate-frame-1080p-2026-12-07-m1.log](evidence/performance/perf-gate-frame-1080p-2026-12-07-m1.log) | <!-- counts-exempt -->
| 0.13 M1 性能门禁收口（2026-12-07） | **PASS**：默认 `perf-gate.ps1 -Offline` **9/9**（新增 shaped/bidi 与 atlas）；frame 60 帧 × 3 轮 Strict PASS，D3D11 full/partial p95 8.05–8.43 / 8.09–8.34 ms、Soft full 5.15–7.57 ms / partial 0.056–0.127 ms、static 0.1–0.2 µs；三轮最大相对波动 D3D11 **4.57%**、Soft **33.47%**，亚毫秒场景用 500 µs 绝对抖动；shaped p95 no clip **1.375 ms** / clip **1.248 ms** / measure **0.182 µs**；atlas 112 帧 reset 0、热集重光栅化 0、上传峰值 1 批 / 5 矩形 / 67,648 B。证据 [perf-gate-final](evidence/performance/perf-gate-2026-12-07-m1-final.log)、[frame-3rounds](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds.log)、[stability](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds-stability.json)、[shaping](evidence/performance/perf-shaping-2026-12-07-m1.log)、[atlas](evidence/performance/perf-atlas-2026-12-07-m1.log) | <!-- counts-exempt -->
| 0.14 本地性能门禁（2026-12-10，工作树） | **NON-RELEASE PASS**：默认 `perf-gate.ps1 -Offline` **9/9 PASS**，summary `ok=true`、`releaseReady=false`；shaped/bidi 五场景 p95 约 **1.18–1.21 ms**，重复 measure p95 **0.175 µs**；atlas pressure 112 帧 **0 reload / 热集重光栅化 0**，上传峰值 **1 批 / 5 矩形 / 67,648 B**。工作树 `WORKTREE_DIRTY=173`，发布前必须在干净树重跑。证据 [perf-gate](evidence/performance/perf-gate-2026-12-10-0.14-candidate.log)、[summary](evidence/performance/perf-gate-summary-2026-12-10-0.14-candidate.json)。 | <!-- counts-exempt -->
| 2026-12-03 最终 Chrome smoke 证据 | [web-smoke-tree-aria-final-2026-12-03.log](evidence/cross-platform/web-smoke-tree-aria-final-2026-12-03.log) |
| 2026-12-04 变化事件 Web 回归 | **PASS（21 步）**：Tabs 键盘 / `Home` / `End` 与 ARIA 活动页签、ARIA 节点委托激活、焦点代理、Web Tick、WebGL2 场景与上下文恢复；证据 [web-smoke-change-events-2026-12-04.log](evidence/cross-platform/web-smoke-change-events-2026-12-04.log) |
| 2026-12-04 表单禁用态 Web 回归 | **PASS（21 步）**：禁用态相关的 Tab / ARIA 路径、Web Tick、WebGL2 场景、剪贴板降级与开发者调试接口；证据 [web-smoke-disabled-controls-2026-12-04.log](evidence/cross-platform/web-smoke-disabled-controls-2026-12-04.log) |
| 2026-12-04 FormField Web 回归 | **PASS（21 步）**：与 FormField 语义投影相关的 ARIA 镜像 / 节点激活路径、Web Tick、WebGL2 场景、剪贴板降级与开发者调试接口；字段 required / invalid 另由 `snapshot_json`、AccessKit 与 ARIA 测试覆盖；证据 [web-smoke-form-field-2026-12-04.log](evidence/cross-platform/web-smoke-form-field-2026-12-04.log) |
| 2026-12-04 FormField 嵌套投影 Web 回归 | **PASS（21 步）**：ARIA 镜像 / 节点激活、焦点代理、Web Tick、WebGL2 场景与上下文恢复、开发者调试快照均通过；嵌套字段语义另由 `snapshot()` / `snapshot_json()` 集成测试覆盖；证据 [web-smoke-form-field-nested-2026-12-04.log](evidence/cross-platform/web-smoke-form-field-nested-2026-12-04.log) |
| `y901-backend-web --features a11y` 单测 | **109 lib + 8 golden passed / 0 failed**；证据 [web-feature-tests-tree-aria-final-2026-12-03.log](evidence/web-feature-tests-tree-aria-final-2026-12-03.log) | <!-- counts-exempt -->
| `y901-backend-web --features webgl` 单测 | **92 lib + 8 golden passed / 0 failed**；证据 [web-feature-tests-tree-aria-final-2026-12-03.log](evidence/web-feature-tests-tree-aria-final-2026-12-03.log) | <!-- counts-exempt -->
| binding golden | **8 passed / 0 failed** |
| Firefox / WebKit Playwright 矩阵 | **PASS（2026-12-06 B2 复跑）**：Firefox 159.0 与 WebKit 27.2 均通过交互 / Tab+ARIA / ARIA 节点激活（`ariaActivate=save/1`）/ 多行 TextArea 代理 `7->5` 与 `y901-ime` ↔ `y901-ime-multiline` 往返 / Fullscreen 进入退出 / 多实例，以及 WebGL2 场景（157 实例 / 1 批次、空闲零提交、丢失/恢复/重建 1 次）。本次两端 Ctrl+C/V 均 `PASS/EXTERNAL-901`；WebKit 仍是 Windows MiniBrowser，不是 Safari/macOS 验收。无手势 Fullscreen 拒绝子项因 Playwright 自动激活而 **SKIP**，仅 Chrome/CDP 覆盖。treeitem 默认展开/折叠仍只在 Chrome/CDP 覆盖。证据 [web-cross-browser-2026-12-06-ime-b2.log](evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log) |
| 本轮复合控件 / 浮层 / 触摸 / ARIA 激活 / 指针与滚轮合并 / 剪贴板 / 多实例 / WebGL2 证据 | [web-composites-keyboard-2026-12-01.log](evidence/cross-platform/web-composites-keyboard-2026-12-01.log) / [web-overlays-keyboard-2026-12-01.log](evidence/cross-platform/web-overlays-keyboard-2026-12-01.log) / [web-touch-2026-12-01.log](evidence/cross-platform/web-touch-2026-12-01.log) / [web-aria-activation-2026-12-02.log](evidence/cross-platform/web-aria-activation-2026-12-02.log) / [web-pointer-coalesce-2026-12-02.log](evidence/cross-platform/web-pointer-coalesce-2026-12-02.log) / [web-wheel-coalesce-2026-12-02.log](evidence/cross-platform/web-wheel-coalesce-2026-12-02.log) / [web-clipboard-multitouch-2026-12-01.log](evidence/cross-platform/web-clipboard-multitouch-2026-12-01.log) / [web-clipboard-degrade-2026-12-02.log](evidence/cross-platform/web-clipboard-degrade-2026-12-02.log) / [web-smoke-2026-12-01-multi.log](evidence/cross-platform/web-smoke-2026-12-01-multi.log) / [web-smoke-2026-12-01-webgl.log](evidence/cross-platform/web-smoke-2026-12-01-webgl.log) / [web-smoke-2026-12-01-webgl-context-recovery.log](evidence/cross-platform/web-smoke-2026-12-01-webgl-context-recovery.log) |
| 开发者调试 / 语义树标签 / action 派发 / 事件轨迹证据 | [web-debug-devtools-2026-12-02.log](evidence/cross-platform/web-debug-devtools-2026-12-02.log) / [web-param-action-2026-12-02.log](evidence/cross-platform/web-param-action-2026-12-02.log) / [web-smoke-2026-12-02-trace.log](evidence/cross-platform/web-smoke-2026-12-02-trace.log) |
| Web GPU 场景证据 | 真实 Chrome + SwiftShader：`renderer=webgl2`、`first=full`、空闲 `gpuFrames`/`uploadedFrames` 不增长、输入后 157 实例/157 绘制/1 批次/616 B 图集上传；丢失/恢复 `lost=1 restored=1 rebuilds=1`，恢复后回到场景。恢复前后显著差异 1.70%，WebGL2/2D 为 1.92%（单通道容差 2，阈值 3%）；多纹理页实测 5 批次 / 74 绘制，与 2D 差异 1.3646% [web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log) |
| Web 多纹理批次证据 | `webgl-batches.html` 在真实 Chrome 中实测 `renderer=webgl2`、`batches=5`（期望 ≥5）、`drawn=74`，文本输入 `admin → adminZ`；WebGL2 与 2D 基线显著差异 **1.3646%**（单通道容差 2，阈值 3%）。证据 [web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log) |
| Web 2D 通道与纹理回退证据 | 2D 使用 `chunks_exact(4)` BGRA→RGBA（32 位变体在宿主机与 Node/V8 都更慢，已弃用）；WebGL2 场景 shader 编译失败时保留同一上下文的 BGRA 纹理上屏；[wasm32 微基准](evidence/web-bgra-swap-microbench-2026-12-02.log) / [历史纹理路径复验](evidence/cross-platform/web-smoke-2026-12-02-terminal-split.log) |
| Web Tick 心跳证据 | [web-smoke-2026-12-02-web-tick.log](evidence/cross-platform/web-smoke-2026-12-02-web-tick.log) |
| 跨浏览器证据 | [web-cross-browser-2026-12-06-ime-b2.log](evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log) / [web-cross-browser-2026-12-03-tree-aria-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log) / [web-cross-browser-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-gpu-batches-final.log) / [web-cross-browser-2026-12-03-gpu-scene-cache.log](evidence/cross-platform/web-cross-browser-2026-12-03-gpu-scene-cache.log) / [web-cross-browser-2026-12-02-bgra-swizzle.log](evidence/cross-platform/web-cross-browser-2026-12-02-bgra-swizzle.log) / [web-cross-browser-2026-12-01.log](evidence/cross-platform/web-cross-browser-2026-12-01.log) / [web-cross-browser-2026-12-02-clipboard-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-clipboard-fix.log) / [web-cross-browser-2026-12-02-pointer-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log) / [web-cross-browser-2026-12-02-wheel-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log) / [web-cross-browser-2026-12-02-aria-activation.log](evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log) |

### Linux（Ubuntu 22.04 / WSL2 + Xvfb；scripts/linux-verify.sh）

| 检查 | 结果 |
|---|---|
| Linux 默认测试（`xvfb-run cargo test --workspace`，M3 干净树 HEAD=894507f，历史） | **2204 passed / 0 failed / 44 ignored / 269 targets**（WORKTREE_DIRTY=0） |
| Linux x11 `check --all-targets` | exit 0 |
| Linux x11 `golden` | 37 passed / 0 failed |
| Linux `xvfb-run real_window` | 72 passed / 0 failed / 2 ignored（含 XDND 四步链路、Leave 不关窗、FocusIn/FocusOut 与失焦按键状态清零、wheel/side buttons、repeat、TARGETS ATOM、X11 原生弹层独立窗口 / 多层栈 / 指针与键盘抓取 / 鼠标与按键回灌 / 两路抓取冲突退避重试与自动恢复 / 失焦关闭 / 资源清理 / 帧边界 Ungrab+Sync / 丢失 MouseUp 对账）；证据 [linux-verify-2026-12-08.log](evidence/cross-platform/linux-verify-2026-12-08.log) |
| Xvfb + Openbox 3.6.1（2026-12-10，工作树 NON-RELEASE） | **PASS**：私有 Xvfb + Openbox + llvmpipe，默认套件 **293 passed / 0 failed / 7 ignored**，`session_runtime --ignored` **4 passed**（20 轮开关窗口），`real_window` **73 passed / 2 ignored**，GPU 场景 **4 passed**、`protocol_and_resize` **12 passed**；末行 `[x11-openbox] PASS (NON-RELEASE; Xvfb + Openbox + llvmpipe)`。覆盖 EWMH 聚焦、WM 装饰/重定位、关闭、XID/grab/root children 生命周期。**不是物理桌面或物理 GPU 证据**；证据 [x11-openbox-2026-12-10.log](evidence/cross-platform/x11-openbox-2026-12-10.log) | <!-- counts-exempt -->
| X11 本轮修复复验（2026-12-10，bare Xvfb） | **PASS（NON-RELEASE）**：`xvfb-run -a cargo test -p y901-backend-x11 -- --test-threads=1` 为 **301 passed / 0 failed / 7 ignored**，其中 `real_window` **73 passed / 2 ignored**、golden **37**、GPU **4**、protocol/resize **12**。覆盖帧边界 IME 世代、双原生弹层独立 context、旧 `FocusOut` 不误清新 owner、剪贴板 deadline、IBus detach 与 XDND 映射顺序。**不是物理桌面/GPU 证据**。 | <!-- counts-exempt -->
| Linux X11 原生弹层专项 | 独立 `override-redirect` 窗口，`TranslateCoordinates` 位置无漂移，打开后同时持有 `GrabPointer` 与 `GrabKeyboard`；弹层内外 ButtonPress/Release 坐标回灌正确，合成 `KeyPress('a')` / `KeyRelease('a')` 回灌为主窗口 `KeyDown` / `KeyUp`，按键复用主窗口 keymap / IME / repeat，弹层 Esc 不触发全屏退出；任一路抓取冲突时继续显示并跳过对应全局抓取，按 100ms→2s 退避重试，外部释放后两路自动恢复，主窗口失焦关闭，关闭后两路抓取释放且窗口资源清理；证据 [linux-x11-native-popup-keyboard-2026-12-04.log](evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log)、[linux-x11-native-popup-grab-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-grab-2026-12-03.log)、[linux-verify-focus-key-reset-2026-12-04.log](evidence/cross-platform/linux-verify-focus-key-reset-2026-12-04.log) |
| Linux X11 GPU 场景 | `gpu_scene_x11` **4 passed / 0 failed**（弹层合入后复验）、`protocol_and_resize` **10 passed / 0 failed**；llvmpipe + Xvfb 下覆盖多纹理批次、真实提交到达 X server、连续重建 5 个窗口与双窗口像素隔离；GPU 证据 [linux-x11-native-popup-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-gpu-2026-12-03.log)，`protocol/resize` 见 [linux-x11-tree-aria-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-tree-aria-gpu-2026-12-03.log) |
| X11 IBus InputContext 显式销毁 | 真实 IBus 1.5.26 + libpinyin + Xvfb：两个独立弹层 context 各自获得不同对象路径，FocusIn / FocusOut 后通过 `org.freedesktop.IBus.Service.Destroy` 显式销毁；真实 IBus 定向 **1/1**、X11 lib **156/156**、真实 X11 弹层 IME **8/8**、完整 `real_window` **72 passed / 2 ignored**、clippy `-D warnings` 通过。证据 [linux-ibus-destroy-2026-12-06.log](evidence/linux-ibus-destroy-2026-12-06.log)、[完整 real_window](evidence/cross-platform/linux-x11-real-window-ibus-destroy-2026-12-06.log) | <!-- counts-exempt -->
| Linux x11 `clippy --all-targets -- -D warnings` | exit 0（补上 Windows 门禁看不到的 `#[cfg(unix)]` 代码） |
| Linux `render stroke_round_aa` / `extras sgr_reverse` / `ui+widgets` / `full workspace` | 全部 exit 0（脚本汇总 16/16） |
| Linux `y901-render --features shaping --lib` 定向 | **142 passed / 0 failed / 1 ignored**；覆盖 shaped 布局缓存、LUT 键、字形贴图与 SIMD/标量逐像素对拍，证据 [linux-shaping-glyphcache-2026-12-03.log](evidence/cross-platform/linux-shaping-glyphcache-2026-12-03.log) | <!-- counts-exempt -->

> 该表当前值来自 2026-12-08 0.13 M2 完整 15 步全量复测（`HEAD=de38732`，
> `WORKTREE_DIRTY=0`，`SKIP_COUNT=0`；`real_window` 72+2 ignored，
> `session_runtime --ignored` 3/0；主窗口 grab 由帧边界 Ungrab+Sync，
> 外部冲突解除后自动恢复，XID/root children 回收已验证）。
> WSL 上必须设置 `LIBGL_ALWAYS_SOFTWARE=1` 使用 llvmpipe；否则 Mesa D3D12
> 在 EGL 退出阶段会 SIGSEGV，属于环境问题而非框架断言失败。
> 更早的 2026-11-22 **第三次**复测
> （TextArea 加入后重跑）为 1054 项，比第二次的 1035 多 19 条（18 条 TextArea
> 用例 + 1 条 doctest）。
> 更早的首次 1031（Web ARIA 接线前）见 git 历史与本文件旧版本。

> Linux 历史机器证据：[`linux-verify-2026-12-08-0.13.1.log`](evidence/cross-platform/linux-verify-2026-12-08-0.13.1.log)；该日志带 `HEAD=4faa752` / `WORKTREE_DIRTY=0` 戳，15 步全 0 且 `SKIP_COUNT=0`，全量 **2230 passed / 44 ignored / 269 targets**，是 0.13.1 元数据热修的干净树证据。0.13.0 的对应日志为 [`linux-verify-2026-12-08.log`](evidence/cross-platform/linux-verify-2026-12-08.log)（`HEAD=cf800c0`）。M3 历史干净树证据（2204/44/269）记录在历史文档与 git 历史中；上一轮 M2 证据为 [`linux-verify-2026-12-08-m2-isolation.log`](evidence/cross-platform/linux-verify-2026-12-08-m2-isolation.log)，0.12.0 发布证据为 [`linux-verify-2026-12-07.log`](evidence/cross-platform/linux-verify-2026-12-07.log)。更早记录均为历史对照：<!-- counts-exempt -->
> 上一轮 [`linux-verify-form-field-nested-2026-12-04.log`](evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log)、
> 上一轮 [`linux-verify-disabled-controls-2026-12-04.log`](evidence/cross-platform/linux-verify-disabled-controls-2026-12-04.log)、
> 上一轮 [`linux-verify-slider-input-2026-12-04.log`](evidence/cross-platform/linux-verify-slider-input-2026-12-04.log)、
> 上一轮 [`linux-verify-listview-filter-2026-12-04.log`](evidence/cross-platform/linux-verify-listview-filter-2026-12-04.log)、
> 上一轮 [`linux-verify-listview-multiselect-2026-12-04.log`](evidence/cross-platform/linux-verify-listview-multiselect-2026-12-04.log)、
> [`linux-verify-focus-key-reset-2026-12-04.log`](evidence/cross-platform/linux-verify-focus-key-reset-2026-12-04.log)
> 与 [`linux-verify-2026-12-03.log`](evidence/cross-platform/linux-verify-2026-12-03.log)
> 与 [`linux-x11-native-popup-keyboard-2026-12-04.log`](evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log)
> 与 [`linux-x11-focus-key-reset-2026-12-04.log`](evidence/cross-platform/linux-x11-focus-key-reset-2026-12-04.log)
> 与 [`linux-x11-tree-aria-gpu-2026-12-03.log`](evidence/cross-platform/linux-x11-tree-aria-gpu-2026-12-03.log)
> 以及 [`linux-shaping-glyphcache-2026-12-03.log`](evidence/cross-platform/linux-shaping-glyphcache-2026-12-03.log)；
> 下方“Linux 2026-12-04 当轮证据”长链包含该日全量复测及更早快照，用于历史追溯。

Linux 历史证据（更早）：[`linux-verify-2026-11-29-column-headers.log`](evidence/cross-platform/linux-verify-2026-11-29-column-headers.log)，上一轮 [`linux-verify-2026-11-29-table-active-cell.log`](evidence/cross-platform/linux-verify-2026-11-29-table-active-cell.log)，上一轮 [`linux-verify-2026-11-29-perf-guards.log`](evidence/cross-platform/linux-verify-2026-11-29-perf-guards.log)，上一轮 [`linux-verify-2026-11-29-textarea-listview.log`](evidence/cross-platform/linux-verify-2026-11-29-textarea-listview.log)，上一轮 [`linux-verify-2026-11-28-table-tree-a11y.log`](evidence/cross-platform/linux-verify-2026-11-28-table-tree-a11y.log)，上一轮 [`linux-verify-2026-11-28-live-regions.log`](evidence/cross-platform/linux-verify-2026-11-28-live-regions.log)，上一轮 [`linux-verify-2026-11-28-a11y-labels.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-labels.log)，上一轮 [`linux-verify-2026-11-28-a11y-semantics.log`](evidence/cross-platform/linux-verify-2026-11-28-a11y-semantics.log)，上一轮 [`linux-verify-2026-11-28-tab-indent.log`](evidence/cross-platform/linux-verify-2026-11-28-tab-indent.log)，上一轮 [`linux-verify-2026-11-28-textinput-mip.log`](evidence/cross-platform/linux-verify-2026-11-28-textinput-mip.log)，上一轮 [`linux-verify-2026-11-28-frame-step.log`](evidence/cross-platform/linux-verify-2026-11-28-frame-step.log)，上一轮 [`linux-verify-2026-11-28-selection-paste.log`](evidence/cross-platform/linux-verify-2026-11-28-selection-paste.log)，上一轮 [`linux-verify-2026-11-28-table-columns.log`](evidence/cross-platform/linux-verify-2026-11-28-table-columns.log)，上一轮 [`linux-verify-2026-11-28-scroll-stick.log`](evidence/cross-platform/linux-verify-2026-11-28-scroll-stick.log)，上一轮 [`linux-verify-2026-11-28-virtualization.log`](evidence/cross-platform/linux-verify-2026-11-28-virtualization.log)，上一轮 [`linux-verify-2026-11-28-encode-props.log`](evidence/cross-platform/linux-verify-2026-11-28-encode-props.log)，上一轮 [`linux-verify-2026-11-28-zwj.log`](evidence/cross-platform/linux-verify-2026-11-28-zwj.log)，上一轮 [`linux-verify-2026-11-28-layout-props.log`](evidence/cross-platform/linux-verify-2026-11-28-layout-props.log)，上一轮 [`linux-verify-2026-11-27-dirty-bounds.log`](evidence/cross-platform/linux-verify-2026-11-27-dirty-bounds.log)，上一轮 [`linux-verify-2026-11-27-core-props.log`](evidence/cross-platform/linux-verify-2026-11-27-core-props.log)，上一轮 [`linux-verify-2026-11-27-win32-close.log`](evidence/cross-platform/linux-verify-2026-11-27-win32-close.log)，上一轮 [`linux-verify-2026-11-27-invalidation.log`](evidence/cross-platform/linux-verify-2026-11-27-invalidation.log)，上一轮 [`linux-verify-2026-11-27-hygiene.log`](evidence/cross-platform/linux-verify-2026-11-27-hygiene.log)，上一轮 [`linux-verify-2026-11-27-text-edit.log`](evidence/cross-platform/linux-verify-2026-11-27-text-edit.log)，上一轮 [`linux-verify-2026-11-27-cluster.log`](evidence/cross-platform/linux-verify-2026-11-27-cluster.log)，上一轮 [`linux-verify-2026-11-27-a11y.log`](evidence/cross-platform/linux-verify-2026-11-27-a11y.log)，上一轮 [`linux-verify-2026-11-27-lf.log`](evidence/cross-platform/linux-verify-2026-11-27-lf.log)。上一轮 [`linux-verify-2026-11-27-collector.log`](evidence/cross-platform/linux-verify-2026-11-27-collector.log)。上一轮 [`linux-verify-2026-11-27-ci-fix.log`](evidence/cross-platform/linux-verify-2026-11-27-ci-fix.log)。上一轮 [`linux-verify-2026-11-27-atlas-overflow.log`](evidence/cross-platform/linux-verify-2026-11-27-atlas-overflow.log)。上一轮 [`linux-verify-2026-11-26-popup-hit.log`](evidence/cross-platform/linux-verify-2026-11-26-popup-hit.log)。上一轮 [`linux-verify-2026-11-26-instance-capacity.log`](evidence/cross-platform/linux-verify-2026-11-26-instance-capacity.log)。上一轮 [`linux-verify-2026-11-26-soft-stats.log`](evidence/cross-platform/linux-verify-2026-11-26-soft-stats.log)（RenderStats A6：Win32 `--force-soft` 软路径埋点；Linux 侧用于确认无回归）。
Linux 2026-12-04 当轮证据：[`linux-verify-number-input-wheel-combo-events-2026-12-04.log`](evidence/cross-platform/linux-verify-number-input-wheel-combo-events-2026-12-04.log)（上一轮：[`linux-verify-input-events-2026-12-04.log`](evidence/cross-platform/linux-verify-input-events-2026-12-04.log)、[`linux-verify-listview-filter-2026-12-04.log`](evidence/cross-platform/linux-verify-listview-filter-2026-12-04.log)、[`linux-verify-listview-multiselect-2026-12-04.log`](evidence/cross-platform/linux-verify-listview-multiselect-2026-12-04.log)、[`linux-verify-table-multiselect-2026-12-04.log`](evidence/cross-platform/linux-verify-table-multiselect-2026-12-04.log)、[`linux-verify-table-filter-2026-12-04.log`](evidence/cross-platform/linux-verify-table-filter-2026-12-04.log)、[`linux-verify-multisort-2026-12-04.log`](evidence/cross-platform/linux-verify-multisort-2026-12-04.log)、[`linux-verify-table-resize-2026-12-04.log`](evidence/cross-platform/linux-verify-table-resize-2026-12-04.log)、[`linux-verify-v0.10.0-2026-12-04.log`](evidence/cross-platform/linux-verify-v0.10.0-2026-12-04.log)，再上一轮：[`linux-verify-focus-key-reset-2026-12-04.log`](evidence/cross-platform/linux-verify-focus-key-reset-2026-12-04.log)，历史快照：[`linux-verify-2026-12-04.log`](evidence/cross-platform/linux-verify-2026-12-04.log)）。更早的软文本、布局与编码快照见上方“Linux 历史证据”与 `docs/evidence/cross-platform/` 目录。
同日的更早记录（按时间倒序，均在同目录）：`linux-verify-2026-11-26-web-stats.log`（A5 Web）、`linux-verify-2026-11-26-x11-stats.log`（A4 X11）、`linux-verify-2026-11-26-x11-encode.log`（X11 编码器长度）、`linux-verify-2026-11-26-atlas.log`（图集帧边界）、`linux-verify-2026-11-26-x11-deadline.log`（读取层 deadline）、`linux-verify-2026-11-26-x11-read.log`（半包重组 / `bytes_after`）、`linux-verify-2026-11-26-x11.log`（resize）、`linux-verify-2026-11-23.log`、`linux-verify-2026-11-22-s6.log`、`linux-verify-2026-11-22.log`。
命令：`CARGO_FLAGS=--offline bash scripts/linux-verify.sh`（Ubuntu 22.04 / WSL2 + Xvfb）。
2026-11-20 的历史记录保留为 [`linux-full-2026-11-20.log`](evidence/cross-platform/linux-full-2026-11-20.log)、
[`linux-verify-2026-11-20.log`](evidence/cross-platform/linux-verify-2026-11-20.log)，不可视为本轮证据。更早的 CentOS 7.9 记录见 [`linux-verify-2026-11-19.log`](evidence/cross-platform/linux-verify-2026-11-19.log)。

## Clippy

`cargo clippy --workspace --all-targets --offline`：**0 error / 0 warning**

## 0.13 M2 多窗口会话（核心、隔离与双平台门禁已验证，人工外观验收待完成）

> 核心 API 已在工作树落盘不等于 M2 完成。以下 `[x]` 只表示对应代码或明确
> unsupported/隔离路径已验证；示例人工外观验收未完成项不打勾。

| 检查 | 状态 | 说明 |
|---|---|---|
| M2 核心 API | [x] 已实现（工作树） | `WindowId` / `SessionHandle` / `WindowRequest` / `SessionEvent` / `SessionError`、会话协调器、`run_loop_with_session` 与 `request_focus` 钩子已落盘；权威定义见 [session.rs](../crates/y901-runtime/src/session.rs)，设计见 [multi-window-session.md](design/multi-window-session.md)。 |
| Win32 会话接线 | [x] 已实现（工作树） | `Win32Runtime` 已实现 `SessionSpawner` / `run_session` 与平台聚焦请求，每个窗口独立线程；仅代表代码落盘。 |
| Win32 真窗口 | [x] 动态生命周期/焦点/IME/DPI 已实测 | `session_runtime` **2 passed**（3 窗→关中间→开第 4 窗、工厂 panic）；`native_popup_win32 --include-ignored --test-threads=1` **24 passed**：双窗口会话聚焦优先当前弹层、旧弹层迟到 `WM_IME_ENDCOMPOSITION` 不清新焦点、弹层自身 `WM_DPICHANGED` 更新 scale/字体且几何仍由 `UiTree` 单一所有。IME/DPI 仍使用合成消息与 forced-soft，不等同真实输入法/物理跨显示器。 |
| X11 会话接线 | [x] 已实现（工作树） | `X11Runtime` 已实现 `SessionSpawner` / `run_session`，`request_focus` 使用 EWMH `_NET_ACTIVE_WINDOW` 并回退 `SetInputFocus`；仅代表代码落盘。 |
| X11 Xvfb | [x] 动态生命周期/聚焦/20 轮/grab/XID 已实测 | WSL + `xvfb-run`：`real_window` **72 passed / 2 ignored**，新增外部占用指针→帧边界恢复→Up 后 Ungrab+Sync 回归；`WM_DELETE_WINDOW` 批准后主窗 XID 消失、root children 回基线、grab 可用。`session_runtime --ignored` **3 passed**：20 轮每轮创建主窗 + 原生弹层，关闭后两个 XID 消失、root children 回基线、grab 可用；线程数 45→2。该历史行未覆盖真实 WM/EWMH；2026-12-10 已由 Xvfb + Openbox 自动套件补验，完整桌面 WM 仍未覆盖。 |
| 平台会话测试代码 | [x] 已执行 | Win32 `session_runtime` 2 passed、`native_popup_win32` 24 passed；X11 普通 2 passed / 3 ignored，`--ignored` 下 3 passed；runtime 会话控制契约 8 passed。 |
| 跨窗口拖放 | [x] 边界已记录 | Win32 是 HWND 级 `WM_DROPFILES`，X11 是每窗口 XDND；会话层没有进程内跨窗口 payload。应用需共享模型/命令或走 OS 拖放目标；不把平台级语义伪装成会话能力。 |
| Web unsupported | [x] 已实现 | `WasmRuntime::run_session` 明确返回单 page/canvas unsupported；多个 canvas runtime 不伪装成同一会话。 |
| `multi_window` 示例代码 | [x] 已改为会话示例（工作树） | 三窗口、偏好窗口、检查器、`Ctrl+N` / `Ctrl+W` / `Ctrl+Q`、`F1` / `F2` 聚焦已落盘。 |
| `multi_window` 人工验收 | [ ] 待完成 | 需在 Win32/X11 真窗口验证关闭中间窗口、运行期新建/关闭、聚焦与退出否决路径。 |
| 平台门禁与证据（0.13 M2 历史） | [x] 已通过 | Windows 完整门禁 `GATE OK`（2191/101/269，include-ignored 2292，inventory 232/2283）；Linux 15/15 步 `EXIT_0`、`SKIP_COUNT=0`（2126/44/269）。两份干净树证据均绑定代码候选 `de38732` / `WORKTREE_DIRTY=0`；证据 [numbers.txt](evidence/numbers.txt)、[linux-numbers.txt](evidence/linux-numbers.txt)、[linux-verify-2026-12-08-m2-isolation.log](evidence/cross-platform/linux-verify-2026-12-08-m2-isolation.log)。 |
| M3 Windows 门禁（2026-12-08，候选 `9c3435d`） | [x] 已通过 | 默认 **2269 passed / 0 failed / 101 ignored / 269 targets**，`--include-ignored` **2370 passed / 0 failed**；inventory **232 binaries / 2361 tests**。证据绑定 `HEAD=9c3435d` / `WORKTREE_DIRTY=0`。<!-- counts-exempt --> |
| M3 Linux 门禁（2026-12-08，候选 `894507f`，历史） | [x] 已通过 | 15/15 步 `EXIT_0`、`SKIP_COUNT=0`，默认 **2204 passed / 0 failed / 44 ignored / 269 targets**。证据绑定 `HEAD=894507f` / `WORKTREE_DIRTY=0`。Web 复测已由 M4 轮完整 smoke 补做。 |
| M4 + ARIA Windows 工作树（2026-12-08，基线 `7f0679b` + 未提交改动，代码随后提交为 `34213a9`） | [x] 本机通过 | 默认 **2286 / 0 failed / 101 ignored / 269 targets**，`--include-ignored` **2387 / 0 failed**，inventory **232 / 2378**；workbench 独立 manifest 9/9 单测、fmt、clippy、wasm32 check 与 a11y Web smoke 通过。计数不是干净树发布证据。<!-- counts-exempt --> |
| M4 Linux/Web（2026-12-08，工作树） | [x] 通过 | Linux Xvfb 三个真实 X11 窗口（1080x720 / 460x320 / 460x420），SoftBackend + MIT-SHM，截图非黑屏；Workbench Web smoke 的 Ctrl+K 打开/关闭与 canvas 像素断言通过；完整 Web smoke 末行 `WEB SMOKE: PASS`，WebGL wasm 1,133,829 / 1,245,184 B。证据 [Linux](evidence/cross-platform/workbench-linux-xvfb-2026-12-08.log)、[Workbench Web](evidence/cross-platform/workbench-web-smoke-2026-12-08.log)、[完整 Web](evidence/cross-platform/web-smoke-2026-12-08.log) |
| 0.13.1 严格门禁（2026-12-08，干净树 `HEAD=7bbf409`，代码候选 `01b0003`） | [x] 本机通过 | `gate.ps1 -ReleaseEvidence -Online -WebSmoke -A11ySmoke`（未传 `-SkipGpu`）输出 **`GATE OK`**：2305 passed / 0 failed / 101 ignored / 269 targets，inventory 232/2397，`shaped_d3d` 实际通过，真实 Chrome Web smoke、模板生命周期与 Win32 UIA 9/9 全过，clippy 0 warning，audit 0 vulnerabilities。`WORKTREE_DIRTY=0`。证据 [严格门禁日志](evidence/gate-0.13.1-2026-12-08.log)、[UIA 日志](evidence/a11y-smoke-2026-12-08-0.13.1.log)。<!-- counts-exempt --> |
| 0.13.1 Linux 全量（2026-12-08，干净树 `HEAD=4faa752`，历史） | [x] 通过 | `scripts/linux-verify.sh` 15/15 步 `EXIT_0`、`SKIP_COUNT=0`：**2230 passed / 0 failed / 44 ignored / 269 targets**；golden 37、`real_window` 72+2 ignored、AT-SPI 86+1 doctest、workspace clippy 0 warning。`WORKTREE_DIRTY=0`。证据 [Linux 15 步日志](evidence/cross-platform/linux-verify-2026-12-08-0.13.1.log)、[linux-numbers.txt](evidence/linux-numbers.txt)。<!-- counts-exempt --> |
| 0.13.1 发布结果（2026-12-08） | [x] 已发布 | 12/12 crate 在 crates.io 为 `0.13.1` 且 `yanked=false`；README 已确认显示 `y901 = "0.13.1"` 且无 “not published”；独立 consumer 从 registry 编译通过；docs.rs 12/12 页面 HTTP 200 且 `All builds succeeded`。证据 [publish](evidence/publish-v0.13.1-2026-12-08.log)、[README](evidence/crates-io-readme-v0.13.1-2026-12-08.log)、[consumer](evidence/downstream-consumer-v0.13.1-2026-12-08.log)、[docs.rs](evidence/docsrs-v0.13.1-2026-12-08.log)。 |
| 0.13.0 / 0.13.1 GitHub Release（2026-12-08） | [x] 已创建 | 两个 Release 均验证 `draft=false`、`prerelease=false`：[v0.13.0](https://github.com/901548/y901/releases/tag/v0.13.0)、[v0.13.1](https://github.com/901548/y901/releases/tag/v0.13.1)。证据 [github-release](evidence/github-release-v0.13.1-2026-12-08.log)。 |
| 0.13.0 收尾 Linux 全量（2026-12-08，干净树 `HEAD=cf800c0`，历史） | [x] 通过 | `scripts/linux-verify.sh` 15/15 步 `EXIT_0`、`SKIP_COUNT=0`：**2230 passed / 0 failed / 44 ignored / 269 targets**；golden 37、`real_window` 72+2 ignored、AT-SPI 86+1 doctest、workspace clippy 0 warning。`WORKTREE_DIRTY=0`。证据 [Linux 15 步日志](evidence/cross-platform/linux-verify-2026-12-08.log)、[linux-numbers.txt](evidence/linux-numbers.txt)。<!-- counts-exempt --> |
| M4 推送与 CI（2026-12-08，`0c7c97f`） | [x] 通过 | main CI `47978202142` **11/11 job 全绿**；Windows gate 使用 `-SkipGpu -WebSmoke`，Linux job 的 `Reference app workbench` 步骤成功。托管 runner 无硬件 GPU，GPU 证据仍以本机 `GATE OK` 为准。证据 [ci-0c7c97f-2026-12-08.log](evidence/ci-0c7c97f-2026-12-08.log) |
| CommandPalette ARIA 推送与 CI（2026-12-08，`34213a9`） | [x] 通过 | main CI `47985615631` **11/11 job 全绿**；`web ARIA mirror` job 覆盖 wasm32 + `a11y`，Windows gate 覆盖新增 ARIA 单测、严格 Web smoke 与 workbench DOM 断言。托管 Windows gate 仍为 `-SkipGpu`，GPU 证据以本机 `GATE OK` 为准。证据 [ci-34213a9-2026-12-08.log](evidence/ci-34213a9-2026-12-08.log) |
| M4 Windows 三窗口视觉/交互走查 | [x] 已通过 | Windows 11 build 26200 / 125% DPI 下三个真实窗口截图检查，命令面板、空名称校验、保存、F1 聚焦、关闭/重开检查器、偏好开关联动均通过。走查发现标题栏空白并修复：`WM_NCCREATE` 现在调用 `DefWindowProcW`，新增 `window_caption_uses_options_title` 回归（后端 lib 165 passed / 2 ignored）。证据 [走查日志](evidence/cross-platform/workbench-windows-visual-2026-12-08.log)。真实输入法、物理跨显示器与真人读屏仍为手工项。<!-- counts-exempt --> |
| 0.13.0 发布候选严格门禁（2026-12-08，干净树 `HEAD=8b67733`，代码候选 `543cb2f`） | [x] 本机通过 | `gate.ps1 -ReleaseEvidence -WebSmoke -A11ySmoke`（未传 `-SkipGpu`）输出 **`GATE OK`**：2305 passed / 0 failed / 101 ignored / 269 targets，inventory 232/2397，`shaped_d3d` 实际通过，真实 Chrome Web smoke、数值类型自检、模板生命周期与 Win32 UIA 9/9 全过，clippy 0 warning，audit 0 vulnerabilities。`WORKTREE_DIRTY=0`。证据 [严格门禁日志](evidence/gate-543cb2f-web-a11y-2026-12-08.log)、[UIA 日志](evidence/a11y-smoke-2026-12-08.log)。<!-- counts-exempt --> |
| 0.13.0 收尾性能门禁（2026-12-08，干净树 `HEAD=4010784`） | [x] 通过 | 默认 `perf-gate.ps1 -Offline` **9/9 PASS**；1080p 帧 D3D11/Soft 各 **60 帧 × 3 轮 Strict** 全过，跨轮最大 spread **2.46% / 23.09%**（阈值 100%），static 两后端均 60/60 Skipped。证据 [perf-gate](evidence/performance/perf-gate-2026-12-08-0.13-release.log)、[frame 三轮](evidence/performance/perf-frame-1080p-2026-12-08-0.13-release.log)、[stability](evidence/performance/perf-frame-1080p-2026-12-08-0.13-release-stability.json)。 |
| Perf gate GPU SKIP 修复（2026-12-08） | [x] 通过 | 定时 run `48079733414` 在无 GPU runner 上把 `render_stats（D3D11）` 的跳过误判为 FAIL：测试只写 `y901-test-skips.txt`，stderr 没有 `SKIP[GPU]`。现两个 `render_stats_*` 测试都打印标准标记；`perf-gate.ps1 -SkipGpu` 记录 `skipped` 且 `releaseReady=false`，CI 只接受纯 GPU skip 的 exit 2。`-SelfTest` PASS；本机 `-Only stats -SkipGpu` 2/2 PASS、`skipped=0`；两个测试 release 二进制编译通过。手动 run `48083550132` 在无 GPU runner 上成功：1 项 SKIP、其余 8 项 PASS；main CI `48083529810` 11/11 全绿。证据 [修复日志](evidence/perf-gate-skip-fix-2026-12-08.log)、[Perf CI](evidence/ci-perf-gate-48083550132-2026-12-08.log)、[summary](evidence/performance/perf-gate-summary-48083550132-2026-12-08.json)、[main CI](evidence/ci-69cea1c-2026-12-08.log)、[失败 run](https://github.com/901548/y901/actions/runs/48079733414)。<!-- counts-exempt --> |
| 0.13.0 收尾 Web release 体积（2026-12-08，干净树 `HEAD=519b247`） | [x] 通过 | 四个 release bundle 同次构建：`www/pkg` **1,062,110 / 1,310,720 B**、`pkg-a11y` **1,265,277 / 1,572,864 B**、`pkg-shaping` **1,779,497 / 2,097,152 B**、`pkg-webgl` **1,133,851 / 1,245,184 B**，`[wasm-budget] OK`。证据 [Web release 构建与预算](evidence/wasm-budgets-2026-12-08-0.13-release.log)。 |
| 0.13.0 收尾打包预检（2026-12-08，干净树 `HEAD=eab29f5`） | [x] 通过 | `check-packaging.ps1` 按依赖顺序验证 **12/12** crate 均可打包；未上传 crates.io。证据 [打包预检](evidence/packaging-0.13-release-2026-12-08.log)。 |
| 0.13.0 收尾 API 兼容性（2026-12-08，干净树 `HEAD=4c556de`） | [x] 通过 | `cargo semver-checks check-release --workspace --baseline-rev v0.12.0` exit 0；**196 checks / 196 pass / 57 skip**，输出 `no semver update required`。证据 [semver-checks](evidence/semver-checks-v0.12.0-2026-12-08-0.13-release.log)。 |
| 0.13.0 收尾依赖策略（2026-12-08，干净树 `HEAD=4c556de`） | [x] 在线模式通过 | GitHub 443 当时不可达；通过 git `url.insteadOf` 把规范 RustSec URL 映射到本地 `cargo-audit` 缓存（commit `c12b32d`，2026-12-08 09:22 +0100），`cargo deny check` 输出 `advisories ok, bans ok, licenses ok, sources ok`。未伪造或跳过 advisory 数据。证据 [cargo-deny 在线镜像](evidence/cargo-deny-online-mirror-2026-12-08-0.13-release.log)。 |
| 0.14 发布就绪证据（2026-12-13，干净树） | [x] 本机通过 | Windows **2797 / 0 failed / 101 ignored / 271 targets**（include-ignored **2898**，inventory **233 / 2888**，`numbers.txt` HEAD `fb274a7`）；Linux **2715 / 0 failed / 48 ignored / 271 targets**（16/16 `EXIT_0`、`SKIP_COUNT=0`，HEAD `640e74a0`）；严格门禁 **`GATE OK`**、无 GPU skip，真实 Chrome Web smoke、Workbench release smoke、UIA 9/9、enforced Web perf 与 audit 0 vulnerabilities 全过；Firefox 159.0 + WebKit 27.2 均 `releasePass=true`；Microsoft Pinyin `WIN32_IME_SMOKE_OK`、NVDA `NVDA_AUDIO_SMOKE_OK`。证据 [numbers](evidence/numbers.txt)、[Linux](evidence/cross-platform/linux-verify-2026-12-13.log)、[gate](evidence/gate-0.14.0-2026-12-13.log)、[跨浏览器](evidence/cross-platform/web-cross-browser-2026-12-13.log)、[IME](evidence/cross-platform/win32-ime-result-2026-12-13.json)、[NVDA](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-13.log)。Safari 只认 tag 提交的 CI artifact，本机不冒充 macOS PASS。<!-- counts-exempt --> |
| 0.14.0 发布结果（2026-12-14） | [x] 已发布 | 真实输出 `PUBLISH: OK（0.14.0）`；12/12 crate 在 crates.io 为 `0.14.0` 且 `yanked=false`；docs.rs 12/12 页面 HTTP 200 且 `All builds succeeded`；独立 consumer 从 registry 编译并通过 prelude、shaping、a11y、terminal 四项；annotated tag `v0.14.0` 指向 `9ef3b952`，tag CI `49120936385` 与 Safari `49120936300/1` 通过；GitHub Release 已验证为非 draft/prerelease。证据 [publish](evidence/publish-v0.14.0-2026-12-14.log)、[registry](evidence/crates-io-v0.14.0-2026-12-14.log)、[docs.rs](evidence/docsrs-v0.14.0-2026-12-14.log)、[consumer](evidence/downstream-consumer-v0.14.0-2026-12-14.log)、[GitHub Release](evidence/github-release-v0.14.0-2026-12-14.log)、[CI](evidence/ci-49120936385-2026-12-14.log)、[Safari](evidence/cross-platform/safari-web-evidence-v0.14.0-2026-12-14.log)。 |
| 0.14.0 crates.io README 快照（2026-12-14） | [!] 已知元数据问题 | 包内 README 在上传前冻结，crates.io `y901/0.14.0/readme` 仍写 `0.13.1` 为最新、`0.14.0` 尚未上传；安装片段本身已是 `y901 = "0.14.0"`。版本元数据不可原地修改，仓库 README 已修正，需后续 patch 发布刷新快照。不影响安装、API、编译或运行时行为。证据 [README 快照](evidence/crates-io-readme-v0.14.0-2026-12-14.log)。 |
| 0.14 自动 Web 矩阵（2026-12-09，工作树） | [x] NON-RELEASE | Chrome **158.0.8127.91**（系统 channel）、Firefox **159.0**、WebKit **27.2** MiniBrowser 均真实启动 **9 阶段、0 FAIL、`skips=[]`**，矩阵 `releasePass=true`；composition 由 DOM `CompositionEvent` 合成验证，`fullscreen.no-gesture` 在用户激活失效后验证。WebKit 不是 Safari/macOS，synthetic composition 不是真实 OS IME；真实 IME、Safari、物理 GPU 与手工验收行仍未完成，因此 M2 仍为 NON-RELEASE。证据 [跨浏览器日志](evidence/cross-platform/web-cross-browser-2026-12-09.log)。 |
| 0.14 下游 consumer（2026-12-10，工作树） | [x] NON-RELEASE | 独立 path consumer 的 5 项检查通过；首次实跑抓到 `WindowRequest::Update` 缺少内部 `token`，修复 `scripts/check-consumer.ps1` 后重跑通过。`check-packaging.ps1 -Online` 12/12 可打包；CI packaging job 已接入 local path consumer，尚无 CI 实跑证据。工作树为脏树，不能作为发布证据。 |
| 0.14 打包构建隔离（2026-12-10，工作树） | [x] NON-RELEASE | `check-packaging.ps1` 将 `cargo package` 验证构建固定到独立 `target\pkg-check\target`，并在 finally 中恢复调用方 `CARGO_TARGET_DIR`；12/12 打包通过后根 `target\debug\deps` 的无哈希 rlib 时间戳与 SHA-256 未变，`cargo test -p y901 --example hello --no-run` 恢复通过。静态 CI 守卫已锁定该隔离契约。 |
| 0.14 本地严格门禁与模板（2026-12-10，工作树） | [x] NON-RELEASE | 未传 `-SkipGpu` 的 `gate.ps1` 输出 `GATE OK`；`shaped_d3d`、`font_3c_pixels` 实跑，工作区测试 2486 passed / 0 failed，clippy 0 warning，audit 0 vulnerabilities；`check-template.ps1 -Online -SelfTest` native + wasm 与负向自检全部通过。工作树仍有 173 个脏条目，不能作为发布证据。<!-- counts-exempt --> |
| 0.13.0 跨浏览器出货路径（2026-12-08，工作树） | [x] NON-RELEASE | Firefox 159.0 与 WebKit 27.2 的默认/a11y/WebGL2 阶段全部执行；输出 `PASS (NON-RELEASE; skipped optional stages)`，唯一跳过为 Playwright 无法模拟的 `fullscreen.no-gesture`，JSON `releasePass=false`。WebKit 是 Windows MiniBrowser，不是 Safari/macOS。证据 [跨浏览器日志](evidence/cross-platform/web-cross-browser-2026-12-08-0.13-quality.log)。 |
| 0.13.0 Workbench Web 复测（2026-12-08，工作树） | [x] NON-RELEASE | 真实 Chrome 中 canvas 像素、必需语义节点、单窗口工具栏不存在、Ctrl+K 打开/关闭与焦点归还、CommandPalette `dialog > textbox + listbox > option` ARIA 全部通过。wasm32 debug + wasm-pack 回退，不是 release 体积证据。证据 [Workbench Web](evidence/cross-platform/workbench-web-smoke-2026-12-08-0.13-quality.log)。 |

## 2026-12-10 验收增量

### Win32：真实微软拼音候选窗与同 HWND 切焦

`scripts/win32-ime-acceptance.ps1` 在**普通交互桌面**中用真实鼠标点击和
真实 `SendInput` 驱动微软拼音，不使用合成 `WM_IME_*`、也不提供 mock PASS
分支。当前机器：Windows 10 Home China 25H2 build 26200.9711、Session 1、
DPI 120、微软拼音 `{E7EA138E-69F8-11D7-A6EA-00065B844310}` 版本
`10.0.26100.9278`。实跑末行 `WIN32_IME_SMOKE_OK`。

断言全部通过：`SoPY_Comp` 候选窗真实可见且靠近输入框（距离 60.9px）；
候选窗与目标 `ime_acceptance` 同 PID、同 UI 线程（`boundToTarget=true`），
不会把全局同名窗口当成目标候选；
预编辑不进入 UIA `Value`；从“备注”切到“补充备注”时候选窗 `1 → 0`，
且两个 `TextInput` 的 UIA Value 都为空；返回“备注”后预编辑为空；
A→B→A 后提交“世界”；候选窗随插入符移动
`deltaX=40`；`Ctrl+A` 替换为“你好”；Backspace 删除一个已提交字符。
结果 JSON 的 `candidate.className` 为 `SoPY_Comp`，`candidate.processId` /
`threadId` 分别等于目标值，当前代码复验截图分别为 26,660 B 与 23,268 B。

产品侧补了同 HWND 控件切焦的 TSF 收口：端到端观察中，微软拼音可能接受
`ImmNotifyIME(NI_COMPOSITIONSTR, CPS_CANCEL)` 但保留 `SoPY_Comp` 候选 UI，
因此 Win32 后端同时执行取消请求、同线程 `SetFocus(NULL)` →
`SetFocus(target)`、IME 世代推进与镜像清空。脚本尚未隔离各调用的独立因果贡献；
焦点恢复失败会留待下一事件/帧重试。runtime 还会在分发前丢弃旧 IME 世代的
原始事件。`Table` 编辑单元格补了 `ime_anchor()` 回归，并在切换编辑格时清掉
旧渲染锚点。候选定位现在只有 `ImmSetCandidateWindow` 实际成功才缓存；失败
会清缓存并在下一帧重试，不再把被拒绝的坐标当作已应用。

证据：[验收日志](evidence/cross-platform/win32-ime-acceptance-2026-12-10.log)、
[结果 JSON](evidence/cross-platform/win32-ime-result-2026-12-10.json)、
[预编辑截图](evidence/cross-platform/win32-ime-preedit-2026-12-10.png)、
[提交截图](evidence/cross-platform/win32-ime-committed-2026-12-10.png)。
该 PASS 仅覆盖上述单显示器 Win32 环境；**不是** Web OS IME、Safari/macOS、
物理多显示器、完整桌面 WM 或真人读屏器证据。A→B 的 B 是专用
`ime_acceptance` 示例中的第二个单行 `TextInput`“补充备注”；切焦后同时断言
A、B 的 UIA Value 都为空，已覆盖“旧组合串不落入另一个文本控件”的真机路径。
0.14.0 已于 2026-12-14 发布；上述物理多显示器、完整桌面 WM、
Narrator/Orca/VoiceOver 与真实 macOS 人工行仍为 **NOT RUN**。

## 2026-12-06 验收增量

### Win32：每弹层独立 UIA 根

`native_popup_a11y_independent_root_and_action_roundtrip` 在真实 HWND 上验证：
`WM_GETOBJECT` 返回 provider；每个原生弹层有独立 UIA 根，根 label 取弹层自身
semantics label；弹层子树不复制主窗口节点，主窗口 UIA 树也不重复弹层节点；
AccessKit Click 经 NodeIdMap 回派到同一次弹出的 Menu 回调；关闭后弹层 HWND 无残留。
2026-12-07 `scripts/a11y-smoke.ps1` 在当前 `HEAD=3c5fec7`、`WORKTREE_DIRTY=0`
的干净树上以 `--features a11y` 串行运行 9 条真实窗口测试，**9/9 PASS**；
这是 0.12.0 的发布证据：[a11y-smoke-2026-12-07.log](evidence/a11y-smoke-2026-12-07.log)。
2026-12-06 的同类日志未记录 `HEAD=` / `WORKTREE_DIRTY=`，仅作历史机器证据。

### Win32：surface-local bounds

`native_popup_a11y_bounds_are_surface_local` 验证 UIA 子控件矩形 =
popup `ClientToScreen` 屏幕原点 + 弹层局部坐标，left/top 误差不超过 1px，
且子控件矩形非空。2026-12-06 真实 UIA 运行 PASS；证据同上。

### Web：strict ARIA 参数

`web-smoke.ps1` 真实 Chrome 验证 ARIA 节点动作的参数契约：Tabs `select(index=1)`
缺参或错型被拒绝且选择保持 0，合法参数生效并返回 `redraw`；浮层 ARIA action
非法参数被拒绝、命令计数不变且 popup 仍打开，合法 `overlays.dialog.ok` 只发一次
并关闭；日志标记 `tree-action=missing/invalid rejected select=index:1/redraw`、
`Overlays ... invalid=rejected`。证据
[web-smoke-2026-12-06-p1-lifecycle.log](evidence/cross-platform/web-smoke-2026-12-06-p1-lifecycle.log)。

### Web：真实 NVDA 机器语音

新增 `scripts/nvda-web-smoke.ps1`，把 Web 无障碍验收从“AXTree 机器投影”
推进到“真实 NVDA 对真实 Chrome 焦点产生语音事件”：

- 启动真实非 headless Chrome，带 `--force-renderer-accessibility` 与专用 profile；
- 启动真实 NVDA 2026.2，等待日志出现 `NVDA initialized`；
- 用 `AttachThreadInput` + Alt + `SetForegroundWindow` 把 Chrome 带到前台；
- 运行现有 CDP `textarea` 探针，读取真实 NVDA `speech.speak` 日志；
- 断言“备注 / 编辑框 / 多行 / 当前值：第一行 第二行你 / 第二行你”、
  “切换目标 / 编辑框 / 当前值：tail / tail”、
  “备注 / 编辑框 / 多行 / 当前值：替换 完成 / 完成 已选择”均出现；
- 末行必须为 `NVDA_WEB_SMOKE_OK`。

证据脚本还保留 CDP 的 `initialAx` / `replacedAx`：隐藏多行代理为
`role=textbox`、`name=备注`、完整 value、`multiline=true`、`focused=true`、
`ignored=false`，并在 input↔textarea 往返后保持正确焦点。

边界：这是真实 NVDA 机器语音事件，**不是**人耳对重音、停顿、自然度的主观验收；
也不是 Safari/macOS 或真实 OS 输入法候选窗验收。当前可编辑焦点面仍是隐藏原生
`<input>` / `<textarea>` 代理，ARIA 镜像仍为只读结构；可编辑 ARIA 镜像设计见
[`design/web-editable-a11y-mirror.md`](design/web-editable-a11y-mirror.md)。

### Web：ARIA 文本镜像可编辑语义（M5-A）

`y901-a11y::aria` 现在为 `textbox` 镜像节点输出：

- `aria-readonly="false"`；禁用控件输出 `aria-readonly="true"`；
- 多行控件（`props["multiline"]="true"` 或 `state.multiline=true`）输出
  `aria-multiline="true"`；
- 非 textbox 角色不输出这两类属性。

`scripts/web-cdp-probe.mjs` 在 `textarea.html` 真实 Chrome 中同时读取原生
`#y901-ime-multiline` 与镜像 `#y901-a11y-note-in` 的 `getPartialAXTree`：

- 镜像断言 `role=textbox`、`name=备注`、`multiline=true`、`readonly=false`、
  `focused=false`、`ignored=false`；
- 真实焦点仍是 `#y901-ime-multiline`（`focused=true`）；
- 初始与全选替换后都断言，证明镜像语义与正文随语义树更新；
- 文本比较按 Chrome 的 AX 换行折叠规则归一化：镜像 `div role=textbox` 的
  AX value 把 `\n` 折叠为空格，原生 `<textarea>` 保留换行。因此完整多行正文的
  权威出口仍是原生代理，镜像只声明可编辑语义。

完整真实 Chrome smoke 末行 `WEB SMOKE: PASS`；证据
[web-smoke-2026-12-06-mirror-editable-semantics.log](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。
这不是 `contenteditable` 镜像；设计边界见
[design/web-editable-a11y-mirror.md](design/web-editable-a11y-mirror.md)。

### Linux X11：每弹层独立 AT-SPI 根

`native_popup_atspi_adapters_are_per_surface_and_lifecycle_scoped`
（`--features a11y` + Xvfb）验证：双层原生表面各有独立 adapter/AT-SPI 根
（adapter 数为 2；两个 adapter 使用同一个稳定合成根 id，不拼接动态弹层 id）；
每层节点数大于 0；bounds 使用表面窗口
`TranslateCoordinates` 屏幕原点加表面尺寸；只有 `focus_owner` 标记 focused；
关闭顶层只释放顶层 adapter/根，base 保留；关闭全部后 adapter 为 0。
2026-12-06 定向运行 **1 passed / 0 failed**；证据
[linux-x11-popup-atspi-2026-12-06.log](evidence/cross-platform/linux-x11-popup-atspi-2026-12-06.log)。
默认 `linux-verify.sh` 的 `REAL_WINDOW` 步骤不带 `a11y`，只通过 `CHECK_X11_A11Y`
编译该 feature；这条按定向命令执行。 <!-- counts-exempt -->

### 1080p 帧基准

`scripts/perf-frame-1080p.ps1 -Strict` 使用 1920×1080 固定视口、60 帧测量 + 10 帧预热：

| 后端 | 场景 | 墙钟中位 | p95 |
|---|---|---:|---:|
| D3D11 | full_refresh | 6,658.8–6,786.4µs | 8,327.3–8,454.1µs |
| D3D11 | partial_dirty（旧场景） | 6.595ms | 8.023ms |
| soft | full_refresh | 4,851.5–5,348.6µs | 5,629.4–6,513.8µs |
| soft | partial_dirty（旧场景） | 9.043ms | 10.054ms |

D3D11 与 soft full 已更新为最终口径；表中 `partial_dirty` 的毫秒值保留为旧场景历史对照。
Win32 forced-soft 局部脏区的最终结果为 19,220px / 53.2µs（p95 59.4µs），详见
[`PLAN_0.12.0.md`](PLAN_0.12.0.md)。D3D11 与 soft 均为 `RESULT[...]: PASS（结构 + 严格预算）`，最终 `PERF FRAME: PASS`。
`compositor` 明确为 unavailable（DWM 合成在 Present 返回后异步发生，无完成回执），
没有把它伪造成总帧时间。下方旧场景证据仅作历史对照；最终口径与现有证据链接见
[`PLAN_0.12.0.md`](PLAN_0.12.0.md)：
[perf-frame-1080p-2026-12-06.log](evidence/performance/perf-frame-1080p-2026-12-06.log)、
[D3D11 JSON](evidence/performance/perf-frame-1080p-2026-12-06-d3d11.json)、
[soft JSON](evidence/performance/perf-frame-1080p-2026-12-06-soft.json)。

### WASM：all-targets

`cargo check --workspace --target wasm32-unknown-unknown --all-targets --offline`
**PASS (exit 0)**，examples / tests / benches 全部纳入；此前只查 lib 会漏掉桌面
example 的 `std::time::Instant` 等 native-only API。`scripts/gate.ps1` 的 wasm 段
已加入同一条 `--all-targets` 检查，失败时 gate 直接红；wasm release 产物
**499,390 B**（预算 1,048,576 B）。证据
[wasm-all-targets-2026-12-06.log](evidence/wasm-all-targets-2026-12-06.log)。

## 性能

详见 **[PERFORMANCE.md](PERFORMANCE.md)**（官方白皮书）：
脏区合并 −230×、布局 −47%、图集与实例提交经实测确认不是瓶颈。
文本热路径新增默认分配守卫：`draw_char` 与真实终端整帧均为 0 分配，折行布局
分配随输入线性增长；详见 PERFORMANCE §6.5。<!-- counts-exempt -->

## 浮层架构（最终形态）

- 唯一机制：`UiTree::popups` + `ctx.request_popup` / `request_modal_popup`
- `Layer` 枚举、`Widget::layer()`、`layer_present`、`deferred` 回放**已删除**
- 绘制顺序 = 树序（父先子后、兄弟按序）；"画在最上层"由 popups 提供
- 模态语义 = `Widget::is_modal()`（与绘制层级解耦）
- 闭合环：浮层内容 `is_open() == false` → 浮层层自动塌
- Win32 / X11 实验性原生弹层：`Options::native_popups(true)` 与
  `PopupHosting::NativeWhenClipped` 只把最上层非模态、越出客户区的浮层交给
  独立表面；主窗口不重复绘制，鼠标与键盘输入回灌同一棵树，失焦关闭，失败回退
  窗口内 Overlay。Win32 使用 owner-owned `WS_EX_NOACTIVATE` HWND，真实
  `ComboBox` 越界项可点击回写；X11 使用独立 `override-redirect` 窗口、连接与
  软光栅器，位置经 `TranslateCoordinates` 换算，同时持有 `GrabPointer` 与
  `GrabKeyboard`；按键回到主窗口后复用同一 keymap / IME / repeat。两者都不复制
  控件 / 焦点 / 语义树。Web 仍使用窗口内 Overlay。验收见
  `native_popup.rs`、`native_popup_win32.rs`、X11 `real_window.rs` 与
  `evidence/native-popup-win32-2026-12-03.log`、
  `evidence/cross-platform/linux-x11-native-popup-2026-12-03.log`、
  `evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log`
