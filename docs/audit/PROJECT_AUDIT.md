# Y901 项目审计（v0.17 规划基线）

> 审计日期：2026-12-26
>
> 基线版本：Workspace `0.16.0`，分支 `main`，基线提交
> `9f56f56a54992d85f78dc4a855e34dffd696311c`
>
> 审计方式：只读源码、调用链、测试与 CI 配置审查；四路独立子审计分别覆盖
> UI Tree、Runtime/Rendering、Text/Font/IME、Platform/CI，并由主线逐项回读核实。
>
> 本报告记录的是**审计时事实**与可复现的代码证据。没有在真实 GPU、输入法、
> 屏幕阅读器或浏览器硬件环境中重新验收的能力，统一标记为 **NOT VERIFIED**，
> 不以单测或编译通过替代平台验收。
>
> 2026-12-27 追加：第 1.3 节给出当前未提交工作树对 AUD-01…25 的收口状态；
> 第 4、5 节保留审计时的问题证据，不追改历史判断；第 3.2、8、9、10 节已同步
> 当前事实，避免把旧审计快照中的缺口继续当作当前源码结论。
>
> 2026-12-28 追加：新增并修复 AUD-26（Unix 字体文件缓存身份）与 AUD-27
> （Win32 DirectWrite 字体缓存内容复核），第 1.3、5、9、10 节与新增 9.2/9.3
> 记录修复及本轮定向/累计验证。

## 1. 摘要

- **P0：未发现。** 未确认会导致默认路径普遍崩溃、内存安全破坏或核心功能整体不可用的问题。
- **P1：已确认 7 项（其中 1 项已在本轮修复并通过本地验证）。** 集中在任务析构 panic
  隔离、Popup 命中与焦点作用域、复杂脚本 shaping 判定、字体面选择探针、
  Wayland 字体上下文接入，以及 Wayland XKB keymap 摄取。
- **P2/P3：仍有多项生命周期、缓存一致性、IME 完整性与可移植性问题。**
  详细列表见第 4、5 节。
- **架构总体成立。** 13 个 workspace crate 的分层、平台依赖隔离、默认空
  feature、纯 Rust/零 C 红线与 AccessKit 语义桥均有清晰边界，详见
  [ARCHITECTURE.md](../ARCHITECTURE.md) 与 [STATUS.md](../STATUS.md)。
- **当前最先阻断合并的是 Linux CI 的 Wayland keymap 失败。** 根因已定位为
  xkbcommon 新版数字 group selector 与共享 fd 文件偏移假设；修复已完成并通过
  Windows 全工作区 check/clippy/lib tests 与 WSL Wayland 单测/smoke，仍需在
  CI 的现代 libxkbcommon/Weston 环境复验。

### 1.1 最严重的 10 个技术问题

| # | 级别 | 问题 | 主要证据 | 结论/去向 |
|---:|---|---|---|---|
| 1 | P1 | 任务 `Future::drop` panic 绕过收口，可能卡住句柄并杀死 worker | `crates/y901-runtime/src/task.rs:318`、`:365`、`:746` | 优先修复 |
| 2 | P1 | Popup 命中/光标/拖放忽略祖先裁剪与 `children_clip` | `crates/y901-ui/src/tree.rs:458`、`:5781`、`:9105` | 优先修复 |
| 3 | P1 | 显式 focus scope 在下一次 layout 时从 Popup 抢回焦点 | `crates/y901-ui/src/tree.rs:4605`、`:4866` | 优先修复 |
| 4 | P1 | `needs_shaping` 手工白名单漏掉 Mongolian 及多种扩展 Brahmic/连接脚本 | `crates/y901-render/src/text/layout.rs:260`；`font_engine/fallback.rs:88` | 优先修复 |
| 5 | P1 | 序列支持探针可把仅含 cmap 的 Arabic/Indic 字体判为完整支持 | `crates/y901-render/src/font_engine/engine.rs:1350`、`:1388` | 优先修复 |
| 6 | P1 | Wayland `build_soft` 绕过 `FontContext`，styled 选面/语言回退失效 | `crates/y901-backend-wayland/src/window.rs:4043` | 优先修复 |
| 7 | P1 | Wayland XKB 解析拒绝数字 group selector；keymap fd 读取依赖共享 offset | `crates/y901-backend-wayland/src/keymap.rs:1101`；`window.rs:4016` | **本轮已修复并通过本地验证；待 CI 现代版本复验** |
| 8 | P2 | Tick 分发结果被丢弃；广播 `Relayout` 未持久化 layout 请求/标脏缓存 | `crates/y901-runtime/src/runtime.rs:1423`；`tree.rs:7485`、`:7678` | 下一批 |
| 9 | P2 | 帧内图集压缩/驱逐会移动/清除已录制 GPU 字形实例引用的 UV | `crates/y901-render/src/font_engine/engine.rs:1719`、`:2015`、`:2083` | 下一批 |
| 10 | P2 | `replace_root` 在关闭 Popup 前捕获焦点，Popup 焦点会覆盖背景恢复结果 | `crates/y901-ui/src/tree.rs:3277`、`:2615` | 下一批 |

### 1.2 审计时最优先的 3 个后续修复任务

1. **Runtime 任务 panic 隔离（P1）**：统一以 `catch_unwind` 保护 future 的
   poll/drop 与完成/取消收口，保证任务移除、句柄 resolve、worker 存活与补员。
2. **UI Tree Popup 契约修复（P1）**：命中/光标/拖放统一传递祖先裁剪与
   `children_clip`；`enforce_focus_scope` 豁免 Popup 焦点；同时补充对应回归测试。
3. **复杂脚本文本闭环（P1）**：集中化 script/joining/复杂文字判定；对
   Arabic/Indic 做真正上下文探针；让 Wayland 使用与 X11 一致的 `FontContext`。

### 1.3 当前工作树收口状态（2026-12-27，2026-12-28 更新）

以下状态以当前未提交工作树的源码与回归测试为准，不改变第 4、5 节
保留的审计时证据。真实设备、真实系统字体、真实输入法、读屏器与托管 CI 仍未
执行的项目继续标记 **NOT VERIFIED**。

