# Feature 矩阵与依赖边界

> 版本基线 / Version baseline: `0.16.0`

> 当前事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）。本文描述当前 `0.16.0` 的 feature 合同；
> 发布状态见 [STATUS.md](STATUS.md)，API 稳定性规则见
> [API_STABILITY.md](API_STABILITY.md)。

Y901 的可选能力全部采用显式 feature。默认构建只保留通用 GUI 核心路径；复杂
文本 shaping、无障碍、终端、开发者工具和 Web 专用能力不会在未声明时进入依赖图。

## 1. 基本原则

1. **默认 feature 为空**：所有 `y901*` crate 的默认 feature 集合都为空（显式
   `default = []`，未声明 `default` 的 crate 默认集合同样为空）。
2. **facade 显式转发**：普通应用只依赖 `y901`，由 facade 转发到 `y901-shell`
   与更下层 crate；不需要用户为了常见组合直接依赖平台后端。
3. **平台隔离**：Win32、X11、Wayland、Web 后端是目标条件依赖，不能因为
   feature 名称被转发而在其他目标平台编译。
4. **feature 是公开合同**：新增、删除、重命名或改变转发目标，都要同步更新本文
   与 feature graph 守卫，并按 [API_STABILITY.md](API_STABILITY.md) 记录迁移。
5. **锁文件不是编译图**：`Cargo.lock` 中出现的包（尤其是可选依赖）不代表默认
   构建会编译它们；依赖图以 `cargo tree` / `scripts/check-feature-graph.ps1`
   的实际解析结果为准。

## 2. Feature 一览

表中“转发链”以 facade `y901` 为入口；`->` 表示 feature 转发，`=>` 表示启用
可选依赖或编译对应实现。

| Feature | 入口 | 转发链与实际效果 | 默认 |
|---|---|---|---|
| `default` | 所有 `y901*` crate | 空 feature 集；不启用 shaping、a11y、terminal、WebGL 或 Web 可编辑镜像 | 开启（空） |
| `shaping` | `y901`、`y901-shell`、`y901-render`、各平台后端、`y901-widgets`（仅测试） | `y901/shaping -> y901-render/shaping + y901-shell/shaping`；`y901-shell/shaping -> y901-render/shaping + y901-backend-win32/shaping + y901-backend-x11/shaping + y901-backend-wayland?/shaping + y901-backend-web/shaping`；`y901-render/shaping => dep:rustybuzz`；各后端 `shaping -> y901-render/shaping` | 关 |
| `a11y` | `y901`、`y901-shell`、平台后端、`y901-a11y`（平台适配器） | `y901/a11y -> dep:y901-a11y + y901-shell/a11y`；`y901-shell/a11y -> win32/a11y + x11/a11y + wayland?/a11y + web/a11y`；`win32/a11y -> dep:y901-a11y + y901-a11y/windows-uia => dep:accesskit_windows + dep:windows`；`x11/a11y`、`wayland/a11y` -> `dep:y901-a11y + y901-a11y/unix-atspi => dep:accesskit_unix`（Cargo 包别名，实际包为固定 `nexaccess-unix 0.3.11`）；`web/a11y => dep:y901-a11y`（隐藏 ARIA 镜像） | 关 |
| `terminal` | `y901` | `y901/terminal => dep:y901-extras`；启用终端控件、Grid、VT 与 PTY 能力 | 关 |
| `extras` | `y901` | `y901/extras -> y901/terminal`；历史兼容别名 | 关 |
| `devtools` | `y901`、`y901-shell` | `y901/devtools -> y901-shell/devtools`；shell 向 native 转发 `desktop-debug`，并在 wasm32 编译 Web 调试导出 | 关 |
| `desktop-debug` | `y901-shell`、`y901-runtime`、Win32/X11 后端（**facade 不直接暴露**） | `y901-shell/desktop-debug -> y901-runtime/desktop-debug + win32/desktop-debug + x11/desktop-debug`；`y901-runtime/desktop-debug` 启用原生 DebugProbe/Inspector 相关接口。普通应用应通过 `y901/devtools` 间接开启 | 关 |
| `webgl` | `y901`、`y901-shell`、`y901-backend-web` | `y901/webgl -> y901-shell/webgl -> y901-backend-web/webgl`；仅 wasm32 生效，为 Web 提供可选 WebGL2 上屏；桌面目标不启用 Web 后端，因此无桌面效果 | 关 |
| `web-editable-mirror` | `y901`、`y901-shell`、`y901-backend-web` | `y901/web-editable-mirror -> y901-shell/web-editable-mirror`；`y901-shell/web-editable-mirror -> a11y + y901-backend-web/web-editable-mirror`；`y901-backend-web/web-editable-mirror -> a11y`。实验性 Web 可编辑 ARIA 镜像，隐含 `a11y`；桌面不编译镜像代码，但仍会通过 `a11y` 转发启用桌面无障碍桥 | 关 |
| `wayland` | `y901`、`y901-shell` | `y901/wayland -> y901-shell/wayland -> dep:y901-backend-wayland`；仅 Linux 目标编译；默认 Linux 后端仍是 X11，只有显式 `Y901_BACKEND=wayland` 或“仅有 `WAYLAND_DISPLAY` 且启用本 feature”时选择原生 Wayland。`y901-backend-wayland` 本身不声明同名 `wayland` feature（只有空 `default`、`shaping` 与 `a11y`），由 shell 按需启用可选依赖 | 关 |
| `windows-uia` | `y901-a11y` | `y901-a11y/windows-uia -> dep:accesskit_windows + dep:windows`；仅 Windows UIA 适配器，由 Win32 后端的显式 `a11y` feature 启用 | 关 |
| `unix-atspi` | `y901-a11y` | `y901-a11y/unix-atspi -> dep:accesskit_unix`；实际包为精确固定的 `nexaccess-unix 0.3.11`，仅 Linux AT-SPI 适配器，由 X11/Wayland 后端的显式 `a11y` feature 启用 | 关 |

