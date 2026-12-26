# Y901 项目分块设计

> 状态：现行架构约定（2026-12-14 框架收口；2026-12-19 同步 0.15 模块与门禁）
>
> 本文定义 Y901 的**逻辑块**、依赖方向、公开契约与演进规则。
> 物理 crate 名保持稳定；逻辑块用于决定“代码应该放哪、谁能依赖谁、改哪里不会污染别处”。
> 依赖方向由 `scripts/check-architecture.ps1` 在门禁中检查。

## 1. 设计目标

Y901 是纯 Rust 通用 GUI 框架。分块首先服务于以下约束：

1. **零 C/C++ 编译依赖**：任何块都不得引入 `-sys` 或 C/C++ build script。
2. **单一入口**：应用默认只依赖 `y901`；子 crate 是实现细节和高级裁剪入口。
3. **内核平台无关**：UI、组件和渲染不能知道 Win32、X11 或浏览器 API。
4. **平台适配隔离**：操作系统调用只允许出现在对应后端 crate 与必要的应用壳中。
5. **可选能力不回流**：终端等扩展不能进入默认依赖图。
6. **块间单向依赖**：低层定义契约，高层实现或组合；禁止反向引用。
7. **物理稳定优先**：先固定逻辑边界，只有边界被实际破坏时才拆 crate 或搬模块。

## 2. 块总览

| 块 | 角色 | 物理位置 | 核心职责 | 对外契约 |
|---|---|---|---|---|
| **B0 基础块** | Foundation | `y901-core` | 纯数据原语、区间、Unicode 显示宽度 | 无 UI / 平台概念的类型与函数 |
| **B1 UI 内核块** | Kernel | `y901-ui` | Widget 模型、树、布局、事件、命令、Signal、主题、动画、语义快照、查询与失效 | `Widget`、`UiTree`、`UiEvent`、`EventCtx`、`RenderCtx`、`TextMetrics`、`Semantics` |
| **B2 渲染块** | Render | `y901-render` | 字形引擎、文本 shaping、图集、mipmap、软光栅、GPU 场景录制 | `SoftBackend`、`RenderCtx` / `TextMetrics` 实现、纹理与图集设施 |
| **B3 无障碍块** | Accessibility | `y901-a11y` | 语义树 → AccessKit / ARIA 的共同映射 | 语义树转换、动作路由、节点 id 映射 |
| **B4 组件块** | Widget Kit | `y901-widgets` | 通用控件、容器、表单组合、数据视图、反馈与浮层内容 | 具体组件类型及组件级辅助 API |
| **B5 运行期块** | Runtime | `y901-runtime` | 平台无关契约、事件翻译、窗口句柄、帧调度、渲染统计 | `Host`、`PlatformRuntime`、`RawEvent`、`EventSource`、`Presenter` |
| **B6 平台块** | Adapters | `y901-backend-win32` / `y901-backend-x11` / `y901-backend-wayland` / `y901-backend-web` | 窗口、输入、IME、DPI、上屏、剪贴板、原生弹层、平台无障碍 | 实现 B5 契约，提供各平台运行期入口；Wayland 为 opt-in 实验后端 |
| **B7 扩展块** | Extras | `y901-extras` | 终端 Grid / VT / PTY / `TerminalWidget` 等可选子系统 | 必须由 feature 显式开启的扩展 API |
| **B8 组合块** | Composition | `y901-shell` / `y901` | 应用壳、后端选择、`create_runtime()`、prelude 与门面导出 | 应用默认入口与 composition root |
| **B9 验证块** | Verification | `scripts/`、`docs/`、CI 与最小守卫 | 架构白名单、格式/编译/Clippy、文档链接、打包、wasm32 与零 C 守卫 | 不进入运行时 API；完整历史矩阵归档在 `v0.14.0` |

## 3. 依赖图

生产依赖只允许向下：

```text
y901 (facade)
└── y901-shell (composition root)
    ├── y901-runtime ── y901-ui ── y901-core
    ├── y901-widgets ── y901-ui
    ├── y901-render ── y901-ui
    └── y901-backend-{win32,x11,wayland,web}
        ├── y901-runtime
        ├── y901-render
        ├── y901-a11y (feature-gated)
        └── y901-ui

y901 --features terminal --> y901-extras --> y901-ui / y901-core
```

