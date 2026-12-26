# 布局指南（LAYOUT）

> 事实基线：crates.io 最新已发布版本为 `0.15.0`；当前工作树是未发布的 `0.16.0` 候选。本文描述当前源码中的布局契约与实现边界；平台状态以
> [PLATFORMS.md](PLATFORMS.md) 为准，文本行盒见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。
> 布局正确性由单元测试与鲁棒性测试覆盖，但不代表完成了真实设备上的像素验收。

布局层位于 `y901-ui`，不依赖任何平台后端或渲染器。它负责把
`Constraints` 解析为每个控件的矩形，并通过 `LayoutCache` 避免重复测量。

## 1. 核心契约

### 1.1 Constraints

`Constraints`（`y901-ui/src/widget.rs`）给出子控件可用的尺寸范围：

| 字段 | 含义 |
|---|---|
| `min` | 下界；布局不会把结果压到比它更小 |
| `max` | 上界；`f32::INFINITY` 表示该方向不设限 |
| `unbounded` | 显式标记哪个方向无界，供滚动容器区分“允许任意高”与普通上界 |

关键规则：

- `measure` 返回的尺寸必须**有限**；`constraints.constrain()` 会把非有限输入兜底为
  0，并把结果夹进 `min..=max`，不把 `INFINITY`/`NaN` 泄漏给父容器。
- `Constraints::tight(size)` 令上下界相等；`Constraints::loose(max)` 的下界为 0。
- `Constraints::unbounded_main(axis, cross)` 只放开主轴上限；返回值仍是有限内容
  尺寸，`constrain()` 不会产生无穷大。
- 滚动容器的子节点在**内容坐标系**中布局，视口平移由渲染与命中阶段处理，
  不通过负坐标重排来伪造滚动。

### 1.2 每次布局最多测量一次

容器必须通过 `LayoutCache::measure` 访问子节点。正式布局中同一节点在同一次
遍历内最多进入一次 `Widget::measure`；命中缓存时整棵子树被切断。

`Widget::measure` / `measure_intrinsic` 返回的尺寸只有在 `arrange` 阶段才转成
`Rect`。`layout_tree` 的入口先把视口作为 `Constraints::tight(viewport)` 测量，
再对根节点调用 `arrange(Rect::from_size(viewport), …)`。

### 1.3 内容尺寸与回填

- 文本换行等“宽度决定高度”的控件通过 `height_for_width` 回填自然高度；
  回填使用 `clamp_axis_content`，不会为了塞进当前槽位而截短内容高度。
- 布局对子项应用 `min`/`max`、margin、gap、padding 与百分比，所有数值保持有限。
- `min > avail` 时 `clamp_axis` 退化为 `avail`，避免子项越出父容器；容器内容
  需要溢出的场景由滚动/裁切层处理。

### 1.4 可见性与布局占位

`Widget::visibility()` 返回 [`Visibility::Hidden`] 时，节点仍然参与父容器的
测量与排布，因此保留原有布局槽位，不会让兄弟节点前移；它的整棵子树也会随
祖先一起隐藏。隐藏状态只影响交互与呈现面：

- 不绘制、不进入命中矩形索引、不参与焦点/Tab 遍历与指针捕获；
- 不接收定向或广播事件（包括 `Tick`、`Resize`、拖放与文件放置），也不作为
  拖放目标；
- 不进入 snapshot、语义查询、无障碍快照与调试查询；隐藏浮层仍保持打开和
  挂载状态，但不会拦截底层输入，直到显式关闭；
- 既有订阅与挂载状态保留，重新显示后可以恢复；
- 可见性翻转必须重建索引并标脏旧、新矩形，避免残影或无法重新出现。

如果某个控件需要彻底不占位，应从父容器移除节点，走正常卸载与状态清理流程；
不要用 `Visibility::Hidden` 模拟布局移除。

## 2. LayoutCache 与失效

`LayoutCache` 位于 `y901-ui/src/layout.rs`，是带脏传播的记忆化缓存，而不是
增量求解器。

### 2.1 缓存身份

每个正式条目由以下字段共同判定 fresh：

