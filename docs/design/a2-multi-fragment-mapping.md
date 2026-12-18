# A2: Multi-fragment mapping contract

> 状态：A2 私有 mapping 模型完成，A3 已接入 `text/layout.rs` 的 shaped 布局构造；
> mapping 模块仍为 private；A3 为跨 crate 桥接新增 `#[doc(hidden)]` 的
> layout 函数/类型与 `TextMetrics` 整行 runs 扩展点，它们不属于稳定公共 API，
> 也不从 facade re-export；本轮不接入字体 fallback 或诊断生命周期。
>
> 代码入口：`crates/y901-render/src/text/mapping.rs`（private module）。

## 1. 目标与边界

A2 将 A1/A1H 的单 fragment mapping 扩展为可验证的多 fragment、多 shaping item
映射。它只回答两个问题：

1. 每个输入的 shaping glyph evidence 是否有唯一、可审计的 ownership？
2. 每个 cluster envelope 与全局 grapheme 的关联是否保持精确的 UTF-8 字节区间？

本阶段边界：

- A2 的 mapping 类型仍是 private module；A3 只把该模型接入单行 shaped 布局
  构造，以及 caret、命中与选区对 shaped 结果的消费路径，不接入 font fallback、
  生产诊断生命周期或 IME。
- mapping 类型本身不新增 `pub` / `pub(crate)` API；跨 crate 桥接只暴露
  `#[doc(hidden)]` 的实现入口，不构成稳定公共 API，也不从 facade re-export。
- 不实现 font fallback、face 选择或复杂脚本上下文安全切面。
- 不实现跨行 fragment 聚合、跨行 caret/selection aggregation 或 IME。
- 不重新切分 fragment 或 grapheme；输入片段必须与全局 partition 显式一致。

## 2. 身份与数据模型

| 类型 | 作用域 | 含义 |
|---|---|---|
| `GraphemeId` | 全局文本 | `ValidatedGlobalPartition` 内稳定的 grapheme 身份 |
| `FragmentId` | 一次 mapping 调用 | 调用方提供的 fragment 身份；同一次调用内唯一 |
| `ShapingItemId` | 一次 mapping 调用 | `(FragmentId, item_index)`，唯一标识一个 shaping item |
| `GlyphEvidenceId` | 一次 fragment 调用 | `(FragmentId, glyph_index)`；`glyph_index` 在 fragment 内连续且唯一 |
| `ClusterId` | fragment 局部 | fragment 内按逻辑源码顺序分配的 shaping cluster 身份 |
| `ShapingClusterId` | 一次多 fragment 调用 | `(FragmentId, ClusterId)`；调用内跨 fragment 唯一 |

`ValidatedGlobalPartition` 继续持有与 partition 绑定、按内容比较的全局文本。
`MappingGlyphInput.local_cluster` 始终是相对所属 fragment 起点的逻辑 UTF-8
字节偏移；绝对位置由 `fragment.start + local_cluster` 计算，溢出直接拒绝。

每个 fragment 的输入由 1..n 个 `MappingShapingItemInput` 组成：

- items 必须按源码范围构成 fragment 的精确连续分区，不允许 gap、overlap 或
  越界。
- 每个 item 显式声明 `Ltr` 或 `Rtl` 方向。方向只影响上下文，不用于推断
  glyph 的逻辑锚点。
- `glyph_index` 在整个 fragment 内唯一且连续，因此即使跨 item 也不会丢失或
  重复 ownership。
- 单个 item 的 glyph anchor 必须落在该 item 的范围内；落到 fragment 内其他
  item 属于结构性错误，整个 mapping fail closed。

## 3. 源码区间、Cluster 与 Association

每个 shaping item 独立验证：

1. glyph anchor 必须是合法 UTF-8 字符边界，且位于 fragment 与 item 范围内。
2. 相同逻辑 anchor 的 glyph 合并为一个 `ClusterId`；cluster 内 glyph 按
   `glyph_index` 归一化为视觉顺序，因此 RTL 的视觉 glyph 顺序不会被逻辑
   anchor 排序覆盖。
