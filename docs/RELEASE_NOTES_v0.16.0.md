# Y901 v0.16.0

> **发布状态：已发布（2026-12-26）。** 本版本覆盖 13 个 workspace crate：
> 13/13 crate 已按依赖顺序上传 crates.io（`0.16.0`，均未被 yank），docs.rs
> 13/13 构建成功；GitHub annotated tag `v0.16.0` 指向 `05f456ba`，GitHub
> Release 已创建。核查结果同步记录在 [STATUS.md](STATUS.md)、
> [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md) 与本文发布后验证段。实现内容以
> [CHANGELOG.md](../CHANGELOG.md) 为准。

发布日期：2026-12-26。

## 发布内容

- Workspace 扩展到 13 个 crate，新增实验性、Linux-only、opt-in 的
  `y901-backend-wayland`。`0.15.0` 发布过 12 个 crate；`0.16.0` 完整发布
  13/13。
- 字体身份与文本基础设施继续演进：显式字节 variable-font `VariationKey`
  在 metrics、advance、shaping 与 rasterization 间保持一致；Web 显式字体
  registry 支持 variation 注册与替换；Win32 DirectWrite 与 Linux/X11
  locator 会把已验证 `fvar` 命名实例展开进 catalog 并按 `wght`/`wdth`/
  `ital`/`slnt` 投影元数据（DirectWrite 每实例对象按物理 face 合并）；CFF
  OTC fixture 与 TTC face index 继续覆盖 `ResolvedFaceId`、shaping 与 glyph
  cache 身份路径。真实系统 variable font 运行验收仍为 **NOT VERIFIED**。
- Typography 与布局：`TextAlign::Justify`、Flex `order`/`LayoutDirection`/
  `Align::Baseline`、`FlexItem::relative_offset`、两轴 `ScrollView`、shaped
  `TextArea` 制表位，以及默认带实现的 `Widget::visibility()` 与
  `Visibility::{Visible, Hidden}`。
- 控件 Typography：公开文本与复合控件的 opt-in `.typography(TypographyStyle)`
  覆盖 `Table` 与 `ListView`。`ListView::from_strings` 走 styled 度量/绘制并由
  styled 行高抬升行盒；自定义 painter 仍自行绘制行内容，但行几何同样同步；
  未设置样式时 legacy 行高与绘制路径保持不变。
- 渲染器：`RenderCtx` 新增带默认实现的径向与锥形渐变
  （`fill_radial_gradient` / `fill_conical_gradient`），支持裁剪后保持原始圆心、
  半径与起始角、正均匀缩放与透明度；默认 `32 × 32` 单元格兜底，SoftBackend、
  GpuCanvas、WebGL/GLES 与 D3D11 提供精确实现。单测覆盖像素采样、顺时针环绕、
  变换/裁剪、非法输入拒绝与实例编码；真实 GPU 视觉验收仍为 **NOT VERIFIED**。
- 渲染器阴影：`RenderCtx` 新增带默认实现的 `fill_inner_shadow(rect, color,
  radius, offset, blur)`，与既有 `fill_shadow` 共用 SDF 形状元数据与线性衰减
  口径；内阴影始终裁剪到原圆角形状内部，并在裁剪后保持原形状与平移形状基准。
  默认实现以最多 `32 × 32` 单元格采样兜底，SoftBackend、GpuCanvas/WebGL/GLES
  与 D3D11 提供精确路径；单测覆盖内外阴影衰减、裁剪、变换/透明度与非法输入
  拒绝，真实 GPU 视觉验收仍为 **NOT VERIFIED**。
- 渲染器图层合成：`RenderCtx::push_layer` / `pop_layer` 的离屏图层隔离与组透明度
  契约已从 `SoftBackend` 参考实现扩展到共享 `GpuScene`/`GpuCanvas` 与 WebGL2、
  EGL-GLES3、D3D11 后端：设备像素 bounds 与 viewport/裁剪链求交、最多嵌套 8 层、
  嵌套组透明度逐层相乘、透明清屏与预乘合成、按 depth 复用视口等大目标、错误路径
  恢复根目标。单测覆盖录制/指令规划/边界与状态恢复、各后端合成坐标与透明度、
  资源生命周期及 D3D11 HLSL 编译；Linux 目标可完成 X11 类型与测试代码检查。
  生产控件与 `UiTree` 仍未调用 `push_layer`，真实 GPU/WARP 视觉验收仍为
  **NOT VERIFIED**；遮罩未实现。
