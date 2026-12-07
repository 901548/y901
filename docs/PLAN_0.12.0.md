# Y901 0.12 开发路线图

> **状态：已完成并归档（0.12.0 于 2026-12-07 发布）。当前计划见
> [PLAN_0.13.0.md](PLAN_0.13.0.md)。**
>
> 日期：2026-12-07 · 0.12.0 发布树归档快照（默认 2165 passed / 97 ignored，
> `--include-ignored` 2262 passed；Windows 计数见
> `docs/evidence/numbers-v0.12.0-release-snapshot.txt`，
> 当前 Web 最终 smoke / 模板 / 原生证据见
> `docs/evidence/cross-platform/web-smoke-2026-12-07-final.log`、
> `web-smoke-2026-12-07-editable-textarea.log`、
> `web-smoke-2026-12-07-editable-clipboard-undo.log`、
> `web-template-smoke-2026-12-06-final.log`、`native-debug-smoke-2026-12-06-final.log`；
> 最终门禁日志在 0.12 收口时重跑并归档，不复用旧 CACHED DB 结论）
> 基线更新：2026-12-07。本文档已冻结为 0.12 发布快照，不跟随 0.13 工作树数字。
>
> **M1–M4 已完成；M5 是默认关闭的可选实验切片，不等于完整 M5。**
> **0.12.0 已于 2026-12-07 发布**：代码候选 `be8634e`，证据/tag 提交 `923b917`；
> annotated tag `v0.12.0` 已推送，crates.io 12/12、GitHub Release、独立 consumer
> 与 docs.rs 12/12 均已验证。
> M5 明确保留：跨引擎真实 IME composition、跨引擎真实剪贴板、
> Safari/macOS、真人读屏器主观走查、镜像拖放与完整角色替换。
>
> 0.11 历史发布快照与当前工作树计数分开：快照见
> `docs/evidence/numbers-v0.11.0-release-snapshot.txt`，本文基线只描述当前
> 0.12 候选树，不得回写成 0.11 发布数字。

## 0. 当前判断

0.11.0 已经把三平台后端、Table 虚拟滚动/排序/列宽/粘性表头、NumberInput、
Form/FormField、Native Popup 首切片、AccessKit/ARIA 桥和 Web 调试面做到可用。
旧的 `docs/ROADMAP.md` 仍停留在 0.2.x，里面不少条目已经完成，不能直接当 0.12
待办使用。

真正值得继续投入的缺口按优先级是：

1. **复杂文本只完成了“能画”**：render 层已有 `GlyphKey`、bidi、cluster、
   rustybuzz shaping 与回退字体基础设施，但控件层还没有把 shaped layout 完整用于
   折行、TextInput 光标/选区、逐 run 字体面和 emoji ZWJ 序列验证。
2. **原生弹层只完成了“能显示”**：Win32/X11 已有一个最上层非模态越界浮层的
   独立表面、指针/键盘回灌与关闭回收；独立键盘焦点、弹层自己的无障碍窗口、
   多个同时弹层、跨窗口拖拽仍未完成。Web 继续使用窗口内 Overlay。
3. **Web 无障碍默认仍是只读镜像**：真实 Chrome AXTree、焦点代理与节点委托点击已有
   机器验收；B1/B2 已让非敏感 `TextInput` / `TextArea` 通过隐藏 IME 同步全文/选区
   （单行 input / 多行 textarea）。2026-12-07 又落了 feature-gated 单行/多行
   `contenteditable` 实验并通过 Chrome CDP，Firefox/WebKit DOM 编辑也已通过；
   真实 Chrome 镜像外部 `Ctrl+V` 与框架 `Ctrl+Z` / `Ctrl+Y` 已通过；但跨引擎
   真实 IME composition、跨引擎真实剪贴板、完整角色替换与真人浏览器读屏器
   验收未做。
   Web 仍是 Tier 3，不应为了追平桌面而扩大维护面。
4. **开发者资料与原生诊断不齐**：Web 已有 `debug.html` 统一快照/语义树查询，
   桌面后端还缺同级的可发现调试入口；模板工程、示例画廊、平台 runbook 也没有
   形成一条“新人 30 分钟跑起来”的路径。
5. **性能缺门禁**：CPU 软光栅仍是整屏动画上限；帧节奏、脏区粒度、图集压力、
   分配次数需要基准和回归阈值，不能只靠一次性日志。DWM 完成回执不可得，
   继续如实标记为 unavailable，不伪造阶段耗时。

## 1. 0.12 主题

> **把“能画、能显示”推进到“复杂文本可用、原生浮层完整、开发者可诊断”。**

原则不变：

