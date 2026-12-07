# Y901 0.12 → 0.13 迁移说明

> 状态：随 0.13 开发持续更新（2026-12-07）
> 本文只记录**会要求应用改代码**的公开 API 变化，不把内部重构写成迁移项。

## 1. `UiTree::set_focus` 返回 `Result`

0.12 及以前：

```rust
if tree.set_focus(Some("editor".to_string())) {
    // 成功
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
        // 不可聚焦、已禁用、位于关闭的子树，或属于已关闭的浮层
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
| id 不存在 | `false` | `Err(FocusError::NotFound)` |
| 目标不可聚焦或已禁用 | `false` | `Err(FocusError::NotFocusable)` |
| 焦点进入关闭子树/关闭浮层 | `false` | `Err(FocusError::NotFocusable)` |
| 旧焦点或新目标调用 `ctx.veto_focus()` | `false` | `Err(FocusError::Vetoed)` |
| 被 Modal 作用域拒绝或焦点事务重入 | `false` | `Err(FocusError::Vetoed)` |

### 1.2 常见迁移

只关心成败：

```rust
tree.set_focus(Some("editor".to_string())).is_ok();
```

只关心是否被拒绝：

```rust
tree.set_focus(Some("editor".to_string())).is_err();
```

允许失败且确实不需要处理：

```rust
let _ = tree.set_focus(Some("editor".to_string()));
```

释放焦点：

```rust
let _ = tree.set_focus(None);
```

`set_focus(None)` 在旧焦点控件 veto 失焦时仍会返回
`Err(FocusError::Vetoed)`；没有当前焦点时直接返回 `Ok(())`。

### 1.3 无障碍与自动化

`y901-a11y::dispatch_action_request` 现在把焦点结果映射为：

- `Ok(())` → `Applied`；
- `NotFound` → `NodeGone`；
- `NotFocusable` / `Vetoed` → `Ignored`。

应用不要从文案或日志推断失败原因；使用 `FocusError`。

## 2. 旧 `Pending.dead` 文档项已失效

0.12 的 `FRAMEWORK_GUIDE.md` 仍保留“`Pending.dead` 是公开可变字段”的 TODO，但
0.13 复核时 `Pending` / `Broadcaster` 连接层已不在当前源码中；不存在这个公开字段，
也没有可直接写入的 `dead` 状态。相关 TODO 已改为历史说明。

如果未来重新引入连接广播层，必须直接采用：

- 字段私有；
- 只读 `is_dead()`；
- 测试专用构造入口；
- 不允许生产调用方直接改断连状态。

## 3. 图集增量 `AtlasDelta` 与 `Frame.atlas_size`

0.13 起字形图集增量统一由 `y901_render::AtlasDelta` 表达：

```rust
pub struct AtlasDelta {
    pub size: u32,
    pub reset: bool,
    pub updates: Vec<AtlasUpdate>,
}
```

生产端只允许调用一次：

```rust
let delta = AtlasDelta::commit(font);
```

后端消费端不得再调用 `FontEngine::take_dirty()`。`reset = true` 时
`updates` 为空；覆盖整张图集的单条矩形会被归一化为 `reset`。

`y901_runtime::gfx::Frame` 新增公开字段：

```rust
pub struct Frame {
    pub instances: Vec<GfxInstance>,
    pub atlas_size: u32,
    pub atlas_updates: Vec<AtlasUpdate>,
    pub atlas_reset: bool,
}
```

迁移方式：

- 用结构体字面量构造 `Frame` 的代码需要补 `atlas_size`；
- 不确定尺寸时填 `0`（后端回退到自身字体引擎尺寸）；
- 已知尺寸时必须与字体引擎一致，否则后端返回 `Err`；
- `GpuFrameMeta` 也新增 `atlas_size`，由 `GpuScene::finish` 填写。

布局规则与各后端路径见
[`design/glyph-atlas-contract.md`](design/glyph-atlas-contract.md)。

## 4. shaped `y_offset` 坐标方向修正

0.12 及以前，`ShapedGlyph.y` 直接保存字体 GPOS 的 `y_offset`（字体坐标 Y-up），
而 Soft / GPU / D3D11 都把它当作屏幕坐标 Y-down 使用。结果是需要上移的组合记号
反而下移。

0.13 起在 shaping 边界一次性翻转：

```rust
let y = -(pos.y_offset as f32 * scale);
```

应用侧迁移：

- 直接读取 `ShapedGlyph.y` 的代码现在拿到的是**屏幕坐标**（正 = 向下）；
- 自定义渲染器不要再对 `g.y` 额外取负；
- 依赖旧符号的自定义 shaping 包装层需要同步翻转。

`glyph_top` 与逐字形垂直补偿**没有改动**；本次只修正 shaped 偏移的坐标方向。

## 5. 从 `run_many` 迁移到 `run_session`

`run_many` 仍适用于启动时窗口集合固定的场景；需要运行期开窗、关窗、聚焦或
统一会话事件时，改用 `run_session`。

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

0.13 M2 会话 API：

```rust
use y901_runtime::session::SessionHandle;

runtime.run_session(
    vec![Options::default(), inspector_options],
    Box::new(|id, options, session: SessionHandle| {
        let host = Box::new(MyHost::new(id, session.clone()));
        let tree = build_window(id, options);
        (host, tree)
    }),
)?;
```

迁移要点：

- 工厂参数从 `usize` 索引改为稳定的 `WindowId`；窗口日志、路由和状态键都改用
  `WindowId`，不要再依赖工厂调用顺序。
- `SessionHandle` 可克隆并保存在 Host 或应用协调器中；后续用
  `open` / `close` / `focus` / `quit` 提交运行期请求。
- `open` 返回 id 只表示请求已入队；建窗成功或失败通过
  `SessionEvent::Opened` / `SessionEvent::OpenFailed` 观察。
- 关闭是可否决请求：目标窗口的 `Host::on_close_request` 返回 `false` 时不会
  关闭；`quit` 也不是强制终止。
- 在一个协调点 `drain_events()`；事件队列共享且有界，多个消费者会互相漏事件。
- `initial` 不能为空：空列表直接返回 `Ok(())`，且不会产生可继续开窗的句柄。
  需要初始无窗口的启动模型必须等后续 API。
- Web 的 `run_session` 明确返回 unsupported；需要多个独立画布时，不要把它
  当作一个多窗口会话。

## 6. 后续条目

0.13 完成前，本文还会补充：

- Win32 真窗口、X11 真 X 服务器验收与示例人工验收的平台差异；
- 新增产品组件的 feature/API 说明。

核心 `WindowId` / `SessionHandle` 契约已落盘；平台接线与示例验收完成前，
不会把尚未跑过的真窗口行为写成既成事实。
