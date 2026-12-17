# 文本管线（TEXT PIPELINE）

本文记录 Y901 文本排版的公开契约、两套策略、缓存规则与三端一致性约束。
它面向控件开发者与后端开发者；应用侧通常只需要使用控件，不必直接接触这些类型。

## 1. 目标与边界

Y901 不再把“文本宽高 = 字符数 × 单元格”写死在控件里。控件依赖**行盒契约**
`TextLayoutEngine`，由策略实现决定如何量宽、断行与定位光标：

- `CellGridEngine`：兼容策略。继续使用 `0.5em × 1em` 单元格与既有
  `TextMetrics::measure_text` / `caret_x` 语义，供终端类控件与未启用 shaping 的
  后端使用。行为与旧管线逐像素一致。
- `ProportionalEngine`：比例字形策略。使用真实 shaped advance、UAX #14 断行、
  UAX #29 字素簇、Unicode Bidi P2/P3 方向判定；后端能提供 shaped 行时，
  kerning、连字、RTL/复杂脚本重排都会进入行盒。

两条路径共用同一套行盒契约。**单元格路径不会被删除**；它是性能基线与终端能力的
基础，只是不再是控件唯一假设。`TextLabel` / `Button` / `TextInput` / `TextArea`
直接消费行盒；`Table` / `TreeView` 的单行内容消费 shaped 推进与方向化绘制；
`RichText` 因跨样式 span 保留自己的行切分，但方向解析与 shaping 仍按段落级 Bidi
结果执行。

## 2. 核心类型

### 2.1 行盒

`LaidOutText` 是整个段落排版的结果：

```rust
pub struct LaidOutText {
    pub lines: Vec<LineBox>,
    pub size: Size,
    pub max_width: f32,
    pub text_len: usize,
}
```

每个 `LineBox` 描述一个视觉行：

```rust
pub struct LineBox {
    pub start: usize,        // 全文 UTF-8 字节起点（含）
    pub end: usize,          // 全文 UTF-8 字节终点（不含）
    pub top: f32,            // 相对文本原点的行顶
    pub width: f32,          // 可见内容宽度（行尾空白不计）
    pub height: f32,         // 行盒高度
    pub baseline: f32,       // 相对文本原点的基线 Y
    pub carets: Vec<TextCaret>,
    pub glyphs: Vec<TextGlyph>,
    pub direction: TextDirection,
    pub runs: Vec<TextRun>,
}
```

约定：

- `start` / `end` 永远落在字素簇边界；显式换行符不属于行内容，行尾空格可以属于
  前一行，但不会增加 `width`。
- `carets` 的 `offset` 是**相对本行起点**的 UTF-8 字节偏移，按逻辑字节升序排列。
  比例排版下 X 可能因 bidi 而不随逻辑偏移单调，调用方不得用二分假设。
- `glyphs` 的坐标相对本行原点，`y` 相对基线。单元兼容策略没有真实 glyph id，
  只填簇起点占位。
- `direction` 是本行的基础方向。需要再次 shaping 或绘制时，必须以 `runs` 中每个
  run 的已解析方向为准；run 方向来自整段 UBA 结果，不能退回段落基础方向，也不能
  对行子串重新按 `Auto` 猜。纯 RTL 行即使外层的段落基础方向是 LTR，其 run 仍是
  RTL。
- 段落分隔符与 `wrap::paragraph_ranges` 同源：LF、CR、CRLF、U+001C..=U+001E
  （FS/GS/RS）、U+0085 NEXT LINE、U+2028 LINE SEPARATOR、U+2029 PARAGRAPH
  SEPARATOR 都结束一个逻辑段落。分隔符本身不进入行内容；尾随分隔符会产生一个
  可放置光标的空行。
- 单行 `TextInput` 不允许多段落：上述分隔符以及 VT/FF 强制断行在进入 buffer
  前统一归一化为一个空格（CRLF 只产生一个空格），文本、选区 offset 与浏览器
  快照使用同一映射。
  `Table` 单元格编辑器（程序化替换、直接键入与 IME 预编辑）和 `CommandPalette`
  查询框/预编辑串也复用同一 `single_line_text` 归一化；`NumberInput` 不接收
  任何行分隔符，只保留合法数值字符。
  `StyledText` 的代码块 `push_code` / `append_code_text` 也共用同一组段落切分，
  尾随分隔符保留一个空尾行，避免流式追加拼错行；跨分片的 CRLF（前一分片以
  CR 结尾、后一分片以 LF 开头）仍只算一个分隔符。

### 2.2 布局契约

