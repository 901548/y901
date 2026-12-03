# 从 0.8 迁移到 0.9：终端扩展与通用 GUI 彻底分离

0.9.0 修正了 Y901 的框架身份：默认 `y901` 是**纯 Rust 通用 GUI 框架**，
终端只是显式可选扩展。除了发布关键词与描述，依赖图和源码边界也一起拆开了。

## 1. crate 名称不变

| 0.8 | 0.9 |
|---|---|
| `y901-extras` | `y901-extras`（继续维护，不新增 crate） |
| `y901_extras::TerminalWidget` | 不变 |
| `y901::extras::TerminalWidget`（默认可见） | `y901::extras` / `y901::terminal`（启用 `terminal` 或 `extras` feature） |

`y901-extras` 是长期维护的可选子系统扩展 crate。0.9.0 没有给它改名，也没有
新建替代 crate；只是把它从 `y901` 的默认依赖中移出。

## 2. 门面 feature

只想写普通 GUI 的代码不需要任何改动，默认就不拉终端/PTY：

```toml
[dependencies]
y901 = "0.9.0"
```

终端应用二选一：

```toml
# A. 继续只依赖门面，开显式 feature（terminal / extras 等价）
[dependencies]
y901 = { version = "0.9.0", features = ["terminal"] }
```

```toml
# B. 直接依赖扩展 crate
[dependencies]
y901 = "0.9.0"
y901-extras = "0.9.0"
```

`cargo tree -p y901 -e normal` 的默认结果中不应出现 `y901-extras`、
`portable-pty`、`crossbeam-channel` 或 `filedescriptor`。

## 3. 终端内核迁移

原先放在 `y901-core` 的终端状态已整体并入 `y901-extras`：

| 0.8 | 0.9 |
|---|---|
| `y901_core::Grid` | `y901_extras::Grid`（也导出为 `y901_extras::grid::Grid`） |
| `y901_core::Cell` / `CellKind` | `y901_extras::Cell` / `CellKind` |
| `y901_core::CellStyle` / `ColorSpec` | `y901_extras::CellStyle` / `ColorSpec` |
| `y901_core::STYLE_DEFAULT` | `y901_extras::STYLE_DEFAULT` |

`y901-core` 现在只保留：

- `interval::IntervalSet`：布局和失效区域使用的通用区间集合；
- `text::char_width`（根 re-export 为 `y901_core::char_width`）：通用 Unicode
  显示宽度规则。

渲染层此前依赖的 `y901_core::Grid::width_of_char` 改为
`y901_core::char_width`。终端扩展内部仍可通过
`y901_extras::Grid::width_of_char` 使用同一规则。

## 4. Web / wasm32

默认门面与 `terminal` feature 都能构建 `wasm32-unknown-unknown`。浏览器中
`TerminalWidget` 的 Grid / VT / 选区 / 渲染可用，但：

- `attach_shell` 返回明确错误（浏览器不能创建本地进程）；
- `has_shell` 为 `false`；
- `pump` 为 `false`；
- `write` 是空操作。

需要注入 VT 字节时继续使用 `feed_vt_for_test`。

## 5. 发布元数据

`y901` 不再使用 `terminal` 关键词或 `command-line-utilities` category。
终端关键词只允许出现在显式的 `y901-extras` 扩展包上。仓库结构测试
`crates/y901/src/lib.rs::default_facade_is_not_a_terminal_framework` 会阻止
PTY 默认依赖或终端关键词回流到门面。