3. cluster 按逻辑 anchor 升序分配 `ClusterId`，不依赖输入数组是否单调。
4. item 的首个有效 anchor 之前产生 `Unanchored` 前缀；无 glyph 输出产生
   `NoAnchorOutput(NoGlyphOutput)`；全部 anchor 无效产生
   `NoAnchorOutput(AllAnchorsInvalid)`。被拒绝 glyph 仍逐条进入 ownership
   ledger，但绝不进入 cluster 或 grapheme association。
5. cluster envelope 与全局 grapheme 使用半开区间重叠：
   `interval.start < grapheme.end && grapheme.start < interval.end`。
   仅边界接触不产生 association。

fragment 与 shaping item 的边界可以落在全局 grapheme 内部（Bidi visual run
可能合法地切分一个 grapheme）。mapping 不要求 cluster anchor 是全局 grapheme
起点；它要求 anchor 位于所属 fragment/item 内、落在合法 UTF-8 字符边界，并用
半开 cluster envelope 与全局 grapheme 的交集表达共享 association。生产 caret
表仍只使用全局 grapheme 边界和行尾，不能在切分点发明伪 caret。

`SourceIntervalKind::NoAnchorOutput` 在 A2 中按 shaping item 局部成立，因此同一
fragment 可以同时包含无 glyph item 与有效 cluster item；A1 的单一隐式 item
路径仍保持“整个 fragment 一个 NoAnchorOutput”的既有验证语义。

## 4. 三种 Completeness 保持独立

- `SourcePartitionCompleteness`：仅描述全局文本是否被 fragment 的源码区间完整
  连续覆盖。部分覆盖为 `Partial`。`FragmentMapping` 与 `MultiFragmentMapping`
  使用同一全局口径：非空 full text 上只有覆盖 `0..full_text.len()` 的 fragment
  才能为 `Complete`，其余 fragment 即使局部连续也只能为 `Partial`。
- `OwnershipAccountingCompleteness`：只要 mapping 返回 `Ok`，每个输入 glyph
  都恰好有一条 `ValidOwned` 或 `Rejected` 记录，因此为 `Complete`；任何重复、
  缺失、越界或 item 不一致都会直接返回结构性错误。
- `ValidOwnershipAvailability`：是否存在至少一个有效拥有的 cluster。全部
  glyph 被拒绝或没有 glyph 时为 `Unavailable`。
- `GraphemeAssociationCompleteness`：保守描述当前 source evidence。存在任何
  rejected anchor、unanchored/no-anchor interval、文本未覆盖、或任一全局
  grapheme 没有任何 association 时为 `Partial`；没有任何 cluster 时为
  `Unavailable`。局部 `FragmentMapping` 同样受全局文本覆盖约束，不能因局部
  grapheme 已全部关联就在 partial fragment 上报告 `Complete`。

多 fragment 聚合不会简单把两个局部 `Partial` 合并成 `Complete`。只有以下
条件同时成立时才产生全局 `Complete`：

1. 所有 cluster envelope 的并集连续覆盖完整全局文本；
2. 没有 rejected anchor 或非 cluster-envelope interval；
3. 每个全局 grapheme 至少被一个 cluster association 指向。

因此，一个 grapheme 被两个 fragment 切分时，两个 fragment 的局部状态仍可为
`Partial`；当两半都有有效 cluster envelope 且全局文本完整覆盖时，聚合状态才
可以成为 `Complete`。该状态只证明**源码到 glyph evidence 的结构覆盖完整**，
不证明复杂脚本的 shaping 上下文安全，也不证明 fallback 正确。

## 5. RTL 规则

- 逻辑源码顺序始终按 UTF-8 字节范围排序，不按 glyph 视觉索引排序。
- `glyph_index` 保留 shaping 输出的视觉顺序；cluster 内 glyph 按 `glyph_index`
  归一化，保持视觉顺序而不按逻辑 anchor 重排。
- 输入 anchor 顺序可以任意（例如 RTL 下视觉 glyph 的 anchor 递减），cluster
  仍按逻辑 anchor 生成 `ClusterId` 与 source interval。
- 一个 grapheme 可以关联多个 cluster，一个 cluster 也可以关联多个 grapheme；
  不把 shaping cluster 当作 grapheme，也不把 fragment-local `ClusterId`
  当作全局身份。

## 6. 与 A1/A1H 的兼容