```rust
pub trait TextLayoutEngine {
    fn layout(&self, text: &str, style: &TextStyle, max_width: f32) -> LaidOutText;

    fn measure(&self, text: &str, style: &TextStyle, max_width: f32) -> TextMeasurement {
        self.layout(text, style, max_width).measurement()
    }

    fn caret_position(&self, layout: &LaidOutText, cluster_index: usize) -> CaretRect;

    fn cluster_at(&self, layout: &LaidOutText, point: Pos) -> usize;

    fn selection_rects(&self, layout: &LaidOutText, cluster_range: Range<usize>) -> Vec<Rect>;

    fn baseline_offset(&self, style: &TextStyle) -> f32;
}
```

`max_width` 为 0、负数或非有限值时**不自动折行**，只保留显式换行；这与
`y901_ui::wrap` 的既有语义一致。

`TextMeasurement` 只是布局阶段的紧凑视图（宽、高、行数、首基线偏移），
与 `layout(...).measurement()` 必须始终一致。

### 2.3 行高

```rust
pub enum LineHeight {
    Normal,
    Fixed(f32),
    Multiple(f32),
}
```

- `Normal`：使用 `TextMetrics::line_height(style)`。
- `Fixed(px)`：物理像素固定行高。
- `Multiple(f)`：字体行高的倍数。

非法值（0、负数、非有限）回退 `Normal`，不产生零高或负高行盒。`Multiple`
与字体行高的乘积若溢出为 `inf` / `NaN`，同样回退字体行高。基线由
`TextMetrics::baseline_offset(style)` 推导，用于中英混排与不同字体面的基线对齐。

### 2.4 字号与物理像素

测量、行盒、光标与绘制必须共用同一条字号换算：

- `TextStyle::size == None`：使用 `FontEngine::size_px()`，该值**已经是物理像素**，
  不再乘 DPI；
- `TextStyle::size == Some(px)`：`px` 是逻辑像素，乘以后端 `scale()` / DPI；
- 基线取 `ascent_at_size(engine_ascent, engine_size_px, physical_px)`；
- 有变换缩放时，最终像素字号再乘变换 scale，图集与行盒使用同一个最终值。

Web / Win32 / Soft / GPU 后端都必须复用 `physical_text_px()` 与 `ascent_at_size()`，
禁止各自复制一份乘除顺序。否则 125% / 150% DPI 下会出现“量 16px、画 24px”或
“基线按旧字号”的隐蔽错位。

## 3. 偏移与簇映射

所有公开偏移都是 **UTF-8 字节偏移**，不是字符序号，也不是字形序号。原因：

- `TextBuffer`、事件与编辑路径已经使用字节偏移；
- Rust 字符串切片天然是字节边界；
- 字素簇、组合字符与 emoji ZWJ 序列的长度不等于“字符数”。

规则：

1. 光标只能落在字素簇边界。`caret_position` 与 `cluster_at` 必须先吸附到最近边界；
   不让调用方把光标放进一个簇内部。
2. `cluster_at` 的 y 超出所有行盒时夹到首行/末行，x 超出时夹到行首/行尾。
3. `selection_rects` 对每个相交视觉行至少返回一个矩形，矩形不跨行。普通 LTR/RTL
   行合并为每行一个；bidi 逻辑选区在同一行可能对应多个视觉不连续片段，此时返回
   多个矩形是正确行为，不能为了“每行一个”把中间未选中的文字也高亮。
4. 命中测试与光标定位必须消费行盒里的 `carets`，而不是重新按“前缀宽度累加”计算。
   比例字形、kerning 与 bidi 都会让后者出错。

5. `TextInput` / `TextArea` / `NumberInput` 的按词移动、双击选词与按词删除
   以 UAX #29 扩展字素簇为最小扫描单元；
   簇首字符是字母、数字或下划线时整簇算词，否则算分隔。`e` + 组合重音、
   emoji ZWJ 序列等必须整簇跨过，不得因内部字符分类不同被拆开。`Ctrl+←/→`
   与 `Ctrl+Backspace/Delete` 共用这组边界。
6. IME 预编辑串非空时，`Backspace` / `Delete` 及其 `Ctrl` 组合只属于输入法
   组合态，控件不得修改已提交正文、撤销栈或 revision。
7. Web 文本编辑焦点下（含 `NumberInput`），`Ctrl+Backspace/Delete` 必须在键盘闸门阻止隐藏代理的
   原生按词删除，只转发框架事件一次；否则 DOM 与编辑缓冲会各删一次。

## 4. 比例排版流水线

`ProportionalEngine` 的步骤：

1. 按共享 `paragraph_ranges()` 切段落，支持 LF、CR、CRLF、U+001C..=U+001E、
   U+0085、U+2028、U+2029；空段落也占一个行盒。
