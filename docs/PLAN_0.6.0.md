# Y901 0.6.0 规划（破坏性变更窗口）

> 版本：`0.6.0`（唯一一次刻意的 minor 破坏窗口）
> 上一版：[`RELEASE_NOTES_v0.5.1.md`](RELEASE_NOTES_v0.5.1.md)（已发布）
>
> 为什么需要这一版：0.5.x 期间攒下了几件"**想做但会破坏兼容**"的事。
> 按仓库约定（0.x 破坏性变更升 minor），它们应该**一次性收口**，而不是零敲碎打。

## 破坏性清单

### B1. `NodeInfo` 增加 `active_descendant`（已做）

`NodeInfo` 是公开结构体且字段全 `pub`，外部可以字面量构造 —— 加字段即破坏。
0.5.1 里 `Table` 只能报 `state("active_col")` + 活动格 `state("active")`；
读屏器**无法自动跟随**当前单元格，因为 `accesskit` 的 `active_descendant` 属性
（ARIA `aria-activedescendant` 等价物）需要父节点指向子节点的 id。

- 新增 `NodeInfo.active_descendant: Option<String>`；
- `y901-a11y` 把它翻成 `node.set_active_descendant(id)`；
- `Table` 指向活动格、`TreeView` 指向选中项、`ListView` 指向选中行。

> 实测限制（已记档）：`accesskit_windows` 0.35 **没有**把该属性映射到 UIA，
> 所以 Windows 上暂时读不到；AT-SPI / macOS 侧是支持的。这条要写进发布说明，
> 不能让人以为"Windows 上也能自动跟随"。

### B2. `Options` 改私有字段 + builder（未做，体量大）

`y901_runtime::Options` 有 6 个 `pub` 字段，外部用字面量构造 —— 且**用到 44 处**
（20 个示例 + 20 个测试 + 2 处内部）。好处是"以后加字段不再破坏兼容"，
代价是一次性改 44 个调用点。

暂缓理由：它没有用户可感知收益（纯粹是未来兼容性的保险），而 0.6.0 已经有 B1 这个
真收益的破坏；把 44 处机械改动塞进同一版会稀释注意力。**留到 0.7.0**。

### B3. `Widget::a11y_virtual_children` 之后可能加参数（风险提示）

当前签名 `fn a11y_virtual_children(&self) -> Vec<NodeInfo>` 够用。如果将来需要
"按可见范围裁剪 + 复用缓冲"，会变成 `(&self, out: &mut Vec<NodeInfo>)` ——
那也是一次破坏。0.6.0 不动，先记录。

## 实施顺序

1. `NodeInfo.active_descendant` + a11y 映射 + 三个控件接线 + 测试 + 真机 UIA 复验；
2. 发布说明 `RELEASE_NOTES_v0.6.0.md`；
3. 版本升 `0.6.0`（workspace + 12 crate + lock）；
4. 真机/机器验收照旧：`dump-a11y-uia.ps1`、Linux verify、gate、像素基线。

## 验收标准

- `cargo semver-checks` 对 `v0.5.1` 报的破坏项**只有** `NodeInfo` 加字段这一条（可解释）；
- `a11y_semantics` 断言：`Table` 的根节点 `active_descendant` 指向活动格，
  且那个 id **确实存在于**同一棵 `TreeUpdate` 里（悬空指针会让平台层崩）；
- 真机 UIA dump 记录"Windows 侧该属性未映射"这一事实，不假装通过。