| 审计项 | 当前状态 | 当前源码证据与边界 |
|---|---|---|
| AUD-01 Runtime future poll/drop panic | **已实现，本地测试通过** | `crates/y901-runtime/src/task.rs` 用 `catch_unwind` 隔离 poll/drop 并保证任务清理/worker 存活；取消、Ready、Pending 后取消、shutdown、poll panic 与异常 worker 测试覆盖 |
| AUD-02 Popup 命中/光标/拖放裁剪 | **已实现，本地测试通过** | `crates/y901-ui/src/tree.rs` 的 `popup_hit_and_cursor_respect_inherited_children_clip`、`popup_drop_target_outside_children_clip_is_ignored` |
| AUD-03 Popup focus scope | **已实现，本地测试通过** | `focus_scope_does_not_steal_focus_from_popup_on_layout` 与 Popup Tab 路由测试覆盖 active scope + layout |
| AUD-04 复杂脚本 shaping 门控 | **已实现，本地测试通过** | `crates/y901-render/src/text/script.rs` 作为单一属性表，集中 RTL/joining/Indic/complex 判定；`text::needs_shaping`、fallback 与序列探针共用；表测试覆盖全部 joining/Indic 复杂脚本 |
| AUD-05 字体序列支持探针 | **已实现，本地测试通过** | `font_engine/engine.rs` 的 `probe_sequence_support` 比较 joined/context 与独立输出、支持 self-pair/virama 组合；变体序列先要求 cmap format-14 显式 UVS 证据，缺少真实 shaping 替换证据时仍 fail closed（`❤️` 无 U+2764+FE0F 映射时返回 `SequenceUnsupported`/`PartialSequence`）；cmap-only 与稀疏 joining fixture 回归通过 |
| AUD-06 Wayland `FontContext` | **已实现；真实桌面 NOT VERIFIED** | `crates/y901-backend-wayland/src/font.rs` 通过 `WaylandFontLocator`/`WaylandFontSystem` + `SoftBackend::new_with_font_context` 接入；styled family/language/weight 与重建单测通过，Linux 目标编译由最终矩阵记录；真实 Weston/GNOME/KDE 字体目录未验收 |
| AUD-07 Wayland keymap 摄取 | **本地已实现；现代 CI 未验证** | `keymap.rs` 接受 `GroupN`/数字 selector；`read_keymap` 用 `pread`/有界偏移读取（共享 fd offset 场景已有 Linux 测试）；本轮（2026-12-27）WSL Ubuntu 22.04 / Weston 9.0.0 上 `scripts/wayland-smoke.sh` 9/9 实际重跑通过，CI 现代 libxkbcommon/Weston 14 仍待复验 |
| AUD-08 Tick/Relayout 调度 | **已实现，本地测试通过** | `tick_relayout_requests_persist_and_keep_next_wait_on_fast_path`；Tick 结果合并且 `Relayout` 持久化/标脏缓存 |
| AUD-09 帧内图集 UV 生命周期 | **已实现，本地测试通过；真实 GPU NOT VERIFIED** | `engine.rs` 的 `current_frame_glyph_is_pinned_against_eviction_and_compaction`、`compaction_pins_current_frame_l0_and_mips`、`frame_pin_covers_sized_and_shaped_glyph_paths`；Win32 缓存命中/压缩 pin 测试通过；真实 D3D11/EGL/WebGL 像素未验收 |
| AUD-10 Root replacement 焦点 | **已实现，本地测试通过** | `replace_root_restores_background_focus_after_closing_focused_popup` 等回归覆盖 Popup teardown 后恢复背景焦点 |
| AUD-11 Win32 剪贴板 `HGLOBAL` 泄漏 | **已实现，Windows 单测通过** | `crates/y901-shell/src/clipboard.rs` 新增 `GlobalClipboardBuffer` RAII 守卫；`SetClipboardData` 成功才 `disarm()`；`clipboard_global_guard_disarm_preserves_buffer_for_ownership_transfer` 验证转移所有权后仍有效 |
| AUD-12 Web 自动 dispose/注册表 | **已实现，本地静态/单测通过；真实浏览器 NOT VERIFIED** | `WasmState::dispose` 统一释放 `soft/gpu/present` 并触发一次性 `dispose_hook`；`wasm_entry.rs` 注册表在同 id/canvas 自动关闭时清理；`dispose_hook_fires_exactly_once` 等测试覆盖顺序 |
| AUD-13 Popup anchor 跟随 | **已实现，本地测试通过** | `tree.rs` 的 `anchor_binding` 保存 owner 并在 layout 解析当前/子矩形；`popup_anchor_tests` 覆盖移动、缩放、失效、嵌套与静态旧 API 兼容 |
| AUD-14 等数量可见性替换脏区 | **已实现，本地测试通过** | `equal_count_visibility_swap_dirties_hidden_old_and_appearing_new_rects` |
| AUD-15 Tick 广播覆盖 Popup | **已实现，本地测试通过** | `tick_broadcast_reaches_subscribers_inside_popup_without_double_counting` |
| AUD-16 Popup 关闭通知/Tooltip 状态 | **已实现，本地测试通过** | `Widget::on_popup_closed` + TooltipHost 状态同步；`framework_popup_close_resyncs_host_and_allows_fresh_hover_to_reopen` 与 `outside_click_closes_tooltip_and_resyncs_host_for_focus_reopen` |
| AUD-17 Dock 隐藏面板状态迁移 | **已实现，本地测试通过** | 状态遍历专用子节点钩子；`hidden_dock_panels_participate_in_duplicate_id_validation`、`widget_state_migration_includes_hidden_dock_panels`、`unmount_reaches_visible_and_hidden_panels_once` |
| AUD-18 Surrounding-text / TSF | **部分完成；真实 IME NOT VERIFIED** | X11 IBus、Wayland 与 Web 普通代理 `beforeinput` 已接入受控删除，六个可编辑控件按 revision/epoch/字素边界校验写回（Web fail-closed，重复待发请求不再次入队且不拦截浏览器默认删除，随后 `input` 全量快照接管；该路径有单测但真实浏览器行为仍 **NOT VERIFIED**）；Win32 已接入 TSF `ITextStoreACP`/组合 sink、有界 `GUID_PROP_ATTRIBUTE` 读取与 display attribute 投影、来源/世代隔离与原生弹层生命周期，状态机与 Win32 库测试通过；TSF 标准预定义属性中没有 `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，因此 clause 保持为空（IMM32 保留 `GCS_COMPCLAUSE`）；真实 Microsoft Pinyin/候选窗仍未验收 |
| AUD-19 TTC/OTC 非零 face 生产路径 | **部分完成；真实系统 collection NOT VERIFIED** | `FaceSlot`/`FontCatalog`/显式 bytes/shaping/rasterization/CFF OTC 固定 fixture 保留精确 `face_index`；平台 locator 目录路径保留 face index；仓内旧路径调用已统一使用 `resolve_font_face` + `new_with_face` 与 `register_platform_fallback_faces`（公开兼容函数 `resolve_font_path` 只返回路径），真实系统 TTC/OTC 发现与运行未验收 |
| AUD-20 旧文本变换缩放 | **已实现，本地测试通过** | `font::legacy_text_geometry` 统一驱动背景高度与装饰线；`legacy_scaled_text_scales_background_and_decorations_with_glyphs`、`legacy_scaled_text_decorations_follow_the_scaled_cell_height` |
| AUD-21 已入队 Close 丢弃 | **已实现，本地测试通过** | `session.rs` 对接收端 drop/Abort 路径回写一次 `CloseFailed`（仅忽略内部 Abort）；相关会话回归测试通过 |
| AUD-22 初始/替换树重复 id | **已实现，本地测试通过** | `UiTree::try_new`/`try_replace_root*` 在挂载/状态恢复前检查全局（含隐藏 Dock 面板）重复 id；旧 panic 入口保持兼容并测试 |
| AUD-23 公开可变逃逸 API | **部分完成（兼容性保留）** | `with_node_mut` 自动失效布局/脏区/后裔缓存并有 debug 结构逃逸保护；新增 additive 的 `with_node_state_mut` / `with_popup_state_mut` 处理仅视觉/语义状态更新，不请求重排、局部标脏并按目标矩形及子树墨迹边距扩展，同时刷新语义 revision，调试构建拒绝结构/布局/可见性逃逸；`debug_verify_invariants` 保持只读检查；`root_mut`/`find_mut` 等公开逃逸入口仍为兼容性保留，1.0 前需继续评估收窄 |
| AUD-24 DPAPI 长度截断 | **已实现，本地测试通过** | `secret.rs::checked_blob_len` 使用 `u32::try_from` 并返回超限错误；边界测试覆盖 `u32::MAX` 与 `+1` |
| AUD-25 探针 RTL/joining 表漂移 | **已实现，本地测试通过** | 所有方向/joining/Indic/complex 谓词统一由 `text/script.rs::script_properties` 派生，原分散表删除；表覆盖与 fallback 一致性测试通过 |
| AUD-26 Unix 字体文件缓存身份 | **已实现，本地测试通过；真实桌面替换 NOT VERIFIED** | `LinuxFontLocator`/`SystemFontSignature` 与 Wayland `FileStamp` 纳入 `dev/ino/ctime/ctime_nsec`；同长度且恢复 mtime 的替换会刷新快照并分配新 `FontResourceId`，系统字体签名也会失效；X11/Wayland 定向用例各连续 5 次通过 |
| AUD-27 Win32 DirectWrite 字体缓存内容复核 | **已实现，Windows 单测通过；真实替换 NOT VERIFIED** | 生产目录刷新在独立暂存缓存中重读命中文件；size/last-write-time 只用于单次构建内去重；元数据相同仍强制复核字节，字节未变保留原 `FontResourceId`；Win32 默认/shaping 测试与 locator 定向 5 轮通过 |

## 2. 当前架构与模块依赖

### 2.1 分层

```text
应用 / y901::app / retained-mode Host
        │
        ▼