2. 用 `unicode_bidi` 对每段执行一次 P2/P3 方向判定。显式
   `with_direction(Ltr/Rtl)` 可覆盖自动判定。整段解析结果由 `BidiParagraph`
   持有；`runs_for_line` 只复制当前候选行的层级切片并在该切片上执行 UAX #9
   L1/L2，**不得**为每个候选行克隆整段 levels，也不得对行子串重新执行
   `BidiInfo::new`。
3. 用 `unicode-linebreak` 取 UAX #14 断行机会，并吸附到 UAX #29 字素簇边界；
   TextArea 的 shaped / 非 ASCII cell 折行消费同一组机会点。
4. 贪心填充由 `WrapProbeStrategy` 选择候选探测方式：
   - `Linear`（默认）：逐个候选扫描，首次溢出即停止并回退到前一个可放下
     的断点。即使前缀宽度因字体回退或异常 kerning 不单调，也保留既有语义。
   - `Exponential`（显式启用）：按指数步长探测，再在“最后可放下 / 首个溢出”
     之间二分，把候选探测次数从 O(k) 降到 O(log k)。它假设前缀宽度单调；
     非单调度量可能越过中间已溢出的候选，因此不能作为默认策略。

   通过 `ProportionalEngine::with_wrap_probe_strategy(...)` 选择策略，
   `wrap_probe_strategy()` 可读取当前值；该字段也进入布局缓存键。

   单个超长单词的可选回退同样遵守所选策略，并且搜索上界被限制在第一个
   UAX #14 强制机会（如 U+000B/U+000C、显式换行）之前，不能跨过强制断点。
   两种策略都仍按前缀 shaping，因为软换行会改变连字上下文；候选次数下降
   不等于总 shaping 成本下降，后者还需要增量 shaping 或前缀度量缓存。
5. 对每个视觉行按段落级视觉 run 顺序逐个 shaping，再累加 run 宽度并合并
   caret / glyph 坐标。后端仍使用 `shaped_line_full_directional` 处理单个
   run；整行不再重新跑 Bidi。full-shaping 失败时退回旧 `shaped_line` →
   run 顺序的逐簇度量（RTL run 从右向左累计 caret），第一条能返回结果的路径
   生效。最后一条只保证确定性，不提供 kerning/连字。
   full-shaping 是**强制**能力：即使文本只含 Latin，也返回真实 glyph / caret；
   `shaped_line` 的 `needs_shaping` 门控只属于兼容入口，不得下沉到 full 构造器。
   同一逻辑偏移在 bidi run 边界可能对应两个视觉 X（离开前一个 run 与进入后一个
   run）。行盒的 `carets` 继续按逻辑偏移去重，供命中与选区查表；
   `shape_line_runs_with_visual_stops()` 额外返回全部视觉停靠点及其 run 下标，
   `shape_line_runs_with_caret_stops()` 保留只含 `TextCaret` 的兼容入口。
   `TextInput` / `TextArea` 的普通 Left/Right 消费完整视觉停靠点序列，而不是
   按 X 二分或只向前找最近点：同一 X 上的不同逻辑边界也逐个可达，精确重复的
   视觉位置会被跳过；最后一次落点的 X 保留 run 边界亲和性。这样既不会在双向
   文本中跳格，也不会漏掉零宽或同 X 簇边界。
6. 规范行尾空格：不参与可见宽度，但保留在行范围内供光标/选区使用。
7. 汇总 `LaidOutText`。每个 `LineBox` 同时保存基础方向与视觉 `runs`；Label、
   Button 和 TextArea 绘制时消费同一组 run，禁止在绘制阶段再次让 Bidi 算法
   切分整行。控件统一调用 `RenderCtx::draw_text_line`：默认实现把整行交给
   `draw_text_directional` 一次 shaping（测试替身与不支持 run 的后端），内置
    Soft/Gpu/D3D 后端覆写为 `draw_text_runs`；`runs` 为空时回退为整行
    `draw_text_directional`，避免近似行或自定义行盒整行消失。行尾空白不进入
    可见宽度，也不参与绘制；绘制前按可见末尾裁剪文本与 run。

`min_content_width()` 取每条 UAX #14 断行机会之间不可再拆片段的最大 shaped 宽度；
中文等可在字间断行的文本得到单簇宽度，拉丁文得到最长单词宽度。它用于表格列宽与
`min-content` 计算。

## 5. 缓存

### 5.1 引擎 LRU

`ProportionalEngine` 内部带 LRU，默认容量 64；`with_cache_capacity(0)` 可关闭。
键包含：

- 文本内容；
- 影响几何的样式字段：`size`、`bold`、`italic`（颜色/背景/下划线不进键）；
- 规范化后的 `max_width`；
- `LineHeight`；
- 基础方向；
- `WrapProbeStrategy`；
- DPI `scale`；
- `TextMetrics::font_revision()`。

