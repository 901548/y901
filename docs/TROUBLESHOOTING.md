# 故障排查

> 版本基线 / Version baseline: `0.16.0`

> 当前事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）。本文基于当前源码、脚本与可验证错误
> 消息整理，不伪造命令输出；无法确认的运行时项目明确标记 **NOT VERIFIED**。

排查时先把问题分成环境/工具链、feature/构建图、字体/文本、无障碍、平台运行时
五类。不要为了让某条命令通过而修改未授权的源码、删除其他任务的 target 或绕过
锁文件/体积门禁。

## 1. 通用诊断步骤

记录以下信息，便于区分代码缺陷与环境问题：

```powershell
rustc --version
cargo --version
git rev-parse --short HEAD
git branch --show-current
```

建议在独立 target 目录中验证，避免旧构建缓存与其他任务互相污染：

```powershell
$env:CARGO_TARGET_DIR = "<独立 target 目录>"
cargo test --locked <其余参数>
```

- 仓库 MSRV 为 Rust `1.92`（工具链文件固定 `1.92.0`），edition `2021`。
- 所有验证命令优先带 `--locked`；如果锁定失败，先确认是依赖/锁文件不一致，而
  不是直接改成不带 `--locked` 掩盖问题。
- 不要清理、覆盖或复用其他任务的 target；磁盘不足时应报告环境错误，而不是删除
  未知文件。
- 先对照 [PLATFORMS.md](PLATFORMS.md) 确认目标平台是否受支持，再对照
  [FEATURES.md](FEATURES.md) 确认所需能力确实通过显式 feature 开启。

## 2. 平台启动与环境问题

### 2.1 Windows 启动时提示缺少 VC++ 运行库

**现象**：构建可以通过，但运行产物时报缺少 `VCRUNTIME140.dll`、`MSVCP140.dll`
或类似运行库错误。

**原因**：Y901 默认构建不需要 Visual Studio、Windows SDK 或 C/C++ 编译器，但
生成的 Windows 可执行文件在运行时仍依赖系统/VC++ 运行库（见
[PLATFORMS.md](PLATFORMS.md) 与 [ZERO_C_PROOF.md](ZERO_C_PROOF.md)）。

**处理**：

1. 在干净机器上安装对应架构的 Microsoft Visual C++ Redistributable。
2. 如需“解压即用”的静态 CRT 部署，应作为单独的发布/构建配置评估，不要把它当成
   当前默认行为。
3. 不要把该错误误判为 Rust 源码或字体逻辑故障。

### 2.2 Linux/X11 报 `DISPLAY` 未设置

**现象**：启动 X11 运行时或访问剪贴板时返回：

```text
DISPLAY 未设置：请在 X 会话或 Xvfb 下运行（如 xvfb-run -a）
```

或简短的 `DISPLAY 未设置`。

**诊断**：

```bash
printf '%s\n' "$DISPLAY"
```

**处理**：

- 在真实 X 会话中运行，或先启动可连接的 X server。
- 无桌面环境且已安装 Xvfb 时，可用 `xvfb-run -a` 包装测试命令（仅适用于已安装
  Xvfb 的环境）。
- Wayland 桌面默认通过 XWayland 使用 X11 后端。原生 Wayland 是 opt-in 实验性
  后端：启用 `y901/wayland` feature 并设置 `Y901_BACKEND=wayland`；未启用该
  feature 时显式请求会返回可读错误，不会静默回退。设计边界见
  [design/wayland-backend.md](design/wayland-backend.md)。

### 2.3 Linux/X11 的 EGL/GLES 不可用或回退到 CPU

**现象**：

- 启动日志出现 `[y901] X11 GPU 初始化失败（第 1/4 次：...），... 后重试；本帧回退
  SoftBackend`，或出现 `[y901] X11 GPU 已永久禁用（...）`；
- 或显式设置了 `Y901_FORCE_SOFT`，出现
  `[y901] X11 GPU 已禁用（Y901_FORCE_SOFT）`；
