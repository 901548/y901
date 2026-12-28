# 文本管线（TEXT PIPELINE）

> 版本基线 / Version baseline: `0.16.0`
>
> 本文对应当前源码工作树（`0.16.0` 已发布基线加未提交变更）；未提交实现不属于
> 已发布包承诺，发布状态见 [STATUS.md](STATUS.md)。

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

当前工作树新增的文本/样式相关控件也复用同一契约：`CodeEditor` 委托
`TextArea`（行号、缩进、关闭软换行，同时保留 shaping/IME/选区）；`RichTextEditor`
在 `Block`/`Span` 上做字素安全编辑、鼠标点击/拖拽选区、按 shaped 几何绘制选区
高亮、IME preedit 覆盖层与修订号化 TextStore 受控写回，并支持
`.typography(TypographyStyle)`；
`MarkdownViewer` 解析受限 Markdown 到 `RichText`；`FileExplorer` 复用 `TreeView`；
`LineChart` / `BarChart` 用 `Role::IMAGE` 暴露静态图表并 opt-in Typography；
`CommandPalette` 复用单行编辑与 shaped 过滤结果。各控件的功能边界见
[COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)。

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
  任何行分隔符，直接键入/粘贴与提交文本只保留合法数值字符；其 `Compose` /
  `ComposeSnapshot` 预编辑串也经同一单行归一化并重映射元数据，提交或受控替换时
  再按数值规则过滤（过滤后无有效变化的替换整体拒绝）。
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
   实际填充这些矩形前先裁剪到视口并取非重叠几何并集（TextArea 的线性选区与
   矩形选区一致），避免半透明选区在重叠或相接处重复混合。
4. 命中测试与光标定位必须消费行盒里的 `carets`，而不是重新按“前缀宽度累加”计算。
   比例字形、kerning 与 bidi 都会让后者出错。

5. `TextInput` / `TextArea` / `NumberInput` 的按词移动、双击选词与按词删除
   使用 UAX #29 词段边界（`UnicodeSegmentation::split_word_bounds`）：相邻词段
   保持独立，连续空白/标点/emoji 等非词段合并为分隔段；含字母、数字或下划线
   的 UAX 词段参与跳转，`don't` 与 `29.3` 等由 UAX #29 规则保持完整。`Ctrl+←/→`
   与 `Ctrl+Backspace/Delete` 共用这组边界并跨过紧邻分隔段；所有结果仍落在
   UAX #29 扩展字素簇边界，`e` + 组合重音与 emoji ZWJ 序列不会被拆开。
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
   run；整行不再重新跑 Bidi。`shape_line_runs_outcome` 区分三态：成功、
   后端不支持 runs、以及严格失败。内置真实 Typography 后端（已绑定
   `FontContextIdentity`，即 `TextMetrics::shaping_fail_closed()` 为 `true`）
   在 shaped 布局缺失或只返回空 caret 表时返回 `ShapingFailure` 并 fail
   closed：布局得到空行盒，度量/光标为零值，绘制不落墨且不写成功缓存，绝不
   退回 `shaped_line`、逐 run 度量或逐字符 cell 路径。测试替身、DirectWrite
   legacy 引擎和尚未接入新 Typography 身份的后端保持 `false`，才允许旧
   `shaped_line` → run 顺序的兼容回退（RTL run 从右向左累计 caret）。该兼容
   路径只保证确定性，不提供 kerning/连字。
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

TextArea 的逻辑行含字面 `\t` 时按制表符拆成 tab-free 分段：每个分段共享
同一段 `BidiParagraph` 并独立 shaping，分段按逻辑列从左到右依次落在
`tab_width × cell_w` 的像素制表位上；Caret、命中、选区、软换行与绘制都
消费同一份分段几何，续行的制表位从可视行左缘重新起算。`\t` 本身不进入
shaping 文本或绘制 run；不支持 shaped 契约的旧后端仍保留列感知 cell 回退。

`min_content_width()` 取每条 UAX #14 断行机会之间不可再拆片段的最大 shaped 宽度；
中文等可在字间断行的文本得到单簇宽度，拉丁文得到最长单词宽度。它用于表格列宽与
`min-content` 计算。

`U+00AD SOFT HYPHEN` 在未断行位置始终零宽且不可见；只有同一段落内确实在它之后
换行时才显示 `-`。`wrap`、`ProportionalEngine` 的候选探测与 `LineBox.width`、
`min_content_width`、`TextLabel` / `TextArea` 绘制都按同一语义计入该可见连字符宽度
（占不下时不得断出超宽连字符行）。`U+00AD` 紧邻任一 Unicode 段落分隔符时不产生
可见连字符；仅由 `U+00AD`/空白组成的可选断点不会生成空视觉行。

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

Soft、GPU 共享路径与 Win32 的 shaped 布局缓存使用固定槽位。查找必须扫描
全部槽位并比较完整键（文本、字号、方向、runs、字体 generation 与 shaping
identity），不能只按哈希槽命中；插入同槽碰撞时优先使用空闲槽，不回写覆盖
已有条目。严格 shaping 失败的结果不进入缓存，避免一次临时失败污染后续
成功查询。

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

- 语言相关连字符断词（hyphenation）；基础 `TextAlign::Justify` 已实现，
  但在没有连字符机会时只分配词间/字间空间；
- `TextAlign::Justify` 的词间空白与 CJK 字素间隙分配已覆盖 LTR/RTL/CJK
  与 mixed-bidi 定向测试；mixed-bidi 使用 shaping 的 visual caret stops
  定位每个空白簇的两个视觉边界，避免把 run 边界上同一逻辑偏移的两个 X
  当成一个。逐语言完整排版矩阵与真实字体像素验收仍未穷尽；
- 彩色字形绘制：COLR/CPAL、SVG 层不展开，CBDT/sbix 位图只回退为单色 alpha 剪影；
- 逐语言穷尽的排版校验；
- 双向编辑的剩余平台语义：普通 Left/Right 已按 shaped caret X 做视觉移动，
  Home/End 走视觉端点，一次跨软换行到相邻可视行；`Ctrl+Left/Right` 仍按逻辑
  词边界移动，各操作系统的 RTL 键位映射与双向删除习惯尚未逐平台校准；
- `Grid` 的 `Auto` 轨道已支持 min-content 压缩与跨轨道增长上限分配（见
  [LAYOUT.md](LAYOUT.md)）；极窄容器在触底后仍由裁剪兜底。
- `RichTextEditor` 已接入鼠标左键点击/拖拽与 `Shift` 选区、按 shaped 段落几何
  绘制选区高亮、IME composition/preedit 覆盖层与候选锚点（代码块与无段落文档
  忽略组合事件），状态快照会迁移 preedit/dragging/capture_owned；修订号化的
  TextStore 快照与 `DeleteSurroundingText`/`ReplaceTextRange` 受控写回已限定在
  当前可编辑段落组内，并保留撤销与过滤语义。`Ctrl+←/→` 与
  `Ctrl+Backspace/Delete` 复用 `TextBuffer` 的 UAX #29 词边界并受同一段落组
  限制；平台双击窗口内再次点击选中所在词段，显式 `double_click_window` 优先于
  树级注入值。上下/Home/End 按共享折行/Bidi 视觉几何导航，连续上下保留目标 X，
  软折行与 Bidi run 边界保留插入符亲和；布局未建立时回退逻辑行。preedit 采用
  基础文本样式与单行语义，剪贴板仅纯文本。这些限制不因 `.typography(..)` 可用
  而消失。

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
`TypographyStyle`、`FontLanguage`、`FontMetrics` 与 `FontGeneration`。旧的 `TextStyle`、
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
非空 `VariationKey` 必须匹配该 face 的 `fvar` 轴且值落在 `[min, max]` 内，
未知轴或越界值 fail closed（不 clamp）；实例坐标在构造时绑定，`RawFontMetrics`
由该实例解析。`rebind` 到 backend 上下文时只替换 context identity，保留资源
快照、face index、`VariationKey`、bytes 与 metrics。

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
3. stretch 距离（基于字体的 OpenType `usWidthClass`）；
4. 固定 tie-break：较小 stretch；
5. weight 距离；
6. 固定 tie-break：较小 weight；
7. source 优先级：`ExplicitBytes > AppPrivate > System`；
8. collection face index；
9. 字体字节字典序（不依赖加载/枚举顺序）；
10. 字节完全相同时才用 resource ID 作为进程内最终 tie-break。

该顺序不依赖 `HashMap` 或操作系统枚举顺序。

`FontCatalogBuilder::add_face` 默认把来源记为 `ExplicitBytes`，并直接从
`FaceSlot` 读取 stretch；需要区分系统、应用私有与显式字节时使用
`add_face_with_metadata`。`FontResolver` 先尝试主 family，再按
`FontPolicy::fallback()` 的声明顺序逐个尝试；每个候选字族内部使用上述
确定性排序，返回结果携带实际命中的 family/weight/style/stretch，重复的
`ResolvedFaceId` 在候选列表中只保留首次出现项。

