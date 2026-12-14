# 声明式应用层（v1 / 实验性）

> 状态：`v1 / experimental`。本文描述当前 `main` 源码中的 `y901::app`，它不是
> 1.0 稳定 API，也不属于已发布的 `0.14.0` API。接口、行为与性能特征都可能继续调整。
> 发布状态以 [STATUS.md](STATUS.md) 为准。

## 定位

`y901::app` 是建在 retained-mode 之上的声明式应用层：业务代码实现 `App`，
用 `view()` 返回一棵由 `Element` 描述的界面，框架再把它转换成真实的
`Widget` / `UiTree`。

它**不是** `Widget` / `UiTree` 的替代品：

- 低层控件、布局、事件、焦点、弹层、语义树和渲染契约仍由 `y901-ui` /
  `y901-widgets` 提供。
- `y901::app` 负责消息队列、命令路由、受控值同步和整树重建。
- 需要自定义绘制、弹层、异步唤醒、多窗口或细粒度更新时，仍应使用 retained-mode，
  参见 [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md) 与 [FRAMEWORK.md](FRAMEWORK.md)。

当前 v1 支持的基础元素是 `text`、`button`、`text_input`、`text_area`、
`checkbox`、`row`、`column`、`scroll`、`spacer`、`Element::custom` 与
`Element::custom_with_commands`。公开入口主要有 `App`、`Cx`、`CxHandle`、
`Element`、`AppHost`、`run_app` 与 `run_app_many`。

## 最小计数器

```rust
use y901::app::{button, column, run_app, text, App, Cx, Element};
use y901::runtime::Options;

struct Counter {
    count: u32,
}

enum Msg {
    Inc,
}

impl App for Counter {
    type Msg = Msg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            Msg::Inc => self.count += 1,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text(format!("计数：{}", self.count)),
            button("加一", || Msg::Inc),
        ])
    }
}

fn main() -> Result<(), String> {
    run_app(
        Counter { count: 0 },
        Options::new("Y901 计数器", 360, 200),
    )
}
```

按钮点击会由 `AppHost::command` 转成消息并调用 `Cx::send`，因此这条路径本身就会
安排下一次重建；即使 `update` 没有显式调用 `Cx::request_redraw`，计数文本也会刷新。

`run_app` 是启动便利入口。需要自行组合 runtime 时，`AppHost::new(app)` 返回
`(AppHost<A>, UiTree)`：先把两者交给 `PlatformRuntime::run`，后续由 `Host::idle`
驱动消息处理与重建。`AppHost::new` 还会执行 `App::init`、清空初始化阶段投递的
消息并构建首棵树。

## 消息流

v1 的典型链路如下：

```text
Widget event
  -> Command::App { name, args }
  -> AppHost::command
  -> CommandRegistry
  -> Msg
  -> Cx::send
  -> 下一轮 Host::idle
  -> App::update
  -> App::view
  -> 构建新控件树
  -> UiTree::replace_root
  -> restore_widget_states
```

关键点：

- 内置按钮、单行/多行输入框和复选框把交互转换成 `Command::App`。按钮和可编辑控件
  的命令名就是其有效 ID；可编辑控件的变更命令参数包含 `text`，复选框变更参数是
  布尔值。
- `AppHost::command` 通过命令注册表把 `Command::App` 转成应用消息。没有匹配
  处理器时返回 `false`。
- `Cx::send` 不会在当前 `update` 调用里递归执行下一条消息；消息进入队列，由下一轮
  `Host::idle` 消费。一次 `idle` 会先处理当前批次消息，再根据 dirty 状态决定是否
  重建 view。
- 在 `update` 中继续 `send` 的消息也等到下一轮 `idle`。需要多条消息完成的状态，
  不要假设它们在同一次 `update` 中同步跑完。
- `App::init` 中投递的消息会在首棵树构建前反复处理；超过 64 轮仍未清空会 panic。

## Cx 语义