- 渲染正常但性能明显低于预期。

**原因**：

- 运行时需要动态加载系统 `libX11.so.6`、`libEGL.so.1`、`libGLESv2.so.2`，并建立
  OpenGL ES 3 上下文；缺少库、驱动或 EGL 配置失败会回退 CPU。
- 首帧懒初始化、surface resize 或提交遇到瞬态失败时，CPU 路径继续上屏，窗口层按
  250ms / 500ms / 1000ms 有界退避最多重试 3 次；第 4 次连续失败后停止 GPU 重试并
  固定使用 CPU。成功提交一帧后连续失败计数清零。
- `Y901_FORCE_SOFT`、WSL Mesa D3D12 安全守卫和非 OpenGL ES 3 上下文属于永久禁用，
  不进入自动重试。
- WSLg 上 Mesa D3D12 驱动存在退出阶段崩溃风险；运行时检测到该风险时会给出错误
  并回退，日志可能建议 `LIBGL_ALWAYS_SOFTWARE=1` 或 `Y901_FORCE_SOFT`。
  只有在明确接受风险时才考虑 `Y901_ALLOW_WSL_D3D12=1`，不要把它作为默认修复。

**诊断**：

- 查看启动日志中的第一条 X11 GPU 错误。
- `X11Window` 提供 `gpu_active()`、`gpu_error()` 及版本/vendor/renderer 查询方法，
  用于确认当前是否实际走 GPU 路径以及失败原因（`Y901_FORCE_SOFT` 也会记录在
  `gpu_error()` 中）。`gpu_error()` 保留最近一次失败原因，成功提交 GPU 帧后清空。
- 失败日志中的 `第 n/4 次` 对应首次失败与最多 3 次退避重试；出现“停止 GPU 重试”
  或“永久禁用”后，当前窗口不会再尝试重建 GPU 后端。
- 如需强制使用 CPU 以隔离 GPU 问题，可设置环境变量 `Y901_FORCE_SOFT=1`；这是一
  个诊断/强制开关，不是 GPU 故障的修复。

**处理**：修复系统 EGL/GLES 驱动和库配置后重启窗口/进程。若故障在预算内恢复，
窗口会自动回到 GPU；若已耗尽重试或命中永久禁用条件，必须重启才能重新尝试。

### 2.4 macOS 无法启动或原生 Wayland 启动失败

**现象**：在 macOS 上，运行入口返回类似错误（`{OS}`、`{ARCH}` 为实际平台值）：

```text
当前平台（{OS} {ARCH}）尚未实现后端；当前支持 Windows/Win32、Linux/X11、Linux/Wayland（实验性）与 Web/wasm32，见 docs/PLATFORMS.md
```

在 Linux 原生 Wayland 会话中显式请求 `Y901_BACKEND=wayland` 时，若当前构建
未启用 `wayland` feature，会返回：

```text
Y901_BACKEND=wayland，但当前构建未启用 `wayland` feature；请启用 `y901/wayland`（或 `y901-shell/wayland`）后重试
```

**原因**：macOS 没有已实现后端；`UnsupportedRuntime` 返回 `Err`，不会 panic。
原生 Wayland 后端只在 Linux 编译，并且必须显式启用 feature。

**处理**：

- Linux Wayland 会话：使用默认 X11/XWayland 路径，或启用 `y901/wayland` 并设置
  `Y901_BACKEND=wayland`。原生路径仍是实验性：剪贴板仅支持 UTF-8 文本且需要焦点
  窗口，指针光标机会式使用 compositor `wp_cursor_shape_v1`，协议缺失时回退客户端侧
  `wl_pointer.set_cursor`（Xcursor 主题与六种内置形状）；支持该协议的真实 compositor
  路径、真实桌面主题视觉与高 DPI 未验证；键盘使用私有 XKB keymap/keysym 解析与
  dead-key/Compose 状态机，German Weston 冒烟通过，但完整 IME、非 Latin 布局与真实
  桌面多布局切换、分数缩放、原生弹层与 GPU 未实现或未验证；实验性主窗口 AT-SPI
  需同时启用 `wayland,a11y`，其 bounds 为 surface-local 物理像素，真实
  GNOME/KDE/Orca 验收未完成（**NOT VERIFIED**）。