`FontContext` 用一个 `Mutex` 保护不可变 `FontContextSnapshot { revision, policy,
catalog }`。`replace_catalog` 在写锁内验证 context、比较内容并在
`revision.checked_add(1)` 成功后一次发布新 snapshot；内容相同不递增 revision，
溢出或 context 不匹配时旧 catalog/policy/revision 均保持有效。`FontGeneration`
仍由 `(FontContextIdentity, FontContextRevision)` 组成，不引入第二套 generation
分配器。由于 revision 与 catalog 位于同一个不可变 snapshot，读者不可能观察到
新 catalog 配旧 revision（或相反）；并发读者测试用“family 名编码 revision”
验证每次观察到的 catalog 内容与 revision 配对，并验证旧 `Arc` snapshot 在
replacement 后仍有效。`remove_resource` 在同一把锁内完成“计算新 catalog、
检查变化、递增 revision、发布 snapshot”，不会用旧目录覆盖并发更新；
`resolve_font` 只读取一次 `FontContextSnapshot`，保证 catalog 与 policy 来自
同一次提交。

### 11.4 缓存身份

- 新 glyph cache 键使用 `ResolvedFaceId + glyph_id + size + subpixel phase`，
  因此 context、resource 快照、collection face index 或 variation 变化都不会
  误命中旧字形位图。图集仍可由多个 face 共享物理存储，但缓存键与 `GlyphKey.face`
  的旧兼容语义保持分离。
- backend shaped layout cache 键包含文本、最终物理字号、方向、`FontGeneration`，
  以及 `ShapingIdentity`：有序 face-set 指纹（含 face 顺序）、
  family/weight/style/stretch 请求指纹、variation 指纹。runs-aware 条目额外包含
  有序 Bidi run 列表，避免同一文本的纯方向缓存与段落级视觉 run 缓存互相误命中。
  颜色不进入该键。
  Win32/X11 的自研引擎在构造时把 `FontConfig` 的 family 写入请求指纹；
  `FontConfig`/旧 `TextStyle` 仍没有 per-widget weight/style/stretch 选择，因此
  legacy 入口保持 NORMAL/Normal 默认值。per-widget 的 `TypographyStyle`（含
  weight/style/stretch/language）已通过 `TextMetrics`/`RenderCtx` 的 styled hook
  传入 Soft/GPU/Win32 的 `FontSelectionRequest` 并进入统一请求指纹；未 opt-in
  的调用点仍走 legacy 默认值。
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

### 11.5 当前支持边界（T1 / T2-A/C-1 阶段快照）

> 本节记录 T1/T2-A/C-1 阶段的当时边界；后续 P2.2–P2.7 的推进见
> 11.10–11.15。最终口径以 11.15、[STATUS.md](STATUS.md) 与
> [I18N.md](I18N.md) 为准。

- **已验证**：固定 DejaVu/Noto fixture 的 TTF face 0 路径、显式传入非零 face
  index 时由 rustybuzz/ttf-parser 拒绝非 collection 字体、资源/face/context 缓存
  区分、catalog 事务替换与 `remove_resource` 原子删除，以及
  generation/请求轴/face-set 的 shaped cache miss 矩阵。catalog 并发读取的
  catalog/revision 配对与旧 snapshot 生命周期已有测试；stretch 读取、source
  优先级、`FontResolver` 主字族/fallback 顺序、候选去重与命中元数据已有测试；
  SoftBackend 的自研引擎度量已覆盖非零 `line_gap`（内存改写 fixture 的
  `hhea.lineGap`）到 Typography 行盒的端到端路径。Win32/X11 构造路径已写入
  family 请求指纹，但本阶段没有真实窗口运行时验收。
- **阶段未验证（后续已推进）**：本阶段只有 TTF face 0 fixture；TTC face index 1
  已由 11.13 的 `DejaVu-test.ttc` 验证，CFF OTC face 0/1 也已由
  `Y901Cff-test.otc` 验证。平台 locator 发现真实系统 CFF OTC 仍未验收。
- **阶段未实现（后续已推进）**：Windows DirectWrite locator（11.10）、Linux
  fontdb locator（11.11）与 WASM 显式 face-index 注册 API（11.12）均已实现，
  Win32、Linux/X11 与 Wayland 自研引擎生产构造路径也已接入平台 locator
  （11.16、11.19）；private fallback resolver（11.14）已接入 shaped
  Soft/Win32 路径，但真实平台与跨平台设备验收尚未完成；平台 locator 驱动的 variation font 命名实例
  选择已由 11.18 补齐，全量彩色 emoji 与完整 CJK/Indic/Arabic 复杂脚本验收仍
  未完成（显式 bytes 的轴实例化与 Web 显式注册表 variation 已支持并测试）。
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
  以及 `SequenceUnsupported`、`ContextUnsafe`。后两者由 11.14 的 fallback
  resolver 只在具有实际 shaping 探针证据时产生，绝不凭 cmap 映射推断。
  成功覆盖绑定精确 `ResolvedFaceId`。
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
  `source_range`。没有 glyph 输出但覆盖失败的 grapheme 仍按自身范围产生诊断。
- **结构化诊断**：`MissingGlyphDiagnostic` 包含 `SourceRange`、codepoints、脚本、
  `TextDirection`、`FragmentId`、`GlyphEvidenceId` 集合、primary face、候选
  face、实际 selected face、原因与 glyph 0 数量。其中 `source_range` 表示完整
  shaping cluster 的逻辑 UTF-8 源码范围，可能覆盖多个 grapheme；`codepoints`
  从该范围按原文顺序提取；`notdef_count` 只统计该范围关联到的 glyph 0。
  多个 grapheme 只有在属于同一 shaping cluster 时才合并为一条跨度诊断，不能
  根据邻近关系自行合并。
  原因只使用实际可证明的阶段：`MissingCmap`、`GlyphZeroAfterShaping`、
  `NoSingleFaceCoversCluster`；`PartialSequence` 与
  `ComplexScriptContextUnsafe` 仅在解析结果显式给出对应 `ClusterCoverage` 时
  发出，不据猜测推断。A4 新增的 `InvalidFace`、`CorruptFont`、
  `NoGlyphOutput`、`InvalidClusterAnchor`、`MappingStructuralFailure` 见 11.8。
  单次 layout 去重并限制为 64 条，且每条诊断估算 payload 不超过 16 KiB；
  超过数量或 payload 上限的未保留事件计入 `diagnostics_dropped`，不静默丢弃。
  SoftBackend 与 Win32 shaped cache 都保存诊断列表、截断计数与 completeness，
  cache hit 返回同一份结果。跨 frame / FontGeneration 的全局诊断生命周期
  尚未实现。
- **生产接入**：SoftBackend 与 Win32 D3D 在引擎提供新 Typography context
  identity 时使用 resolution-aware shaping，并把诊断随 shaped cache entry
  保存；legacy `TextEngine` 仍走旧兼容入口，DirectWrite glyph id 不进入
  `MyFontEngine`。`GlyphKey.face` 继续保持 fallback slot 语义，glyph cache
  仍使用完整 `ResolvedFaceId`。
- **已验证**：TTF face 0 fixture 上的 glyph 0 覆盖拒绝、`中 + U+0301` 部分覆盖、
  完整 ZWJ family 序列的 glyph 0 聚合、Latin/阿拉伯语正常路径不误报、
  `👍🏽`/`🇨🇳`/`❤️` 当前 fixture 无 glyph 0（其中 `❤️` 因缺 UVS/替换证据由
  11.14 报告 `SequenceUnsupported` / `PartialSequence`）、诊断去重/上限和 cache
  hit 保留、不同 face 的 glyph 0 不共享 cache identity。真实 rustybuzz 测试证明
  `fi` 与 Arabic lam-alef 可跨多个 grapheme 合并为一个 shaping cluster，
  `fix` 的相邻 cluster 保持独立源码范围；glyph 0 关联测试随后把真实 shaping
  输出改为 glyph 0 验证映射，不声称真实字体对这些序列产生了缺字。
- **阶段未验证 / 后续推进**：TTC face 1 与 CFF OTC face 0/1 均已由 11.13
  验证；平台 locator 发现真实系统 CFF OTC 仍未验收；
  UVS/emoji sequence 的“单标量 cmap 完整即序列完整”仍不成立，11.14 的 fallback
  resolver 增加了 cmap format-14 显式 UVS 证据与整簇 sequence shaping 检查，
  但未做全量 emoji 验收；完整跨平台
  deterministic fallback、shaping 后自动重选 face、Arabic/Indic 上下文安全切面
  仍不完整；多 face metrics 已由 11.15 接入 Soft/GPU/Win32，真实平台验收仍有限。
  `FullyCovered` 只表示当前 face 对 cluster 内所有需要 cmap 的标量都有非零
  直映射；shaping 仍可能产生 glyph 0，此时由独立诊断以
  `GlyphZeroAfterShaping` 报告，不能把 `FullyCovered` 当成序列级行为已验证。
- **标量覆盖与 cluster 诊断分层**：`FontEngine::glyph_coverage` /
  `coverage_report` / `missing_chars` 以及 Soft 的 legacy 缺失计数只描述
  **固定字体链上的逐 code point cmap 可用性**，没有文本、run、script、
  language 或 styled request 上下文，不能证明本次 shaped 选面、cluster
  ownership 或序列安全。权威 shaped 证据始终来自同一次布局生成的
  `TextLayoutReport.diagnostics`、`diagnostics_dropped` 与 completeness；
  标量全部 `Present` 且无 missing 计数时，cluster 诊断仍可报告
  `PartialSequence` 或 `ComplexScriptContextUnsafe`。这是预期的分层语义。

### 11.7 A2/A3 多 fragment mapping 与生产桥接（私有基础设施）