`y901-a11y`、`y901-render`、`y901-widgets` 与 `y901-runtime` 是 B1 之上的不同侧面，
彼此不要求互相依赖。平台后端可以依赖渲染与无障碍实现，但 UI 内核不得反向依赖它们。

## 4. 依赖白名单

门禁检查的是 `cargo metadata` 中的**生产依赖**；`dev-dependencies` 不进入发布依赖图，
但不得被公开 API 暴露。

| 消费者 | 允许的生产依赖 |
|---|---|
| `y901-core` | 无内部依赖 |
| `y901-ui` | `y901-core` |
| `y901-render` | `y901-core`、`y901-ui` |
| `y901-a11y` | `y901-ui` |
| `y901-widgets` | `y901-core`、`y901-ui` |
| `y901-runtime` | `y901-core`、`y901-ui` |
| `y901-extras` | `y901-core`、`y901-ui` |
| `y901-backend-win32` | `y901-core`、`y901-ui`、`y901-runtime`、`y901-render`、可选 `y901-a11y` |
| `y901-backend-x11` | `y901-core`、`y901-ui`、`y901-runtime`、`y901-render`、可选 `y901-a11y` |
| `y901-backend-wayland` | `y901-ui`、`y901-runtime`、`y901-render`、可选 `y901-a11y` |
| `y901-backend-web` | `y901-core`、`y901-ui`、`y901-runtime`、`y901-render`、可选 `y901-a11y` |
| `y901-shell` | B0–B6 的组合需要；平台后端必须 target-gated |
| `y901` | B0–B7 的门面导出；`extras` / `a11y` 必须 feature-gated |

新增内部依赖必须同时修改本文与 `scripts/check-architecture.ps1`，否则门禁失败。

## 5. B1：UI 内核的内部块

`y901-ui` 继续作为一个 crate，但内部按职责分块：

| 子块 | 主要模块 | 职责 |
|---|---|---|
| 数据与视觉原语 | `geometry`、`color`、`state`、`theme`、`text`、`image`、`json` | 几何、颜色、主题、字体样式、图片描述、稳定 JSON |
| 树模型 | `widget`、`tree`、`invalidate`、`query` | Widget trait、树挂载、焦点、浮层、快照、失效与查询 |
| 布局 | `layout`、`grid`、`wrap` | 约束、Flex/Grid/Stack 布局、缓存、折行 |
| 交互 | `event`、`command`、`signal`、`animation`、`timer`、`shortcut` | 事件路由、命令、响应式 Signal、动画、定时器与快捷键 |
| 文本与基础设施 | `cluster`、`text_layout`、`proportional`、`text_bidi`、`typography`、`fasthash` | 文本集群、比例/等宽布局策略、Bidi、Typography 配置/几何与内部快速哈希 |

边界规则：

- `UiTree` 拥有节点生命周期；组件不得反向持有整棵树。
- 组件间通信只通过事件、命令、Signal 或公开方法，不通过“兄弟控件指针”。
- `RenderCtx` / `TextMetrics` 是渲染注入契约；UI 内核不引用具体渲染器。
- 语义只描述“是什么、能做什么”，不包含 UIA / AT-SPI / DOM 类型。

## 6. B4：组件块的内部块

`y901-widgets` 是一个组件工具箱，不引入第二套框架。内部按用途分块：

| 子块 | 组件 |
|---|---|
| 基础展示 | `TextLabel`、`Badge`、`Image`、`ProgressBar`、`Spinner`、`Skeleton` |
| 文本输入 | `TextInput`、`TextArea`、`NumberInput` |
| 选择输入 | `Button`、`Checkbox`、`RadioGroup`、`Switch`、`Slider`、`ComboBox` |
| 容器与布局内容 | `ScrollView`、`SplitView`、`Tabs`、`Overlay`、`Popover` |
| 数据展示 | `ListView`、`Table`、`TreeView`、`RichText` |
| 菜单与浮层 | `MenuBar`、`ContextMenu`、`Tooltip` |
| 状态反馈 | `Alert`、`EmptyState`、`ErrorState` |
| 表单组合 | `FormField`、`Form`、`FormReport`、`FormValidation` |
| 共享样式 | `WidgetStyle`、`style`、`state_layout`、`triangle` |