| API | 投递消息 | 请求重建 | 用途 |
|---|---:|---:|---|
| `Cx::request_redraw()` | 否 | 是 | 状态已在消息队列之外改变，需要下一次 `Host::idle` 重建 view |
| `Cx::send(msg)` | 是 | 是 | 常规消息入口；入队并立即标记需要重建 |
| `Cx::send_without_redraw(msg)` | 是 | 否 | 明确不影响界面的日志、统计等消息 |
| `Cx::request_exit()` | 否 | 否 | 请求关闭当前窗口；不唤醒 waker，仍走关闭审批 |

dirty 是批处理语义：如果同一批消息中任意一条调用了 `send` 或
`request_redraw`，整批处理完后仍会重建。`send_without_redraw` 只是不**单独**触发
重建，并不会清除其他路径已经设置的 dirty。若它修改的内容会影响下一帧界面，
应改用 `send` 或补一次 `request_redraw`。

命令由 `AppHost::command` 接收时已经通过 `Cx::send` 标记为 dirty，所以常规
“控件命令 -> 消息 -> 更新状态”路径不需要额外请求重绘。

## 后台线程与外部消息（v1.2 experimental）

> 状态：`v1.2 / experimental`。这是 v1.2 的第一块能力；API、默认容量与每帧预算
> 仍可能在后续版本调整。

`Cx::handle()` 返回可 `Clone + Send + Sync` 的 `CxHandle<M>`，适用于后台线程、
PTY、网络或 RPC 回调。`M` 必须满足 `Send + 'static`。典型用法是在 `App::init`
或 `App::update` 中取得句柄，再把它移动到一个长时间运行的后台任务：

```rust
use std::thread;
use y901::app::{button, column, text, App, Cx, CxHandle, Element};

enum Msg {
    WorkStarted,
    Loaded(String),
}

struct WorkerApp {
    value: String,
    handle: Option<CxHandle<Msg>>,
}

impl App for WorkerApp {
    type Msg = Msg;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        let handle = cx.handle();
        self.handle = Some(handle.clone());
        thread::spawn(move || {
            // 耗时读取、网络请求或其它后台工作。
            let value = "loaded from background".to_string();
            if !handle.send(Msg::Loaded(value)) {
                // 队列满时消息被丢弃，可用 handle.dropped() 观测累计数。
            }
        });
    }

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            Msg::WorkStarted => {}
            Msg::Loaded(value) => self.value = value,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text(self.value.clone()),
            button("启动", || Msg::WorkStarted),
        ])
    }
}
```

API 与语义：

| API | 入队 | 默认请求重建 | 返回值 |
|---|---:|---:|---|
| `CxHandle::send(msg)` | 是 | 是 | 入队成功为 `true` |
| `CxHandle::send_without_redraw(msg)` | 是 | 否 | 入队成功为 `true` |
| `CxHandle::dropped()` | 否 | 否 | 队列满丢弃的累计数 |

- 外部队列容量为 `EXTERNAL_MESSAGE_CAPACITY`（默认 4096）。队列满时采用
  **drop-newest**：丢弃新消息、`dropped` 递增、`send*` 返回 `false`，已有消息
  保持不变。发送方不会阻塞 GUI 线程。
- `send_without_redraw` 只表示“这条消息本身不请求重建”；它仍会入队并唤醒宿主，
  使消息得到处理。它不会清除其它消息或 `Cx::request_redraw` 已经设置的 dirty。
  如果后台消息会改变界面，应使用 `send`。
- 每次 `Host::idle` 先处理最多 `EXTERNAL_MESSAGE_BUDGET`（默认 1024）条外部消息，
  再处理本轮开始时已有的内部 `Cx` 消息与重建逻辑。预算耗尽且外部队列仍有积压时，
  宿主会在本帧结束后再唤醒一次，把剩余消息放到后续帧，避免无限占用一帧。
- 外部 `send` 的 redraw 标记会合并到本轮 dirty。若队列跨越多个帧才排空，尚未处理
  的 `send` 仍会在对应后续帧触发重建；只有 `send_without_redraw` 的批次不会仅因此
  重建 view。
- 发送成功后会唤醒已附加的 `Waker`，但 `wake()` 和 `App::update` 都在共享锁释放后
  执行。`Host::attach_waker` 安装唤醒器时若已有积压，会立即唤醒一次。