因此换字体但字号不变时，必须递增 `font_revision`，否则会错误命中旧 advance。
主题色变化不会触发重排。查找键是借用的 `LayoutQuery`：命中只做哈希与字段比较，
不会为完整文本分配 `Box<str>`；只有未命中并插入 LRU 时才复制文本。

### 5.2 控件单条缓存

`TextLayoutCache` 为 Label/Button 这类“一次布局跨四个阶段”的控件保存最后一条
`Arc<LaidOutText>`：

```
measure → height_for_width → arrange → render
```

四个阶段消费同一份行盒，禁止每帧或每个阶段重新排版。命中条件与引擎 LRU 相同，
但只保留一条，避免控件级缓存无界增长。文本、样式、宽度、缩放或字体版本变化时
自动失效。

`TextInput` / `TextArea` / `Table` 等编辑控件把行盒保存在自身编辑缓存中；
光标表、软换行与绘制必须引用同一份结果。

## 6. 布局接入

- 文本控件实现真实的 `min_content_size` / `max_content_size`；
- 自动高度控件在宽度确定后实现 `height_for_width`，父容器两遍布局使用最终宽度
  回填高度；
- `Flex` 的 `Percent` 子项在 measure 时参与自然尺寸，arrange 最终 rect 与自然
  尺寸不同时按最终内容盒重解析；
- 横向 wrap 先按主轴宽度分行，再按最终行宽回填高度；纵向 wrap 的列宽会反过来
  影响文本高度，使用有界迭代收敛后确定列分组；
- 文本不得被固定行高裁剪；发生约束冲突时由外层滚动/裁切处理。
- `Grid` 的 `Auto` 列在空间不足时从 max-content 向子项真实 `min-content`
  比例收缩；`Fixed` 列保持固定（跨格内容仍可按最长路撑开），所有列都压到
  下限后仍放不下则保留溢出，由外层裁切，不能把文字压成零宽。压缩只在
  `measure`/`arrange` 发现列总宽超限时触发，宽裕布局不会额外测量 min-content。

### 兼容与弃用

`cell_metrics_for`、`TextMetrics::caret_x` / `caret_offset` 等单元格辅助 API
**本版本不删除也不标 deprecated**：终端控件、`CellGridEngine` 与兼容渲染路径仍在
合法使用它们。把它们标 deprecated 会让合法调用点产生警告，并可能被
`-D warnings` 误判为 CI 失败。新控件与新应用代码应以 `TextLayoutEngine` 为入口；
只有确认某个 API 仅服务于已删除的旧模型后，才能在下一个 breaking release 中
标记并保留一个版本的兼容别名。

## 7. 三端一致性

Win32、X11 与 Web 共用 `y901-ui` 的布局引擎，平台后端只负责：

- 提供 `TextMetrics`（字体度量、行高、基线、缩放、字体版本）；
- 实现 shaping 钩子并返回真实 `glyphs` / `carets` / advance；
- 按行盒与方向执行绘制。

因此同一文本、样式、宽度、缩放与**同一字体文件**在三端应产生相同的行盒数据。
字体文件或 fallback 链不同会改变 advance，这是字体环境差异，不是布局算法差异。
跨端验收应导出 `LaidOutText` 的行范围、基线、宽度与 caret 表做结构比较，
不能只靠目测截图。

导出入口是 `LaidOutText::to_json()` / `LineBox::to_json()`，schema 为
`y901.text-layout/1`，字段顺序固定，可直接比较 `dump()` 的字节：

```rust
let layout = engine.layout(text, &style, width);
println!("{}", layout.to_json().dump());
```

跨端比较至少锁定 `lines[].start/end/top/width/height/baseline/direction`、
`lines[].runs[].start/end/direction` 与 `lines[].carets[].offset/x`；`glyphs`
同时导出用于诊断，但字形 id 会受 shaping 实现和 fallback 顺序影响，不能单独
作为布局算法不一致的证据。

缓存稳定性由 `ProportionalEngine` 的容量上限保证：连续 1000 次不同宽度的
`layout_shared` 调用后，条目数仍等于 `with_cache_capacity` 设置的值，不会随
resize 次数增长。完整帧内存验收仍需在目标窗口用 `DebugProbe` 采样。

## 8. 当前不支持

- 连字符断词（hyphenation）与两端对齐；
- 彩色字形绘制：COLR/CPAL、SVG 层不展开，CBDT/sbix 位图只回退为单色 alpha 剪影；
- 逐语言穷尽的排版校验；
- 双向编辑的剩余平台语义：普通 Left/Right 已按 shaped caret X 做视觉移动，
  Home/End 走视觉端点，一次跨软换行到相邻可视行；`Ctrl+Left/Right` 仍按逻辑
  词边界移动，各操作系统的 RTL 键位映射与双向删除习惯尚未逐平台校准；