`map_fragment` 继续接受原有 `FragmentInput`，内部转换为一个隐式 shaping item，
保留既有 A1/A1H 的 error、ownership、NoAnchorOutput、association 与
completeness 断言。A2 新增的 `map_fragments` 接受显式多 fragment / 多 item
输入，输出：

- 每个 fragment 的 `FragmentMapping`（含 `fragment_id` 与 item 记录）；
- 调用内唯一的 `ShapingClusterId` cluster 列表；
- 聚合后的完整 `GlyphOwnership` 与 rejected anchor 列表；
- 带 `ShapingClusterId` 的多对多 `GraphemeAssociation` 列表；
- 独立的 source / ownership / availability / association 状态。

## 7. A3 生产桥接与边界

A3 把私有 mapping 接到真实 shaped 布局，但不改变其 source identity 规则：

1. `layout.rs` 以完整 `full_text` 重新构造一次 `ValidatedGlobalPartition`。
   Bidi visual run 作为 fragment，脚本/字体面分段作为 shaping item。fragment
   与 item 边界必须是合法 UTF-8 边界；它们可以切分全局 grapheme，但不得切在
   多字节字符内部。
2. rustybuzz 输出固定 `MonotoneGraphemes`。item-local cluster offset 换算为
   fragment-local UTF-8 byte offset 后交给 `map_fragments`，mapping 不重新切分
   文本，也不静默修复 anchor。合法 Bidi split-grapheme 由共享 grapheme
   association 表达，而不是 fail closed。
3. 生产桥接要求全局 source coverage 与 ownership accounting 都为 `Complete`，
   且不得存在 rejected anchor。fragment/item gap、overlap、重复或缺失 glyph
   identity、非法 UTF-8 边界等结构不一致直接返回无 shaped layout，而不是
   猜测性成功。
4. 每个保留 glyph 的 `LaidGlyph.cluster` 来自 ownership ledger 的
   `ValidOwned` 记录；caret 表来自 mapping 的全局 grapheme byte starts 与行尾。
   Bidi 视觉 glyph 顺序与逻辑 UTF-8 anchor 保持分离；被 Bidi run 切开的
   grapheme 不在内部产生 caret。
5. glyph 0 仍拥有有效 anchor/ownership，是可恢复缺字而非结构错误；既有
   structured diagnostics 继续报告它。`NoGlyphOutput` 仍保留完整 source interval。
6. 精确 `ResolvedFaceId` 仍由 `ShapingFace` 与 glyph cache 携带；mapping 尚未
   扩展 face identity，fallback 的 sequence/context 安全与多 face metrics 属于
   后续阶段，不能借 association 状态宣称已完成。

## 8. 已覆盖测试

A2 测试覆盖：

- empty text / empty fragment / empty full-text coverage；
- single fragment 与 A1 契约等价；
- 多 fragment 共享同一全局 grapheme；
- fragment 跨 UTF-8 边界失败、切分 grapheme 时局部/聚合状态；
- 多 shaping item 的精确分区、canonical 顺序与身份；
- item 边界错误、重复 fragment、重叠 fragment；
- 重复/缺失 glyph identity 与错误 item 归属；
- NoAnchorOutput item 与有效 item 共存；
- RTL 视觉 glyph 与逻辑 cluster 分离；
- 一 cluster 多 glyph / 多 grapheme、一 grapheme 多 cluster；
- combining marks、ZWNJ、ligature-like `fi`；
- rejected glyph 不创建 association、全 anchor 无效的 ownership ledger；
- glyph 0 作为 owned evidence 保留（覆盖判定仍由后续层负责）；
- source / ownership / availability / association 状态相互独立。

A3 生产桥接测试另外覆盖：

- 真实 rustybuzz 的组合 grapheme 与 Bidi 多 visual run；
- 真实 Bidi split-grapheme visual runs 共享同一 GraphemeId，且不产生内部 caret；
- entry glyph 的绝对 anchor 与 mapping cluster anchor 一致；
- 真实 `fi` / lam-alef ligature 的精确跨 grapheme 集合；
- caret byte starts 来自全局 grapheme partition；
- 空文本映射、可恢复 glyph 0、invalid anchor 与结构性 fragment 错误 fail closed。
