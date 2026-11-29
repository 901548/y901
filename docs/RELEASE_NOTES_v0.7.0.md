# Y901 v0.7.0 发布说明

> 版本：`0.7.0` · 上一版：[`RELEASE_NOTES_v0.6.0.md`](RELEASE_NOTES_v0.6.0.md)（2026-11-29 已发布）
>
> **状态：已准备好，尚未发布。** 破坏窗口见 [`PLAN_0.7.0.md`](PLAN_0.7.0.md)。

## 为什么是 0.7.0

`0.6.0` 因为 `NodeInfo` 加字段破坏过一次。根因是**公开字段结构体**：
`Options` / `FontConfig` 的字段全是 `pub`，外部用字面量构造 —— 于是**每加一个字段都是一次破坏**。
这一版把它们收成"私有字段 + 构建器 + 只读访问器"，这个坑从此不再反复收费。

## 破坏性

```text
struct_pub_field_missing       y901_runtime::Options / FontConfig 的 pub 字段不再公开
struct_pub_field_now_doc_hidden（同一改动的另一条分类）
```

`cargo semver-checks` 对 `v0.6.0` 只报这两条，都是**同一个改动**（字段私有化），没有其它意外破坏。

### 迁移方式

```rust
// 之前
let options = y901_runtime::Options {
    title: "窗口".to_string(),
    width: 800,
    height: 600,
    theme: None,
    font: Some(y901_runtime::FontConfig { family: "JetBrains Mono".to_string(), size: 20.0 }),
    fullscreen: false,
};

// 之后
let options = y901_runtime::Options::new("窗口", 800, 600)
    .font(Some(y901_runtime::FontConfig::new("JetBrains Mono", 20.0)))
    .fullscreen(false);
```

只想要尺寸、标题用默认：`Options::sized(420, 240)`。
读字段改用访问器：`options.title()` / `width()` / `height()` / `theme_ref()` / `font_ref()` /
`fullscreen_enabled()`；`FontConfig` 用 `family()` / `size()`。

**仓库内 49 处调用点已全部迁移**，行为零变化（像素哈希 `0xF7455CCE7781A864` 不变）。

## 这次迁移是怎么做成的（记档）

前两次尝试都失败并已回滚：

1. **按大括号配对切块**：`if let ... { Options { ... } }` 这类嵌套让配对错位，切掉半段代码；
2. **收紧成正则**：全仓 59 处 `Options {`，只有 8 处格式规整。

成功的是**第三版**：写了一个够用的 Rust 词法扫描（识别字符串 / 字符字面量 / 行块注释，
只在代码区计数大括号），先干跑打印每一处改写，确认 49 处全部可转换、0 处跳过，再 `--apply`。
之后剩下的字段读取点由编译器逐条报出来（`E0616` / `E0451`），逐条改。

教训：**Rust 源码的批量结构改写要靠"认语法"的脚本，不能靠行/正则**；而且必须先在已提交的
干净树上干跑 + 可回滚（`git checkout -- crates`）。

## 兼容性检查

- `cargo semver-checks`（对 `v0.6.0`）：仅上述字段私有化两条（同一改动）；
- 像素哈希不变：本次没有任何绘制改动；
- Linux Xvfb 验收 9 步全过（含 `--features a11y` 的 AT-SPI 编译与 46 个单测）。

## 发布步骤

```powershell
cargo login
powershell -NoProfile -File scripts/gate.ps1
powershell -NoProfile -File scripts/check-release-readiness.ps1
powershell -NoProfile -File scripts/publish-crates.ps1
git tag -a v0.7.0 -m "Y901 v0.7.0" && git push origin v0.7.0
```