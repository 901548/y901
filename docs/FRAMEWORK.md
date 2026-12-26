# Y901 架构

本文描述当前 `main` 分支的框架结构。完整的历史设计记录、测试矩阵和验证日志保存在
Git 标签 `v0.14.0`。

## 范围

Y901 是 retained-mode、跨平台、纯 Rust GUI 框架，目标是在不引入 C/C++ 依赖的前提下
提供桌面和浏览器可用的通用控件、布局、文本、输入和无障碍基础。

核心承诺：

- Win32/D3D11、X11/EGL-GLES3、Web/WebGL2 共用一套控件与渲染模型。
- 软件渲染和 GPU 渲染共用同一份场景描述。
- 等宽 `CellGridEngine` 与比例 `ProportionalEngine` 共存。
- `y901` 是用户依赖的单一入口；子 crate 是实现细节。

## Crate 分块

| 层 | 责任 |
|---|---|
| `y901` | facade、prelude、`create_runtime()`、feature 转发 |
| `y901-core` | 区间集合、Unicode 宽度等纯数据原语 |
| `y901-ui` | `Widget`、`UiTree`、布局、事件、主题、动画、语义树 |
| `y901-widgets` | 通用控件组合 |
| `y901-render` | 软光栅器、GPU 场景录制、TTF、图集、文本引擎 |
| `y901-a11y` | `Semantics` → AccessKit / 隐藏 ARIA 的无障碍映射 |
| `y901-runtime` | `Host`、运行时、窗口会话、帧和字体契约 |
| `y901-backend-win32` | Win32、D3D11、IME、DPI |
| `y901-backend-x11` | X11、可选 EGL/GLES3、软件上屏 |
| `y901-backend-wayland` | 实验性原生 Wayland（`xdg-shell` + `wl_shm` + XKB keymap/Compose 输入 + 机会式 `wp_cursor_shape_v1`（回退 `wl_pointer.set_cursor`）+ UTF-8 文本剪贴板；opt-in） |
| `y901-backend-web` | wasm32、Canvas 2D、可选 WebGL2 |
| `y901-shell` | 平台选择、运行时组合和系统集成适配 |
| `y901-extras` | 可选的子系统扩展，当前包括终端 |

`y901-a11y` 由 `a11y` feature 启用；Windows UIA、Linux AT-SPI 与 Web 隐藏 ARIA
镜像分别由对应平台后端接线。

依赖方向必须保持单向：上层可以依赖下层，下层不得反向依赖控件或平台后端。
`ARCHITECTURE_BLOCKS.md` 记录允许的依赖边。

## 应用模型

应用通常由三部分组成：

1. **Host**：持有业务状态，处理应用命令、idle、定时器和窗口会话事件。
2. **UiTree**：持有控件树、布局缓存、焦点、弹层和语义快照。
3. **Runtime**：把平台窗口、输入、帧调度和渲染后端接到同一事件循环。

在 retained-mode 之上还提供实验性的声明式应用层 `y901::app`（`App`、`Cx`、
`Element`、`AppHost`、`run_app`）。它负责消息、命令、任务与多窗口会话，但仍属于
0.x 实验 API，不替代 `UiTree` 与 `Widget` 契约。详见
[APP_LAYER.md](APP_LAYER.md) 与 [API_STABILITY.md](API_STABILITY.md)。

入口：

```rust
let runtime = y901::create_runtime();
runtime.run(Box::new(host), Box::new(build_tree), options)?;
```

平台选择发生在 facade/shell 内部。应用代码不应出现平台 `#[cfg]` 分支。

## Widget 契约

控件通过 `Widget` trait 参与框架生命周期：

- `id` / `role`：稳定身份与语义角色。
- `visibility`：`Visible`/`Hidden` 控制显示与交互；`Hidden` 保留布局占位但
  不绘制、不命中、不可聚焦、不接收事件，整棵子树随之隐藏。
- `measure` / `arrange`：内在尺寸和最终矩形。
- `rect` / `render`：绘制自身。
- `event`：处理输入并声明 `Redraw` / `Relayout`。
- `semantics`：向 AccessKit/ARIA 暴露角色、名字、值、动作和状态。
- `release_textures`：上报可回收纹理。

控件不直接持有 `UiTree`。跨层协作通过事件返回值和 `Command` 完成。