### 2.1 `shaping`

- 为复杂文本提供 shaped 文本路径（`rustybuzz` 与 Unicode Bidi 相关能力由
  `y901-render` 提供）。
- 默认构建不包含 `rustybuzz`；未启用时保持原有兼容文本路径。
- `y901-shell/shaping` 同时转发到所有后端的 shaping feature；Wayland 使用
  `y901-backend-wayland?/shaping`（弱转发），因此只开 `shaping` 不会顺带启用
  Wayland 后端。具体后端只在对应目标平台编译。
- `y901-widgets/shaping` 是独立的**测试用** feature，详见 §4。

### 2.2 `a11y`

- `y901/a11y` 同时启用 `y901-a11y` 与 shell 转发；每个平台后端只连接宿主对应的
  AccessKit 适配器：Windows `accesskit_windows`，Linux `accesskit_unix`，
  Web 将语义树映射到隐藏 ARIA 镜像。
- 后端 crate 的 `a11y` feature 显式同时包含 `dep:y901-a11y` 与对应的
  `y901-a11y/windows-uia` 或 `y901-a11y/unix-atspi`，因此不会生成额外的隐式
  `y901-a11y` feature；`y901-a11y` 只公开空 `default`、`windows-uia` 与
  `unix-atspi`。
- Linux 的 `accesskit_unix` 是 Cargo 包别名，实际固定为 crates.io 上的
  `nexaccess-unix 0.3.11`（基于 `zbus 6.9.0`），用于避开上游 `zbus 5.19`
  的 `RUSTSEC-2026-0724`；它仍保持原 `accesskit_unix::Adapter` 源码路径，
  待官方 AccessKit 支持 `zbus >= 6.9` 后评估回切。详见
  [DEPENDENCIES.md](DEPENDENCIES.md)。
- Linux 原生 Wayland 只有同时启用 `wayland,a11y` 时才编译实验性 AT-SPI
  适配器（由 shell 弱转发）；仅启用 `a11y` 不会顺带启用 Wayland 后端。该路径
  仅覆盖主 surface、使用 surface-local 物理像素 bounds，真实 GNOME/KDE/Orca
  验收仍为 **NOT VERIFIED**。
- 默认构建不引入 `accesskit`、`accesskit_windows`、`accesskit_unix` 或
  `nexaccess-unix`。