- macOS：当前没有受支持的 Y901 原生后端，也没有承诺的兼容层。不要让应用
  回退到未编译的 X11 后端。
- Web/wasm32 可以在浏览器中运行，但它属于 T3 且不是原生桌面后端；当前浏览器
  验收为 **NOT VERIFIED**。
- 设计边界见 [design/macos-backend.md](design/macos-backend.md) 与
  [design/wayland-backend.md](design/wayland-backend.md)。

### 2.5 Web 启动时找不到 window/document/canvas

**现象**：初始化 runtime 返回以下错误之一（部分入口会带 `Y901: ` 前缀）：

```text
没有 window（不在浏览器里？）
没有 document
页面需要 <canvas id="y901-canvas">
```

**原因**：Web 运行时必须在浏览器页面中初始化，且默认入口 `create_runtime()`
固定查找 `<canvas id="y901-canvas">`。

**处理**：

- 确认代码在浏览器主线程运行，而不是在纯 Node/服务端测试环境中调用。
- 默认入口页面加入 `<canvas id="y901-canvas"></canvas>`。
- 需要多实例或自定义 canvas id 时，使用 wasm32 专用入口
  `create_runtime_on(canvas_id, instance_id)`；`canvas_id` 和 `instance_id` 都不能
  为空。不要把默认单例入口和自定义 canvas 混用。
- 默认 Web runtime 固定为单页面/单实例生命周期；Web 后端不提供桌面式多窗口会话，
  相关会话调用会返回不支持错误。

## 3. Feature 未启用或依赖图不符

### 3.1 复杂文本 shaping 没有生效

**现象**：阿拉伯文、希伯来文、印度语系等复杂文本没有走 shaped 布局，或依赖树中
没有 `rustybuzz`。

**原因**：默认 feature 为空，`shaping` 必须显式开启。默认路径保留既有兼容文本
引擎；`rustybuzz` 只在 `y901-render/shaping` 开启后进入依赖图。

**诊断**：

```powershell
pwsh -NoProfile -File scripts/check-feature-graph.ps1
cargo tree --locked -p y901 --no-default-features
cargo tree --locked -p y901 --no-default-features --features shaping
```

**处理**：

- 应用从 facade `y901` 启用 `shaping`，它会转发到 `y901-render` 与
  `y901-shell`，再由 shell 转发到平台后端。
- 直接运行 `y901-widgets` 的集成测试时才使用 `y901-widgets/shaping`；该 feature
  只用于测试接入真实 shaping 后端，不是桌面生产运行时的转发入口（见
  [FEATURES.md](FEATURES.md)）。
- 不要通过手动添加 `rustybuzz` 依赖来绕过 facade/shell 的 feature 转发。

### 3.2 无障碍能力没有生效

**现象**：平台未暴露 UIA/AT-SPI/ARIA 树，或依赖图中没有 `accesskit`。

**原因**：`a11y` 默认关闭；启用后由 `y901-shell` 转发到当前平台后端的宿主适配器
（Windows UIA、Linux AT-SPI、Web 隐藏 ARIA 镜像）。不会同时拉入其他平台的
AccessKit 适配器。原生 Wayland 的 AT-SPI 适配器只在同时启用 `wayland,a11y`
时编译，单独启用 `a11y` 不会顺带启用 Wayland 后端。

**诊断**：

```powershell
cargo tree --locked -p y901 --no-default-features --features a11y
```

**处理**：

- 从 `y901` 显式启用 `a11y`。
- 在原生 Wayland 上同时启用 `wayland,a11y`；仅启用 `a11y` 时不会得到 Wayland
  AT-SPI。Wayland 适配器目前只覆盖主 surface，且没有任何 `xdg_popup` 独立根。