- 零 C/C++ 构建依赖，必要时自研纯 Rust 实现；
- 默认 cell/终端路径不动，复杂文本走并行管线；
- T1 Windows 全量门禁，T2 X11 真服务器验证，T3 Web 只做演示与触达；
- 不做动态插件 ABI，不承诺 macOS/Wayland，不追 Web 与桌面同能力；
- 每个阶段都必须有“去掉修复就变红”的测试和可复现证据。

## 2. 里程碑

### M0：0.11 发布冻结与计划重置（1–2 天）

这是 0.12 开工的前置条件，不混入新功能。

- 完成 0.11.0 工作区提交、annotated tag、crates.io 上传与发布后验证；
- 把 `docs/ROADMAP.md` 的“当前路线”重写为 0.12 视角，旧内容归档为历史快照；
- 在 `HANDOFF.md` / `STATUS.md` 挂接本计划；
- 清理临时证据命名，保留最终 gate / readiness / Web smoke 三份主证据。

验收：工作区干净；tag 与 crates.io 状态可复核；文档链接检查通过。

### M1：Text 2.0 —— shaped 文本真正进入控件（2–3 周）

先做 1 天能力审计：用 Arabic / Hebrew / Devanagari / Thai / emoji / CJK
在 `TextLabel`、`RichText`、`TextInput`、`TextArea` 上跑现有 `shaping`
feature，记录“已经正确 / 只在测量错 / 只在光标错 / 完全不支持”。不重复实现
render 层已有的能力。

工作流：

- **Render**：补齐 UAX #14 简版折行、逐 run 字体面选择、bidi 行内重排与
  shaped layout 缓存；缓存键包含 face/size/features/文本；
- **Widgets**：`TextLabel` / `RichText` 的 `measure_with` 与绘制使用同一份
  shaped layout；`TextInput` / `TextArea` 的光标、选区、双击选词改为
  cluster 边界映射，不在 UTF-8 byte 与 cell 宽度之间猜；
- **字体**：平台默认回退链已有，补“一个 run 内多字体面”的测试；缺字时
  明确画 `.notdef` 或告警，不静默吞字；
- **Feature/CI**：保留 `y901-render` 的 `shaping` feature；新增控件层
  shaping 测试；稳定后再决定是否把 facade feature 默认打开，默认 path
  像素基线必须单独冻结；
- **示例/证据**：新增 `examples/text_i18n.rs`，覆盖 Arabic / Hebrew /
  Devanagari / Thai / emoji ZWJ / CJK / 混合 bidi；提交参考 fixture 与截图。

验收：

- shaping fixture 逐 glyph id / advance / offset 对齐参考输出；
- shaped Label 折行测量等于实际绘制行数；
- TextInput 光标只落在 grapheme cluster 边界，Backspace/Delete 不拆 ZWJ；
- 默认 cell path、像素哈希与现有测试零回退；
- Linux/Windows/Web 至少各有一条真实渲染证据。

**M1 进度（2026-12-06，工作树）**：

- [x] `shaping` 从 `y901` / `y901-shell` 门面转发，用户不需要直接依赖底层 crate；
- [x] `ShapedLayout` 增加逻辑字节偏移 → 视觉 X 的 shaped 光标表，
      `TextMetrics::caret_x` / `caret_offset` 提供可覆盖契约；
- [x] `TextInput` 的排版、选区与点击命中改为 cluster + shaped 光标表，
      默认 cell 路径保持原行为；
- [x] `TextInput` 大文本排版改为 `shaped_line` 优先 + cluster 增量量宽，
      消除默认 `caret_x` 前缀重扫导致的 O(n²)；
- [x] `TextMetrics::shaped_line` 暴露 shaped 行宽与光标表，`TextArea` 的软换行、
      选区、点击命中、上下移动与 IME 候选点全部消费同一份 shaped 布局；
- [x] 新增真实 `SoftBackend` 下的 RTL `TextArea` 点击端到端测试，以及 shaped
      折行/跨行命中/选区归一化回归；
- [x] 新增 `text_i18n` 示例与 Arabic/Hebrew/Devanagari/bidi 光标回归；
- [x] Windows D3D11 直通路径接入 shaping：`shaping` feature 下默认自研
      `MyFontEngine`，`Y901_FONT=legacy` 显式回退 DirectWrite；`draw_text`、
      `measure_text`、`shaped_line`、`caret_x`/`caret_offset` 共用同一份
      shaped 布局缓存；新增真窗口 `shaped_d3d` 像素验收；
- [x] 平台回退链修正：Windows 增加 `Nirmala.ttc`（实际安装名），D3D11 启动时
      注册平台回退面，避免阿拉伯/印度语系只得到 `.notdef`；