- 已知边界：原生 AccessKit 已映射文本 selection/caret（`TextRun` +
  `SetTextSelection`），Web 只读 ARIA 镜像不复制选区；`sensitive` 节点有脱敏
  处理，但敏感数据不能放进公开 label 或任意动态属性。真实读屏器验收未在当前
  版本重验。

### 2.3 `terminal` 与 `extras`

- `terminal` 启用可选 crate `y901-extras`（终端控件、Grid/VT/PTY 能力）。
- `extras` 是 `terminal` 的兼容别名；两者同时启用不会产生额外语义。
- 默认依赖图不包含 `portable-pty` 或 `y901-extras`。

### 2.4 `devtools` 与 `desktop-debug`

- facade `y901` 只暴露 `devtools`，不存在用户可直接指定的 `desktop-debug`
  feature；`devtools` 在 `y901-shell` 中转发到 `desktop-debug`，并在 wasm32
  编译 Web 调试导出。
- 这些能力面向本地调试与测试。生产 Web release **禁止**启用 `-DevTools`；
  原生发布构建也不应启用 `devtools`/`desktop-debug`。
- `desktop-debug` 仅对非 wasm32 的原生目标生效；Web 调试导出由 shell 的
  `devtools` 控制。

### 2.5 `webgl`

- `webgl` 经 `y901` → `y901-shell` → `y901-backend-web` 转发。
- 仅 wasm32 使用；Web 后端在缺少可用 WebGL2 上下文时回退 Canvas2D 路径。
- 桌面目标没有 Web 后端，启用该 feature 不会给桌面渲染增加 WebGL 代码或效果。
- 真实浏览器 WebGL2/上下文丢失验收为 **NOT VERIFIED**。

### 2.6 `web-editable-mirror`

- 状态：**Experimental**。用于实验性 Web 单行/多行可编辑 ARIA 镜像验收，
  不属于默认发布路径。
- 转发链为 `y901` → `y901-shell` → `a11y` 与
  `y901-backend-web/web-editable-mirror`；后端 feature 进一步依赖 `a11y`。
- 桌面目标不会编译 Web 可编辑镜像实现，但由于 shell feature 显式包含
  `a11y`，桌面构建仍可能因启用该 feature 而带入桌面无障碍桥；不要把
  “桌面忽略”理解为完全不产生任何 feature 副作用。
- `www/pkg-a11y-editable` 不在 release 体积预算矩阵内，不能替代默认发布包的
  体积门禁证据。

### 2.7 `wayland`

- 状态：**Experimental**。仅 Linux；启用后编译 `y901-backend-wayland`，使用
  纯 Rust `wayrs-client`/`wayrs-protocols`，不编译 C/C++ 源码。
- 默认 Linux 行为不变：仍选 X11。`Y901_BACKEND=wayland` 显式请求原生 Wayland；
  只有 `WAYLAND_DISPLAY` 存在且 `DISPLAY` 不存在时才自动选择。
- `DISPLAY` 与 `WAYLAND_DISPLAY` 同时存在时选 X11/XWayland；想用原生 Wayland
  必须显式指定。未编译本 feature 时显式请求 Wayland 返回可读错误，不静默回退。
- 能力与缺口见 [design/wayland-backend.md](design/wayland-backend.md)。不要把
  实验性窗口/`wl_shm`/基础 seat、基础原生 `xdg_popup`（无 grab）、私有 XKB
  keymap 与 dead-key Compose、UTF-8 文本
  剪贴板/机会式 `wp_cursor_shape_v1`（客户端 Xcursor 回退）/`wp_presentation`
  反馈诊断等同于完整 Wayland 桌面支持；
  完整 IME、非 Latin 布局、真实桌面多布局切换、AT-SPI 无障碍与自适应帧调度等
  仍未实现或验收。同时启用 `wayland,a11y` 会启用实验性主窗口 AT-SPI 适配器
  （surface-local 物理像素 bounds、`wl_keyboard` 焦点与直接动作回派，无
  `xdg_popup` 独立根）；真实 GNOME/KDE/Orca 验收仍为 **NOT VERIFIED**。

## 3. 默认依赖图与平台隔离

### 3.1 默认 `y901` 保证

在默认 feature 下，`y901` 的正常依赖树不包含：