- 检查是否把 `a11y` 加到错误的目标平台 crate，或通过 `web-editable-mirror`
  间接开启（它隐含 `a11y`，且本身是实验性 Web 特性）。
- 语义树中的控件需要提供有效角色、可读 label、状态与 `sensitive` 标记；平台
  适配器不会凭空生成业务语义。

### 3.3 `devtools`、`desktop-debug` 或 `webgl` 名称不被识别

**原因**：facade `y901` 只暴露 `devtools`，没有直接暴露 `desktop-debug`；
`desktop-debug` 属于 `y901-shell`、`y901-runtime` 与原生后端的 feature。
`webgl`、`web-editable-mirror` 当前由 `y901` 经 `y901-shell` 转发。

**处理**：

- 普通应用启用 `y901` 的 `devtools`，不要假设存在 `y901/desktop-debug`。
- `webgl` 只在 wasm32 提供可选 WebGL2；桌面目标没有效果。
- `web-editable-mirror` 是实验性 Web 特性，隐含 `a11y`，不在 Web release 体积
  预算矩阵内。

### 3.4 Feature graph 脚本提示 skipped

`scripts/check-feature-graph.ps1` 需要 `cargo metadata`，并在安装
`wasm32-unknown-unknown` 目标时执行 wasm 依赖树检查；若该目标未安装，脚本会输出
跳过提示。此时应把 wasm feature graph 与 wasm 编译检查标记为 **NOT VERIFIED**，
不能写成通过；也不要为了通过检查而修改 feature 定义。

## 4. 字体与文本问题

### 4.1 文本缺字、方框或找不到字体

**可能原因**：

- 默认 `FontConfig` 使用 `NSimSun`、16px；运行环境没有该字体或调用方指定的 family
  不可用时，文本可能缺字或显示不符合预期。
- 完整系统字体回退链尚未交付；现有路径不能替代完整的跨平台字体发现/回退。
- Win32 自研引擎（shaped D3D、`Y901_FONT=self`、forced-soft、原生弹层）通过
  `DirectWriteFontLocator` 构建目录，Linux/X11 软后端通过 `LinuxFontLocator`
  （fontdb）构建目录；目录构建失败时会回退旧的 `resolve_font_path` /
  `platform_fallback_paths` 路径。`Y901_FONT=legacy` 与未启用 `shaping` 的默认
  Win32 D3D 路径仍使用 DirectWrite `TextEngine`。
- Web 不枚举系统字体，也不使用 CSS `FontFace` 匹配；未显式提供字体 bytes 时会
  使用占位/缺省路径，不能期待自动读取系统字体。

**处理**：

- 原生应用可通过 `Options::font(Some(FontConfig::new("<family>", size)))` 显式
  选择字体族与字号，并确认目标系统实际提供该字体。
- Web 应用必须通过显式字体注册导出提供字体 bytes（以及 TTC 的 `face_index`）；
  不要依赖浏览器 CSS 字体或网络下载字体作为替代。
- 需要复杂文本 shaping 时同时确认 `shaping` 已开启；字体选择和 shaping 是两个
  独立条件。
- 若需要完整生产 fallback，当前版本尚不满足；相关限制见
  [TEXT_PIPELINE.md](TEXT_PIPELINE.md) 与 [STATUS.md](STATUS.md)。

### 4.2 字体文件有效，但文本/度量看起来不对

**诊断顺序**：

1. 确认是否启用了 `shaping`（复杂文本必须显式 opt-in）。
2. 确认选择的是实际存在的 family，而不是仅凭字体文件名推断。
3. 对 TTC/OTC 字体确认传入的 `face_index` 正确；默认通常为 face 0。
4. 确认字体字节、face index 与（如使用）variation 在同一
   `FontResourceId` / `ResolvedFaceId` 身份下交给 shaping 和 rasterization，
   不要混用不同 font engine 产生的 glyph ID。

### 4.3 TTC face index 错误

**现象**：Web 显式字体注册可能返回以下错误：

