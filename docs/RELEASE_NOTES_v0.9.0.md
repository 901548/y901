# Y901 v0.9.0 发布说明

> **状态：已于 2026-12-04 发布到 crates.io；12/12 crate 均为 0.9.0 且未 yank；
> tag `v0.9.0` 已推送，[GitHub Release](https://github.com/901548/y901/releases/tag/v0.9.0)
> 已创建。**
>
> 发布记录：release commit `0f72999`，tag object `285d8129`；发布日志
> [publish-v0.9.0-2026-12-04.log](evidence/publish-v0.9.0-2026-12-04.log)，
> API 复核 [crates-io-v0.9.0-2026-12-04.log](evidence/crates-io-v0.9.0-2026-12-04.log)、
> [GitHub Release 证据](evidence/github-release-v0.9.0-2026-12-04.log)。

## 重点：通用 GUI 与终端扩展彻底分离

此前 crates.io 的 `y901` 页面带有 `terminal` 关键词，默认依赖图还会因
`y901-extras` 拉入 `portable-pty`。0.9.0 同时修正身份、依赖和源码边界：

- `y901` 的关键词改为通用 GUI 语义，不再带 `terminal`；
- `y901-shell` 移除 `terminal` 关键词与 `command-line-utilities` category；
- `y901-core` 只保留通用区间原语与 Unicode 显示宽度，不再包含终端 Grid；
- 终端 Grid / reflow / VT / PTY / 选区全部并入既有 `y901-extras`，不新增 crate；
  `y901-extras` 是终端能力的长期维护位置，不存在单独的 `y901-terminal` crate；
- `y901` 默认**不依赖** `y901-extras`，只在可选 `terminal` / `extras` feature
  下暴露 `y901::terminal` 与兼容别名 `y901::extras`；
- 渲染后端改用 `y901_core::char_width`，纯 GUI 渲染不再引用终端 `Grid`。

迁移步骤见 [MIGRATION_0.9.md](MIGRATION_0.9.md)。

## 三平台 GPU 场景适配

0.9.0 把 `y901-render::GpuScene` / `GpuCanvas` 接到三个平台的主渲染路径：

- 平台无关录制层把 `UiTree` 的绘制调用变成 **96 字节实例**（6 个 `vec4`），
  按字形图集与图片纹理切批；D3D11、X11 EGL/GLES3 与 Web WebGL2 共用同一套
  实例布局和 GLSL 语义。
- Windows 继续使用既有 D3D11 实例化场景；`Y901_FORCE_SOFT` / 设备失败仍回退
  SoftBackend + GDI。
- Windows 设备丢失恢复保留图片纹理语义：后端保存 RGBA CPU 阴影、原
  `TextureId` 与引用计数，新设备创建后按原 id 恢复普通图片与共享纹理；
  控件缓存的句柄不会失效，瞬态恢复失败会在后续帧重试。
- Linux/X11 新增**运行期 `dlopen`** 的 EGL/GLES3 后端：首帧惰性创建 surface，
  纯 CPU 测试不碰图形驱动；尺寸变化重建 surface；GPU 提交失败时同一帧丢弃 GPU
  状态、整窗软渲染回退到 MIT-SHM / PutImage。WSLg 的 Mesa D3D12 驱动默认禁用，
  仅 `Y901_ALLOW_WSL_D3D12=1` 显式放行。运行期加载系统库不是编译期 C 依赖。
- X11 EGL 生命周期收口：窗口销毁后动态调用 `eglReleaseThread`，不可用时回退
  `eglMakeCurrent(NO_*)`；每帧提交先绑定本窗口 context/surface，资源析构前切回
  自身上下文。连续创建/销毁 5 个窗口与同线程双窗口像素隔离均有真实 Xvfb +
  llvmpipe 回归。
- Web 的 `webgl` feature 不再只是纹理上屏，而是走同一套实例化场景，绘制 SDF
  圆角/描边、渐变、字形图集与图片。字形解析和覆盖度生成仍在 CPU。
- Web 回退分层：无 WebGL2 上下文 → Canvas2D；场景 shader/资源失败 → 保留同一
  WebGL2 上下文的 BGRA 纹理上屏；运行期上下文丢失 → 本帧 CPU + 纹理上屏，
  恢复后重建全部 program/VAO/buffer/texture、重传图片纹理并重新进入 GPU 场景。
  图片/图集上传的瞬态失败只影响当帧，下一帧请求全量图片重传并重试场景，
  不再永久禁用 GPU 管线；shader 编译失败会释放已创建的另一个 shader。
- 探针与 `RenderStats` 暴露渲染器类型、场景就绪/禁用原因、GPU 帧数、实例数、
  实际绘制实例、批次数、图集上传字节，以及上下文丢失/恢复/重建计数。

Web 2D 路径的 BGRA→RGBA 交换仍使用 `chunks_exact(4)` 分块逐字节读写；
1920×1080×200 帧微基准中，宿主机 **0.690 ms/帧**、Node/V8 wasm32
**1.399 ms/帧**，均优于尝试过的 32 位字运算版本（**1.054 / 1.452 ms/帧**）。

X11/Web 的实例缓冲上传改为零拷贝：`GpuInstance` 已经是 96 字节连续
`repr(C)` 布局，两个后端直接上传其字节视图，不再每批逐字段展开到临时
`Vec<f32>`；批次遍历同时改为无分配迭代器，不再每帧构造批次 `Vec`。
真实 Chrome 21 步 smoke 和 X11 Xvfb + llvmpipe GPU 用例保持像素一致。

Win32 D3D11 的批次规划与脏区遍历也不再每帧分配：批次写入后端持有的复用
`Vec<Batch>`，`plan_batches` 纯函数用单测钉死 gap → image → gap 顺序、
零长度标记与容量复用；`render_batched_timed` 直接借用脏区列表，不再
`clone` 临时 Vec。`Y901_NO_IMAGE_BATCH`、`Y901_GAMMA_AB`、
`Y901_SCISSOR_TEST`、`Y901_SNAPSHOT` 与既有诊断开关一致改为 `OnceLock`
缓存。X11 批次统计复用 `batches_iter` 的同一次遍历，不再为计数收集 Vec。

真实 Chrome 21 步 smoke + 多纹理批次专项覆盖场景首帧、空闲零 GPU 提交、输入后
实例/批次/图集统计、上下文丢失/恢复；实测 `gpuFrames=5 instances=157 drawn=157
batches=1 atlasBytes=616 lost=1 restored=1 rebuilds=1`。`webgl-batches.html`
强制多纹理路径，实测 `batches=5 drawn=74`，输入 `admin -> adminZ`。GPU SDF/gamma
抗锯齿与 CPU 光栅不再声称逐像素相等，截图使用单通道容差 2、显著差异 ≤3% 的
有界比较：恢复前后 **1.70%**，WebGL2 与 2D **1.92%**，多纹理页 **1.3646%**。
证据
[web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log)。
Firefox 159 与 WebKit 27.2 的 Playwright 矩阵也升级到当前场景口径：两者均实测
157 实例 / 1 批次、空闲零 GPU 提交、真实输入后回到场景，以及
`WEBGL_lose_context` 丢失/恢复/重建 1 次。WebKit 仅保留既定的“框架写系统剪贴板”
环境限制 SKIP。X11 另有真实 Xvfb + llvmpipe GPU 场景用例。完整矩阵见
[ACCEPTANCE.md](ACCEPTANCE.md)，跨浏览器证据见
[web-cross-browser-2026-12-03-tree-aria-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log)。

## Web ARIA 默认激活扩展

- 公共 ARIA 映射把语义动作清单写成私有 `data-y901-actions`，保持声明顺序；
  动作变化进入语义树指纹，避免镜像 DOM 与真实控件能力脱节。
- 隐藏镜像的委托仍先投 `click`，因此虚拟行 / 单元格继续由控件的
  `a11y_virtual_event` 翻译；仅 `treeitem` 在带 `aria-expanded` 且显式声明
  `expand` / `collapse` 时，同一次辅助技术默认激活追加展开 / 折叠，顺序为
  **click → expand/collapse**。其他角色不会二次切换，禁用节点直接拒绝。
- 真实 Chrome 21 步 smoke 在 `collections.html` 验证
  `expand click → collapse click`、可见树项 **2→4→2**，DOM 焦点与镜像焦点
  始终留在 `y901-ime` / `files`，Chrome AX 活动后代仍是 `src`。证据
  [web-smoke-tree-aria-final-2026-12-03.log](evidence/cross-platform/web-smoke-tree-aria-final-2026-12-03.log)。
- 边界：浏览器 DOM 没有独立的 focus / scroll / set_text AT 事件；本轮只扩展
  treeitem 默认激活，不声称真人读屏器、可编辑镜像或完整角色替换已完成。
- 最终验证修正两处 WebGL 源码守卫：扫描范围不再包含测试模块自身，断言也不再
  固守已改为借用签名的 `*batch`。运行时上传路径未变；`--features webgl`
  **92 lib + 8 golden**、`--features a11y` **109 lib + 8 golden** 均为 0 failed。

## 事件热路径零分配

- `MouseMove` 的命中路径、`EventCtx::target` 与 `EventCtx.focus` 快照改为
  `UiTree` 复用缓冲；同一坐标的命中扫描从两次合并为一次，Modal 门禁仍按
  当前状态检查。
- 100 节点树 / 1000 次事件基准从鼠标 **6.00 次分配/事件** 降到
  **0.00 次/事件**；键盘、空白处与有焦点 MouseMove 同样为零。
- 回归基准新增“有焦点 MouseMove”，并断言四个场景平均每事件少于 1 次分配。

## 光标查询优化

- `cursor_at` 不再递归全树逐节点询问光标；它先复用 `paint_order` 的稠密命中，
  再只沿命中节点到根的祖先链找最近的非 Default 光标。
- 10k 叶子基准 `cursor_at` 从 **39.0µs avg / 38.6µs p50** 降到
  **6.7–7.3µs avg / 6.5–6.8µs p50**；同树 MouseMove 保持 6.5–7.1µs。
- 行为收紧：被顶层节点遮挡的兄弟节点不再贡献光标；子节点默认光标时仍继承
  最近祖先声明（如 SplitView 分隔条）。新增遮挡、祖先继承与 40 层深树回归。
- 浮层子树同样统一：从视觉最上层浮层的根做单趟后画优先递归，修复子节点
  默认光标看不到浮层祖先的问题；被遮挡兄弟仍不贡献光标。新增
  `cursor_at_popup_ignores_covered_sibling` 回归。
- 常规深度（≤32）使用固定栈，不在每次鼠标移动时分配路径；命中本身仍是
  `paint_order` 的 O(n) 矩形扫描，未引入未经验证的空间索引。

## Win32 / X11 原生弹层（实验性）

- 新增 `Options::native_popups(true)` 与
  `UiTree::set_popup_hosting(PopupHosting::NativeWhenClipped)`。默认保持窗口内
  Overlay；只有最上层、非模态且自然摆放会越出客户区的浮层才请求原生表面。
- Win32 表面使用 owner-owned、无边框窗口与
  `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，不抢主窗口焦点，也不暴露第二个无障碍
  窗口；鼠标、滚轮与光标事件换算回主窗口客户区坐标后回灌同一棵 `UiTree`。
- 主窗口失焦、窗口销毁或渲染失败都会关闭/回退原生表面，不残留 HWND。控件、
  焦点、命中测试与语义树仍只有一份，没有复制第二棵树。
- 原生表面复用窗口内浮层的中心缩放 + 淡入动画；真实 `ComboBox` 的 15 项列表
  在 240×180 客户区下渲染到局部表面，主窗口外的列表项点击仍能回写同一控件。
- 真实 Soft 与 D3D11 窗口验收覆盖跨客户区几何、点击恰一次、失焦关闭、HWND
  无残留。
- Linux/X11 同步落地首切片：最上层非模态越界浮层使用独立
  `override-redirect` 顶层窗口、独立 X11 连接、GC 与 `SoftBackend`；不参与
  窗口管理器，也不复制第二棵控件 / 焦点 / 语义树。位置用
  `TranslateCoordinates` 从客户区换算到根窗口，鼠标移动、按下、释放与滚轮
  回灌主窗口客户区坐标；`Expose` / 移动 / 缩放驱动重绘。
- 弹层映射后在独立连接上 `XGrabPointer`（`ButtonPress` / `ButtonRelease` /
  `PointerMotion`，键盘与 IME 焦点仍留在主窗口），窗口内外的指针事件都换算
  回同一棵 `UiTree`。抓取冲突不隐藏弹层，而是按 **100ms 起、每次翻倍、封顶 2s**
  退避重试；外部客户端释放抓取后自动恢复并重置退避。销毁时先 `UngrabPointer`。
- X11 主窗口失焦时只关闭原生浮层，不误关窗口内 Overlay；独立连接按 ≤8ms
  切片轮询，关闭或同步失败会销毁表面并回退 Overlay。真 Xvfb 用例验证独立
  窗口身份、位置、内外鼠标回灌、抓取冲突降级、冲突解除后自动恢复、
  关闭释放与资源清理。
- 仍有限制：X11 尚未实现 `XGrabKeyboard`、独立键盘焦点或独立无障碍窗口；
  点到桌面等窗口外区域依赖主窗口 `FocusOut`，跨窗口拖拽和多个同时原生浮层
  未覆盖。Web 仍只能使用窗口内 Overlay。

## TextArea 编辑体验收口

- 新增可选 `auto_indent(true)`：回车继承当前逻辑行的前导空格/制表符；
  默认关闭，不做语言相关的括号/语法缩进。
- 新增可选 `line_numbers(true)` 与运行时 `set_line_numbers(bool)`：行号槽按逻辑行
  编号、续行不重复，槽宽随位数增长；正文排版、光标/选区、IME 候选点与点击命中共用
  同一偏移。单击行号槽选中完整逻辑行，拖拽跨行扩选，选区包含行尾换行符（末行止于
  文末）；软换行续行位置也会映射回所属逻辑行。
- 新增 `PageUp/PageDown`（按可视高度整页移动，`Shift` 扩选）与
  `Ctrl+Home/End`（文首/文末，`Ctrl+Shift` 扩选）；边界自动钳制。
- 新增 `wrap(false)` / `set_wrap(bool)` 与 `scroll_x`：关闭软换行后超宽行保持单行，
  `Shift+滚轮` 横向滚动；光标可见性、点击命中、选区与 IME 候选点共用偏移。
- 修复编辑后同帧命中：事件入口先用缓存格宽重建可视行表，下一次渲染再用真实度量
  校准；`编辑 → 同一帧点击/方向键` 不再读旧换行。新增对应回归
  `click_after_enter_before_render_uses_the_new_line_table`。
- 渲染路径不再每帧克隆整份编辑文本（密码模式仍按可见字符生成掩码串）。
- `rev_snapshot` 预分配节点表容量并跳过空 revision 表的逐节点哈希查询，11k 节点
  实测由 17.8ms 降至约 10.5ms；性能回归用例改为三轮最快值，仍守卫 O(n)。
- 大文档排版/行定位：`line_index_of_byte` 改为按行尾二分，20k 逻辑行 /
  60,001 可视行的单次定位由 **8.648µs** 降至 **16ns**；同轮 ASCII 字符宽度
  缓存把重复 `measure_text` 收敛为不同字符数，全量重排由 **13.7769ms** 降至
  **6.5257ms（2.11×）**。二轮再消除词边界回扫并加入 ASCII 字节快路径，同一
  基准三轮中位数降至 **4.3653ms**（较首轮再降 **33.1%**）；非 ASCII 行仍走
  UTF-8 字符路径。可视行表复用容量；逐字节边界对拍、比例字体宽度与不断词回扫
  回归防止语义漂移。

## 软渲染文字热路径

- `MyFontEngine` 记忆 `char → GlyphKey`（含回退面选择与缺字）和
  `char → advance（字体单位）` 的 256 槽原子直映射缓存。旧实现每画一个字符都会
  重复解析字体；`push_fallback` 会清空键缓存，后注册的回退字体仍能补上缺字。
  原子缓存保持 `MyFontEngine: Sync`，碰撞只覆盖槽位并退回重新解析。
- 按字号绘制把裁剪换算到字形外，并按行切片贴图；普通字形按 4 字节覆盖度步进，
  粗体单独保留右侧邻居读取，并守住裁剪切片边界，避免右侧裁剪时越界。
- 覆盖率→像素的 256 项 LUT 按前景 RGBA / opacity 的精确位模式缓存；
  sized 与 shaped 共用同一套“裁剪换算一次、按行切片”的字形贴图函数。
  像素级参考对拍覆盖负坐标、分数裁剪、空裁剪、视口边缘与粗体右邻读取。
- shaped 文本增加 64 槽有界布局缓存，键为完整文本 + 最终字号位模式；
  绘制与 `measure_text` 共用成功结果。缺字体字节或 shaping 失败不缓存，
  仍回退 cell 路径；哈希碰撞只替换该槽，不随文本量无限增长。
- 普通字形增加 x86_64 **SSSE3** 行混合快路：运行时检测特性，每轮 4 像素；
  覆盖率全零整组跳过，仅当目标 4 像素全不透明时向量化混合，其余组、粗体、
  非 SSSE3 与非 x86_64 一律回退标量。LUT 改为原地借用，裁剪区间在每次文本
  绘制内只换算一次。像素结果与独立标量参考逐位一致。
- 字形缓存热命中不再执行 `contains_key → get_mut → get` 三次查询；命中时
  `get_mut` 一次完成 LRU 时间戳更新并返回。比例字体路径去掉一次完全未使用的
  `cell_span` 查询；sized / shaped 绘制只复制 6 个必要字段，不再每字符克隆
  含 3 级 mip 的整份 `GlyphInfo`。
- 同一台机器、单线程、5 轮最快值中位数：sized 无裁剪
  **1.362ms → 0.920ms（−32.5%）**、带裁剪 **1.365ms → 0.924ms（−32.3%）**；
  shaped 无裁剪 **32.880ms → 1.044ms（−96.8%，31.5×）**，带裁剪
  **33.525ms → 1.051ms（−96.9%，31.9×）**；
  shaped 单次度量 **0.259ms → 0.067µs（约 3,800×）**。
  热缓存收益取决于文本重复；首次遇到的新文本/新字号仍要完整 shaping 一次。

## 依赖图契约

```text
default: cargo tree -p y901 -e normal
  no y901-extras / portable-pty / crossbeam-channel / filedescriptor

opt-in:  cargo tree -p y901 --features terminal -e normal
  y901-extras + portable-pty (host target only)
```

结构测试、CI 依赖树守卫和 `scripts/gate.ps1` 共同防止回流。

## 破坏性变更

- `y901::extras` 从默认可见改为 feature 才可见（`terminal` 或 `extras`）；
- `y901_core::Grid` 等终端类型 → `y901_extras`；
- `y901_core::Grid::width_of_char` → `y901_core::char_width`。

## 验证

- Windows：默认 workspace **1645 passed / 0 failed / 77 ignored / 229 targets**；
  `--include-ignored` **1722 passed / 0 failed**；test inventory
  **206 binaries / 1716 tests**。
- Linux：11 步全部 `EXIT_0`；workspace **1606 passed / 0 failed / 40 ignored /
  229 targets**，含 X11 真窗口、AT-SPI、golden 与 workspace Clippy；
  `real_window` **25 passed / 2 ignored**（含 X11 原生弹层、指针抓取与
  抓取冲突自动恢复）；2026-12-04 另做 9 步快速复验并全绿，不替换全量计数；
  `gpu_scene_x11` **4/4 passed**（多纹理、连续重建窗口、双窗口像素隔离）；
  `y901-render --features shaping --lib` 定向 **142 passed / 1 ignored**。证据
  [linux-x11-native-popup-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-2026-12-03.log)、
  [linux-x11-native-popup-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-gpu-2026-12-03.log)、
  [linux-verify-2026-12-04.log](evidence/cross-platform/linux-verify-2026-12-04.log)。
- Web：默认门面、`a11y`、`terminal` feature 的 wasm32 编译；终端拆分后
  真实 Chrome 21 步 smoke + 多纹理批次专项已复跑通过；Firefox 159.0 与 WebKit 27.2 的
  Playwright 矩阵也按同一工作树复验通过，WebKit 仅保留既定的框架外写系统
  剪贴板 `SKIP`；最终 Chrome 证据
  [web-smoke-tree-aria-final-2026-12-03.log](evidence/cross-platform/web-smoke-tree-aria-final-2026-12-03.log)。
- 依赖图：默认门面终端依赖为零，显式 feature 保持终端能力。
- 完整 Windows 门禁：**GATE OK**，1645 tests、clippy 0 警告、像素哈希
  `0xF7455CCE7781A864` 未变、wasm release 499,390 B、audit 0 漏洞
  （GitHub advisory-db 刷新因网络不可达回退 0.4 天缓存；7 条允许的 warning：
  6 条 unmaintained + `pin-project-lite` yanked），日志
  [gate-x11-popup-grab-retry-v0.9.0.log](evidence/gate-x11-popup-grab-retry-v0.9.0.log)。
- 门禁稳定性：`font_m1::rasterization_is_fast_enough` 的 debug 烟测阈值由
  200µs 调整为 500µs。该用例空闲 p50 约 190µs，全仓并行测试时实测会到
  242–256µs；旧阈值随机误报，新阈值仍保留数量级回归保护，正式性能基线继续由
  `--ignored` 基准负责。
- 12/12 个 crate 打包检查通过；日志
  [packaging-tree-aria-final-2026-12-03.log](evidence/packaging-tree-aria-final-2026-12-03.log)。
- 发布前完整就绪检查自动项全部通过（fmt / 版本 / semver / 门禁 / 打包 / deny /
  semver-checks）；工作区提交、tag 与上传已在正式发布中完成。
  最终离线检查见
  [release-readiness-x11-popup-grab-retry-v0.9.0-offline.log](evidence/release-readiness-x11-popup-grab-retry-v0.9.0-offline.log)；
  早前在线 `cargo deny` 的 RustSec 443 超时失败记录保留为
  [online failed](evidence/release-readiness-x11-popup-v0.9.0-online-failed.log)。
- 发布结果：12/12 crate 按依赖顺序上传成功，crates.io API 复核均为
  **`max_version=0.9.0` / `yanked=false`**；发布日志
  [publish-v0.9.0-2026-12-04.log](evidence/publish-v0.9.0-2026-12-04.log)、
  [crates-io-v0.9.0-2026-12-04.log](evidence/crates-io-v0.9.0-2026-12-04.log)。
- 发布后验证：仓库外临时 consumer 解析 crates.io `y901 = "0.9.0"`，默认依赖图
  不含终端依赖，开启 `terminal` feature 后 `y901-extras` / PTY 正常编译；
  docs.rs `0.9.0` 文档页 HTTP 200。证据
  [downstream-consumer-v0.9.0-2026-12-04.log](evidence/downstream-consumer-v0.9.0-2026-12-04.log)、
  [docsrs-v0.9.0-2026-12-04.log](evidence/docsrs-v0.9.0-2026-12-04.log)。