`mapping.rs` 在 A1/A1H 单 fragment 证明基础上增加多 fragment / 多 shaping
item 的私有 mapping 模型：`ShapingItemId`、调用内唯一的 `ShapingClusterId`、
精确 item 分区、fragment 非重叠校验、RTL 视觉 glyph 顺序与逻辑 cluster 顺序
分离，以及独立的全局 source / ownership / availability / association 状态。多 fragment
共享同一全局 grapheme 时，只有 cluster envelope 覆盖完整文本且每个 grapheme
都有 association 才会把聚合 association 标为 `Complete`；它仍不证明复杂脚本
上下文安全或 fallback 正确。

A3 已把该模型接入 `text/layout.rs` 的 shaped 布局构造，mapping 仍是 private
module。为跨 crate 桥接只暴露 `#[doc(hidden)]` 的 layout 函数/类型与
`TextMetrics` 扩展点；它们不是稳定公共 API，也不从 facade re-export。默认
shaping 开关与字体选择保持不变：

- Bidi visual run 作为 fragment，脚本/字体面 item 作为 shaping item。真实
  rustybuzz glyph 的 item-local cluster offset 先换算为 fragment-local UTF-8
  byte offset，再交给 `map_fragments`。`TextMetrics::shaped_line_full_with_runs`
  是内置后端的整行桥接入口：Soft、GPU 与 Win32 共享完整文本、Bidi run 与
  shaped cache；它是 `#[doc(hidden)]` 的内部扩展点，不属于稳定公共 API。
  未覆盖该接口的旧后端/测试替身才退回逐 run shaping。
- mapping 消费时重新从完整 `full_text` 构造全局 grapheme partition。fragment
  与 shaping item 边界必须是合法 UTF-8 边界；Bidi visual run 可以合法切进
  全局 grapheme，由半开 cluster envelope 与共享 grapheme association 表达，
  不要求 anchor 是全局 grapheme 起点。source 未完整覆盖、item/fragment 出现
  gap/overlap、ownership 重复或缺失、anchor 越界或落在非 UTF-8 边界时，整行
  shaped 布局 fail closed。
- 每个保留 glyph 的 `LaidGlyph.cluster` 来自 mapping ownership ledger 中
  `ValidOwned` 记录的 cluster anchor，而不是重新按标量猜测。caret 表使用
  mapping 的全局 grapheme byte starts 与行尾，因此 hit testing、selection 与
  caret movement 共享同一套 UTF-8 source identity；被 Bidi run 切开的 grapheme
  不会在内部产生伪 caret。runs-aware shaped cache 额外把输入 run 列表纳入键，
  避免同一文本的纯逻辑方向缓存与段落级 Bidi run 缓存互相污染。
- 结构错误与可恢复缺字分开：rejected anchor 属于结构错误；glyph 0 仍拥有
  有效 anchor/ownership，布局继续成功，并由既有 structured diagnostics 报告
  缺字。`NoGlyphOutput` 仍保留完整 source interval 与 ownership accounting。
- 真实 rustybuzz 测试覆盖组合 grapheme、Bidi 多 visual run、RTL 逻辑 anchor、
  合法 split-grapheme visual run 共享 GraphemeId 且无内部 caret、真实 `fi`
  跨 grapheme 的精确 association、空文本、可恢复 glyph 0、invalid anchor，
  以及结构性 fragment 错误 fail closed。

该桥接不实现跨 frame 的全局诊断生命周期、生产 font fallback、跨行 fragment
聚合或公开 mapping API。设计约束与状态语义见
`docs/design/a2-multi-fragment-mapping.md`。

### 11.8 A4 Diagnostics 与 Missing Glyph 闭环

`text/diagnostics.rs` 把 T2-B1 的 cluster coverage 证据与 A2/A3 的 multi-fragment
mapping 证据统一成有界、确定性、可追踪字体身份的私有诊断记录；类型只作为
`#[doc(hidden)]` 的 renderer/backend 桥接，不构成稳定公共 API，也不从 facade
re-export。诊断只记录本次布局实际观察到的证据，不改变正常布局结果。

- **身份与来源**：诊断记录 `source_range`（规范化的半开 UTF-8 字节范围）、
  原文顺序 codepoints、`script`、`direction`、`fragment_id`、
  `glyph_evidence_ids`、`primary_face`、`candidate_faces`、`selected_face`、
  `reason` 与 `notdef_count`。`FragmentId` 与 mapping 的 fragment 身份共用同一
  类型；`GlyphEvidenceId` 与 ownership ledger 的 fragment 内 glyph 序号同源；
  字体身份全部使用精确 `ResolvedFaceId`。
- **原因分类**：保留 `MissingCmap`、`NoSingleFaceCoversCluster`、
  `PartialSequence`、`ComplexScriptContextUnsafe`、`GlyphZeroAfterShaping`，
  并新增 `InvalidFace`、`CorruptFont`、`NoGlyphOutput`、
  `InvalidClusterAnchor`、`MappingStructuralFailure`。单标量缺 cmap、无法由
  单一 face 承担整簇、序列级未支持、上下文切换不安全、请求 face 无法解析、
  shaper 无法构造 face、覆盖完整但无 glyph 输出、shaper anchor 越界或落错
  item、以及 mapping 结构契约失败互不混淆。
- **去重与有界内存**：诊断身份由 `source_range`、codepoints、script、
  direction、fragment、primary face、selected face 与 reason 共同决定，不使用
  短 hash。相同身份合并 `notdef_count`，并集 `glyph_evidence_ids` 与
  `candidate_faces` 并保持确定性顺序。单次布局最多保留 64 条，单条估算
  payload 上限 16 KiB；超预算的新诊断或合并不会进入缓存并增加
  `diagnostics_dropped`。达到上限后新身份只增加事件计数，已有且未超预算的
  身份仍可去重聚合，不维护无界去重表。`diagnostics_dropped` 的语义是未保留
  的诊断事件数，不是跨布局唯一身份数。
- **完整度**：`ShapedLayoutReport` / `ShapedRunsReport` 发布独立的
  `ownership_completeness` 与 `association_completeness`。resolution 路径从
  mapping 的 ownership accounting 与 grapheme association 状态投影；legacy
  faces-only 路径没有精确 resolution 诊断证据，固定报告 `Unavailable`，不伪造
  `Complete`。legacy 路径不生成新诊断，也不改变旧布局结果。
- **失败处理**：内部 `try_shape_text_with_cluster_choice_and_runs` 返回带诊断
  sink 的失败结果，public `Option` 入口继续保持 fail closed。`face_for` 缺失或
  `resolved_face` 与 coverage 选择不一致记录 `InvalidFace`；rustybuzz 构造
  face 失败记录 `CorruptFont`；mapping 失败区分 `InvalidClusterAnchor`（保留
  fragment/glyph evidence）与 `MappingStructuralFailure`（保留安全源码范围）。
  无效输入范围回退到整段文本的安全范围，不产生越界或非 UTF-8 边界诊断。
  非空的 FullyCovered grapheme 没有 glyph 输出时记录 `NoGlyphOutput`；
  coverage 本身缺失时仍以 coverage 原因为准。
- **缓存与后端**：SoftBackend、GPU 共享路径与 Win32 shaped cache 保存
  `diagnostics`、`diagnostics_dropped`、`ownership_completeness` 与
  `association_completeness`；cache hit 返回同一份证据，不重新 shaping 或丢失
  截断状态。
- **验证覆盖**：测试覆盖全部原因的区分、`NoGlyphOutput`、缺失/不匹配 face、
  corrupt font、overlapping fragment 结构失败、非法 cluster anchor 与精确
  glyph evidence ID、空 rejected list 的覆盖诊断、去重合并与 64 条上限、
  completeness 投影（含 legacy `Unavailable`），以及 Soft/Win32 cache hit
  保留诊断与完整度、单条 payload 预算与 dropped event 计数语义。

该阶段仍不实现公开诊断查询 API、跨 frame / FontGeneration 的全局诊断生命周期、
自动 fallback 重选、诊断面板或 A5 Unicode 验收矩阵。设计记录见
`docs/design/a4-diagnostics.md`。

### 11.9 A5 Unicode Shaping 验收矩阵

`text/layout/acceptance.rs` 与 `y901-widgets/src/text_input/acceptance.rs`
用固定字体 fixture 建立 Unicode shaping 验收矩阵。测试只加载仓库内字体，
不依赖宿主机已安装字体；每个验收用例都直接断言最终 `ShapedLayout` /
`ShapedLayoutBuild` / `TextInput` 结果，并与同一字体数据的 raw rustybuzz
shaping 对照。

- **固定 fixtures**：在既有 DejaVu Sans、DejaVu Sans Mono、Noto Sans SC、
  Noto Emoji 基础上新增 Noto Sans Devanagari、Noto Sans JP、Noto Sans KR、
  Noto Sans TC 与 Noto Emoji Sequences 文本子集。README 记录来源与许可证，
  `SHA256SUMS` 覆盖全部字体 payload（P2.5/P2.6 又加入两 face TTC、六个派生
  诊断子集——四个部分覆盖加两个 cmap-only、CFF OTC、variable font 与 locale
  fixture，总计 19 个 payload），
  fixture 测试校验哈希与 cmap 覆盖。
- **矩阵范围**：Latin（ASCII、Extended Latin、combining mark、fi/fl
  ligature、kerning）、Arabic（RTL、joining、lam-alef、ZWNJ、combining
  mark、mixed direction）、Devanagari（reordering、conjunct、complex
  cluster）、CJK（SC/TC/JP/KR、标点、kinsoku 换行不丢字）、Emoji（variation
  selector、regional indicator、skin tone、ZWJ family、keycap、无序列
  fixture 时的 missing 诊断）、Bidi（LTR/RTL + 数字 + 括号嵌套、visual 与
  logical order）以及 SoftBackend metrics / baseline / Typography geometry
  一致性。