y901-shell（组合根、平台选择、剪贴板/文件对话框/密钥/快照/Web 导出）
        ├── y901-runtime（Host、事件翻译、会话、任务、诊断、多窗口）
        ├── y901-widgets（基础/复合控件；仅依赖 core/ui）
        ├── y901-render（字体身份、fallback、shaping、软光栅、GPU 场景）
        ├── y901-ui（Widget/UiTree、布局、事件、主题、文本契约、语义）
        └── 平台后端
                ├── y901-backend-win32（Win32 + D3D11/WARP + IME + UIA）
                ├── y901-backend-x11（自研 X11 + 可选 EGL/GLES3 + IBus + AT-SPI）
                ├── y901-backend-wayland（实验性 xdg-shell + wl_shm + 可选 AT-SPI）
                └── y901-backend-web（wasm32 + Canvas2D/WebGL2 + DOM/ARIA）
```

| Crate | 职责 | 关键边界 |
|---|---|---|
| `y901-core` | 区间集合、Unicode 宽度等纯数据 | 不依赖 UI/平台 |
| `y901-ui` | `UiTree`、布局、事件、焦点/捕获、文本策略、Typography 类型、语义 | 不引用具体渲染器或后端 |
| `y901-render` | `backend_font` 身份、字形引擎、私有 fallback/mapping、shaping、atlas、软光栅、`GpuScene` | 不依赖 runtime/widgets/平台后端 |
| `y901-widgets` | 可复用控件与表单组合 | 只依赖 `y901-core`/`y901-ui`；渲染仅 dev 依赖 |
| `y901-runtime` | 平台无关运行时、任务、会话、帧循环、诊断 | 不引用具体平台后端 |
| `y901-a11y` | `Semantics` → AccessKit / UIA / AT-SPI / ARIA 映射 | 不拥有控件、不参与布局 |
| `y901-backend-win32` | Win32/D3D11/WARP/IME/DPI/原生弹层/UIA | 实现 runtime 契约；不反向污染 UI |
| `y901-backend-x11` | 自研 X11 协议、EGL/GLES3、软件上屏、IBus、AT-SPI | 不链接 Xlib/xcb，不编译 C |
| `y901-backend-wayland` | 实验性 xdg-shell/wl_shm/seat/keymap/clipboard/text-input | 仅 Linux；默认不启用；不视为 X11 等价替代 |
| `y901-backend-web` | wasm32、Canvas2D/WebGL2、DOM 输入、显式字体、ARIA | 仅 wasm32；桌面不编译 |
| `y901-extras` | 可选终端 Grid/VT/PTY | 仅非 wasm 的 `terminal`/`extras` 依赖链 |
| `y901-shell` | 后端选择、`create_runtime`、OS 适配、Web 导出入口 | 组合根，不承载业务逻辑 |
| `y901` | facade、prelude、feature 转发、模块别名 | 唯一常用入口；不隐藏平台类型 |

### 2.2 数据流与不变量

1. 平台事件 → `RawEvent` → `UiEvent`，经 `Host` 与 `UiTree::dispatch` 并行观察并合并。
2. 控件返回 `EventResult`、命令与失效意图；`UiTree` 统一更新焦点、捕获、脏区、
   布局缓存与语义 revision。
3. 布局按约束与缓存重算受影响节点；`paint_order` 记录前序、矩形、祖先裁剪与墨迹。
4. 控件仅通过 `RenderCtx` 录制；`SoftBackend` 与 GPU 场景/后端消费同一几何。
5. 无障碍语义由 `Widget::semantics` 生成的快照映射到平台桥。
6. 默认 feature 为空；`shaping`、`a11y`、`wayland`、`webgl`、`terminal` 等均显式开启，
   平台依赖通过 `cfg(target_os)` / `cfg(target_arch)` 隔离。

## 3. 已实现能力与明确缺口

### 3.1 已有代码证据支撑的能力

- **UI/Layout**：Flex/Grid/Wrap/Stack、`LayoutCache`、焦点与模态作用域、指针捕获、
  三阶段事件路由、Popup 宿主策略、局部重绘与脏区、控件状态保存/恢复。
- **Typography/Text**：`FontContext`/`FontResourceId`/`ResolvedFaceId`/`FaceSlot`、
  TTC/OTC face index 身份、rustybuzz shaping、Unicode Bidi、字素簇边界、
  caret/selection/IME preedit、行盒与基线/ink/layout 几何、行缓存与字形图集；
  `FontStretch` 与受限 `FontLanguage` 已进入请求/缓存身份，Win32/X11/Wayland
  生产 `FontPolicy` 在固定全局列表内提供语言级 fallback 重排（不自动推断
  locale，不是完整 BCP-47/ICU）。
- **Runtime**：多窗口会话、可取消任务运行时、帧预算/Tick、控制面、诊断快照、
  异常收尾路径。
- **Rendering**：SoftBackend、`GpuScene`、D3D11/EGL-GLES3/WebGL2 上屏路径、
  离屏 Layer、设备丢失重建与图集/图片恢复路径。
- **平台**：Win32 DirectWrite/WARP/IME（IMM32 回退 + TSF 适配）/DPI/UIA、X11 自研协议/IBus/EGL/AT-SPI、
  实验性 Wayland（wl_shm/seat/keymap/clipboard/presentation/部分 text-input）、
  Web Canvas2D/WebGL2/ARIA/IME 代理。
- **工程门禁**：Windows/Linux/Web/deny CI、完整 feature-key 白名单与 feature graph、
  架构白名单、发布治理文档/`SECURITY.md`/advisory ignore 对齐、文档链接、版本一致性、
  零 C 守卫、字体 fixture 哈希与 Web 体积预算。

### 3.2 尚未交付或未验证的能力

- **生产 fallback 全闭环**：`text/mapping.rs` 是 shaping 内部私有 mapping/ownership
  校验基础设施，已由 `text/layout.rs` 的单次 shaped layout 构造调用；它不是生产
  fallback 入口，没有自动选面/重选 face 的生产 fallback caller。完整跨平台
  deterministic fallback、shaping 后自动重选 face、真实系统字体与设备验收仍未
  完成，见 [TEXT_PIPELINE.md](../TEXT_PIPELINE.md)。
- **TTC/OTC 非零 face 的真实系统运行验收**：catalog/身份层与仓内旧路径均已保留
  或传递 face index；真实系统 collection 的 locator 发现与运行选择未验收。
- **IME 完整生命周期**：Win32 已接入 TSF `ITextStoreACP` /
  `ITfContextOwnerCompositionSink` 适配、owner/source/epoch 隔离、原生弹层
  focus source 生命周期与受控 `ImeReplace` 事务，并保留 IMM32 回退；TSF 属性经
  有界 `GUID_PROP_ATTRIBUTE` 读取投影；TSF 标准预定义属性中没有
  `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，因此 clause
  保持为空（不伪造，IMM32 保留 `GCS_COMPCLAUSE`）；
  reconversion 与真实 Microsoft Pinyin/候选窗仍未验证。X11 IBus、实验性 Wayland
  （含保守 content type 映射与 surrounding/delete）与 Web 普通代理 `beforeinput`
  的受控删除/替换事务已接入；六个可编辑控件（含 `RichTextEditor`、`NumberInput`）
  按修订号/世代/
   字素边界校验写回，但真实中文/日文/韩文输入法与候选窗验收仍未完成。
