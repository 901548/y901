# Y901 应用 Cookbook

本文收录参考应用已经在用的开发模式。示例只依赖 `y901` 公开 API；完整可运行代码在
`crates/y901-shell/examples/` 与 `examples/workbench/`。

## 1. 一次性任务：Timer / UiTask

命令式一次性任务适合“延迟保存”“稍后刷新”“输入停顿后提交”等场景。`UiTask`
不保存闭包，只保存命令和相对延迟；到期后 `Command::App` 进入命令队列，
`Command::Node` 变成目标节点的 `UiEvent::Action`。

```rust
use std::time::Duration;
use y901::prelude::*;
use y901::ui::{Command, Json};

struct App {
    pending: Option<Timer>,
}

impl Host for App {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, command: Command) -> bool {
        let Command::App { name, .. } = &command else {
            return false;
        };
        match name.as_str() {
            "save.start" => {
                if let Some(previous) = self.pending.take() {
                    let _ = tree.cancel_timer(&previous);
                }
                self.pending = Some(tree.schedule_task(UiTask::app_after(
                    Duration::from_millis(500),
                    "save.commit",
                    Json::Null,
                )));
                true
            }
            "save.cancel" => {
                if let Some(timer) = self.pending.take() {
                    let _ = tree.cancel_timer(&timer);
                }
                true
            }
            "save.commit" => {
                self.pending = None;
                // 在这里写入业务状态；成功后更新节点并标脏。
                true
            }
            _ => false,
        }
    }
}
```

要点：

- `schedule_task` 返回 `Timer`；保存它才能在到期前取消。
- 再次调度前先取消旧 `Timer`，避免重复提交。
- `cancel_timer` 返回 `false` 表示任务已经触发或已从队列移除，不是错误。
- 运行时会按最近一个未取消任务的 deadline 安排唤醒；远期任务不会让应用
  持续按 16ms 空转，也不要自己忙轮询。
- runtime 在消化事件前调用 `UiTree::begin_frame()`；事件、`Host::idle` 或组件
  命令里新调度的非零延迟任务会跳过本帧已经流逝的 `dt`，不会因为一次长时间
  等待而提前触发。直接调用 `tick_animations` 的测试/嵌入方保持原语义。
- `UiTask` 的 `Clone` 会复制命令和延迟，但任务级 `CancelToken` 独立；显式
  `with_cancel_token` 传入的共享令牌仍在克隆间共享。
- 目标节点不存在时，`node_after` 任务会被静默丢弃，不会 panic。
- 窗口关闭后 `UiTree` 被销毁，队列里的任务不会再执行；应用持有的 `Timer`
  仍可调用 `cancel()`，用于清理共享状态。

可运行示例：

```bash
cargo run -p y901-shell --example ui_task
```

## 2. 四区停靠：DockLayout

`DockLayout` 适合编辑器、调试器或工具面板：左、中、右三个区域共享顶部高度，
底栏横跨整宽。侧栏和底栏使用逻辑像素尺寸，中心区吃掉剩余空间；只有分隔条
（含 4px 命中扩展）可拖拽，面板本身不会因为鼠标按下而被移动。

```rust
use y901::prelude::*;

let dock = DockLayout::new(
    "workspace.dock",
    Box::new(TextLabel::new("workspace.center", "编辑区")),
)
.left(
    Box::new(TextLabel::new("workspace.explorer", "资源管理器")),
    240.0,
)
.right(
    Box::new(TextLabel::new("workspace.inspector", "属性")),
    300.0,
)
.bottom(
    Box::new(TextLabel::new("workspace.output", "输出")),
    160.0,
)
.min_center(240.0)
.min_panel(80.0)
.label("工作区");
```

状态快照只保存**请求尺寸**，不保存容器的绝对矩形；恢复时会按当前窗口、
中心区最小宽度和面板最小尺寸重新夹紧：

```rust
use y901::prelude::*;

// 保存到应用配置时，可自行映射为 JSON 或三个字段。
let saved: DockState = tree
    .node_as_mut::<DockLayout>("workspace.dock")
    .map(|dock| dock.state())
    .unwrap_or_default();

// 启动或切换工作区后恢复。
let changed = tree
    .node_as_mut::<DockLayout>("workspace.dock")
    .is_some_and(|dock| dock.apply_state(saved));
if changed {
    tree.mark_layout_dirty("workspace.dock");
    tree.request_layout();
    tree.invalidate("workspace.dock");
}
```

运行期显隐面板：

```rust
use y901::prelude::*;

let hidden = tree
    .node_as_mut::<DockLayout>("workspace.dock")
    .is_some_and(|dock| dock.hide_side(DockSide::Left));
if hidden {
    tree.mark_layout_dirty("workspace.dock");
    tree.request_layout();
    tree.invalidate("workspace.dock");
}

// 之后可原样恢复，保留隐藏前的请求宽度与面板对象。
let shown = tree
    .node_as_mut::<DockLayout>("workspace.dock")
    .is_some_and(|dock| dock.show_side(DockSide::Left));
if shown {
    tree.mark_layout_dirty("workspace.dock");
    tree.request_layout();
    tree.invalidate("workspace.dock");
}
```