```text
font face index {n} is out of range for a collection with {count} faces
font face index {n} requires a font collection
invalid font data: ...
font face variation coordinates are unsupported
font face has no variation axis 'wght'
variation axis 'wght' value 99 is outside [100, 900]
```

**原因与处理**：

- 单 face 字体不支持非零 `face_index`；需要选择 collection 字体并使用合法范围
  内的 face 索引。
- `font_registry` 的 face 越界或字体损坏会让整个操作失败并保留旧状态，不会半提交。
- Web 显式注册表支持 `VariationKey` 实例；只有 variable font 的 `fvar` 声明轴
  且值落在 `[min, max]` 内才接受。非有限值、重复 tag、未知轴、越界值或对
  非 variable 字体请求 variation 都会 fail closed，保留旧 catalog/revision。
- JS 边界的 variation tag 为四字节大端整数（`"wght"` = `0x77676874`），
  tag/value 数组必须等长；Win32/X11 locator 会自动把已验证 `fvar` 命名实例
  展开进 catalog，并按 `wght`/`wdth`/`ital`/`slnt` 投影选择元数据；损坏的
  命名实例表不会阻断默认 face。真实系统 variable font 的运行验收仍为
  **NOT VERIFIED**。
- TTC 的 face 1 与 CFF OTC 的 face 0/1 已在测试中验证解析、shape 与
  rasterization；但平台 locator 发现真实系统 CFF OTC 仍未验收
  （**NOT VERIFIED**）。
- 非零 face 的真实 Web/平台 runtime 验收仍未完成，应报告为 **NOT VERIFIED**。

## 5. 无障碍、脱敏与主题

### 5.1 读屏器读不到或语义不完整

- 确认已启用 `a11y`，而不是只在代码里构造了 `Semantics`。
- 确认当前平台有对应适配器：Windows UIA、Linux X11 AT-SPI、Web ARIA 镜像；
  原生 Wayland 需同时启用 `wayland,a11y` 才启用实验性主窗口 AT-SPI（surface-local
  bounds、无独立弹层根）；macOS 没有已实现后端。
- 检查控件的 `label`、角色、状态（disabled/selected/checked/expanded/value）、
  焦点与虚拟子节点映射是否符合 [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)。
- **已知限制**：原生 AccessKit 已映射文本 selection/caret；Web 只读 ARIA 镜像
  不复制选区，选区由隐藏原生输入代理持有。
- 真实读屏器（Narrator、Orca、浏览器读屏器）未在当前版本重验，均为
  **NOT VERIFIED**；Wayland AT-SPI 也尚未在真实 GNOME/KDE/Orca 验收，旧
  `0.14.0` 验收材料已归档，不能当作当前版本证据，见
  [A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md)。

### 5.2 敏感字段仍暴露内容

- 确认控件语义设置了 `sensitive: true`（通过控件的语义/构建器 API），而不是只把
  值改成星号显示。框架会在 AccessKit 与 Web ARIA 出口做最后一道脱敏。
- 不要把秘密放入 `label`、公开属性表或自定义动态字段；`sensitive` 节点会限制
  值/参数表/描述关系的导出，但业务自己写入公开 label 的文本无法被框架猜测。
- 如果发现脱敏遗漏，应保留最小复现（控件类型、语义字段、平台/feature），不要
  在公开 issue/日志中打印真实敏感值。

### 5.3 系统主题变化后没有自动跟随

先确认应用是否选择了实时模式：

```rust
let options = y901::Options::new("App", 800, 600)
    .theme_mode(y901::ui::theme::ThemeMode::System);
```

只有 `.theme_mode(ThemeMode::System)`（post-0.15.0 实验性）会注册/轮询系统信号：
Windows 看 `WM_SETTINGCHANGE`/`WM_SYSCOLORCHANGE`/`WM_THEMECHANGED`，X11 每
1 秒读 XSettings，Web 监听 `prefers-color-scheme` / `forced-colors` 的 `change`
事件。`.theme(Some(..))` 与 `.theme_mode(..)` 是后写者生效；固定主题不会跟随。