- **真实平台/设备验收**：D3D11/WARP、EGL/GLES3、WebGL 真实像素与上下文丢失恢复，
  Narrator/UIA 人工朗读、Orca/AT-SPI 真实桌面、真实中文/日文/韩文输入法、
  真实 GPU 帧时间与物理触摸/手写笔，均为 **NOT VERIFIED**。
- **原生 Wayland 生产级能力**：仅在首次映射前发送嵌套 `xdg_popup.grab`，已映射/
  重定位后按协议禁止补发；无 GPU/dmabuf、无自适应帧调度、无完整 IME/非 Latin
  布局验收、无 GNOME/KDE 真实多弹层与分数缩放验收。
- **macOS/移动端**：macOS 按当前项目决策暂缓；Android/iOS 无后端。

更完整的平台矩阵见 [PLATFORMS.md](../PLATFORMS.md) 与 [STATUS.md](../STATUS.md)。

## 4. Top 10 问题的证据与修复建议

> 本节保留审计时定位的原始证据与建议；当前处置状态见第 1.3 节。

### 4.1 P1 · Runtime 任务 `Future::drop` panic 未隔离

- 契约声称任务 panic 会被捕获，不会杀死工作线程或破坏运行时：
  `crates/y901-runtime/src/task.rs:28`。
- 但 `TaskCell::request_cancel` 在 `inner.finished = true` 后直接 `drop(future)`，
  再调用 `finish_with_cancel`：`task.rs:318`–`:337`。
- `run_once` 在就绪完成、poll panic、Pending 后取消路径同样无保护地 `drop(future)`：
  `task.rs:365`–`:453`。
- `worker_loop` 直接 `task.run_once()`，无 panic 边界：`task.rs:746`–`:768`。
  `ensure_workers` 只在创建线程失败时回退计数，线程异常退出不会补员：
  `task.rs:713`–`:744`。
- **影响**：自定义 future 的析构 panic 会让任务保持 `Pending`、句柄永久等待、
  活跃任务泄漏；若全部 worker 退出，后续队列永久停滞。
- **建议**：统一用 `catch_unwind` 保护 poll 与 future drop；用 guard 确保
  `remove_task`/resolve 必达；worker 顶层捕获 panic 并回退/补建 worker；
  增加取消、Ready、poll panic、Pending 后取消、shutdown 五组 Drop-panic 测试。

### 4.2 P1 · Popup 命中/光标/拖放忽略继承裁剪

- 浮层子树命中使用 `deepest_at`：`tree.rs:458`–`:478`。它只检查节点自身
  `rect ∩ clip`，递归时不传祖先 clip，也不应用 `children_clip`。
- 主树索引正确累积祖先 clip 并应用 `children_clip`：`tree.rs:4987`–`:5075`。
- 浮层命中调用链：`popup_hit` → `deepest_at`（`tree.rs:5954`）、
  Popup 位置事件分发（`tree.rs:7262`）、`PointerCancel`（`tree.rs:6929`）、
  `drop_target_in_popup`（`tree.rs:9105`）；`cursor_at` 的 Popup 递归同样缺少
  继承裁剪切（`tree.rs:5781`–`:5805`）。
- **影响**：Popup 内 `ScrollView`/Grid 裁剪掉的不可见控件仍可能接收点击、悬停、
  光标与拖放目标，视觉与命中不一致。
- **建议**：让 `deepest_at` 与光标/拖放遍历接收 `inherited_clip` 并逐层应用
  `clip()` 与 `children_clip(child_rect)`；补 Popup 内 ScrollView 溢出节点回归测试。

### 4.3 P1 · 显式 focus scope 在下一次 layout 抢走 Popup 焦点

- `enforce_focus_scope` 把 `focus_path == None` 的焦点视为作用域外：
  `tree.rs:4605`–`:4622`；layout 末尾无条件调用它（`tree.rs:4866`–`:4869`）。
- Popup 焦点没有主树路径；`set_focus_with_source` 允许 Popup 目标
  （`tree.rs:3568`），`contain_focus_in_active_scope` 明确豁免 Popup 焦点
  （`tree.rs:5729`），文档也声明 Popup 保持自身焦点规则（`tree.rs:5580`）。
- **影响**：打开带可聚焦子项的 Popup 后，下一次 layout 会把焦点拉回主作用域，
  键盘导航/输入立即失效。
- **建议**：`enforce_focus_scope` 与 `contain_focus_in_active_scope` 共用 Popup
  豁免；增加“active scope + 打开 Popup + layout”回归测试与键盘投递断言。

### 4.4 P1 · 整形门控遗漏复杂/连接脚本

- `needs_shaping` 仅按手工脚本白名单判断：`crates/y901-render/src/text/layout.rs:260`–`:303`。
- fallback 上下文分类却已包含 Mand、Adlm、Rohg、Sogd、Sogo、Elym、Chrs 等
  连接脚本，以及更多 Brahmic/Indic 脚本：`font_engine/fallback.rs:88`–`:140`；
  Mongolian 也未进入 `is_arabic_script`。
- 门控影响 Soft/GPU/Win32/Wayland legacy 路径，例如
  `crates/y901-render/src/soft.rs:3574`、`gpu.rs:2264`、
  `crates/y901-backend-win32/src/backend/mod.rs:948`。
- **影响**：这些脚本在未启用 styled 路径时绕过 shaping，丢失连写变形、上下文
  替换、重排与正确的 shaped 宽度/光标映射；回退分类与整形门控互相矛盾。
- **建议**：建立集中式 Unicode script/joining/complex-text 判定并与 fallback
  共用；表驱动测试覆盖 joining、Brahmic、Mongolian、Hangul Jamo、组合记号与 emoji。

### 4.5 P1 · cmap/非零 glyph 探针误判复杂字体覆盖

- `needs_sequence_probe` 对单 scalar cluster 直接跳过，且 `sequence_supported`
  直接返回 true：`engine.rs:1350`–`:1361`。
- `probe_sequence_support` 只要 shaped glyph 均非 0 即返回 true；仅 emoji 序列
  才比较“联合 vs 独立”输出：`engine.rs:1388`–`:1415`。
- 面选择与 `FullyCovered` 判定依赖该结果：`engine.rs:1232`–`:1283`。
- **影响**：仅有 cmap、无 GSUB/GPOS 的 Arabic/Indic 字体也会被判为完整支持，
  阻止回退到真正具备整形表的字体，输出孤立形式、错误连写或缺少 reordering。
- **建议**：对上下文敏感脚本构造代表性序列探针，比较 joined/context 输出与独立
  scalar 输出；加入“cmap-full、无 GSUB/GPOS”反例 fixture，断言触发
  `SequenceUnsupported` 并回退。

### 4.6 P1 · Wayland 绕过 `FontContext`（已在后续工作树修复）

- 原问题：`build_soft` 直接按路径构造 `MyFontEngine::new` 并注册路径 fallback，
  引擎 `context_snapshot` 为 `None`，导致 `TypographyStyle` 的
  family/weight/style 匹配、显式 fallback、语言级回退与 catalog 变体选择不生效。
- **已修复**：当前 `crates/y901-backend-wayland/src/font.rs` 通过私有
  `WaylandFontLocator`/`WaylandFontSystem` 使用 `fontdb`、`FontContext`/
  `FontCatalog`、`platform_font_policy()`（含固定全局表内语言级重排）与
  `SoftBackend::new_with_font_context`，styled family/weight/style/stretch/
  language 与 shaped cache identity 与 X11/Win32 使用统一机制；目录失败时回退
  既有路径并保持旧 catalog/revision。
