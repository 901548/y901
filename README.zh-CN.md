# Y901（中文说明）

> 版本基线 / Version baseline: `0.16.0`

[English README](https://github.com/901548/y901/blob/main/README.md) ·
[快速开始](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) ·
[平台支持](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) ·
[v0.16.0 发布说明](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.16.0.md)

纯 Rust、零 C 依赖的跨平台**通用 GUI 框架**，自带 Win32/D3D11、X11/EGL-GLES3
和 Web/WebGL2 后端。框架采用 retained-mode 控件、统一渲染管线和后端无关的文本模型：

- crates.io 最新已发布版本为 `0.16.0`（上一版为 `0.15.0`）。
- `CellGridEngine` 保留 `0.5em × 1em` 单元格兼容路径。
- 可选 `shaping` feature 启用比例排版、rustybuzz shaping、Unicode bidi 和字素簇光标。
- 实验性声明式应用层 `y901::app` 已随 `0.15.0` 提供，但尚未承诺 1.0
  级别的 API 稳定性。
- 终端能力只是 `y901-extras` 中的可选扩展，不在默认依赖图中。

## 安装

```toml
[dependencies]
y901 = "0.16.0" # crates.io 最新发布版本
```

可选能力：

```toml
y901 = { version = "0.16.0", features = ["shaping"] }  # 复杂文本
y901 = { version = "0.16.0", features = ["a11y"] }     # AccessKit 桥
y901 = { version = "0.16.0", features = ["terminal"] } # 终端扩展
```

`y901` 是唯一入口。默认依赖图不包含终端控件、VT 解析器、PTY 或进程启动 crate。
`0.16.0` 已发布到 crates.io；尚未发布的工作树改动请使用 path/git 依赖验证。
原生 Wayland 后端随 `0.16.0` 在 Linux 上通过显式 `wayland` feature 提供，
默认 Linux 后端仍是 X11/XWayland。Web 实验 feature `webgl` /
`web-editable-mirror` 也已通过 `y901` 显式转发。

## 运行

```bash
cargo run -p y901 --example hello
```

新应用推荐直接从独立模板开始：

```bash
cargo run --manifest-path templates/y901-app/Cargo.toml
```

模板说明见 [templates/y901-app/README.md](https://github.com/901548/y901/blob/main/templates/y901-app/README.md)。

Windows 可用 `scripts/uia-smoke.ps1` 构建并启动 `a11y_smoke` 示例真实窗口，通过
Windows UI Automation 驱动按钮、复选框、文本框、滑块并检查密码脱敏。它是自动化
冒烟，不是 Narrator 人工验收：

```powershell
pwsh -NoProfile -File scripts/uia-smoke.ps1 -TargetDir <独立 target 目录>
```

## 平台

| 层级 | 平台 | 状态 |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | 参考平台 |
| T2 | Linux / X11（Wayland 经 XWayland） | 尽力支持 |
| Experimental | Linux / 原生 Wayland（opt-in `wayland` feature） | 仅实验；默认仍是 X11/XWayland |
| T3 | Web / wasm32 | 演示与触达；无头 Chrome CPU 2D 与 WebGL2/SwiftShader dev 冒烟通过；真实 GPU/IME/输入/读屏器本轮 NOT VERIFIED |
| 出范围 | macOS | 不承诺 |

未启用 `wayland` feature 时，Wayland 环境通过 XWayland 运行。原生 Wayland 是
Linux 专用、默认关闭的实验性后端；剪贴板仅支持 UTF-8 文本，指针光标通过客户端侧
机会式 `wp_cursor_shape_v1` 以及客户端侧 `wl_pointer.set_cursor` 回退（Xcursor 主题
搜索与六种内置形状）提供；Weston 9 不实现 `wp_cursor_shape_v1`，因此当前只验证了
客户端回退冒烟，支持该协议的真实 compositor 路径、真实桌面主题视觉与高 DPI/fractional
渲染未验证；键盘输入以私有纯 Rust 模块解析
compositor 下发的 XKB keymap，支持 Shift/AltGr/CapsLock 与 dead-key/Compose 序列，
并有 Weston German QWERTZ 冒烟；完整 IME、非 Latin 布局、真实桌面多 group/多布局
切换、分数缩放、多输出迁移、AT-SPI、原生弹层与 GPU/dmabuf 仍未实现或未验证，详见
[docs/design/wayland-backend.md](https://github.com/901548/y901/blob/main/docs/design/wayland-backend.md)。

## 组件与能力

- 基础控件：`Button`、`TextInput`、`TextArea`、`Checkbox`、`RadioGroup`、`Switch`、
  `Slider`、`NumberInput`、`ComboBox`。
- 表单：`FormField`、`Form`、`DatePicker`。
- 布局：`Flex`、`Grid`、`Stack`、`ScrollView`、`SplitView`、`Tabs`。
- 数据：`Table`、`ListView`、`TreeView`、`Image`、`RichText`、`TextLabel`。
- 反馈：`Spinner`、`ProgressBar`、`EmptyState`、`ErrorState`、`Alert`、`ToastQueue`、
  `Badge`、`Skeleton`。
- 导航与浮层：`CommandPalette`、`Menu`、`MenuBar`、`Dialog`、`ContextMenu`、
  `Tooltip`、`Popover`。

## Web

```powershell
rustup target add wasm32-unknown-unknown
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
python -m http.server 8000 --directory www
```

打开 `http://127.0.0.1:8000/`。开发者诊断页为 `www/debug.html`，ARIA 示例页为
`www/a11y-form.html`。Web 后端仍是 T3 演示层级。

如需在真实无头浏览器中验证 dev/debug bundle 的启动、字体加载与首帧（需要
Node.js 与 Chrome/Chromium）：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs

# WebGL2 路径（无头 Chrome 内使用 SwiftShader 软件 GL）
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2

# 可选的隐藏 ARIA 镜像检查（序列化 DOM + Chrome AXTree）
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -A11y
node scripts/web-smoke.mjs --page a11y-form
```

## 仓库范围

`main` 分支只保留框架源码、公开文档、发布脚本、一个最小示例、应用模板以及
当前单测/集成/golden/鲁棒性测试和微基准。

历史设备证据、性能日志、展示案例和旧 Web fixture 页面保留在 Git 标签 `v0.14.0`。
当前自动化门禁见 `.github/workflows/ci.yml`；真实平台/设备/读屏器验收仍需单独执行。

## 已知限制

- shaping 仍为显式开启；默认路径继续使用等宽 cell 兼容模型。
- 彩色字形、自动连字符断词和逐语言穷尽的排版验证尚未完成；`TextAlign::Justify`
  已支持 LTR/RTL/CJK/mixed-bidi，软连字符断行遵循 UAX #14。
- Web 后端为 Tier 3。无头 Chrome 冒烟覆盖 CPU Canvas 2D 与 WebGL2/SwiftShader
  dev bundle，另可用 `--page a11y-form` 检查隐藏 ARIA 镜像的序列化 DOM 与
  Chrome AXTree（CDP）；真实 GPU/驱动、上下文丢失恢复、IME、真实输入、
  跨浏览器行为、浏览器原生弹层、真人读屏器验收和部分剪贴板权限路径仍有限制
  或 NOT VERIFIED。
- Windows 已有真实 HWND 的 UIA 自动化冒烟（`scripts/uia-smoke.ps1`），但 Narrator
  朗读/焦点顺序、Linux AT-SPI/Orca 与 Web 真人读屏器验收未在本次发布版本上重跑；
  旧证据只代表历史版本。原生 AccessKit 已映射文本 selection/caret，Web 只读 ARIA
  镜像不复制选区。应用级 live announcement 队列（`UiTree::announce`）可经
  AccessKit 与 ARIA live 节点导出，但平台播报调度及真实
  Narrator/Orca/浏览器读屏器验收仍未验证。
- `system_theme()` 为快照；`Options::theme_mode(ThemeMode::System)` 支持
  Win32/X11/Web 的 opt-in 实时跟随（仅内置主题，真实桌面切换仍未手工验收）；
  Win32 文件对话框与 WinRT Toast 通知已实现（自动化测试
  覆盖 COM/WinRT 创建与配置；真实显示需要已注册的 AppUserModelID，仍为手工验收
  项）；完整 XKB、X11 GPU 恢复的真实驱动验收、平台 locator 发现真实系统 CFF OTC
  与完整彩色字形尚未完成；生产字体定位尚未完整接入所有后端。
- macOS 没有后端；原生 Wayland 是 opt-in 实验性后端（`y901/wayland`，仅 Linux），
  默认 Linux 路径仍是 X11/XWayland。剪贴板仅支持 UTF-8 文本；指针光标通过客户端侧
  机会式 `wp_cursor_shape_v1` 以及 `wl_pointer.set_cursor` 回退（Xcursor 主题与六种
  内置形状）提供；Weston 9 不实现 `wp_cursor_shape_v1`，当前只验证了客户端回退冒烟，
  支持该协议的真实 compositor 路径、真实桌面主题视觉与高 DPI/fractional 渲染未验证；
  键盘输入支持私有纯 Rust
  XKB keymap 解析、Shift/AltGr/CapsLock 与 dead-key/Compose，Weston German 冒烟通过；
  实验性主 surface AT-SPI 已在 `wayland,a11y` 下接入，但完整 IME、非 Latin 布局、
  真实桌面多布局切换、分数缩放、多输出迁移、原生弹层、GPU/dmabuf 与真实
  GNOME/KDE/Orca 验收仍未实现或未验证。
- API 仍是 0.x；破坏性变更升 minor 版本，并提供迁移说明。

## 文档

- [docs/README.md](https://github.com/901548/y901/blob/main/docs/README.md)：文档索引
- [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md)：5 分钟上手
- [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md)：平台矩阵
- [docs/API_STABILITY.md](https://github.com/901548/y901/blob/main/docs/API_STABILITY.md)：API 分级与 SemVer 策略
- [docs/FEATURES.md](https://github.com/901548/y901/blob/main/docs/FEATURES.md)：feature 图与转发
- [docs/ARCHITECTURE.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE.md)：架构入口
- [docs/FRAMEWORK.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK.md)：架构与渲染契约
- [docs/FRAMEWORK_GUIDE.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK_GUIDE.md)：应用开发指南
- [docs/APP_LAYER.md](https://github.com/901548/y901/blob/main/docs/APP_LAYER.md)：实验性 v1 声明式应用层
- [docs/ARCHITECTURE_BLOCKS.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE_BLOCKS.md)：分块与依赖规则
- [docs/COMPONENT_CATALOG.md](https://github.com/901548/y901/blob/main/docs/COMPONENT_CATALOG.md)：组件目录
- [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md)：文本管线
- [docs/TEXT_EDITING.md](https://github.com/901548/y901/blob/main/docs/TEXT_EDITING.md)：编辑、光标、选区与 IME
- [docs/LAYOUT.md](https://github.com/901548/y901/blob/main/docs/LAYOUT.md)：布局约束与缓存
- [docs/RENDERER.md](https://github.com/901548/y901/blob/main/docs/RENDERER.md)：渲染器契约与限制
- [docs/RUNTIME.md](https://github.com/901548/y901/blob/main/docs/RUNTIME.md)：Runtime 与会话架构
- [docs/WINDOW_GUIDE.md](https://github.com/901548/y901/blob/main/docs/WINDOW_GUIDE.md)：窗口生命周期
- [docs/ACCESSIBILITY.md](https://github.com/901548/y901/blob/main/docs/ACCESSIBILITY.md)：无障碍架构与缺口
- [docs/BACKEND_GUIDE.md](https://github.com/901548/y901/blob/main/docs/BACKEND_GUIDE.md)：平台后端指南
- [docs/THEME.md](https://github.com/901548/y901/blob/main/docs/THEME.md)：主题系统
- [docs/I18N.md](https://github.com/901548/y901/blob/main/docs/I18N.md)：文本方向与国际化
- [docs/RESOURCES.md](https://github.com/901548/y901/blob/main/docs/RESOURCES.md)：图像、字体字节与资源
- [docs/COOKBOOK.md](https://github.com/901548/y901/blob/main/docs/COOKBOOK.md)：应用模式
- [docs/WASM.md](https://github.com/901548/y901/blob/main/docs/WASM.md)：浏览器后端
- [docs/CRATES_IO.md](https://github.com/901548/y901/blob/main/docs/CRATES_IO.md)：发布流程
- [docs/STATUS.md](https://github.com/901548/y901/blob/main/docs/STATUS.md)：当前状态
- [docs/TROUBLESHOOTING.md](https://github.com/901548/y901/blob/main/docs/TROUBLESHOOTING.md)：故障排查
- [docs/RELEASE_NOTES_v0.16.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.16.0.md)：0.16.0 发布说明
- [docs/MIGRATION_0.16.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.16.md)：0.15 → 0.16 迁移
- [docs/RELEASE_NOTES_v0.15.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.15.0.md)：0.15.0 发布说明
- [docs/MIGRATION_0.15.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.15.md)：0.14 → 0.15 迁移
- [CHANGELOG.md](https://github.com/901548/y901/blob/main/CHANGELOG.md)：变更历史
- [docs/RELEASE_NOTES_v0.14.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)
- [docs/MIGRATION_0.14.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md)

## 贡献

见 [CONTRIBUTING.md](https://github.com/901548/y901/blob/main/CONTRIBUTING.md)。
请保持零 C 依赖守卫通过，不要把测试日志、截图或设备证据提交到仓库。

## 许可

双许可，任选其一：[MIT](https://github.com/901548/y901/blob/main/LICENSE-MIT) 或
[Apache-2.0](https://github.com/901548/y901/blob/main/LICENSE-APACHE)。
