# Y901 0.12 → 0.13 迁移说明

> 状态：0.13.0 已于 2026-12-08 发布；0.13.1 是只修复 README/元数据的补丁版
> （2026-12-08，发布准备中）。本文只记录会让应用改代码或改变可观察行为的公开变化；
> 0.13.1 相对 0.13.0 没有 API 或行为变化。发布状态与证据以
> [RELEASE_NOTES_v0.13.1.md](RELEASE_NOTES_v0.13.1.md)、
> [RELEASE_NOTES_v0.13.0.md](RELEASE_NOTES_v0.13.0.md) 和
> [PLAN_0.13.0.md](PLAN_0.13.0.md) 为准。

## 1. `UiTree::set_focus` 返回 `Result<(), FocusError>`

0.12 及以前：

```rust
if tree.set_focus(Some("editor".to_string())) {
    // 成功
} else {
    // 只能知道失败，不知道原因
}
```

0.13 起：

```rust
use y901_ui::FocusError;

match tree.set_focus(Some("editor".to_string())) {
    Ok(()) => {}
    Err(FocusError::NotFound) => {
        // id 不存在
    }
    Err(FocusError::NotFocusable) => {
        // 不可聚焦、已禁用，或位于关闭的子树/浮层
    }
    Err(FocusError::Vetoed) => {
        // 旧焦点、新目标或 Modal 作用域拒绝了变更
    }
}
```

### 1.1 行为对照

| 场景 | 0.12 返回值 | 0.13 返回值 |
|---|---|---|
| 成功提交焦点 | `true` | `Ok(())` |
| 目标已经是焦点 | `true`（no-op） | `Ok(())` |
| 没有焦点时 `set_focus(None)` | `true` | `Ok(())` |
| 目标 id 不存在 | `false` | `Err(FocusError::NotFound)` |
| 目标不可聚焦或已禁用 | `false` | `Err(FocusError::NotFocusable)` |
| 目标位于关闭子树/关闭浮层 | `false` | `Err(FocusError::NotFocusable)` |
| 旧焦点拒绝失焦 | `false` | `Err(FocusError::Vetoed)` |
| 新目标调用 `ctx.veto_focus()` | `false` | `Err(FocusError::Vetoed)` |
| 被 Modal 作用域拒绝或焦点事务重入 | `false` | `Err(FocusError::Vetoed)` |

注意：`set_focus(None)` 并不是无条件成功。若当前焦点控件拒绝 `Focus(false)`，
仍返回 `Err(FocusError::Vetoed)`；没有当前焦点时才直接返回 `Ok(())`。

### 1.2 常见迁移

只关心成败：

```rust
tree.set_focus(Some("editor".to_string())).is_ok();
tree.set_focus(Some("editor".to_string())).is_err();
```

允许失败且不需要处理：

```rust
let _ = tree.set_focus(Some("editor".to_string()));
let _ = tree.set_focus(None);
```

`FocusError` 实现 `Debug`、`Display`、`Error`，应用不需要解析错误字符串来分支。

### 1.3 无障碍与自动化

`y901-a11y::dispatch_action_request` 将焦点结果映射为：

- `Ok(())` → `Applied`；
- `NotFound` → `NodeGone`；
- `NotFocusable` / `Vetoed` → `Ignored`。

## 2. 旧 `Pending.dead` 文档项已失效

0.12 的文档曾把 `Pending.dead` 描述为公开可变字段，但当前源码中的
`Pending` / `Broadcaster` 连接层已不存在；没有可写入的 `dead` 字段，也没有可
依赖的公开状态。0.13 将该 TODO 归档为历史说明。

若未来重新引入连接广播层，必须使用私有字段、只读 `is_dead()` 和
`#[doc(hidden)]` 测试构造入口，不能恢复生产可写状态。

## 3. 图集增量 `AtlasDelta` 与 `Frame.atlas_size`

0.13 起，字形图集的帧增量统一由 `y901_render::AtlasDelta` 表达：

```rust
pub struct AtlasDelta {
    pub size: u32,
    pub reset: bool,
    pub updates: Vec<AtlasUpdate>,
}
```

### 3.1 唯一提交入口

生产端每帧只调用一次：

```rust
let delta = AtlasDelta::commit(font);
```

`commit` 一次性消费 `FontEngine` 的脏区队列。后端不得再调用 `take_dirty()`，
也不得对 `delta.updates` 重新排序、合并或过滤。需要从已有矩形构造或归一化时
使用 `AtlasDelta::from_parts`；它不能替代每帧的唯一提交点。

归一化规则：

- `reset = true` 时 `updates` 必须为空，后端整张重传并忽略 updates；
- 零尺寸、越界和 `u32::MAX` 溢出的矩形会被过滤；
- 唯一一条覆盖整张图集的矩形会归一化为 `reset = true`；
- 其余情况保留字体引擎产出顺序。

### 3.2 `Frame` 与 `GpuFrameMeta`

`y901_runtime::gfx::Frame` 现在有完整的图集字段：

```rust
pub struct Frame {
    pub instances: Vec<GfxInstance>,
    pub atlas_size: u32,
    pub atlas_updates: Vec<AtlasUpdate>,
    pub atlas_reset: bool,
}
```