- **剩余边界**：真实 GNOME/KDE/Weston 系统字体、styled 运行与真实输入法/候选窗
  验收仍未完成（**NOT VERIFIED**）。

### 4.7 P1 · Wayland XKB keymap 摄取（本轮已修复并通过本地验证）

- **缺陷 1**：基线 `parse_group_selector` 强制 `.strip_prefix("group")`，
  拒绝 libxkbcommon 1.11+ 的 `type[1]=`/`symbols[1]=`；Linux CI 日志明确出现
  `Wayland keymap 解析失败，回退内置 US 映射：UnsupportedGroup`。
- **缺陷 2**：基线 `read_keymap` 把 fd 转成 `File` 后直接 `read`，依赖当前共享
  文件偏移为 0；CI 日志出现 `keymap 截断：期望 34206 字节，实际 0 字节`。
- **当前修复**：
  - `keymap.rs:1101`：同时接受 `GroupN` 与裸十进制 `N`，要求非空且全为 ASCII
    数字，限制 `1..=MAX_GROUPS`；新增数字 selector 与非法 selector 测试。
  - `window.rs:4016`：改为 `FileExt::read_at(..., offset)`（绝对偏移 `pread`），
    不改变共享 file description offset；测试把共享偏移显式移到 EOF 后仍完整读取。
- **状态**：本轮修复已通过 Windows 全工作区 check/clippy/lib tests、WSL Wayland
  默认 lib tests（130 passed / 0 failed / 9 ignored）、Wayland all-features
  clippy 与 9 项 Weston smoke。2026-12-27 最终验证在 WSL Ubuntu 22.04.5 /
  libxkbcommon 1.4.0 / Weston 9.0.0 上实际重跑了 workspace lib tests
  （最后批次 3498 passed / 0 failed / 11 ignored）、`scripts/wayland-smoke.sh`（9/9）与
  私有总线 AT-SPI smoke；CI 的现代 libxkbcommon/Weston 14 环境仍需推送后复验。

### 4.8 P2 · Tick 结果与广播 `Relayout` 未进入下一帧调度

- `run_loop` 在 Tick 前固定 `was_busy`，随后丢弃
  `tree.dispatch(&UiEvent::Tick)` 返回值：`runtime.rs:1423`–`:1441`。
- 广播不记录 `relayout_from`：`tree.rs:7678`–`:7702`；`finish_dispatch_with`
  仅在 `who = Some(id)` 时 `cache.mark_dirty`：`tree.rs:7485`–`:7538`，
  广播无目标时只置全窗脏区，不置 `layout_requested`。
- 下一帧等待只看 `was_busy || tick_subscribers > 0`：
  `runtime.rs:1096`–`:1135`；若组件在 Tick 后取消 `wants_tick`，
  `Redraw` 可能进入空闲等待（默认 100ms，`Y901_IDLE_WAIT_MS=0` 为 30s）。
- **影响**：仅由 Tick 触发的 `Relayout` 可能永不 relayout；`Redraw` 可能延迟一整个
  空闲周期；`ToastQueue` 等订阅者到期收起时几何/索引陈旧。
- **建议**：合并 Tick 返回结果；`EventResult::Relayout` 在树内持久化
  `layout_requested` 并标脏目标/根缓存；等待计算把待重绘/待布局视为忙。

### 4.9 P2 · 帧内图集压缩/驱逐破坏已录制字形 UV

- GPU 绘制在录制时固化绝对 atlas 坐标：`gpu.rs:1415`–`:1491`、
  `gpu.rs:1822`–`:1849`；Win32 D3D 路径同理（
  `crates/y901-backend-win32/src/backend/mod.rs:2637`–`:2824`）。
- 同帧继续插入字形时，`insert_into_atlas` 会 `compact_atlas`，必要时驱逐并再次
  压缩：`engine.rs:1719`–`:1757`。
- `compact_atlas` 移动存活槽并清 mip：`engine.rs:2015`–`:2080`；`evict_one`
  移除并清零最冷槽（无冷字形时包括当前帧字形）：`engine.rs:2083`–`:2125`。
- 图集上传在整帧录制之后（如 X11 `window.rs:4588`、Web `lib.rs:1296`、
  Win32 `backend/mod.rs:2045`）。
- **影响**：图集压力下，同帧较早录制的字形采样旧 UV，出现空白/错误/残留像素。
- **建议**：为当前帧引用字形建立 pin 集，帧结束前禁止移动/驱逐；或把 UV 解析
  延迟到 finish 后按稳定字形身份解析。覆盖 sized/shaped/legacy 三路径测试。

### 4.10 P2 · Root replacement 捕获焦点早于 Popup 关闭

- `replace_root_with_states_internal` 在 `close_all_popups()` **之前**保存
  `previous_focus`：`tree.rs:3277`–`:3288`。
- `close_all_popups` 会恢复背景焦点：`tree.rs:2615`–`:2666`。
- replacement 随后清空焦点，并用早先保存的 Popup 焦点恢复：`tree.rs:3390`–`:3410`；
  新树中不存在 Popup 子项，恢复失败，最终焦点变为 `None`。
- **影响**：背景控件聚焦 → Popup 子项接管 → 重建 root 时，背景焦点被旧 Popup
  焦点覆盖并丢失，键盘/无障碍用户失去当前位置。
- **建议**：在 Popup teardown 之后捕获有效焦点（或采用 teardown 的恢复结果）；
  增加背景+Popup 双焦点下 replacement 测试，断言背景节点仍聚焦。

## 5. 其他已确认问题（P2/P3）

> 下表同样保留审计时问题与证据；当前收口状态以第 1.3 节为准。

