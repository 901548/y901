# 项目状态

## 当前版本

- Workspace 版本：`0.15.0`（**已发布到 crates.io，12/12 crate**）。
- crates.io 最新已发布：`0.15.0`（12/12 crate，2026-12-20）；上一版为 `0.14.0`。
  `0.15.0` 的发布说明、迁移指南
  和发布清单在 [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)、
  [MIGRATION_0.15.md](MIGRATION_0.15.md) 与 [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)。
- 当前 `main` 还包含 `0.15.0` 之后尚未发布的开发变更（见
  [CHANGELOG.md](../CHANGELOG.md) 的 `Unreleased` 段）；workspace 版本号会在下一
  次发布准备时统一提升，不能把工作树新增能力误认为已发布 `0.15.0` 的 API。
- 默认 feature 全部为空；可选能力通过显式 feature 开启，详见
  [FEATURES.md](FEATURES.md) 与 [COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)。
- `y901::app` 是实验性声明式应用层 v1：能力已实现，但尚未承诺 1.0 API 稳定性；
  0.x 期间破坏性变更仍可能发生并需要迁移说明。详见
  [API_STABILITY.md](API_STABILITY.md) 与 [APP_LAYER.md](APP_LAYER.md)。

## 当前实现范围

- **字体与文本**：`FontContext`/`FontCatalog`/`ResolvedFaceId`/`FaceSlot`、
  `FontResourceId`、TTC/CFF OTC face index、显式字体 registry、Win32
  DirectWrite 与 Linux fontdb 系统字体 locator 的生产目录接入（只加载请求字族
  与策略回退字族，失败回退旧路径）、shaping（rustybuzz + Unicode Bidi）、私有
  multi-fragment mapping 校验、structured missing-glyph diagnostics、
  Soft/Win32 shaped 路径的 fallback resolver。
- **Typography 与输入**：`y901-ui::typography`、比例/等宽文本引擎、caret/
  selection/IME、`TextBuffer`、`TextInput`/`TextArea` 的 shaped 光标与折行；
  `Word`/`Character`/`NoWrap` 三种折行策略、行尾空白一致的装饰线（下划线/
  删除线）、`TextLabel` 的 max_lines/省略号/对齐/首行缩进/段间距/段落方向/
  控件级裁剪，以及 TextArea 的字面制表位对齐。
- **UI、布局与 Runtime**：Flex/Grid/Wrap/Stack、布局缓存、焦点/事件路由/指针
  捕获/模态、`y901::app`（消息、命令、任务、多窗口 session）与可保存控件状态。
- **Renderer 与平台**：SoftBackend、共享 GPU 场景录制、D3D11/EGL-GLES3/WebGL2
  上屏、device loss 恢复路径（D3D/Web）、Web release 体积门禁；
  实验性 `y901-backend-wayland`（`xdg-shell` + `wl_shm` + 基础 `wl_seat` +
  `wl_pointer.set_cursor` 指针光标、UTF-8 文本剪贴板与 `wp_presentation` 反馈
  诊断，opt-in Linux feature）。
- **平台系统集成**：Windows 原生文件对话框（打开文件、保存文件、选择目录，
  支持过滤器、多选、默认扩展名与覆盖确认）与 WinRT Toast 系统通知（标题、
  正文与可选 AppUserModelID）；其他平台返回显式不支持。
- **Accessibility**：AccessKit 语义映射、Win32 UIA、X11 AT-SPI、Web ARIA 隐藏
  镜像；敏感字段脱敏和主要适配器生命周期已加固。Windows 真实 HWND 的 UIA
  自动化冒烟覆盖按钮/复选框/文本/密码/滑块；Linux 私有 session bus 中的
  AT-SPI 树/动作冒烟覆盖同一控件集；Web 无头冒烟同时检查序列化 DOM 与 Chrome
  AXTree；Narrator/Orca/真人读屏器验收仍未执行。
- **工程设施**：13 crate（12 个已发布 + 实验性 Wayland 后端）、MSRV 1.92、
  零 C 源码守卫、feature graph 守卫、架构
  白名单、文档链接审计、打包检查、集成/golden/鲁棒性测试、框架微基准与
  无头 Chrome Web dev 冒烟脚本（CPU 2D 与 WebGL2/SwiftShader；本地/可用环境
  执行，不在 CI 必跑）。

明确的实现边界：

- `crates/y901-render/src/text/mapping.rs` 是 shaping 内部私有校验基础设施，
  **不是公开 API**；完整跨平台 deterministic fallback 与真实设备验收尚未完成。
  CFF OTC face 0/1 已由 `Y901Cff-test.otc` 在 `FaceSlot`、shaping、
  rasterization 与 glyph cache 身份路径验证，但平台 locator 发现真实系统 CFF
  OTC 仍未验收。不能对外声称“生产 fallback 已全部交付”。
- Win32 `/` Linux/X11 自研引擎生产构造路径已接入私有 `DirectWriteFontLocator` /
  `LinuxFontLocator`，目录只包含请求字族与 `FontPolicy` 回退字族，构建失败时
  回退旧的 `resolve_font_path` / `platform_fallback_paths` 路径；
  `Y901_FONT=legacy` 与未启用 `shaping` 的默认 Win32 D3D 路径仍使用
  DirectWrite `TextEngine`。