- 规范键：`Widget::cache_key()` 存在时使用它，否则使用 `id_key(id)`（FNV-1a）；
  `cache_key()` 必须是 `id_key(self.id())` 的预算缓存，调试构建会断言否则失败；
- `constraints`；
- `layout_version()`；
- `MetricIdentity`：`scale().to_bits()` 与 `TextMetrics::font_generation()`；
- 脏世代 `dirty_serial` 与控制世代 `finish_serial`。

`scale` 用精确位模式比较，任何微小变化都只允许保守 miss。`font_generation`
由 `FontContextIdentity` 与 `FontContextRevision` 组成；旧后端通过默认实现把
`font_revision()` 编码为 legacy generation。

### 2.2 脏传播

- `mark_dirty` / `mark_dirty_key` 把节点及其所有祖先标脏，使下一次 `measure`
  重测该路径；
- 尚未有缓存条目的节点记入 `unseen_dirty`，供 `is_dirty()` 与 `finish_layout`
  使用；
- `finish_layout` 通过世代号一次性消费本轮脏标记，避免每个节点都做集合删除；
- `forget` 在节点卸载/删除时清掉条目、父链与脏记录，防止 id 复用后命中旧实例；
- `clear` / `mark_all_dirty` 清空条目并丢弃未消费脏标记（主题、字体或显式
  backend 替换后的全量失效）。

### 2.3 Intrinsic 查询隔离

`min_content_size` / `max_content_size` / 容器自适应轨道会进行 intrinsic 测量。
这些查询通过 `LayoutCache::with_intrinsic` 进入临时作用域：

- 只读写 `intrinsic_entries`，不覆盖正式条目、父链或脏世代；
- 最外层作用域退出时清空临时表；嵌套查询共享同一张表；
- 正常返回和 panic 都会恢复深度与正式缓存状态；
- 查询不会污染父容器的正式布局结果。

### 2.4 统计与显式失效

- `LayoutCache::stats()` 返回 `LayoutStats`（命中/未命中/跳过等），用于诊断与
  测试；`skipped` 表示整次布局在根节点处跳过。
- 修改控件内部影响尺寸的状态时，控件应递增 `layout_version()` 并请求重排；
  修改树结构或全局度量时由 `UiTree` 调用 `invalidate` / `invalidate_all`。
- 旧后端没有稳定的跨 backend generation；若替换 legacy backend 且 `UiTree`
  仍存活，必须显式清空布局缓存。

## 3. Flex

`Flex` 是默认的一维流式布局，位于 `y901-ui/src/layout.rs`。

### 3.1 容器能力

- `Flex::row` / `Flex::column` / `Flex::new(id, axis)`；
- `padding` 与 `gap` 接收 DIP，按 `TextMetrics::scale()` 缩放；`padding_fixed` /
  `gap_fixed` 是物理像素逃生舱；
- `wrap(true)` 启用多行；
- `direction(LayoutDirection)` 设置逻辑轴方向；`Rtl` 使水平主轴从右向左排列、
  镜像竖向 Flex 的水平交叉轴起点/终点，并让多行纵向 wrap 的列顺序从右向左。
  组件树顺序、测量尺寸与指针/焦点遍历不因方向改变；
- `align(Align)` 控制交叉轴对齐，`justify(Justify)` 控制主轴分布；
- `align(Align::Baseline)` 在水平 Flex 中按子控件首基线对齐；无基线的子控件按
  底边（含下外边距）参与，竖向 Flex 与 `align_content` 中退化为 `Align::Start`。
- `align_content(Align)` 控制多行 wrap 的**行带分布**（`Start`/`Center`/`End`/
  `Stretch`），`align_content_justify(Justify)` 提供 `SpaceBetween`/`SpaceAround`
  的行间剩余空间分配；默认 `Start` 保持历史布局；
- `background` / `radius` / `border` 参与绘制与边框/内边距几何。

### 3.2 FlexItem

每个子项可携带 `FlexItem`：

