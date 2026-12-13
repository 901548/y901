# Y901 0.13 → 0.14 迁移说明

> 状态：**0.14.0 发布候选，尚未上传 crates.io**。工作区版本已统一为
> `0.14.0`，但本文仍不能当作已发布承诺；本文记录 0.13.1 → 0.14.0 的公开
> API 与可观察行为变化。
> 发布状态以 [STATUS.md](STATUS.md)、验收边界以 [ACCEPTANCE.md](ACCEPTANCE.md)、
> 完整开发项以 [PLAN_0.14.0.md](PLAN_0.14.0.md) 为准。

## 1. 一次性任务：`Timer` / `UiTask` / `CancelToken`

0.14 新增由共享帧时钟推进的一次性任务。任务只保存命令和相对延迟，不保存闭包：

```rust
use std::time::Duration;
use y901::prelude::*;
use y901::ui::Json;

let timer = tree.schedule_task(UiTask::app_after(
    Duration::from_millis(250),
    "search.refresh",
    Json::Null,
));

// 在截止前取消；true 表示任务仍在队列中并被移除。
let removed = tree.cancel_timer(&timer);
```

- `UiTask::app_after` 到期后把 `Command::App` 放进 `UiTree::drain_commands()`；
- `UiTask::node_after` 到期后向目标节点派发 `UiEvent::Action`；
- `Timer::cancel()` 取消单个任务；`CancelToken` 可在多个任务间显式共享；
- `UiTask` 的 `Clone` 会创建独立的任务级取消令牌，显式
  `with_cancel_token` 传入的共享令牌仍在克隆间共享；
- `UiTree::next_timer_remaining` / `next_timer_wait_after` 供自定义事件循环
  计算最近唤醒时间，不需要自行忙轮询；
- runtime 在事件批次前调用 `UiTree::begin_frame()`。本帧内新调度的非零延迟任务
  不会被同一帧的 `dt` 提前扣减；直接调用 `tick_animations` 的嵌入方保持旧语义。

应用内切换代码见 [COOKBOOK.md](COOKBOOK.md) §1；可运行示例为
`cargo run -p y901-shell --example ui_task`。

## 2. 窗口位置、尺寸约束与运行期更新

### 2.1 启动期：`Options` 构建器

```rust
use y901::prelude::*;

let options = Options::new("Settings", 900, 600)
    .position(-40, 80)       // 外框左上角，DIP；允许多显示器负坐标
    .min_size(640, 420)      // 客户区最小尺寸
    .max_size(1600, 1200)    // 客户区最大尺寸
    .resizable(false);
```

位置是窗口**外框左上角**；最小/最大尺寸是**客户区**，全部单位为 DIP。启动宽高
小于最小值或大于最大值时，后端在建窗前夹紧。零尺寸和逐轴
`min > max` 会被拒绝。

也可以一次性替换全部属性：

```rust
let attributes = WindowAttributes::new()
    .with_position(120, 60)
    .with_min_size(720, 480)
    .with_resizable(true);

let options = Options::new("Main", 1024, 720)
    .with_window_attributes(attributes);
```

`WindowAttributes`、`WindowPosition`、`WindowSize` 同时从 `y901::prelude` 和
`y901::runtime` 导出。

### 2.2 运行期：`SessionHandle::update_window`

```rust
use y901::prelude::*;

session.update_window(
    window_id,
    WindowAttributes::new()
        .with_position(160, 100)
        .with_min_size(720, 480)
        .with_resizable(false),
)?;
```

- 未设置的字段表示“保持当前值”，不是清除；
- 需要撤销已有约束时使用 `.clear_position()` / `.clear_min_size()` /
  `.clear_max_size()`；
- 参数非法或会话已关闭时，`update_window` **同步**返回错误；
- 请求已入队但平台应用失败时，通过
  `SessionEvent::WindowUpdateFailed { id, error }` 异步回写；
- 同一窗口的连续更新按请求顺序保存为 pending；只有平台成功回调后才推进
  “已确认属性”。失败回调只撤销对应 pending，并让后续合法更新继续基于已确认
  状态校验；
- 会话快照回滚不等于平台事务回滚。Win32 会尽力恢复样式/位置/尺寸，X11 的
  非事务属性请求可能已经部分生效；此时本地会话状态可以恢复，但真实窗口状态
  仍需由后端在下一轮读取或由后续更新重新校准；