交互与边界：

- 鼠标拖动左/右分隔条改变侧栏宽度；拖动底部分隔条改变底栏高度。
- 容器获得焦点后，`F6` / `Shift+F6` 在已挂载的分隔条之间循环。
- 活动分隔条上用方向键每次调整 `16px`，`Home` / `End` 移到当前允许的
  最小/最大值；所有路径共用同一套最小中心区和最小面板夹紧逻辑。
- 读屏器把每条可见分隔条当作独立 `separator`：左右为垂直方向、底部为水平
  方向，播报当前值、范围与 16px 步长；默认激活会选中该分隔条并把焦点移回
  Dock，随后可用方向键调整。隐藏侧后对应节点从语义树消失，显示后恢复。
- 程序化调用 `set_left_width` / `set_right_width` / `set_bottom_height` /
  `apply_state` 返回 `true` 后，调用方仍须执行 `mark_layout_dirty`、
  `request_layout` 和 `invalidate`。`reset_widths` 恢复构建时的默认尺寸。
- `hide_side` / `show_side` / `set_side_visible` 同样需要调用方请求重新布局；
  语义动作是 `set_left_visible` / `set_right_visible` / `set_bottom_visible`，
  参数名为 `visible`。隐藏面板保留对象、请求尺寸和订阅，但不参与布局、绘制、
  命中、焦点遍历或语义树；拖拽中的隐藏请求会被拒绝。若焦点正在被隐藏的
  面板内，下一次布局会清空框架焦点；面板重新显示后补发一次失焦，再可正常
  `set_focus`。
- `DockState` 不是完整工作区序列化格式；标签页、可见性和浮层状态由应用
  自己管理。这个组件也不是可自由拖拽/拆分的 Dock 管理器，只提供稳定的
  四区布局底座。

## 3. 两栏分隔：SplitView

`SplitView` 是固定两栏的轻量分隔容器，适合编辑器与预览、列表与详情等
不需要四区停靠的场景：

```rust
use y901::prelude::*;

let split = SplitView::horizontal(
    "editor.split",
    Box::new(TextLabel::new("editor.source", "源码")),
    Box::new(TextLabel::new("editor.preview", "预览")),
)
.ratio(0.3)
.min_sizes(160.0, 240.0)
.label("编辑分栏");
```

分隔条支持鼠标拖拽、指针捕获、`Home` / `End` 和按轴方向键调整。聚焦后每次
方向键调整 2%，所有路径共用 `min_sizes` 夹紧。无障碍侧把分隔条导出为
`splitter`（Web `separator`）：左右分栏报垂直方向，上下分栏报水平方向，
声明 0..1 比例、0.02 步长与 `click` / `step` / `set_ratio`。读屏器默认激活
会把焦点移到分隔条，`step` 的 `delta=±1` 换算一次 2% 调整；NaN、无穷大或
参数类型错误不改变比例，也不触发重新布局。

## 4. 状态栏：StatusBar

`StatusBar` 是只读组件，不接收点击。左、右两组项目由应用提供，整条状态栏暴露
`status` 角色，内部两组暴露 `group` 角色。

```rust
use y901::prelude::*;

let footer = StatusBar::new("app.status")
    .label("应用状态栏")
    .left("就绪")
    .right("UTF-8")
    .right("Ln 1");
```

运行期更新左侧第一项：

```rust
use y901::widgets::StatusBarSide;

fn set_status(tree: &mut UiTree, text: impl Into<String>) {
    let Some(status) = tree.node_as_mut::<StatusBar>("app.status") else {
        return;
    };
    if status.set_item_text(StatusBarSide::Left, 0, text) {
        tree.mark_layout_dirty("app.status");
        tree.request_layout();
        tree.invalidate("app.status");
    }
}
```

组件不会持有 `UiTree`，所以文本或禁用态变化后必须由调用方同时标布局失效、
请求下一帧重排并标脏。只调用 `invalidate` 不会重新测量文本宽度。窄窗口放不下时，
与右侧组重叠的左侧项目会被隐藏，读屏语义也只报告仍然可见的项目。

参考应用 `examples/workbench` 使用它显示业务操作结果与快捷键提示。

## 5. 折叠分组：Accordion

```rust
use y901::prelude::*;

let help = Accordion::new(
    "settings.help",
    vec![
        AccordionSection::with_content("键盘与焦点", "Tab / Shift+Tab 移动焦点。"),
        AccordionSection::with_content("数据与窗口", "三个窗口共享同一份模型。"),
    ],
)
.multiple()
.label("设置帮助");
```