- **共同契约断言**：每个非空用例验证全局 grapheme partition、fragment 精确
  连续覆盖、cluster envelope 连续覆盖、每个 glyph 唯一 owner、`grapheme_ids`
  为半开重叠的精确集合、每个 grapheme 都有 association、laid glyph anchor
  来自 mapping 输出、caret 只落在全局 grapheme 边界，以及与 raw shaping
  一致的 glyph ID、advance、x/y offset 与总宽度。
- **ZWNJ / grapheme 内部 anchor**：rustybuzz 在 `MonotoneGraphemes` 下可为
  ZWNJ 等 default ignorable 输出 grapheme 内部的合法 UTF-8 offset（例如
  `"ب\u{200C}ت"` 的 anchor `2` 位于 grapheme `0..5` 内）。`layout.rs` 的
  `collect_item_diagnostics` 改为接受 shaping item 内的合法 UTF-8 字符边界，
  并用半开 cluster envelope 计算 grapheme association；越界或落在多字节
  字符内部仍 fail closed，不重新切分文本，也不在 grapheme 内部产生 caret。
- **TextInput 交互**：验证 shaped layout byte/x 与后端 caret 表一致、
  `byte_at_x` 只返回真实全局 grapheme 边界、selection span 在 LTR/RTL 与嵌套
  Bidi 下正确处理多个不连续视觉区间，以及 split grapheme 跨 visual run 时
  不产生内部 hit stop，整体选区仍连续。

A5 阶段本身不实现生产 font fallback、自动选面、复杂脚本上下文安全切面、
TTC/OTC runtime 验证或新的公开 mapping API；后续 11.13/11.14/11.16 已补
显式 bytes 的 TTC/OTC 验证、私有 fallback resolver 与平台 locator 接入，
并且 A3 已将私有 mapping 接入单次 shaped layout 构造；但完整生产 fallback/
自动选面与真实系统字体/设备验收仍未完成。完整矩阵、真实数据断言与验证记录见
`docs/design/a5-unicode-acceptance.md`。

### 11.10 P2.2 Windows DirectWrite Font Locator

`y901-backend-win32` 的手写 DirectWrite COM 层新增字体发现/定位封装：
`IDWriteFontCollection`、`IDWriteFontFamily`/`IDWriteFontList`、
`IDWriteFont`、`IDWriteFontFace`、`IDWriteFontFile`、`IDWriteFontFileLoader`、
`IDWriteFontFileStream` 与 `IDWriteLocalizedStrings`。生产路径不依赖
`windows-sys` 的 DirectWrite feature，也没有新增依赖或公开 API。

- **发现与定位**：私有 `DirectWriteFontLocator` 枚举系统字体集合中的
  family、weight、style 与 stretch；family 名优先使用 `en-us` 本地化值，
  缺失时回退到首个非空本地化字符串。DirectWrite 只负责发现和提供字体文件
  字节，实际 face 验证仍由 `ttf_parser` 完成。DirectWrite 为单面字体合成
  的模拟粗体/斜体（`GetSimulations` 非零）会被跳过，不伪装为独立的真实
  face。
- **文件字体与资源身份**：通过 font file reference key + `IDWriteFontFileLoader`
  创建 stream，复制完整文件字节后构造 `FontResourceSnapshot`。生产目录刷新在
  独立暂存缓存中重读每个命中的字体文件；size/last-write-time 只用于同一次构建
  内对同一文件的去重，不能跨刷新据此跳过字节复核。重读字节与旧快照完全一致时
  继续复用同一 `FontResourceSnapshot`/`FontResourceId`，内容变化才产生新快照与
  新 ID。这样同长度且恢复 last-write-time 的替换也会被发现，而真实未变化刷新
  不会制造身份抖动。
- **TTC/OTC face index**：使用 `IDWriteFontFace::GetIndex()` 取得 collection
  face index，并原样写入 `ResolvedFaceId.face_index`。本节编写时还没有 TTC
  fixture；P2.5（11.13）随后加入 `DejaVu-test.ttc` 并验证 face 1，又加入
  `Y901Cff-test.otc` 验证 CFF OTC face 0/1。真实系统 CFF OTC 的 locator 发现
  仍未验收。
- **刷新与系统字体变化**：`refresh` 调用
  `IDWriteFontCollection` 获取时的 `check_for_updates = TRUE` 请求 DirectWrite
  刷新系统字体缓存，先完整构建并验证新 `FontCatalog`，再通过
  `FontContext::replace_catalog` 原子发布；空 catalog、构建失败或上下文拒绝
  发布时旧集合、旧资源缓存与旧 catalog 保持不变。系统字体刷新通过独立暂存
  缓存逐文件复核字节，内容未变化时 revision 不递增。
- **测试与边界**：使用仓库内四个 TTF fixture 验证 family/weight/style/stretch、
  `FontSource::System`、文件资源复用、元数据变化后的重载、元数据相同仍强制
  复核字节、未变化字节保持快照身份、暂存 collection 刷新、catalog 重建幂等性、
  集合替换的原子性及旧 snapshot 生命周期；另有只读的 system collection 刷新
  查询冒烟测试。fixture 测试不依赖宿主机已安装字体，也不把 DirectWrite glyph
  ID 混入纯 Rust shaping/rasterization。
- **生产接线**：`DirectWriteFontLocator` 仍是私有模块，但已接入 Win32 自研引擎
  生产构造路径；目录只加载请求字族与策略回退字族，刷新失败或空结果时保留旧
  catalog 并回退旧的 `resolve_font_face` / `register_platform_fallback_faces`
  面级路径（保留只返路径的兼容 API）。
  完整接线与入口清单见 11.16；完整 deterministic fallback 与复杂脚本上下文安全
  切面见 11.14。

### 11.11 P2.3 Linux Font Locator

`y901-backend-x11` 在 Linux 目标上新增纯 Rust、file-backed 的字体定位器
`font_locator.rs`。Linux 专用依赖为
`fontdb = { version = "0.24", default-features = false, features = ["std", "fs"] }`，
不启用 memmap/fontconfig，不把平台字体发现引入 `y901-ui` 或 `y901-render`；
宿主测试通过 `#[cfg(any(target_os = "linux", test))]` 编译，不改变其他平台。

- **发现契约**：私有 `LinuxFontLocator` 与 Windows DirectWrite locator 对称，
  接受 `DiscoveredFace { path, face_index, family, weight, style }` 列表并构建
  `FontCatalog`。路径会 canonicalize、排序去重，保证相同输入得到确定性顺序。
  每个 face 都经由 `ttf_parser` 与 `FaceSlot::from_resource` 验证，支持 TTC
  非零 `face_index`，坏字体或越界 face 被跳过而不是污染 catalog。
- **资源身份与刷新**：按 `(len, modified, Unix dev/ino/ctime/ctime_nsec)` 文件戳
  复用 `FontResourceSnapshot`，内容/元数据未变时保持 `FontResourceId` 与
  `FontContextRevision` 稳定；文件变化时分配新资源身份，同长度且恢复 mtime
  的替换也会使文件戳失效。`refresh_from_faces` 先完整构建新 catalog，再通过
  `FontContext::replace_catalog` 原子发布；空输入或构建失败返回明确错误并保留
  旧 catalog。成功刷新后只保留新 catalog 仍引用的缓存资源。
- **系统字体枚举**：`#[cfg(target_os = "linux")]` 的 `fontdb` 枚举使用
  `fontdb::Database::load_system_fonts()`，仅接受 `Source::File`，优先
  `en-US` 本地化 family 名，字重/样式映射到 Typography 类型，非法元数据跳过。
  `refresh_system` 可全量刷新，`refresh_system_for_families` 按请求字族与策略
  回退字族过滤并可选复用上次发现结果；生产启动使用 rescan，弹层与缩放复用
  已枚举 face 与文件快照。该模块不访问网络，也不写文件系统。
- **测试与边界**：宿主单元测试覆盖确定性排序/去重、无变化刷新不递增 revision、
  TTC face 1 与无效 face 9/损坏文件拒绝、空刷新 fail-closed、文件变化后新
  resource ID 与未变化复用、移除资源回收、metadata 变化仍复用资源，以及
  同长度且恢复 mtime 的替换会产生新资源身份（定向用例连续 5 次通过）。
  Linux 目标执行了 `cargo check --target x86_64-unknown-linux-gnu --features shaping`
  编译验证；当前环境没有 Linux 运行时，`refresh_system` 的真实系统字体刷新
  仍未做 runtime 验收。
- **生产接线**：`LinuxFontLocator` 仍是私有模块，但已接入 X11 生产软后端的启动
  扫描与弹层/DPI 重建缓存路径；目录只加载请求字族与策略回退字族，刷新失败时
  保留旧 catalog 并回退旧的 `resolve_font_face` /
  `register_platform_fallback_faces` 面级路径（保留只返路径的兼容 API）。
  系统字体热更新通过精确结构化目录/文件签名轮询触发，变化时严格重扫并
  在尺寸、主题、缩放校验后原子替换软后端；真实 Linux 桌面运行验收仍未完成
  （**NOT VERIFIED**）。完整接线语义见 11.16。

### 11.12 P2.4 WASM Font Adapter