- Web 没有桌面窗口属性，明确返回 unsupported；
- `resizable(false)` 只禁止用户拖动边框缩放，不阻止应用 API 调整。

### 2.3 会话 API 的源码兼容变化

以下公开枚举新增了变体。对它们做穷尽 `match` 的下游代码会编译失败：

| 类型 | 0.14 新增 |
|---|---|
| `SessionError` | `InvalidWindowAttributes(String)` |
| `WindowRequest` | `Update { id, attributes, token }`（`token` 为隐藏字段） |
| `SessionEvent` | `Ended { error }`、`CloseVetoed { id }`、`CloseFailed { id, error }`、`WindowUpdateFailed { id, error }` |
| `WindowControlAction` | `ApplyWindowAttributes { attributes, token }`、`Abort` |

自定义 `WindowControlSource` 的迁移点：

- 新增的 `record_window_update_success(token)` 与
  `record_window_update_failure_with_token(token, error)` 有默认空实现，旧实现
  仍可编译；
- 但只有实现后者（或直接使用 `WindowControlReceiver`）才能让会话层回滚失败
  的 pending 快照；仅调用无 token 的 `record_window_update_failure` 只记录事件；
- 运行循环把 `ApplyWindowAttributes` 里的 `token` 原样回传，不能重新生成或丢弃。

迁移时不要用 `_ => {}` 静默吞掉生命周期事件。至少应记录或处理：

```rust
for event in session.drain_events() {
    match event {
        SessionEvent::Ended { error } => { /* 会话结束；None = 正常 */ }
        SessionEvent::CloseVetoed { id } => { /* Host 拒绝关闭，窗口仍存活 */ }
        SessionEvent::CloseFailed { id, error } => {
            eprintln!("window {id:?} close request failed: {error}");
        }
        SessionEvent::WindowUpdateFailed { id, error } => {
            eprintln!("window {id:?} update failed: {error}");
        }
        _ => {}
    }
}
```

`SessionEvent` 的变体顺序也发生了变化，且 0.14 不再保证它可以作为数字判别值
使用。不要对 `SessionEvent` 或 `WindowControlAction` 做 `as isize`、整数比较、
按内存布局匹配或持久化判别值；需要分类时请对枚举本身做具名 `match`。
`WindowControlAction` 新增了携带数据的 `ApplyWindowAttributes` 后，已经从
0.13 的 fieldless enum 变成不能数值转换的枚举，这是本版本的明确破坏项。

### 2.4 从空窗口启动：`run_session_with_handle`

0.14 新增对象安全入口：

```rust
runtime.run_session_with_handle(
    Vec::new(),
    make,
    Box::new(|session| {
        // 必须同步提交 open 或 quit。
        let _ = session.open(Options::new("Main", 1024, 720));
    }),
)?;
```

- 即使 `initial` 为空也会调用一次 `on_ready`；
- 回调内禁止等待 `Opened` / `OpenFailed`，协调器此时阻塞在回调里，会自锁；
- 回调必须同步提交 `open` 或 `quit`；异步 open 不提供保活保证；
- 旧 `run_session` 在 Win32/X11 上对空 `initial` 仍保持 no-op 兼容行为，
  其他后端仍返回 unsupported；
- Web 对两个会话入口都返回 unsupported。

`SessionHandle` 还新增 `dropped_events()`：事件队列上限为 256，满时淘汰最旧
事件并累计计数。事件仍应只在一个协调点 `drain_events()`。

## 3. 新组件：`StatusBar` 与 `Accordion`

两者是 additive API，已从根级和 `y901::prelude` 导出。

### 3.1 `StatusBar`

```rust
use y901::prelude::*;

let status = StatusBar::new("app.status")
    .label("Application status")
    .left("Ready")
    .right("UTF-8")
    .right("Ln 1");
```

状态栏是只读组件，不接收点击；窄窗口放不下时，左侧被右侧覆盖的项目会隐藏，
语义树也只报告仍可见的项目。运行期修改文本或禁用态后，调用方必须执行
`tree.mark_layout_dirty(id)`、`tree.request_layout()` 和 `tree.invalidate(id)`。

### 3.2 `Accordion`

```rust
use y901::prelude::*;

let help = Accordion::new(
    "settings.help",
    vec![
        AccordionSection::with_content("Keyboard", "Tab / Shift+Tab moves focus."),
        AccordionSection::with_content("Windows", "Updates are incremental."),
    ],
)
.multiple()
.label("Settings help");
```

