# Y901 文档索引

## 入门

- `QUICKSTART.md`：从空项目到第一个窗口。
- `PLATFORMS.md`：平台层级、依赖与出范围声明。
- `runbooks/win32.md`：Windows / Win32 构建与运行。
- `runbooks/x11.md`：Linux / X11 构建与运行。
- `runbooks/web.md`：Web / wasm32 构建与运行。

## 架构与开发

- [APP_LAYER.md](APP_LAYER.md)：当前 `main` 的声明式应用层 v1 / experimental
  （`App`、`Msg`、`Element`、`AppHost`、`run_app`；不在 `0.14.0` 发布包中）。
- `FRAMEWORK.md`：组件模型、渲染契约、坐标系与裁剪。
- `FRAMEWORK_GUIDE.md`：控件和应用开发指南。
- `ARCHITECTURE_BLOCKS.md`：crate 分块与依赖白名单。
- `TEXT_PIPELINE.md`：行盒契约、shaping、缓存和簇映射。
- `COMPONENT_CATALOG.md`：组件目录与 feature 矩阵。
- `COOKBOOK.md`：定时器、状态栏、浮层和失效模式。
- `PERFORMANCE.md`：性能设计与历史基线。
- `design/`：渲染、DPI、弹层、多窗口等专题设计记录。文中 `tests/`、`scripts/`
  与设备验证路径指向 `v0.14.0` 归档；当前 `main` 只保留最小守卫。

## 发布与维护

- `STATUS.md`：当前仓库状态。
- `CRATES_IO.md`：crate 发布流程和已踩坑。
- `DEPENDENCIES.md`：依赖策略和安全公告记录。
- `ZERO_C_PROOF.md`：零 C 依赖论证。
- `WASM.md`：浏览器后端设计与限制。
- `RELEASE_NOTES_v0.14.0.md`：最新发布说明。
- `MIGRATION_0.14.md`：0.13 → 0.14 迁移。
- `runbooks/win32-debug.md`：原生调试探针。

## 历史入口

`ROADMAP.md`、`PLAN_0.13.0.md`、`PLAN_0.14.0.md` 和 `A11Y_ACCEPTANCE.md`
保留为简短的归档入口。完整计划、测试矩阵、设备证据和验收记录保存在 Git 标签
`v0.14.0`。