| ID | 级别 | 问题 | 证据 | 建议 |
|---|---|---|---|---|
| AUD-11 | P2 | Win32 剪贴板失败路径泄漏 `HGLOBAL` | `crates/y901-shell/src/clipboard.rs:190`–`:208`；`GlobalLock`/`SetClipboardData` 失败未 `GlobalFree` | 未转移所有权的分支释放 `HGLOBAL` 再关闭剪贴板 |
| AUD-12 | P2 | Web 自动 dispose 不移除 runtime registry，且保留 `soft/gpu/present` | `crates/y901-backend-web/src/lib.rs:437`–`:505`、`:2934`；`crates/y901-shell/src/wasm_entry.rs:235`、`:840` | 自动关闭走统一卸载路径；释放渲染器并允许同 id/canvas 重启 |
| AUD-13 | P2 | Popup anchor 只在打开时保存一次，触发器移动后不跟随 | `tree.rs:2419`、`:4753`；ComboBox/DatePicker/Popover/MenuBar 一次性捕获 rect | 保存 anchor 节点 id 并在布局时解析当前 rect，或提供 anchor 更新 API |
| AUD-14 | P2 | 等数量可见性替换时，新出现节点不进脏区 | `tree.rs:4914`–`:4950` 仅在 `before.len() != nodes.len()` 时收集新增键 | 始终按 key 集合差处理新增节点；补同级 A/B 反向显隐测试 |
| AUD-15 | P2 | Tick 广播不遍历 open Popup，`tick_subscribers` 也不计入 | `tree.rs:7678`–`:7702`、`:9163` | 广播 root 与各 Popup 根并合并 subscriber 计数 |
| AUD-16 | P2 | 框架主动关闭 Popup 无关闭通知，`TooltipHost` 状态可陈旧 | `tree.rs:2494`–`:2666`；`crates/y901-widgets/src/tooltip.rs:206`–`:234` | 增加关闭生命周期回调或共享 open generation；补 Escape/外部点击测试 |
| AUD-17 | P2 | `save_widget_states` 遗漏 Dock 隐藏面板 | `tree.rs:3444`–`:3485` 只走 `children()`；`dock.rs:231`、`:1307` 隐藏面板存私有 `hidden` | 增加状态遍历专用子节点钩子；补隐藏有状态面板迁移测试 |
| AUD-18 | P2 | Wayland/IBus surrounding-text 删除请求被丢弃；Win32 缺 TSF TextStore | `text_store.rs:47`–`:66` 只读能力；`wayland/window.rs:2642`、`:3788`；`x11/ime/ibus.rs:627`；`win32/ime.rs:49`–`:211` | 先做 revision/epoch 校验的删除事务与 `done` 顺序；Win32 再接 TSF 适配层 |
| AUD-19 | P2 | 路径 fallback 硬编码 TTC/OTC face 0 | `font_engine/engine.rs:1488`–`:1490`；候选路径含 `msyh.ttc`/`simsun.ttc`/`Nirmala.ttc`/`NotoSansCJK-Regular.ttc` | 传递已验证 `FaceSlot`/catalog 条目，保留 face index 与 variation |
| AUD-20 | P2 | 旧文本变换路径只缩放字形/推进，背景高度与装饰线未同比例缩放 | `soft.rs:3613`–`:3620`、`:3716`–`:3724`；`gpu.rs:2276`–`:2301` | 统一从缩放后的 cell/ascent 派生背景高度、装饰线 y 与粗细 |
| AUD-21 | P3 | 已入队 Close 在接收端 drop/Abort 路径被静默丢弃 | `crates/y901-runtime/src/session.rs:846`、`:874`；`runtime.rs:987`–`:1023` | 对丢弃的 Close 产生一次 `CloseFailed`，仅忽略内部 Abort |
| AUD-22 | P3 | `UiTree::new`/root replacement 不强制全局 WidgetId 唯一 | `tree.rs:1505`、`:1586`、`:3384`；动态入口会拒绝重复 id | 在提交索引前统一校验重复 ID（返回错误或 debug 拒绝） |
| AUD-23 | P3 | 公开可变绕过 API 可静默破坏索引/缓存/重绘一致性 | `tree.rs:3236`、`:2463`、`:6259`、`:6145`、`:3145`；`widget.rs:3776` | 收窄/封装为带 dirty 事务的 API；增加 debug 一致性检查 |
| AUD-24 | P3 | Win32 DPAPI 输入长度 `as u32` 静默截断 | `crates/y901-shell/src/secret.rs:86`、`:118` | 使用 `u32::try_from`，超限返回明确错误 |
| AUD-25 | P3 | 序列探针 RTL 脚本表漏列多种连接脚本 | `font_engine/fallback.rs:88` vs `:159` | 方向与 script 属性统一推导，避免双表漂移 |
| AUD-26 | P2 | Linux 字体资源缓存与系统字体签名只比较长度/mtime，同长度且恢复 mtime 的替换可复用旧字节/旧资源 ID | `crates/y901-backend-x11/src/font_locator.rs` 的 `FileStamp`/`SignatureEntry`；`crates/y901-backend-wayland/src/font.rs` 的 `FileStamp` | Unix 文件身份加入 `dev/ino/ctime/ctime_nsec`，补 X11/Wayland 替换回归测试 |
| AUD-27 | P2 | Win32 DirectWrite 资源缓存只比较 size/last-write-time，同长度且恢复 last-write-time 的替换可复用旧字节/旧资源 ID | `crates/y901-backend-win32/src/backend/font/locator.rs` 的 `CachedResource` 与 `resource_for_file` | 生产刷新改用独立暂存缓存并逐文件复核字节；未变化保留身份，变化分配新 ID，补定向回归测试 |

## 6. 并发与生命周期风险

- **Runtime 任务**：除 `AUD-01` 的 drop-panic 外，取消采用协作式（pending future
  在下次轮询边界丢弃），属于已写明契约；当前已补齐 poll/drop panic 隔离、清理与
  worker 补员，不改为强制线程取消。
- **UI Tree**：焦点、指针捕获、Popup、焦点作用域、根替换之间存在多条交叉状态机。
  审计中的 Popup 裁剪/焦点、root replacement、等数量替换脏区、anchor 与 Tick
  缺口已补交叉状态回归测试；真实平台输入/IME 状态机仍未验收。
- **渲染资源**：各后端已具备设备丢失重建与资源代次/缓存失效框架；当前帧字形
  pin 已防止帧内压缩/驱逐移动已录制 L0/mip UV，真实 D3D11/EGL/WebGL 设备丢失
  与像素恢复仍为 **NOT VERIFIED**。
- **Web/WASM**：自动关闭与显式 dispose 已汇合到统一释放 + 注册表清理钩子；
  真实浏览器生命周期、GPU 上下文与输入法仍未验收。
- **平台 FFI**：`unsafe` 块约 480 处，主要集中在 Win32 窗口/D3D11/DirectWrite 与
  X11 EGL/GL。多数带 SAFETY 说明与 RAII；Win32 剪贴板错误分支已改为 RAII
  释放未转移 `HGLOBAL`，但广泛 FFI 错误分支与真实设备行为仍需持续审计。

## 7. 性能与可扩展性

- 当前工作树基准覆盖 100 / 1,000 / 5,000 / 10,000 / 20,000 / 50,000 widgets 的
  冷布局/宽度变化/缓存命中、单/批量更新、事件分发、虚拟滚动、文本布局/shaping、
  Soft 帧与 GPU 场景 CPU 侧录制，原始数据见
  [performance/BENCHMARKS.md](../performance/BENCHMARKS.md)。
- **剩余基准边界**：真实 GPU 上屏/呈现/上下文恢复、超长复杂脚本文档、多显示器
  DPI 抖动和长期内存压力仍未验证。
- **缓存容量边界（2026-12-27）**：文本/字体/布局缓存已明确按实例的估算
  retained bytes 预算与退化行为（shaped 布局 64 槽 / 4 MiB / 单条 1 MiB、
  比例布局 4 MiB / 单条 1 MiB / 默认 64 条、单控件 `TextLayoutCache` 2 MiB、
  字形元数据 16,384 项且图集固定 16 MiB、fallback plan 8 条 / 2 MiB / 单条
  512 KiB、候选 face 链 32 条 / 1 MiB / 单条 64 KiB、coverage 4096 项），
  超限仍返回当前正确布局但跳过缓存或按 LRU/FIFO 淘汰最旧项，并有直接单测
  覆盖。预算不是进程 RSS 硬上限：缺字/替身完整计数表按契约随不同字符增长，
  多窗口/多控件按实例累计；长期 RSS/多窗口压力与真实 GPU 资源仍为
  **NOT VERIFIED**。详见 [PERFORMANCE.md](../PERFORMANCE.md)。
- **已知算法路径**：
  - 局部重绘 `render_candidates` 线性扫描 `paint_order`：`tree.rs:5512`。
  - 命中 `raw_hit_index` 逆序线性扫描：`tree.rs:6029`。
  - `find`/`find_mut` 为 O(n) 全树前序查找，文档已标明：`tree.rs:6194`、`:6259`。
- **策略**：先补可复现基准并记录硬件/版本/数据，再决定是否引入 Tile/BVH/空间索引；
  当前 50,000 widgets 局部重绘约 245 µs、全量约 1,055 µs，数据尚不支持引入空间
  索引；单控件状态更新约 35 ms 是已知保守失效成本，未宣称已优化。
- **大型模块**：`tree.rs`（约 16k 行）、`text_area.rs`（约 11k 行）、
  `win32/window.rs`（约 11k 行）、`x11/window.rs`（约 10.6k 行）持续增大，
  增加审查与生命周期测试成本。未来可按职责拆文件，但必须保持公共 API 与
  行为不变，且不与紧急 correctness 修复混在同一提交。