- 默认 `AccordionMode::Single`，只允许一个分组展开；`.multiple()` 允许多开；
- 首个未禁用分组默认展开，并成为默认活动项；
- 鼠标、键盘和无障碍动作走同一状态变化路径；
- 禁用分组不接收输入，也不能成为键盘活动项；
- `toggle` / `set_expanded` / `set_mode` 返回 `true` 后，调用方仍需
  `mark_layout_dirty` + `request_layout` + `invalidate`；
- `.change_command(Command::app(...))` 的参数包含 `index`、`expanded`、`open`。

完整示例见 [COOKBOOK.md](COOKBOOK.md) §2–§3 与 `examples/workbench`。

## 4. `Table` 与文本控件行为/API

新增 API：

```rust
let table = Table::new("tasks")
    .double_click_window(std::time::Duration::from_millis(500));

let window = table.get_double_click_window();

let input = TextInput::new("query")
    .double_click_window(std::time::Duration::from_millis(500));
let input_window = input.get_double_click_window();

let editor = TextArea::new("editor")
    .double_click_window(std::time::Duration::from_millis(500));
let editor_window = editor.get_double_click_window();
```

- `Table`、`TextInput` 与 `TextArea` 的 `double_click_window` 显式覆盖双击间隔；
  未调用时跟随 `UiTree::set_double_click_window` 注入的平台值，
  `Duration::ZERO` 禁用双击进入编辑/选词；
- Win32 Runtime 用 `GetDoubleClickTime`，X11 Runtime 用 XSettings
  `Net/DoubleClickTime` 自动注入 `UiTree`；Web 和读取失败路径使用 400ms 兜底；
- `EventCtx` 新增公共字段与方法 `double_click_window`，组件可从事件上下文读取平台值；
  外部若用结构体字面量构造 `EventCtx`，需补该字段或改用 `EventCtx::new`；
- `set_editing_text` 程序化填充当前编辑缓冲；
- `commit_cell_edit_with_command` 程序化提交成功后，把 `edit_command` 放入内部
  待发送队列；
- `take_pending_commands` 取走待发送命令，供不经过下一帧事件派发的调用方使用；
  否则命令会在下一次事件派发时自动 flush；
- `commit_cell_edit` 仍保持“纯数据提交、不发命令”的旧语义。

这些程序化 API 都直接操作控件，拿不到 `UiTree`。写回数据或返回 `true` 后，
调用方必须按变化类型失效界面：仅视觉/选择变化调用 `invalidate(id)`；排序或
行数据变化可能改变尺寸时，再执行 `mark_layout_dirty(id)`、`request_layout()`
和 `invalidate(id)`。否则下一帧可能跳过绘制，或继续使用排序前的几何。

可观察行为变化：

- 编辑中按 `Tab` / `Shift+Tab` 提交成功后，会直接进入下一格 / 上一格编辑；
- 在最后一个可编辑格按 `Tab` 只提交并退出编辑，不再进入越界状态；
- 验证失败时保持编辑态、输入与光标不变，错误仍通过 `edit_error()` 和语义描述
  暴露；
- 窄列中的错误提示退化为红色 `!` 标记，完整错误文本仍可从 `edit_error()` 取得；
- `Table` 双击进入编辑、`TextInput` / `TextArea` 双击选词优先使用控件显式间隔；
  未显式设置时使用 Runtime 注入的平台间隔，Web 或平台读取失败时回退 400ms。

## 5. 文本管线：行盒契约与可选 `shaping`

0.14 把控件内部的文本测量收敛到 `y901_ui::TextLayoutEngine`。默认构建仍走
`CellGridEngine`，像素基线与 0.13 一致：

- `CellGridEngine` 保留 `0.5em × 1em` 单元格与既有 `TextMetrics` 语义，
  终端类控件与未启用 shaping 的后端继续使用；
- `ProportionalEngine` 使用后端真实 shaped advance，提供 UAX #14 断行、
  UAX #29 字素簇、段落级 Bidi P2/P3、视觉 run 与 LRU 行盒缓存；
  比例路径由 `shaping` feature 启用：
  `y901 = { version = "0.14.0", features = ["shaping"] }`；
- `TextLabel` / `Button` / `TextInput` / `TextArea` 直接消费 `LaidOutText`
  行盒；`Table` / `TreeView` 使用 shaped advance 与方向化单行绘制；
  `RichText` 保留跨样式 span 切行，但方向解析与 shaping 来自段落级 Bidi；
