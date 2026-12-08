# Y901 工作台（0.13 M4 参考应用）

这是一个**独立 Cargo 工程**，不加入框架根 workspace。它只依赖公开的
`y901 = { path = "../../crates/y901" }`，演示如何把产品组件组合成真实应用：

- 桌面端用 `create_runtime().run_session` 打开主工作区、检查器、偏好设置三个窗口；
- 主窗口可在运行期新建、关闭、聚焦检查器与偏好设置；
- 主窗口实际组合 `CommandPalette`（Ctrl+K / 按钮）、可编辑 `Table`、
  `ToastQueue`，编辑对话框使用 `FormField` + `TextInput` + `DatePicker`；
- 保存前校验任务名称与日期范围，失败时保留对话框并推送错误通知；
- 检查器只在 `Host::idle` 中读取共享模型，不使用内部通道；
- 偏好窗口的 `Switch` 写入三窗口共享的自动保存布尔值；
- Web 端复用同一套主工作区构建函数，降级为单窗口。

## 本机检查

在仓库根目录执行：

```powershell
cargo test --manifest-path examples/workbench/Cargo.toml
cargo check --manifest-path examples/workbench/Cargo.toml
cargo clippy --manifest-path examples/workbench/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path examples/workbench/Cargo.toml --check
```

## 本机运行

```powershell
cargo run --manifest-path examples/workbench/Cargo.toml
```

快捷键：

- `Ctrl+K`：打开/关闭命令面板
- `Ctrl+N`：新建任务
- `F1`：打开或聚焦检查器
- `F2`：打开或聚焦偏好设置
- `Ctrl+Q`：退出整个窗口会话

## Web 构建

先安装 wasm 目标：

```powershell
rustup target add wasm32-unknown-unknown
```

推荐使用 `wasm-pack`（在 `examples/workbench` 目录执行）：

```powershell
cd examples/workbench
wasm-pack build --target web --out-dir web/pkg --features a11y
python -m http.server 8080 --directory web
```

然后打开 <http://localhost:8080/>。

如果不使用 `wasm-pack`，需要安装与 `wasm-bindgen` 依赖版本匹配的 CLI：

```powershell
cd examples/workbench
cargo build --target wasm32-unknown-unknown --features a11y
wasm-bindgen --target web --out-dir web/pkg `
  target/wasm32-unknown-unknown/debug/y901_workbench.wasm
```

`a11y` 特征会安装隐藏的 ARIA 镜像，浏览器读屏器与
`scripts/workbench-web-smoke.ps1` 的结构断言依赖它；不带该特征时 canvas
仍可正常渲染，但辅助技术读不到 UI 语义。

## 已知限制

- Web 是单窗口降级：浏览器没有桌面式多窗口会话，主窗口会隐藏多窗口按钮；
- 参考应用不包含持久化，关闭全部窗口后数据回到默认任务；
- 日期范围固定为 `2026-01-01` 至 `2030-12-31`，避免引入时间/时区依赖。
