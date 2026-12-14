# Y901（中文说明）

[English README](https://github.com/901548/y901/blob/main/README.md) ·
[快速开始](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) ·
[平台支持](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) ·
[v0.14.0 发布说明](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)

纯 Rust、零 C 依赖的跨平台**通用 GUI 框架**，自带 Win32/D3D11、X11/EGL-GLES3
和 Web/WebGL2 后端。框架采用 retained-mode 控件、统一渲染管线和后端无关的文本模型：

- `CellGridEngine` 保留 `0.5em × 1em` 单元格兼容路径。
- 可选 `shaping` feature 启用比例排版、rustybuzz shaping、Unicode bidi 和字素簇光标。
- 终端能力只是 `y901-extras` 中的可选扩展，不在默认依赖图中。

## 安装

```toml
[dependencies]
y901 = "0.14.0"
```

可选能力：

```toml
y901 = { version = "0.14.0", features = ["shaping"] }  # 复杂文本
y901 = { version = "0.14.0", features = ["a11y"] }     # AccessKit 桥
y901 = { version = "0.14.0", features = ["terminal"] } # 终端扩展
```

`y901` 是唯一入口。默认依赖图不包含终端控件、VT 解析器、PTY 或进程启动 crate。

## 运行

```bash
cargo run -p y901 --example hello
```

新应用推荐直接从独立模板开始：

```bash
cargo run --manifest-path templates/y901-app/Cargo.toml
```

模板说明见 [templates/y901-app/README.md](https://github.com/901548/y901/blob/main/templates/y901-app/README.md)。

## 平台

| 层级 | 平台 | 状态 |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | 参考平台 |
| T2 | Linux / X11 | 尽力支持 |
| T3 | Web / wasm32 | 演示与触达 |
| 出范围 | macOS、Wayland 原生后端 | 不承诺 |

Wayland 环境通过 XWayland 运行。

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

## 仓库范围

`main` 分支只保留框架源码、公开文档、发布脚本、一个最小示例和应用模板。

历史集成测试、设备证据、性能日志和展示案例已从 `main` 收口，并保留在 Git 标签
`v0.14.0`。框架源码内联单元测试和零 C 依赖守卫仍然保留。

## 已知限制

- shaping 仍为显式开启；默认路径继续使用等宽 cell 兼容模型。
- 彩色字形、连字符断词、两端对齐和逐语言穷尽的排版验证尚未完成。
- Web 后端为 Tier 3，浏览器原生弹层、生产级读屏器验收和部分剪贴板权限路径仍有限制。
- Linux AT-SPI 与 Web 真人读屏器验收未在本次仓库收口后重跑；旧证据只代表历史版本。
- macOS 与 Wayland 原生后端未实现。
- API 仍是 0.x；破坏性变更升 minor 版本，并提供迁移说明。

## 文档

- [docs/README.md](https://github.com/901548/y901/blob/main/docs/README.md)：文档索引
- [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md)：5 分钟上手
- [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md)：平台矩阵
- [docs/FRAMEWORK.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK.md)：架构与渲染契约
- [docs/FRAMEWORK_GUIDE.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK_GUIDE.md)：应用开发指南
- [docs/ARCHITECTURE_BLOCKS.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE_BLOCKS.md)：分块与依赖规则
- [docs/COMPONENT_CATALOG.md](https://github.com/901548/y901/blob/main/docs/COMPONENT_CATALOG.md)：组件目录
- [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md)：文本管线
- [docs/COOKBOOK.md](https://github.com/901548/y901/blob/main/docs/COOKBOOK.md)：应用模式
- [docs/WASM.md](https://github.com/901548/y901/blob/main/docs/WASM.md)：浏览器后端
- [docs/CRATES_IO.md](https://github.com/901548/y901/blob/main/docs/CRATES_IO.md)：发布流程
- [docs/STATUS.md](https://github.com/901548/y901/blob/main/docs/STATUS.md)：当前状态
- [docs/RELEASE_NOTES_v0.14.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)
- [docs/MIGRATION_0.14.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md)

## 贡献

见 [CONTRIBUTING.md](https://github.com/901548/y901/blob/main/CONTRIBUTING.md)。
请保持零 C 依赖守卫通过，不要把测试日志、截图或设备证据提交到仓库。

## 许可

双许可，任选其一：[MIT](https://github.com/901548/y901/blob/main/LICENSE-MIT) 或
[Apache-2.0](https://github.com/901548/y901/blob/main/LICENSE-APACHE)。
