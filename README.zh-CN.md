# Y901（中文说明）

[English README](https://github.com/901548/y901/blob/main/README.md) ·
[0.14 开发计划（已完成）](https://github.com/901548/y901/blob/main/docs/PLAN_0.14.0.md) ·
[0.13 → 0.14 迁移说明](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md) ·
[0.12 → 0.13 迁移说明](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.13.md) ·
[v0.14.0 发布说明](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md) ·
[v0.13.1 发布说明](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.13.1.md) ·
[历史 ROADMAP](https://github.com/901548/y901/blob/main/docs/ROADMAP.md)

纯 Rust、零 C 依赖的跨平台**通用 GUI 框架**，自带 Win32/D3D11、X11/EGL-GLES3 与
Web/WebGL2 后端。它采用 retained-mode 控件与**后端无关的文本管线**：兼容策略
`CellGridEngine` 为终端类工具保留 `0.5em × 1em` 单元格契约，可选的 `shaping`
feature 则用 `ProportionalEngine` 产出经 shaping、bidi 重排的行盒。终端能力只是
使用场景之一，不是框架身份，也不在默认依赖图里。

## 安装：只需要一个 crate

> v0.14.0 是当前 crates.io 上已发布版本（2026-12-14）。0.14.0 包内 README
> 在上传前已冻结，因此 crates.io 页面仍会显示 0.13.1 为最新；仓库中的本文
> 已修正，后续 patch 版本会刷新该不可变页面快照。

```toml
[dependencies]
y901 = "0.14.0"
```

`y901` 是**单一入口**，默认只包含通用 GUI 能力。终端能力是显式可选扩展：

```toml
# 方式 A：启用门面 feature（兼容旧名的别名：`extras`）
y901 = { version = "0.14.0", features = ["terminal"] }

# 方式 B：直接依赖扩展 crate
y901-extras = "0.14.0"
```

默认 `y901` 依赖图中**没有** `y901-extras`、终端控件、VT 解析器、PTY、
`portable-pty` 或任何进程启动依赖。

```rust
use y901::prelude::*;          // 启动应用与画界面必用的类型与基础控件

fn main() -> Result<(), String> {
    // 业务代码里不出现任何 `#[cfg(target_os)]`：平台分叉在 y901 内部完成。
    let runtime = y901::create_runtime();
    let _ = runtime;           // 真正启动需要窗口环境，见 examples/
    Ok(())
}
```

| 想做什么 | 用什么 |
|---|---|
| 画界面 | `use y901::widgets::*;`（Button / Table / TextInput / Alert …） |
| 自定义控件 | 实现 `y901::ui::Widget` + 往里画 `y901::ui::RenderCtx` |
| 直接开窗口跑循环 | `y901::create_runtime()` → `.run(host, build, options)` |
| 只用布局/文本原语（不装平台后端） | 直接依赖 `y901-core` / `y901-ui` |

> 子 crate 都是**实现细节**：保留它们是为了编译期并行、依赖裁剪与平台条件依赖，
> 不是为了让你一个个装。需要更细控制时才直接依赖某个子 crate。

## 状态与平台支持

**实验性（experimental）**。平台分层见 [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md)，简要版：

| Tier | 平台 | 承诺 |
|---|---|---|
| T1 | Windows / D3D11 | 完整验证、发布阻断 |
| T2 | Linux / X11 | 尽力支持，Xvfb 回归 + 真机抽检 |
| T3 | Web / wasm32 | **演示与触达**，非产品级 |
| 出范围 | macOS、Wayland | 不承诺；Wayland 走 XWayland |

## 组件

| 类别 | 组件 |
|---|---|
| 基础输入 | `Button` `TextInput` `TextArea` `Checkbox` `RadioGroup` `Switch` `Slider` `NumberInput` `ComboBox` |
| 表单组合 | `FormField`（标签 / 帮助 / 错误语义）+ `Form`（有序校验、错误汇总、首个无效字段聚焦）+ `DatePicker` |
| 容器/布局 | `Flex`（含 `radius`/`border`）`Grid` `Stack` `ScrollView` `SplitView` `Tabs` |
| 数据展示 | `Table`（含可编辑单元格）`ListView` `TreeView` `Image` `RichText` `TextLabel` |
| 反馈/状态 | `Spinner` `ProgressBar` `EmptyState` `ErrorState` `Alert` `ToastQueue` `Badge` `Skeleton` |
| 导航/浮层 | `CommandPalette` `Menu` `MenuBar` `Dialog` `ContextMenu` `Tooltip` `Popover` |

## 快速开始

5 分钟上手路径见 [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md)（英文；公开入口统一英文）。
独立新项目请从
[Y901 应用模板](https://github.com/901548/y901/blob/main/templates/y901-app/README.md)
开始；[示例索引](https://github.com/901548/y901/blob/main/examples/README.md)
列出了可直接运行的控件与平台样例。

```bash
# 只看单一入口怎么写（只依赖 y901 一个 crate）
cargo run --example hello -p y901

# 组件画廊（在 y901-shell 里，所以要 -p）
cargo run -p y901-shell --example static_page     # 一屏静态页面：排版/颜色/圆角
cargo run -p y901-shell --example table           # 多列表格 + 多选 + 多键排序 + 列宽拖拽 + 行过滤
cargo run -p y901-shell --example product_components  # M3：命令面板 + 通知 + 日期选择 + 可编辑表格
cargo run -p y901-shell --example list_view       # 虚拟列表 + 多选 + 实时行过滤
cargo run -p y901-shell --example alert           # 四种 Alert
cargo run -p y901-shell --example form_field      # 字段布局 + 表单聚合校验
cargo run -p y901-shell --example component_gallery  # MenuBar / SplitView / ScrollView / ContextMenu / Tooltip / RadioGroup
cargo run --manifest-path examples/workbench/Cargo.toml  # 三窗口参考应用：run_session + 产品组件
cargo run -p y901-shell --features shaping --example text_i18n  # Arabic/Hebrew/Devanagari/emoji/bidi shaped 文本
```

> 为什么画廊要 `-p y901-shell`：workspace 默认成员是单一入口 `y901`，而 30 个示例
> 都在应用壳 crate 里（`crates/y901-shell/examples/`）。`cargo run --example static_page`
> 不带 `-p` 只会找 `y901` 自己的 examples。

## 开发者工具

- **原生桌面诊断（按需开启）**：`desktop-debug` feature 可把一个 `DebugProbe`
  绑定到窗口，从后台线程获取“已完成帧”的统一快照。入口示例是 `native_debug`，
  使用说明见 [Win32 原生调试 runbook](https://github.com/901548/y901/blob/main/docs/runbooks/win32-debug.md)；
  X11 后端也接入了该 feature，当前自动化 smoke 仍只在 Windows 上运行。
- **浏览器诊断**：`www/debug.html` 提供树 / 渲染器 / 输入 / Host 的统一快照、
  有界 action trace、语义树查询与严格参数校验后的 action 派发。构建与排障见
  [Web runbook](https://github.com/901548/y901/blob/main/docs/runbooks/web.md)。
  调试页必须用 `scripts/web-build.ps1 -Profile release -DevTools` 构建；生产
  release 默认不导出 `y901_tree_probe*` / `y901_debug_*`。
- **Web 无障碍**：启用 `a11y` feature 后发布隐藏 ARIA 镜像。自动 smoke 覆盖
  AX 角色 / 名字 / 值、IME 焦点代理与表单 live region freshness；专用表单页是
  `www/a11y-form.html`。真人读屏器验收仍是独立清单，见
  [docs/A11Y_ACCEPTANCE.md](https://github.com/901548/y901/blob/main/docs/A11Y_ACCEPTANCE.md)。

## 仓库结构（12 个 crate）

```
y901                 单一入口：re-export 全部子 crate + prelude + create_runtime()
y901-core            纯数据原语：区间集合 / Unicode 显示宽度
y901-ui              框架：Widget / UiTree / 布局 / 事件 / 主题 / 动画 / 语义树
y901-a11y            语义树 → AccessKit 桥（Windows UIA / Linux AT-SPI）+ Web ARIA 映射
y901-widgets         组件：Button / Table / Alert / Switch / ...
y901-extras          可选子系统扩展：当前包含 TerminalWidget（Grid + VT + PTY）
y901-render          软光栅器 + 共享 GPU 场景录制 + 自研 TTF 字形引擎 + 图集
y901-runtime         平台无关契约：Host / PlatformRuntime / 帧 / 字体配置
y901-backend-win32   Win32 + D3D11 + DirectWrite + IME + DPI
y901-backend-x11     X11 后端 + 运行期加载的可选 EGL/GLES3 场景
y901-backend-web     浏览器后端（可选 WebGL2 场景，失败回退 2D）
y901-shell           应用壳：create_runtime() + 剪贴板 + 密钥 + 截图
```

`y901-extras` 是唯一可选的子系统扩展 crate。`y901-core` / `y901-ui` / `y901-widgets` /
`y901-render` / 平台后端 / `y901-shell` / `y901` 门面都不会默认依赖它。
它也是终端能力的长期维护位置，不存在单独的 `y901-terminal` crate。

## 已知限制

- **国际文字：真正的 shaping 仍需显式开启**。`TextLabel`、`Button`、`TextInput`
  与 `TextArea` 消费 `TextLayoutEngine` 行盒契约；`Table` 与 `TreeView` 的单行
  单元格/行使用 shaped 推进与方向化绘制；`RichText` 保留跨样式 span 管线，但
  改用段落级 bidi，不再对每条折行重新解析。已迁移控件都不再假设固定单元格。
  未启用 `shaping` 时，内置后端仍报告 cell advance（默认 `0.5em × 1em`、`NSimSun`），
  因此行盒兼容但文字仍是等宽排布。`shaping` feature（默认关；门面写
  `y901 = { version = "0.14.0", features = ["shaping"] }`）才加入 rustybuzz shaping、
  Unicode 双向文本（P2/P3 方向判定 + 视觉重排）、字素簇切分与平台回退字体链
  （Windows：Segoe UI/Tahoma/YaHei/SimSun/Nirmala；Linux：DejaVu/Noto 等）。
  `SoftBackend` / `GpuCanvas` 的 shaped 绘制、量宽与 `TextInput` / `TextArea`
  光标、选区、点击及 `TextArea` 软换行已使用同一份 shaped layout；Windows 的
  软路径与 D3D11 路径共用该布局，`Y901_FONT=legacy` 才显式回退 DirectWrite。
  整簇字体面选择、简化 CJK 避头尾与 emoji ZWJ 处理均已有测试。CBDT/sbix 等内嵌
  位图可回退为单色 alpha 剪影，但尚不还原彩色；COLR/CPAL 与 SVG 彩色层未展开。
  **仍未做**：连字符断词、两端对齐，以及逐语言穷尽的排版校验。启用 shaping 后
  CJK 走平台回退链与真实字形 advance，但这仍不是“完整复杂排版已验证”的声明。
- **无障碍：语义树 + AccessKit / ARIA 桥**。`Widget::semantics` 已是完整语义模型，另有可选的 `y901-a11y` crate（facade 的 `a11y` feature）把它映射成 AccessKit；Windows UIA / Linux AT-SPI 已接到原生后端，Web 则用隐藏 ARIA 镜像。Windows 原生侧已用真实 NVDA 2026.2 做过“UIA 动作 + 默认扬声器回环 + Whisper ASR”验收（标题、按钮、状态行、复选框、开关、滑杆方向键、数值框、文本框、组合框、表格、树与 Tab 顺序）；静态列表的浏览模式逐项朗读、初始 assertive 告警时序与人耳主观听感仍未声称。Web 已在真实 Chrome AXTree 中验证镜像节点、稳定 DOM id、`aria-activedescendant`、IME 焦点代理、Tab/Shift+Tab 遍历，以及表格 / TreeView / ListView / Tabs / ComboBox / MenuBar 的方向键、Enter 提交与活动项摘要。**尚未做**：Web 真人读屏器验收；Web 的完整角色替换与可编辑镜像。
- **macOS 与 Wayland 后端未实现**；Wayland 用户走 XWayland。
- **Web 后端是 Tier 3**：同页可挂多个 canvas/runtime（`create_runtime_on`），两级缓存 +
  局部脏区清屏/重绘 + 脏窗口 `putImageData`（保留帧缓冲，静止帧零绘制；只转换并上传真实脏矩形；整屏动画仍受 CPU 软光栅限制）、隐藏 `<input>` 承接 IME
  （候选窗不可钉位）、**浏览器端**独立 OS 弹窗仍不支持（桌面 Win32/X11 已有实验性
  原生弹层首切片）。文件拖放提供
  `name/size/MIME` 元数据；浏览器安全模型不提供绝对路径。运行时全屏走标准
  Fullscreen API，必须由用户手势触发；无头 Chrome smoke 已验证进入与退出。
  2D 回退路径按 `chunks_exact(4)` 块交换 BGRA→RGBA；可选 `webgl` 路径会把 UI
  录制为与桌面共用的 96 字节实例流，由 WebGL2 直接绘制 SDF 圆角、渐变、文字与图片。
  字形仍由 CPU 光栅化进图集，但几何、纹理与混合在 GPU 完成；WebGL2 上下文丢失后会
  重建全部资源并重传图片纹理。
  `scripts/web-bgra-swap-bench.ps1` 可复现 1080p 微基准；实测 32 位字运算版本在
  宿主机与 Node/V8 wasm32 上都更慢，故明确不采用。
  Pointer Events 保证拖出画布仍可继续拖拽；高频 `pointermove` 在 DOM 边界合并为
  最新坐标，按钮与键盘事件仍保持队列顺序。同坐标、同修饰键的连续 `wheel` 事件
  也会累加 delta，不跨按钮或键盘事件合并。
  框架与应用开发者可直接打开 `www/debug.html`，通过
  `y901_debug_snapshot_for(id)` 读取树、渲染器、原始输入、Host 事件、Fullscreen
  与按需帧统计的统一快照；另有 `y901_debug_set_enabled_for(id, on)` 和
  `y901_debug_runtimes()`，以及按需加载、标签化、可用 `queryTree` / `filterTree`
  精确查询的语义树检查器（底层为 `y901_tree_probe_for(id)`）。快照还带最近
  64 条低频事件 / Host 命令轨迹（`hostEvents.trace` / `traceCapacity` /
  `traceTotal`），高频 `MouseMove` 与 `Tick` 只走累计计数；
  `y901_debug_clear_trace_for(id)` 可单独清空轨迹，不动计数与语义树。选中节点后可
  查看、按 `ActionSpec` 校验参数并派发它显式声明的 action；
  `y901_tree_action_for(id)` 会在进入控件前拒绝未知节点、未声明动作或缺参 /
  错类型参数。
  可选的 Playwright 矩阵还会用 Firefox 159 与 WebKit 27.2 跑真实输入、Tab/ARIA 遍历、
  同页双实例与 WebGL2 上下文恢复；Windows 上的 Playwright WebKit 是 MiniBrowser，
  不是 Safari，且“框架写系统剪贴板”方向明确 SKIP。
  Chrome smoke 另覆盖非安全上下文剪贴板回退与 CDP 拒绝剪贴板权限：
  `writeText` 的真实 `NotAllowedError` 会被接住且不产生未处理拒绝；
  真实 Safari/macOS 与 OS 权限弹窗仍未验收。
  DOM 语义只在可选的 `a11y` feature 下提供（隐藏 ARIA 镜像，已接入帧循环）；
  真实无头 Chrome 的 AXTree 已验证 application / textbox / button、可访问名字、动态值、
  `aria-activedescendant`、IME 桥上的只读焦点代理（不复制原生 `value`，也不改 `role`），
  Tab/Shift+Tab 焦点遍历，以及表格 / TreeView / ListView / Tabs / ComboBox / MenuBar
  方向键、Enter 提交与活动项摘要；
  但**仍未做真人浏览器读屏器验收、完整角色替换与可编辑镜像**。默认门面与可选的
  `y901-extras` 都能构建 `wasm32`；`TerminalWidget` 可用，但 `attach_shell`
  会返回错误 —— 浏览器里没有进程可 fork。
- **比例排版尚未成为默认路径**：`cell_metrics_for` 仍为兼容管线固定按
  `0.5em × 1em` 出 cell，默认字体仍是 `NSimSun`。`FontConfig::modern()` 只负责
  选择 `Microsoft YaHei UI`；要得到比例 advance、bidi 与按字素簇移动的光标，
  还必须启用 `shaping`。契约、缓存规则与当前缺口见
  [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md)。
- **组件内无法启动动画**：`UiTree::animate(..)` 在树侧，`EventCtx` 没有入口；
  因此 `Switch` 的滑块是即时移动（滚动/弹层动画不受影响）。
- **Grid + Image 组合整帧空白**：已在 v0.2.1 修复（`draw_instances` 的
  `StartInstanceLocation`），回归用例 `crates/y901-backend-win32/tests/grid_image_gpu.rs`。
- **API 仍是 0.x 语义**：破坏性变更会升 minor（0.3.0…）并在
  `docs/RELEASE_NOTES_v*.md` 里给迁移说明；已发布的版本号不会被复用。

## 反馈与问题报告

0.x 项目不承诺响应时间，但报告都会被看：

- **Bug / 功能请求** —— 在 <https://github.com/901548/y901/issues> 开 issue（有模板）；
  请附上 `y901` 版本、系统与后端（Win32 / X11 / Web）、最小复现。
- **安全问题** —— **不要开公开 issue**。走仓库的 **Security → Report a vulnerability**
  （见 [SECURITY.md](https://github.com/901548/y901/blob/main/SECURITY.md)）；若你看不到该入口，请开一个标题为 `[SECURITY]`
  且不含细节的 issue，我会私下联系你。
- **使用问题** —— 同上 issue 区，打 `question` 标签。

## 构建与测试

数字与证据以 [`docs/STATUS.md`](https://github.com/901548/y901/blob/main/docs/STATUS.md) 和
[`docs/evidence/`](https://github.com/901548/y901/tree/main/docs/evidence/) 为准（由脚本生成，不手写）。

```bash
cargo check --workspace --all-targets      # 0 warning
cargo test --workspace                     # 2797 passed / 0 failed / 101 ignored（271 个测试目标）
powershell -File scripts/hash-gate.ps1     # 像素门禁（基线 0xF7455CCE7781A864，400x220）
powershell -File scripts/gate.ps1          # 完整门禁（发布前必跑）
```

> 上面 `cargo test` 那行的数字由 `scripts/sync-doc-numbers.ps1` 生成并校验，**不要手改**；
> 当前值绑定 0.14 干净候选树（`numbers.txt` 记录 `HEAD=fb274a7`、
> `WORKTREE_DIRTY=0`），`--include-ignored` 实测 **2898 passed**。
> 0.14.0 已发布；12/12 crate、独立 consumer 与 docs.rs 12/12 均已在发布后验证。

## 文档

- [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md)：5 分钟上手（英文）
- [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md)：平台分层与出范围声明（英文）
- [docs/ROADMAP.md](https://github.com/901548/y901/blob/main/docs/ROADMAP.md)：历史快照（2026-11-21）；当前计划见 [PLAN_0.14.0.md](https://github.com/901548/y901/blob/main/docs/PLAN_0.14.0.md)
- [docs/PLAN_0.14.0.md](https://github.com/901548/y901/blob/main/docs/PLAN_0.14.0.md)：当前 0.14 开发计划（开发者工具 / 真实设备验证 / Web 发布门禁）
- [docs/PLAN_0.13.0.md](https://github.com/901548/y901/blob/main/docs/PLAN_0.13.0.md)：已完成的 0.13 开发计划（归档）
- [docs/COMPONENT_CATALOG.md](https://github.com/901548/y901/blob/main/docs/COMPONENT_CATALOG.md)：组件目录、示例与 feature 矩阵
- [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md)：行盒契约、shaping、缓存、簇映射与三端一致性规则
- [docs/COOKBOOK.md](https://github.com/901548/y901/blob/main/docs/COOKBOOK.md)：定时任务、状态栏、折叠分组与应用状态更新
- [docs/MIGRATION_0.14.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md)：0.13 → 0.14 迁移说明
- [docs/MIGRATION_0.13.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.13.md)：0.12 → 0.13 迁移说明
- [docs/RELEASE_NOTES_v0.14.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)：0.14.0 发布说明
- [docs/RELEASE_NOTES_v0.13.1.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.13.1.md)：0.13.1 元数据热修说明
- [docs/RELEASE_NOTES_v0.13.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.13.0.md)：0.13.0 发布说明
- [docs/PLAN_0.12.0.md](https://github.com/901548/y901/blob/main/docs/PLAN_0.12.0.md)：已完成的 0.12 开发计划（复杂文本 / 原生弹层 / 开发者工具 / 性能）
- [docs/RELEASE_NOTES_v0.12.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.12.0.md)：0.12.0 发布说明
- [docs/RELEASE_NOTES_v0.11.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.11.0.md)：0.11.0 发布说明
- [docs/RELEASE_NOTES_v0.10.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.10.0.md)：0.10.0 发布说明
- [docs/RELEASE_NOTES_v0.9.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.9.0.md)：0.9.0 发布说明
- [docs/RELEASE_NOTES_v0.8.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.8.0.md)：0.8.0 发布说明
- [docs/RELEASE_NOTES_v0.7.1.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.7.1.md)：0.7.1 发布说明（已发布）
- [docs/RELEASE_NOTES_v0.7.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.7.0.md)：0.7.0 发布说明（已发布）
- [docs/MIGRATION_0.3.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.3.md)：0.2.x → 0.3.0 迁移说明
- [docs/CRATES_IO.md](https://github.com/901548/y901/blob/main/docs/CRATES_IO.md)：发布流程与踩过的坑
- [docs/FRAMEWORK.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK.md)：架构、组件模型、坐标系与裁剪、已知限制
- [docs/FRAMEWORK_GUIDE.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK_GUIDE.md)：组件与应用开发指南
- [docs/ARCHITECTURE_BLOCKS.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE_BLOCKS.md)：逻辑分块、依赖白名单与演进规则
- [docs/MIGRATION_0.9.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.9.md)：0.8 → 0.9 终端拆分迁移
- [docs/CROSS_PLATFORM_PLAN.md](https://github.com/901548/y901/blob/main/docs/CROSS_PLATFORM_PLAN.md)：X11 / macOS 路线
- [docs/runbooks/win32.md](https://github.com/901548/y901/blob/main/docs/runbooks/win32.md)：Windows 构建 / 运行 / 测试 / 证据 runbook，含可选 Win32 UIA smoke
- [docs/runbooks/x11.md](https://github.com/901548/y901/blob/main/docs/runbooks/x11.md)：Linux/X11 构建 / 测试 / 证据 runbook
- [docs/runbooks/web.md](https://github.com/901548/y901/blob/main/docs/runbooks/web.md)：Web 构建 / smoke / ARIA / 调试 runbook
- [examples/README.md](https://github.com/901548/y901/blob/main/examples/README.md)：可运行示例索引
- [docs/evidence/hash-baseline.txt](https://github.com/901548/y901/blob/main/docs/evidence/hash-baseline.txt)：像素门禁基线

## 许可

双许可，任选其一：[MIT](https://github.com/901548/y901/blob/main/LICENSE-MIT) 或
[Apache-2.0](https://github.com/901548/y901/blob/main/LICENSE-APACHE)。