- [x] `RichText` 段落改为按真实宽度折行：优先 shaped 宽度、Unicode 字形簇断点、
      显式换行/空格优先、span 边界保留；`measure`/`measure_last`/`render`
      共用同一份折行缓存；新增 10 条折行回归与长文本线性量宽守卫；
- [x] shaped Label 折行测量与绘制行数一致性：真实 `SoftBackend` 下 Arabic/
      Hebrew/mixed bidi 的窄宽折行、逐行不超宽、非空白字符不丢、纯 RTL 单行
      一次 `draw_text`；
- [x] Linux/X11 真窗口 shaped 证据：`X11Window::render_tree` → `SoftBackend`
      像素回读，Arabic/Hebrew 墨迹宽度与独立 `shape_text` 偏差 ≤ 2px；
- [x] Web shaped 证据：新增 `y901_font_fallback_loaded(_for)`，主/回退字体
      按实例缓存与重放，页面实际按“先回退、后主字体”的顺序加载；
      `www/shaped.html` + `scripts/web-shaping-smoke.ps1` 在真实 Chrome 中验证
      3/3 回退字体、runtime 帧/上屏计数与 canvas 墨迹变化。
- [x] emoji / grapheme cluster 收口：UI 与 render 共用唯一边界实现，覆盖 ZWJ、
      肤色修饰符、区域指示符成对、emoji tag、keycap 与家庭序列；TextInput /
      TextArea 的 Backspace / Delete / caret 不再落进簇内；
- [x] 缺字可观测化：`GlyphCoverage` / `coverage_report` / `missing_chars` 与
      `SoftBackend` 的缺字、替身字形计数/去重日志；shaped 路径保留 `.notdef`，
      cell 路径跳过但会记录具体 Unicode 码点；
- [x] CJK 避头尾 v1：Label、RichText、TextArea shaped 软换行统一消费
      `adjust_kinsoku_boundary`，行首收尾标点与行尾开启标点不再被切断；
- [x] Win32 shaping 状态可查询：自研引擎、显式 legacy、启动期自动回退三态可
      `shaping_active()` / `shaping_engine_name()` 查询；运行期自动降级失败不再
      覆盖旧引擎；
- [x] Web 坏回退回归：主字体到达前的空/坏回退字体被拒绝，后续合法主字体与
      回退链仍可正常工作，真实 Chrome `font_error_regression=1` 探针通过。
- [x] 控件矩阵：`text_m1_matrix` / `shaped_text_*` 覆盖 Thai、emoji ZWJ、
      CJK 与混合 bidi；Windows soft/D3D、Linux X11 与真实 Chrome 三条路径均有证据；
- [x] 确定性属性测试：TextInput 24 seeds / TextArea 16 / RichText 16，
      逐 cluster caret 往返、行区间无损、CJK 禁则；8k mixed-bidi 缩放守卫
      保持分配与调用次数近线性（`text-m1-property-*.log`）；
- [x] Web 大字库回退装载观测：真实 Chrome 先回退后主字体顺序与加载统计
      （`web-shaping-font-load-stats-2026-12-05.log`）；
- [x] 缺字覆盖：`coverage_report` / `missing_chars` 由引擎、SoftBackend、
      shaped 控件矩阵逐层断言，不再只看宽度。

**M1 收尾补项（2026-12-06 已完成）**：

- [x] Thai / emoji ZWJ / CJK 混合文本在 Label、RichText、TextInput、TextArea
      四类控件上的同一套断言（`text_m1_matrix`；TextArea 同时覆盖 cell 路径的
      grapheme + 避头尾）；
- [x] Web 回退字体大文件加载耗时/内存观测与“先回退后主字体”真实浏览器顺序回归；
- [x] `.notdef` 覆盖按 `face_for` / `coverage_report` 断言，不只看宽度。

### M2：Native Popup 2.0 —— 焦点、无障碍与多弹层（2–3 周）

契约草案见 [design/native-popup-2-contract.md](design/native-popup-2-contract.md)；
实现前先按该文固定栈快照、单焦点所有者和失败整栈回退语义。

Win32 与 X11 共享契约，实现分开：

- **焦点**：弹层拥有独立键盘焦点；Tab/Shift+Tab 在弹层内循环；Esc/点外关闭
  后焦点回到触发器；IME 上下文与输入法候选位置跟随弹层；
- **无障碍**：每个原生弹层有独立 AccessKit 根 / UIA / AT-SPI 表面，焦点节点、
  活动后代、菜单/列表框角色与动作正确映射；
- **多弹层**：从“只服务一个最上层非模态浮层”扩到有序栈，明确 z-order、
  点击穿透、Esc 层级关闭和资源回收；