| 字段 | 语义 |
|---|---|
| `width` / `height` | `Auto`、`Px`（DIP，按 scale 缩放）、`Flex(factor)`、`Percent(p)` |
| `basis` | 主轴基准；非 `Auto` 时优先于主轴 `width`/`height` |
| `shrink` | 主轴收缩权重；默认 `0.0` 保持历史行为 |
| `min_width` / `max_width` / `min_height` / `max_height` | 同 `Dimension` 语义的上下界 |
| `margin` | 逻辑像素外边距，按 DPI 缩放，计入占用空间 |
| `aspect_ratio` | 正有限值生效；仅一轴确定时推导另一轴 |
| `absolute` | `AbsolutePlacement`；脱离 flex 流，相对父内容盒定位/拉伸 |
| `order` | Flex 视觉顺序（`i32`，默认 `0`）；值小者先排，相等时保持树序，绝对定位项不参与 |
| `relative_offset` | `(x, y)` 视觉平移（DIP）；只移动最终子矩形，不参与测量或兄弟 flow |

`Dimension::Flex(factor)` 表示 grow 因子。主轴分配顺序是：解析基准（`basis`、
固定尺寸或内容）→ 溢出时按 `shrink × base` 比例收缩且不低于 min，否则按
grow 因子分配剩余空间；grow 遇到 min/max 时迭代冻结触底/触顶项，把剩余
空间继续分给其他可增长项 → 回填宽度相关高度 → 应用对齐与 margin。
`max < min` 沿用 `clamp_axis` 的上限胜出语义；`justify` 的空闲空间按 clamp
后的最终主轴尺寸计算。百分比基准相对最终内容盒重新计算。

绝对定位项不贡献容器自然尺寸、不参与换行分组，其 `aspect_ratio` 与 margin
也相对父内容盒解析；`basis`/grow/shrink 不生效。`flex_measure` 与
`flex_arrange` 是公开的底层入口，`Stack` 与自定义容器也可以复用 `LayoutCache`。

### 3.3 明确不支持的定位能力

以下行为当前没有实现，文档和控件不得假定存在：

- `relative` 的完整 CSS 语义与 `sticky` 定位；
- CSS 书写模式（`writing-mode` 等）；`LayoutDirection` 只覆盖 Flex 逻辑轴，
  文本内部的 Bidi 与段落方向见 [I18N.md](I18N.md)。

`FlexItem::relative_offset(x, y)` 提供受控的视觉相对偏移：它只平移 Flex/Grid
最终子矩形，不参与测量、兄弟 flow 或轨道分配；默认 `(0, 0)` 与历史布局一致。
它不等同于完整的 CSS `position: relative`，也不会改变命中区域以外的树语义。

多行 `Flex::wrap(true)` 的交叉轴行带分布已经实现，见
`Flex::align_content` 与 `Flex::align_content_justify`；`Start`（默认）保持
加入该能力前的布局结果。

### 3.4 ScrollView

`ScrollView` 默认只启用竖向滚动：内容以视口宽度为上限、竖向无界测量，文字仍可
按可用宽度换行并产生竖向溢出。`.horizontal_scroll(true)` 显式启用水平轴后，
内容改为按自然宽高测量，并同时提供水平/竖向偏移、两条滚动条与裁剪后的视口。

- 正负逻辑像素 `ScrollDelta` 独立更新两个轴；只要任一轴实际移动就消费事件，
  两轴都在对应边界时才放行给父容器做 scroll chaining。
- 普通滚轮与上下键滚动竖向；Shift+滚轮与左右键滚动水平方向。只启用竖向滚动的
  `ScrollView` 会把 Shift+滚轮放行给祖先，避免截断外层水平容器。
- 水平滚动条占据底部 `BAR_WIDTH × scale` 的区域，启用后视口高度相应缩小；两条
  滚动条同时出现时互不重叠。滚动条拖拽按实际滑块行程映射，因此拖到轨道两端
  可以到达精确的 0 与最大偏移。
- `save_state` / `restore_state` 同时保存 `offset_x` 与水平轴启用状态；关闭水平
  滚动会把水平偏移归零。虚拟化窗口 API 仍明确为竖向窗口，不隐式解释为列。

## 4. Grid

`Grid` 位于 `y901-ui/src/grid.rs`，按列/行轨道分配空间。

### 4.1 轨道与流程

