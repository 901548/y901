# 参与贡献

Y901 是 0.x 阶段的纯 Rust、零 C 依赖通用 GUI 框架。大改动请先开 issue 说明动机、
影响面和平台范围。

## 开发环境

- Rust `1.92`，由 `rust-toolchain.toml` 固定。
- Windows 是参考平台；Linux/X11 和 wasm32 也必须保持可编译。
- 提交前运行：

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test -p y901-shell --test no_c_deps
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
```

发布相关改动额外运行：

```powershell
pwsh -NoProfile -File scripts/check-packaging.ps1
```

## 硬约束

- 不引入 C 源码或 `-sys` 绑定；字体、整形、断行和双向文本必须保持纯 Rust。
- 不删除 `CellGridEngine` 兼容路径；比例排版是新增策略，不是重写理由。
- 新增 path 依赖必须同时写 `version`，否则 `cargo publish` 会失败。
- 公开文档入口保持英文，设计文档可使用中文。
- 不在 `main` 提交测试日志、截图、设备证据或一次性验收脚本。

## 目录

```text
crates/y901              单一入口与 prelude
crates/y901-*            实现 crate
crates/y901-shell        应用壳与运行时组合
docs/                    公开文档与设计说明
scripts/                 构建、打包和发布检查
templates/y901-app/      独立应用模板
```

## 发布

版本号、README 元数据和 crate 依赖顺序统一由发布脚本检查。完整发布流程见
`docs/CRATES_IO.md`。

提交即表示同意以 MIT 或 Apache-2.0 双许可发布。