- **拖拽**：补跨弹层/主窗口的指针捕获与半完成手势清理，验证
  `pointer_capture_lost()` 路径；
- **Web**：继续使用窗口内 Overlay，不伪装成独立 OS 窗口。

验收：

- 真实 Win32 窗口 + Xvfb 真 X 服务器各覆盖至少：越界打开、Tab 循环、
  Esc 回焦、点外关闭、双弹层、跨窗口拖拽；
- UIA / AT-SPI 树能读到弹层根、菜单项与当前焦点；
- 关闭/销毁/重建不泄漏 HWND、XID、grab 或 AccessKit 节点；
- 主窗口与弹层不会互相串键、串焦点、串 IME。

**P1b 进度（2026-12-06，工作树）**：

- [x] Win32：原生弹层栈按连续 native suffix 选择；每层独立 HWND、独立键盘
      焦点与 IME owner；中间层外部销毁只重建丢失层，永久失败整栈回退；
- [x] X11：多层 override-redirect 表面、独立键盘/指针 owner、外部 destroy
      单层重建、失败整栈回退；3 层 middle 销毁与顺序恢复有真实 Xvfb 测试；
- [x] 测试基建：Win32 真窗口 target 进程内串行锁，消除并行焦点/环境变量互扰；
- [x] 每个弹层独立无障碍根：Win32 原生弹层 `WM_GETOBJECT` 已返回独立 UIA
      provider，X11 弹层使用独立 AT-SPI adapter/root；现有机器证据需在最终
      干净树用带 provenance 的脚本重跑后才能作为发布证据；
- [x] 跨窗口拖拽：已有真实窗口回归覆盖；
- [x] X11 per-surface IBus InputContext：per-layer 构建与路由已实现并有测试；
      `IbusIme` 关闭时先由连接线程在同一 D-Bus 连接上调用
      `org.freedesktop.IBus.Service.Destroy` 显式销毁 InputContext，再 join
      线程并关闭连接；销毁失败仍由连接回收兜底。真实 IBus 1.5.26 + Xvfb
      回归、156 条 crate lib、8 条真实 X11 弹层 IME、完整 `real_window`
      72 passed / 2 ignored 与 clippy 均通过；证据
      `docs/evidence/linux-ibus-destroy-2026-12-06.log`、
      `docs/evidence/cross-platform/linux-x11-real-window-ibus-destroy-2026-12-06.log`。

### M3：Developer Kit —— 让框架真正可开发（1–2 周）

- **原生调试面**：对齐 Web `debug.html` 的能力，提供统一 snapshot、语义树
  查询/过滤、按需帧统计、脏区与 action trace；默认关闭，按需开启；
- **模板工程**：提供 `y901-app` 模板（`cargo generate` 或脚本），从模板直接
  得到可运行的 Win32/X11/Web 三端 hello；
- **示例画廊**：`examples/README.md` 按能力分类，补截图/GIF 与一条最小
  自定义 Widget 教程；
- **Runbook**：`docs/runbooks/{win32,x11,web}.md`，覆盖环境、日志、常见故障、
  测试命令和证据归档；
- **文档**：把 `FRAMEWORK_GUIDE` 的 TODO 分成“已收口 / 等需求 / 不做”，
  避免新人把历史限制当当前缺陷。

**M3 进度（2026-12-06，工作树）**：

- [x] `y901-app` 模板在 Windows / Linux / WASM 三端 final3 复检通过，
      `wasm-pack` 产物含 `start()`，LICENSE 与 lock 策略已审计；
- [x] `docs/runbooks/{win32,x11,web,linux-manual}.md` 与 `examples/README.md`
      已落档，`custom_widget` 示例三端编译通过；
- [x] Web 开发者调试面：`debug.html` 支持统一 snapshot、语义树查询、按需帧统计、
      actionTrace 开关/清空与敏感字段脱敏；真实 Chrome CDP 验收通过；
- [x] Web 调试 action 参数严格 schema：无参动作只接受 `null` / 空对象，带参动作
      必须恰好包含声明参数；额外字段、缺参、错类型整次拒绝且零命令副作用；
- [x] Web runtime 生命周期收口：`create_runtime()` 创建即登记 registry；帧内
      `dispose` 通过 microtask 收尾，停止 rAF、移除 registry 与 IME 桥，canvas
      保留；无参探针在多实例下拒绝歧义并提示使用 `_for(instance_id)`；
- [x] 模板生命周期 smoke：`scripts/web-template-smoke.ps1` 按模板 `Cargo.lock`
      匹配 `wasm-bindgen`，验证 `quit` 后默认 registry 清空、帧循环停止；
      2026-12-06 最终复跑 `[template-smoke] PASS`
      （`runtimesAfter=0 imeGone=True canvasStayed=True`）；