- 自定义控件应通过 `TextLayoutEngine::{layout, measure, caret_position,
  cluster_at, selection_rects, baseline_offset}` 取得几何，不再假设
  “字符数 × 单元格宽”；
- `TextMetrics` 新增 `baseline_offset`、`font_revision`、
  `shaped_line_full` 与 `shaped_line_full_directional`，均带默认实现；
  现有测试替身与后端无需立即修改，真实字体后端应覆盖后两者以进入比例路径；
- shaped RTL / 混合 bidi 行的普通 `Left` / `Right` 按完整视觉 caret 停靠点
  序列移动（同一 X 的不同逻辑边界逐个可达），`Home` / `End` 到视觉行端点；
  `Ctrl+Left/Right` 仍按逻辑词边界；
- `TextBuffer` 新增 `delete_word_left()` / `delete_word_right()`；
  `TextInput` / `TextArea` 将 `Ctrl+Backspace` / `Ctrl+Delete` 映射到这两个
  方法。词扫描以 UAX #29 扩展字素簇为单位，因此组合重音、emoji ZWJ 与
  印度语系簇不会被拆开。IME 预编辑非空时，普通及 `Ctrl` 删除键都不编辑正文。
  Web 文本编辑焦点下，键盘闸门会阻止代理原生的 `Ctrl+Backspace/Delete`，
  只转发框架事件，避免浏览器与编辑缓冲各删一次。