- GPU 资源生命周期（P7.4）：D3D11 内部资源创建统一保留原始 HRESULT，设备丢失
  可回到既有重建路径，失败时不发布半套资源；重建保留图片 CPU 阴影与单调
  `TextureId`、清空尺寸/设备相关目标并整帧重绘。X11 只重建易失 EGL/GL 后端，
  窗口持有的 `GpuScene` 与图片身份跨恢复保留，并触发全量图片/图集重传；
  WebGL2 仅在资源完整发布后推进资源代次，context loss 不清空持久场景，恢复后
  一次性重传全部存活图片。`FontEngine` LRU 驱逐同时清理 L0 与 mip 槽位并产生
  精确脏区，`clear_atlas` 清掉过期局部脏区并产出一次性完整 reset。相关单测与
  源码守卫已覆盖；真实 D3D11/WARP、X11 EGL 与浏览器 WebGL2 上下文丢失/像素
  恢复验收仍为 **NOT VERIFIED**。
- 文本与输入：`TextBuffer` 事务、shaped 光标/选区与折行继续统一；不可用
  shaped 结构输入在真实后端上 fail closed；Grid 显式放置支持隐式行。
- 平台与运行时：实验性原生 Wayland 的 `xdg-shell`、`wl_shm`、`wp_viewporter`、
  基础 seat、基础原生 `xdg_popup`（positioner 锚定、configure/ack、`wl_shm`
  上屏、`popup_done`、多弹层栈与失败闭合回退 `InWindow`；无 grab）、私有 XKB
  keymap/dead-key Compose、UTF-8 文本剪贴板、机会式 `wp_cursor_shape_v1`（回退
  客户端 Xcursor 指针光标）、`wp_presentation` 诊断及可选主窗口 AT-SPI；
  X11 dead keys/Compose、多输出 DPI 选择与
  有界 GPU 重试、系统字体热刷新与运行期 `set_font`；Win32 `WM_FONTCHANGE`
  去抖热刷新；Win32 `WM_POINTER*` 触控/手写笔 pointer 映射（多点、取消、
  弹层 owner 坐标与笔悬停；真实硬件未验收）；Windows 文件对话框与 WinRT 通知；
  Win32/X11/Web 的 opt-in 实时系统主题跟随。
- 输入与主题：共享公开 `y901_ui::Composition` preedit 值（含可选 UAX #29 吸附
  选区/光标偏移）；新增 `RawEvent::ImePreedit` → `UiEvent::ComposeSnapshot`
  结构化预编辑路径，Win32 `GCS_CURSORPOS`、X11 IBus `cursor_pos` 与 Web
  `compositionupdate`（DOM 组合数据无歧义时）填充 UTF-8 光标/选区偏移，控件
  据此定位候选窗/caret，并把元数据随状态快照保留；空快照清除预编辑与候选窗
  请求，Web 歧义/非法选区退回文本-only。`Composition` 进一步携带规范化的
  UTF-8 属性/子句区间：Win32 IMM `GCS_COMPATTR`/`GCS_COMPCLAUSE` 与 X11 IBus
  `IBusAttrList` 已填充，TextInput/TextArea 快照保留完整值。旧 `Ime`/`Compose`
  保持文本兼容；
  `CommandPalette`/`DatePicker`/`NumberInput` 接入 `ThemeTokens`（含默认视觉
  规范化与键盘焦点环）。
- Web/WASM（P8.5）：浏览器生命周期、canvas 尺寸与 DPR、指针/键盘、剪贴板、
  显式字体 bytes、Canvas 2D/WebGL2、焦点与隐藏 ARIA 镜像均已接入；普通
  `-A11y` bundle 验证不依赖 DevTools 探针即可启动，`web-smoke.mjs
  --interaction` 通过 CDP 覆盖输入、剪贴板、DPI 缩放、指针取消、可见性生命周期
  与 A11y DOM/AXTree 动态更新/脱敏。真实硬件 GPU、上下文丢失恢复、真实系统
  IME、物理输入、跨浏览器与真人读屏器仍为 **NOT VERIFIED**。