- [x] 原生桌面后端统一调试入口：`desktop-debug` feature + `DebugProbe` 提供
      与 Web `debug.html` 同级的 snapshot / 语义树查询 / 按需帧统计 / 脏区与
      action trace；`native_debug` 示例输出单行 JSON，`scripts/native-debug-smoke.ps1`
      在真实 Win32 窗口上验证 stats-on/off、完整树、脱敏查询和隐私哨兵；
      2026-12-06 最终复跑 `NATIVE DEBUG SMOKE: PASS`，证据
      [`native-debug-smoke-2026-12-06-final.log`](evidence/native-debug-smoke-2026-12-06-final.log)。

验收：新目录从模板 30 分钟内跑起；调试快照能被 CI 或脚本读取；文档链接全通过。

### M4：性能与质量门禁（1–2 周，时间盒）

- 建立可重复的 1080p 全量/局部帧基准：渲染、脏区、上传、Present 分开计时；
- [x] 图集压力测试：工作集超过容量时的 LRU/驱逐/重光栅化行为；
- [x] `draw_char`/文本布局分配计数（独立测试二进制，允许可选 `dhat`）；
- `Y901_PROFILE` 与 Web debug 统计使用同一套字段命名；
- DWM 完成回执继续标记为不可测；不把 Present 返回当合成完成。

验收：基准有 JSON/文本输出和阈值；回退超过阈值时门禁红；不引入 C 依赖。

**M4 进度（2026-12-06，工作树）**：

- [x] `scripts/gate.ps1 -WebSmoke` 严格要求完整 Chrome smoke 末行
      `WEB SMOKE: PASS`，并追加模板生命周期 smoke 的 `[template-smoke] PASS`；
      缺少浏览器 / wasm 工具或任一用例失败时整次门禁失败；