- 当前仍不支持连字符断词、两端对齐、彩色字形展开与逐脚本穷尽校验。
  完整契约、缓存键与跨端比较 schema 见
  [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。

## 6. `Menu` 状态一致性

`Menu::items()` 替换列表时会清空悬停态，并把 `highlighted` 收敛到仍然存在的
最后一项。列表清空后不再生成 `active_descendant`，避免无障碍树出现悬空的
`#itemN`。0.14 之前若依赖缩短列表后保留旧下标，需要改为读取
`Menu::highlighted()` 的新值。

## 7. 开发者诊断面默认关闭

0.14 将调试入口与生产构建隔离：

- `y901/devtools` 是伞形开发者工具 feature，默认关闭；
- 原生另可用 `y901-shell/desktop-debug` 启用 DebugProbe / Inspector；
- Web 调试导出（`y901_tree_probe`、`y901_tree_action_for`、
  `y901_debug_snapshot`、`y901_debug_bundle` 等）现在需要
  `y901-shell/devtools` / `y901/devtools`，生产 wasm 不再导出；
- `Options::debug_probe(probe)` 与 `Options::inspector(InspectorOptions)` 控制
  原生 Inspector；默认 `F12` 开关、`F2` 导出脱敏诊断包；
- `DebugProbe::set_diagnostic_sink`、`request_diagnostic_bundle`、
  `take_diagnostic_bundle` 提供脱敏诊断包；包不复制控件文本、输入内容、
  剪贴板、IME、路径或 action 参数；
- `y901_runtime::diagnostic` 与 Web 端使用同一 allowlist；
- `Options::inspector` 只在同时绑定 `debug_probe` 时生效。

如果测试或调试页此前依赖默认 wasm 构建里的探针，升级后需要显式启用 `devtools`。
生产发布不得启用该 feature。

## 8. Profile JSON 的新增字段

`FrameProfile` 的既有字段保持兼容，新增：

- `long_frame_threshold_us`；
- `long_frames`；
- `long_frame_ratio_ppm`；
- `max_frame.slowest_stage` / `slowest_stage_us`；
- 无法取得阶段归因时输出 `max_frame.slowest_stage.unavailable`，不会伪造阶段。

`us` 仍表示**本帧工作耗时**，不包含 `wait_events` 空闲等待；长帧也不等同于
rAF 掉帧。新增 `FrameProfile::record_with_stats` 供需要阶段归因的调用方使用。

### 7.1 低层 X11 事件序列

`y901_backend_x11::X11Event::ConfigureNotify` 新增 `sequence: u16`。它用于区分
几何请求发出前排队的事件与请求后的真实结果；解构该变体时请使用 `..` 或显式
绑定新字段。运行期尺寸 pending 现在会在请求后的 `ConfigureNotify` 上收口，
窗口管理器夹取或忽略请求时不会永久停在不可达的目标尺寸。

### 7.2 IME 原始事件的世代字段

`y901_runtime::RawEvent::Ime` 新增 `epoch: u64`。用结构体字面量构造该变体的
下游代码必须补字段，解构时应使用 `..` 或显式绑定新字段：

```rust
RawEvent::Ime {
    text,
    composition,
    epoch, // 0 = 该后端不区分世代；非零 = 平台单调世代
}
```

- Win32 在 IME 焦点/来源变化时推进世代；runtime 在分发前丢弃与当前世代不
  一致的迟到事件，避免旧组合串落入刚获得焦点的新控件；
- Web 与 X11 当前发送 `epoch: 0`，保持“无版本事件”的旧行为；
- `WindowBackend` 新增默认方法 `after_event(&mut UiTree)` 与
  `ime_event_is_current(epoch) -> bool`。旧后端无需实现即可编译；只有能证明
  世代的桌面后端才应覆盖后者；
- Win32 的 `SetFocus` 恢复失败会保留 pending，并在下一事件/帧重试；同一批
  事件内先完成旧组合取消，再处理后续 IME 事件；
- Win32 候选定位新增 `ime::try_set_composition_position` 成功语义：只有
  `ImmSetCandidateWindow` 实际成功才缓存坐标，失败下一帧重试；
- `Table::begin_cell_edit` 会清空上一单元格的 IME 渲染锚点，切换编辑格后不
  复用旧坐标。锚点仍由上一帧 render 产生，新格第一帧存在既有的一帧延迟。

## 9. Consumer 矩阵

`scripts/check-consumer.ps1` 现在默认检查：

1. prelude + `create_runtime`；
2. 真实组件 `Table` / `CommandPalette` / `DatePicker` / `ToastQueue`；
3. `shaping`；
4. `a11y`；
5. `terminal`。

已验证发布版：

```powershell
pwsh -NoProfile -File scripts/check-consumer.ps1 -Version 0.13.1
```

未发布工作树使用 path 依赖，并额外覆盖 0.14 新 API：

```powershell
pwsh -NoProfile -File scripts/check-consumer.ps1 `
  -PathRoot F:\Y901 -WorkDir F:\Y901\target-consumer-matrix -Offline
```

## 10. SemVer 审计与发布顺序

本仓库遵循预-1.0 约定：`0.13.1 -> 0.14.0` 是允许破坏的 minor，而不是 patch。
当前工作树已声明 `0.14.0`；用 `v0.13.1` 做基线运行
`cargo-semver-checks 0.49.0` 应把 `0.13.1 -> 0.14.0` 识别为 pre-1.0 的
major change。发布前仍必须在干净树实际重跑并保存日志。

在未 bump 的工作树上，失败项应严格等于本文列出的 0.14 公开 API 变化：

- `y901-runtime`：`WindowControlAction` 新增带数据变体；
  `SessionEvent` 的判别名变化与四个新变体；
  `SessionError`、`WindowRequest` 新增变体；`WindowRequest::Update` 携带会话内部
  token，`WindowControlSource` 新增带默认实现的成功/带 token 失败回调；
  `RawEvent::Ime` 新增 `epoch` 字段，`WindowBackend` 新增带默认实现的
  `after_event` / `ime_event_is_current`；
- `y901-backend-x11`：`X11Event::ConfigureNotify` 新增 `sequence` 字段。

发布准备时必须先把 workspace 版本及所有内部 path 约束统一升到 `0.14.0`，再在
干净树重跑：

```powershell
cargo semver-checks check-release --workspace --baseline-rev v0.13.1
```

工作树版本统一后，工具应把 `0.13.1 -> 0.14.0` 识别为 pre-1.0 的 major
change 并 exit 0；只有实际运行日志才算证据。不得用
`--release-type major` 冒充发布证据；该参数会跳过全部 253 项检查，只能用于
人工确认“本版本已整体允许破坏”的边界，不能证明兼容性。

## 11. 发布状态

0.14 尚未发布，工作区版本号已升为 `0.14.0`。Safari/macOS、Web 真实 OS IME、完整
桌面 WM、物理 GPU/多显示器与真人读屏仍未完成；Win32 微软拼音已有当前代码
真机 PASS，并已用 `ime_acceptance` 示例覆盖 A→B（两个单行 `TextInput`）
切焦后 A/B UIA Value 均为空的路径；完整 Web 门禁也还不是发布级 PASS。
不要仅升级版本号或只通过 workspace 测试就宣称 0.14 可用；发布前必须重新执行
干净树 Windows/Linux 门禁、严格 Web smoke、打包、deny 与 consumer 矩阵。