- 默认 `Single`，只允许一个分组展开；`.multiple()` 允许多个分组同时展开。
- 首个可用分组默认展开，默认活动项是第一个未禁用分组。
- 鼠标、键盘、无障碍动作都走同一个状态变化路径。
- 禁用分组不接收输入，也不能成为键盘活动项。
- 输入路径改变展开态时返回 `EventResult::Relayout`，由框架请求下一帧布局。
- 程序化调用 `toggle` / `set_expanded` / `set_mode` 返回 `true` 后，组件无法自行
  访问 `UiTree`，调用方必须执行 `mark_layout_dirty(id)`、`request_layout()` 和
  `invalidate(id)`；只递增 `layout_version` 不会请求下一帧布局。
- 需要业务响应时使用 `.change_command(Command::app(...))`；输入事件参数包含
  `index`、`expanded`、`open`。

```rust
let changed = tree
    .node_as_mut::<Accordion>("settings.help")
    .is_some_and(|accordion| accordion.toggle(1));
if changed {
    tree.mark_layout_dirty("settings.help");
    tree.request_layout();
    tree.invalidate("settings.help");
}
```

参考应用 `examples/workbench` 的偏好设置窗口用它展示键盘和数据同步帮助。

## 6. 窗口位置、尺寸约束与缩放

启动期使用 `Options` 构建器。位置是窗口**外框左上角**，最小/最大尺寸是
**客户区**尺寸；全部单位都是 DIP，后端按窗口当前 DPI 换算为物理像素。

```rust
use y901::prelude::*;

let options = Options::new("设置", 900, 600)
    .position(120, 80)
    .min_size(640, 420)
    .max_size(1600, 1200)
    .resizable(true);
```

- 初始宽高小于 `min_size` 时，会在建窗前夹到最小尺寸；反之夹到最大尺寸。
- `position` 允许负值，用于主屏左侧或上方的多显示器布局。
- 同时设置的最小/最大尺寸必须逐轴满足 `min <= max`，零尺寸也不合法。
- `resizable(false)` 只禁止用户拖动边框缩放；Web 后端没有桌面窗口属性，
  会明确返回 unsupported。

运行期通过 `SessionHandle` 做**增量更新**，未设置的字段保留当前值：

```rust
use y901::prelude::*;
use y901::runtime::session::{SessionEvent, SessionHandle, WindowId};

fn lock_settings_window(
    session: &SessionHandle,
    id: WindowId,
) -> Result<(), y901::runtime::session::SessionError> {
    session.update_window(
        id,
        WindowAttributes::new()
            .with_position(160, 100)
            .with_min_size(720, 480)
            .with_resizable(false),
    )
}
```

`update_window` 的同步错误只覆盖参数校验、会话关闭等“请求未入队”情况；
平台应用失败会进入会话事件，不能忽略：

需要撤销已有约束时，用显式清除方法；不设置字段只表示“保持不变”，不是清除：

```rust
let clear = WindowAttributes::new()
    .clear_position()
    .clear_min_size()
    .clear_max_size();
```

```rust
for event in session.drain_events() {
    if let SessionEvent::WindowUpdateFailed { id, error } = event {
        eprintln!("窗口 {id:?} 属性更新失败：{error}");
    }
}
```

参考示例：

- 启动期属性见 `crates/y901-backend-win32/tests/session_runtime.rs`；
- 会话更新契约见 `crates/y901-runtime/tests/window_session_contract.rs`；
- 后端真实窗口测试见 `real_window_applies_style_position_and_size_limits`。

## 7. 状态更新与失效

Y901 不自动追踪任意 Rust 字段变化。推荐路径是：

1. 控件发出 `Command::App`；
2. `Host::command` 更新应用状态；
3. 用 `node_as_mut::<T>()` 更新对应控件；
4. 只有真实变化时调用 `mark_layout_dirty`（几何变化）和 `invalidate`
   （需要重绘）。

如果一次更新影响多个节点，`invalidate_all()` 更简单，但局部失效能减少绘制工作。

## 8. 测试节奏

定时任务不需要在测试里真实等待：

```rust
let timer = tree.schedule_task(UiTask::app_after(
    std::time::Duration::from_millis(10),
    "probe",
    Json::Null,
));
tree.tick_animations(std::time::Duration::from_millis(10));
let commands = tree.drain_commands();
assert_eq!(commands.len(), 1);
```

取消后推进相同时间，命令不应出现。组件自身的运行时更新可以用
`UiTree::node_as_mut` 做向下转型；新增可更新组件必须实现
`Widget::as_any_mut`，否则门面示例会在运行期找不到具体类型。

## 9. 相关文档

- [Quick start](QUICKSTART.md)
- [组件目录](COMPONENT_CATALOG.md)
- [框架与组件开发指南](FRAMEWORK_GUIDE.md)
- [示例索引](../examples/README.md)
- [0.14 开发计划](PLAN_0.14.0.md)