## 帧生命周期

一帧通常经历：

1. Platform 收集输入和窗口事件。
2. Runtime 派发到 `Host` 或 `UiTree`。
3. 控件返回失效结果；树合并脏区或请求布局。
4. Layout 在需要时重新测量和定位。
5. Render 录制场景并提交给软件或 GPU 后端。
6. Presentation 完成上屏、语义快照和统计更新。

静止帧不应重绘。弹层、动画、光标闪烁和后台任务必须显式产生失效。

## 布局

布局基于约束求解，而不是字符网格：

- `min_content` / `max_content` 表示控件内在尺寸。
- Flex/Grid 先测量子项，再按约束定位。
- 百分比、最小/最大尺寸、gap、padding、border 参与同一套计算。
- DPI 变化触发重新布局。
- `LayoutCache` 的 fresh 条件包含 constraints、layout_version、dirty、scale bits 与 font_revision；DPI/字体变化按 identity 惰性失效，不依赖全局清空。
- 文本换行后的高度必须回填给父容器，不能裁剪。

`CellGridEngine` 只是文本度量策略，不是布局系统本身。

## 渲染

`RenderCtx` 是控件绘制 API。后端共享的场景包含矩形、圆角、渐变、图片、字形实例和
裁剪栈。

- **软件路径**：CPU 光栅化、字形 atlas、脏矩形更新。
- **桌面 GPU**：D3D11 或 EGL/GLES3 实例化绘制。
- **Web GPU**：WebGL2 实例化绘制；上下文丢失时重建资源。

渲染后端不允许绕过 `RenderCtx` 直接读取控件状态。

Win32 的 D3D11 初始化/设备丢失由 D3D 路径处理，WARP 属于 D3D 内部回退；CPU
`SoftBackend` 只在显式配置或 `Y901_FORCE_SOFT` 时启用，不是 D3D 失败后的自动
切换。X11 在 EGL/GLES3 初始化、surface resize 或提交失败后由 CPU 软件上屏保底，
并按 250ms / 500ms / 1000ms 有界退避最多重试 3 次；第 4 次连续失败后固定 CPU。
成功提交帧后失败预算清零；`Y901_FORCE_SOFT`、WSL D3D12 安全守卫与非 ES3 上下文
不进入重试。真实驱动恢复尚未在本轮硬件上验收。

## 文本

文本管线由 `TextLayoutEngine` 契约统一：

- `measure`：宽、高、行数和首基线。
- `layout`：行盒、簇范围、基线和宽度。
- `caret_position` / `cluster_at`：光标矩形与点击定位。
- `selection_rects`：跨行选择返回每行矩形。
- `baseline_offset`：混排基线对齐。

两种策略：

| 策略 | 用途 |
|---|---|
| `CellGridEngine` | 等宽兼容、终端类工具、固定 cell 性能优势 |
| `ProportionalEngine` | 比例字形、shaping、bidi、字素簇光标 |

`ProportionalEngine` 使用 rustybuzz、unicode-bidi、unicode-linebreak 和
unicode-segmentation，按文本/样式/宽度/feature 缓存行盒。详见 `TEXT_PIPELINE.md`。

字体资源与 face identity 由 `y901-render::backend_font` 提供（`FontResourceId`、
`ResolvedFaceId`、`FaceSlot` 等），`GlyphKey` 使用解析后的 face identity，而不是
把 fallback chain slot 混进 collection face index。`font_engine/fallback.rs` 提供
私有的 grapheme 级 fallback resolver，并接入 shaped Soft/Win32 路径；
私有 `DirectWriteFontLocator` 与 Linux `font_locator` 已接入 Win32/X11 自研引擎
生产构造路径，只构建请求字族与 `FontPolicy` 回退字族的 catalog，失败时回退旧
字体路径。`text/mapping.rs` 是 shaped 布局内部使用的私有 multi-fragment
mapping/ownership 校验，不是公开 API，也不代表完整生产 fallback 已交付。详见
[TEXT_PIPELINE.md](TEXT_PIPELINE.md)。

## 输入与命令

输入先经过焦点、弹层捕获和快捷键路由，再进入控件。控件发 `Command`，应用在
`Host::command` 中决定状态变化。

框架命令与应用命令分离，避免控件直接调用业务逻辑。跨窗口操作由窗口会话句柄完成。