用结构体字面量构造 `Frame` 的代码必须补齐字段。若尚未获取尺寸，可写：

```rust
let frame = Frame {
    instances,
    atlas_size: 0,
    atlas_updates: Vec::new(),
    atlas_reset: false,
};
```

- `atlas_size == 0` 表示调用方未提供尺寸，后端可回退到自身字体引擎当前尺寸；
- 非零 `atlas_size` 必须与后端实际持有的图集一致，否则后端应拒绝提交；
- `atlas_reset = true` 时忽略 `atlas_updates`，整张图集重传；
- 图集无变化时 `atlas_updates` 为空，可跳过上传。

`GpuFrameMeta` 也新增 `atlas_size`，由 `GpuScene::finish` 填写；同时保留
`atlas_reset`、`atlas_updates`、`image_uploads`、`released_images` 和
`instance_count`。

布局契约与后端分工见
[`design/glyph-atlas-contract.md`](design/glyph-atlas-contract.md)。

## 4. shaped `y_offset` 坐标方向修正

0.12 及以前，`ShapedGlyph.y` 直接保存字体 GPOS 的 `y_offset`（字体坐标 Y-up），
而 Soft / GPU / D3D11 都把它当作屏幕坐标 Y-down 使用。0.13 起在 shaping 边界
一次性翻转：

```rust
let y = -(pos.y_offset as f32 * scale);
```

应用侧迁移：

- 直接读取 `ShapedGlyph.y` 的代码现在拿到的是**屏幕坐标**（正 = 向下）；
- 自定义渲染器不要再对 `g.y` 额外取负；
- 依赖旧符号的自定义 shaping 包装层需要同步翻转。

`glyph_top` 与逐字形垂直补偿没有改动；本次只修正 shaped 偏移的坐标方向。

## 5. 从 `run_many` 迁移到 `run_session`

`run_many` 仍适用于启动时窗口集合固定的场景。需要运行期开窗、关窗、聚焦或统一
会话事件时，改用 `PlatformRuntime::run_session` 和
`y901_runtime::session::SessionHandle`。

0.12 / 早期 0.13：

```rust
runtime.run_many(
    vec![Options::default(), inspector_options],
    Box::new(|index| {
        let host = Box::new(MyHost::new(index));
        let tree = build_window(index);
        (host, tree)
    }),
)?;
```

0.13：

```rust
use y901_runtime::session::{SessionHandle, WindowId};

runtime.run_session(
    vec![Options::default(), inspector_options],
    Box::new(|id: WindowId, options, session: SessionHandle| {
        let host = Box::new(MyHost::new(id, session.clone()));
        let tree = build_window(id, options);
        (host, tree)
    }),
)?;
```

### 5.1 公开类型

```rust
pub struct WindowId(u64);

pub enum SessionError {
    Closed,
    InvalidWindow(WindowId),
    Unsupported,
}

pub enum WindowRequest {
    Open { id: WindowId, options: Box<Options> },
    Close(WindowId),
    Focus(WindowId),
    Quit,
}

pub enum SessionEvent {
    Opened { id: WindowId },
    OpenFailed { id: WindowId, error: String },
    Closed { id: WindowId, error: Option<String> },
    FocusFailed { id: WindowId, error: String },
    // 0.14 新增
    Ended { error: Option<String> },
    CloseVetoed { id: WindowId },
}

impl SessionHandle {
    pub fn open(&self, options: Options) -> Result<WindowId, SessionError>;
    pub fn close(&self, id: WindowId) -> Result<(), SessionError>;
    pub fn focus(&self, id: WindowId) -> Result<(), SessionError>;
    pub fn quit(&self) -> Result<(), SessionError>;
    pub fn drain_events(&self) -> Vec<SessionEvent>;
}
```

`Ended` 与 `CloseVetoed` 是 0.14 API 变更。下游如果对 `SessionEvent` 做穷尽
`match`，升级后必须新增这两个分支，否则会编译失败；不要用
`_ => {}` 把新增的生命周期事件静默吞掉。

`SessionHandle` 可克隆；克隆共享请求通道、id 分配器和事件队列。工厂类型为：

```rust
pub type SessionWindowFactory =
    Box<dyn FnMut(WindowId, Options, SessionHandle) -> (Box<dyn Host>, UiTree) + Send>;
```

对应入口签名为：

```rust
fn run_session(
    &mut self,
    initial: Vec<Options>,
    make: SessionWindowFactory,
) -> Result<(), String>;
```

工厂在目标窗口线程内调用一次。`Host` 与 `UiTree` 都不是 `Send`，不能先在主线程
构造后跨线程移动到工厂中。

### 5.2 生命周期语义

- `open` 返回 `Ok(id)` 只表示请求已入队；平台建窗成功看
  `SessionEvent::Opened`，失败看 `SessionEvent::OpenFailed`。`Opened` 表示窗口线程
  已接受，不承诺首帧已经呈现。
