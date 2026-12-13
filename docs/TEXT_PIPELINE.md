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

涉及像素或平台字体时，再补 `scripts/web-smoke.ps1` 与桌面截图回归。测试结果要报告
实际命令与输出，不能用“应该通过”代替。