WASM 端新增显式字体适配器，只接受调用方提供的字体 bytes：不枚举系统字体、
不访问网络、不依赖浏览器 `FontFace`/CSS 字体匹配，也不引入 URL 下载。

- **注册表契约**：`y901-backend-web/src/font_registry.rs` 提供私有集成类型
  `ExplicitFontRegistry`、`FontRegistrationId`、`FontRole`、
  `FontRegistrationSpec` 与 `FontRegistryError`。注册表绑定
  `FontContextIdentity`，支持 primary/fallback 角色、可选 collection
  `face_index`、可选 OpenType variation，以及 register / replace /
  unregister / clear 生命周期。`register_with_variation`、
  `replace_with_variation`、`set_primary_with_variation` 与
  `add_fallback_with_variation` 保持原有无 variation 入口不变；后者仍使用空
  `VariationKey`。仅 variation 变化时复用 `FontResourceSnapshot`/
  `FontResourceId`，但生成新的 `ResolvedFaceId` 并推进一次 revision。
  相同 bytes 复用同一个 `FontResourceSnapshot` 与 `FontResourceId`；同一资源
  的不同 face 共享资源 ID、用 `ResolvedFaceId.face_index` 区分身份。face 越界
  或字体损坏、非 variable 字体请求 variation、未知轴、越界值或非有限值时，
  整个操作失败且不改变旧状态。
- **原子提交**：`sync_to` 构建新的 `FontCatalog` 与 `MyFontEngine`（无 primary
  时使用占位 `WasmFontEngine`），先校验上下文与引擎绑定，再发布 catalog 和
  引擎。内容未变化时不递增 `FontContextRevision`；实际变化只递增一次。角色
  互换导致 catalog 不变但引擎 fallback 链变化时，会额外推进一次 revision 并
  使 shaped/layout 缓存失效。目标 `SoftBackend` 上下文不一致时 fail closed。
  `SoftBackend::install_font_engine` 是 `#[doc(hidden)]` 的内部入口，负责
  rebind、替换引擎、递增 legacy `font_revision` 并清缓存，不重复递增
  `FontContextRevision`。
- **JS 边界**：`y901-shell/src/wasm_entry.rs` 保留旧导出
  `y901_font_loaded(_for)` 与 `y901_font_fallback_loaded(_for)`，并新增带 face
  index 的旧式入口及显式生命周期导出：
  `y901_font_loaded_with_face(_for)`、
  `y901_font_fallback_loaded_with_face(_for)`、
  `y901_font_register(_for)`、`y901_font_replace(_for)`、
  `y901_font_unregister(_for)`、`y901_font_clear(_for)`。style 编码为
  0=Normal / 1=Italic / 2=Oblique，role 编码为 0=Primary / 1=Fallback；
  字体 revision 变化后清 layout cache、重新布局并整窗失效。variation 专用
  导出 `y901_font_register_with_variation(_for)` 与
  `y901_font_replace_with_variation(_for)` 接收等长的大端 tag 整数数组和
  `f32` 值数组，在 JS 边界拒绝长度不一致、重复 tag、超过 63 轴与非有限值。
- **测试与边界**：`font_registry.rs` 的 14 个宿主测试覆盖 TTC face 0/1 共享
  资源与不同 `face_index`、无效 face 回滚、重复注册 no-op 与单次 revision、
  同字节复用资源与新字节新 ID、角色互换单次失效、注销/清空生命周期、无
  primary 的 fallback 暂存、未知句柄与上下文不匹配 fail-closed、metadata 变化
  复用资源，以及 variable fixture 的 variation identity、HVAR advance、仅轴值
  替换复用资源、DPI 重建保持 variation 与非法轴/越界/非 variable fail-closed。
  WASM 目标执行了 `cargo check --target wasm32-unknown-unknown --all-features`；
  浏览器 runtime 手工验收未执行。

### 11.13 P2.5 TTC/OTC Runtime 验证

新增固定 fixture `DejaVu-test.ttc`：由仓库内 DejaVu Sans 2.37 与
DejaVu Sans Mono 2.37 两份 TTF 使用 fontTools 4.57.0 确定性生成的两 face
TrueType Collection，不改动任一面表的 outline/cmap/metrics/name；来源、
生成方式、许可证与预期场景记录在 `testdata/fonts/README.md`，SHA-256 已加入
`SHA256SUMS`。

- **真实 runtime 矩阵**：测试直接驱动 `FaceSlot`、`MyFontEngine`、
  `SoftBackend` 与 WASM `ExplicitFontRegistry`，覆盖：
  - TTF face 0 与 TTC face 0 的 metrics/glyph 结果一致；
  - TTC 非零 face（face 1）可解析、shape、rasterize，且
    `shaping_face(0).face_index()`、`GlyphKey.face.face_index()` 与
    rasterization 使用同一 collection face index；
  - 越界 face index（2、`u32::MAX`）与损坏 `ttcf` 容器明确拒绝；
  - 同一 TTC 的两个 face 共享 `FontResourceId`，但
    `ResolvedFaceId`（含 `face_index`）与 metrics 不同；
  - glyph cache 键与 rasterization 结果按精确 `ResolvedFaceId` 分离；
  - `push_face_slot`/`ExplicitFontRegistry` 路径保留正确的 face index 与资源
    复用。
- **OTC 边界**：TTC 与 OTC 共用 `ttcf` 容器布局；本仓库最初的 CFF OTC
  fixture 缺口已由 `Y901Cff-test.otc` 解除。该 1.7 KB 两 face collection
  由仓库测试代码显式加载，两个 face 都使用 `CFF ` 轮廓且没有 `glyf` 表。
  `cff_otc_faces_shape_and_rasterize_with_distinct_outlines` 覆盖 face 0/1
  解析、越界 face 拒绝、不同 advance/outline 的 shaping 与 rasterization，
  以及 `GlyphKey`/glyph cache 的精确 `ResolvedFaceId`。这证明显式字节输入的
  CFF OTC runtime 路径；平台 locator 发现真实系统 CFF OTC 仍未验收。字体
  字节始终由 `ttf_parser::Face::parse(data, face_index)` 与 rustybuzz 的显式
  collection face 入口消费。

### 11.14 P2.6 Font Fallback Resolver

`font_engine/fallback.rs` 实现 private fallback itemization；
`MyFontEngine::resolve_cluster_in_text` / `_with_runs` / `_directional`
把完整文本与 Bidi visual runs 纳入解析，不再只看单簇孤立文本。

- **分段规则**：以 extended grapheme cluster 为最小 fallback 单元，绝不拆分
  组合记号、ZWJ family、variation selector、区域指示符、keycap 或肤色序列。
  `FallbackContext` 区分为 `PerGrapheme`、`Joining`（同脚本最大 joining run）与
  `Indic(script)`（同脚本保守连续段）；每个段限制在同一个 Bidi visual run
  内，段的换行/空白/标点会断开上下文。继承类中性簇仅在不跨 visual run、无
  空白分隔且紧邻前一复杂上下文时并入，避免误拼接。
- **确定性与覆盖**：`choose_full_face` 按引擎 face chain 顺序选择第一个
  “cmap 完整覆盖且 sequence shaping 成功”的 face；cmap coverage 与 sequence
  support 分开判定，glyph 0 永远不算覆盖。含 variation selector 的簇先检查
  cmap format-14：簇内每个 variation selector 都必须解析为非零 glyph，且至少
  存在一个显式 UVS 映射（默认 UVS 即使不改变 glyph id 也算显式支持）；缺失时
  再通过比较整簇 shaping 与逐标量独立 shaping 的 glyph ID 序列识别真实替换路径。
  两者都没有证据时（例如 `NotoEmoji-test.ttf` 中缺少 U+2764 + U+FE0F 映射的
  `❤️`），即使单标量 cmap 完整且 glyph id 非零，也标记为
  `SequenceUnsupported`；缺 ZWJ 支持的字体即使 cmap 覆盖全部标量同样标记为
  `SequenceUnsupported`。完整覆盖但切面会破坏 Arabic/Indic 上下文时报告
  `ContextUnsafe`，不中途换 face。
  对复杂脚本先要求字体具有对应 script 的 GSUB/GPOS layout 表，再构造 joined /
  独立输出探针；cmap-only 负例必被拒绝。`text/script.rs` 为全部 joining/Indic
  复杂脚本提供代表种子与 virama 组合，单字符 joining 场景还会构造 self-pair
  上下文探针；没有任何可评估探针时现在 **fail closed**（不再“无探针即接受”），
  因此只有 cmap 或无法证明上下文行为的字体会回退到真正具备 layout 的候选。
  真实系统字体仍需逐字体验收。
