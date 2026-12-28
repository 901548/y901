# Y901 v0.15.0

> **发布状态：已发布。** 12 个 crate 已按依赖顺序上传 crates.io（`0.15.0`，
> 均未被 yank），GitHub annotated tag `v0.15.0` 已推送，docs.rs
> 构建成功。上一已发布版本为 `0.14.0`。发布后的验证边界见文末。

发布日期：2026-12-20。

## 发布内容

- 12 个 workspace crate 统一升级到 `0.15.0`，内部 path 依赖约束、根
  `Cargo.lock` 与 `templates/y901-app` 模板同步更新。
- 新增实验性声明式应用层 v1（`y901::app`）：消息、命令、任务、生命周期钩子、
  受控表单元素与多窗口会话集成。该层明确标为实验性，不承诺 1.0 API 稳定性。
- 建立字体身份与解析契约（`FontContext`、`FontResourceId`、`ResolvedFaceId`、
  `FaceSlot`、`FontCatalog`、`FontResolver`、`FontPolicy`），并让 shaping 与
  rasterization 共享同一字体资源与 collection face index。
- 增加 bounded missing-glyph diagnostics、shaped layout/run/caret 报告、
  multi-fragment mapping 私有校验与 Unicode acceptance fixtures。
  `y901-render::text::mapping` 仍是 shaping 内部私有基础设施，**不是公开 API**。
- 完善 Typography 配置与几何、比例文本、Bidi/嵌套方向 shaping、显式字体
  fallback resolver，以及覆盖 Latin、Arabic、Devanagari、CJK、emoji、Bidi、
  TTC face 1 与部分覆盖场景的确定性测试字体。
- 扩展控件与 UI 能力：`Select`、`VirtualizedList`、`SearchField`、
  `VirtualizedTable`、`DataGrid`、虚拟滚动窗口、焦点作用域、指针身份、
  统一滚动增量、主题 tokens、`SystemTheme` 与可保存控件状态。
- 完善运行时与平台能力：异步任务运行时、多窗口会话句柄、生命周期事件、
  Win32 D3D11 脏区与 device-loss 恢复、X11 DPI/AT-SPI 修正、Web 显式字体
  registry、WebGL2 上屏与实验性可编辑 ARIA 镜像。
- 增加集成、golden、鲁棒性与跨 crate 测试、无依赖微基准 harness、
  Windows/Linux/WASM CI、cargo-deny、feature-graph 守卫与发布检查工作流。

## 重点变化

### Added

- `y901::app` 实验性声明式应用层 v1，以及 `y901-runtime::task` 异步任务 API。
- `y901_render::backend_font` 字体身份与解析契约，以及 TTF/TTC face index
  校验基础设施。
- `y901-ui::typography` 配置与几何类型、比例行盒几何、shaped run 报告与
  missing-glyph diagnostics。
- 字体 fixtures、许可证、来源说明与 `SHA256SUMS`；DirectWrite 测试 collection、
  Win32 DirectWrite 与 Linux fontdb locator，以及二者到自研引擎生产构造路径的
  接入（只加载请求字族与策略回退字族，失败回退旧路径）。
- `scripts/check-architecture.ps1`、`scripts/check-feature-graph.ps1`、
  `scripts/check-doc-links.ps1`、`scripts/check-packaging.ps1`、
  `scripts/check-semver-bump.ps1` 与发布就绪工作流。

### Changed

- `shaping` 经 `y901` → `y901-shell` 转发至 render 与 Win32/X11/Web 后端；
  `webgl` 与 `web-editable-mirror` 仅通过目标平台隔离进入 Web 构建，默认
  feature 仍为空。
- Web release 构建执行每 bundle 的 wasm 体积硬预算，并拒绝
  `-Profile release -DevTools`。
- 布局缓存 fresh 条件包含字体 metric identity/revision；根树替换会丢弃旧代际
  命令。
- 仓库收敛为 framework-only；历史 Demo、探针与完整历史证据归档在
  `v0.14.0` 标签。
- 公开 API 的破坏性或需迁移变化（`UiEvent` 新变体、`TextStyle` 新字段、
  `TextBuffer::insert_str` 与 `Invalidation::also_invalidate` 返回值、主题类型
  字段等）见 [MIGRATION_0.15.md](MIGRATION_0.15.md)。

### Fixed

- Win32 D3D11 脏区绘制避免不必要的整实例重绘；窗口销毁顺序与敏感字段语义
  经过加固。
- Web 帧循环在窗口关闭获准后停止。
- X11 AT-SPI 主窗口 bounds 与 DPI 刷新路径修正；Linux/X11 与 Win32 编译目标
  在本次候选验证中均通过。
- 字体 fixture、golden contracts 与状态持久化改用确定性仓库内数据和测试，
  不依赖宿主已安装字体。

### Security

- `deny.toml` 在全部 feature 下审计依赖图；6 条已接受维护公告及其理由记录在
  [DEPENDENCIES.md](DEPENDENCIES.md)，不是“上游不存在公告”的声明。
- 新增的 Linux-only `fontdb 0.24` 为纯 Rust、关闭默认 feature 的依赖，已纳入
  零 C/C++ 源码编译边界与许可证策略。

## 兼容性与迁移