边界规则：

- 组件只依赖 `y901-core` 与 `y901-ui` 的生产 API。
- 组件不得依赖具体平台后端或运行期。
- 组件不得自行选择软渲染 / D3D11 / WebGL；渲染差异由 B2 与 B6 处理。
- 像素测试可以 dev-depend `y901-render`，无障碍测试可以 dev-depend `y901-a11y`；
  这些依赖不能出现在公开类型签名中。

## 7. B2：渲染块的内部块

| 子块 | 主要模块 | 职责 |
|---|---|---|
| 字形管线 | `font`、`backend_font`、`font_engine`、`font_fallback`、`atlas`、`atlas_pressure`、`mip`、`sdf` | 字体资源/face identity、字形加载与回退、光栅化、图集压力、LOD、SDF |
| 文本布局 | `text` | shaping、Bidi、诊断、私有 multi-fragment mapping、集群与测量 |
| CPU 光栅 | `soft`、`supersample` | 软后端、渐变/圆角/文本绘制、超采样 |
| GPU 场景 | `gpu` | 平台无关实例流与绘制描述 |
| 渲染状态 | `render_state` | 图集/纹理/帧级共享状态 |

边界规则：

- B2 实现 B1 的 `RenderCtx` / `TextMetrics`，但不认识任何具体组件。
- B2 不依赖 runtime、widgets 或平台后端。
- GPU 场景只做平台无关录制；真正的设备对象由 B6 创建和持有。
- 字体与图片解码保持纯 Rust，不得引入 C/C++ 构建依赖。
- `font_engine/fallback.rs` 提供私有 fallback resolver 并接入 shaped Soft/Win32
  路径；`text/mapping.rs` 是 shaped 布局内部私有校验，不是公开 API。Win32
  `DirectWriteFontLocator` 与 Linux/X11 `LinuxFontLocator` 已接入各自自研引擎
  生产构造路径（请求字族加策略回退字族，失败回退旧路径）。

## 8. B5：运行期块的内部块

| 子块 | 位置 | 职责 |
|---|---|---|
| 宿主契约 | `lib.rs` 的 `Host` / `PlatformRuntime` / `EventSource` / `Presenter` | 平台后端实现的最小协议 |
| 事件翻译 | `RawEvent` + `translate` | 平台原始事件 → `UiEvent` |
| 窗口、会话与图形句柄 | `window`、`session`、`gfx` | 平台无关窗口句柄、多窗口会话与 surface 描述 |
| 异步任务 | `task` | `TaskRuntime`、取消、唤醒与消息边界 |
| 帧与诊断 | `render_stats`、`profile`、`diagnostic`、`inspector`、`debug` | 帧分段、计数器、统一诊断与 `desktop-debug` 探针 |

边界规则：

- B5 不引用任何具体后端 crate。
- B5 不依赖 widgets；应用启动所需的控件组合由 B8 完成。
- 平台后端不得把 HWND、X11 Window、Web canvas 等类型泄漏进 B1/B4 的公开 API。

## 9. B6：平台后端契约

每个平台一个 crate，互不依赖。一个后端至少负责：

1. 窗口创建、关闭、尺寸与 DPI 缩放；
2. 输入事件、键盘状态、IME 与指针捕获；
3. surface / swapchain / canvas 与最终上屏；
4. 剪贴板、原生弹层和平台生命周期；
5. 可选无障碍树挂载与动作回派。

后端可以 dev-depend `y901-widgets` 做集成测试，但生产代码不得把组件类型硬编码到窗口循环。
平台差异收敛在 B6；组件和 UI 只看到统一事件与上屏契约。

## 10. B3 与 B7 的隔离

**无障碍块**只做语义映射与动作翻译。它不拥有控件，不参与布局，不决定焦点策略。

