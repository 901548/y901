# Y901 v0.13.1 发布说明（元数据热修）

> **状态：本地验收通过，待 tag/readiness/发布（2026-12-08）。** 工作区版本已升至
> `0.13.1`；Windows 严格门禁输出 `GATE OK`（干净树 `7bbf409`），Linux 15 步
> 全绿（干净树 `4faa752`）。本版只修复 crates.io 包内 README 与版本文档，
> 不改变代码、公开 API 或运行时行为。
> `v0.13.0` 已于 2026-12-08 发布（12/12 crate、docs.rs、consumer 与 GitHub
> Release 均完成验证），但 crates.io 上的 README 仍是打包前的旧版本。

## 为什么需要 0.13.1

`0.13.0` 的 crate 包在 README 最终更新之前构建，导致 crates.io 页面仍显示：

- 安装片段为 `y901 = "0.12.0"`；
- 发布说明链接写成 “0.13 release candidate notes (not published)”。

crates.io 不允许原地修改已发布版本的 README，因此以补丁版本重新发布同一份代码，
只修正包内元数据与文档。`0.13.1` 是 `0.13.0` 的直接替代，升级不需要改应用代码。

## 本版包含

- 12 个 crate 的版本与内部 `path` 依赖约束统一为 `0.13.1`；
- 根 README / 中文 README 的安装片段改为 `0.13.1`，移除“未发布候选”链接；
- 新增本说明，并把 `0.13.0` 文档状态更新为“已发布 + README 由 0.13.1 修复”；
- 模板 `templates/y901-app` 的版本与锁文件同步更新；
- `Cargo.lock` 与模板 `Cargo.lock` 重新生成。

**不包含**：Rust 源码、公开 API、渲染/布局/平台后端、测试行为或依赖图的变更。
`0.13.0` 的 breaking changes 与迁移要求仍以
[MIGRATION_0.13.md](MIGRATION_0.13.md) 和
[RELEASE_NOTES_v0.13.0.md](RELEASE_NOTES_v0.13.0.md) 为准。

## 兼容性

- MSRV 保持 Rust **1.92**；
- 默认 `y901` 依赖图仍不含 `y901-extras`、终端控件、PTY 或进程启动依赖；
- `shaping`、`a11y` 与 `terminal` feature 的启用方式不变；
- 对 `0.13.0` 是 drop-in 替换；已按 0.13 迁移文档升级的应用只需更新版本号。

## 发布组成

按依赖顺序发布 12 个 crate：

`y901-core` → `y901-ui` → `y901-render` → `y901-a11y` → `y901-widgets` →
`y901-runtime` → `y901-extras` → `y901-backend-win32` → `y901-backend-x11` →
`y901-backend-web` → `y901-shell` → `y901`

全部 crate 使用同一版本 `0.13.1`。发布后必须核验：

- crates.io 12/12 为 `0.13.1` 且 `yanked=false`；
- 包内 README 显示 `y901 = "0.13.1"`，且不再有 “not published”；
- 独立 consumer 从 registry 编译通过；
- docs.rs 12/12 页面可用；
- annotated tag `v0.13.1` 与 GitHub Release 已创建。

验证证据将在发布完成后归档到 `docs/evidence/`，并在
[STATUS.md](STATUS.md) / [HANDOFF.md](HANDOFF.md) 中更新。