命令随产生它的树代际一起入队。`UiTree::replace_root` 切换命令代际，并丢弃旧树在
失焦、卸载期间产生但尚未消费的命令；旧代 `Command::Node` 也不会再触发级联。
`UiTree::drain_commands` 只消费当前主树代际的命令，新树产生的命令不受影响。

## 无障碍

`Widget::semantics` 是唯一语义来源。启用 `a11y` 后：

- Windows 映射到 UIA。
- Linux 映射到 AT-SPI。
- Web 建立隐藏 ARIA 镜像。

Web 镜像不复制敏感原生 input 的 `value`，只维护可访问角色、名字、状态和活动项。
原生 AccessKit 出口已映射文本 selection/caret（`TextRun` +
`SetTextSelection`）；Web 只读 ARIA 镜像不复制选区，选区由隐藏原生输入代理持有。
真实 Windows Narrator、Linux Orca 与浏览器读屏器验收仍是 **NOT VERIFIED**。

## 平台后端

- Windows：Win32 窗口、D3D11、DirectWrite 可选路径、IME、DPI。
- Linux：X11 协议、运行期加载 EGL/GLES3，失败时软件上屏。
- Web：单 canvas、Pointer Events、隐藏 input IME、Canvas 2D 或 WebGL2。

生产边界：Win32 原生通知（WinRT Toast，需 AUMID）与文件对话框已实现（真实交互仍为
手工验收项）；系统主题实时跟随是 `Options::theme_mode(ThemeMode::System)` 的
opt-in 能力且只覆盖内置主题，完整触摸/笔/Raw Input 尚未实现；X11 已支持
死键/Compose 序列（系统 Compose 表 + 内置西欧后备）与私有 XKB 协议多 group
布局切换（Xvfb 测试通过，真实桌面布局切换未验收），X11 GPU 虽有有界重试但真实
驱动恢复未验收；Win32/X11
自研引擎已接入字体 locator，Win32/X11 系统字体热刷新与 X11 `set_font` 已实现，
但 X11 真机运行、完整 deterministic fallback、平台 locator 发现真实系统 CFF
OTC 和完整彩色字形仍未验收。
`system_theme()` 仍是快照。

macOS 后端未实现。未启用 `wayland` feature 时，Wayland 桌面通过 XWayland 使用
X11 后端；原生 Wayland 是 opt-in 实验性后端，已接入私有纯 Rust XKB keymap 与
dead-key/Compose，但完整 IME、非 Latin 布局和真实桌面多布局切换等仍有缺口，见
[design/wayland-backend.md](design/wayland-backend.md)。

## 零 C 约束

发布依赖中不得出现要求编译 C/C++ 源码的 build script 或未白名单的 `-sys` crate；
harfbuzz-sys、freetype-sys、skia 等绑定同样禁止。`windows-sys` 等平台 ABI 绑定
在白名单内，它们声明系统 API 但不编译 C 源码。字体解析、整形、断行和 bidi 全部
使用纯 Rust crate。守卫测试为 `crates/y901-shell/tests/no_c_deps.rs`，当前结论与
历史基线见 [ZERO_C_PROOF.md](ZERO_C_PROOF.md)。

## 已知限制

- shaping 默认关闭，等宽兼容路径仍是默认文本行为。
- 彩色字形支持不完整。
- 语言相关连字符断词和逐脚本穷尽的排版验证未完成；基础两端对齐
  （`TextAlign::Justify`）已实现。
- Web 是 T3，真人读屏器、部分剪贴板权限和浏览器弹层仍有限制。
- 系统主题自动跟随仅覆盖内置主题且需 opt-in；X11 真实桌面/硬件 XKB 多 group
  布局切换与真实 GPU 恢复验收未完成；原生 Wayland 实验性后端的剪贴板仅支持
  UTF-8 文本，完整 IME、
  非 Latin 布局、真实桌面多 group/多布局切换、无障碍等仍有缺口，指针光标已接入
  机会式 `wp_cursor_shape_v1` 并保留客户端 Xcursor 主题/六种内置形状回退，但真实
  compositor 协议路径、真实桌面主题视觉与高 DPI 未验证，macOS
  后端未实现；真实平台读屏器验收未完成。
- API 仍是 0.x。
