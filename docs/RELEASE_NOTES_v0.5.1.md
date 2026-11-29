# Y901 v0.5.1 发布说明

> 版本：`0.5.1` · 上一版：[`RELEASE_NOTES_v0.5.0.md`](RELEASE_NOTES_v0.5.0.md)（已发布）
>
> **已于 2026-11-29 发布**：12 个 crate 全部上传到 crates.io（`0.5.1`，均未 yank），tag `v0.5.1` 已推送，下游用 registry 上的 `y901 = "0.5.1"` 编译通过。
> 这是一次**补丁版**：`cargo semver-checks` 对 `v0.5.0` 基线跑出
> `no semver update required`（12 个 crate 全部），所有改动都是**新增**或**行为修正**。

## 主题：无障碍（a11y）从"能推树"做到"读屏器真能读"

0.5.0 发布了 UIA/AT-SPI 桥；0.5.1 把"树里的内容对不对"逐项修到位，
并把验收从"需要真人听"降级成"一条命令 + 只剩语音确认"。

### 修复（用户会直接听到/念错的内容）

| # | 症状 | 根因 |
|---|---|---|
| 1 | 复选框/滑杆念成"按钮"、告警念成"分组" | 组件把**主题色槽**（只有 8 个）当语义角色报出去 |
| 2 | 名字念出内部 id（`switch switch-ctl`、`tree my-tree`…） | `label` 里拼了 id；**17 个组件**逐一改成"有 label 用 label，没有就留空" |
| 3 | 按钮被念成"保存，a11y.save" | 命令名塞进了 `value` |
| 4 | 列表、告警**不在树里** | `VerticalList` 漏了 `.exposed(true)`（默认封禁） |
| 5 | 输入框/多行编辑器只有内容没有名字 | 名字与内容混用同一字段（`TextInput` / `TextArea`） |
| 6 | 多行编辑器把两行报成"1 行" | `lines` 用的是软换行后的可视行数，没渲染过时恒为 1 |
| 7 | 窗口本身没名字 | 根节点无名称 |
| 8 | **应用空闲后启动的读屏器读到空树** | 树被上一个客户端取走且不再推送 |

### 新增能力（都在无障碍树里）

- **表格**：可见行 → `Row` → `Cell`，单元格文字可读；容器角色从 `List` 改为 `Table`。
- **树视图**：可见项 → `TreeItem`，带 `level` / `expanded`；容器角色改为 `Tree`。
- **虚拟列表**：可见行 → `ListItem`（`index` + 选中态）。
- **表格当前单元格**：`←/→` 移动活动列，活动格带 `active`，容器报 `state("active_col")` ——
  读屏器终于能说"第 2 行第 2 列"。
- **实时区域联动**：告警/错误态/进度同时保证"有名字 + live 标记"，这是
  `accesskit_windows` 发 `UIA_LiveRegionChanged` 的两个前提。
- `Widget::a11y_virtual_children()` 钩子：虚拟化容器的行/项不再缺席，且**只导出可见范围**
  （10 万行表不会让每次推送变成 O(n)）。

### 工程

- `scripts/dump-a11y-uia.ps1` + `scripts/uia-tree-dump.ps1`：**一条命令**重建示例、启动、
  dump 整个 UIA 树、写证据。读屏器读的就是这棵树，所以"它要念什么"从此可自动核对。
  脚本里记了一个坑：`a11y_demo.exe` 与 `--all-targets` 构建共用产物，
  一次不带 feature 的 `cargo test` 就会把它覆盖成"没有桥"的版本（现象 `DESCENDANTS=0`）。
- **性能护栏换成"工作量"断言**（不测墙钟）：光标移动 100 次 ≤ 200 次 `measure_text`；
  单节点标脏面积 ≤ 该节点 2 倍且 < 半窗。变异验证：退回整窗标脏 → 立即红。

## 已知边界（不假装解决）

- **讲述人/NVDA 的实际播报**：机器已核对"要念的内容"（21 → 34 个 UIA 元素逐项对过），
  但语音引擎念得对不对、重音停顿是否合理仍要真人听。
- **`active_descendant`**：accesskit 有这个属性（ARIA 等价物），但 `accesskit_windows`
  这版没映射到 UIA，且透传需要给公开的 `NodeInfo` 加字段（破坏性）。所以"读屏器自动跟随
  当前单元格"留到 0.6.x。
- **X11 / AT-SPI**：Windows 已逐项验过；Linux 侧仍只有桥接骨架 + 编译期验证。
- **设备丢失恢复路径**：仍无自动化覆盖（需要拔显卡）。

## 发布步骤（维护者执行）

```powershell
cargo login                                                   # 或设 CARGO_REGISTRY_TOKEN
powershell -NoProfile -File scripts/gate.ps1                  # GATE OK
powershell -NoProfile -File scripts/check-release-readiness.ps1
powershell -NoProfile -File scripts/publish-crates.ps1         # 按依赖序发 12 个 crate
git tag -a v0.5.1 -m "Y901 v0.5.1" && git push origin v0.5.1
```