- [x] 1080p 全量/局部帧基准第一切片已完成：真实 `WindowBackend::render`、D3D11/Soft
      分进程、full/partial 阶段 JSON、脏区/上传/Present 三态与 `-Strict` 预算已落档；
      2026-12-06 工作树合流后的 final 回归：D3D11 两轮 full wall
      6,658.8–6,786.4µs / p95 8,327.3–8,454.1µs（相对 r4 基线 ±2.3% 内），
      `command_gen` 中位 403.3–409.0µs（−13.6~−15.7%）；Soft 稳定轮 full
      4,851.5–5,348.6µs / p95 5,629.4–6,513.8µs；D3D/CPU parity MAD 0.0086；
      证据见
      [`D3D11`](evidence/performance/perf-frame-1080p-2026-12-06-final-d3d11.log) /
      [`D3D11 JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-d3d11.json) 与
      [`Soft`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft-b.log) /
      [`Soft JSON`](evidence/performance/perf-frame-1080p-2026-12-06-final-soft-b.json)；
- [x] D3D11 `command_gen` 后续剖析已完成：`draw_text` 行级不变量提取 +
      `TextEngine::glyph_at_scale` 256 槽直接映射缓存（LRU/压缩时清空）。
      10,366 实例场景四轮 full `command_gen` 中位 179.8–248.8µs、p95
      233.3–382.2µs，相对优化前 414.5 / 545.6µs 中位下降 40.0%–56.6%；
      实例数、受损像素与 D3D/CPU parity MAD 0.0086 均不变。证据见
      [`baseline`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-baseline.log) /
      [`a`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-a.log) /
      [`b`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-b.log) /
      [`c`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-c.log) /
      [`d`](evidence/performance/perf-frame-1080p-2026-12-06-cmdgen-scaled-cache-d.log) /
      [`parity`](evidence/performance/cmdgen-scaled-cache-parity.log)；
- [x] Win32 forced-soft partial 真正局部化：只对裁剪后的脏矩形 `clear_rects`、
      局部重绘并逐矩形 GDI 上屏，保留其余帧缓冲像素；静态帧仍零重绘。
      1080p 基准 partial 从 damaged 2,073,600px / wall 中位 6,439.4µs 降到
      19,220px / 53.2µs（p95 59.4µs），full 仍为整屏 2,073,600px；
      forced-soft 回归还验证 partial 与 full 帧缓冲逐字节一致。证据见
      [`log`](evidence/performance/perf-frame-1080p-2026-12-06-soft-local-dirty.log) /
      [`JSON`](evidence/performance/perf-frame-1080p-2026-12-06-soft-local-dirty.json)；
- [x] 图集压力回归已完成：`atlas_pressure_hot_set_never_blanks_or_thrashes` 用
      32 个常驻热槽 + 112 个轮换冷槽（工作集 1.208× 图集容量）逐帧校验热集像素指纹；
      release 实测 0 次热集重光栅化、单帧驱逐峰值 16、单帧脏区峰值 5，
      输出 `ATLAS_PRESSURE_JSON`（schema v1 历史证据），见
      [`atlas-pressure-2026-12-06.log`](evidence/performance/atlas-pressure-2026-12-06.log)；
- [x] 图集压力阈值与 `Y901_PROFILE` / Web debug 字段已统一：
      `Y901_PROFILE` 现在同时输出人类文本与 `Y901_PROFILE_JSON`，字段使用
      `total_frame` / `present_stage` 等与 `RenderStats` 一致的命名；原生
      `desktop-debug` 快照与 Web debug 在统计开启时都带同一 schema 的
      `debug.profile`。图集阈值从 `y901_render::atlas_pressure::LIMITS` 单一来源
      读取，`ATLAS_PRESSURE_JSON` 升级为 snake_case schema v2 并附 `limits`；
      原生 `native_debug` 与 Web `renderer` 快照也报告同一组
      `atlasPressureLimits`。证据
      [`atlas-pressure-2026-12-06-schema2.log`](evidence/performance/atlas-pressure-2026-12-06-schema2.log)、
      [`native-debug-smoke-2026-12-06-profile.log`](evidence/native-debug-smoke-2026-12-06-profile.log)、
      [`native-debug-profile-stats-2026-12-06.json`](evidence/native-debug-profile-stats-2026-12-06.json)、
      [`profile-json-2026-12-06.log`](evidence/profile-json-2026-12-06.log)。
- [x] `draw_char` 与文本布局分配计数已落地：`crates/y901-ui/tests/text_alloc.rs`
      用线程局部计数分配器守护 `draw_char` 零分配与折行布局的线性分配增长；
      `crates/y901-extras/tests/terminal_render_alloc.rs` 在真实 `TerminalWidget`
      上测 80×24 整帧，并保留“渲染路径不得逐格 `to_string()`”的结构断言。
      release 实测 `draw_char` 1920 次绘制 **0 分配**，终端整帧 **0 分配**；
      2k→8k 字符折行分配 **68→226 次 / 38,661→155,099 B**（线性）。证据
      [`text-alloc-2026-12-06.log`](evidence/text-alloc-2026-12-06.log)、
      [`terminal-render-alloc-2026-12-06.log`](evidence/terminal-render-alloc-2026-12-06.log)；
      证伪时把 `draw_char` 改回 `to_string()`，守卫立即报 1920 次分配并失败，
      证据 [`text-alloc-mutation-2026-12-06.log`](evidence/text-alloc-mutation-2026-12-06.log)。<!-- counts-exempt -->

**M4 收尾（2026-12-06）**：M4 的明确优化与门禁项现已全部勾选。默认 workspace
实测 **2162 passed / 0 failed / 97 ignored / 266 targets**，`--include-ignored`
**2259 passed**，inventory **230 binaries / 2250 tests**；文本分配守卫、1080p
帧基准、图集压力阈值与 profile 字段统一均有可复现证据。DWM 合成完成回执仍按
设计标记为 **Unavailable**，不以 Present 返回冒充合成完成。<!-- counts-exempt -->

### M5：Web A11y 2.0（可选，排在原生之后）

- 可编辑 ARIA 镜像：默认保留原生代理；实验特性已让单个非敏感单行
  `TextInput` 或多行 `TextArea` 的值、选区、composition 与真实焦点同步；
  Firefox 159 / WebKit 27.2 的 DOM 编辑阶段也已通过（真实 IME composition
  仍由 Chrome/CDP 覆盖）；
- 跨引擎真实 IME composition 与真人读屏器走查（真实 NVDA 对镜像的机器双断言
  已于 2026-12-07 完成）；
- 完整角色替换 / 可编辑镜像的 Chrome AXTree 测试；
- 至少一次真人浏览器读屏器走查；不能把机器 AXTree 当真人验收；
- 不改变 Tier 3 定位，不承诺 Safari/macOS 产品级。

**B1/B2 进度（2026-12-06，工作树）**：

- [x] 单行非敏感 `TextInput` 隐藏 IME 全文/选区代理：完整 DOM 快照经
      `set_text_selection` 原子写回控件，覆盖插入、删除、替换、反向选区与
      composition commit；
- [x] Chrome 真实输入：AltGr `admin → admin@`，IME `admin → admin你 → admin你你`，
      隐藏代理选区分别为 5/5、6/6、7/7，控件光标按 UTF-8 字节同步；
- [x] B2：多行非敏感 `TextArea` 使用独立隐藏 `<textarea>` 维护全文/选区；
      真实 Chrome 覆盖组字 `ni → 你`、换行、`Ctrl+A` 全选替换、单行/多行代理
      往返切换，并在切焦时先迁焦点再隐藏旧代理；证据
      [`ime-b2-focused-2026-12-06.log`](evidence/ime-b2-focused-2026-12-06.log)、
      [`web-smoke-2026-12-06-ime-b2.log`](evidence/cross-platform/web-smoke-2026-12-06-ime-b2.log)；
- [x] B2 Chrome AXTree：真实 Chrome 通过 `backendNodeId` 读取
      `getPartialAXTree`，断言多行代理 `textbox` / “备注” / 完整 value /
      `multiline=true` / `focused=true` / 未被忽略；证据
      [`ime-b2-axtree-2026-12-06.log`](evidence/ime-b2-axtree-2026-12-06.log)、
      [`web-smoke-2026-12-06-ime-b2-axtree.log`](evidence/cross-platform/web-smoke-2026-12-06-ime-b2-axtree.log)；
- [x] B2 Firefox / WebKit：Playwright 两端覆盖初始代理 7/7、追加、Enter 换行、
      `Ctrl+A` 0–9、替换 `替换\n完成`（5/5）与 input/textarea 往返；两端 PASS。
      该矩阵不模拟真实 OS 输入法候选窗；证据
      [`web-cross-browser-2026-12-06-ime-b2.log`](evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log)；
- [x] 真实 NVDA + Chrome 机器语音：`scripts/nvda-web-smoke.ps1` 在真实
      非 headless Chrome 前台焦点上运行 CDP `textarea` 探针，真实 NVDA 2026.2
      `speech.speak` 出现“备注 / 编辑框 / 多行 / 当前值”“切换目标 / tail”
      “替换 完成 / 已选择”，末行 `NVDA_WEB_SMOKE_OK`；证据
      [`a11y-nvda-web-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-2026-12-06.log)、
      [`a11y-nvda-web-run-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-run-2026-12-06.log)；
- [x] M5-A 镜像可编辑语义（不改变焦点归属）：textbox 镜像声明
      `aria-readonly=false`，多行节点声明 `aria-multiline=true`；真实 Chrome
      AXTree 断言镜像 `role=textbox`、`multiline=true`、`readonly=false` 且
      `focused=false`，证明真实焦点仍在隐藏原生代理。Chrome 会把镜像
      `div role=textbox` 的 AX value 换行折叠成空格；完整多行正文仍以原生
      `<textarea>` 代理为准。证据
      [`web-smoke-2026-12-06-mirror-editable-semantics.log`](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)；
- [x] 边界：敏感字段和无 `set_text` 焦点拒绝进入全文代理；敏感字段仍使用
      `type=password` 并清空旧值；
- [x] M5-B 前置：ARIA 镜像改为 scoped DOM id 稳定节点池 + 增量 reconcile。
      语义变化不再清空内容层，复用节点、删除旧属性、按需重排/增删；同指纹帧
      用根身份与节点计数发现外部单节点丢失。真实 Chrome 保存元素对象引用，
      断言焦点切换、表格选中变化、容器/内容层篡改、单行删除 + 行序颠倒后仍是
      同一 DOM 节点且顺序复原。证据
      [`web-smoke-2026-12-07-aria-reconcile.log`](evidence/cross-platform/web-smoke-2026-12-07-aria-reconcile.log)；
- [x] M5-B 单行 + 多行实验切片：新增默认关闭的 `web-editable-mirror`
      feature，让一个非敏感、启用、未只读、声明 `set_text` 的单行
      `TextInput` 或多行 `TextArea` 由 `contenteditable="plaintext-only"`
      镜像持有唯一真实焦点；密码和不兼容焦点回退隐藏原生代理。单行拒绝
      Enter，多行由框架 `KeyDown Enter` 只插入一个换行；尾随换行使用带
      `data-y901-tail-sentinel="1"` 标记的 U+200B 哨兵，只剥离生成的末尾
      哨兵，合法 U+200B 保留。真实 Chrome 覆盖 Unicode、真实 composition、
      全选替换、单/多行切换、敏感值零泄漏、DOM 篡改恢复与 `dispose()`；
      双实例还覆盖唯一镜像所有权、owner 隔离、右实例销毁和左实例恢复。
      独立产物 `www/pkg-a11y-editable` 不进入 release wasm 预算矩阵。证据
      [`web-smoke-2026-12-07-editable-mirror.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log)、
      [`web-smoke-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log)、
      [`web-smoke-2026-12-07-final.log`](evidence/cross-platform/web-smoke-2026-12-07-final.log)；
- [x] Firefox/WebKit 可编辑镜像阶段：`scripts/web-cross-browser.ps1` 增建
      `www/pkg-a11y-editable`，Playwright 新增单实例、双实例与多行 TextArea
      阶段。Firefox 159.0 与 WebKit 27.2 均通过 ASCII、Backspace、Unicode
      `insertText`、单行 Enter 拒绝/多行单换行、Ctrl+A 全选替换、敏感密码
      回退、dispose 清理、owner/文本隔离与 right 销毁后 left 恢复。
      Playwright 无跨引擎 IME composition 原语，该子项明确 SKIP 并继续由
      Chrome/CDP 覆盖。证据
      [`web-cross-browser-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log)；