- `Grid` 的 `Auto` 轨道已支持 min-content 压缩，但尚未实现 CSS 风格的
  “跨越多个轨道的增长上限分配”完整算法；极窄容器在触底后仍由裁剪兜底。

单元格策略仍然是受支持路径。不要为了“统一”删除 `CellGridEngine`、
`cell_metrics_for` 或终端控件对单元格的依赖。

## 9. 验证入口

修改文本管线后至少运行：

```powershell
cargo test -p y901-ui --lib
cargo test -p y901-widgets --lib
cargo test -p y901-widgets --features shaping --lib
cargo test -p y901-backend-win32 --features shaping --lib
cargo check --workspace --all-targets
cargo check --workspace --all-targets --target wasm32-unknown-unknown
cargo test -p y901-shell --test no_c_deps
cargo fmt --all -- --check
```

涉及像素或平台字体时，再补浏览器手工 smoke 与桌面截图对比。测试结果要报告
实际命令与输出，不能用“应该通过”代替。

## 10. Typography T1 契约（opt-in）

T1 在 `y901_ui::typography` 冻结字体选择与行盒身份的最小公共类型：
`FontFamily`、`FontWeight`、`FontStyle`、`FontFallback`、`FontPolicy`、
`TypographyStyle`、`FontMetrics` 与 `FontGeneration`。旧的 `TextStyle`、
`FontConfig`、`LineHeight`、`LineBox` 与 `LaidOutText` 字段保持兼容，CellGrid
路径继续使用原来的“行盒高度 == 行距”语义。

`FontGeneration` 是 `(FontContextIdentity, FontContextRevision)` 的不可变组合，
不是第二个分配器。真实后端从 `FontContext` 覆盖
`TextMetrics::font_generation()`；尚未接入上下文的测试替身继续走
`FontGeneration::legacy(font_revision())`，该编码只在单一后端生命周期内有效，
替换 legacy 后端且 `UiTree` 存活时必须显式清理布局缓存。DPI / 字号 / 文本 /
颜色变化不递增上下文 revision；字体资源集合、fallback policy 或系统字体集合
刷新才递增。

Typography 行盒必须通过显式 opt-in 使用（`LineBoxGeometry::Typography` 或
`TextLayoutCache::layout_shared_typography`）：

- 行盒高度 `H_i = max_ascent_i + max_descent_i + primary_line_gap`；
- 基线偏移 `baseline_offset_i = max_ascent_i`；
- `LineHeight::Normal` 的 advance 为 `H_i`，`Fixed(x)` 为 `x`，
  `Multiple(m)` 为 `m * H_i`；
- `line_advance(i)` 只表示 `next.top - current.top`，末行与越界返回 `None`；
- 最后一行 extent 用 `line_bottom(i) = top + height` 与 `size.h` 表达；
- `Fixed` 小于自然行高时只压缩行距，不改变行盒高度或基线，允许行盒重叠。

caret 始终使用完整 `[top, top + height]`；selection 继续用
`selection_rects()` 的完整行盒语义，绘制阶段应使用
`selection_paint_rects()` 的非重叠几何并集，避免半透明选区在重叠处重复 alpha
混合。重叠行的 hit testing 先找包含 y 的行盒，再按 `|y - baseline|`、行号排序；
不在任何行盒内时按垂直距离、baseline 距离、行号选择最近行。ink bounds 由逐
glyph 的 rasterizer bbox 计算，缺少 bbox 时保守并入行盒；dirty region 同时覆盖
行盒、ink、selection 与新旧 caret，并扩张到设备像素后裁剪到 widget clip。

后端集成接口位于 `y901_render::backend_font`，使用 `#[doc(hidden)] pub`：
`FontContext`、`FontContextIdentity`、`FontContextRevision`、
`FontResourceId`、`ResolvedFaceId`、`ResolvedFont`、`FontLocator`。T1 只冻结
数据与失效身份；完整字体解析、fallback、TTC/OTC 多 face、DirectWrite 自定义
loader 与 D3D11 像素验收属于 T2–T6。`ResolvedFaceId` 的 `face_index` 不与
`GlyphKey::face` 的 fallback 链序号混用。

`ResolvedFont` 必须把同一份 `Arc<[u8]>` 与 `face_index` 同时交给 shaping 和
rasterization；shaping 产生的 glyph id 只能由同一个字体资源、同一个 face 的
rasterizer 解释。仅按 family name 重新查询系统字体不满足该契约。

## 11. T2-A/C-1 字体身份与 face plumbing（内部实现）

本阶段只建立字体资源、face 与缓存身份链路，不包含平台生产 FontLocator、
完整 fallback 或系统字体发现。

### 11.1 FontResourceId 与 FontResourceSnapshot