- 锁中毒会被恢复而不是 panic；后台发送方不会因 GUI 线程曾 panic 而永久失效。

wasm 注意事项：浏览器主线程不能像原生平台一样创建阻塞式后台线程。wasm 上应把
`CxHandle` 移入异步任务（例如由 `WasmRuntime` 的 `Waker` 驱动的 future），在任务
完成后调用 `send` / `send_without_redraw`。应用层实现本身不引用 `std::thread`，
因此同一份 `CxHandle` API 可用于原生线程和 wasm 异步任务。

## 生命周期与主动退出（v1.2 experimental）

应用可以通过 `Cx::request_exit()` 主动请求关闭当前窗口：

```rust
enum Msg {
    Quit,
}

fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
    match msg {
        Msg::Quit => cx.request_exit(),
    }
}
```

- `request_exit` 只设置一次性退出标志：不修改 view，不标记 dirty，也不唤醒
  `Waker`。运行时在消息、命令与动画处理完后消费一次，第二次查询为 `false`。
- 主动退出仍会进入 `App::on_close_request` 审批，因此未保存确认、取消关闭等策略
  同样有效。
- **不要在 `on_close_request` 内再次调用 `request_exit`**。关闭审批已经在本帧进行，
  再次请求会形成下一帧的重复审批。`AppHost` 会在钩子返回后防御性清除钩子内新设置
  的退出请求。

应用生命周期钩子：

```rust
fn on_close_request(&mut self, cx: &mut Cx<Self::Msg>) -> bool {
    if self.has_unsaved_changes {
        self.show_confirm = true;
        cx.request_redraw();
        false
    } else {
        true
    }
}

fn on_session_end(&mut self, _cx: &mut Cx<Self::Msg>) {
    self.save_state_synchronously();
}
```

- 返回 `false` 否决关闭时，`AppHost` 会同步 pump 钩子投递的消息、`request_redraw`
  和已排队的消息，并在同一帧重建树；确认对话框因此不需要等待下一帧。
- 返回 `true` 批准关闭时，运行时即将终止；应用层不会为钩子消息做额外重建。
- 运行时在最终收尾阶段把 `SessionEndInfo` 传给 `Host::on_session_end`，
  `AppHost` 随即委托 `App::on_session_end`。这是不可否决通知；运行时已经不会再
  调用一次 `Host::idle`，所以钩子必须同步保存状态、停止后台工作，不能依赖
  `Cx::send`、`CxHandle` 或之后的重绘来落盘。

## 桌面多窗口（v1.2 experimental）

```rust
pub fn run_app_many<A, F>(
    options_list: Vec<y901_runtime::Options>,
    make: F,
) -> Result<(), String>
where
    A: App,
    F: FnMut(usize) -> A + Send + 'static,
```

- `make(i)` 为窗口 `i` 创建一个**独立**的 `App`、`Cx` 和 `CxHandle` 空间；消息、
  registry 与控件树不跨窗口共享。
- 跨窗口共享业务状态需要应用自行使用 `Arc<Mutex<_>>`、消息总线等协调；应用层
  **不提供**跨窗口广播、焦点或 label 命名同步。
- Win32 / X11 后端并行运行各自窗口，默认运行时实现串行；工厂调用的线程与顺序
  保证见 [`y901_runtime::PlatformRuntime::run_many`]，不要依赖未承诺的调度顺序。
- wasm32 只有单个 page/canvas：`run_app_many` 直接返回
  `Err("run_app_many: Web 后端只支持单 canvas")`，不会调用多窗口运行时入口。

## 受控输入与状态迁移

`text_input(value, on_change)` 与 `text_area(value, on_change)` 分别是受控单行与
多行输入：

- `value` 来自应用状态；用户编辑后，`on_change` 收到全文并产生消息。
- `update` 应写入新的业务值；下一次 `view` 再把新值传回 `text_input` /
  `text_area`。
- 重建时，框架按有效 ID 保存并尝试恢复控件内部状态。

