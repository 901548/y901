# Y901 路线图

> 基线：`0.16.0`（13 个 workspace crate 已发布，默认 feature 为空）。
>
> 规划起点：2026-12-26。
>
> 审计依据：[PROJECT_AUDIT.md](audit/PROJECT_AUDIT.md)。
>
> 原“已归档”占位路线图由本文件替换。
>
> 2026-12-28 收口状态：v0.17–v0.19 中可在当前环境实现的源码、回归测试、
> 固定字体 fixture、基准与文档努力已落地到未提交工作树；官方
> `component_gallery` 已补齐表单校验与 `ListView`/`Table`/`TreeView` 展示，
> 与 `developer_tools` 一起通过默认/devtools 编译与 clippy（真实窗口未手工验收）；
> 真实设备、托管 CI 与仍缺的实现边界继续明确标为 **NOT VERIFIED** 或未实现，
> 不因单测/编译通过而视为完成。`RUSTSEC-2026-0724` 已通过固定
> `nexaccess-unix 0.3.11`（`zbus 6.9.0`）端口解除，在线 `cargo deny` /
> `cargo audit` 通过；替代依赖的供应链边界另列。最终本地验证矩阵（Windows 全量、
> WSL Ubuntu 22.04 Xvfb Linux 全量、Weston 9 smoke 9/9、AT-SPI/UIA 烟测、
> 真实 Chrome 冒烟、WASM/Linux 交叉 clippy、打包 13/13、SemVer、严格 rustdoc
> 与基准 smoke）记录在 [STATUS.md](STATUS.md) 的「最终本地验证快照」。

## 1. 约束与原则

- 先修 P0/P1 正确性问题，再扩展控件数量或后台功能；不跳过基础架构去堆 P2/P3。
- 以当前源码与实际测试为准；编译通过不等于真实设备验证。
- 保留现有公共 API；需要破坏性变更时走 SemVer 与迁移文档流程（见
  [API_STABILITY.md](API_STABILITY.md)）。
- 性能优化必须先建立可复现基准，再定位、优化、复测；不凭复杂度直觉替换结构。
- 构建与测试 target 必须位于 D/E 盘等独立构建目录，**不使用 C 盘**；不清理其他任务
  target。
- macOS 按当前项目决策暂缓，不作为 0.17–0.19 的阻断项。
- `text/mapping.rs` 是 shaped layout 内部私有 mapping 基础设施；它已被 shaped
  layout 消费，但**不声称完整跨平台自动 fallback 已完成**。

### 1.1 总控计划 67 项状态矩阵（P0–P14）

状态口径：`COMPLETE` 表示当前工作树已实现且有本轮或同源码状态下的自动化证据；
`PARTIAL` 表示核心实现已落地，但仍缺真实平台/设备验收或明确列出的后续能力；
`NOT VERIFIED` 表示存在实现但缺少足以确认其成立的直接验证；`BLOCKED` 表示当前
范围明确不实现或缺少必要外部环境。该矩阵覆盖总控计划全部 63 个 `Px.y` 编号项
及独立阶段 P10、P11、P13、P14，共 **67 项**。

