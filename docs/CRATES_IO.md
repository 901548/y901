# crates.io 发布流程

Y901 workspace 当前包含 12 个发布 crate。所有 crate 共享 workspace 版本号。

## 发布前

1. 更新 `Cargo.toml` 中的 `workspace.package.version`。
2. 更新模板的 path 依赖版本和 `templates/y901-app/Cargo.lock`。
3. 更新 Release Notes 与迁移说明。
4. 确认工作树干净，且没有待删除的生成文件。

执行：

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test -p y901-shell --test no_c_deps
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
pwsh -NoProfile -File scripts/check-architecture.ps1
pwsh -NoProfile -File scripts/check-packaging.ps1
```

`check-packaging.ps1` 会在本地逐个执行 `cargo package`，用于提前发现 README、
许可证、path 依赖版本和文件包含规则问题。

## 发布

```powershell
pwsh -NoProfile -File scripts/publish-crates.ps1
```

发布脚本负责 crate 顺序和等待 registry 可见性。不要并行手工上传依赖 crate。

发布后验证：

- crates.io 上所有 crate 的版本一致且未 yank。
- docs.rs 构建成功。
- 用独立消费者项目验证 `y901 = "x.y.z"` 可编译并运行。
- 创建 GitHub Release。

## 版本与标签规则

- 已发布版本号不复用。
- 已推送的发布 tag 不移动、不重建。
- 破坏性 API 变更提升 minor 版本，并提供迁移说明。
- 发布 tag 指向已通过打包检查的提交。

## 常见失败

| 现象 | 处理 |
|---|---|
| path 依赖缺少 `version` | 在 manifest 中补同版本约束 |
| crate README 相对链接失效 | crate 发布页会把相对链接重定位，必须使用绝对 URL |
| 后续 crate 等待依赖可见 | 重跑发布脚本；不要跳过依赖顺序 |
| docs.rs 构建失败 | 先修复 feature/文档问题，再发布 patch 版本 |

## 当前版本

最新发布为 `0.14.0`，发布说明见 `RELEASE_NOTES_v0.14.0.md`。