`system_theme()` 本身仍是**快照探测**：Windows 查注册表/高对比度状态，Linux X11
查环境变量并尽力读取 XSettings 主题名，Web 查媒体查询。手动调用模式下，应用需在
自己的刷新/重建时机重新调用 `system_theme()` 并解析 `ThemeMode::System`。

X11 的 `Y901_SYSTEM_THEME` / `GTK_THEME` 是显式覆盖：设置后实时模式也不会跟随
桌面设置变化。X11 没有 XSettings manager（例如裸 Xvfb）时也不会产生变化信号。

## 6. Web 构建、体积预算与 DevTools

### 6.1 Release bundle 超出体积预算

`scripts/web-build.ps1 -Profile release` 对以下包执行硬预算，超限即失败：

| Bundle | 硬预算 |
|---|---:|
| `www/pkg` | 1.75 MiB |
| `www/pkg-a11y` | 2.1 MiB |
| `www/pkg-shaping` | 2.5 MiB |
| `www/pkg-webgl` | 1.9 MiB |

**处理**：

- 检查是否无意启用了 `devtools`、`web-editable-mirror`、WebGL 或额外字体数据。
- 对照 [PERFORMANCE.md](PERFORMANCE.md) 与 [runbooks/web.md](runbooks/web.md)
  确认构建配置；除非同步更新版本级性能基线并重新评审，否则不要修改预算数字
  或删除门禁来“修复”。
- `-Profile dev` 仅报告大小并输出 `SKIP_RELEASE_BUDGET`，不能作为发布体积通过
  的证据。
- `www/pkg-a11y-editable`（`-EditableMirror`）是实验性包，不在预算矩阵内；不能用
  它替代 `www/pkg-a11y` 的 release 验证。
- 已有可选的无头 Chrome 启动/首帧、ARIA DOM+AXTree 与
  WebGL2/SwiftShader smoke；真实 GPU、IME、真实输入、跨浏览器和真人读屏器
  验收仍为 **NOT VERIFIED**。

### 6.2 `-DevTools` 与 release 组合失败

脚本会直接抛出：

```text
不能用 -Profile release 搭配 -DevTools：调试导出只能存在于 dev/测试构建中。
```

这是有意门禁：DevTools 会导出调试诊断接口，不能进入发布产物。本地调试与测试
构建可以使用 `-DevTools`，但发布必须使用不带该开关的 `-Profile release`。

### 6.3 `wasm-bindgen` 找不到或版本不匹配

`scripts/web-build.ps1` 使用与 workspace `Cargo.lock` 精确匹配的
`wasm-bindgen` CLI；自动发现只接受精确版本候选，显式 `WASM_BINDGEN` 指向不同
版本时会硬失败。按 [runbooks/web.md](runbooks/web.md) 准备匹配版本的 CLI，
不要用不匹配版本手动拼接产物。

### 6.4 离线解析失败或缺少 wasm32 目标

- 脚本默认向 Cargo 传 `--offline`；依赖未缓存时需在允许联网的环境显式使用
  `-Online` 或设置 `Y901_ONLINE=1`。
- 缺少 `wasm32-unknown-unknown` 目标时先安装目标，再重新运行构建；仅有本机默认
  target 的编译通过不能代表 wasm 验证通过。
- 构建产物写入 `www/pkg*`，属于生成目录，不要提交到版本库。

## 7. Cargo 锁定、MSRV 与 target/cache

### 7.1 `--locked` 失败

**原因**：`Cargo.toml` 与 `Cargo.lock` 不一致，或本地依赖解析需要更新锁文件。

**处理**：

- 仅做验证时不要手动修改 `Cargo.lock`；报告准确的失败命令和退出码。
- 若确实需要依赖变更，应由授权任务更新 manifest 与锁文件，并重新运行 feature
  graph、零 C 守卫和完整测试。