- `FontResourceSnapshot` 代表一次不可变的已加载字体字节快照，可以包含完整
  TTC/OTC collection。`clone()` 共享同一个 `FontResourceId` 与 `Arc<[u8]>`。
- `FontResourceId` 在 native 上使用进程级 checked atomic 分配器。默认单线程
  wasm 使用线程局部计数器，其身份**不能**跨 Worker 合并，也不声称跨 Worker
  全局唯一：该 ID 只在当前 WASM 执行上下文内有效，不得当作可跨 Worker 传输的
  全局资源 ID。代码保留了 `cfg(target_feature = "atomics")` 的共享 64-bit atomic
  分支，但当前工具链（rustc 1.92.0）即使传入 `-C target-feature=+atomics` 也不
  在 `--print cfg` 暴露该键（只给出 unstable-feature 警告），因此稳定工具链上
  该分支不可达，wasm 始终使用线程局部 `Cell` 分配器；共享内存/多 Worker 场景
  在完成运行时验证前不得宣称身份全局唯一。单线程 `Cell` 算法的 `u64::MAX`
  单次发放与耗尽语义由 host 单元测试覆盖。空间耗尽返回 `ResourceIdExhausted`，
  不回绕。
- 独立 `from_bytes` / `from_shared_bytes` 构建会得到新 ID；相同 `Arc` 指针、
  相同路径或相同 SHA-256 不会自动合并身份。SHA-256 只可用于诊断或稳定排序。
- 资源字节变化或重新加载必须产生新快照/新 ID，旧 `ResolvedFaceId` 不得继续
  指向新资源。

### 11.2 ResolvedFaceId 与 FaceSlot

`ResolvedFaceId` 精确包含：

```text
FontContextIdentity + FontResourceId + collection face_index + VariationKey
```

其中 `face_index` 是 TTC/OTC collection 内的 face 序号，**不是** `GlyphKey::face`
表达的 fallback chain slot。fallback 顺序或注册槽位变化不得改变 collection
face index 的含义。

`FaceSlot` 保存完整资源快照、已验证的 `ResolvedFaceId` 与由同一 bytes + 同一
face index 解析出的 `RawFontMetrics`。构造时验证 face index 存在、字体可解析；
本阶段拒绝非空 `VariationKey`。`rebind` 到 backend 上下文时只替换 context
identity，保留资源快照、face index、bytes 与 metrics。

rustybuzz shaping 与 ttf-parser 的 glyph lookup、advance、metrics 和 rasterization
都显式接收同一个 `face_index`，并共享同一个 `FaceSlot`。不得按 family name 在
另一条路径重新查询系统字体。`FontEngine::shaping_face(slot)` 提供同一份 bytes
与 collection face index；`GlyphKey.face` 仍只表示旧兼容 fallback slot，随后由
引擎内部解析到精确 `ResolvedFaceId`。

### 11.3 FontCatalog 与原子快照

`FontCatalog` 由 `FontCatalogBuilder` 构建，只收录同一 `FontContextIdentity` 的
已验证 `FaceSlot`。内部 `FaceTable` 按完整 `ResolvedFaceId` 排序并提供精确查询；
同一 face 在多个 family/style 条目中复用时只存一份表项。候选选择按以下确定性
顺序：

1. family 匹配等级（精确匹配优先于 ASCII 大小写不敏感匹配）；
2. style 匹配度；
3. weight 距离；
4. 固定 tie-break：较小 weight；
5. collection face index；
6. 字体字节字典序（不依赖加载/枚举顺序）；
7. 字节完全相同时才用 resource ID 作为进程内最终 tie-break。

该顺序不依赖 `HashMap` 或操作系统枚举顺序。

`FontContext` 用一个 `Mutex` 保护不可变 `FontContextSnapshot { revision, policy,
catalog }`。`replace_catalog` 在写锁内验证 context、比较内容并在
`revision.checked_add(1)` 成功后一次发布新 snapshot；内容相同不递增 revision，
溢出或 context 不匹配时旧 catalog/policy/revision 均保持有效。`FontGeneration`
仍由 `(FontContextIdentity, FontContextRevision)` 组成，不引入第二套 generation
分配器。由于 revision 与 catalog 位于同一个不可变 snapshot，读者不可能观察到
新 catalog 配旧 revision（或相反）；并发读者测试用“family 名编码 revision”
验证每次观察到的 catalog 内容与 revision 配对，并验证旧 `Arc` snapshot 在
replacement 后仍有效。

### 11.4 缓存身份

- 新 glyph cache 键使用 `ResolvedFaceId + glyph_id + size + subpixel phase`，
  因此 context、resource 快照、collection face index 或 variation 变化都不会
  误命中旧字形位图。图集仍可由多个 face 共享物理存储，但缓存键与 `GlyphKey.face`
  的旧兼容语义保持分离。