## 8. API 设计与技术债

- **可变逃逸接口**：`root_mut`、`find_mut`、`with_node_mut`、`node_as_mut`、
  `popup_as_mut`、`with_popup_mut`、`Popup::widget_mut` 与
  `Widget::children_mut` 允许绕过布局/脏区/索引机制。`with_node_mut` 已自动
  失效缓存并带 debug 结构逃逸保护，新增 `debug_verify_invariants` 可检查索引/
  焦点/捕获；`with_node_state_mut` / `with_popup_state_mut` 为不改几何的
  视觉/语义状态提供低成本事务，避免旧入口的整树重排与整窗失效，并将隐藏、
  未布局、未索引或原生浮层目标保守升级为整窗标脏；其余公开入口为兼容性保留，
  仍将一致性责任交给调用方（AUD-23）。
- **ID 唯一性（已收口）**：`UiTree::new`/`replace_root*` 与动态入口统一拒绝重复
  id，并在挂载/状态恢复前检查隐藏 Dock 面板；旧 panic 入口保留但结果一致。
- **测试专用能力隔离**：DirectWrite fixture injection、`test_fonts` helpers
  均通过 `#[cfg(test)]` / 测试模块约束；需继续保持不进入发布 API。
- **`doc(hidden)` 桥接**：Wayland 剪贴板全局函数等为 shell 内部集成桥；
  需保持“非稳定应用 API”注释，避免被外部用户误当稳定接口。
- **纯 Rust/零 C 约束**：依赖白名单与 `no_c_deps` 守卫有效，不应为短期平台特性
  引入编译期 C 依赖。

## 9. 测试、CI 与平台缺口

- **CI 覆盖**：Windows workspace check/clippy/lib tests/集成测试/UIA/native features；
  Linux workspace check/clippy/lib tests/shaping/X11/AT-SPI/Wayland smoke；
  Web wasm32 check/feature matrix/体积门禁；deny/licenses。
- **当前工作树补充（2026-12-27 本轮直接验证）**：`.github/workflows/ci.yml`
  与 `.github/workflows/release.yml` 均已配置 `cargo audit` 门禁（结果仍需托管
  runner 复核）；AUD-01…26 的本地回归、文档一致性、固定 fixture 哈希与架构守卫
  已在当前工作树重跑，真实 Chrome 的 Canvas2D/WebGL2/AXTree 冒烟与 5/5 离线
  消费者检查也已通过；`RUSTSEC-2026-0724`（原 `zbus 5.19.0`）已通过 Cargo
  包别名改用精确固定的 `nexaccess-unix 0.3.11`（`zbus 6.9.0`）端口解除，
  本地 `cargo deny` / 在线 `cargo audit` 均通过，明细见下节。
- **本轮暴露的 CI 薄弱点**：Wayland keymap smoke 依赖 CI 的现代 libxkbcommon
  输出格式，而本地 Weston 9 通过、CI Weston 14 失败；现有单测没有覆盖
  `type[1]=` / `symbols[1]=` 数字 selector 与“共享 fd offset 在 EOF”场景。
  本轮已补测试，但最终仍需在 CI 的真实 libxkbcommon 1.13/Weston 14
  环境复验。
- **未在自动化中完成**：Miri、真实 GPU 驱动恢复、真实中文/日文/韩文 IME、
  屏幕阅读器真人验收、Wayland GNOME/KDE 多弹层/grab/分数缩放、macOS。
- **测试组织**：核心单测与集成测试较充足；需要优先补“状态机交叉组合”测试：
  Popup × 裁剪 × 焦点作用域 × root 替换、Tick × Relayout × 等待预算、
  图集压力 × 同帧录制、future Drop panic。

### 9.1 最终本地验证矩阵（2026-12-27）

Windows 构建 target 位于非 C 盘独立目录；最后 Linux 复验使用 WSL 内存 tmpfs
独立 target（关闭调试符号，不写 C 盘），未修改 Git index/HEAD，未提交或推送。
完整命令与逐项结果以
[STATUS.md](../STATUS.md) 的「最终本地验证快照」为准，摘要如下：

- **Windows 本机**：最后源码变更后复跑 `cargo fmt --check`、all-targets
  check/clippy（默认与 all-features，`-D warnings`）、`cargo test --workspace
  --lib`（3519 passed / 0 failed / 4 ignored）、all-features lib tests
  （3837 passed / 0 failed / 4 ignored）、doctest（17 passed）、
  `RUSTDOCFLAGS=-D warnings` rustdoc、`y901-widgets --features shaping`
  （1173/1 ignored）、Win32 默认（397/2 ignored）与 shaping（419/2 ignored）、
  Web `webgl,web-editable-mirror`（293）；同工作树前序批次还通过 Windows
  集成/golden/鲁棒性、render shaping（600/1 ignored）、facade shaping（110）、
  `windows-uia`（118）、`a11y`（109）、`no_c_deps`、8 个 harness 的
  确定性 fuzz smoke 与 fuzz clippy、真实 HWND UIA smoke、真实 Chrome 的
  Canvas2D/WebGL2/`a11y-form` 交互冒烟与 5/5 离线消费者检查均通过。
- **WSL Ubuntu 22.04.5 / Xvfb / 内存 tmpfs target**：workspace lib tests
  3498 passed / 0 failed / 11 ignored（含 Wayland 130 passed / 9 ignored、X11
  350 passed / 0 failed），all-features lib tests 3812 passed / 0 failed /
  11 ignored；render shaping 611/1 ignored、widgets shaping 1173/1 ignored、
  X11 shaping,a11y 363、facade shaping,a11y 110；workspace `--tests` 3520
  passed / 0 failed / 11 ignored（含 22 个集成测试）；默认与 all-features
  clippy、doctest（17 passed）和严格 rustdoc 通过；同工作树前序批次还通过
  真实 Weston 9.0.0 的 9 项 Wayland smoke
  与私有 D-Bus 的真实 AT-SPI tree/action smoke。
- **wasm32 / Linux 交叉**：wasm32 workspace all-targets check+clippy 与
  Web/shell/facade feature matrix clippy、模板 native/wasm `--locked` 检查通过；
  `x86_64-unknown-linux-gnu` workspace all-targets/all-features clippy 通过；
  Web release 四包体积门禁通过。
- **仓库门禁**：版本/文档一致性、架构白名单（13 crate / 46 边）、feature graph
  138 项、组件目录 45 模块质量矩阵、文档链接 115 文件 / 719 链接、fixture 19
  载荷、SemVer（12 个既有 crate 严格 diff，4 个 0.15→0.16 破坏项由 minor 允许）、离线打包 13/13、
  benchmark smoke（34 项 + 6 条内存指标）与 `git diff --check` 通过。
  **依赖安全门禁通过**：`cargo deny --locked --all-features check` 四类检查
  通过；在线 `cargo audit` 加载 1695 条公告、扫描 172 个依赖，0 vulnerability。
  旧 `zbus 5.19.0` 与 `zvariant` 家族已移除，`RUSTSEC-2026-0724` 及
  `-0370`/`-0371`/`-0372` 均未被 ignore；现仅保留 3 条维护性 ignore。
  `nexaccess-unix 0.3.11` 是第三方固定端口，其供应链复核与官方 zbus 6 回切
  仍是后续发布边界。
- **本轮修正**：WSL Linux 全量运行发现 `y901-backend-wayland` 的
  `ime_delete_captures_context_at_callback_and_latest_request_wins` 测试断言了过期
  修订号 1，与实现/契约（后一条删除覆盖并绑定其回调到达时刷新后的修订号 2）
  不符；已仅修正测试断言并重跑通过，未改生产逻辑。