- `GridTrack::Fixed(px)`、`Fraction(fr)`、`Auto`、`MinMax { min, max }`；
- 未显式定位的子项按树序从左到右、从上到下进入第一个可用格；
- `place(id, col, row)` 显式定位，`span(id, cols, rows)` 声明自动流项的跨格。
  两者互斥：`place` 成功会清除该 id 之前的 `span`；先 `place` 后 `span` 时
  以 `place` 为准并忽略本次 `span`（只警告一次）；
- 显式定位与自动流共享占用表，冲突在 `place` 时返回 `PlacementError`；
  `span` 只校验 id、非零尺寸与列数上限；
- 删除子项后，其旧 `placements` / `auto_spans` 会在下一次布局时清理，不再
  撑开隐式行或占用格子；`placement_of` / `span_of` 对已删除 id 返回 `None`；
- 行轨道用完后在底部追加隐式 `Auto` 行；列数由构造时的列轨道固定，不生成
  隐式列。显式 `place` 可以把项目定位到声明行之后的隐式行（跨行区间同理），
  自动流会尊重这些占用，且隐式行冲突仍返回 `Overlap`；
- 非法轨道值（NaN、负值、非法 MinMax）在入口收敛，避免产生 NaN 矩形；
- `span` 的列数超过网格列数时返回 `PlacementError::OutOfBounds`；只有内部
  异常跨度记录才会防御性退化为 1×1 并只警告一次；
- 跨格内容计入区间内部 `gap` 时只计算一次；轨道尺寸按单格基线、增长上限
  （`Fixed` 不主动增长、`MinMax` 到 `max`、`Auto`/`Fraction` 无硬上限）分配
  缺额，只有跨度内全部轨道触顶时才均摊超出部分，结果不依赖子项插入顺序。
- `Fraction` 只按权重瓜分有界的剩余空间，不提供 CSS `minmax(auto, 1fr)` 的
  自动 min-content 下限；空间不足时内容允许溢出。需要内容下限时改用 `Auto`
  或 `MinMax`。在无确定可用空间的内在尺寸查询中，`Fraction` 按内容宽度计；
- `min_content_size` / `max_content_size` 使用子项真实 min/max-content 尺寸与
  轨道规则求自然尺寸（含跨格约束与 `MinMax` 夹取）；查询不提交正式
  `measure`/`arrange` 快照，也不会改变后续布局结果；
- `FlexItem::absolute` 的子项脱离网格流：不占格、不撑开 `Auto`/`MinMax`
  轨道，按 `left`/`right`/`top`/`bottom` 相对网格**内容盒**（去掉 padding）
  定位；两侧同时给出且该轴为 `Auto` 时拉伸。绝对定位子项允许溢出容器，
  不做逐格裁剪。
- `gap`、`padding` 与 `Fixed`/`MinMax` 轨道值当前按传入数值直接参与轨道计算，
  不额外乘 `TextMetrics::scale()`；`scale` 用于绝对定位偏移与子项 min/max 高度
  约束。需要 DPI 缩放的调用方应自行按 scale 换算轨道与间距。

跨行/跨列求解与单格路径在 `Grid` 内部统一通过 `LayoutCache` 访问子项，
`child_rects()` 可取得最近一次布局的子矩形；`placement_revision()` 用于诊断
与缓存失效。

### 4.2 当前限制

- 不实现 Grid dense packing 与 `grid-auto-flow: column`（自动流只有行优先、
  `RowDense`/列流均未提供）；
- 不实现完整 CSS Grid 轨道算法与 `minmax(auto, 1fr)` 自动下限；
- 隐式行固定为 `Auto`，不生成隐式列；
- Grid 轨道/间距不做自动 DIP→物理像素换算（见 4.1 的缩放约定）。

## 5. Stack 与 Wrap

### 5.1 Stack

`Stack` 给所有子节点同一个矩形，用于浮层、Dialog 与需要全屏宿主的控件。
有界约束下填满给定矩形；主轴无界时报告内容尺寸（取子项最大值），避免把
无界约束传播成无穷大。

### 5.2 容器换行与文本换行

- `Flex::wrap(true)` 是控件级换行：按可用主轴宽度分行，再在行内分配
  grow/shrink；换行高度取该行子项最大高度，并按最终宽度回填高度相关尺寸。
