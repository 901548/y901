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

### Release 体积门禁

上面的 `web/pkg` 是开发/冒烟产物，不能用来判断发布体积。发布口径使用独立脚本，
从仓库根目录执行：

```powershell
pwsh -NoProfile -File scripts/workbench-web-build.ps1
```

脚本会：

- 用 `examples/workbench/Cargo.lock` 选择版本完全匹配的 `wasm-bindgen`；
- 构建 wasm32 **release + `a11y`**；
- 用 `wasm-bindgen` 生成 `web/pkg-release`，并去掉 name/producers 段；
- 按 `docs/evidence/wasm-size-budget.txt` 的 `bundle_budget_workbench` 硬门禁；
- 失败时非零退出，不能被 debug 冒烟的 4.6 MB 产物掩盖。

当前 release 产物约 **1.41 MB**，独立预算 **1,835,008 B**。CI 的
`wasm-shaping-bundle` job 会构建并独立复查该预算；本地发布证据门禁使用
`scripts/gate.ps1 -ReleaseEvidence` 时也会执行同一路径。

发布包的交互验收与体积检查使用同一个 `web/pkg-release`，不会退回 debug 包：

```powershell
pwsh -NoProfile -File scripts/workbench-web-smoke.ps1 -Profile release -SkipBuild
```

该模式加载 `index.html?profile=release`，只读真实 `#y901-a11y` DOM、canvas
像素和 Ctrl+K 键盘路径；它不调用 `y901_tree_probe*` / `y901_debug_*` /
renderer probe，并断言这些 devtools 导出和页面调试桥都不存在。debug 路径仍使用
`web/pkg` 与语义树探针。实测证据见
[workbench release smoke](../../docs/evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。

发布就绪检查中，`gate.ps1 -WebSmoke -ReleaseEvidence` 会先构建该 release 包，
再直接执行上面这条 smoke，并要求 `target/workbench-web-release-smoke.log` 非空
且包含 release / PASS 标记；`check-release-readiness.ps1 -PrePublish` 会为该标记
单列 PASS/FAIL，不接受“没跑”或退回 debug 包。

## 已知限制

- Web 是单窗口降级：浏览器没有桌面式多窗口会话，主窗口会隐藏多窗口按钮；
- 参考应用不包含持久化，关闭全部窗口后数据回到默认任务；
- 日期范围固定为 `2026-01-01` 至 `2030-12-31`，避免引入时间/时区依赖。
