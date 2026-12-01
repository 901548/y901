# Y901 0.7.0 规划 —— 公开 API 收口 + 矩阵扫尾

> 上一版：[`RELEASE_NOTES_v0.6.0.md`](RELEASE_NOTES_v0.6.0.md)（2026-11-29 已发布）
> 本版性质：**破坏性 minor**（延续 0.x 约定：破坏性升 minor，见 `README` 与 `check-semver-bump.ps1`）

## 为什么有这一版

0.6.0 用掉了"必须破坏才能做"的那一件（`NodeInfo::active_descendant`）。
0.7.0 收掉的是**同一类问题的另一半**：`Options` / `FontConfig` 这类**公开字段结构体**，
外部用字面量构造 —— 于是**每加一个字段都是一次破坏**。这是个会反复收费的坑，一次收干净。

## B1. `Options` 私有化 + builder（破坏性，主体工作）

现状：

```rust
pub struct Options {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub theme: Option<Theme>,
    pub font: Option<FontConfig>,
    pub fullscreen: bool,
}
```

调用点 **44 处**（20 个示例 + 20 个测试 + 2 处内部 + 2 个后端），两种写法：

- `Options { title, width, height, ..Default::default() }`（示例主流）
- 六个字段全写（后端测试主流）

改造后：

```rust
let options = Options::new("标题", 520, 220);            // 必需的三个
let options = options.fullscreen(true).theme(None);      // 其余链式，可选
```

- 字段改 `pub(crate)` / 私有，只留**只读访问器**（`title()` / `width()` / ...）；
- `Default` 保留（`Options::default()` = 空标题 + 默认尺寸）；
- 迁移 44 处：**纯机械**，用脚本批量改写 + 人工复核 + 全量测试兜底。

**验收**：`cargo semver-checks --baseline-rev v0.6.0` 报的破坏项**只有**
`constructible_struct_adds_field` 这一类（即"字段不再可构造"），没有其它意外。

## B2. `FontConfig` 同样处理（破坏性，与 B1 同批）

`FontConfig { pub family, pub size }` 是同一个坑，只是字段更少。
一并改成 `FontConfig::new(family, size)` + 访问器，避免"改了一半"。

## B3. 矩阵扫尾：把剩余控件纳入三张表（非破坏）

已覆盖：24 个控件（`input_matrix`）、15 个（`geometry_matrix`）、9 类状态（`state_matrix`）。
**未纳入**：

| 控件 | 为什么值得纳入 |
|---|---|
| `Tabs` | 有键盘（`←/→`）但**选中项语义/焦点移动**没验 |
| `ContextMenu` | 弹层菜单：键盘导航、`Escape` 关闭、焦点归还 |
| `Tooltip` | 随动件，但**不该抢焦点/不进气泡外的树** |
| `RichText` | 选区、只读/可编辑、a11y 值 |
| `Overlay` | 模态层：**背景必须不可交互**（键盘陷阱的高发区） |
| `Skeleton` | 占位件：**不该被读屏器念**（`exposed=false`） |

这是"把最后几个控件也放进同一套护栏"，预计**不改变**公开 API。

## B4. 欠账清单（明确不在 0.7.0 做）

| 项 | 为什么推迟 |
|---|---|
| `a11y_virtual_children` 签名可能带缓冲参数 | 需要"按可见范围裁剪 + 复用缓冲"的真实需求出现，现在改只是猜 |
| X11 AT-SPI 真实 Orca 播报 | 需要真实 D-Bus 会话 + 读屏器，**人工项**，机器做不了 |
| Windows `active_descendant` → UIA | 卡在 `accesskit_windows` 0.35 没有映射；等上游 |
| 设备丢失恢复（D3D11 device removed） | 需要能主动制造设备丢失的测试环境 |
| 富文本（同文档多字号） | 会牵动 `TextStyle`/`measure_text` 全部契约，属 0.8+ |

## 实施顺序

1. B1 `Options`（先加 builder + `Default`，再迁移调用点，最后私有化字段）；
2. B2 `FontConfig`（同批提交，避免中间态）；
3. 全量验证：`gate.ps1`、Linux verify（11 步）、`semver-checks`；
4. 写 `RELEASE_NOTES_v0.7.0.md`、升版本到 `0.7.0`；
5. B3 矩阵扫尾（可与发布解耦，先做完再发也合适）。

## 验收标准

- `Options` / `FontConfig` 的字段**不再是 `pub`**，外部只能经 builder 构造、经访问器读取；
- 44 处调用点全部迁移，**行为零变化**（像素哈希 `0xF7455CCE7781A864` 不变）；
- `semver-checks` 对 `v0.6.0` 仅报字段构造性破坏；
- 三张矩阵扩到剩余控件后仍全绿；新增发现的缺口单独立项修复。
## 实施进展（2026-11-29 实做评估）

### 已落地：`Options::new()` + 链式构建器（**非破坏**，0.7.0 的前置铺垫）

`Options::new(title, width, height)` + `.theme(..)` / `.font(..)` / `.fullscreen(true)`
已加入，示例（`y901/examples/hello.rs`、`shell/examples/{hello,counter}.rs`、
`shell/src/app_demo.rs`）已改用 builder。字段**暂时仍是 `pub`**，所以这一步**不破坏任何调用点**，
像素基线不变（`0xF7455CCE7781A864`）。

### 私有化为什么没在同一轮做：实测两次都翻车，值得记档

先做了机器化迁移，两次都失败，原因不同：

1. **按大括号配对切块**：把 `Options {` 当成块首，但 Rust 里 `if let ... { Options { ... } }`
   这类嵌套会让配对错位，结果切掉了半段代码（`unclosed delimiter`，`window.rs:4935`）。
2. **收紧成"字段恰好是那几行"的正则**：全仓 59 处 `Options {`，只有 **8 处**格式规整
   （其余中间有空行、字段顺序不同、或带 `..Default::default()` 的变体）—— 覆盖率太低。

结论：**Rust 源码不适合用行/正则做批量结构改写**。私有化要么
（a）用 `cargo fix`/`syn` 级别的工具，要么（b）**逐文件 + 编译器驱动**迭代。

所以顺序改成：**先发 builder（本步，零风险）→ 再单独一轮做私有化**。
中间态是安全的：老调用点仍可用字面量，新代码用 builder；等私有化那一轮，只需处理
剩下的字面量（编译器会逐条指出来）。