**扩展块**是可选子系统。当前终端能力只属于 `y901-extras`：

- 默认 `y901` 依赖图不得出现 `y901-extras`、PTY 或终端类型；
- 启用 `terminal` / `extras` feature 后才允许进入；
- 不得恢复独立的 `y901-terminal` crate；
- 扩展可以依赖 UI/组件，但 UI/组件不得反向依赖扩展。

## 11. B8：组合块与应用入口

`y901-shell` 和 `y901` 是 composition root，而不是新的基础层：

- `y901-shell` 负责选择平台后端、创建运行期、提供剪贴板/密钥/截图等应用壳能力；
- `y901` 负责稳定出口：prelude、模块别名、feature 门控与文档入口；
- 门面只导出有意公开的 API，不把后端的平台类型或可选扩展类型无条件带出；
- 用户应用默认只依赖 `y901`；需要更细粒度时才直接依赖子 crate。
- 默认 feature 保持为空。`shaping`、`a11y`、`terminal`、`devtools`、`webgl`、
  `web-editable-mirror` 等由门面转发到 shell/后端；平台条件依赖由 Cargo target
  条件隔离。完整 feature 图见 [FEATURES.md](FEATURES.md)。

## 12. 新代码应该放哪

| 需求 | 所属块 |
|---|---|
| 新的纯数据算法、区间、Unicode 宽度 | B0 `y901-core` |
| 新布局、事件、命令、Signal、树能力 | B1 `y901-ui` |
| 新字形、光栅、图集、GPU 场景能力 | B2 `y901-render` |
| 新语义映射、平台无障碍动作 | B3 `y901-a11y` |
| 新通用控件或表单能力 | B4 `y901-widgets` |
| 新窗口/帧/运行期契约 | B5 `y901-runtime` |
| 新操作系统或浏览器 API | B6 对应后端 |
| 新终端等可选子系统 | B7 `y901-extras` |
| 启动组合、平台选择、门面导出 | B8 `y901-shell` / `y901` |
| 新门禁、证据、跨平台脚本 | B9 验证块 |

判断顺序：**先问契约属于谁，再问实现放在哪；不要因为文件相邻就跨块调用。**

## 13. 演进顺序

1. **固定边界**：本文 + `check-architecture.ps1` 进入门禁。
2. **保持物理稳定**：优先通过模块拆分与私有辅助类型整理代码，不轻易新增 crate。
3. **补契约测试**：布局、事件、渲染、无障碍分别围绕 B1 的公开 trait 做契约测试。
4. **后端一致性**：三个平台后端按同一组运行期契约验证，平台差异只留在 B6。
5. **可选能力隔离**：持续验证默认依赖图不出现 extras / PTY / 平台无关块的反向依赖。

## 14. 变更检查清单

修改块边界或依赖时至少检查：

- [ ] `scripts/check-architecture.ps1` 通过；
- [ ] `cargo tree -p y901 -e normal` 没有未预期的可选依赖；
- [ ] `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets` 通过；
- [ ] 默认 `cargo test --workspace` 通过（源码内联单测与零 C 守卫）；
- [ ] 新公开类型没有泄漏平台句柄、AccessKit 类型或可选扩展类型；
- [ ] 若新增内部依赖，本文白名单与门禁脚本同步更新。

## 15. 相关文档

- [FRAMEWORK.md](FRAMEWORK.md)：框架总览、组件模型与渲染契约
- [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)：扩展开发手册
- [WASM.md](WASM.md)：Web 后端设计与限制
- [PLATFORMS.md](PLATFORMS.md)：平台支持与出范围声明
- [CRATES_IO.md](CRATES_IO.md)：发布流程

## 16. 六人团队编制

最小可并行编制是 **6 人**；低于 6 人时按右侧“可合并”列合并，但 `tree.rs` 与
`widget.rs` 两个热点仍必须各自只有一个主责人。