- **MSRV**：Rust `1.92`，edition `2021`；本候选未提高最低工具链。
- **默认 feature**：所有 `y901*` crate 的默认 feature 集合保持为空。
- **SemVer**：0.x 规则下，本次 minor 版本包含少量需要迁移的公开 API 变化；
  详见 [MIGRATION_0.15.md](MIGRATION_0.15.md)。
- **平台层级**：Windows/Win32+D3D11 为 T1，Linux/X11 为 T2，
  Web/wasm32 为 T3；macOS 与原生 Wayland 仍不支持。详见
  [PLATFORMS.md](PLATFORMS.md)。

## 未包含与已知边界

- 完整 deterministic 跨平台 fallback 尚未交付；`text/mapping.rs` 是 shaping 内部
  私有校验基础设施，不是公开 fallback API。
- Win32 `DirectWriteFontLocator` 与 Linux/X11 `LinuxFontLocator` 已接入自研引擎
  生产构造路径，但真实设备、系统字体热更新与跨平台 fallback 验收未完成；CFF OTC
  尚未验证，彩色字形支持不完整。
- 原生 AccessKit 已映射文本 selection/caret（`TextRun` + `SetTextSelection`）；
  Web 只读 ARIA 镜像不复制选区。系统主题仍为快照探测。
- Win32 文件对话框、原生通知、实时主题监听、完整触摸/笔/Raw Input 未实现；
  X11 完整 XKB/死键/Compose、GPU 失败重试与逐屏 DPI 未完成；原生 Wayland 与
  macOS 后端未实现。
- 真实 GPU/D3D11/EGL/WebGL2、真实 X11、浏览器/IME、Windows Narrator/UIA、
  Linux Orca/AT-SPI 与真实性能验收均为 **NOT VERIFIED**。

## 候选验证摘要

验证在 Windows 11 x86_64、Rust `1.92.0`、独立 target 目录下执行，命令均带
`--locked --offline`（文档与脚本检查除外）：

| 检查 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过，退出码 0 |
| `cargo check --workspace --all-targets` | 通过，退出码 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过，退出码 0 |
| `cargo test --workspace --lib` | 2238 通过，0 失败，4 忽略 |
| `cargo test --workspace --doc` | 13 通过，0 失败 |
| `RUSTDOCFLAGS=-D warnings cargo doc --workspace --no-deps` | 通过，退出码 0 |
| 集成测试（8）、golden（6）、字体/UI 鲁棒性（4+2）与 no-C 守卫（1） | 全部通过，退出码 0 |
| renderer/Win32/facade/widgets shaping 与 a11y/UIA 测试 | 全部通过（含 100 条 a11y UIA 测试） |
| Linux/X11 编译（含 `shaping,a11y`）与 Linux workspace all-targets/clippy | 通过，退出码 0 |
| wasm32 workspace 与 Web feature 矩阵编译 | 通过，退出码 0 |
| 版本一致性、架构守卫、feature graph、文档链接、SemVer 脚本 | 通过，退出码 0 |
| `cargo semver-checks --baseline-rev v0.14.0` | exit 0；0.14→0.15 按 0.x breaking-allowed minor 处理（253 项跳过） |
| `cargo deny --all-features check` | advisories/bans/licenses/sources 全部通过 |
| `cargo audit --no-fetch --stale` | 0 vulnerability；6 条已记录 unmaintained warnings |
| `scripts/check-packaging.ps1` | 12/12 crate 可打包 |
| app 模板 Windows 与 wasm32 锁定检查、下游消费者 path 编译矩阵 | 通过 |
| 字体 fixture `SHA256SUMS` 校验 | 14/14 匹配（0.15.0 历史快照；后续工作树已增至 19 个 payload） |
| GitHub Actions YAML 语法检查 | 3/3 通过 |

发布后验证：

- `scripts/publish-crates.ps1` 按依赖顺序发布 12/12 crate，全部返回
  `Uploaded ... to registry crates-io`。
- crates.io API 复核：12 个 crate 的 `max_version` 均为 `0.15.0`，均未被 yank。
- 独立消费者（registry 模式，非 path）编译通过：prelude + `create_runtime`、
  `shaping`、`a11y`、`terminal` 共 4 项检查 exit 0。
- `scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl` 在发布前已通过，
  4 个 bundle 分别为 1,325,110 / 1,619,034 / 2,005,987 / 1,391,921 B，均在预算内。
- docs.rs 已为 12 个 crate 构建 `0.15.0` 文档；抽查 `y901::create_runtime`、
  `y901_render::SoftBackend`、`y901_ui::Theme`、`y901_runtime::task::TaskRuntime`
  均可访问。
- tag `v0.15.0` 触发的 Release Readiness 工作流 6/6 job 通过（release metadata、
  dependencies/licenses、crate packaging、Windows、Linux/X11、Web bundle）；
  同一提交的 CI 四 job 亦全部通过。
- GitHub Release `v0.15.0` 已创建，正文与本说明一致（链接为绝对 URL）。

仍未验证项：

- 未运行 Demo、真实 GPU/浏览器/X11/IME/读屏器手工验收。

完整检查项与签核表见 [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)。

相关文档：

- [CHANGELOG.md](../CHANGELOG.md)
- [MIGRATION_0.15.md](MIGRATION_0.15.md)
- [STATUS.md](STATUS.md)
- [PLATFORMS.md](PLATFORMS.md)
- [API_STABILITY.md](API_STABILITY.md)
- [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)
- [PERFORMANCE.md](PERFORMANCE.md)
