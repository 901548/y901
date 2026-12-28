# 开发者工具

本文说明当前工作树实际提供的原生与 Web 诊断能力、使用方式与能力边界。
本文不把单测或编译通过写成真实 GPU、输入法或读屏器验收。

## 1. Feature 门控

| Feature | 作用 | 默认 |
|---|---|---:|
| `devtools` | `y901` 的门面开关；原生日标经 `y901-shell/devtools` 转发到 `desktop-debug`，wasm32 编译 Web 调试导出 | 关 |
| `desktop-debug` | 原生 `y901-runtime::debug` / `inspector` 与 Win32/X11 后端接线 | 关 |

普通应用与发布构建不应启用 `devtools`。门面只暴露 `devtools`，用户不需要也不应
直接指定后端私有 `desktop-debug` feature。完整 feature 转发图见
[FEATURES.md](FEATURES.md)。

原生构建示例：

```powershell
cargo run -p y901 --example developer_tools --features devtools
```

若未启用 feature，该示例仍可编译，但运行时会返回明确的 feature 提示。

## 2. DebugProbe

`y901::runtime::debug::DebugProbe` 是进程内、按窗口绑定的跨线程控制面；它不启动
网络监听，也不复制或跨线程持有 `UiTree`。

```rust
use std::time::Duration;
use y901::runtime::debug::DebugProbe;

let probe = DebugProbe::new();
probe.set_frame_stats_enabled(true);
probe.set_action_trace_enabled(true);
let observer = probe.clone();
std::thread::spawn(move || {
    if let Ok(snapshot) = observer.snapshot(Duration::from_secs(1)) {
        let _ = snapshot.frame_id;
    }
});
```

启动时通过 `Options::debug_probe(probe)` 绑定到当前窗口。主要能力：

- `snapshot(timeout)`：等待下一次完成帧并返回 `DebugSnapshot`，包含 schema 版本、
  generation、frame id、后端种类与统一诊断 JSON；
- `tree(timeout)`：在 UI 线程帧边界序列化一次完整语义树快照；
- `query(selector, limit, timeout)`：复用 `UiTree::debug_query_nodes` 做有界查询；
- `set_frame_stats_enabled` / `set_action_trace_enabled` / `clear_action_trace`：
  按需开启分阶段统计或脱敏 action trace；
- `set_diagnostic_sink`、`request_diagnostic_bundle`、`take_diagnostic_bundle`：
  通过 allowlist 重建脱敏诊断包，不复制控件文本、输入内容、IME、剪贴板、路径
  或 action 参数。

线程边界：

- 后台线程可调用 `snapshot` / `tree` / `query` 并阻塞等待；
- UI 线程不得同步等待，调用会返回 `DebugError::Reentrant`；
- 每个帧边界最多执行 4 个树级只读请求，其余请求留待下一帧，避免调试请求拖住
  业务帧；
- `DebugStartupGuard` 保护窗口/后端初始化失败或 panic 时的 probe detach 与唤醒。

## 3. Inspector Overlay

原生 Inspector 由 `y901::runtime::inspector::Inspector` 实现，只在同时绑定
`DebugProbe` 且启用 `desktop-debug` 时创建：

```rust
use y901::runtime::debug::DebugProbe;
use y901::runtime::inspector::InspectorOptions;
use y901::runtime::Options;

let options = Options::sized(960, 640)
    .debug_probe(DebugProbe::new())
    .inspector(
        InspectorOptions::new()
            .panel_width(480.0)
            .slow_frame_us(16_700)
            .recent_actions(12),
    );
```

默认交互：

- `F12`：打开或关闭 Inspector；
- `Esc`：关闭 Inspector；
- `F2` 或面板内 **Export JSON**：请求一次脱敏诊断包；
- 打开后 `Up` / `Down` / `PageUp` / `PageDown` / `Home` / `End` 选择行，
  鼠标点击行或业务树节点，滚轮滚动节点列表；
- 打开期间除关闭、会话结束、生命周期、窗口、尺寸变化和光标事件外，输入由
  Inspector 消费，不会泄漏到业务树；关闭时只拦截开关快捷键本身。

关闭时每帧仅扫描原始输入查找绑定快捷键，不建 kept 缓冲、不遍历树、不分配、
不读时钟。打开后它在业务树之外生成只读 overlay，由后端在主画面之后绘制，
不进入业务命中、焦点或无障碍树。

当前 overlay 已包含：

- **Widget Tree Inspector**：主树与 Popup 节点、id、role、焦点/可聚焦标记、
  closed/clipped 状态、父链与 hit 链；
- **Layout 摘要**：选中节点 rect、visible rect、clip、dirty 状态与 viewport；
- **Render/Performance 摘要**：最近完成帧耗时、后端、layout/present 标志、
  event/layout/command/present/total 分阶段三态（Measured / NotApplicable /
  Unavailable，缺失不折叠为 0）、阶段占比、最近 120 帧的时间线、
  p50/p95/p99/max 与慢帧阈值；
- **Event 摘要**：最近 action 的序号、类别、action 名、焦点是否变化与命令数量；
  字段刻意不含 target、args 或输入文本；
- **快捷键摘要**：快捷键数量与冲突数量。

## 4. Theme System

- 内置 `Theme::DARK` / `LIGHT` / `HIGH_CONTRAST`，统一 8×5 样式表与
  `ThemeTokens`；
- `Options::theme(Some(theme))` 固定启动主题；
- `Options::theme_mode(ThemeMode::System)` 在 Win32/X11/Web 跟随系统主题变化，
  并解析为内置主题；
- 自定义主题不会被自动跟随覆盖；应用可从 `Host::take_theme_request()` 在帧边界
  一次性提交运行时主题切换；
- 控件主题/DPI 消费矩阵见 [THEME.md](THEME.md) 与 [COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)。

## 5. Web 调试面

wasm32 下 `y901/devtools` 编译 Web 调试导出，`www/debug.html` 提供统一快照、
语义树查询和有界 action trace。与原生共用
`y901::runtime::DEBUG_SNAPSHOT_SCHEMA_VERSION` 和脱敏诊断包 allowlist。
发布 Web bundle 不启用 `devtools`，四项 release 体积预算中不包含调试探针。

## 6. 能力边界

当前不是彼此独立的 Widget/Layout/Render/Event/Performance 五个可视化面板：

- 树、布局几何、渲染阶段、性能时间线和 action 摘要合并在同一个 Inspector
  overlay 中；
- 没有独立的 Render Debugger 像素/GPU 捕获器、Event Debugger 参数编辑器、
  远程调试端口、网络协议或性能火焰图；
- action trace 仅保存脱敏摘要，不保存业务文本或完整事件参数；
- 原生 Inspector 当前不提供 WASM 入口，Web 调试走 `www/debug.html`；
- 真实 GPU 呈现耗时、物理输入、IME 与读屏器仍需平台人工验收（**NOT VERIFIED**）。

后续如需独立面板或远程协议，应另建设计并在
[RELEASE/1.0_CHECKLIST.md](RELEASE/1.0_CHECKLIST.md) 中更新签核项，不能把当前
overlay 描述成已经完成这些面板。

## 7. 相关文档

- [FEATURES.md](FEATURES.md)
- [THEME.md](THEME.md)
- [RUNTIME.md](RUNTIME.md)
- [WASM.md](WASM.md)
- [runbooks/win32-debug.md](runbooks/win32-debug.md)
- [audit/PROJECT_AUDIT.md](audit/PROJECT_AUDIT.md)