- 文本换行是 `y901-ui::wrap` 与 `ProportionalEngine` 的职责，基于 UAX #14
  断行机会、UAX #29 字素簇边界与保守 kinsoku 调整；详见
  [TEXT_PIPELINE.md](TEXT_PIPELINE.md) 与 [I18N.md](I18N.md)。

## 6. 坐标、DPI 与度量身份

- 布局矩形和绘制坐标位于当前帧的窗口局部坐标系；视口由 `Size` 传入。
- `Flex` 的 `padding`/`gap`、`FlexItem::margin`、`Dimension::Px` 以及字体尺寸
  按 DIP 语义解析，经 `TextMetrics::scale()` 换算为物理像素；`*_fixed` 变体
  不缩放。`Percent` 基于已解析的物理像素可用空间。
- DPI 变化不需要清空整棵树：`MetricIdentity::scale_bits` 变化会让相关缓存条目
  保守 miss，下一次布局按新 scale 重测。
- 字体变化同理：`font_generation` 变化使布局缓存失效；旧后端的
  `font_revision()` 通过 legacy generation 参与键。
- `UiTree::layout(viewport, metrics)` 在根约束、版本与度量身份都没变且无脏
  标记时以 O(1) 跳过。

## 7. 与文本、主题和控件的关系

- 文本控件通过 `TextLayoutEngine` 与 `TextMetrics` 提供行盒和 shaped 行；
  `line_font_metrics` 的非零 line gap、多 face 聚合会改变行高，因此字体身份
  必须进入布局缓存键。
- `FlexItem::height` 小于文本自然行高时，行盒允许重叠以保持历史几何契约；
  控件必须保证墨迹不越出脏区，文本细节见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。
- 主题切换由运行时调用 `window.set_theme(theme)`，执行 `tree.invalidate_all()`
  并在本帧布局前重排；`MetricIdentity` 包含 `ThemeTokens` 数值字段的精确
  位模式，依赖 `TextMetrics::theme_tokens()` 的控件尺寸会自动重新测量。
- 控件实现 `Widget::cache_key` 时只能返回 `id_key(id)` 的预算缓存；不要构造
  独立键，否则失效与布局会指向不同桶。

## 8. 已知边界

- 布局是“约束测量 + 记忆化缓存”，不是布局动画或增量求解器；大幅结构变化仍会
  触发对应子树的重新测量。
- 不支持完整 `relative`/`sticky` 语义与 CSS 书写模式；Flex 的 `order`、
  `LayoutDirection`、baseline 对齐与多行 `align-content` 已支持，默认值保持
  历史逐像素行为。
- 真实多屏 DPI 切换、超大规模树性能与平台像素验收为 **NOT VERIFIED**；
  详细设备验证边界见 [PLATFORMS.md](PLATFORMS.md)。

## 9. 代码与验证入口

| 主题 | 源码 | 主要测试 |
|---|---|---|
| 缓存、Flex、Stack、intrinsic | `crates/y901-ui/src/layout.rs` | 同文件 `tests` 模块（含 `t1`–`t7` 缓存身份矩阵、wrap/absolute/intrinsic 隔离） |
| Grid | `crates/y901-ui/src/grid.rs` | 同文件 `tests` 模块（轨道、span、隐式行、MinMax） |
| 约束与控件类型 | `crates/y901-ui/src/widget.rs` | `Constraints`、`FlexItem` 单元测试 |
| 文本换行/折行 | `crates/y901-ui/src/{wrap,proportional,text_bidi}.rs` | 同文件测试与 [TEXT_PIPELINE.md](TEXT_PIPELINE.md) |
| 集成与鲁棒性 | `crates/y901/tests/widget_layout_render.rs`、`crates/y901-ui/tests/robustness.rs` | 约束边界与随机输入 |

常用验证命令（使用独立 `CARGO_TARGET_DIR`）：

```powershell
cargo test -p y901-ui --lib
cargo test -p y901-ui --test robustness
cargo test -p y901 --test widget_layout_render
```

相关文档：[ARCHITECTURE.md](ARCHITECTURE.md)、[FRAMEWORK.md](FRAMEWORK.md)、
[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[WINDOW_GUIDE.md](WINDOW_GUIDE.md)、
[TROUBLESHOOTING.md](TROUBLESHOOTING.md)。