- backend shaped layout cache 键包含文本、最终物理字号、方向、`FontGeneration`，
  以及 `ShapingIdentity`：有序 face-set 指纹（含 face 顺序）、family/weight/style
  请求指纹、variation 指纹。颜色不进入该键。
  Win32/X11 的自研引擎在构造时把 `FontConfig` 的 family 写入请求指纹；
  `FontConfig`/旧 `TextStyle` 目前没有 per-widget weight/style 选择，因此这些
  路径暂时固定为 NORMAL/Normal。per-widget 的 TypographyStyle 请求进入 shaped
  cache 的完整接线属于后续 T2-B/T2-D，不在本阶段宣称已完成。
- `ShapingIdentity` **没有** script/features 占位指纹：当前 shaping 的 script
  由文本内容与基础方向在 run 内推导，二者本身已在 cache key 中；features 固定为
  空列表（`rustybuzz::shape(&face, &[], _)`），不存在调用级 feature 维度。
  未来若加入显式 script/feature 覆盖，必须把对应输入加入 key，而不是只增加
  常量哈希。
- `MyFontEngine` 创建后由 backend 调用 `rebind_font_context` 绑定到 backend 的
  `FontContextIdentity`；DPI/scale 重建引擎保持原 context identity/revision，
  但新资源快照与 face-set 指纹使 shaped/glyph cache 正确 miss。`set_font` 改变
  字体内容时递增 revision（溢出则轮换 context identity）并重绑引擎。
- SoftBackend 与 Win32 D3D 的 `TextMetrics::font_metrics` 在自研引擎上直接返回
  primary `FaceSlot` 的规范度量（含真实 `line_gap` 与 `units_per_em`），因此
  T1 Typography 几何得到完整的 `max_ascent + max_descent + primary_line_gap`；
  legacy DirectWrite 与测试替身没有规范度量时仍保持旧推导（`line_gap = 0`、
  `units_per_em = 0`）。CellGrid/Legacy 几何不读取该 line_gap，行为不变。
- DirectWrite legacy `TextEngine` 不实现新 face 身份方法，继续走默认兼容行为；
  DirectWrite glyph ID 仍不得传入 `MyFontEngine` rasterizer。

### 11.5 当前支持边界

- **已验证**：固定 DejaVu/Noto fixture 的 TTF face 0 路径、显式传入非零 face
  index 时由 rustybuzz/ttf-parser 拒绝非 collection 字体、资源/face/context 缓存
  区分、catalog 事务替换，以及 generation/请求轴/face-set 的 shaped cache miss
  矩阵。catalog 并发读取的 catalog/revision 配对与旧 snapshot 生命周期已有测试；
  SoftBackend 的自研引擎度量已覆盖非零 `line_gap`（内存改写 fixture 的
  `hhea.lineGap`）到 Typography 行盒的端到端路径。Win32/X11 构造路径已写入
  family 请求指纹，但本阶段没有真实窗口运行时验收。
- **未验证**：TTC/OTC collection face index > 0 的真实 fixture 与运行时路径。
  接口已支持显式 `u32` face index，但这不等于已验证多 face 容器。
- **未实现**：平台生产 FontLocator（Windows DirectWrite、Linux fontdb、WASM
  新 JS face-index API）、variation font 实例、完整 deterministic fallback、
  grapheme-cluster fallback 迁移、彩色 emoji 与完整 CJK/Indic/Arabic 支持。
- 旧 `TextStyle`、`FontConfig`、`LineHeight`、`LineBox`、CellGrid 路径与 T1
  Typography 几何契约保持不变；新路径仍为 opt-in。

### 11.6 T2-B1 覆盖判定与缺字诊断

本阶段只修复 coverage / missing-glyph 正确性，不实现完整 fallback resolver。

- **glyph 0 不是覆盖**：直接 cmap 的 `None` 与 `Some(GlyphId(0))` 都不算有效
  覆盖；只有非零 glyph id 才算某个标量有 cmap 映射。glyph 0 仍是合法的
  `.notdef` 光栅化目标，也可进入按 `ResolvedFaceId` 隔离的 glyph cache，
  但不得作为“字体覆盖该字符”的证据。
- **覆盖结论与渲染选择分离**：新引擎返回内部 `ClusterResolution`，其中
  `ClusterCoverage` 明确区分 `FullyCovered`、`PartiallyCovered`、`Missing`，
  以及为后续复杂脚本/序列验证保留的 `SequenceUnsupported`、`ContextUnsafe`。
  后两者当前不会由尚未实现的 resolver 伪造产生。成功覆盖绑定精确
  `ResolvedFaceId`。