| 席位 | 责任块 | 主写集 | 主要审查范围 | 可合并 |
|---|---|---|---|---|
| **UI 内核** | B1 | `y901-ui`：`tree.rs`、`widget.rs`、布局/事件/焦点/浮层 | 所有 B1 公开契约、焦点与模态语义 | 可与 B0 基础块合并 |
| **组件/表单** | B4 | `y901-widgets`：输入控件、表单、数据视图、菜单浮层 | 组件状态机、键盘/IME、语义投影 | 可与 B1 合并，但需 UI 主责审查 |
| **渲染/文本** | B2 | `y901-render`：字形、文本 shaping、软光栅、GPU 场景 | 像素基线、字体/DPI、Soft/GPU 一致性 | 不建议与 B1 合并 |
| **Runtime/Win32** | B5 + Win32 | `y901-runtime`、`y901-backend-win32` | 关闭/帧调度/统计契约、Windows GPU 与 IME | 可与发布门禁合并 |
| **X11/Linux** | X11 | `y901-backend-x11`、Linux 脚本与证据 | X11 协议、Xvfb/AT-SPI、原生弹层与光标 | 可与 Runtime 合并，但需独立 X11 审查 |
| **Web/无障碍** | B3 + B6-Web | `y901-backend-web`、`y901-a11y` | ARIA/AccessKit、DOM 生命周期、WASM/浏览器验证 | 不建议与 B1 合并 |

> Web/无障碍席位横跨 B3 与 B6-Web；ARIA 生产端属于 B3，浏览器的 DOM/事件接线属于 B6。
> 该席位修改 `Semantics` 形状或跨 crate 动作契约时，必须由 UI 内核席共同审查。

### 16.1 文件所有权规则

1. **热点单写者**：同一轮并行中，`crates/y901-ui/src/tree.rs` 只能有一个主写者；
   `crates/y901-ui/src/widget.rs` 同理。
2. **跨块改动先定契约**：B1 公开类型/事件语义的改动，由 UI 内核席先落契约与测试，
   其他席位再接线；禁止平台或组件反向定义 B1 语义。
3. **平台互不修改**：Win32 与 X11 的主责人各自修自己的后端；共享 `y901-runtime`
   契约由 Runtime 席修改，平台席只实现。
4. **文档与契约**：B9 验证块由当轮集成负责人更新脚本与清单；历史证据只在
   `v0.14.0` 标签引用，`main` 不重新收录。
5. **审查交叉**：每个补丁至少由相邻块的一名席主交叉审查；P0/P1 修复必须带回归测试。

### 16.2 推荐工作流

```text
需求
  -> UI 内核席定事件/焦点/布局契约
  -> 组件席 + 渲染席 + 平台席并行实现（写集分离）
  -> 交叉审查（按风险，至少两人）
  -> 集成席跑定向测试 + 完整门禁 + GPU/跨平台矩阵
  -> 更新架构文档/发布说明
```

**并行度建议**：6 人时同时开 4~6 条互不重叠的写流；出现以下任一情况必须降为串行：

- 同一文件有两个主写者；
- 需要同时改 `UiTree` 焦点事务与控件焦点状态机；
- 需要同时改 `RawEvent`/`WindowBackend` 契约与某个平台后端；
- 同一轮既有像素基线变化又有渲染路径重构。

### 16.3 集成负责人检查表

- 先看写集冲突，再看 diff 语义，最后跑测试；
- 每个代理的“已通过”只信可复现命令与输出，不信口头结论；
- 平台专属测试不能在 Windows 伪装通过：X11 必须 WSL/Xvfb，Web 必须 wasm/浏览器，
  GPU 用例必须确认真实设备而非 SKIP；
- 当前发布门禁见 `.github/workflows/ci.yml`：Windows 的 fmt/check/clippy、单元/
  集成/golden/鲁棒性测试、shaping/a11y、零 C 守卫、rustdoc、bench smoke 与质量
  脚本；Linux/X11 的 check/clippy/测试/no-C；WASM 的 target 编译、feature 矩阵、
  feature graph 与 release 体积预算；以及 `deny` 作业。真实设备/GPU、真人读屏、
  浏览器 e2e 与旧像素矩阵仍需单独环境验证，并明确区分 `v0.14.0` 历史证据与当前；
- 未经明确授权，集成负责人不得 commit、tag、publish 或 bump 版本。