- **发布治理与 Feature 契约门禁补强（2026-12-27 23:55 UTC）**：
  `scripts/check-release-governance.ps1 -SelfTest`/正式扫描通过（15 份发布入口文档
  `0.16.0` 基线、`SECURITY.md` 报告/响应/已知风险、3 条 advisory ignore 与两处
  `cargo-deny --all-features --locked`/`cargo audit` 及 release preflight 对齐）；
  `check-feature-graph.ps1 -RequireWasm` 更新为 179 项（完整 feature-key 白名单
  消除隐式 `y901-a11y`，`docs/FEATURES.md` §2 覆盖所有显式 feature）；
  `check-repo-hygiene.ps1` 424 tracked / 451 tracked+untracked 0 finding；
  `check-doc-links.ps1` 115 文件 / 722 链接通过。本轮未运行 Cargo 编译或测试。
- **仍未验证**：GitHub 托管 CI、现代 libxkbcommon/Weston 14、真实系统 IME
  （Microsoft Pinyin/日韩/候选窗/真实 TSF 属性链；TSF 标准无
  `GUID_PROP_COMPCLAUSE`，clause 保持为空）、真实浏览器 Web `beforeinput` IME 行为与
  Wayland content type/候选窗、真实硬件 GPU 像素/设备丢失、Narrator/Orca 与
  跨浏览器真人读屏器、物理触控/手写笔、真实 Chrome 之外的跨浏览器/系统 IME
  验证、GNOME/KDE Wayland、Miri（MSVC 无组件）、持续 libFuzzer、macOS、替代
  依赖端口的长期维护/回切与 1.0 签核。

### 9.2 字体文件缓存身份追加验证（2026-12-28）

Linux font locator 的资源快照缓存与 X11 系统字体签名此前只比较
`len + mtime`；同长度且恢复 mtime 的文件替换可能复用旧字节与旧
`FontResourceId`。本轮在 `y901-backend-x11/src/font_locator.rs` 与
`y901-backend-wayland/src/font.rs` 的 Unix 文件戳中加入
`dev/ino/ctime/ctime_nsec` 身份，并补两条回归测试，覆盖资源 ID、字节内容与
`SystemFontSignature` 变化。

该修复批次使用独立非 C 盘 target 直接执行；未清理既有 target，未执行 Git
写操作。以下计数保留该批次当时的 Linux 修复结果，Win32 扩展后的最新 workspace
计数见 9.3：

- **Windows 本机**：`cargo check/clippy --locked --workspace --all-targets`
  默认与 all-features 通过（`-D warnings`）；`cargo test --locked --workspace
  --lib` 3626 passed / 0 failed / 4 ignored；all-features 3949 passed /
  0 failed / 4 ignored；`cargo fmt --all -- --check` 与 `git diff --check`
  通过。
- **WSL Ubuntu 22.04 / Xvfb `:98`**：workspace all-targets check/clippy
  默认与 all-features 通过；workspace lib tests 3607 passed / 0 failed /
  11 ignored（X11 351、Wayland 131/9 ignored）；all-features lib tests 3925
  passed / 0 failed / 11 ignored（X11 364、Wayland 140/9 ignored）。
- **定向稳定性**：X11 与 Wayland 的“同长度、恢复 mtime 替换”用例各连续
  运行 5 次，均 5/5 通过。

边界：真实 X11/Wayland 桌面系统字体安装/替换、真实 GPU、真实 IME 与托管 CI
仍未执行；时间戳粒度极粗的文件系统上 `ctime` 检测是 best-effort，不能替代
真实平台验收。

### 9.3 Win32 DirectWrite 字体缓存内容复核（2026-12-28）

Win32 `DirectWriteFontLocator` 此前在跨刷新复用资源时只比较文件 size 与
DirectWrite `GetLastWriteTime`。同长度且恢复 last-write-time 的替换可能继续
复用旧 `FontResourceSnapshot` 与旧 `FontResourceId`。本轮将生产目录刷新改为
独立暂存资源缓存：每个命中字体文件在每次刷新中至少重新读取一次，元数据只用于
同一次构建内多个 face 引用同一文件的去重；重读字节与旧快照完全一致时保留旧
快照身份，内容变化时才分配新 ID。构建或发布失败时旧集合、旧资源缓存与旧
catalog 保持不变。

本轮 Windows 本机验证：

- Win32 crate 默认库测试 401 passed / 0 failed / 2 ignored；shaping 424
  passed / 0 failed / 2 ignored。
- locator 定向测试 17 passed，连续 5 轮均 5/5 通过，覆盖同元数据强制重读、
  未变化字节保持身份、暂存 collection 刷新、匹配元数据下读取真实 fixture
  字节并推进 revision，以及旧缓存回滚语义。
- workspace 默认库测试 3630 passed / 0 failed / 4 ignored；all-features
  3953 passed / 0 failed / 4 ignored。
- workspace `--tests` 3653 passed / 0 failed / 4 ignored（21 个测试套件）；
  workspace doctest 17 passed / 0 failed。
- 默认与 all-features 的 workspace all-targets check/clippy（`-D warnings`）
  均通过；`cargo fmt --all -- --check` 与 `git diff --check` 通过。

边界：fixture 使用不可变项目字体与合成旧缓存验证内容复核路径，没有替换真实
Windows 字体文件，也没有触发真实 `WM_FONTCHANGE` 系统安装/移除流程；上述交互
仍为 **NOT VERIFIED**。

## 10. 修复建议顺序与收口结论

1. **依赖安全阻断已解除（本地门禁）**：`RUSTSEC-2026-0724` 已通过精确固定的
   `nexaccess-unix 0.3.11`（`zbus 6.9.0`）端口解除，`cargo deny` / 在线
   `cargo audit` 通过；仍需复核第三方端口的来源、许可证与维护状态，并在官方
   `accesskit_unix`/`atspi` 支持 `zbus >= 6.9` 后评估回切。
2. **本地代码项已收口**：AUD-01…17、AUD-20…22、AUD-24…27 已实现并有回归测试；
   AUD-07 本轮 Weston 9 smoke 重跑通过、待 CI 现代环境复验，AUD-09/11/12/20 的
   真实设备侧仍未验收。
3. **仍需后续验收/兼容决策**：AUD-18 的 Win32 TSF 真机输入法与候选窗验收；
   AUD-19 的真实系统 TTC/OTC 发现与运行验收；AUD-23 的公开
   逃逸 API 收窄。
4. **性能**：100–50,000 widgets、事件、虚拟滚动与 Text shaping 基准已记录；
   当前数据不支持空间索引，真实 GPU 帧时间/上传/呈现仍为 **NOT VERIFIED**。
5. **发布准备**：托管 CI、真实设备/输入法/读屏器验收、Miri 与持续 fuzz、
   1.0 API 冻结与迁移文档，以及 [RELEASE/1.0_CHECKLIST.md](../RELEASE/1.0_CHECKLIST.md)
   全量签核。

## 11. 相关文档

- 架构与边界：[ARCHITECTURE.md](../ARCHITECTURE.md)、[STATUS.md](../STATUS.md)
- 路线图：[ROADMAP.md](../ROADMAP.md)
- 运行时与渲染：[RUNTIME.md](../RUNTIME.md)、[RENDERER.md](../RENDERER.md)
- 文本与字体：[TEXT_PIPELINE.md](../TEXT_PIPELINE.md)、[RESOURCES.md](../RESOURCES.md)
- 平台与可移植性：[PLATFORMS.md](../PLATFORMS.md)、[WASM.md](../WASM.md)
- 工程门禁：[PERFORMANCE.md](../PERFORMANCE.md)、[ZERO_C_PROOF.md](../ZERO_C_PROOF.md)、
  [API_STABILITY.md](../API_STABILITY.md)