- **没有静默 base fallback**：`face_for_cluster` 只在单一 face 完整覆盖所有
  必需标量时返回 `Some`。部分覆盖返回 `None`；新生产路径改用
  `resolve_cluster` 的独立结果。缺字渲染面按确定性规则选择：首先选字体链中
  第一个覆盖基字的 face，否则选主 face；整个 grapheme cluster 仍只用一个 face，
  不拆分组合记号、VS、ZWJ、肤色修饰符或 regional indicator。
- **三种 cluster 语义分开**：UI 规划的 UAX#29 extended grapheme cluster 是用户
  感知边界；rustybuzz 的 shaping cluster 是 shaping 输出关联单元；glyph 的
  cluster offset 是原始文本中的逻辑 UTF-8 byte offset。三者不能互相当作索引。
  GSUB ligature 可以让一个 shaping cluster 跨越多个 grapheme；一个 grapheme
  也可能产生零个、一个或多个 glyph。RTL 只改变 glyph 的视觉输出顺序，不改变
  cluster offset 与源码范围的逻辑顺序。
- **shaping 后 `.notdef` 检测**：新 shaped 布局入口在 rustybuzz 输出后检查每个
  glyph id。对每个 shaping item，先收集并排序去重实际出现的 logical cluster
  offset；每个 offset 的源码范围为 `offset..next_greater_offset`，最后一个
  延伸到该 item 的逻辑结束位置。所有 offset、范围端点与 item 边界必须落在
  已规划 grapheme 边界上，否则整个 shaped 结果 fail closed，不生成猜测性诊断。
  shaping 入口显式固定 rustybuzz buffer 的 `MonotoneGraphemes` cluster level。
  同一 shaping cluster 的多个 glyph 0 聚合为一条诊断；不同 cluster 保持独立
  `byte_range`。没有 glyph 输出但覆盖失败的 grapheme 仍按自身范围产生诊断。
- **结构化诊断**：`MissingGlyphDiagnostic` 包含 byte range、codepoints、脚本、
  RTL 方向、primary face、候选 face、实际 chosen face、原因与 glyph 0 数量。
  其中 `byte_range` 表示完整 shaping cluster 的逻辑源码范围，可能覆盖多个
  grapheme；`codepoints` 从该范围按原文顺序提取；`notdef_count` 只统计该范围
  关联到的 glyph 0。多个 grapheme 只有在属于同一 shaping cluster 时才合并为
  一条跨度诊断，不能根据邻近关系自行合并。
  原因只使用实际可证明的阶段：`MissingCmap`、`GlyphZeroAfterShaping`、
  `NoSingleFaceCoversCluster`；`PartialSequence` 与
  `ComplexScriptContextUnsafe` 为后续阶段保留，当前不据猜测发出。单次 layout
  去重并限制为 64 条；超过上限的唯一诊断计入 `diagnostics_dropped`，不静默
  丢弃。SoftBackend 与 Win32 shaped cache 都保存诊断列表和截断计数，cache hit
  返回同一份结果。跨 frame / FontGeneration 的全局诊断生命周期尚未实现。
- **生产接入**：SoftBackend 与 Win32 D3D 在引擎提供新 Typography context
  identity 时使用 resolution-aware shaping，并把诊断随 shaped cache entry
  保存；legacy `TextEngine` 仍走旧兼容入口，DirectWrite glyph id 不进入
  `MyFontEngine`。`GlyphKey.face` 继续保持 fallback slot 语义，glyph cache
  仍使用完整 `ResolvedFaceId`。
- **已验证**：TTF face 0 fixture 上的 glyph 0 覆盖拒绝、`中 + U+0301` 部分覆盖、
  完整 ZWJ family 序列的 glyph 0 聚合、Latin/阿拉伯语正常路径不误报、
  `👍🏽`/`🇨🇳`/`❤️` 当前 fixture 无 glyph 0、诊断去重/上限和 cache hit
  保留、不同 face 的 glyph 0 不共享 cache identity。真实 rustybuzz 测试证明
  `fi` 与 Arabic lam-alef 可跨多个 grapheme 合并为一个 shaping cluster，
  `fix` 的相邻 cluster 保持独立源码范围；glyph 0 关联测试随后把真实 shaping
  输出改为 glyph 0 验证映射，不声称真实字体对这些序列产生了缺字。
- **未验证 / 未实现**：TTC/OTC face index > 0、UVS/emoji sequence 的
  “单标量 cmap 完整即序列完整”证明、完整 deterministic fallback、shaping 后
  自动重选 face、Arabic/Indic 上下文安全切面、多 face metrics 生产接线。
  `FullyCovered` 只表示当前 face 对 cluster 内所有需要 cmap 的标量都有非零
  直映射；shaping 仍可能产生 glyph 0，此时由独立诊断以
  `GlyphZeroAfterShaping` 报告，不能把 `FullyCovered` 当成序列级行为已验证。