- 工程设施：有界 missing-glyph diagnostics 与私有 mapping 校验、确定性
  fixture/鲁棒性/fuzz smoke harness、UIA/AT-SPI/Chrome AXTree 与 CDP 交互、Wayland
  Weston 冒烟脚本，以及更完整的 release/feature 文档一致性检查。

## 兼容性与迁移

- **MSRV**：保持 Rust `1.92`，edition `2021`。
- **默认 feature**：所有 crate 仍保持空默认 feature；原生 Wayland 仍需显式
  `wayland` feature，默认 Linux 后端仍是 X11/XWayland。
- **SemVer**：`0.x` 规则下，`0.16.0` 是带迁移说明的 minor 版本。需要更新的
  源兼容项包括新增枚举变体（`Align::Baseline`、`TextAlign::Justify`）、
  `FlexItem` 新字段（`relative_offset`、`order`）、新增公开类型
  `LayoutDirection` / `Visibility`，以及行为修正后的 Host 事件路由与
  `LayoutCache::size_for_arrange` 约束匹配。完整清单见
  [MIGRATION_0.16.md](MIGRATION_0.16.md)。

## 未包含与已知边界

- `y901-render::text::mapping` 仍是 shaping 内部私有校验基础设施，不是公开
  fallback API；完整跨平台 deterministic fallback 尚未交付。
- 原生 Wayland 仍为 **Experimental**：AT-SPI 仅作为同时启用 `wayland,a11y` 的
  实验性主 surface 适配器存在（surface-local 物理像素 bounds、`wl_keyboard` 焦点、
  最新 `NodeIdMap` 动作回派、fail-open），真实 GNOME/KDE/Orca 验收未完成；仍无
  `xdg_popup.grab`、真实桌面多弹层交互或外部点击自动 dismiss 验收，且仍无
  GPU/dmabuf、自适应帧调度、完整 IME 或真实桌面多布局验收。
  `wl_touch` 已接入基础 down/motion/up/cancel 映射并通过多触点/取消单测，但真实触摸
  硬件与手势未验收。
  `zwp_text_input_v3` 已接入 preedit/commit 与有界 surrounding-text 投影，
  `wp_presentation` 仅用于诊断。
- Win32 完整 IME TSF/surrounding-text 与平台 TextStore、共享 tab-stop 模型、
  遮罩/旋转剪切与 macOS 原生后端仍未完成；GPU 图层合成虽已接入后端执行路径，
  但尚无生产 `UiTree` 调用者且真实 GPU 像素验收仍为 **NOT VERIFIED**；
  X11 IBus 与实验性 Wayland 已接入有界只读 surrounding-text，按属性分段绘制也
  已实现；Web 的 DOM 组合选区仅在一一对应时投影为 `ComposeSnapshot`，真实
  浏览器 IME 行为仍未验收。
- X11 运行时与实体桌面上的系统字体热刷新、`set_font`/字体请求、真实 IME，
  以及新增的平台冒烟工作流均未在本轮真机/托管 runner 上执行（**NOT VERIFIED**）。
- 真实 GPU/D3D11/EGL/WebGL2、真实 X11、真实桌面 Wayland、浏览器/IME、
  Windows Narrator/UIA、Linux Orca/AT-SPI、真实 CFF OTC 系统发现与性能验收
  仍需按 [PLATFORMS.md](PLATFORMS.md) 和 [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)
  单独记录为 **NOT VERIFIED**。

## 验证状态

2026-12-26 在 0.16.0 发布工作树、Windows 11 x86_64、Rust 1.92.0 与
独立外部 target 上的直接验证快照：

- **单元与集成**：workspace library `3159 passed / 0 failed / 4 ignored`；
  integration/golden/robustness 共 `8 + 10 + 4 + 2 + 1` 项通过；shaping、
  accessibility 与 feature 组合测试全部通过；P12.5 fuzz smoke `3 passed`，
  fuzz target clippy 通过；真实 libFuzzer campaign 未运行（**NOT VERIFIED**）。