| 项 | 状态 | 当前证据与剩余边界 |
|---|---|---|
| P0.1 Git/Worktree/分支审查 | **COMPLETE** | `main`、历史分支、Worktree、remote 与 0.16 基线已审查；当前工作树保持未提交、无 index 变化。 |
| P0.2 远程同步与 Typography PR 整合 | **COMPLETE** | 历史 Typography/D4a 整合与 Draft PR 流程已收口到 0.16 发布基线；本轮不执行新的远程写操作。 |
| P0.3 架构基线冻结 | **COMPLETE** | [ARCHITECTURE.md](ARCHITECTURE.md)、[API_STABILITY.md](API_STABILITY.md)、[FEATURES.md](FEATURES.md)、[PLATFORMS.md](PLATFORMS.md)、[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[RUNTIME.md](RUNTIME.md) 与 [ACCESSIBILITY.md](ACCESSIBILITY.md) 均与当前代码交叉核对。 |
| P1.1 A2 Multi-fragment Mapping | **COMPLETE** | 私有 `text/mapping.rs` 覆盖全局 grapheme identity、fragment partition、ownership、association、RTL 与结构失败；`text/layout.rs` 已消费该结果。 |
| P1.2 A3 Production Mapping Integration | **PARTIAL** | shaped layout、caret、selection/geometry 与诊断已使用私有 mapping；fallback resolver 已接入 Soft/GPU/Win32 shaped 路径；显式 legacy 与 catalog 失败恢复保持既有 fail-closed 语义，不会静默丢失 styled 请求，并已有回归单测；Win32 legacy/DirectWrite 非 shaping 路径仍逐标量，且全平台真实字体路径未验收。 |
| P1.3 A4 Diagnostics / Missing Glyph | **COMPLETE** | 有界诊断、去重、missing reason、face/candidate identity、ownership/association 独立报告已实现并有 shaping/布局测试。 |
| P1.4 A5 Unicode Shaping 验收矩阵 | **COMPLETE** | 固定字体与 synthetic 测试覆盖 Latin、Arabic、Indic、CJK、Emoji 与 Bidi 的 source range、glyph、advance、caret/hit 几何。 |
| P2.1 FontCatalog 生产化 | **COMPLETE** | 不可变 catalog/context revision、显式 bytes、face index、policy 候选排序与更新构造已实现；平台真实发现另见 P2.2/P2.3。 |
| P2.2 Windows Font Locator | **PARTIAL** | DirectWrite 枚举、文件解析、collection face、可变字体实例与热刷新路径已实现并单测；生产刷新在暂存缓存中逐文件复核字节，元数据相同不会绕过内容检查；真实系统 CFF OTC/可变字体与字体替换运行验收未完成。 |
| P2.3 Linux Font Locator | **PARTIAL** | 纯 Rust fontdb locator、确定性排序、FaceSlot 与 X11 热刷新路径已实现并在 WSL 通过；真实桌面字体变更验收未完成。 |
| P2.4 WASM Font Adapter | **PARTIAL** | 显式字体 bytes、face index、variation 注册、替换与生命周期契约已实现；真实浏览器加载/渲染验收未完成。 |
| P2.5 TTC/OTC | **PARTIAL** | 固定 TTF/TTC/CFF OTC fixture 覆盖 face 0/1、无效/损坏、共享资源、identity 与 shaping/raster 一致性；真实系统 OTC locator 发现未验收。 |
| P2.6 Font Fallback Resolver | **PARTIAL** | 扩展字素 fallback unit、Bidi/script/context 分组、joining/Indic/emoji 安全边界、序列探针、缓存与诊断已实现；Win32/X11/Wayland 生产 `FontPolicy` 在固定全局列表内提供语言级重排（不自动推断 locale，非完整 BCP-47/ICU）；跨平台全链路真实字体 fallback 与真实设备验收仍在 P1.2/P2.2/P2.3 边界内。 |
| P2.7 Multi-face Metrics | **COMPLETE** | 行级 ascender/descender/line-gap/baseline、natural height、advance、ink/layout bounds 聚合 policy 与混排几何测试已实现。 |
| P3.1 Caret | **COMPLETE** | 字素安全 caret、UTF-8 偏移、视觉/逻辑、RTL/Bidi、垂直/词/Home/End/Page 移动与 shaped caret 表已实现并测试。 |
| P3.2 Selection | **COMPLETE** | 线性/多行/矩形选区、RTL/Bidi/ligature/combining、命中、视口裁剪与非重叠混合并集已实现。 |
| P3.3 Text Editing Model | **COMPLETE** | `TextBuffer`/`TextEdit`/`DocumentSelection`、事务、撤销重做、Composition、剪贴板、词/字素删除边界与多行编辑已独立实现。 |
| P3.4 IME | **PARTIAL** | Win32 TSF `ITextStoreACP`/组合 sink 已接入有界 `GUID_PROP_ATTRIBUTE` 读取、display attribute 投影、私有 `fBoldLine`/`crLine` 建模、系统颜色解析与 `OnAttrsChange`；TSF 标准预定义属性中没有 `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，因此 clause 保持为空（IMM32 保留 `GCS_COMPCLAUSE`）；X11 IBus、实验性 Wayland text-input-v3（preedit/commit、保守 `set_content_type`、有界 surrounding-text 与受控删除）与 Web 组合桥/普通代理 `beforeinput` 受控 surrounding-delete 已接入（重复请求不再次入队且不拦截浏览器默认删除，随后 `input` 全量快照接管）；六个可编辑控件（含 `RichTextEditor`、`NumberInput`）按 revision/epoch/字素边界受控删除/替换写回；真机输入法、候选窗与 reconversion 未验收。 |
| P3.5 Line Breaking | **COMPLETE** | UAX #14 断行、Word/Character/NoWrap、内部 word/CJK/punctuation 处理、ellipsis、soft hyphen、tabs 与 paragraph spacing 已实现并测试。 |
| P3.6 Text Layout Features | **COMPLETE** | paragraph direction、alignment/justify、indent、spacing、line height、decoration、clipping/overflow、selection/hit/caret 已接通。 |
| P3.7 DPI 与 Cache | **PARTIAL** | DPI/scale/font revision/atlas/shaped 与 layout cache 失效契约已实现；真实 GPU device-loss 与多显示器运行时验收未完成。 |
| P4.1 Layout Engine 审查 | **COMPLETE** | Intrinsic measure/arrange/constraints/cache/dirty/min-max/overflow 契约已审查并纳入布局测试与守卫。 |
| P4.2 基础布局 | **COMPLETE** | Row/Column/Stack/Absolute/Padding/Margin/Gap/Align/Justify/MinMax/AspectRatio/Scroll/Clip 均有实现与边界测试。 |
| P4.3 Flex Layout | **COMPLETE** | Grow/Shrink/Basis/Wrap/Align/Justify/Min-Max-content/Overflow 与 hostile constraints 测试已覆盖。 |
| P4.4 Grid Layout | **COMPLETE** | Fixed/Fraction/Auto/Minmax/Auto-placement/row-column span/Gap/intrinsic 已实现；显式 `place` 与自动 `span` 的互斥规则已写入设计与测试。 |
| P4.5 Scroll System | **COMPLETE** | Nested scroll/chaining/wheel/scrollbar/anchoring/virtual window 与指针/键盘路径已实现并测试。 |
| P4.6 Layout Cache | **COMPLETE** | 约束/度量身份（含 FontGeneration、scale、content/placement revision、child dirty）与失效传播已实现。 |
| P5.1 Runtime 架构 | **COMPLETE** | Application/Session/Window/Task 四层所有权、事件、错误与 shutdown 契约已落地并有架构文档。 |
| P5.2 Application Lifecycle | **PARTIAL** | Startup/Running/Window create-close/Shutdown/Resource release 与 Win32/Web/Wayland/X11 suspend-resume 来源已实现；X11 以权威 `WM_STATE = Iconic`（最小化）映射挂起轴，各平台真机生命周期验收未完成。 |
| P5.3 Event System | **COMPLETE** | Pointer/Keyboard/Text/Focus/Window/DragDrop/A11y 统一事件模型与 capture/target/bubble/stop/default 语义已实现。 |
| P5.4 Focus System | **COMPLETE** | Focus tree、Tab traversal、scope、restoration、modal、keyboard navigation 与 focus-visible 已实现并补 Popup 回归。 |
| P5.5 Pointer Capture | **COMPLETE** | pointer identity/capture/release/cancel、deactivate、widget removal、drag 与多指针隔离已实现。 |
| P5.6 Task Runtime | **COMPLETE** | async task integration、wakeup、cancel、ownership、shutdown、UI-thread 边界与 poll/drop panic 隔离已测试。 |
| P5.7 State Management | **COMPLETE** | State/Signal ownership、message dispatch、batch/re-entrant update、dirty propagation、subscription 与 cancellation 已实现。 |
| P5.8 Keyed Reconciliation | **COMPLETE** | stable key、insert/remove/reorder、状态迁移、identity、focus 与 pointer capture 保留均有 `y901::app` 回归测试；无通用 VDOM。 |
| P5.9 Stable App API | **PARTIAL** | 声明式 App/Window/Cx/Element/任务/多窗口/错误返回/关闭路径已实现；`y901::app` 仍明确 Experimental，1.0 冻结与迁移签核未完成。 |
| P6.1 Widget Contract | **COMPLETE** | Identity/Layout/Paint/Event/State/Focus/A11y/Disabled/Visibility/Lifecycle 统一契约与 `Widget` 默认钩子已测试。 |
| P6.2 基础控件 | **COMPLETE** | Button/Checkbox/Radio/Slider/Progress/TextInput/TextArea/Select/ComboBox/Tooltip/Menu/ContextMenu/Dialog 均已提供并遵循统一契约。 |
| P6.3 复杂控件 | **COMPLETE** | List/TreeView/Table/VirtualizedList/VirtualizedTable/Tabs/SplitView/ScrollView/SearchField/CommandPalette/Docking 及高级扩展控件已实现；产品级限制在组件目录逐项标明。 |
| P6.4 Widget 扩展 API | **PARTIAL** | 公开 trait/context/semantics/render/IME 与兼容规则已建立，但 `children_mut`/`as_any_mut` 等兼容逃逸口仍需 1.0 前收窄或长期冻结决策。 |
| P6.5 控件行为一致性 | **PARTIAL** | Hover/Press/Release/Disabled/Focus/Keyboard/Capture/A11y/DPI/Theme 契约已有大量单测；禁用契约矩阵覆盖全部公开组件并验证带运行时 setter 的控件经 `UiTree::with_node_mut` 可达，`ContextMenu` 运行时禁用会关闭已打开浮层并退订 `Tick`；真实平台输入法与真人读屏验收未完成。 |
| P7.1 Renderer Architecture | **COMPLETE** | `RenderBackend`、命令/场景、纹理/图集、clip/compositing/dirty 与 Soft/D3D11/EGL/WebGL2 共享契约已文档化并测试。 |
| P7.2 Rendering Primitives | **PARTIAL** | Rect/round-rect/border/gradient/image/text/clip/opacity/layer、带 `spread` 的线性衰减外/内阴影与真正 σ 高斯外阴影（`fill_gaussian_shadow*`）已实现；图层遮罩、可逆仿射与 65-tap 可分离模糊已在 Soft/共享 GPU 场景与 D3D11/GLES3/WebGL2 源码路径实现；真实 GPU/WARP 像素与 GLSL 实际编译未验收。 |
| P7.3 Compositing | **PARTIAL** | alpha/premultiplied/opacity/layer isolation/group compositing/clip chains、遮罩（Alpha/Luminance/invert）、可逆仿射、65-tap 高斯模糊与 `Normal`/`Add`/完整 W3C 混合模式已实现并覆盖 Soft/GPU 场景与三个 GPU 后端源码路径；`UiTree` 弹层开启动画已以 `LayerSpec` 隔离图层一次完成组透明度与仿射缩放（旧后端配对回退），`Widget::ink_overflow` 作为图层外溢/blur halo 的统一脏区边距契约已覆盖失效扩展、旧位置清理与局部候选筛选并有回归测试；`Menu`/`Dialog`/`CommandPalette`/`Tooltip`/`ComboList`/`Calendar` 弹出面板已通过 `fill_gaussian_shadow` 消费 `ShadowTokens` 并报告 halo 边距；真实 GPU 像素与上下文丢失未验收，生产控件仍不直接使用任意遮罩/模糊图层。 |
| P7.4 GPU Resource Lifecycle | **PARTIAL** | 资源代次、atlas reset/pin、图片恢复、D3D/EGL/WebGL 重建与关闭顺序已实现并单测；真实设备丢失与恢复未验收。 |
| P7.5 Rendering Correctness | **PARTIAL** | Soft oracle、golden/geometry/pixel/alpha/text/dirty region 测试已建立；真实 GPU 像素差异验收未完成。 |
| P7.6 Performance | **PARTIAL** | layout/shaping/raster/software/GPU-scene 录制与缓存基准已记录；新增 state-only 树事务 API 消除常见视觉/语义状态更新的整树重排与整窗失效，WSL2 同环境完成前后基准与逐像素回归（旧 `with_node_mut` 保持兼容）；真实 GPU 上传/帧延迟/上下文恢复未实测。 |
| P8.1 Windows 参考平台 | **PARTIAL** | 窗口/DPI/多窗口/输入/触控/笔/剪贴板/Win32 文件拖放等系统输入路径、IME/TSF、UIA、D3D11 恢复框架已落地；真实 GPU/IME/通知/屏幕阅读器验收未完成。 |
| P8.2 Linux/X11 | **PARTIAL** | 生命周期、XKB/死键、指针/触控、剪贴板、XDND、IBus、AT-SPI、EGL 与热刷新已实现并在 Xvfb/Weston 环境测试；真实桌面硬件/多显示器/Orca 未验收。 |
| P8.3 Linux/Wayland | **PARTIAL** | Experimental：xdg-shell（含 `activated`/`suspended` 生命周期）、xdg_popup（含按锚点包含关系推导的嵌套父链、主表面兄弟层与显式嵌套层 `grab` 且只在首次映射前发送、v3+ 同尺寸原地 `reposition` 与旧 compositor 重建回退、每弹层独立 fractional/output scale）、wl_shm、seat、pointer/keyboard/touch、剪贴板、text-input-v3（preedit/commit、保守 content type 映射与状态去重、有界 surrounding-text 与受控删除）、XKB、主窗口与原生弹层独立 AT-SPI 根（surface-local bounds）已实现；主表面与原生弹层各自跟踪 fractional/output scale；DnD 接收端仅协商 Copy（v3 `set_actions`/版本化 `finish`、失败闭合），无跨平台出站发送端 API；已映射后补发 grab 属协议错误（`invalid_grab`，需销毁重建）；缺真实 fractional compositor/GNOME/KDE 与 v3 重定位验收、发送端 DnD 与 GPU/dmabuf。 |
| P8.4 macOS | **BLOCKED** | 按项目决策暂缓；无 AppKit/Metal 后端，仅保留设计说明与明确 unsupported 平台错误。 |
| P8.5 WASM | **PARTIAL** | Canvas2D/WebGL2、DOM 输入/焦点/剪贴板/Composition/HiDPI/A11y 与无头 Chrome 冒烟已有实现或历史记录；真实浏览器 GPU/IME/跨浏览器验收未完成。 |
| P9.1 Accessibility Tree | **COMPLETE** | Roles/names/labels/descriptions/values/states/actions/relations/bounds/focus/selection 语义模型已实现并映射。 |
| P9.2 Accessibility Dynamic Updates | **COMPLETE** | 节点增删、值/焦点/选区/文本更新与 live region 队列/虚拟节点已实现并测试。 |
| P9.3 Widget Integration | **COMPLETE** | 基础与数据控件（含 TextInput/TextArea/Button/Checkbox/Radio/Select/List/Tree/Table/Dialog/Menu）语义与动作已覆盖集成测试。 |
| P9.4 Platform Adapters | **PARTIAL** | Win32 UIA、Linux AT-SPI、Web ARIA 适配器已实现；macOS NSAccessibility 未实现且真实平台读屏器互操作未验收。 |
| P9.5 Accessibility Testing | **PARTIAL** | Tree snapshot/action/focus/value 自动化与 HWND UIA/AT-SPI 冒烟已通过；Narrator/Orca/浏览器真人读屏器验收未执行。 |
| P10 Theme / 样式 | **PARTIAL** | 颜色/typography/spacing/radius/border/shadow/control metrics/focus/disabled/high-contrast 与运行时切换已实现；icon/resource bundle/完整 locale/i18n 经评估保持未实现。 |
| P11 API 稳定性与兼容策略 | **PARTIAL** | 分级、doc(hidden) 责任、0.x SemVer 策略、迁移说明与 API diff 门禁已建立；`scripts/check-api-stability.ps1` 已覆盖 13 个 crate 的 173 条公开模块/重导出路径、11 个非 `default` feature 与 24 个 `#[doc(hidden)]` 公开模块源文件；1.0 公共面冻结与逐项签核未完成。 |
| P12.1 单元测试 | **COMPLETE** | 13 crate 的库测试、shaping/a11y/feature 分拆测试与鲁棒性回归在当前工作树可复现通过。 |
| P12.2 集成测试 | **COMPLETE** | App→Runtime→Window、Widget→Layout→Render、Text→Shape→Mapping→Layout、FontCatalog→Resolver→Shaping 等跨 crate 测试已建立。 |
| P12.3 Platform CI | **PARTIAL** | Windows/Linux/WASM/deny/audit 与平台 smoke workflow 已配置；GitHub 托管 runner 尚未本轮实际运行。 |
| P12.4 Golden Tests | **COMPLETE** | Layout/text/glyph raster/clip/selection/compositing 的确定性 golden 与 oracle 契约已建立。 |
| P12.5 Fuzzing | **PARTIAL** | 8 个 deterministic harness（UTF-8/shaping/font/layout/event/reconcile/PNG/VT）与 fuzz targets 已建立；持续 libFuzzer campaign 未运行。 |
| P12.6 Benchmarks | **PARTIAL** | layout/shaping/raster/rendering/widget update/text editing/cache 基准已建立并保存原始记录；缓存容量边界与退化行为已明确并有单测（估算 retained bytes、按实例预算，见 PERFORMANCE.md）；真实 GPU 与长期内存/RSS 压力仍缺实测。 |
| P13 文档与开发者体验 | **COMPLETE** | Getting Started/架构/App/窗口/布局/控件/文本/渲染/Runtime/后端/A11y/Feature/Troubleshooting/平台矩阵/Migration 入口齐全；45 个公开组件模块的质量矩阵、示例口径与仓库卫生均由只读守卫覆盖，链接与一致性检查通过。 |
| P14 正式发布准备 | **PARTIAL** | API/SemVer/MSRV/dependency/license/platform/feature/docs/CI/perf/security/changelog/migration/artifact 审计已有清单与证据；1.0 冻结、真实设备签核、持久 fuzz/Miri 与发布产物尚未完成。 |

## 2. v0.17：核心正确性与 CI 稳定化（当前）

### 2.1 目标

让 `main` 在一个可复现的绿色基线上稳定运行，并关闭审计确认的 P1 生命周期/
正确性缺陷，为后续性能和平台扩展建立可信基础。

### 2.2 工作包与验收

| 工作包 | 优先级 | 状态 | 任务与验收 |
|---|---:|---|---|
| Wayland keymap 摄取 | P1 | **本地已验证；待 CI 现代版本复验** | 接受 `GroupN` 与数字 `N` group selector；fd 读取改用 `pread`；Wayland lib tests、all-features clippy 与 9 项 Weston smoke 通过 |
| Runtime 任务 panic 隔离 | P1 | **已实现，本地测试通过** | `task.rs` 以 `catch_unwind` 保护 poll/drop；任务移除、resolve、worker 存活与补员可复现；取消/Ready/Pending 后取消/shutdown 的 Drop-panic、poll-panic 与异常 worker 测试通过 |
| Popup 命中与光标裁剪 | P1 | **已实现，本地测试通过** | `deepest_at`/cursor/拖放统一累积祖先裁剪与 `children_clip`；Popup 内 `ScrollView` 命中、光标与拖放回归测试通过 |
| Popup 焦点与 focus scope | P1 | **已实现，本地测试通过** | `enforce_focus_scope` 豁免 Popup；active scope 下打开 Popup 后 layout 不抢焦点；键盘/Tab 投递回归通过 |
| Root replacement 焦点 | P2 | **已实现，本地测试通过** | Popup teardown 后捕获有效焦点；背景 + Popup 双焦点替换后恢复背景焦点 |
| Tick/Relayout 调度 | P2 | **已实现，本地测试通过** | Tick 返回值参与下一帧判定；广播 `Relayout` 持久化并标脏缓存；空闲等待覆盖待重绘/待布局 |
| 复杂脚本 shaping 门控 | P1 | **已实现，本地测试通过** | `text/script.rs` 集中维护 Unicode 18 方向/joining/Indic/complex 属性；`needs_shaping` 与 fallback 共用；表覆盖所有 joining/Indic 复杂脚本、Mongolian、组合记号与 emoji 序列 |
| 字体序列支持探针 | P1 | **已实现，本地测试通过** | Arabic/Indic 上下文探针比较 joined/context 与独立输出，支持 self-pair 与 virama 组合；cmap-only 反例与稀疏 joining fixture 回归通过 |
| Wayland `FontContext` | P1 | **已实现，Linux 编译与单测通过；真实桌面 NOT VERIFIED** | 使用与 X11 一致的 `WaylandFontLocator`/catalog/`SoftBackend::new_with_font_context`；styled family/language/weight 与重建测试通过 |
| GPU 图集帧内生命周期 | P2 | **已实现，本地测试通过；真实 GPU NOT VERIFIED** | `begin_frame` 后当前帧字形 pin，驱逐/压缩不得移动其 L0/mip 槽；sized/shaped/legacy 与 Win32 缓存命中测试通过 |
| 平台资源错误分支 | P2 | **已实现，本地测试通过；平台真实交互 NOT VERIFIED** | Win32 剪贴板用 RAII 守卫释放未转移 `HGLOBAL`；Web 自动/显式 dispose 汇聚统一释放与注册表清理钩子 |
| Popup/Dock/Tick 细节 | P2 | **已实现，本地测试通过** | Tick 广播覆盖 Popup；anchor 按 owner 当前几何解析；Tooltip 框架关闭/外部点击状态同步；Dock 隐藏面板状态迁移与重复 id 校验；等数量可见节点替换脏区覆盖旧/新矩形 |

### 2.3 验收基线

- Windows：
  - `cargo fmt --all -- --check`
  - `cargo check --locked --workspace --all-targets`
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`
  - `cargo test --locked --workspace --lib`
- 当前工作树的 shaping、golden、robustness、UIA、no-C 集成测试、全工作区
  all-targets/all-features check/clippy 与 library tests 已在本轮本机直接执行：
  2026-12-28 恢复与示例补齐批次中，Windows 3555/3877 lib tests、`--tests`
  3578 与 doctest 17 通过；WSL Ubuntu 22.04 Xvfb 下 3534/3851 lib tests、
  `--tests` 3557 与 doctest 16 通过；shaping/a11y 分 crate 测试覆盖
  render 616/1 ignored、widgets 1189/1 ignored、Win32 shaping 420/2 ignored、
  Web `webgl,web-editable-mirror` 293、X11 363 与 facade 111。最终示例/文档补齐后
  Windows 再次通过全量 check/clippy/lib/tests/doctest 与 Linux/wasm32 交叉
  clippy（WSL 全量测试在示例补齐前执行）。同工作树前序批次
  还完成 Windows 集成/鲁棒性测试、
  真实 HWND UIA、私有总线 AT-SPI、Weston 9 的 9 项 Wayland smoke、真实 Chrome
  的 Canvas2D/WebGL2/AXTree 冒烟、wasm32 与 Linux 交叉 clippy、严格 rustdoc、
  13/13 打包、SemVer、benchmark smoke 与 `git diff --check` 全部通过；在线
  `cargo deny` / `cargo audit` 扫描 172 个依赖、1695 条公告，0 vulnerability。
  `RUSTSEC-2026-0724` 已通过固定 `nexaccess-unix 0.3.11`（`zbus 6.9.0`）端口
  解除，剩余 3 条维护性 ignore；真实平台硬件、GPU、输入法、读屏器、替代依赖
  供应链复核与 GitHub 托管 CI 仍需独立验收。
- Linux：
  - 工作区 check/clippy 与 library tests；
  - X11/AT-SPI shaping 测试；
  - Wayland lib tests 与 `scripts/wayland-smoke.sh` 在真实 libxkbcommon/Weston 环境通过；
  - keymap 修复已在本地 WSL 通过 lib tests、all-features clippy 与 Weston 9 smoke；
    仍须在 CI 的现代 libxkbcommon/Weston 14 环境复验。
- Web：
  - wasm32 workspace check 与 feature 矩阵；
  - release 体积门禁不变；
  - 无头浏览器冒烟不回归。
- 文档与守卫：
  - `git diff --check`、文档链接、文档一致性、feature graph
    `-SelfTest`/正式扫描（179 项；完整 feature-key 白名单与
    `docs/FEATURES.md` §2 覆盖）、architecture guard、
    `check-release-governance.ps1 -SelfTest`/正式扫描（15 份发布入口版本基线、
    `SECURITY.md` 报告/响应/已知风险、advisory ignore 与 CI/Release 对齐）、
    `check-component-catalog.ps1 -SelfTest`/正式扫描、
    `check-api-stability.ps1 -SelfTest`/正式扫描（13 crate、173 条公开模块/
    重导出路径、11 个非 `default` feature、24 个 `#[doc(hidden)]` 公开模块源文件）与
    `check-repo-hygiene.ps1 -SelfTest`/正式扫描通过。

### 2.4 当前剩余外部验收重点

本地可实现的 P0/P1/P2 修复、回归测试与文档收口已完成；剩余工作必须在真实平台
或持续基础设施中验证，不能以本地单测替代：

1. **替代依赖供应链复核**：`RUSTSEC-2026-0724` 已通过精确固定的第三方兼容端口
   `nexaccess-unix 0.3.11`（`zbus 6.9.0`）解除，本地 `cargo deny` /
   `cargo audit` 通过；仍需持续复核端口来源与维护状态，并在官方
   `accesskit_unix` / `atspi` 支持 `zbus >= 6.9` 后评估回切。
2. **托管 CI 复验**：在 Windows/Linux/wasm32 runner 上复跑全矩阵与 Wayland
   Weston/libxkbcommon 现代版本 smoke。
3. **真实文本输入闭环**：Win32 TSF/`ITextStoreACP` 适配层已落地并带单测，仍需
   在真实 Windows 输入法完成中文、日文、韩文、Emoji 与候选窗验收，并补齐
   Linux/Wayland/Web 的真实输入法场景。
4. **1.0 冻结准备**：真实 GPU/设备验收、Miri 与持续 fuzz campaign、API 冻结、
   迁移文档和正式发布签核。

## 3. v0.18：性能与文本/输入法（目标）

### 3.1 性能基准与优化

先建立可复现基准（硬件、系统、编译配置、原始数据写入
`docs/performance/BENCHMARKS.md`，并与 [PERFORMANCE.md](PERFORMANCE.md) 交叉引用），
覆盖：

- 规模：100 / 1,000 / 5,000 / 10,000 / 20,000 / 50,000 widgets（可行时）。
- 场景：首次布局、单控件更新、大量更新、局部重绘、全屏重绘、大量文本、
  滚动列表、事件分发、CPU/GPU 渲染。
- 路径：Paint Order、Render Candidate、布局缓存、Dirty Region、Partial Rendering、
  Text Layout Cache、Glyph Atlas、GPU 命令提交、内存分配、事件分发。

只有基准证明 Render Candidate 扫描成为瓶颈后，才评估 Tile Index / 空间索引 / BVH；
优化前后必须保留原始对比数据。

**当前工作树进度**：基准 harness 与原始记录已覆盖 100–50,000 widgets 的冷布局/
宽度变化/缓存命中、事件分发、单/批量更新、虚拟滚动、Text shaping 与 Soft
渲染，以及 GPU 场景录制 CPU 侧数据；数据不足以支持引入空间索引。真实 D3D11/
EGL/WebGL2 帧时间、上传/呈现和上下文恢复仍为 **NOT VERIFIED**。针对旧
`with_node_mut` 单控件状态更新触发整树重排与整窗失效的瓶颈，已新增 additive
`with_node_state_mut` / `with_popup_state_mut`（仅视觉/语义状态、局部标脏、
语义 revision 刷新、debug 逃逸保护；旧 API 兼容语义不变），并在 WSL2 同环境
完成前后复测：100 widgets 638.4→32.6 µs，50,000 widgets 27.0→0.715 ms
（短样本仅 2 次测量，详见 `docs/performance/BENCHMARKS.md` 第 3 节）；
局部/全量逐像素一致性由集成测试覆盖。本轮
`cargo bench --locked -p y901 --bench framework --features shaping -- --smoke`
在独立非 C 盘 target 上重新通过（34 条基准 + 6 条内存指标）。

### 3.2 文本与 IME 闭环

- Unicode/Bidi/rustybuzz shaping 统一入口与复杂脚本文本表；
- Font Fallback：完整 deterministic catalog/face index/variation 选择；Wayland 接入
  `FontContext`；TTC/OTC 非零 face 生产路径验证；
- Emoji、variable font、CJK、Arabic/Indic/Mongolian 等复杂脚本；
- text selection/caret/multiline；IME preedit 属性/子句、候选窗定位；
- Surrounding-text 删除事务：revision/epoch 校验，Wayland `done` 顺序与 IBus 信号；
- Win32 TSF 文本存储/周围文本适配层：`ITextStoreACP` 与组合 sink 已接入，先以
  状态机/生命周期契约测试覆盖，再完成 Microsoft Pinyin 真机验证；
- 重点验证中文 IME 的 12 类场景：中英混排、日/韩/Emoji、候选窗、焦点切换、
  失焦、滚动、高 DPI、多行、取消/确认。

**当前工作树进度**：复杂脚本判定/上下文探针、Wayland `FontContext`、固定字体
fixture、preedit 属性/子句、候选锚点、Surrounding-text 受控删除事务（X11 IBus、
实验性 Wayland 与 Web 普通代理 `beforeinput`；Web 为 fail-closed、重复待发抑制，
重复请求不重复入队且不拦截浏览器默认删除，随后 `input` 全量快照接管；该路径已
有单测，真实浏览器行为仍 **NOT VERIFIED**），以及 Win32 TSF `ITextStoreACP`/
`ITfContextOwnerCompositionSink` 适配、来源/世代隔离、弹层 focus source 生命周期、
有界 `GUID_PROP_ATTRIBUTE` 读取、display attribute 投影与受控 `ImeReplace` 事务
已落地并带单测；Wayland 保守 `set_content_type` 映射与状态缓存也已落地并带单测。
TSF 标准预定义属性中没有 `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围
可靠恢复，因此 clause 保持为空（不伪造），IMM32 仍解析 `GCS_COMPCLAUSE`。真实平台输入法（含 Microsoft Pinyin）、候选窗、
真实浏览器/桌面 IME 与跨平台设备验收保持 **NOT VERIFIED**。`text/mapping.rs`
已是 shaped layout 消费的私有 mapping/ownership 基础设施；完整自动选面/跨平台
真实字体 fallback 仍未完成。

### 3.3 验收

- 基准文档包含优化前后数据与机器条件；
- 复杂脚本、回退、IME 删除事务与候选锚点单测/集成测试通过；
- 真实 Windows TSF、Linux IBus、Wayland text-input、Web Composition 的未完成项
  单独标记 **NOT VERIFIED**，不得用 mock 通过替代真机结论。

## 4. v0.19：平台完善与控件生态（目标）

### 4.1 平台后端

- **Windows**：Win32 生命周期、DPI、Resize、剪贴板、拖放、IME/TSF、UIA、
  GPU 设备恢复真实设备验收。
- **X11**：窗口生命周期、输入、剪贴板、拖放、DPI、焦点、多窗口、IBus/AT-SPI
  真实桌面验收。
- **Wayland**：`xdg-shell`/`xdg_popup`/grab、pointer/keyboard/touch、clipboard/data
  device、text-input-v3、fractional scaling、GPU/dmabuf（适用时）；至少在 GNOME
  与 KDE 验证。
- **Web**：Canvas/WebGL2、Pointer/Keyboard/Composition、HiDPI、Resize、Clipboard、
  生命周期；真实浏览器/读屏器/IME 验收。
- macOS 保持暂缓，不为平台数量牺牲现有平台稳定性。

### 4.2 控件与开发者工具

- 基础控件补齐与一致性：Button/Label/TextInput/TextArea/Checkbox/Radio/Select/
  Slider/Progress/ScrollView/ListView/VirtualList/Tabs/Dialog/Popup/Menu/Tooltip/
  TreeView。
- 高级控件按需求推进：DataGrid、CodeEditor、RichTextEditor、MarkdownViewer、
  Terminal、Docking、Charts、FileExplorer。
- 开发者工具：UI Inspector、Widget Tree Inspector、Layout Inspector、Render
  Debugger、Event Debugger、Performance Profiler、Theme System。
- 所有控件复用既有 Widget/Layout/Event/Rendering 架构，不重复造系统。

**当前工作树进度**：基础控件矩阵已齐备；`CodeEditor`、`RichTextEditor`、
`MarkdownViewer`、`LineChart`/`BarChart`、`FileExplorer` 与 `component_gallery`
已落地；`component_gallery` 覆盖 `Form` 跨字段校验、`RadioGroup`/`Switch`/
`NumberInput`/`ComboBox`/`DatePicker` 与 `ListView`/`Table`/`TreeView`，
`developer_tools` 覆盖 `TextArea`、Theme 请求与 Inspector，两示例已通过默认/
devtools 编译与 clippy（真实窗口未手工验收）。`RichTextEditor` 已支持鼠标点击/
拖拽与 `Shift` 选区、按 shaped 几何绘制
选区高亮、IME preedit 覆盖层/候选锚点、修订号化 TextStore 快照与受控删除/替换及
  状态迁移；`Ctrl+←/→` 与 `Ctrl+Backspace/Delete` 复用 UAX #29 词边界且不跨代码块，
  双击按平台窗口选词；上下/Home/End 按共享折行/Bidi 视觉几何导航并保留目标 X/
  插入符亲和，布局未建立时回退逻辑行）；原生
`DebugProbe` + 单一 Inspector overlay（树/布局/渲染阶段/性能时间线/
脱敏 action 摘要）与 Web `debug.html` 已落地，配套 `developer_tools` 示例与
[DEVELOPER_TOOLS.md](DEVELOPER_TOOLS.md)。它们不是五个独立调试面板；本轮真实
HWND UIA 与 Linux 私有总线 AT-SPI 树/动作冒烟通过；真实输入法、Narrator/Orca
真人读屏器、GPU 与浏览器验收仍为 **NOT VERIFIED**。

## 5. 1.0 发布准备（后续）

建立并逐项核对 `docs/RELEASE/1.0_CHECKLIST.md`：

- 公共 API 稳定性、SemVer、Rustdoc 完整度、README/教程/官方示例；
- 全量测试、Fuzz、Miri、Clippy、Cargo Audit、依赖许可证；
- 跨平台 CI、性能基准、内存/资源生命周期、Accessibility、错误处理、发布流程；
- 未完成项必须明确列出，不得为发布隐藏。

## 6. 问题到里程碑映射

| 审计项 | 级别 | 里程碑 | 处理方式 |
|---|---:|---|---|
| AUD-01 Task drop panic | P1 | v0.17 | 已实现：poll/drop panic 隔离、清理与 worker 存活回归通过 |
| AUD-02/03 Popup 裁剪与焦点 | P1 | v0.17 | 已实现：祖先/`children_clip` 命中与 Popup focus scope 测试通过 |
| AUD-04/05 复杂脚本 gate/probe | P1 | v0.17 | 已实现：集中脚本表、上下文探针、cmap-only 与稀疏 joining 反例测试通过 |
| AUD-06 Wayland `FontContext` | P1 | v0.17 | 已实现：Wayland locator/`FontContext` 接入与单测通过；真实桌面未验证 |
| AUD-07 Wayland keymap | P1 | v0.17 | 本地已实现；本轮 WSL Weston 9.0.0 smoke 9/9 重跑通过；待 CI 现代 libxkbcommon/Weston 14 环境复验 |
| AUD-08/10/14/15/16/17 UI/Runtime 调度与状态 | P2 | v0.17 | 已实现并补回归测试 |
| AUD-09 图集帧内 UV | P2 | v0.17 | 已实现当前帧字形 pin，覆盖 sized/shaped/legacy 与 Win32；真实 GPU 未验证 |
| AUD-11/12 平台资源清理 | P2 | v0.17 | 已实现 Win32 `HGLOBAL` RAII 与 Web 自动/显式 dispose 收口 |
| AUD-13 Popup anchor | P2 | v0.17 | 已实现 owner 当前几何重解析与嵌套/失效 anchor 测试 |
| AUD-18 IME surrounding/TSF | P2 | v0.18 | **部分完成**：IBus/Wayland/Web `beforeinput` surrounding 受控删除事务、Win32 TSF `ITextStoreACP` 适配层与状态机、有界 `GUID_PROP_ATTRIBUTE` 读取与 display attribute 投影已实现并带单测；TSF 标准无 `GUID_PROP_COMPCLAUSE` 预定义属性，子句边界不能仅由显示属性范围可靠恢复，因此 clause 保持为空（IMM32 保留 `GCS_COMPCLAUSE`）；真实 IME/候选窗 NOT VERIFIED |
| AUD-19 TTC/OTC face 0 | P2 | v0.18 | 已实现 catalog/显式 bytes 与仓内旧路径 `resolve_font_face`/`new_with_face` 精确 `face_index`，固定 TTC/CFF OTC 验证通过；真实系统 OTC locator 发现未验收 |
| AUD-20 旧文本变换缩放 | P2 | v0.18 | 已实现并补 Soft/GPU 背景与装饰线同比例缩放测试 |
| AUD-21/22/23/24/25 | P3 | v0.17–1.0 | AUD-21/22/24/25 已实现并测试；AUD-23 保留兼容性公开逃逸 API 并新增事务/不变量检查 |
| AUD-26 Unix 字体文件缓存身份 | P2 | v0.17 | 已实现：X11/Wayland 文件戳与系统字体签名加入 `dev/ino/ctime/ctime_nsec`，同长度恢复 mtime 替换测试各连续 5 次通过 |
| AUD-27 Win32 字体缓存内容复核 | P2 | v0.17 | 已实现：生产刷新使用独立暂存缓存重读命中文件，元数据相同仍复核字节；未变化保留 `FontResourceId`，变化分配新 ID；locator 定向 5 轮通过 |
| `RUSTSEC-2026-0724` (`zbus 5.19.0`) | **已解除** | 依赖安全门禁 | 通过 Cargo 包别名固定 `nexaccess-unix 0.3.11`（`zbus 6.9.0`），清除旧 `zbus 5.19` 与 `zvariant` 家族；保留替代依赖供应链复核与官方 zbus 6 回切条件 |

## 7. 执行节奏与停止条件

每个任务遵循：理解问题 → 说明修改方案/API 影响/测试 → 实现 → 验证 → 回归检查 → 报告。

- 不修改主工作区以外的无关文件，不清理未知 target，不覆盖用户修改。
- 测试失败时先区分源码/feature/工具链/磁盘问题；不得修改源码绕过失败。
- 未获明确授权不提交、不推送、不合并。
- 每阶段完成后更新本路线图状态与真实验证记录；未验证能力继续明确标记
  **NOT VERIFIED**。
