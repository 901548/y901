# crates.io 发布流程

Y901 workspace 当前包含 13 个 crate。`0.15.0` 已发布其中的 12 个；实验性
`y901-backend-wayland` 是 `0.15.0` 之后加入的第 13 个 workspace 成员，尚未
发布到 crates.io。当前工作树已提升为 `0.16.0` 发布候选，下一次发布波次必须
把它纳入同一版本。所有 crate 共享 workspace 版本号，并按依赖顺序发布。

## 当前版本状态

- Workspace：`0.16.0`（**未发布候选**；尚未创建 tag 或上传 crates.io）。
- crates.io 最新已发布：`0.15.0`（当时 12/12 crate）；上一版为 `0.14.0`。
- 当前工作树有 13 个 workspace crate：12 个已发布成员 + 尚未发布的实验性
  `y901-backend-wayland`。下一次发布必须以 13/13 为目标，而不是沿用旧版数量。
- 0.15.0 的变更见 [CHANGELOG.md](../CHANGELOG.md)、
  [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md) 与
  [MIGRATION_0.15.md](MIGRATION_0.15.md)。
- 不要把本文档中的“候选门禁”描述成已完成的发布记录；只有实际执行
  `publish-crates.ps1`、确认 crates.io/docs.rs 与 GitHub Release 后才算发布完成。

## 发布顺序

依赖顺序由 `scripts/publish-crates.ps1`、`scripts/check-packaging.ps1` 与
[ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md) 共同约定：

```text
y901-core
y901-ui
y901-render
y901-a11y
y901-widgets
y901-runtime
y901-extras
y901-backend-win32
y901-backend-x11
y901-backend-wayland
y901-backend-web
y901-shell
y901
```

上游 crate 必须先可见；发布脚本在后续 crate 前等待 registry 索引刷新。不要并行
手工上传依赖 crate，也不要用 force 或跳过检查绕过失败。

## 发布前门禁

版本号、模板依赖与 `Cargo.lock` 必须先全部同步。发布候选提交必须满足
[RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md) 的全部门禁。至少执行：

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --lib
cargo test --locked --workspace --doc
cargo test --locked -p y901-render --lib --features shaping
cargo test --locked -p y901-backend-win32 --lib --features shaping
cargo test --locked -p y901 --lib --features shaping
cargo test --locked -p y901 --lib --features a11y
cargo test --locked -p y901 --test app_runtime_loop
cargo test --locked -p y901 --test widget_layout_render
cargo test --locked -p y901 --test text_shaping_raster --features shaping
cargo test --locked -p y901 --test reconcile_event_robustness
cargo test --locked -p y901-render --test golden_contracts --features shaping
cargo test --locked -p y901-render --test font_robustness --features shaping
cargo test --locked -p y901-ui --test robustness
cargo test --locked -p y901-shell --test no_c_deps
cargo check --locked --workspace --all-targets --target wasm32-unknown-unknown
cargo check --locked --target x86_64-unknown-linux-gnu -p y901-backend-x11 --all-targets --features shaping,a11y
$env:RUSTDOCFLAGS = '-D warnings'
cargo doc --locked --workspace --no-deps
cargo deny --all-features check
```

仓库质量脚本：

```powershell
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-architecture.ps1
pwsh -NoProfile -File scripts/check-feature-graph.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
pwsh -NoProfile -File scripts/check-semver-bump.ps1
pwsh -NoProfile -File scripts/check-packaging.ps1 -Online
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl
```

`check-packaging.ps1` 会逐个执行 `cargo package`，提前发现 README、许可证、
path 依赖版本、docs.rs 元数据和文件包含规则问题。`web-build.ps1` 会执行 release
体积硬预算；两者都不是可跳过的“建议项”。`cargo semver-checks` 若在本机安装，
应作为额外的 API 回归检查；没有运行时要如实记录，不能声称已通过。

## 标签与 CI

- 发布使用 annotated tag `vX.Y.Z`，且 tag 必须指向通过门禁的同一提交；
  真发布脚本会拒绝未打 annotated tag、工作区不干净或 tag 不在 HEAD 的情况。
- `.github/workflows/release.yml` 提供手动触发与 tag 触发的发布前演练/门禁；
  它不会自动把 crate 上传到 crates.io。
- 已推送的发布 tag 不移动、不重建；已发布版本号不复用。
- 破坏性 API 变更提升 minor 版本，并提供迁移说明。

## 发布步骤

1. 完成 [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md) 并提交候选版本。
2. 创建并推送 annotated tag `vX.Y.Z`，确认远程 tag 指向预期提交。
3. 先演练（不会上传）：

   ```powershell
   pwsh -NoProfile -File scripts/publish-crates.ps1 -DryRun
   ```

4. 在具备 `CARGO_REGISTRY_TOKEN` 且网络可达 crates.io 的环境执行：

   ```powershell
   pwsh -NoProfile -File scripts/publish-crates.ps1
   ```

## 发布后验证

- 下一次发布后，crates.io 上 13 个 workspace crate 的版本一致且未被 yank
  （`0.15.0` 的历史记录是当时 12/12）。
- docs.rs 为全部 13 个 crate 构建成功（feature 由各 manifest 的
  `[package.metadata.docs.rs]` 定义）。
- `cargo install` / 独立消费者项目可解析 `y901 = "x.y.z"` 并编译。
- 在 GitHub 创建与 tag 对应的 Release，记录 Release Notes、验证边界和未验证项。
- 源仓库仍能通过零 C、feature graph、文档链接与打包检查。

## 常见失败

| 现象 | 处理 |
|---|---|
| path 依赖缺少 `version` | 在 manifest 中补同版本约束 |
| crate README 相对链接失效 | 使用绝对 GitHub URL；检查 `check-doc-links.ps1` |
| 后续 crate 等待依赖可见 | 重跑发布脚本；不要跳过依赖顺序 |
| docs.rs 构建失败 | 先修复 feature / rustdoc 问题，再发布 patch 版本 |
| Web release 超预算 | 按 [PERFORMANCE.md](PERFORMANCE.md) 记录基线并查明回归，不要直接调高门槛 |
| `cargo-deny` 报未记录公告 | 更新 [DEPENDENCIES.md](DEPENDENCIES.md) 与 `deny.toml` 后重新审查 |
| tag 不在 HEAD / 非 annotated tag | 重新创建正确的 annotated tag；不要移动已发布 tag |
