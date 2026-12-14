# 项目状态

## 当前版本

- 最新发布：`0.14.0`（2026-12-14，crates.io 12/12 crate 均已发布）。
- 发布标签：`v0.14.0`。
- 当前 `main` 分支：框架源码、公开文档、发布脚本和最小示例；声明式应用层
  `y901::app` 处于 v1 开发中 / 实验性状态，不属于 `0.14.0` 已发布 API。

## 仓库收口说明

2026-12-14 对仓库做了一次管理性收口：

- 移除测试日志、验收截图、设备证据和临时构建产物。
- 移除集成测试、性能测试、验收脚本、展示案例和测试专用 Web 页面。
- 保留源码内联单元测试，以及 `crates/y901-shell/tests/no_c_deps.rs` 零 C 依赖守卫。
- 0.14.0 的完整测试与发布证据仍可从 Git 标签 `v0.14.0` 追溯。

## 平台

| 层级 | 平台 | 状态 |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | 参考平台 |
| T2 | Linux / X11 + EGL/GLES3 或软件上屏 | 尽力支持 |
| T3 | Web / wasm32 + WebGL2 或软件渲染 | 演示与触达 |
| 出范围 | macOS、Wayland 原生后端 | 不承诺 |

详见 `docs/PLATFORMS.md`。

## 构建检查

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test -p y901-shell --test no_c_deps
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
```

发布打包检查：

```powershell
pwsh -NoProfile -File scripts/check-packaging.ps1
```