```rust
text_area(self.notes.clone(), |text| Msg::Notes(text.to_string()))
    .id("notes")
    .label("Notes")
    .flex(FlexItem::height(88.0))
```

多行输入同样必须走消息，不要在 view 或事件回调中直接修改 `UiTree`。`on_change`
拿到的是完整多行文本，示例中的 `Msg::Notes(String)` 应把它写回业务状态。

恢复规则：

- 新 view 的文本与旧控件快照文本**相同**，且密码模式一致时，保留光标、选区、
  撤销历史和水平滚动。
- 新文本与旧快照**不同**时，外部/应用值优先。旧选区、旧撤销历史和旧滚动不会
  迁移到新值。
- 密码模式与快照不一致时，整份编辑状态拒绝迁移；普通输入与密码输入之间不会
  互相继承选区、滚动或撤销历史。
- 焦点由 `UiTree::replace_root` 按 ID 单独恢复，不属于文本快照。新树中不存在该
  ID、控件不可聚焦/已禁用，或焦点恢复被控件 veto 时，焦点不会恢复，也不会重试。
- IME 进行中的 `preedit` 不进入快照。整树重建会取消组合态，之后需要重新开始输入。

`checkbox` 的选中状态由 view 中的 `checked` 参数控制。自定义控件若需要跨重建保留
内部状态，应实现 `Widget::save_state` / `Widget::restore_state`；没有实现这些钩子的
临时状态会在重建时丢失。

## 滚动容器

`scroll(child)` 包装一个子元素，例如用于日志或聊天记录的 `column`：

```rust
let rows = self
    .logs
    .iter()
    .map(|log| text(log.text.clone()).key(log.id.to_string()))
    .collect();

scroll(column(rows).gap(4.0))
    .id("logs")
    .label("Activity log")
    .stick_to_bottom(true)
    .flex(FlexItem::fill())
```

- `.label(...)` 为滚动区域提供无障碍标签。
- `.stick_to_bottom(true)` 在内容变高时跟随到底部，适合只追加的日志。
- `.flex(FlexItem::fill())` 让滚动区域占用父容器的剩余空间。
- 日志列表应由应用限制长度；v1 的 `scroll` 不是虚拟列表，整个子元素树仍会构建和
  布局，无限追加会持续增加重建与布局成本。

## 样式与布局属性

应用层样式是显式属性，不是 CSS，也不会向子元素级联。v1 的可应用范围如下：

| 元素 | 可用属性 |
|---|---|
| `row` / `column` | `.background(Color)`、`.padding(Edges)`、`.gap(f32)`、`.align(Align)`、`.justify(Justify)`、`.flex(FlexItem)` |
| `text` | `.text_color(Color)`、`.font_size(f32)`、`.flex(FlexItem)` |
| `button` | `.disabled(bool)`、`.flex(FlexItem)` |
| `text_input` / `text_area` | `.label(&str)`、`.password(bool)`、`.disabled(bool)`、`.padding(Edges)`、`.flex(FlexItem)` |
| `checkbox` | `.disabled(bool)`、`.flex(FlexItem)` |
| `scroll` | `.label(&str)`、`.stick_to_bottom(bool)`、`.flex(FlexItem)` |
| `custom` | 不转发样式；factory 返回的控件自行设置 |

- `.background(...)` 只应用于 `row` / `column`；`.text_color(...)` 与
  `.font_size(...)` 只应用于 `text`。对不支持的元素设置这些属性会被忽略。
- `.font_size(...)` 使用逻辑像素；非有限或非正数的值被忽略。连续设置时，无效值不会
  覆盖此前已经设置的有效字号。
- `.padding(...)` 应用于 `row` / `column`、`text_input` 与 `text_area`。
- `checkbox` 的 `.flex(...)` 会转发到 `Checkbox`，可参与父容器布局。
- `custom` 是唯一不自动转发 `.flex(...)` 的元素；自定义 factory 必须在返回的控件上
  自行设置 flex（若控件支持）。

## ID、key 与命令注册

每个元素的**有效 ID** 按以下优先级解析：