- **静态与跨目标**：`cargo fmt --all -- --check`、`cargo check --locked
  --workspace --all-targets`、`cargo clippy --locked --workspace --all-targets
  -- -D warnings`、doctest（17 passed）与 `RUSTDOCFLAGS=-D warnings cargo doc`
  均 exit 0；WASM 全目标与 Web feature 矩阵、Linux/X11 目标编译、Wayland
  compile-only、应用模板 native/wasm 检查均通过。这些是编译/静态结果，不代表
  平台运行验收。
- **API/SemVer/MSRV**：MSRV 保持 Rust 1.92；严格 `cargo-semver-checks 0.49.0`
  检查覆盖 12 个既有 crate × 223 项，`y901-ui`、`y901-runtime`、
  `y901-backend-web`、`y901-widgets` 的破坏性差异已由 0.16 minor 允许并记录在
  [MIGRATION_0.16.md](MIGRATION_0.16.md)；新增 `y901-backend-wayland` 无基线。
- **依赖/许可证/安全**：离线 `cargo deny --locked --all-features check` 四类
  检查通过；`cargo audit --no-fetch --stale --file Cargo.lock -D warnings` 在
  1662 条 advisory、203 个依赖上为 0 vulnerability（6 条已记录维护性 ignore）。
  本轮在线 RustSec 数据库刷新因 `Connection was reset` 失败，发布前仍需联网
  重跑；源码/文档 secret 与个人绝对路径扫描通过，4 处预期测试常量命中仅位于
  smoke 测试与测试页面，不包含真实凭据。
- **打包与发布产物**：13/13 workspace crate 通过 `cargo package` 验证，产物
  共约 4.05 MiB，归档内未发现 `target/`、日志、临时二进制、本机绝对路径或
  spike 文件；发布顺序在 `publish-crates.ps1`、`check-packaging.ps1` 与
  [CRATES_IO.md](CRATES_IO.md) 中一致。Web release 构建默认启用 `LTO=fat` 与
  `codegen-units=1`，四个 bundle 为 `1,582,476 / 1,919,322 / 2,208,175 /
  1,678,258 B`，全部通过重设后的 `1.75 / 2.1 / 2.5 / 1.9 MiB` 硬预算。
- **文档与性能**：文档链接检查覆盖 111 个文件、629 条链接（542 local /
  87 external），文档一致性检查通过；15 项 benchmark smoke 与 `memory_metric`
  正常输出，性能基线记录在 [PERFORMANCE.md](PERFORMANCE.md)。

以下项目在本轮**未执行（NOT VERIFIED）**：GitHub 托管平台冒烟工作流、真实
D3D11/EGL/WebGL2 GPU 设备、真实 X11/Wayland 桌面、真实系统 IME/物理输入、
Windows Narrator/Linux Orca/浏览器读屏器、真实浏览器 e2e（Chrome/Chromium 本机
不可用）；这些不能由编译、单测或托管 Release Readiness 替代。
历史 `0.15.0` 的验证结果见
[RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)，不能替代本版本的验证。

## 发布后验证（2026-12-26）

- annotated tag `v0.16.0` 指向 `05f456ba0631177a9f12a22213d21d980d37b756`；
  tag 触发的 Release Readiness 工作流 6/6 job 通过（release metadata、
  dependencies/licenses、crate packaging readiness、Windows、Linux/X11、
  Web bundle）。
- 13/13 crate 按依赖顺序上传 crates.io；API 复核全部存在 `0.16.0` 且未被
  yank。
- docs.rs：13/13 crate 的 `0.16.0` `status.json` 均报告 `doc_status: true`。
- 独立 registry 消费者（非 path）`scripts/check-consumer.ps1 -Version 0.16.0`
  4/4 项检查通过：prelude + `create_runtime` + 真实产品组件、`shaping`、
  `a11y`、`terminal`。
- GitHub Release `v0.16.0` 已创建：
  <https://github.com/901548/y901/releases/tag/v0.16.0>。
  真实设备、平台运行时、读屏器与性能手工验收仍为 **NOT VERIFIED**。

相关文档：

- [CHANGELOG.md](../CHANGELOG.md)
- [MIGRATION_0.16.md](MIGRATION_0.16.md)
- [STATUS.md](STATUS.md)
- [PLATFORMS.md](PLATFORMS.md)
- [API_STABILITY.md](API_STABILITY.md)
- [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)