- `rustybuzz`
- `accesskit`、`accesskit_windows`、`accesskit_unix`、`nexaccess-unix`
- `portable-pty`
- `y901-extras`
- `y901-backend-wayland`、`wayrs-client`、`wayrs-protocols`

这些包仍可能出现在 `Cargo.lock` 中（作为其他 feature 或 workspace 的锁定信息），
但不会被默认解析进 `y901` 的编译依赖图。

### 3.2 目标条件依赖

- `y901` 与 `y901-shell` 对 `y901-backend-win32` 的依赖绑定
  `target_os = "windows"`。
- 对 `y901-backend-x11` 的依赖绑定 `target_os = "linux"`。
- `y901-shell` 对 `y901-backend-wayland` 的可选依赖绑定 `target_os = "linux"`；
  只有启用 `wayland` feature 才解析。
- 对 `y901-backend-web` 的依赖绑定 `target_arch = "wasm32"`。
- wasm32 默认依赖树不包含 Win32/X11 后端、`windows-sys`、`rustybuzz`、
  `accesskit`、`portable-pty`、`y901-extras`，也不包含 Wayland 后端与
  `wayrs-*`。
- wasm32 同时启用 `shaping,a11y,webgl,web-editable-mirror` 时，应包含
  `y901-backend-web`、`rustybuzz` 与 AccessKit，仍不包含 Win32/X11 后端、
  `windows-sys`、`accesskit_windows`、`accesskit_unix`、`nexaccess-unix`、
  Wayland 后端或 `wayrs-*`。wasm32 启用 `wayland` feature 也不会编译 Linux 后端。

## 4. `y901-widgets/shaping` 的测试语义

`crates/y901-widgets/Cargo.toml` 中声明了：

```toml
shaping = ["y901-render/shaping"]
```

但 `y901-render` 在 `y901-widgets` 中只是 **dev-dependency**。因此：

- 这个 feature 用于 `y901-widgets` 的集成测试接入真实 shaping 后端；
- 它**不是**生产应用的 shaping 转发入口，也不能把 `y901-widgets/shaping`
  当作“启用桌面运行时 shaping”的方式；
- 生产路径的 shaping 由 `y901` → `y901-shell` → 各后端/渲染层转发，见 §2.1；
- CI 会以 `--features shaping` 运行 `y901-widgets` 的库测试来覆盖这一测试语义。

## 5. docs.rs 元数据

各 crate 的 `package.metadata.docs.rs` 只决定 docs.rs 上展示 API 时启用的 feature，
**不改变默认 feature，也不改变用户构建**。

| Crate | docs.rs 配置摘要 |
|---|---|
| `y901` | `features = ["shaping", "a11y", "terminal", "devtools"]` |
| `y901-shell` | `features = ["shaping", "a11y", "desktop-debug"]` |
| `y901-render` | `features = ["shaping"]` |
| `y901-a11y` | `features = ["unix-atspi"]` |
| `y901-backend-web` | 默认目标 `wasm32-unknown-unknown`；`features = ["a11y", "web-editable-mirror", "webgl", "shaping"]` |
| `y901-backend-win32` | 默认目标 `x86_64-pc-windows-msvc`；`features = ["a11y", "shaping", "desktop-debug"]` |
| `y901-backend-x11` | `features = ["a11y", "shaping", "desktop-debug"]` |
| `y901-backend-wayland` | `features = ["shaping", "a11y"]`（仅 Linux；`a11y` 为实验性 AT-SPI） |
| `y901-core`、`y901-extras`、`y901-runtime`、`y901-ui`、`y901-widgets` | `all-features = true` |

## 6. Web 体积预算与构建门禁

Web release 构建由 `scripts/web-build.ps1 -Profile release` 执行。脚本会校验入口
导出，并对下面四个发布包执行 wasm 体积硬预算；超限直接失败：

| Bundle | 硬预算 |
|---|---:|
| `www/pkg` | 1.75 MiB |
| `www/pkg-a11y` | 2.1 MiB |
| `www/pkg-shaping` | 2.5 MiB |
| `www/pkg-webgl` | 1.9 MiB |

补充规则：

- `-Profile release` 默认使用 `opt-level=z`、`LTO=fat` 与 `codegen-units=1`；
  预算按 2026-12-26 的 0.16 实测体积重设，保留约 15–20% 回归余量。