- [x] 真实 NVDA 镜像双断言：`scripts/web-cdp-probe.mjs` 新增
      `nvda-editable-textarea` 与只读 `nvda-editable-read`；
      `scripts/nvda-web-smoke.ps1 -Mirror` 在 CDP 键入 `nvda` + `镜` 后通过
      Chrome UIA 对“备注”执行真实 `SetFocus()`，断言 widget / 镜像 DOM /
      AX value / 只读回读一致，且 NVDA `speech.speak` 出现“镜”，末行
      `NVDA_WEB_MIRROR_SMOKE_OK`。默认代理路径另用 UIA 实际鼠标点击 +
      `NVDA+Tab` 读回“当前值：替换 完成”，末行 `NVDA_WEB_SMOKE_OK`。证据
      [`a11y-nvda-web-mirror-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log)、
      [`a11y-nvda-web-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-2026-12-07.log)；
- [x] 镜像粘贴与框架撤销/重做：实验验收页统一注入 `WidgetClipboard::system()`；
      `web_clipboard::store_pasted` 把 CRLF / CR / U+2028 / U+2029 归一化为 LF；
      `web-cdp-probe.mjs` 用真实外部 `Ctrl+C` 种子剪贴板，再断言单行/多行镜像
      真实 `Ctrl+V` 只插入一次，且镜像 DOM、选区与 Chrome AX value 同步。
      `Ctrl+Z` / `Ctrl+Y` 由框架快捷键栈完成，浏览器原生 `historyUndo/historyRedo`
      继续被拒绝。完整 smoke 末行 `WEB EDITABLE MIRROR SMOKE: PASS`，证据
      [`web-smoke-2026-12-07-editable-clipboard-undo.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)；
- [ ] 跨引擎真实 IME composition、Safari/macOS 与真人读屏器走查仍未完成。
      默认路径保持不变。设计记录见
      [`design/web-editable-a11y-mirror.md`](design/web-editable-a11y-mirror.md)。

## 3. 并行分工建议

如果继续用 6 个子代理，按写集拆：

| 角色 | 负责 | 主要文件 |
|---|---|---|
| A | shaped layout / 折行 / bidi | `crates/y901-render/src/text/` |
| B | Label / RichText / TextInput cluster | `crates/y901-widgets/src/{label,rich_text,text_input,text_area}.rs` |
| C | Win32 弹层焦点与 UIA | `crates/y901-backend-win32/src/popup_surface.rs`、`window.rs` |
| D | X11 弹层焦点与 AT-SPI | `crates/y901-backend-x11/src/popup_surface.rs`、`window.rs` |
| E | fixture / 像素 / 交互 / CI | `crates/*/tests/`、`scripts/`、`.github/workflows/` |
| F | 调试面 / 模板 / 文档 | `docs/`、`examples/`、`templates/` |

主代理只做架构决策、接口约定、代码审查、冲突合并与最终门禁，不把关键路径
全部外包。

## 4. 第一批可执行任务

1. 发布 0.11.0，建立干净的 0.12 起点；
2. 重写 `docs/ROADMAP.md` 当前段，避免继续按 0.2.x 待办施工；
3. 给 shaped Label 折行与 TextInput cluster 光标先写失败测试；
4. 在 `shaping` feature 下做一个 `text_i18n` 示例，作为 M1 的可视验收；
5. 记录 Native Popup 2.0 的 Win32/X11 契约草案，先统一焦点与关闭语义；
6. 把本计划挂到 `HANDOFF.md` 的“关键文件地图”和 `STATUS.md` 最新一节。

## 5. 明确不做

- 不做 macOS / Wayland 后端；
- 不做动态插件 ABI；
- 不为 Web 追平桌面能力；
- 不引入 C/C++ shaping、字体或无障碍依赖；
- 不把“机器 AXTree 通过”写成“真人读屏器通过”；
- 不在 0.12 里同时重写渲染器与文本管线。