- **缓存与失效**：`MyFontEngine` 维护按完整文本、visual runs 与完整 face 身份
  匹配的有界 fallback plan 缓存（容量 8，总 2 MiB，单条 512 KiB）和 sequence
  support 缓存（容量 1024，单条 key ≤ 4 KiB）；超限计划仍返回正确结果但不
  缓存，超限 key 不进入探测缓存；`push_face_slot`/`push_fallback`、上下文
  rebinding 与字体链变化会清空缓存。缓存键不含短 hash 身份，避免碰撞误命中。
  其余 `char → GlyphKey`（4096 项）、字形元数据（16,384 项）、候选 face 链
  （32 条 / 1 MiB / 单条 64 KiB）、script layout（256 条）与 Soft/Win32 shaped
  布局缓存（64 槽 / 4 MiB / 单条 1 MiB，按最近使用淘汰）的容量边界与退化
  行为见
  [PERFORMANCE.md](PERFORMANCE.md#缓存容量边界与退化行为2026-12-27)。
- **生产接线**：`SoftBackend`（GPU 复用）与 Win32 的 shaped 路径分别调用
  `resolve_cluster_in_text_directional` / `resolve_cluster_in_text_with_runs`；
  `line_font_metrics_for_engine` 也用同一解析结果选择实际命中的 face。诊断仍由
  existing `ClusterResolution`/A4 诊断通道输出，glyph 0 与 missing 原因保持不变。
- **fixtures 与测试**：新增 6 个派生 fixture：四个部分覆盖
  `DejaVuSansArabicMeem-test.ttf`、`DejaVuSansArabicRa-test.ttf`、
  `NotoSansDevanagariKa-test.ttf`、`NotoEmojiFamilyNoZwj-test.ttf`，以及两个
  cmap-only 负例 `DejaVuSansArabicMeemCmapOnly-test.ttf`、
  `NotoSansDevanagariKaCmapOnly-test.ttf`，分别验证 Arabic joining 部分覆盖、
  Arab/Indic 上下文安全边界、“cmap 覆盖但序列不支持”和“仅 cmap 无 GSUB/GPOS
  不得被误判为完整支持”；
  `fallback.rs` 与 `engine.rs::fallback_resolver_tests` 覆盖分段、候选顺序、
  缓存失效、runs 上下文、emoji 单元与上下文 `ContextUnsafe`，并通过
  `text/layout/acceptance.rs` 的最终布局验证。
- **宽度与语言轴（当前核心契约）**：`FontStretch`（OpenType `usWidthClass`
  `1..=9`）已贯通 `TypographyStyle`、`FontSelectionRequest`、
  `FontSelectionIdentity` 与 shaped 请求指纹（v3/v4），`FontResolver` 仅从 request
  读取 stretch；它与 family/weight/style/language 一起决定候选顺序与缓存身份，
  不改变 `ResolvedFaceId` 或 glyph bitmap identity。`FontLanguage` 提供受限 ASCII
  标签；`FontPolicy` 保存 exact/parent 语言 fallback，`FontSelectionRequest` 与
  `MyFontEngine::from_font_context_with_request` 将语言用于候选链顺序、
  rustybuzz `Buffer::set_language`、fallback-plan 与 sequence-support 缓存
  身份。`TypographyStyle::with_language`/`with_stretch` 是这些轴在 UI Typography
  contract 中的入口。
  Win32、X11 与 Wayland 生产 `FontPolicy` 已在固定平台回退列表内配置语言级
  fallback 重排（`zh-hans`/`zh-hant`/`zh`/`ja`/`ko`/`ar`/`he`/`hi`/`th`），
  解析顺序为 exact → 语法父级 → 全局 fallback；它不自动推断用户 locale，也
  不是完整 BCP-47/ICU 实现。
  `Y901Locale-test.ttf` 的 `TRK ` `locl` `a -> b` 测试直接断言 neutral 与
  Turkish shaping 的不同 glyph id。
  `TextLabel`、`Button`、`Checkbox`、`RadioGroup`、`TextInput`、`SearchField`、
  `TextArea`、`CodeEditor`、`RichTextEditor`、`MarkdownViewer`、`FileExplorer`、
  `LineChart`、`BarChart`、`Badge`、`ProgressBar`、`Tabs`、`Tooltip`/`TooltipHost`、
  `Alert`、`EmptyState`、`ErrorState`、`StatusBar`、`FormField`、`ComboBox`、
  `MenuBar`、`ContextMenu`、`Menu`、`Dialog`、`NumberInput`、`TreeView`、`Table`、
  `ListView`、`Accordion`、`DatePicker`、`ToastQueue`、`CommandPalette` 与
  `RichText`/`StyledText` 的
  `.typography(TypographyStyle)` 已 opt-in 经 `TextMetrics` / `RenderCtx` 的
  styled hook 把完整 `TypographyStyle`（含 weight/style/stretch/language）传到
  Soft/GPU/Win32 的
  逐调用 shaping 与绘制，targeted 测试断言缓存隔离、精确 locale glyph id 与
  绘制实例。弹出层（`ComboList`、`Calendar`、`Menu` 与 `Tooltip`）继承所属
  控件的 opt-in 样式；`Menu`/`MenuBar` 保持固定行高命中几何，其余控件在 styled
  行高超过主题基线时增高行盒并同步绘制、命中与布局几何。`RichText` 保持跨
  `InlineStyle` span 的独立折行实现，按 span 把显式加粗/斜体/字号覆盖到基础
  `TypographyStyle`，并让段落与代码块使用同一 styled 行高/基线度量；未设置样式
  时 legacy 路径保持不变。`Table` 的表头、单元格、编辑缓冲、预编辑与验证错误
  文字已经接入该模型，行高与表头随 styled 行高增长，命中、布局、光标与绘制
  共用同一几何；`ListView` 也通过 `.typography(TypographyStyle)` opt-in：
  `from_strings` 走 styled 度量/绘制并让行高随 styled 行高增长，自定义 painter
  仍自行使用 `RenderCtx` 的 styled hooks（行几何同样按 styled 行高增长）。
  其余未 opt-in 调用点的自动语言传播、平台真实字体与 X11 真实 styled 运行验收
  仍是后续接线，详见
  [design/p2.6-language-fallback.md](design/p2.6-language-fallback.md)。

### 11.15 P2.7 Multi-face Metrics

多字体混排的几何契约集中在 `font::line_font_metrics_for_engine`，并由
`TextMetrics::line_font_metrics`（`y901-ui` 的内部扩展点，默认退化为
`font_metrics(style)`）暴露给 `ProportionalEngine`。

- **聚合策略**：对一行文本按与 shaping 相同的扩展字素簇解析实际命中的
  render slot，取该行所有实际使用 face 的最大 `ascent` 与最大 `descent`；
  `line_gap` 始终来自主 face，`units_per_em`、`size_px` 也保持主 face 值。
  因此 `natural_line_height = max_ascent + max_descent + primary_line_gap`，
  `baseline = max_ascent`。切面不会导致 line gap 随机变化。
- **兼容边界**：只有当引擎同时提供 face 0 与 face 1 的规范度量时才启用
  聚合；legacy 引擎或测试替身保持旧的单字体/零 line-gap 推导。纯主字体行
  直接保持主 face metrics，不因存在未使用的 fallback 面而抬升行高。
- **接线与测试**：SoftBackend、GPU（委托 Soft）与 Win32 backend 覆盖
  `line_font_metrics`；`ProportionalEngine` 的 Typography 几何使用聚合结果。
  测试覆盖 Latin+CJK 混排行高抬升、`line_gap` 保持主 face、重复布局确定性、
  hhea lineGap 进入行盒、SoftBackend metrics/baseline 与 shaping 一致以及
  legacy 引擎兼容。

### 11.16 P2.2/P2.3 生产字体目录接入

平台 font locator 已接入 Win32 与 Linux/X11 自研引擎的生产构造路径；locator
类型仍保持在后端私有模块中，没有新增公开 API，也没有把平台字体发现引入
`y901-ui` 或 `y901-render`。

- **Win32 生产路径**：`new_font_context()` 使用固定顺序的
  `platform_font_policy()` 创建 `FontContext`；该策略同时包含固定全局回退表内
  的语言级 fallback 重排（11.14），不自动推断 locale。`build_self_font_engine()`
  将请求字族与策略回退字族交给线程局部复用的 `DirectWriteFontLocator`。
  `refresh_selected` 查询最新系统字体集合，只读取命中字族的文件字节，经
  `ttf-parser`/`FaceSlot` 验证后构建 `FontCatalog`，再由
  `FontContext::replace_catalog` 原子发布；随后 `MyFontEngine::from_font_context`
  按 `FontResolver::candidates` 构造主面与回退链。该路径覆盖 shaped D3D、显式
  `Y901_FONT=self`、forced-soft 窗口、原生软/硬弹层与 DPI/scale 引擎重建；
  `Y901_FONT=legacy` 与未启用 `shaping` 的默认 D3D 路径仍使用 DirectWrite
  `TextEngine`。
- **Linux/X11 生产路径**：X11 runtime 持有线程内共享的
  `Rc<RefCell<LinuxFontLocator>>`。主窗口启动时使用 `rescan = true` 调用
  `refresh_system_for_families`，通过 `fontdb` 枚举系统字体；弹层与运行期缩放
  重建以 `rescan = false` 复用已枚举 face 与按文件戳缓存的资源快照；文件戳在
  Unix 上同时包含 `dev/ino/ctime/ctime_nsec`，同长度且恢复 mtime 的替换不会
  复用旧字节或旧 `FontResourceId`。目录只包含
  请求字族与策略回退字族，发布与引擎构造流程与 Win32 对称；目录刷新失败时回退
  既有 `resolve_font_face` / `register_platform_fallback_faces` 面级路径
  （兼容保留只返路径 API）。X11 运行期
  `set_font` 已支持：先校验非空字族与有限正字号，再通过共享当前字体状态重建并
  校验软后端，成功后原子替换并清布局缓存、更新 GPU 字体状态；失败保留旧后端和
  旧字体。`after_frame` 也会消费 `Host::take_font_request` 并强制重排。
- **Linux/Wayland 生产路径（11.19）**：实验性 Wayland 软后端不再绕过
  `FontContext`，而是通过私有 `WaylandFontLocator` / `WaylandFontSystem`
  使用 `fontdb`、catalog、策略回退字族与 `SoftBackend::new_with_font_context`
  构造引擎；family、weight、style、stretch 与 language 选择、平台语言级回退表
  及 shaped cache identity 与 X11 使用同一套机制；文件快照同样以长度、mtime
  与 Unix `dev/ino/ctime/ctime_nsec` 为身份，替换后会重新读取并分配新资源 ID。
  `zwp_text_input_v3`
  `set_content_type` 按焦点控件 role/semantics 保守映射并缓存（敏感→
  `Password`/`SensitiveData`、`NumberInput`→`Number`、多行文本→`Multiline`，
  其余 `Normal`/`None`；当前协议无 `Search` purpose，搜索控件保守回退
  `Normal`/`None`），仅在映射变化或 disable 后重新 enable 时发送。真实
  GNOME/KDE/Weston 运行验收仍为 **NOT VERIFIED**。
- **失败与刷新语义**：刷新失败、空目录或 catalog 构建失败时，旧 catalog、
  revision 与资源缓存保持不变；空目录 fail-closed，不发布半构造 catalog。
  目录内容实际变化时 `replace_catalog` 递增一次 `FontContextRevision`；在使用
  平台目录的 Win32 shaped/forced-soft 路径中，一次 `set_font` 切换只让
  generation 前进一次，不因目录发布与引擎替换重复递增；Win32 的 DPI/scale
  重建通过 `set_font_for_scale` 保持原 context identity/revision。X11 弹层与
  运行期缩放会重建整个 `SoftBackend` 与新的 `FontContext`，但复用 locator
  的发现结果及包含 Unix 文件身份的文件戳快照缓存。目录不可用且无候选时回退
  旧面级路径并把引擎重绑到
  同一 context identity，不返回半绑定 face slot。
- **验证与边界**：Win32 单元测试覆盖选中字族目录过滤、资源复用、元数据相同
  仍强制复核字节、未变化字节保持快照身份、暂存 collection 刷新、空结果回滚、
  `FontResolver` 元数据、`MyFontEngine` 主/回退 face 链与实际光栅化，并在
  forced-soft、DPI 与原生弹层测试中走生产构造路径；X11 locator 单元测试覆盖
  对应目录过滤、回滚与引擎链断言，Linux 专属枚举路径通过
  `x86_64-unknown-linux-gnu` 目标编译检查。Win32 `WM_FONTCHANGE` 去抖/合并、
  有界重试与帧边界替换测试通过；X11/Wayland 新增同长度、恢复 mtime 替换测试
  连续 5 次通过；X11 热刷新与 `set_font`/字体请求测试为 Linux-only，当前
  Windows 宿主只完成跨目标编译，**真实 X11 运行时验收仍为 NOT VERIFIED**。
  Windows 真实设备/Narrator 也未在本轮重验；完整 deterministic
  fallback 的生产 mapping 与跨平台设备验收仍属于后续范围；平台 locator 驱动的 variable font 命名实例选择见
  11.18；CFF OTC 的显式
  bytes/face-index 路径已由固定 fixture 验证，平台 locator 发现真实系统 CFF
  OTC 仍未验收。

### 11.17 P1 严格 shaping 失败闭环

真实 Typography 后端的结构失败不得静默退回 legacy cell 或逐 run 度量。本轮
通过 `shape_line_runs_outcome` 的三态返回把“能力不支持”与“已承诺 shaping
却失败”分开，并让以下生产路径一致 fail closed：

- **布局与度量**：`ProportionalEngine` 返回空行盒、零尺寸和零 caret，不写
  LRU；`min_content_width` 返回 0。Soft/GPU/Win32 的 `measure_text`、
  `caret_x`、`caret_offset` 在复杂文本严格失败时返回安全零值；不触发 shaped
  的纯 ASCII legacy 度量保持不变。
- **绘制与缓存**：Soft/GPU/Win32 的 shaped 绘制在失败或 runs 非法时返回
  `0.0` 且不产生 ink/GPU 实例，不退回 cell 绘制；失败布局不写缓存，同哈希槽
  碰撞保留两个独立条目。
- **编辑控件**：`TextInput` 只保留零位停靠点、零宽和空 runs；`TextArea`
  只保留一条空可视行且 `line_shapes[0] == None`；`RichText` 的测量与折行、
  `Table` 的单元格宽度与编辑光标均不退回 legacy 度量。

验证覆盖三态分类、成功/失败/空 caret、完整 `LaidOutText` 结构、后端零 ink
与零 GPU 实例、缓存碰撞、Soft 测量/光标零值、D3D 失败不缓存、TextInput /
TextArea / RichText / Table 最终结果，以及不触发 shaped 的纯 ASCII 兼容路径。
真实 Windows/X11/Web 设备与 IME 验收不在此单测范围内，仍为 **NOT VERIFIED**。

### 11.18 P2.2/P2.3 平台 locator 命名实例选择

Win32 DirectWrite 与 Linux/X11 locator 现在会把已验证 variable font 的
`fvar` 命名实例展开进 `FontCatalog`，同时保持 `FaceSlot` 作为唯一验证边界。

- **展开与身份**：`FaceSlot::named_instance_slots()` 直接读取同一份已验证资源
  的 `fvar` 表，按记录顺序生成每个命名实例的 `FaceSlot`。所有实例共享原
  `FontResourceSnapshot`/`FontResourceId`、context 与 collection
  `face_index`，仅 `VariationKey`、metrics 与由 `wdth` 派生的宽度类别不同；
  每个实例因此获得独立 `ResolvedFaceId`，不复制字体字节。非 variable 字体
  返回空列表；损坏的 `fvar` 或超限命名实例表 fail closed 返回错误，不产生部分
  实例。展开过程在每次实例化前恢复所有轴默认值，避免跨实例坐标泄漏。
- **目录元数据**：`FontWeight` 由 `wght` 轴就近取整到 `1..=1000`，没有
  `wght` 轴时回退到基础 face 字重；`FontStretch` 由 `wdth` 轴按 OpenType 标准
  九个宽度百分比（50/62.5/75/87.5/100/112.5/125/150/200）就近映射，缺轴时
  保持 OS/2 `usWidthClass`；`FontStyle` 由声明了 `ital`/`slnt` 的实例派生
  （`ital >= 0.5` → Italic，负 `slnt` → Oblique，否则 Normal），未声明样式轴
  时保留平台发现层样式。空 `VariationKey` 默认槽的字重改用 `fvar` `wght`
  默认值校正，避免把平台枚举出的某个命名实例字重误配给默认 face。
- **平台差异处理**：DirectWrite 会把 variable font 的每个命名实例作为独立
  `IDWriteFont` 返回（同一文件与 face index，不同 `GetWeight()`）。Win32
  locator 因此按 `(FontResourceId, face_index)` 缓存展开结果并合并同一默认槽，
  最终得到“一个默认 face + 每个命名实例一项”，不会为 9 个 `IDWriteFont` 对象
  制造 9 个空 variation 假槽。Linux fontdb locator 对每个物理 face 使用相同
  展开逻辑。
- **失败语义与边界**：损坏的可选命名实例表只让该 face 不发布命名实例，已经
  验证的默认 face 仍保留；catalog 构建失败、空目录或发布失败仍保持旧
  catalog/revision 不变。此次没有新增公开 UI API 或依赖，只在既有
  `#[doc(hidden)]` `backend_font` 集成桥上增加仅供后端 locator 使用的命名实例
  展开与轴投影方法。
- **验证与未验证**：固定 `NotoSansVar-test.ttf` 的 renderer 单测覆盖命名
  实例顺序/身份/资源复用、顺序展开无坐标泄漏、静态字体空列表、损坏 `fvar`
  fail-closed、`wght` 取整与越界拒绝、`wdth`/`ital`/`slnt` 映射与 catalog
  按 stretch 选择；Win32 DirectWrite fixture collection 与 X11 locator 测试
  覆盖一个默认 face + 9 个命名实例、Thin/Bold 精确 variation、共享 resource
  与 `MyFontEngine` HVAR advance 差异。真实 Windows 系统 variable font、
  真实 Linux/X11/Wayland 桌面字体、真实 `ital`/`slnt`/`wdth` 命名实例以及平台 runtime
  验收仍未在目标设备上执行（**NOT VERIFIED**）。

### 11.19 P1 Wayland `FontContext` 生产接入

`y901-backend-wayland` 的软渲染启动路径通过私有 `WaylandFontLocator` 与
`WaylandFontSystem`（`src/font.rs`）复用 `fontdb` 目录、`FontPolicy` 回退字族
与 `SoftBackend::new_with_font_context`：

- locator 只读取请求字族与策略回退字族，验证后的 `FaceSlot` 进入 `FontCatalog`；
  catalog 发布失败或扫描结果不可用时保留/回退既有路径，不发布半构造目录。
- engine 使用与 X11/Win32 相同的 `FontContext`、family/weight/style/stretch、
  language 请求与 shaped fallback/cache identity；不再以裸路径引擎绕过 styled
  选面。Wayland 的弹层与 DPI 重建在单元测试中验证 context identity 与选面结果。
- 资源快照按长度、mtime 与 Unix `dev/ino/ctime/ctime_nsec` 识别；同长度且恢复
  mtime 的替换会重读字节并分配新 `FontResourceId`，对应回归测试连续 5 次通过。
- 2026-12-28 在 WSL Ubuntu 22.04 + Xvfb 下实际运行 Wayland 库测试
  （默认 131 passed / 9 ignored、all-features 140 passed / 9 ignored）；真实
  Weston/GNOME/KDE 字体目录、系统字体替换、非 Latin 布局与完整 fallback 仍为
  **NOT VERIFIED**。

### 11.20 IME surrounding-text 受控删除与替换事务

在只读 `TextStoreSnapshot` 基础上新增 `TextStoreDeleteRequest`、
`TextStoreReplaceRequest`、`RawEvent::ImeDelete` / `ImeReplace` 与
`UiEvent::DeleteSurroundingText` / `ReplaceTextRange`：

- `TextStoreCapabilities::delete_surrounding_text` 表达平台能力；
  `TextStoreDeleteRequest::from_wayland`（UTF-8 字节前后量）与 `from_ibus`
  （标量 offset/count）在构造时校验可编辑、折叠选区、能力位、只读窗口、
  checked arithmetic 与 UAX #29 字素边界。
- 请求绑定修订号、平台世代、折叠光标与完整文档长度，不携带正文。运行时在
  分发前过滤过期世代；`TextInput`、`TextArea`、`CommandPalette`、`Table`
  编辑单元格、`RichTextEditor` 与 `NumberInput` 在写回前用 `matches_buffer`
  复核修订号、正文长度、光标、选区与字素边界，失败即 fail closed。
- 成功删除/替换取消活动 preedit、清除候选窗、写回已提交区间并推进修订号；
  `TextInput`/`TextArea`/`NumberInput`/`RichTextEditor` 纳入撤销历史，
  `CommandPalette` 重建过滤并 Relayout，`Table` 编辑单元格仅更新当前缓冲并清除
  错误态。`RichTextEditor` 拒绝代码块、跨可编辑组与陈旧请求；`NumberInput`
  拒绝行分隔符替换，写回前按数值规则过滤候选文本，过滤后无有效变化时整体拒绝；
  `TextInput`/`CommandPalette`/`Table` 同样拒绝换行替换，`TextArea` 拒绝矩形选区。
  瞬时 preedit 不推进修订号，因此组合开始前捕获的快照在组合期间仍能执行已校验
  删除/替换；新的 surrounding-text 查询仍在活动组合态 fail closed。
- Web 普通 hidden `<input>`/`<textarea>` 代理在 `beforeinput` 阶段把
  `deleteContentBackward`/`deleteContentForward`、按词与软换行删除意图映射为
  `TextStoreDeleteRequest`：校验代理类型、完整 DOM 值与有界窗口一致、折叠选区
  与 DOM caret 精确匹配、revision/epoch、UTF-8 与 UAX #29 字素/词边界及窗口
  边缘；任一条件不满足即放行浏览器默认行为，只有构造成功后 `preventDefault()`
  并排入下一帧。浏览器在下一帧前对同一光标状态重复触发 `beforeinput` 时，重复
  请求会被抑制（一次 pre-edit 状态只接受一个事务）；已知取舍是同一帧内连续
  快速删除可能只合并处理一次。
- X11 IBus、实验性 Wayland 与 Web 已发出/接入受控删除事件；Win32 IMM 没有
  surrounding-text API；Win32 TSF 适配层通过 `TsfDocument` 影子缓冲与受控
  `ImeReplace` 写回，不直接修改控件正文。真实 IME 与跨平台验收仍为
  **NOT VERIFIED**。

### 11.21 Win32 TSF `ITextStoreACP` 适配

Win32 在保留 IMM32 回退的同时接入受限 TSF 适配层：

- `crates/y901-backend-win32/src/ime/tsf.rs` 实现 `ITextStoreACP` 与
  `ITfContextOwnerCompositionSink`，管理 UI 线程 STA COM、`ITfThreadMgr` 与按
  `(owner, source)` 建立的 `ITfDocumentMgr` / `ITfContext`；主窗口和原生弹层
  各自持有 source，激活/失焦/销毁时同步 `AssociateFocus`/`SetFocus`。
- `crates/y901-backend-win32/src/ime/tsf_state.rs` 的 `TsfDocument` 是平台无关
  状态机：校验焦点控件的有界 `TextStoreSnapshot`、revision、选区和完整文档
  长度，显式建模读写锁、异步锁升级、组合、在途替换与帧过期；不匹配时 fail
  closed，不猜未观察文本。TSF 写入生成带 revision/epoch/字素边界校验的
  `RawEvent::ImeReplace`，不绕过控件事务直接改缓冲。
- `window.rs` 的 `sync_tsf_for_tree` 在 `after_event`/`after_frame` 同步焦点
  控件的快照、完整 caret rectangle 与 `screen_ext`；树焦点与 OS `GetFocus()`
  不一致时解除 owner 的 TSF 焦点。内部切焦由 `prepare_focus_change` 取消目标与
  非目标来源组合，并在推进 owner 世代后同步新快照。失焦空预编辑只在旧来源仍是
  当前事实源时发出，避免跨来源误清新控件。
- `dispatch_ime_message` 在 `tsf_source_is_owned` 为真时丢弃 IMM 兼容消息，
  防止双重驱动；TSF 会话初始化失败时不改变宿主套间模型，继续走 IMM32。
  `windows`/`windows-core` 保持 `cfg(windows)` 目标依赖，不新增公开 API。
- TSF display attribute 投影与 clause 值模型已有纯投影契约：
  `TsfCompositionMetadata` 把 `TF_ATTR_*`、下划线样式与 `TF_CT_COLORREF` 映射到
  `CompositionAttribute`，按实际插入区间裁剪并经 UTF-16→UTF-8（含代理对边界）
  投影；`TsfDisplayAttribute` 保留 `fBoldLine`/`crLine`，合法系统颜色索引经
  `GetSysColor` 解析为 RGB24，非法索引 fail closed。clause 值模型与裁剪投影
  由单测覆盖，但 TSF COM 读取器不会填充它：TSF 标准预定义属性中没有
  `GUID_PROP_COMPCLAUSE`，且子句边界不能仅由 `GUID_PROP_ATTRIBUTE` 的显示属性
  范围可靠恢复，因此 TSF clause 始终保持为空、不伪造 GUID 或
  区间；IMM32 兼容层仍解析 `GCS_COMPCLAUSE`。`TsfDocument` 把几何变化与
  只读态变化去重为 `OnLayoutChange(TS_LC_CHANGE)` / `OnStatusChange`，并在组合
  属性变化/清空时按受影响 ACP 并集区间发出 `OnAttrsChange`，仅在锁释放后且
  sink mask 含 `TS_AS_ATTR_CHANGE` 时发布。
- COM 侧在同步只读 edit session 内有界读取 `GUID_PROP_ATTRIBUTE`（最多 128 段，
  解析 `VT_EMPTY`/`VT_I4` atom 与 display attribute info，失败/越界/重叠/超限
  fail closed 为空 metadata），`OnUpdateComposition` 会带上真实属性并随组合文本
  替换重新投影。当前限制：clause 仍为空（TSF 标准无 `GUID_PROP_COMPCLAUSE`
  预定义属性，且不能仅由显示属性范围可靠恢复，不伪造该属性）、公共 `CompositionAttribute` 尚无
  下划线粗细/颜色变体（`crLine`/`fBoldLine` 仅在私有 metadata 中建模），
  `FindNextAttrTransition` 按无通用 ACP 属性索引返回“未找到”，通用属性查询返回
  空；`GetFormattedText`/嵌入接口、`GetACPFromPoint` 与 reconversion 未实现
  完整语义。
  真实 Microsoft Pinyin、日/韩/Emoji 输入、候选窗、高 DPI/多显示器与 COM 重入
  时序仍未验收（**NOT VERIFIED**）。`text/mapping.rs` 仍是 shaping 内部私有
  mapping/ownership 校验基础设施，不是生产 fallback 入口，完整生产 fallback 仍
  未完成。

### 11.22 Legacy recovery、行度量与诊断分层契约

- **catalog 失败后的 legacy recovery 必须保留退化语义**：Win32、X11 与
  Wayland 在系统字体目录无可用候选时会回退旧字体路径，再把旧引擎 rebind 到
  backend 的 `FontContextIdentity`。该引擎仍有非零的 `font_context_identity()`，
  用于保证 shaped 失败 fail closed；但 `context_snapshot` 仍为 `None`，
  `styled_font_selection_supported()` 保持 `false`，逐调用 styled 请求返回
  `None`/默认身份，不伪造只包含旧 fallback faces 的权威 catalog。固定 face
  链、shaped 失败不退回 cell、rebind 清缓存与 fallback 覆盖保持不变。
- **行度量包装层不引入错误通道**：非空 shaped 布局或直接 shaped draw 的结构
  失败在 Soft、GPU 与 Win32 上 fail closed，不退回 cell；但 `FontMetrics`
  包装层必须返回可用几何。空文本或非法 runs 在 legacy 路径回退 `Auto`，在
  active styled 路径回退主 face 度量；部分 runs 的 legacy 逐 run 兼容回退保留。
  这些是输入归一化/兼容规则，不是被吞掉的非空 shaping 失败。
- **标量统计与 shaped 诊断互不替代**：`glyph_coverage`、`coverage_report`、
  `missing_chars` 与 legacy scalar missing 计数只反映固定链的逐字符 cmap；
  shaped 完整性以对应布局的 `TextLayoutReport` 为准，并检查
  `diagnostics_dropped`。两类观测可以同时合法地给出不同结论，测试不得要求
  它们互相推导。