- `close` 只提交请求；目标窗口的 `Host::on_close_request` 仍可否决。重复关闭同一
  id 不会额外报错，但会再次提交关闭请求并可能重复触发关闭/否决相关副作用；
  它不是完整的幂等操作。目标已关闭或不存在时不要假设会同步报错，最终以
  `Closed` 事件或会话返回为准。
- `focus` 只提交焦点请求；目标不存在、控制通道已关闭或平台聚焦 API 失败会产生
  `SessionEvent::FocusFailed`。
- `quit` 是向所有窗口发送关闭请求，不是强制终止；窗口仍可否决。会话进入退出后
  再开窗会得到 `OpenFailed`。
- 事件队列有界（最多 256 条，满了丢弃最旧事件），且由所有 `SessionHandle` 克隆
  共享。应用应只在一个协调点调用 `drain_events()`；多个窗口同时消费会让彼此漏事件。
- 所有窗口关闭后 `run_session` 返回；某个窗口错误不会提前杀死其他窗口，错误会在
  最终 `Result` 中聚合。
- 0.13 的 Win32/X11 旧 `run_session` 中 `initial` 不能为空；空列表直接返回
  `Ok(())`，不会产生可继续开窗的句柄。0.14 起需要空启动时使用
  `PlatformRuntime::run_session_with_handle`，其回调必须同步提交 `open` 或
  `quit`，不能等待 `Opened` / `OpenFailed` 事件。

### 5.3 平台差异

- Windows：`Win32Runtime` 每个窗口独立线程，`request_focus` 走平台前台/焦点请求。
- X11：`X11Runtime` 使用会话窗口线程；聚焦优先 EWMH `_NET_ACTIVE_WINDOW`，
  失败回退 `SetInputFocus`。
- Web：固定单页面、单 canvas，`run_session` 返回 unsupported。Web 上的多个独立
  canvas/runtime 不是桌面式多窗口会话。

会话平台设计见 [`design/multi-window-session.md`](design/multi-window-session.md)。

## 6. 新产品组件

以下导出是 additive，旧代码无需改动。四个主控件可从 `y901::prelude`
直接导入；配套类型从 `y901_widgets` 根级导入：

```rust
pub use y901_widgets::{
    CommandPalette, PaletteCommand,
    Date, DatePicker,
    Toast, ToastAction, ToastKind, ToastQueue,
    Table, TableColumn, TableCellEdit, CellEditState, SortOrder,
};
```

- `CommandPalette::new(id)`、`PaletteCommand`、过滤/选择/执行命令；
- `DatePicker::new(id)`、`Date::new(year, month, day)`、`value`、`min_date`、
  `max_date`、`disabled`、`required`、`invalid`、`change_command`；
- `ToastQueue::new(id)`、队列/可见上限、超时、动作与关闭；
- `Table` 的可编辑入口、校验与编辑状态 API。

综合示例：

```powershell
cargo run -p y901-shell --example product_components
```

已知边界：Toast 多卡片间隙属于并集包围盒；程序化
`Table::commit_cell_edit()` 不发命令；Tab 提交后只移动活动格，不自动进入下一格
编辑；过滤后 Tab 焦点恢复已修复；双击进入编辑已实现（400ms 同格推断，不读取
系统双击间隔，也不按字符定位）；窄列校验错误文字可能被裁剪。

## 7. 平台与未承诺边界

- Windows 是 T1；Win32 原生弹层、会话焦点、IME 来源 HWND + epoch、弹层自身
  `WM_DPICHANGED` 已有真实窗口回归。真实输入法候选窗、物理跨显示器 DPI 与真人
  读屏听感仍需手工验收。
- Linux/X11 是 T2；Xvfb 真 X 服务器已覆盖会话窗口、XID/root children/grab 回收。
  真实 WM/EWMH 装饰、多显示器时序与真实 IBus/硬件 IME 仍需手工验收。
- Web 是 T3，不追平桌面。`run_session` 不支持，浏览器候选窗由浏览器负责，真实
  跨引擎 IME、真人读屏和产品级动画帧率不在承诺内。
- macOS、Wayland、Safari、iOS、Android 不在 0.13 范围。
- 跨窗口剪贴板与拖放只有平台级 HWND/XDND 语义；没有进程内跨窗口 payload。
  每个窗口的剪贴板与跨窗口业务共享必须由应用层显式定义。

平台当前证据与剩余手工项见 [PLATFORMS.md](PLATFORMS.md)、
[RELEASE_NOTES_v0.13.0.md](RELEASE_NOTES_v0.13.0.md) 和
[PLAN_0.13.0.md](PLAN_0.13.0.md)。

## 8. 发布状态复核

0.13.0 已于 2026-12-08 发布：12/12 crate、独立 consumer、docs.rs 与 GitHub
Release 均已验证。发布后发现 crates.io 包内 README 仍是打包前的 0.12.0 安装片段，
因此以 0.13.1 做纯元数据热修；0.13.1 不改变源码、API 或行为，已按 0.13 迁移的
应用可直接替换版本号。最新发布状态与证据见
[RELEASE_NOTES_v0.13.1.md](RELEASE_NOTES_v0.13.1.md) 和
[STATUS.md](STATUS.md)。