1. `Element::id(...)`：显式 ID 优先，调用方必须保证整棵树内唯一。
2. `Element::key(...)`：没有显式 ID 时生成 `父路径#key`，例如 `app#row-a`。
3. 自动路径：根为 `app`，子节点为 `app/0`、`app/0/1`。

约束：

- 同一棵树内的有效 ID 必须唯一。重复 ID 会在 `AppHost::new` 或重建后的校验中
  panic，属于 fail fast。
- 按钮与可编辑控件用有效 ID 作为命令名；重复命令注册同样会 panic。
- key 用于让同一位置的元素在重建、插入和重排后仍被识别为同一逻辑节点。
- 动态列表必须为列表项提供稳定 key，例如使用业务对象的 ID，而不是仅依赖下标。
  未设置 key 的列表项只按路径识别，重排后会把文本、焦点等状态关联到错误的行。

```rust
column(
    items
        .iter()
        .map(|item| text(item.title.clone()).key(item.id.clone()))
        .collect(),
)
```

## 自定义控件

`Element::custom(factory)` 接收一个 `Fn(&str) -> Box<dyn Widget>`。factory 收到最终
解析出的有效 ID，返回的控件必须使用同一个 ID。它只负责创建控件，**不会**注册应用
命令处理器；控件发出的 `Command::App` 通常会因没有匹配命令而被拒绝。

`Element::custom_with_commands(factory, handler)` 额外注册一个 fallback：

- `handler` 接收 `(命令名, 参数 JSON)`，返回 `Option<Msg>`；返回 `Some` 表示接受。
- 精确注册的内置命令优先；只有未命中时才调用自定义 fallback。
- 同一棵树最多允许一个 `custom_with_commands` fallback；重复注册会 panic。
- factory 仍必须返回使用有效 ID 的控件。

flex 转发：`Element::flex(...)` 可直接应用于 `text`、`button`、`text_input`、
`text_area`、`checkbox`、`scroll` 以及 `row` / `column`。`custom` 不会由应用层
自动套用 `.flex`；自定义 factory 需要在返回的控件上自行设置 flex（若该控件支持）。

## v1 限制

- 每次需要刷新界面时重建整棵根树，没有细粒度 diff，也没有局部 view 更新。
- 控件实例会随根树替换而重新挂载/卸载；未通过 `save_state` 暴露的瞬时状态会丢失。
- 控件自己打开的 popup/overlay 不属于主树状态，整树替换时会被关闭。
- IME 组合态在整树重建时取消，`preedit` 不会迁移。
- 桌面 v1.2 已提供 `run_app_many` 启动入口，但不提供跨窗口广播、共享状态或焦点
  协调；wasm 仍是单 canvas，后台任务应使用异步任务而非线程。
- `custom` 的 `Element::flex(...)` 不生效，必须由 factory 自行设置。
- 样式没有继承或主题级联；v1 只支持上表列出的显式属性，其余属性会被忽略。
- `scroll` 不是虚拟列表；应用需要限制日志/列表长度，避免整树重建和布局成本无限增长。
- 动态列表若缺少稳定 key，重排后状态会串行。
- `App::init` 阶段的自触发消息最多处理 64 轮，超过后 panic。

这些限制是 v1 的已知边界，不应被文档或示例描述成 1.0 稳定保证。

## 测试与验收

应用层单元测试：

```powershell
cargo test -p y901 app
```

静态检查与文档链接检查：

```powershell
cargo check -p y901
pwsh -NoProfile -File scripts/check-doc-links.ps1
```

手工验收至少覆盖：

- 计数器按钮点击后文本更新。
- 与输入内容无关的重建不会丢失焦点、选区、滚动和撤销历史。
- 应用显式改写输入值后，新值优先，旧编辑状态不串入。
- 密码模式切换时，编辑状态不跨模式迁移。
- 动态列表重排后，带 key 的项保留各自状态。
- 重复 ID、重复命令注册与重复自定义 fallback 均 fail fast。

源码实现见 `crates/y901/src/app/mod.rs`，行为用例见
`crates/y901/src/app/tests.rs`。低层 retained-mode 用法继续参见
[FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)。