- 临时去掉 `--locked` 可能静默改写锁文件，不适合作为发布前验证方式。

### 7.2 工具链版本错误

仓库要求 Rust `1.92`（工具链固定 `1.92.0`）、edition `2021`。使用较旧工具链时
可能出现语法、标准库或依赖解析错误。检查：

```powershell
rustc --version
rustup show
```

在开发环境安装/切换到符合 MSRV 的工具链后再复现；不要在未确认原因时修改
MSRV 或为单个错误降低依赖要求。

### 7.3 旧 target/cache 导致结果不一致或磁盘不足

- 不同 feature、target、profile 的产物可能混在同一 `target/` 中；验证任务应设置
  独立的 `CARGO_TARGET_DIR`。
- `os error 112`、`no space on device`、链接器输出失败等磁盘错误属于环境问题，
  不是源码缺陷；先检查磁盘剩余空间，再决定是否清理**本任务明确拥有的**临时
  构建目录。
- 不得删除其他任务的 target、Cargo registry/cache、fixture 或源码来释放空间。
- 当前仓库的 `www/pkg*` 与 `target*` 属于生成内容；如使用自定义 target，请保留
  在其他验证/审计可识别的独立位置。

## 8. `y901::app` 实验性行为排查

`y901::app` 是实验性声明式应用层，v1 能力已实现，但行为有明确边界：

- v1 默认在消息处理后**重建整棵根树**，并通过状态迁移保留焦点、输入框选区与滚动
  等状态；控件自己打开的 popup/overlay 不属于迁移状态，重建时会关闭。需要持久
  弹层或细粒度局部更新时使用 retained-mode。
- 初始化消息若依赖循环，达到 64 轮仍未清空会返回
  `AppError::InitMessageLimitExceeded { max_rounds: 64 }`；`AppHost::try_new*`
  返回该错误，兼容入口 `AppHost::new*` 则 panic。确保 `init` 中投递的消息最终收敛。
- 树内显式 ID 必须唯一；重复 ID、重复命令名和多个
  `custom_with_commands` 回退在 `AppHost::try_new*` 中返回对应 `AppError`，
  在 `AppHost::new*` 中 panic。运行期重建失败不会替换旧树，应通过
  `AppHost::take_error()` 观察错误。
- 重建期间进行中的 IME composition 会被取消；需要稳定 IME 组合态的场景应评估
  是否继续使用 retained-mode。
- `system_theme()` 仍是快照；实时跟随必须显式使用 `Options::theme_mode(
  ThemeMode::System)`，且只覆盖内置主题。Win32 文件对话框与 Toast 通知已实现，
  但真实系统交互/显示（Toast 需注册 AppUserModelID）仍属手工验收项。多窗口
  能力依赖后端会话支持；Web 不支持桌面式多窗口会话。

## 9. 何时停止并报告

遇到以下情况时，只需记录现象、命令与退出码，不要自动修改源码或绕过检查：

- `--locked` 失败且无法确认是本地环境问题；
- 编译错误、类型不匹配、feature 转发缺失或 clippy 失败；
- 体积预算失败、导出检查失败或测试失败；
- 磁盘空间不足、工具链目标缺失或无法安装依赖；
- 发现疑似敏感信息、fixture 来源/许可证异常或绝对本机路径；
- 在不受支持平台（macOS）或未启用 `wayland` feature 的原生会话中观察到平台错误。

相关文档：

- [STATUS.md](STATUS.md)
- [PLATFORMS.md](PLATFORMS.md)
- [FEATURES.md](FEATURES.md)
- [API_STABILITY.md](API_STABILITY.md)
- [WASM.md](WASM.md) 与 [runbooks/web.md](runbooks/web.md)
- [runbooks/x11.md](runbooks/x11.md) 与 [runbooks/win32.md](runbooks/win32.md)
- [APP_LAYER.md](APP_LAYER.md)
- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [design/wayland-backend.md](design/wayland-backend.md)
- [design/macos-backend.md](design/macos-backend.md)
