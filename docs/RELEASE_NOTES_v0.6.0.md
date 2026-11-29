# Y901 v0.6.0 发布说明

> 版本：`0.6.0` · 上一版：[`RELEASE_NOTES_v0.5.1.md`](RELEASE_NOTES_v0.5.1.md)（已发布）
>
> **已于 2026-11-29 发布**：12 个 crate 全部上传到 crates.io（`0.6.0`，均未 yank），tag `v0.6.0` 已推送，下游用 registry 上的 `y901 = "0.6.0"` 编译通过。

## 为什么是 0.6.0

一件破坏性变更，没有任何可替代路径：

```text
constructible_struct_adds_field: y901_ui::NodeInfo 增加 pub active_descendant
```

`NodeInfo` 是公开结构体且字段全 `pub`，外部可以字面量构造 —— 加字段必然破坏。
按 0.x 约定升 minor。

## 破坏性

### `NodeInfo` 新增 `active_descendant: Option<String>`

用结构体字面量构造 `NodeInfo` 的代码需要补一个字段（或改用 `..Default::default()`，
不过 `NodeInfo` 没有 `Default`，所以是"必须补字段"）。

## 新能力：读屏器能"跟着念"当前项

`active_descendant` 是 ARIA `aria-activedescendant` 的等价物：**焦点留在容器上，
但键盘移动的是容器内部的项**。虚拟化控件正需要它 —— 焦点在表格/树上，
`←/→/↑/↓` 移动的是"当前单元格 / 当前节点"，读屏器应当跟着念那一个。

接入的三个控件：

| 控件 | 活动后代指向 |
|---|---|
| `Table` | **活动单元格**（行选中 + 活动列，与 `a11y_virtual_children` 合成的 id 同构） |
| `TreeView` | 选中项 |
| `ListView` | 选中行 |

`y901-a11y` 把它翻成 `node.set_active_descendant(id)`，并做**双向校验**：
目标 id 必须在同一棵 `TreeUpdate` 里；查不到就丢弃并打印警告 ——
悬空的 id 会让平台层崩，宁可少一个属性。

### 实施中发现的真问题：一次遍历不够

第一次实现时 `active_descendant` **总被丢弃**（日志：`忽略悬空的 active_descendant=tb#r0c0`）。
原因：`NodeId` 是在遍历时**逐个分配**的，而表格容器指向的是它**后面**才遍历到的单元格 ——
转换容器那一刻，目标 id 还没进表。

改成**两遍**：先 `collect_ids` 前序遍历分配所有已暴露节点的 `NodeId`，
再 `convert` 构造节点（id 全部查表）。这条已写进代码注释与测试（变异验证：
去掉预分配 → 多条 a11y 测试立刻红）。

> 平台侧限制（不假装通过）：`accesskit_windows` 0.35 尚未把 `active_descendant`
> 映射到 UIA，所以 **Windows 上读屏器暂时不会自动跟随**；AT-SPI/macOS 侧支持。
> 真机 UIA dump 会记录这一事实。

## 兼容性检查

- `cargo semver-checks`（对 `v0.5.1`）：**唯一**破坏项就是上面的 `NodeInfo` 加字段，可解释；
- 其余 11 个 crate：`no semver update required`；
- 像素哈希不变（`0xF7455CCE7781A864`）—— 这次没有任何绘制改动。

## 发布步骤

```powershell
cargo login
powershell -NoProfile -File scripts/gate.ps1                  # GATE OK
powershell -NoProfile -File scripts/check-release-readiness.ps1
powershell -NoProfile -File scripts/publish-crates.ps1
git tag -a v0.6.0 -m "Y901 v0.6.0" && git push origin v0.6.0
```