- 实验性 `www/pkg-a11y-editable` 由 `-EditableMirror` 单独构建，**不在**上述
  release 预算矩阵内。
- `-Profile dev` 只报告实际大小并打印 `SKIP_RELEASE_BUDGET`，不能作为发布证据。
- `-Profile release` 不能与 `-DevTools` 组合；脚本会直接失败，防止调试导出混入
  发布包。
- 默认构建向 Cargo 传 `--offline`；需要网络解析时显式使用 `-Online` 或
  `Y901_ONLINE=1`。
- 脚本解析与 workspace 锁文件版本匹配的 `wasm-bindgen` CLI；找不到或版本不一致
  会硬失败。默认会把 `CARGO_TARGET_DIR` 指向仓库 `target/`，做独立验证时建议显式
  设置专用 target 目录。
- 构建产物位于 `www/pkg`、`www/pkg-a11y`、`www/pkg-shaping`、`www/pkg-webgl`、
  `www/pkg-a11y-editable`，不进入版本控制。
- 当前已有可选的无头 Chrome 启动/首帧、ARIA DOM+AXTree 与
  WebGL2/SwiftShader smoke 脚本；真实浏览器 GPU、IME、真实输入、跨浏览器与
  真人读屏器验收仍为 **NOT VERIFIED**，自动 smoke 不能替代这些验收。

详细构建与运行步骤见 [WASM.md](WASM.md)、[runbooks/web.md](runbooks/web.md)；
体积基线说明见 [PERFORMANCE.md](PERFORMANCE.md)。

## 7. 测试与验证方法

以下是检查 feature 合同与相关路径的命令模板；本文不伪造执行结果或测试数量，实际
结果应在对应变更与环境中重新记录。

### 7.1 Feature graph 守卫

```powershell
pwsh -NoProfile -File scripts/check-feature-graph.ps1
```

该脚本为只读检查，覆盖：所有 `y901*` crate 默认 feature 为空、facade/shell
转发边、默认依赖排除项、各平台 AccessKit 适配器隔离，以及 wasm32 目标条件依赖。
如果本机未安装 `wasm32-unknown-unknown`，脚本会跳过 wasm tree 检查并明确提示；
该部分应视为未完成环境验证，而不是通过。

### 7.2 组合 feature 编译

```powershell
cargo check --locked -p y901 --all-targets --features shaping,a11y,devtools
cargo check --locked -p y901-shell --all-targets --features shaping,a11y,desktop-debug
cargo check --locked -p y901 --lib --target wasm32-unknown-unknown --features shaping,a11y,webgl,web-editable-mirror,devtools
```

### 7.3 Shaping 相关测试

```powershell
cargo test --locked -p y901-render --lib --features shaping
cargo test --locked -p y901-widgets --lib --features shaping
cargo test --locked -p y901-backend-win32 --lib --features shaping
cargo test --locked -p y901 --lib --features shaping
cargo test --locked -p y901 --test text_shaping_raster --features shaping
```

Linux CI 还覆盖 X11 后端的 `shaping,a11y` 组合；当前工作树若未在对应平台运行，
应在报告中区分“编译通过”与“真实运行时 **NOT VERIFIED**”。

### 7.4 Web release 构建

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -Shaping
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl
```

多目标组合与实验性 `-EditableMirror` 的结果必须分开记录；不要用 dev 构建或
`pkg-a11y-editable` 代替 release 预算证据。

## 8. 相关文档

- [API_STABILITY.md](API_STABILITY.md)：API 分级、状态与 0.x SemVer 策略
- [DEPENDENCIES.md](DEPENDENCIES.md)：需要解释的依赖决策
- [ZERO_C_PROOF.md](ZERO_C_PROOF.md)：零 C/C++ 源码编译边界
- [PLATFORMS.md](PLATFORMS.md)：平台支持矩阵与本轮验证范围
- [WASM.md](WASM.md)：Web 导出、显式字体与 WebGL
- [runbooks/web.md](runbooks/web.md)：Web 构建与发布门禁
- [runbooks/x11.md](runbooks/x11.md)：Linux X11 运行与诊断
- [runbooks/win32.md](runbooks/win32.md)：Windows/Win32 运行与诊断