- 原生 AccessKit 已映射文本 selection/caret（`TextRun`/`TextSelection`/
  `SetTextSelection`）；Web 只读 ARIA 镜像不复制选区。`system_theme()` 仍是
  快照；`Options::theme_mode(ThemeMode::System)` 提供 Win32/X11/Web 的 opt-in
  实时系统主题跟随（只覆盖内置主题）。X11 已提供有界 GPU 初始化/提交重试与 CPU
  保底，但真实驱动恢复仍为 **NOT VERIFIED**；X11 键盘支持 Shift / AltGr /
  CapsLock、Unicode 与 legacy keysym、死键/Compose（系统 Compose 表与内置西欧
  后备）及 IBus 路径，完整 XKB group 切换与 macOS 后端未实现。
  原生 Wayland 后端是实验性 opt-in：基础建窗/首帧/seat/双窗口剪贴板与六形状
  光标、German XKB keymap/AltGr/CapsLock/dead-key 已做真实 Weston 冒烟；私有纯
  Rust XKB keymap 解析与本地 Compose 已接入，但剪贴板仅限 UTF-8 文本，指针光标仅
  验证内置形状，真实桌面 Xcursor 主题视觉、高 DPI/fractional 渲染与
  `wp_cursor_shape_v1` 未验证；`wp_presentation` feedback 已记录 clock id、
  presented/discarded、刷新周期与提交到呈现延迟，但仅用于诊断且未实现自适应帧
  调度；完整 IME、非 Latin 布局、真实桌面多 group/多布局切换、分数缩放、无障碍、
  原生弹层与 GPU 仍未完成。
  Win32 文件对话框与 Toast 通知已完成 COM/WinRT
  配置自动化测试，但真实交互/显示未在本轮手工验收（桌面应用 Toast 需注册
  AppUserModelID）。

## 平台状态

| Tier | 平台 | 当前状态 |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | 参考平台；CI 编译/单测/集成测试；UIA 自动化冒烟通过，真实硬件与 Narrator 未重验 |
| T2 | Linux / X11 | 尽力支持；CI 编译/单测；真实 X11/Orca 未在本轮重验；Wayland 默认经 XWayland |
| Experimental | Linux / 原生 Wayland | opt-in；Weston 首帧/presentation feedback/seat/双窗口剪贴板/六形状光标/German keymap 冒烟通过；XKB keymap/dead-key Compose 为私有实现；剪贴板仅 UTF-8 文本；`wp_presentation` 仅诊断、无自适应帧调度；真实桌面光标主题/高 DPI、完整 IME/非 Latin 与真实桌面多布局切换/无障碍/分数缩放未验证 |
| T3 | Web / wasm32 | 编译/feature 矩阵/release 体积门禁；无头 Chrome CPU 2D、WebGL2/SwiftShader 与 ARIA DOM+AXTree 冒烟通过；真实 GPU/IME/输入/真人读屏器 NOT VERIFIED |
| 不支持 | macOS | 无后端；设计说明见 `docs/design/`，不承诺 |

详见 [PLATFORMS.md](PLATFORMS.md) 与 [ACCESSIBILITY.md](ACCESSIBILITY.md)。

## 验证命令

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --lib
cargo test --locked --workspace --doc
cargo doc --locked --workspace --no-deps
cargo deny --all-features check
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-architecture.ps1
pwsh -NoProfile -File scripts/check-feature-graph.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
pwsh -NoProfile -File scripts/check-packaging.ps1
# Linux/WSL：真实 Weston 首帧/presentation feedback、seat 与双窗口剪贴板冒烟（可选）
bash scripts/wayland-smoke.sh

# 有 Chrome 与 Node.js 的开发机：无头浏览器 dev bundle 冒烟（可选）
pwsh scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs
pwsh scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2

# 隐藏 ARIA 镜像的序列化 DOM + Chrome AXTree 冒烟（可选，非真人读屏器验收）
pwsh scripts/web-build.ps1 -Profile dev -A11y
node scripts/web-smoke.mjs --page a11y-form

# Windows 真实 HWND 的 UIA 树/动作冒烟（可选，交互式桌面，非 Narrator 验收）
pwsh -NoProfile -File scripts/uia-smoke.ps1 -TargetDir <独立 target 目录>

# Linux/WSL 真实 AT-SPI 树/动作冒烟（可选，私有总线 + Xvfb，非 Orca 验收）
bash scripts/atspi-smoke.sh --target-dir <独立 target 目录>
```

CI 矩阵与 Web 体积预算见 `.github/workflows/ci.yml` 与
[runbooks/web.md](runbooks/web.md)。真实平台设备、硬件 GPU 驱动/上下文丢失/
屏幕阅读器验收，以及 IME/真实输入/跨浏览器的浏览器 e2e 属于人工/环境专项
验证，本轮未执行，不能由本文件、CI 编译结果或 SwiftShader 无头冒烟替代。
