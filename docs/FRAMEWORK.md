# Y901 框架总览

Y901 是一个**零 C/C++ 编译依赖**的纯 Rust 通用 GUI 框架，自带 Win32/D3D11、
X11/EGL-GLES3 与 Web/WebGL2 后端。终端是**可选扩展**，不是框架默认身份：默认 `y901`
依赖图中没有终端控件、VT 解析器、PTY 或进程启动 crate。

## 1. 十二个 crate

| crate | 职责 | 生产依赖 |
|---|---|---|
| `y901` | 单一入口：prelude、平台选择、`create_runtime()`；终端由 `terminal` feature 显式开启 | 内部通用 crate + 当前平台后端 |
| `y901-core` | 通用纯数据原语：区间集合、Unicode 显示宽度（`char_width`） | `unicode-width` |
| `y901-ui` | 框架：Widget / UiTree / 布局 / 事件 / Signal / 语义树 / revision | `y901-core`, `web-time` |
| `y901-widgets` | **通用**组件：Button / TextLabel / TextInput / TextArea / ScrollView / ListView / SplitView / Menu / Dialog / StyledText | `core`, `ui`, `web-time`, `png` |
| `y901-extras` | **可选子系统扩展**：当前包含 TerminalWidget + 终端 Grid / reflow / scrollback / VT / PTY | `core`, `ui`；宿主目标另加 `crossbeam-channel`, `portable-pty` |
| `y901-runtime` | 平台无关契约：`Host` / `PlatformRuntime` / `RawEvent` / `translate` / `RenderBackend` | `ui`, `web-time` |
| `y901-render` | 软件光栅化器（SoftBackend）、平台无关 GPU 场景录制与自研 TTF 字形引擎（图集 / mipmap LOD） | `ui`, `core`, `ttf-parser`, `unicode-bidi`, `unicode-script` |
| `y901-a11y` | 语义树 → AccessKit / Web ARIA 映射 | `ui`, `accesskit` |
| `y901-backend-win32` | 唯一接触 Win32 的 crate：窗口 / D3D11 / DirectWrite / IME / DPI | `core`, `ui`, `runtime`, `render`, `windows-sys` |
| `y901-backend-x11` | Linux X11 后端；可选运行期加载 EGL/GLES3，失败回退 CPU + MIT-SHM/PutImage | `ui`, `render`, `runtime`, `rustbus` |
| `y901-backend-web` | 浏览器后端（wasm32，多 canvas/runtime）；可选 WebGL2 实例化场景，失败回退 2D | `core`, `ui`, `render`, `runtime`, `wasm-bindgen` |
| `y901-shell` | 应用壳：`create_runtime()` + 剪贴板 / 密钥 / 截图 | `ui`, `render`, `widgets`, `runtime`, `png`, 平台后端 |

依赖方向严格单向：

```text
y901
├── y901-core -> y901-ui -> y901-render -> y901-widgets
├── y901-runtime -> y901-shell
├── y901-a11y (feature)
├── y901-backend-{win32,x11,web} (target-gated)
└── y901-extras (optional feature, default off)
```

关键约束：

- **终端依赖只在 `y901-extras` 分支上**。默认 `cargo tree -p y901 -e normal`
  不得出现 `y901-extras` / `portable-pty` / `crossbeam-channel`；
  显式 `--features terminal` 才允许。
- `y901-core` 不包含窗口、渲染、终端状态或 PTY；`Grid` / `Cell` / `CellStyle`
  等终端类型属于 `y901-extras`。纯 GUI 渲染只使用 `y901_core::char_width`。
- `y901-ui` 不依赖平台 crate；平台能力通过 `Host` / `PlatformRuntime` /
  `RenderCtx` / `TextMetrics` trait 注入。
- **`y901-backend-win32` 与 `y901-shell` 都直接依赖 `windows-sys`**（grep 可验证；
  前者用于窗口/渲染，后者用于剪贴板/截图等 OS 适配）。
- `y901-runtime` 单独存在是为了让平台契约不反向依赖具体后端。
- `y901` crate 自带的 `default_facade_is_not_a_terminal_framework` 结构测试和
  CI 依赖树守卫共同阻止终端关键词或未门控的 `y901-extras` / PTY 依赖回流。

更细的块级边界、内部子块、接口所有权与演进顺序见
[ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md)。依赖方向由
`scripts/check-architecture.ps1` 在门禁中检查。

## 2. 两个桥（UI 层）与一层平台契约

**UI 层两个 trait**（`y901-ui`）：

```rust
pub trait TextMetrics { fn measure_text(...); fn line_height(...); fn scale() -> f32; }

pub trait RenderCtx: TextMetrics {
    fn fill_rect(...); fn stroke_rect(...);
    fn draw_text(...);                     // 画一串文本
    fn draw_char(...);                     // 画单字符（默认实现用栈缓冲，零分配）
    // 以下都有默认实现；D3D11 后端覆盖为 GPU 图元（SDF / 渐变）
    fn fill_round_rect(&mut self, rect, color, radius);
    fn stroke_round_rect(&mut self, rect, color, width, radius);
    fn fill_gradient_rect(&mut self, rect, from, to, horizontal);
    fn fill_gradient_rect_dir(&mut self, rect, from, to, dir: (f32, f32));
    fn fill_gradient_round_rect(&mut self, rect, from, to, dir: (f32, f32), radius);
    fn push_clip(...); fn pop_clip(...);
    fn theme(&self) -> &Theme;
}
```

`y901-backend-win32::D3dBackend` 是生产实现；测试里用 `Recorder` 实现，
所以布局与绘制可以在无窗口环境断言。

**平台契约**（`y901-runtime`）：

```rust
pub trait Host {
    fn idle(&mut self, tree: &mut UiTree);
    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool;
    fn event(&mut self, tree: &mut UiTree, ev: &UiEvent) -> EventResult;   // 默认 Ignored
    fn attach_waker(&mut self, waker: Arc<dyn Waker>);                     // 默认空实现
    fn on_close_request(&mut self, tree: &mut UiTree) -> bool;             // 默认批准
    fn on_session_end(&mut self, tree: &mut UiTree, info: SessionEndInfo); // 默认空实现
    fn policy(&self) -> &Policy;
    fn ime_position(&self) -> Option<Pos>;
}

/// 跨线程唤醒器：后台线程（PTY/RPC）拿到数据时 `wake()`，
/// 打断主循环的阻塞等待（否则要等下一次输入）。
pub trait Waker: Send + Sync + 'static {
    fn wake(&self);
}

pub trait PlatformRuntime {
    fn run(host: Box<dyn Host>, build: Box<dyn FnOnce() -> UiTree>, options: Options);
}

pub trait RenderBackend {
    fn create(handle: PlatformWindowHandle, w: u32, h: u32) -> Result<Self, String>;
    fn rebuild(&mut self, w: u32, h: u32) -> Result<(), String>;
    fn resize(&mut self, w: u32, h: u32) -> Result<(), String>;
    fn present(&mut self, frame: &Frame) -> Result<(), String>;
    fn is_occluded(&self) -> bool;
    fn instance_count(&self) -> usize;
}
```

Windows 注销 / 关机的同步查询由 `Options::on_session_end_query` 安装守卫；
最终 `WM_ENDSESSION` 以 `RawEvent::SessionEnd` 进入运行时，调用
`Host::on_session_end` 后走不可否决的收尾路径。细节见
[`FRAMEWORK_GUIDE.md` §43](FRAMEWORK_GUIDE.md#43-会话结束与关闭否决)。

`RenderBackend` 是跨平台 v3 的第 1 步：绘制指令（`GfxInstance` / `AtlasUpdate`）与平台无关，
`RecordingBackend` 提供"只记录不渲染"的 mock，用于对拍。


## 3. 组件模型

```rust
pub trait Widget {
    fn id(&self) -> &str;
    fn role(&self) -> Role;
    fn is_open(&self) -> bool;         // 关闭的浮层不进索引
    fn focusable(&self) -> bool;
    fn is_disabled(&self) -> bool;
    fn clip(&self) -> Option<Rect>;    // 滚动容器声明视口
    fn cursor_at(&self, pos: Pos) -> Cursor;

    fn measure(&mut self, m: &dyn TextMetrics, c: Constraints, cache: &mut LayoutCache) -> Size;
    fn arrange(&mut self, rect: Rect, m: &dyn TextMetrics, cache: &mut LayoutCache);
    fn event(&mut self, ctx: &mut EventCtx, e: &UiEvent) -> EventResult;
    fn render(&mut self, ctx: &mut dyn RenderCtx);
    fn semantics(&self) -> Semantics;
    fn on_mount(&mut self, ctx: &mut MountCtx);
    fn on_unmount(&mut self);
}
```

## 4. 坐标系与裁剪

- `rect()` 是**父坐标系**（arrange 传入的绝对矩形）；
- 滚动容器把子节点排在**内容坐标系**（`y - offset`），用 `clip()` 声明视口；
- `hit_index` 用 `rect ∩ clip` 判定可见性 —— 看不见就点不到；
- 渲染时框架自动 `push_clip` / `pop_clip`，组件无需手写。

## 5. 事件：三阶段

```
命中 -> Capture(根→父) -> Target -> Bubble(父→根)
```

- **Capture 用于拦截，Bubble/Target 用于响应**；在 Capture 里做响应会导致执行两次。
- `ctx.set_pointer_capture(id)`：拖拽期间 Events 强制投递（SplitView、滚动条依赖它）；
- `ctx.veto_focus()`：焦点守卫；
- Modal 层吞噬外部点击，Focus 被限制在子树内。

## 6. 响应式：Signal

```rust
let title = Signal::new("hello".to_string());
let label = TextLabel::new("t", "hello").bind(title.clone());
// 之后只需：
title.set("world".to_string());
```

- `Signal` 不认识 `UiTree`：值变化只把订阅者 id 推进 `Invalidation` 队列；
- 组件在 `on_mount` 订阅、`on_unmount` 退订（`bind()` 后自动）；
- 框架在 `layout()` / `render()` 开头排空队列并标脏；
- 同帧内多次 set 去重为一次失效。

## 7. 动态挂载

```rust
tree.add_node("panel", Box::new(Button::new("ok", "OK")));
tree.insert_node("panel", 1, Box::new(TextLabel::new("x", "hi")));
tree.remove_node("ok");
```

- `add_node` / `insert_node` 会触发 `on_mount`、标记父节点布局失效；
- `remove_node` 递归 `on_unmount`，并清理落在被删子树里的焦点与指针捕获。

容器也可以像 `DockLayout` 运行期显隐那样直接改变 `children()`。每次真实
布局结束后，`UiTree` 会重新校验当前焦点是否仍在活动主树或打开浮层中，并且
仍满足 `focusable() && !disabled()`；失效目标立即收到 `Focus(false)` 并清空
框架焦点。暂时离开树、仍由容器持有的目标会按 `(id, generation)` 记一次待补
失焦，重新挂回后的下一次布局补发，避免阴影焦点环 / IME 组合态在隐藏面板里
残留。主树布局被整体跳过时，只要存在焦点或待补记录也会做同一检查。

## 8. 组件用法速览

```rust
// 滚动容器
let list = ScrollView::new("sv", Box::new(content)).flex_item(FlexItem::fill());

// 虚拟化列表（10k 行只排布可见的几行）
let list = ListView::new("files", 20.0)
    .items(names)
    .selected(Some(0))
    .on_row_selected(|i| println!("{i}"));

// 分栏
let panes = SplitView::horizontal("split", Box::new(left), Box::new(right))
    .ratio(0.3)
    .label("编辑分栏");

// 下拉菜单（Overlay 层）
let mut menu = Menu::new("menu").items(vec!["Open".into(), "Quit".into()]);
menu.open(); // 键盘 Down/Up 移动高亮，Enter 触发

// 对话框（Modal 层）
let mut dlg = Dialog::new("dlg", "Confirm")
    .push(Box::new(TextLabel::new("body", "Sure?")))
    .buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
dlg.open();

// 表单字段：标签 / 帮助文字 / 错误语义与输入控件组合
let email = FormField::new("form.email")
    .label("邮箱")
    .required(true)
    .help_text("用于接收登录通知")
    .error("格式不正确")
    .child(TextInput::new("form.email.input"));

// 表单控制器：应用读值，Form 负责聚合校验、错误汇总与首个无效字段聚焦
let mut form = Form::new()
    .field("form.email")
    .field("form.password");
let valid = form.validate_and_apply(tree, |v| {
    v.required("form.email", &email_value, "请输入邮箱");
    v.ensure("form.email", email_value.contains('@'), "邮箱格式不正确");
    v.min_chars("form.password", &password_value, 8, "密码至少需要 8 个字符");
});
if !valid {
    // 字段错误已经写回；首错可直接给状态栏
    let message = form.report().first_error().map(|e| e.message());
}
```

`Form` **不是 Widget**，不参与布局，也不读取任何具体输入控件。应用在提交路径里
先读取自己的值，再通过 `required` / `ensure` / `min_chars` / `max_chars` /
`error` 声明校验结果；控制器按 `.field(..)` 的注册顺序汇总错误，重复或空/仅空白
id 注册会被忽略，把文案与无效态写回对应 `FormField`，并聚焦首个可聚焦的无效字段。
这样密码原文、业务类型和自定义控件都不需要进入框架，组件之间也不需要互相认识。

**宿主约定**：Menu / Dialog 需要全屏宿主才有"点外部关闭/吞噬"的几何依据，
用 `Stack`（所有子节点同尺寸）把它们放在最外层。

## 9. 语义树与查询（网关已移除）

去 AI 阶段把 `y901-agent` / `y901-mcp` 从工作区物理删除：RPC、MCP、Token / 作用域 / 脱敏那一层不再存在。
保留在 `y901-ui` 内的是**语义树**本身——`Semantics`（label / value / state / actions / role）、
`query` 选择器、有效 revision 与语义面哈希。它们服务的是"外部工具/自动化读界面"，
默认 `exposed_to_ai = false`，组件必须显式 `.exposed(true)` 才会出现在语义输出里。
`UiTree::node_semantics(id)` 可读取真实节点（含浮层）的当前语义；自动化或调试工具
应先核对 `actions` 白名单，再通过 `dispatch_to` 投递，不应把任意动作名直接交给控件。

`Semantics` 的通用状态还包括 `required` / `invalid`。包装容器可以在构建语义快照时
通过 `Widget::decorate_child_semantics(child_id, semantics)` 修饰**直接子控件**，
或通过 `Widget::decorate_descendant_semantics(descendant_id, semantics)` 把同一份
名称、描述与校验状态投影到更深的真实控件上；后者可穿过 `Flex` 等普通容器。
快照会按“直接父级 → 近祖先 → 远祖先”的顺序应用钩子，子控件已经显式提供的
非空字段优先。`FormField` 是首个使用该机制的通用组件：字段名、必填、无效态与
帮助/错误文案会同时出现在 `UiTree::snapshot()` 与 RPC `snapshot_json()` 的
第一个可聚焦后代节点上。

弹层关系也是一等语义：`Semantics::has_popup(PopupKind)` 描述默认激活会打开
`menu` / `listbox` / `tree` / `grid` / `dialog` 中的哪一类，
`Semantics::controls(id)` 声明被本节点控制的节点。ARIA 出口映射为
`aria-haspopup` / `aria-controls`，AccessKit 出口映射为 `hasPopup` /
`controls`；两边都只保留同一棵已暴露语义树里真实存在的目标，悬空引用会被
过滤。`DatePicker` 使用 `PopupKind::Grid`：展开时控制日历根，收起时目标不在
快照里，因此不会留下失效引用。`ComboBox` 使用 `PopupKind::Listbox`，
`MenuBar` 的虚拟 menuitem 使用 `PopupKind::Menu`；二者同样只在弹层真实存在时
声明 `controls`。`ContextMenu` 在菜单项非空时固定暴露
`has_popup=Menu`，并复用 `Menu::watch_open` 跟踪真实打开态：菜单挂载时
声明 `controls`，提交或 `Esc` 关闭后由 `Menu` 析构回写并立即清除。

`a11y_virtual_children` 合成的节点同样进入快照。`DockLayout` 用它为每条可见
分隔条导出 `splitter` 节点，携带 `orientation`、当前值、允许范围、16px 步长
以及 `click` / `step` / `set_value` 动作；虚拟节点本身不声明 `focus`，默认
激活把焦点请求回 Dock，Dock 的 `active_descendant` 指向当前活动分隔条。
隐藏侧后对应节点离开快照，`UiTree::a11y_virtual_parent` 同步返回 `None`。
Web 焦点代理把活动分隔条读成
`当前分隔条：<名称>；垂直/水平；当前值：<像素>`，Chrome AX 的
`aria-activedescendant` 同步指向同一个 `separator` 节点。

`SplitView` 自身也是可聚焦的 `splitter`：左右分栏报 `vertical`，上下分栏报
`horizontal`，比例为 0..1、步长 0.02，并声明 `click` / `step` / `set_ratio`。
默认激活只把焦点移到分隔条；`step` 的 `delta=±1` 换算一次 2% 调整，
`set_ratio` 与拖拽/方向键共用最小尺寸夹紧。非法参数不会改变比例，也不会触发
重排。Web 专用页 `a11y-split.html` 会核对 Chrome AX 方向、镜像焦点和
`aria-valuenow`/`aria-valuetext`；焦点代理应播报
`分隔条；垂直；当前值：0.28` 之类的摘要。

`Slider` 导出水平 `slider`：范围固定 0..1，`value_step` 与 `.step()` 同源，
并声明 `click` / `set_value` / `step(delta)`。默认激活只把焦点移到滑杆；
有限越界 `set_value` 仍钳到 0..1，NaN/Inf、错误类型和非法 `step` 参数返回
`Ignored`，不改变值。专用页 `a11y-slider.html` 验证 Chrome AX 的 slider
角色/水平方向，以及 `0.40 → 0.45` 后 DOM 数值和代理描述同步。

`Checkbox` / `Switch` / `RadioGroup` 的无障碍激活与鼠标路径一致：`click` /
`toggle` / 虚拟项 `select` 成功后请求焦点，避免读屏器操作后焦点仍停在旧控件。
复选框与开关导出 `checked`，焦点代理按角色播报 `已勾选` 或 `已打开`。
单选组导出 `radiogroup` 与虚拟 `radio` 子项，选中项同时成为组的
`active_descendant`；焦点代理据此播报 `当前单选按钮：<选项>`。专用页
`a11y-toggles.html` 同时核对 DOM `aria-checked`、Chrome AX checked 与代理文本。

复合容器沿用同一归焦契约：Tabs 页签、ListView 行、TreeView 项、Table
行/单元格/可排序列头、Accordion 头部与 DatePicker 展开/收起都会请求父控件
焦点；Slider / SplitView / NumberInput 的 `step` / `set_value`、ComboBox
的 `collapse` 与 Dock 虚拟分隔条步进/设值同样归焦。Accordion 即使目标展开态
不变也会移动活动节；Web 焦点代理读取活动 button 的 `aria-expanded`，追加
播报 `已展开` / `已折叠`。

**敏感数据契约**：`Semantics::label` 是稳定的字段名称/静态元数据，**不得拼接
用户输入**；密码、令牌等动态载荷放在 `value` / `description`，并由业务层先脱敏。
`sensitive` 负责对读屏/诊断输出中的动态值打码，但不会隐藏 `label`，否则读屏器
会失去“这是什么字段”的信息。调试工具、action trace 与快照都按该契约消费语义树。

**调试 action 参数**：外部工具按 `ActionSpec` 派发动作时，参数在执行前严格校验。
无参动作只接受 `null` 或空对象；带参动作必须**恰好**包含声明的参数名，额外字段、
缺参或类型不匹配都会整次拒绝，不产生任何命令或副作用。校验完成后只把规范化后的
声明参数交给控件，避免调试入口绕过业务层参数契约。

## 10. 测试

```
cargo test --workspace          # 工作区测试（测试数量以 scripts/test-count.ps1 为准）
cargo build --workspace         # 零警告
cargo clippy --workspace --all-targets   # 警告必须为 0（建议直接用 scripts/gate.ps1） 零警告
scripts/test-count.ps1          # 唯一可信的计数方式（把输出写文件再解析）
scripts/linux-verify.sh         # Linux 交付前验收：x11 check/golden/real_window + 字体敏感用例
scripts/test-doc-numbers-check.ps1  # 变异测试：证明 doc 数字检查器真的会抓漂移（gate 已接入）
powershell -File scripts/gate.ps1 -WebSmoke  # Windows 门禁 + 严格 Web smoke + 模板生命周期 smoke
powershell -File scripts/web-template-smoke.ps1  # 单独验证模板 wasm 的 create/dispose 生命周期
```

`gate.ps1` 只在 Windows 宿主上跑；`#[cfg(unix)]` 代码与 X11 运行时只能靠
`scripts/linux-verify.sh`（或 CI 的 `xvfb-run`）覆盖，两者的证据都要附在发布记录里。
`-WebSmoke` 会严格要求 `web-smoke.ps1` 末行 `WEB SMOKE: PASS`，并追加
`web-template-smoke.ps1` 的 `[template-smoke] PASS`；任一失败整次门禁失败，不允许
用 `-AllowSkip` 把浏览器缺失当成通过。
Windows 0.14 干净候选树测试快照（2026-12-12）为
2797 项通过、101 项忽略（271 个测试目标）；`--include-ignored` 实测
`include_ignored=2898`。`numbers.txt` 绑定 `HEAD=8f064ce` / `WORKTREE_DIRTY=0`。
inventory 为 233 binaries / 2888 tests。<!-- counts-exempt -->
Linux 0.14 干净候选树测试快照（2026-12-12，`HEAD=7bc7b73`，`WORKTREE_DIRTY=0`；
Xvfb + llvmpipe 直接全量 workspace 测试）为 2715 项通过、48 项忽略<!-- counts-exempt -->
（271 个测试目标）；`real_window` 76 passed / 2 ignored。2026-12-11 已跑
`scripts/linux-verify.sh` **16/16 步 `EXIT_0` / `LINUX VERIFY: OK`**，
`SKIP_COUNT=0`。<!-- counts-exempt -->
Linux 2026-12-08 发布候选干净树证据（HEAD=cf800c0，WORKTREE_DIRTY=0）为 2230 项通过、44 项忽略<!-- counts-exempt -->
（269 个测试目标，15/15 步 `EXIT_0`、`SKIP_COUNT=0`，见 `docs/evidence/linux-numbers.txt` 与<!-- counts-exempt -->
`docs/evidence/cross-platform/linux-verify-2026-12-08.log`）；M3 干净树 894507f 的
2204/44/269 是历史快照。
M4 参考应用另在 Linux Xvfb 上启动三个真实 X11 窗口，并通过 Workbench Web smoke 与完整
`web-smoke.ps1`（末行 `WEB SMOKE: PASS`）；证据见
`docs/evidence/cross-platform/workbench-linux-xvfb-2026-12-08.log`、
`workbench-web-smoke-2026-12-08.log` 与 `web-smoke-2026-12-08.log`。

绝大多数测试无需窗口/GPU：布局、事件路由、裁剪命中、语义树、`query` 选择器、
图集打包、revision 语义面哈希都能在 CI 里跑。

设备重建相关的真机回归包括 `rebuild_reuploads_atlas`（图集重传）与
`device_rebuild_image_tests` 的两条用例（同一 `TextureId` 的图片像素、共享纹理
引用计数/CPU 阴影）。无显卡权限时它们统一打印 `SKIP[GPU]:`（字体等环境条件用
`SKIP[ENV]:`）并写入
Windows marker `%TEMP%\y901-test-skips.txt`；X11 用例写入 `target/skip-count.txt`。
完整 `--include-ignored` 轮必须 `SKIP=0`；Linux 验收默认也要求两者行数为 0，
只有本地排查可显式 `ALLOW_TEST_SKIP=1`。

## 11. GPU 场景与三平台渲染路径

`y901-render::GpuScene` / `GpuCanvas` 是平台无关的 GPU 录制层：`UiTree::render`
把绘制调用变成 96 字节实例，按字形图集与图片纹理切批；D3D11、X11 GLES3 与
Web WebGL2 共用同一套实例布局与 GLSL 语义。文本度量与字形光栅化仍由
`SoftBackend` 持有的 `FontEngine` 完成，结果写入共享图集纹理；因此 GPU 化的
是几何、渐变、纹理采样、混合与上屏，**不是字体解析或字形覆盖度生成**。

| 平台 | 主路径 | 回退 |
|---|---|---|
| Windows | D3D11 实例化场景 | `Y901_FORCE_SOFT` / 设备失败 → SoftBackend + GDI |
| Linux/X11 | 运行期 `dlopen` EGL/GLES3 实例化场景 | 无 EGL/驱动失败/WSL D3D12 防护 → SoftBackend + MIT-SHM/PutImage |
| Web | 可选 `webgl` feature：WebGL2 实例化场景 | 初始化失败 → Canvas2D dirty-rect `putImageData` |

X11 的首帧惰性创建 EGL surface，纯 CPU 测试不会碰图形驱动；尺寸变化会重建
window surface，GPU 提交失败时同一帧丢弃 GPU 状态并整窗 CPU 回退。WSLg 的
Mesa D3D12 驱动在退出阶段可能崩溃，默认回退 CPU；显式设置
`Y901_ALLOW_WSL_D3D12=1` 才允许启用，推荐用 llvmpipe 验收。窗口销毁后必须
释放线程 current 资源（优先 `eglReleaseThread`，否则 `eglMakeCurrent(NO_*)`），
每次提交前重新绑定本窗口 context/surface；否则同线程连续建窗会泄漏并最终
`EGL_BAD_ALLOC`。

Web 的 WebGL2 路径在上下文丢失后不能把同一 canvas 改绑 2D，因此恢复时在
原 WebGL2 上下文上重建 program/VAO/buffer/texture，置 `pending_redraw`，
并重传全部图片纹理；恢复后的下一帧重新进入实例化场景。图片/图集上传的瞬态
失败只跳过当帧并请求下一帧全量重传，不会永久禁用场景。`Y901_RENDER_STATS`
与开发者探针分别暴露 D3D11 `gpu_execute` 的真实 timestamp/disjoint 查询结果
（统计开启时同步轮询；默认路径不提交查询）、其余 CPU/GPU 阶段、实例/批次/
图集上传字节和当前渲染器状态；`compositor` 仍按“无完成回执”报告不可测。

## 12. Overlay（浮层）机制

任何控件都可以把自己挂到**屏幕最上层**，不受父级 `push_clip` 裁切：

```rust
// 挂载（anchor = 触发控件的屏幕矩形）
tree.open_popup(Box::new(my_menu), trigger_rect);

// 查询 / 关闭
tree.popup_rect("my_menu");   // 布局后的屏幕矩形（绘制与命中同源）
tree.close_popup("my_menu");
tree.close_all_popups();
tree.has_popup();
```

不变量：

1. **裁切只到视口**：浮层在所有层之后绘制，clip 只压视口；
2. **摆放不越界**：用 `place_popup(anchor, size, viewport)`，
   下方放不下向上翻转、右侧放不下向左平移；
3. **事件最高优先级**：命中浮层 → 直接派给它；`MouseDown` 在外部 → 关闭全部浮层并消耗；
4. **关闭必标脏**：`close_popup` / `close_all_popups` 会把浮层原位置加进脏区；
5. **焦点进入可操作内容**：打开后若浮层里有可聚焦控件，焦点交给第一个；
   键盘 / 文本 / 动作事件路由到该控件，关闭时还给触发前的焦点。

### 12.1 在事件里弹出（推荐）

组件拿不到 `UiTree`，所以框架提供**请求队列**：事件里提交工厂，
分发结束后由 `finish_dispatch` 统一构造 + 挂载。

```rust
impl Widget for FileTable {
    fn event(&mut self, ctx: &mut EventCtx, e: &UiEvent) -> EventResult {
        if let UiEvent::MouseDown { pos, .. } = e {
            if self.hit_more_button(*pos) {
                let rows = self.rows.clone();
                ctx.request_popup(
                    Box::new(move || Box::new(MoreMenu::new("more", rows))),
                    self.more_button_rect(),
                );
                return EventResult::Handled;
            }
        }
        EventResult::Ignored
    }
}
```

- `ctx.request_popup(factory, anchor)`——普通浮层（点外部自动关）；
- `ctx.request_modal_popup(factory, anchor)`——模态（叠黑遮罩、底层不接收事件、
  点外部**不**关闭）；
- 工厂只调一次；弹出失败（id 重复）时工厂不会被调用？——**会被调用**，
  但 `open_popup` 返回 `false` 并丢弃构造出的 widget；调用方无需关心。

### 12.2 唯一机制的架构决定

> **所有浮层（Popup / Dialog / Menu）统一走 `request_popup` / `request_modal_popup`。**
> `Layer` 枚举与 `deferred` 回放已彻底删除。

| 能力 | 现在的唯一机制 |
|---|---|
| 挂载 | `tree.open_popup` / `open_modal_popup`，或组件在事件里 `ctx.request_popup` |
| 裁切 | 只到视口（天然不受父级影响） |
| 点外部关闭 | 非模态自动；模态只吃事件不关闭 |
| 内容自关 | 浮层内容 `is_open() == false` → 浮层层自动撞掉 |
| 命中/绘制一致 | 同一个 `rect`（`place_popup` 结果） |
| 语义树 | 已合并进 `snapshot()` |
| 焦点作用域 | 打开时有可聚焦内容即取得焦点；模态时 Tab 只在浮层内循环；关闭后恢复原焦点 |

`Layer` 与 `deferred` 回放已删除：绘制顺序就是**树序**（父先子后、兄弟按序），
“画在所有东西之上”由 `UiTree::popups`（树外、最后画）提供。

### 12.3 浮层焦点契约（已实现）

所有浮层打开后都会把焦点交给内部第一个可聚焦控件（没有可聚焦内容则保持原焦点）。
这是键盘可达性的硬前提：`UiTree` 的键盘路由只认焦点节点，焦点不进去，菜单与下拉框
就永远收不到 `↑/↓/Enter`。关闭时统一通过 `Popup::prev_focus` 还给触发控件。

**非模态**浮层同样取得焦点，但**不限制 Tab**；只有模态浮层才把 Tab 循环锁在内部。
“取得焦点”与“限制焦点”是两件事，不能混成一个条件。

`open_modal_popup` / `request_modal_popup` 打开后：

| 事件 | 行为 |
|---|---|
| `Tab` / `Shift+Tab` | **只在浮层内的可聚焦控件之间循环**（`focus_next_in_modal`），绝不逃回底层 |
| `Escape` | 关闭全部浮层并恢复焦点 |
| 其它键盘 / 文本 | 仅当焦点属于浮层时派发；否则丢弃 |
| 鼠标 | 命中浮层 → 派给它；点外部 → 吃掉事件，不关闭 |
| 关闭后 | 焦点还给弹出前的控件（`Popup::prev_focus`） |

实现要点：`set_focus` 对浮层内的 id 走独立路径（它们不在树里，
没有 `find_path`），且不受 `modal_root` 限制。

`Dialog` 自己是焦点停靠点：只含文本/按钮的对话框打开后也能直接接收键盘。
按钮条以 `dlg#buttonN` 虚拟 `button` 子节点进入语义树，当前按钮通过
`active_descendant` 标记；`←/→` 循环选择，`Enter`/Space 提交当前按钮，
`Escape` 关闭但**不误发按钮命令**。`Semantics::modal` 的 `Some(true)` 会同步到
ARIA `aria-modal` 与 AccessKit 的 modal 状态；没有可恢复目标时关闭浮层会显式
清空焦点，避免留下悬空 id。

### 12.4 层与模态彻底解耦（已完成）

- **`Layer` 枚举、`Widget::layer()`、`layer_present`、`deferred` 回放全部删除**；
- 模态作用域由 `Widget::is_modal()` 宣言（`Dialog` 返回 `self.open`）；
- 绘制顺序 = **树序**；“画在所有东西之上”交给 `UiTree::popups`（树外、最后画）。

这是一次语义分离：之前“画在哪层”顺带决定了“是否阻塞底层”，
导致想要“画在上层但不阻塞”（Tooltip、右键菜单）无法表达。

### 12.5 迁移后的心智模型

| 你想要 | 用什么 |
|---|---|
| 一个普通面板/列表 | 直接当子节点（树内） |
| 一个点外部就关的菜单/Tooltip | `ctx.request_popup(...)` |
| 一个阻塞底层的对话框 | `ctx.request_modal_popup(...)`（`Dialog` 记得 `set_scrim(false)`） |
| “画在最上层但不阻塞” | 非模态 popup |

### 12.6 原生弹层表面（Win32 / X11 实验性）

默认行为不变：所有浮层仍绘制在主窗口内，超出视口的浮层会被夹到边界内。
桌面端应用可以显式开启“越界时使用独立顶层窗口”：

```rust
let options = Options::sized(520, 320).native_popups(true);
```

首切片的边界：

- 只有**最上层、非模态、自然位置与视口夹取结果不同**的浮层会走原生表面；
- 每个主窗口最多一个原生表面，其余浮层继续走窗口内 Overlay；
- 控件、焦点、命中和语义仍归属同一个 `UiTree`，不创建第二棵树；
- Win32 原生窗口是 owner-owned、无边框、`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，
  不抢主窗口焦点，也不暴露第二个无障碍窗口；
- X11 原生窗口是独立连接上的 `override-redirect` 顶层窗口，使用自己的 GC 与
  `SoftBackend`；位置经 `TranslateCoordinates` 换算，鼠标事件回灌同一棵树；
- X11 弹层打开后在自己的连接上调用 `GrabPointer`，按 `ButtonPress` /
  `ButtonRelease` / `PointerMotion` 抓取指针；因此弹层外的点击和拖动也会换算回
  主窗口客户区。抓取冲突（如 `AlreadyGrabbed`）不隐藏弹层，而是按 **100ms 起、
  每次翻倍、封顶 2s** 退避重试；外部抓取释放后自动恢复并重置退避。销毁时先
  `UngrabPointer` 再释放窗口；
- X11 弹层同时调用 `GrabKeyboard`，按 `KeyPress` / `KeyRelease` 抓取键盘；
  按键的 keycode / state 交回主窗口，复用同一套 keymap、IME 过滤与重复键判定，
  不创建第二套键盘焦点。弹层中的 Esc 只作为普通按键交给控件，不触发主窗口的
  borderless fullscreen 退出。键盘与指针各自独立退避、独立释放；
- 鼠标事件从表面局部坐标换算回主窗口客户区坐标，再回灌同一棵树；
- Win32 原生表面复用窗口内浮层的“围绕中心缩放 + 淡入”开启动画；X11 首切片
  按当前帧直接绘制，不承诺跨表面动画与 Win32 完全一致；
- 主窗口失焦时只关闭原生浮层；窗口移动、缩放和 DPI 变化后每帧重新跟位；
- 表面创建或绘制失败时自动回退窗口内 Overlay，不终止应用；
- X11 已实现指针与键盘 grab，但仍无独立键盘焦点与独立无障碍窗口；焦点、IME
  上下文与语义树继续留在主窗口。Web 尚未实现原生表面，开启选项也继续走窗口内
  Overlay。

## 13. RichText（富文本）接口

框架只提供“数据 + 排版”，不提供业务语义（不知道什么叫“流式追加”）：

```rust
pub struct RichText;                     // 组件（Widget）
pub enum Block { Paragraph(Vec<Span>), Code { lang: String, lines: Vec<String> } }
pub struct Span { text: String, style: InlineStyle }
pub struct InlineStyle { bold, italic, color: Option<Color> }

impl RichText {
    pub fn update(&mut self, blocks: Vec<Block>);   // 核心 API
    pub fn blocks(&self) -> &[Block];
    pub fn content_height(&self) -> f32;            // 最近一次 measure 的结果
    pub fn block_rect(&self, i: usize) -> Option<Rect>;      // 屏幕矩形
    pub fn last_block_rect(&self) -> Option<Rect>;           // 配合 invalidate_rect 做局部标脏
}
```

流式追加由**调用方**完成：改最后一个 `Block` 的文本 → `update(blocks)` →
`last_block_rect()` → `tree.invalidate_rect(rect)`。框架负责重排与只重绘那一块。

## 14. 通用化边界：什么进框架，什么不进

判据标准只有一条：**它是机制，还是某个业务的策略？**

| 能力 | 归属 | 理由 |
|---|---|---|
| 布局（Flex/Stack）、事件路由、焦点、能力集 | `y901-ui` | 任何 GUI 都需要 |
| 滚动、按钮、文本输入、列表、菜单、对话框 | `y901-widgets` | 通用控件，不依赖子系统 |
| 终端（Grid + VT 序列 + PTY） | **`y901-extras`**（可选 feature） | 依赖进程/伪终端，是扩展策略，默认不进通用依赖图 |
| 文件拖放事件 `UiEvent::FileDrop` | `y901-ui` | OS 级能力，不属于任何业务 |
| Markdown 解析 | 应用层 | 语法是业务 |
| 流式追加文本 | 应用层 | 框架只需 `StyledText::update(Vec<Block>)` |

### 14.1 响应式更新：三种途径，一个结果

| 你在哪里 | 用什么 | 脏区 |
|---|---|---|
| 组件的 `event()` | `ctx.request_redraw()` / `ctx.request_relayout()` | 自动（命中节点矩形） |
| 非事件途径（后台/定时器/回调） | `tree.use_state(id, v)` → `state.set(v)` | 自动（订阅者所在节点） |
| 跨线程 | `InvalidationHandle::invalidate(id)` | 自动下一帧 |

三条路最后都汇到 `drain_invalidation()`：它只把**相关节点的矩形**加进脏区，
拿不到矩形才退化整窗。（早期实现无条件 `dirty = full()`，把响应式变成了整窗重绘。）

## 15. ListView：通用虚拟列表（无数据）

早期的 `ListView` 存 `RowData { cells, icon }`——那是"文件表格"一个业务的形状。
聊天气泡、图片流、日志行都装不进去。

现在它只管三件事：**总行数、当前偏移、可见区裁剪**；行长什么样由回调决定。

```rust
let list = ListView::new("chat", 24.0)
    .len(messages.len())
    .stick_to_bottom(true)
    .painter(move |i, rect, ctx| {
        // 自己画：气泡、头像、图片…都行
        ctx.draw_text(Pos::new(rect.x + 8.0, rect.y + 4.0), &messages[i].text, &style);
    });
```

可运行示例：`cargo run -p y901-shell --example list_view`（512 行、实时搜索过滤、
多选与状态栏；过滤后调用 `tree.request_layout()` 重算几何）。

| API | 作用 |
|---|---|
| `len(n)` / `set_len(n)` | 总行数（\`set_len\` 返回是否变化） |
| `painter(f)` / `set_painter(f)` | 行绘制回调 `FnMut(usize, Rect, &mut dyn RenderCtx)` |
| `row_labeler(f)` | 行无障碍名称回调 `Fn(usize) -> String` |
| `set_visible_rows(rows)` / `set_row_visible(i, on)` / `show_all_rows()` | 程序化行过滤（传入数据下标；越界或重复整次拒绝） |
| `visible_len()` / `row_visible(i)` / `row_filter_active()` | 可见行数 / 单行是否可见 / 是否启用过滤 |
| `visible_indices()` | 当前可见数据下标，按显示顺序排列 |
| `data_index_at(display)` / `display_index_of(data)` | 显示位置与数据下标双向换算 |
| `visible_range()` | 当前可见的**显示区间**（过滤后用 `data_index_at` 换算） |
| `row_rect(i)` / `invalidate_row(i)` | 单行屏幕矩形（已裁到可见区） |
| `stick_to_bottom` / `scroll_to_end` / `is_at_bottom` | 粘底（日志/聊天） |
| `scroll_to_row(i)` | 滚到指定行 |
| `from_strings(id, items)` | 便利构造：纯文本行（数据被捕获在回调里，**不进**字段） |
| `row_at(pos)` | 屏幕坐标命中的行下标（已考虚滚动） |
| `set_row_height_provider(f)` | 动态行高（聊天气泡/折叠行）；不设则用固定值 |
| `row_height_at(i)` | 某行高度（至少 1px） |
| `clear_row_height_provider()` | 回到固定行高 |
| `multi_select(true)` / `set_multi_select()` | 开启/关闭多选；关闭时集合收缩到活动行 |
| `select_many(rows)` / `selected_indices()` | 替换完整集合 / 读取集合（越界整次拒绝） |
| `is_selected(i)` / `selection_len()` / `anchor_index()` | 查询选中、数量与 Shift 锚点 |
| `select(Some(i))` / `clear_selection()` | 单选入口 / 清空活动行与集合 |
| `on_selection_changed(f)` | `(活动行, 完整集合)` 变化回调 |

动态行高的实现：内部维护显示顺序 `order[display] = 数据下标` 与
`prefix[display] = 前 display 个可见行高度和`，
`row_rect`/`row_at`/`visible_range`/`scroll_to_row` 全部走二分查找
（O(log n)）。提供者变更（`set_row_height_provider`）会作废前缀和，
下一次 `measure`/`arrange` 重算。

行**不再是子节点**：`children()` 为空，命中/标脏用 `row_rect`。可见行会作为
虚拟列表项进入无障碍树（带 `posinset`、`setsize` 与真实 `selected` 状态）；
容器语义报 `rows/visible_rows/filtered/offset/first_visible/selected/selected_count/multi_select`，
活动行滚出可见区时不会留下悬空的 `active_descendant`。

行过滤只改变显示顺序，不改调用方数据：`painter`、`row_labeler`、`row_height_provider`
仍接收**数据下标**；`visible_range()` 返回显示位置，循环绘制时用
`data_index_at(display)` 换算。选中集合始终保存数据下标，过滤隐藏的行会自动
从集合、活动行、锚点与悬停状态中移除。`set_len()` 表示数据被替换，会清除旧
过滤掩码；需要继续过滤时在设置新长度后重新调用 `set_visible_rows()`。

多选手势与 Table 保持一致：

| 手势 | 行为 |
|---|---|
| 单击 | 替换为单行选择 |
| `Ctrl+单击` | 切换单行 |
| `Shift+单击` | 选择锚点到目标的连续范围 |
| `Ctrl+Shift+单击` | 把范围并进现有集合 |
| `Space` | 切换当前活动行 |
| `Ctrl+A` | 全选 |
| `Shift+↑/↓/Home/End/PageUp/PageDown` | 扩展范围 |

`selected_index()` 仍表示**活动行**，多选模式下它可以不在集合里：Ctrl+单击
取消选择后焦点仍留在该行。现有 `on_row_selected` 继续只报活动行；需要完整
集合时用 `on_selection_changed`。`select()` 始终是单选语义。

## 已修复：`cell_span` 的格数已统一（曾有 5 处 `.max(1)` 违反契约）

- **格数的唯一来源**：`y901_core::char_width`
  （日志：0 → 组合符 0 格，窄 → 1，宽/全角 → 2；控制字符由 `unwrap_or(1)` 补底为 1）。
- **两后端的 `cell_span` 本就同源**（均直接调 `y901_core::char_width`）：
  - soft：`crates/y901-render/src/font_engine/engine.rs:121`
  - D3D：`crates/y901-backend-win32/src/backend/font.rs:1026`
- **曾存在的问题（已修）**：6 个**消费点**里有 **5 个**对结果做了 `.max(1)`二次加工 ——
  这使组合字符 / 零宽字符被当成 1 格，与 `width_of_char` 的 "0 格"直接冲突：
  | 位置 | 函数 | 处理 |
  |---|---|---|
  | `soft.rs` measure_text | 度量 | 已删 `.max(1)` |
  | `soft.rs` draw_text | 绘制推进 | 已删 |
  | `soft.rs` draw_text_sized | 绘制推进 | 已删 |
  | `backend/mod.rs` draw_text | 绘制推进 | 已删 |
  | `backend/mod.rs` push_glyph | 绘制推进 | 已删 |
  | **`backend/mod.rs` measure_text** | 度量 | **本来就没有**（反而是对的） |
- **现在**：6 个消费点**全部直接用 `cell_span(ch)`**，无二次加工 → **两后端对同一文本的度量完全一致**。
- **`span = 0` 的行为**：**仍绘制字形，但推进 0** —— 组合字符（U+0301）必须叠在前一个字上。
- **测试守护**：
  - `y901-core`：`text::tests`（5 条 `char_width`：ASCII/wide/combining/zero-width/control）；
  - `y901-extras`：`grid::width_of_char_tests`（5 条终端格宽契约，与通用 `char_width` 同源）；
  - `y901-render`：`tests/cell_span_semantics.rs`（4 条，含 **组合字符不增宽** 与 **零宽字符宽度 = 0**）。
- **影响**：`hash-gate` **未变**（`0xDBB308DD1657EF9C`）—— 场景文本不含组合/零宽/控制字符，
  而常规字符的 `.max(1)` 本就是无效操作。

## 已支持：`TextStyle.size` 的 per-text 字号（soft 与 D3D 两后端均已实现）

- **已完成**：`TextStyle.size(px)` / `TextLabel::size(px)` / `InlineStyle::size(px)`
  会同时影响布局和字形。`measure_text`、`line_height` 与 `draw_text` 都读取
  `style.size`；默认 `None` 仍走原来的 cell 路径，像素基线不变。
- **soft**：`style.size = Some(px)` 时走 `draw_text_sized`，按 `px * map_scale()`
  调 `glyph_at_size(ch, px)` 重新光栅化并 1:1 绘制。
- **D3D**：`backend/mod.rs::draw_text` 在同一条件下走对应的 `draw_text_sized`，
  `TextEngine` 图集缓存 key 已包含字号；两个后端不再存在“布局用 13px、字形用 16px”
  的分裂。
- **图集细节**：`MyFontEngine::glyph_at_size` 对非基准字号**不生成 mip**
  （mip 的级尺寸按基准字号算，不适用于其他字号），避免双重缩放。

### 为何选方案①（引擎内多字号）而不是方案②（后端多引擎）

- **方案②被否决的硬事实**：
  两个后端只持有 `text: Box<dyn FontEngine>`（`soft.rs:75`）——
  **拿不到具体的 `MyFontEngine`，也拿不到字体字节 `data: Vec<u8>`**。
  要支持“每字号一个引擎”就得：改后端构造契约（传字体字节）+ 后端加字节字段 +
  把 trait 对象改成同时持有具体类型 + 两个后端各复制一套管理 + 改 supersample/x11 调用点。
- **方案①的前提全部已就位**：`data: Vec<u8>` 就在引擎里、
  `rasterize_glyph_phased(data, ch, size, phase)` 本就接受字号、图集缓存 key 是元组（加一个维度即可）、
  驱逐/占用率/清空都在引擎内。
  **后端只需多调一个 `glyph_at_size(ch, px)`。**
- **已实现**：`cache` key `(char, phase)` → `(char, phase, px)`；`px_key()` = 引擎基准字号取整；
  新增 `MyFontEngine::glyph_at_size(ch, px)`；`FontEngine` trait 加默认实现（委托 `glyph`，
  所以默认字号路径**逐像素不变**）。
  `glyph_at_size` 对非基准字号**不生成 mip**（mip 的级尺寸按基准字号算，不适用于其他字号）。

#### 技术债：`push_glyph_sized` 的 `#[allow(clippy::too_many_arguments)]`

- `backend/mod.rs` 的 `push_glyph_sized` 有 **9 个参数**（`x, y, span, ch, color, bold, px, ascent, cell_w`），
  因此加了 `#[allow(clippy::too_many_arguments)]`。
- **这是风格 lint，不是正确性问题**：不影响编译、不影响行为、不影响 hash 基准。
- **为何不拆**：拆成 `GlyphRenderContext { px, ascent, cell_w, span, bold }` 会动到
  调用点与旧路径的对比可读性；且该方法只有一个调用点（`draw_text_sized`）。
- **后续建议**：若之后还要加参数（如 letter_spacing / 9 号以上），再打包为 struct。
  **当前不阻塞功能，记录为技术债。**

### DPI × scale：布局层统一缩放（已封板）

- **当前状态（已完成）**：
  - **基准字号**：`FontConfig.size × dpi_scale`（`window.rs` 用 `GetDpiForWindow(hwnd)/96.0`）。
  - **per-text 字号**：`Some(px)` 路径在两个后端同源乘 `self.dpi_scale`
    （`measure_text` / `line_height` / `draw_text_sized` 各 3 处）。
  - **`None` 路径不乘**：`self.cell` 已是 `FontConfig.size × dpi_scale` 的物理像素，再乘就是双重缩放。
  - `px_final = px × dpi_scale × map_scale()`：**两个 scale 来源不同**（设备 DPI vs 变换栈），不重复。
  - `TextMetrics::scale()` 已修正为返回**窗口级** DPI（字段注入）。
    **实测：`GetDpiForSystem()`=96 而窗口 DPI=120** —— PMv2 进程下不能用系统 DPI。
- **DPI 缩放契约（已封板，改动前请先读这一节）**：
  1. **布局层统一缩 `Dimension::Px`**：`layout.rs` 的 `flex_measure_into` /
     `flex_arrange_with` 从 `metrics.scale()` 取 scale，把 6 处 `Dimension::Px(v)`
     一律解析为 `v * scale`。**新增解析点必须走同一条路，不得直接 `match` 出 `v`。**
  2. **组件内部消费 `Px` 时自己乘 `self.scale`，且只乘一次**：`Table::column_layout`
     （列宽自算）、`Skeleton`（形状宽度自算）这类"不走布局层"的路径由组件负责。
     已在 `measure` 里写入 `self.scale` 的组件：Table / Spinner / EmptyState / ErrorState /
     Alert / ComboBox / Skeleton / Popover / Badge。
  3. **`f32` 常量（行高 / padding / 图标直径）由组件自己乘 `self.scale`**，
     布局层不碰它们。
  4. **禁止双缩**：`Dimension::Px` 已经由布局层乘过 scale，组件**不得**再对它乘一次；
     需要"随 DPI 变的裸尺寸"就用 `f32` 常量，不要塞进 `Px`。
  5. **测试契约**：`scale == 1.0` 时 `n * 1.0 == n`，因此 `hash-gate` 基线
     （`0x39AE41C1697CBFD0`）在任何 DPI 改造后都应保持不变；若变了，说明动了渲染字节。
  6. **像素证据链（125%）**：Spinner `rect` 16×16 → **20×20**、Table 行距 28 → **35**、
     Badge 高 18 → **22**、Alert 色条 3 → **4**。
- **hash-gate 基线**：当前为 **`0x39AE41C1697CBFD0`**（门禁已固定 `Y901_TEST_DPI_SCALE=1.0`）。
- **曾经的错误归因（已更正）**：
  当时记录过 `0x87DECF871BB90AFF`，并写成"原因：基准字号 16→20 @125%"。
  **这个归因是错的**：
  - DPI=1.0 时算出的是 `0xDBB308DD1657EF9C`；
  - DPI=1.25 时算出的是 `0xFC83652FBBC7188B`；
  - `0x87DECF871BB90AFF` **两者都不是** —— 它是一个**不可复现的环境值**（当时运行会话的 DPI 与现在不同）。
  若真是 1.25，当年就应算出 `0xFC83…`，而不是 `0x87DE…`。
- **正确结论与完整实证见 [`docs/hash-gate-scope.md`](hash-gate-scope.md)**：
  门禁场景只渲染一个自绘 `Scene`（不含任何框架控件）；
  自 `75af5b1` 起字号乘 DPI 缩放 → 门禁曾失去可复现性，现已固定 DPI=1.0。

### `WM_DPICHANGED`：DPI 变化已实现（2026-11-12）

- **wndproc**（`window.rs`）新增 `WM_DPICHANGED` 分支：
  - 从 `wParam` 取新 DPI（`LOWORD`）写入 `WindowShared::pending_dpi`；
  - 按 `lParam` 的**系统建议矩形**调 `SetWindowPos`（`SWP_NOZORDER | SWP_NOACTIVATE`）——
    如果不调，窗口尺寸与新 DPI 不匹配，看起来像被裁切。
- **`Window::after_frame`**（每帧尾巴）消费该标记：
  - `take()` 后置 `None` → **只在真正变化的那一帧重建**，不会每帧重建；
  - 用 `base_font_size`（**未乘 scale 的用户配置字号**）× 新 scale 重建引擎；
  - `backend.set_dpi_scale(scale)` + `soft.set_dpi_scale(scale)`（`Some(px)` 路径依赖它）；
  - `resize(tree)` + `tree.invalidate_all()` → 全量重排与重绘。
- **为何不在 `wndproc` 里直接重建**：它是**自由函数**，拿不到 `Window`/`backend`/`tree`。
- **已知行为**：重建引擎会让字形图集**全空**，雀一帧需重新光栅化可见区文字 —— **一次性 1 帧代价**。
- **已知限制**：`wParam` 高低位不等时（各向异性 DPI）**取 `LOWORD` 统一处理**；Windows 当前不产生此情况。
- **失败处理**：`set_font` 返 `Err` 时打印错误并**保持旧引擎**（画面仍可用，只是字号未变），不 panic。
- **需用户手动验证**：将窗口从 100% 显示器拖到 125% 显示器再拖回去，
  观察：① 字号是否跟随变化；② 布局是否重排（无重叠/越界）；③ 是否有黑帧/闪烁。

### wrap（`Flex::wrap(true)`）—— 2026-11-12 实现

- **用法**：`Flex::row("id").wrap(true).gap(8.0).push(..)`
  默认 `wrap == false` → **走原单行路径，逐像素不变**（hash-gate 守门）。
- **实现形态**：`Flex` 内部两条独立分支（`wrap_measure` / `wrap_arrange`），
  **原 `flex_measure_into` / `flex_arrange_with` 调用逐字未动**。
- **两趟布局**：
  - `measure` 按 `constraints.max.w`（父容器给的**上界**）分行，报总主轴 × 总交叉轴；
  - `arrange` 按 `rect.w`（**实际分配**）**重算分行** —— **以 arrange 为准**（与 CSS 一致）。
  - 两者宽度不同时，`debug_assert!` 会在调试构建报出行数不一致。
- **行内摆放复用**：每一行调用现有 [`flex_arrange_with`]（传 `Edges::ZERO` + 行子切片）——
  因此 **`align` / `justify` 在行内自然生效**，无需重写。
- **行高**：每行 = 该行子项**交叉轴尺寸的最大值**；容器交叉轴 = `Σ行高 + gap × (行数-1)`。
- **已知限制**：
  1. **`arrange` 宽度窄于 `measure` 宽度时，实际行数可能多于预留高度所容纳的行数 → 内容可能溢出预留高度**（与 CSS 同）。
  2. **`Dimension::Flex` 与 `wrap` 同时使用时，flex 因子被忽略**（按内容尺寸分行）——
     因为 flex 宽度取决于同行其他子项，与“先分行再分配”**互相依赖**。
  3. **absolute / aspect-ratio 仍不做**（与“父容器分配 rect”模型冲突）。

## 16. 已知限制：渲染

### ~~Grid + Image 组合渲染空白~~（已修复：批次起点传错了 draw 参数）

- **历史现象**：`examples/image_gallery.rs`（Grid 里放 Image）在 D3D 后端**整帧空白** ——
  连同一棵树里的文字和背景都不显示；Flex + Image 正常、Grid + 文字正常。
- **根因（2026-11-19 定位）**：`Context::draw_instances` 把批次起点传给了
  `DrawInstanced` 的**第 4 个参数 `StartVertexLocation`**，而实例数据是按实例步进的顶点槽，
  正确的参数是**第 5 个 `StartInstanceLocation`**：

  ```rust
  // 修前（错）：每个批次都从实例 0 开始画，起点被当成"顶点偏移"
  draw_instanced(6, count, start_offset, 0);
  // 修后：
  draw_instanced(6, count, 0, start_instance);
  ```

  于是"图片批次"用 `ps_image` 把**背景实例 0** 重新画了一遍（拿着背景的 uv 采样 2×2 图片纹理），
  随后每个批次又从实例 0 开始 —— 整帧被涂成错误颜色，看起来就是"只剩清屏色"。
  只有含图片批次时才会出现，所以 Flex+Image（单批次）与 Grid+文字（无图片批次）都正常。
- **为什么早先没定位**：静态审查时只看了"批次 start/count/image 是否合理"，
  没有核对 `DrawInstanced` 的实参顺序；已排除的候选（clip 栈、blit、scissor、脏区、实例上限）
  确实都不是原因。
- **修复证据**：同一棵树渲染后快照颜色从 **1 种**（`(12,0,0)` 整帧）变为 **62381 种**，
  四象限主色 `(255,0,0)/(0,255,0)/(0,0,255)/(255,255,255)` 各出现 9k~15k 像素；
  `Y901_SNAPSHOT=1` 的两次重画哈希相等（`0xddf6c99d30ffc70c`）。
- **回归用例**：`crates/y901-backend-win32/tests/grid_image_gpu.rs`
  （Grid + 4 个 Image + 文字；断言画面非单色且四象限主色至少出现两种；无 GPU 时打印跳过）。
- **诊断开关（保留）**：`Y901_DEBUG_BATCHES=1` 打印每帧批次切分与每次 draw 的实例区间；
  `Y901_NO_IMAGE_BATCH=1` 强制退化为单次 draw（用于二分"批次 vs 实例"问题）。
- **顺带修复**：`Y901_SNAPSHOT=1` 的确定性自检原先自己拼了一遍"无批次"重画，
  含图片的帧必然 hash 不等（假红）；现在复用 `draw_scene`，两条路径同构。
- **记录时间**：2026-11-14 记录现象；2026-11-19 定位并修复。

## 17. 测试基础设施待办

### 无焦点窗口上的合成鼠标事件不可靠

- **现象**：用 PostMessage(WM_LBUTTONDOWN/WM_LBUTTONUP) 向**未激活**窗口合成点击时，
  事件经常根本到不了控件（实测 ComboBox：312 条 Tick 日志，**0 条 MouseUp** 日志），
  于是"点开下拉 → 选中某项"的视觉验证无法完成。
- **影响范围**：只影响**依赖合成鼠标事件的桌面视觉验证**。不影响组件契约；
  Web 已有真实 Chrome 的 ComboBox 键盘 e2e，桌面组件测试也覆盖完整链路：
  popup 写 shared → **焦点恢复 / Tick / MouseUp** 吸收 → selected 更新 →
  回调恰好触发一次。焦点恢复这条最关键：它不依赖 Tick 心跳，关浮层时立即吸收。
- **正确做法（待实施）**：合入前先 SetForegroundWindow(hwnd) 并处理 WM_ACTIVATE，
  或改用 SendInput（走真实输入队列）而不是 PostMessage（投递到窗口消息队列）。
- **记录时间**：2026-11-14，提交 adcaab / df0331 时记录。

## 18. 组件 API：意图用 Command 表达

组件**不持有应用逻辑**，只表达"发生了什么"。事件通过 `Command` 发出，
由应用层（`Host::command`）或另一个节点（`Command::Node` → `UiEvent::Action`）接收。

| 组件 | 构造/配置 | 发出的命令参数 |
|---|---|---|
| `Checkbox` | `.on_change(fn(bool))` / `.change_command(Command)` | `args = bool`（切换后的状态） |
| `Switch` | `.on_change(fn(bool))` / `.change_command(Command)` | `args = bool`（切换后的状态）；`.command()` 是历史兼容别名 |
| `RadioGroup` | `.on_change(fn(usize))` / `.change_command(Command)` | 选中项变化：`args = {"index": usize}` |
| `Tabs` | `.on_change(fn(usize))` / `.change_command(Command)` | 选中页变化：`args = {"index": usize}` |
| `Alert` | `.on_dismiss(Command)` | `args = null` |
| `Table` | `.command(Command)` | 行选中：`args = {"row": usize, "rows": [usize], "selected_count": usize}`（`row` = 活动行，`rows` = 完整选择集合） |
| `Table` | `.sort_command(Command)` | 排序：`args = {"column": isize, "descending": 0/1, "sort_keys": [{"column": usize, "descending": 0/1}, ...]}`（`column=-1` / 空数组 = 取消排序） |
| `Table` | `.column_resize_command(Command)` | 列宽：`args = {"column": usize, "width": f64, "next_width": f64}`（逻辑像素） |
| `Table` | `.edit_command(Command)` | 单元格提交成功：`args = {"row": usize, "column": usize, "old": String, "new": String}` |
| `CommandPalette` | `.command(Command)` | 选中命令：`args = {"id": String, "query": String}` |
| `ToastQueue` | `.command(Command)` | 队列级默认动作：`args = {"toast": ToastId, "action": String}` |
| `DatePicker` | `.change_command(Command)` | 用户提交日期：`args = {"date": "YYYY-MM-DD"}` |
| `EmptyState` | `.action(label, Command)` | `args = null` |
| `ErrorState` | `.action(label, Command)` | `args = null` |
| `ComboBox` | `.on_change(fn(usize))` / `.change_command(Command)` | 选中项变化：`args = {"index": usize}`；`.command()` 是历史兼容别名 |
| `TextInput` | `.on_change(fn(&str))` / `.change_command(Command)` | 文本变化：`args = {"text": String, "len": usize, "cursor": usize, "anchor": usize}` |
| `TextInput` | `.on_submit(fn(&str))` / `.submit_command(Command)` | `Enter` 提交，参数同上 |
| `TextArea` | `.on_change(fn(&str))` / `.change_command(Command)` | 文本变化，参数同上 |
| `TextArea` | `.on_submit(fn(&str))` / `.submit_command(Command)` | `Ctrl+Enter` 提交，参数同上 |
| `NumberInput` | `.on_change(fn(f64))` / `.change_command(Command)` | 已提交值变化：`args = {"value": f64}`；`.command()` 是历史兼容别名 |
| `NumberInput` | `.on_submit(fn(f64))` / `.submit_command(Command)` | `Enter` 确认，参数同上；失焦只算值提交 |

```rust
use y901_ui::{Command, json::Json};

let sw = Switch::new("wifi", false)
    .on_change(|on| println!("wifi = {on}"))
    .change_command(Command::app("settings:wifi", Json::Null));
```

两条路由（互不影响）：

- `Command::App { name, args }` → `Host::command`（应用自己解释 `name`）
- `Command::Node { target, action, args }` → 树按 `target` 投递 `UiEvent::Action`，
  **组件之间无需互相认识**

组件侧发命令用 `EventCtx::emit_command`；`Command` 没有 `with_args`，
需要替换参数时用 `y901_widgets::command_with_args(&cmd, args)`（重建，不改框架定义）。

### TextInput / TextArea：变更与提交事件

文本控件现在可以直接把编辑结果交给应用，不需要应用在 `Host::idle` 里每帧
复制全文、比较字符串。回调适合直接更新本地状态，命令适合单向数据流。

```rust
let search = TextInput::new("search")
    .on_change(|text| println!("query = {text}"))
    .on_submit(|text| println!("submit = {text}"))
    .change_command(Command::app("search:changed", Json::Null))
    .submit_command(Command::app("search:submit", Json::Null));

let editor = TextArea::new("editor")
    .change_command(Command::app("editor:changed", Json::Null))
    .submit_command(Command::app("editor:submit", Json::Null));
```

触发边界：

| 操作 | 变化事件 | 提交事件 |
|---|---|---|
| 键入、粘贴、剪切、退格/删除、撤销/重做、IME 提交、Tab 缩进 | 是 | 否 |
| 光标移动、选区变化、滚动、换行/行号/密码模式切换 | 否 | 否 |
| RPC / 无障碍 `set_text` / `insert_text` | 是 | 否 |
| 程序侧 `set_text()` / `clear()` | 否（避免应用回写时收到伪事件） | 否 |
| `TextInput` 按 `Enter` | 否（不插入换行） | 是 |
| `TextArea` 按普通 `Enter` | 是（插入换行） | 否 |
| `TextArea` 按 `Ctrl+Enter` | 否 | 是 |

自动重复的提交键会被框架吞掉，不会连续发命令。密码模式下回调与命令拿到的是
**原文**（应用仍需要提交真实值）；渲染、语义树与 ARIA 镜像仍然打码。

### NumberInput：已提交值事件

数值输入有独立的编辑缓冲。键入只改缓冲，`value()` 始终返回已提交值；因此
变更事件只在值真正提交后触发，不会把每个半成品数字都送给应用。

```rust
let retries = NumberInput::new("retries", 3.0)
    .range(0.0, 10.0)
    .on_change(|value| println!("retries = {value}"))
    .on_submit(|value| println!("confirm = {value}"))
    .change_command(Command::app("retries:changed", Json::Null))
    .submit_command(Command::app("retries:submit", Json::Null));
```

`NumberInput` 与 `TextInput` / `TextArea` 共用 `Clipboard` 抽象。注入
`.with_clipboard(...)` 后，`Ctrl+A/C/X/V/Z/Y` 作用于编辑缓冲；未注入时默认
`NullClipboard`，复制/剪切/粘贴安静地不生效。粘贴内容逐字符走与键入相同的
过滤：只接受数字、单个小数点和前导负号，非法字符被忽略。

| 操作 | 变化事件 | 提交事件 |
|---|---|---|
| 普通键入、退格 | 否（只改缓冲） | 否 |
| `Enter` 提交合法值 | 值变了才触发 | 是（值没变也确认） |
| Tab 聚焦后直接 `Enter` | 否 | 是（确认当前已提交值） |
| 失焦提交合法值 | 值变了才触发 | 否 |
| `↑` / `↓`、RPC `step` | 值变了才触发 | 否 |
| 鼠标滚轮 | 值变了才触发 | 否 |
| RPC / 无障碍 `set_text`（文本 Value） | 可解析时立即提交；非法文本拒绝 | 是（值变了） |
| RPC / 无障碍 `set_value` | 值变了才触发 | 否 |
| 程序侧 `set_value()` | 否（避免应用回写时收到伪事件） | 否 |
| `Esc`、非法/空缓冲 | 否 | 否 |

一次 `↑` / `↓` 如果同时提交了编辑缓冲并步进，只会通知**最终值**一次。
命令参数统一为 `{"value": f64}`；自动重复的 `Enter` 不会连续提交。
滚轮按方向每次步进一格，不按后端 `delta=120` 的量级跳步；`Shift+滚轮`
与 `Shift+↑/↓` 一样按 ×10 步进。到达 `min` / `max` 后仍消费事件，
避免数值框上的滚轮突然传给外层页面。

无障碍角色是 `number_input`：AccessKit 导出 `SpinButton`，Web ARIA 导出
`spinbutton`，并携带 `aria-valuenow` / `aria-valuemin` / `aria-valuemax`。
只有调用 `.range(min, max)` 时才导出数值范围；无界数值框保留文本值，
不伪造 `0..0` 的 RangeValue。
主题仍复用 `text_input` 色槽，视觉不变；平台层的键盘/IME 闸门统一使用
`Role::is_text_editing()`，把普通文本框与数值框放在同一套可编辑文本路径里。
Web 的默认隐藏 IME 焦点代理仍是原生 `<input>`（故意不改 `role`，避免破坏
输入法）；`spinbutton` 角色存在于 ARIA 镜像节点与启用 `web-editable-mirror`
后的可编辑镜像路径。
AccessKit 出口还会把同一个 `text_input` 按语义细化为 `MultilineTextInput`
（`TextArea`）或 `PasswordInput`（`sensitive`，敏感优先）；公开 `Role` 不变。
声明 `step(delta)` 的数值控件同时导出 `Increment` / `Decrement`，平台回派为
`step(delta=±1)`。控件的默认激活动作（`dismiss` / `close` / `retry` 等）会
从 AccessKit 的通用 `Click` 还原；虚拟行/菜单标题不参与该还原，仍由父容器
把 `click` 翻译成带索引的动作。
边界要诚实：AccessKit 自身没有把 `Increment` / `Decrement` 暴露成独立平台
接口的统一路径，Windows UIA / Linux AT-SPI 适配器目前不会直接从这两个动作
生成“增加/减少”按钮；真实数值修改仍可通过 `SetValue` 与
`SmallChange` 完成。框架内部保留 `Increment` / `Decrement`，是为了语义完整
与未来适配器升级，不应在文档或验收里宣称三端都有独立增减按钮。

Web 的浏览器默认激活也走同一套“主激活动作”回退：节点显式声明 `click`
时投 `click`；没有 `click` 但角色本来可激活时仍投 `click`；Alert / Dialog /
EmptyState / ErrorState 这类只声明 `dismiss` / `close` / `retry` / `action` /
`open` / `toggle` / `select` 的节点，按固定优先级投其真实动作。`slider`
不再属于默认 click 角色——它的默认激活没有合理语义，增减必须走 `step` 或
`SetValue`，避免读屏器一次点击制造空动作。

### ComboBox：选中变化事件

下拉框把弹层回传、闭合态键盘 `↑` / `↓` 与无障碍 `select` 动作收敛到
同一个选中出口。回调与命令只在选中项**真的变化**时触发：

```rust
let priority = ComboBox::new("priority", vec!["低", "中", "高"])
    .on_change(|index| println!("priority index = {index}"))
    .change_command(Command::app("priority:changed", Json::Null));
```

### Checkbox / Switch / RadioGroup / Tabs：切换与选择事件

这四类控件把鼠标、键盘与无障碍动作收敛到同一个变化出口。回调适合直接更新
本地状态，命令适合单向数据流：

```rust
let remember = Checkbox::new("remember", "记住我", false)
    .on_change(|checked| println!("remember = {checked}"))
    .change_command(Command::app("login:remember", Json::Null));

let wifi = Switch::new("wifi", false)
    .label("Wi-Fi")
    .change_command(Command::app("settings:wifi", Json::Null));

let size = RadioGroup::new("size", vec!["小".into(), "中".into(), "大".into()], Some(1))
    .on_change(|index| println!("size = {index}"))
    .change_command(Command::app("settings:size", Json::Null));
```

| 控件 | 鼠标 | 键盘 | 无障碍动作 | 命令参数 |
|---|---|---|---|---|
| `Checkbox` | 点击 | `Space` | `click` / `toggle` | `bool` |
| `Switch` | 点击 | `Enter` / `Space` | `click` / `toggle` | `bool` |
| `RadioGroup` | 点击某行 | `↑` / `↓`（循环） | 虚拟项 `click` → `select` | `{"index": usize}` |
| `Tabs` | 点击标签 | `←` / `→` / `Home` / `End` | 虚拟标签 `click` → `select` | `{"index": usize}` |

触发边界：

- 构造器里的初始状态/初始选中项不触发回调或命令；
- `RadioGroup` / `Tabs` 同值重选、越界 `select` 与边界无变化按键不通知；
- `Checkbox` / `Switch` 的长按空格或 `Enter` 不重复切换；
- 鼠标、键盘与无障碍路径都会发出**恰好一次**变化命令；
- 无障碍 `click` / `toggle` / `select` 与鼠标一致，会把焦点交给控件；
  `RadioGroup` 的选中项同时成为 `active_descendant`，供焦点代理播报；
- `RadioGroup::select()` 与 `Tabs::select()` 的程序化调用会触发
  `on_change`（值真的变化时），但没有 `EventCtx`，因此不发命令；
- `Tabs::selection()` 交出的 `Rc<Cell<usize>>` 仅用于只读观察。直接写它会绕过
  回调、命令与过渡动画；程序侧切换请调用 `select()`。

- 构造器 `.selected(Some(i))` 是初始状态，不触发回调/命令；
- 重新选择当前项不重复通知；
- 命令参数为 `{"index": usize}`；
- 原有 `.command(Command)` 保留为 `.change_command()` 的兼容别名。
- 语义同时声明 `expand` / `collapse`；点击、`select` 与 `expand` 都会请求
  打开弹层，`collapse` 只关闭自己的弹层。重复 `expand` / `collapse` 幂等，
  `semantics().expanded` 与浮层真实生命周期同源。

`DatePicker` 使用同一组动作名：`expand` 立即挂载日历弹层，`collapse` 记录
关闭意图并由下一次 `Tick` 统一 flush；`semantics().expanded` 同样跟随真实
状态。这样 Web 的 combobox 默认激活与桌面读屏器都能按声明动作驱动展开/收起。

### 表单控件禁用态

`Checkbox`、`Switch`、`RadioGroup`、`Tabs`、`Slider` 与 `ComboBox` 现在都提供
`.disabled(bool)`，并与 `Button` / `TextInput` / `TextArea` / `NumberInput`
共享同一套禁用契约：

- `Widget::is_disabled()` 返回 `true`，节点退出 Tab / Shift+Tab 焦点顺序；
- 鼠标、滚轮、键盘、`KeyRepeat` 与无障碍 `Action` 全部返回 `Ignored`，
  不改变状态，也不触发 `on_change` / `change_command`；
- 语义节点保持 `exposed(true)`，同时报告 `disabled=true`；
  `RadioGroup` / `Tabs` 导出的虚拟单选项与虚拟标签页也逐项报告禁用；
- 渲染使用对应主题槽位的 `State::Disabled`，文字、轨道、勾选框、滑块、
  标签栏与下拉箭头都有可见弱化；
- `Tabs` 的 `Tick` 是例外：禁用只关闭切换输入，已经启动或程序侧启动的过渡
  仍会继续推进到终态；
- 程序侧状态同步不受禁用影响：`RadioGroup::select()`、`Tabs::select()` 与
  `Slider::set_value()` 仍可更新状态；这类调用属于应用控制，不是用户输入。

```rust
let locked = Checkbox::new("accept", "接受条款", false).disabled(true);

let plan = RadioGroup::new(
    "plan",
    vec!["基础".into(), "专业".into()],
    Some(0),
)
.disabled(true);

let volume = Slider::new("volume", 0.6)
    .label("音量")
    .disabled(true);
```

### Slider：步进、键盘与滚轮

`Slider` 的值始终是 `0..=1` 的比例，键盘与滚轮共享同一个步进：

```rust
let volume = Slider::new("volume", 0.5)
    .label("音量")
    .step(0.02)
    .on_change(|value| println!("volume = {value}"));
```

- `.step(f32)` 设置方向键与滚轮的单步比例，默认 `0.01`；只接受有限且
  大于 `0` 的值，非法值被忽略，上限收敛为 `1.0`；
- `←` / `↓` 减一步，`→` / `↑` 加一步；`Shift` 组合键按 `step × 10` 移动；
- `Home` / `End` 跳到 `0` / `1`，`PageDown` / `PageUp` 按 10% 移动；
- 指针位于控件内且滚轮增量非零时，正值增加、负值减少；`Shift+滚轮`
  与 `Shift+方向键` 一致；
- `Ctrl` / `Alt` 组合键放行给应用，不截胡快捷键；控件外的滚轮与零增量
  也放行；
- 到达 `0` / `1` 后键盘与滚轮仍返回 `Handled`，避免事件穿透到外层页面；
- `.on_change(fn(f32))` 只在值真正变化时触发；`set_value()`、鼠标拖拽、
  键盘、滚轮与无障碍 `set_value` 动作共用同一个出口；
- 语义树的 `value_step` 与 `.step()` 同源，读屏器拿到的步进不再是固定值；
- 语义导出水平方向与 `click` 聚焦动作；`set_value` 拒绝 NaN/Inf，
  `step` 的 `delta` 必须是有限数字，非法参数不改变值也不重绘；
- Web 专用页 `a11y-slider.html` 验证 `role=slider`、`aria-orientation`、
  默认激活聚焦，以及 `ArrowRight` 后 `aria-valuenow`/焦点代理同步。

### Tooltip：悬停与键盘焦点

`TooltipHost` 同时支持鼠标悬停与键盘焦点：

- 鼠标进入后等待 `.delay_ms(...)`，到点弹出；离开即收起；
- 焦点进入宿主子树时**立即**显示提示，不等延时；失焦时收起；
- 焦点仍在宿主内时鼠标移出不关闭提示，键盘焦点优先；
- 宿主语义把提示文本同时导出为 `tooltip` prop 与可访问 `description`；
  气泡本体使用 `LiveRegion::Polite`，不会与错误告警争抢立即播报。

焦点路径不启动悬停计时器，`wants_tick()` 在提示已弹出或焦点态下返回
`false`，空闲时不会持续唤醒 UI 线程。

### Table v2：列宽拖拽

`Table` 的表头边界可直接拖拽，左右两列按**总宽不变**重分配；拖拽请求
`Relayout`，因此只影响表格本身，不会重建整棵树。键盘用户用 `Alt+←` /
`Alt+→` 调整当前列与右邻列，和鼠标共用 `min_width` / `max_width` 夹取。

```rust
let mut table = Table::new("files")
    .column(TableColumn::flex("名称").min_width(120.0))
    .column(
        TableColumn::fixed("大小", 96.0)
            .align(Align::End)
            .max_width(180.0),
    )
    .column(TableColumn::fixed("权限", 80.0).not_resizable())
    .column_resize_command(Command::app("files:columns", Json::Null));

// 应用保存/恢复时使用逻辑像素，DPI 变化不会改变用户看到的列宽。
let widths = table.column_widths();
table.set_column_width(0, 240.0);
table.reset_column_widths();
```

只有边界左右两列都 `resizable` 时才可拖动；`not_resizable()` 可锁定操作列或
纯图标列。手工宽度在窗口变窄、总和超过行区域时按比例压缩，避免右侧列被静默裁掉。

### Table v2：多键排序

默认仍是单键排序。`.multi_sort(true)` 后，表头点击与键盘 `Enter` 改为
“追加 / 切换当前列”：新列追加到键链尾部，同列按升序 → 降序 → 移除循环，
旧列不会被清掉。表头会给每个排序列画方向三角，并标出优先级序号。

```rust
let table = Table::new("files")
    .column(TableColumn::flex("目录"))
    .column(TableColumn::fixed("大小", 96.0))
    .multi_sort(true)
    .sort_command(Command::app("files:sort", Json::Null));

// 程序侧可直接设置/恢复完整键链；越界、不可排序或重复列会整次拒绝。
table.set_sort_keys([
    (0, SortOrder::Ascending),
    (1, SortOrder::Descending),
]);
let chain = table.sort_keys();
```

`sort_state()` 继续返回**主键**，`sort_keys()` 返回完整键链。
`sort_command` 的 `column` / `descending` 仍描述主键，新增 `sort_keys` 数组
按比较优先级列出全部键，方便服务端排序或持久化恢复。

### Table v2：程序化行过滤

`Table` 不持有业务谓词。搜索、标签筛选或服务端结果由应用自己解释，应用只需把
需要显示的**数据行下标**交给表格；过滤不改 `rows`，`selected_index()` 仍是
数据下标。排序与过滤可以同时存在：先按过滤集合建立可见行，再按排序键链排列。

```rust
let query = "report";
let visible = rows
    .iter()
    .enumerate()
    .filter(|(_, cells)| cells[0].to_lowercase().contains(query))
    .map(|(index, _)| index)
    .collect::<Vec<_>>();

table.set_visible_rows(visible);
let visible_count = table.visible_len();

// 单行开关适合“隐藏已归档项”这类复选框。
table.set_row_visible(3, false);
table.show_all_rows();

// 当前显示顺序（数据下标切片）与单点双向换算。
let displayed = table.visible_indices().to_vec();
let data = table.data_index_at(0);
let position = table.display_index_of(3);
```

可见行数用 `table.visible_len()`；单行状态用 `table.row_visible(index)` 查询。
`visible_indices()` 返回按当前排序后的显示顺序排列的数据下标，可直接用于“导出当前
筛选结果”或批量选择；`data_index_at(display)` 与 `display_index_of(data)` 用于
单点双向换算。隐藏行或越界数据下标没有显示位置，返回 `None`。

- `set_visible_rows` 对越界或重复下标整次拒绝，现有过滤不变；空集合表示全部隐藏。
- 全部行可见时会归一化为“无过滤”，`row_filter_active()` 返回 `false`。
- 被过滤掉的选中行会从选择集合移除；`select(Some(hidden))` 不会留下不可见的选中状态。
- `set_rows()` 真正替换数据时会清除过滤，避免旧的行下标误伤新数据；只刷新同内容
  时保持过滤。
- 所有行都被隐藏时，`visible_len() == 0`，虚拟滚动高度变为 0，但表头仍可排序。
- 语义属性新增 `visible_rows`，状态新增 `filtered`；`rows` 仍是总行数。

### Table v2：多选

`.multi_select(true)` 开启多选。选择集合保存**数据下标**，排序和过滤都不会让
选择漂移到别的业务行；行被过滤掉时会自动从集合移除。

```rust
let mut table = Table::new("mail")
    .column(TableColumn::flex("主题"))
    .column(TableColumn::fixed("时间", 140.0))
    .multi_select(true)
    .command(Command::app("mail:selection", Json::Null));

// 一次设置多行；越界或隐藏行整次拒绝。
table.select_many([2, 4, 7]);

assert_eq!(table.selected_indices(), vec![2, 4, 7]);
assert!(table.is_selected(4));
let count = table.selection_len();
```

指针与键盘手势：

| 手势 | 行为 |
|---|---|
| 单击 | 替换为单行选择 |
| `Ctrl+单击` | 切换单行 |
| `Shift+单击` | 选择锚点到目标行的**可见范围** |
| `Ctrl+Shift+单击` | 把范围并进现有集合 |
| `Space` | 切换当前活动行 |
| `Ctrl+A` | 全选当前可见行 |
| `Shift+↑/↓/Home/End/PageUp/PageDown` | 扩展可见范围 |

`selected_index()` / `selected` 仍表示**活动行**（键盘焦点和 Shift 锚点），
多选模式下它可以不在集合里：Ctrl+单击取消选择后焦点仍留在该行，与桌面文件
列表一致。完整集合用 `selected_indices()`、`is_selected()`、`selection_len()`
读取，锚点用 `anchor_index()` 查询。`select()` 始终是单选语义；关闭多选会把
集合收缩到活动行。

无障碍虚拟行现在通过 `Semantics::selected` 报真实选中状态，容器语义新增
`selected_count` 与 `multi_select`。选择命令保留 `row` 兼容字段，并新增
`rows` 数组与 `selected_count`，业务一次就能拿到完整集合。

### M3 产品组件：CommandPalette / Toast / DatePicker / 可编辑 Table

四个组件都只通过 `Command` 表达意图，应用在 `Host::command` 里统一分派。
完整可运行组合见
`crates/y901-shell/examples/product_components.rs`。

```rust
use y901_ui::{Command, json::Json};
use y901_widgets::{
    CommandPalette, Date, DatePicker, PaletteCommand, Table, TableColumn, Toast, ToastKind,
    ToastQueue,
};

// 命令面板是 Stack 覆盖层；打开/关闭后需要重排并显式设焦点。
let palette = CommandPalette::new("palette")
    .label("命令面板")
    .commands(vec![
        PaletteCommand::new("app.new", "新建").keyword("new"),
        PaletteCommand::new("app.date", "打开日期选择"),
    ])
    .command(Command::app("app.palette", Json::Null));

// 通知队列不抢焦点；超时由 Tick 驱动，不创建后台定时器。
let toasts = ToastQueue::new("toasts")
    .command(Command::app("app.toast-event", Json::Null));
let mut success = Toast::with_message("saved", "保存成功")
    .kind(ToastKind::Success)
    .no_timeout();

// 日期选择器使用平台无关的公历算法；越界写入会被拒绝并保留旧值。
let picker = DatePicker::new("due")
    .label("截止日期")
    .value(Date::new(2026, 12, 31))
    .min_date(Date::new(2026, 1, 1))
    .max_date(Date::new(2027, 12, 31))
    .change_command(Command::app("app.due", Json::Null));

// 可编辑表格：Enter/F2 进入，Enter 提交，Esc 取消；校验失败保留输入。
let table = Table::new("tasks")
    .column(TableColumn::flex("任务"))
    .column(TableColumn::fixed("状态", 110.0))
    .editable(true)
    .edit_command(Command::app("app.edit", Json::Null))
    .cell_validator(|text| {
        if text.trim().is_empty() {
            Err("不能为空".into())
        } else {
            Ok(())
        }
    });
```

应用层打开命令面板时，先保存当前焦点再调用 `open()`，随后
`tree.request_layout()` / `tree.invalidate_all()` 并
`tree.set_focus(Some("palette".into()))`。面板的 `Esc` / `Enter` 关闭路径
会把焦点归还给捕获的目标。示例中的 `Ctrl+K` 由 `Host::event` 处理，因为
全局快捷键属于应用策略，不属于组件状态机。

无障碍结构为 `dialog > text_input(#search) + listbox(#listbox) > option`；
查询值在 searchbox，`active_descendant` 在 listbox。`examples/workbench` 的
`a11y` feature 会安装浏览器 ARIA 镜像，供
`scripts/workbench-web-smoke.ps1` 断言真实 DOM 层级。

通知队列的 `wants_tick()` 只在该队列存在超时项时为真；日期选择器只在
打开、挂起打开/关闭或待吸收弹层值时订阅 Tick，静止组件不会让窗口永久
按 16ms 心跳。

已知边界与当前语义：

- `ToastQueue` 的命中矩形是可见卡片并集，卡片之间的空隙仍落在包围盒内；
  精确逐卡片穿透需要框架提供多命中矩形或真实子节点。
- `Table::commit_cell_edit_with_command()` 会把 `edit_command` 放进待发送队列：
  下一次事件派发自动发出，非事件循环调用方也可用
  `Table::take_pending_commands()` 主动取走。`commit_cell_edit()` 保持无命令的
  纯数据提交语义。程序化填充缓冲用 `Table::set_editing_text()`。
- 编辑态 Tab/Shift+Tab 提交当前格后直接进入下一格/上一格编辑；最后一格提交后
  退出编辑，把 Tab 交还框架焦点遍历。
- 过滤后 Tab 焦点恢复已修复；双击进入编辑已实现（同格推断，不按字符定位）。
  Win32 Runtime 读取 `GetDoubleClickTime`，X11 Runtime 读取 XSettings
  `Net/DoubleClickTime`，并通过 `UiTree::set_double_click_window` 注入
  `EventCtx`；`Table`、`TextInput` 与 `TextArea` 未显式覆盖时跟随平台值，
  Web 或读取失败时回退 400ms。三者都可用 `double_click_window(Duration)` 显式覆盖，
  `Duration::ZERO` 禁用双击进入编辑/选词。
  桌面运行时只在窗口启动时读取一次系统值；运行中系统设置变化时，应用需再次调用
  `set_double_click_window`。控件在下一次事件派发后采用新值，因此设置后立即读取
  控件级 getter 仍可能看到旧值。控件显式值与树级值相等时按“最大间隔”包含边界。
- 窄列中的校验错误文字不再硬裁切：空间不足时只画红色 `!`，完整说明仍由
  `Table::edit_error()` 与无障碍描述提供。
- 普通单元格与表头文字严格裁剪到各自列；超长内容不会跨列绘制，框架不自动
  添加省略号。

### M4 参考应用：`examples/workbench` 与窗口会话

`examples/workbench` 是独立 Cargo 工程（不加入根 workspace），只直接依赖
`y901` 门面。它的用途是证明公开 API 能组合成长期维护的应用，而不是再加一套
组件展示页：

- **桌面**：一次 `run_session` 打开主工作区、检查器和偏好设置三个窗口；
  `SessionHandle` 负责运行期 `open` / `close` / `focus` / `quit`，窗口身份是
  稳定的 `WindowId`，不是线程下标；
- **Web**：复用同一个主工作区构建函数，降级为单窗口 `.run(...)`；
- **业务边界**：三个窗口共享应用模型，检查器只在 `Host::idle` 读取快照；
  跨窗口通信由应用层显式定义，不依赖框架内部通道；
- **组件组合**：`CommandPalette`、可编辑 `Table`、`ToastQueue`、
  `FormField` + `TextInput` + `DatePicker` 都通过 `Command` 表达意图。

窗口工厂的形状如下（每个窗口线程调用一次，用来创建自己的 `Host` 和
`UiTree`）：

```rust
let make: SessionWindowFactory = Box::new(move |id, options, session| {
    let host = MyHost::new(id, session);
    let tree = build_window(options.title());
    (Box::new(host), tree)
});
y901::create_runtime().run_session(initial_options, make)?;
```

完整源码、快捷键、Web 构建与已知限制见
[`examples/workbench/README.md`](../examples/workbench/README.md)。发布门禁把
它当作公开 API 回归：`cargo test` / `clippy` / `fmt` 与 wasm32 `cargo check`
都在独立 manifest 上执行；如果参考应用必须使用 `pub(crate)`、内部 crate 或
测试钩子才能编译，说明公开契约还没有收口。
`scripts/workbench-web-build.ps1` 另建 release + `a11y` 的
`web/pkg-release`，按 `bundle_budget_workbench` 检查真实下载体积；debug smoke
产物不能替代这条预算。

组件质量线同样以参考应用为落点：新增产品组件至少要有键盘路径、语义、禁用态、
主题/缩放行为、示例和可失败测试；只在画廊里“看起来能用”不算完成。

2026-12-08 工作树验收：独立 manifest 上 fmt、9/9 单测、clippy `-D warnings`
与 wasm32 check 通过；Linux Xvfb 启动 `Y901 工作台` / `偏好设置` /
`任务检查器` 三个真实 X11 窗口；Workbench Web smoke 验证首帧语义、canvas
像素与 Ctrl+K 面板开关；完整 Web smoke 通过。Windows 三窗口纯视觉人工走查、
真实输入法/物理跨显示器和真人读屏仍是手工项；M4 未打 tag、未发布 0.13。

## 19. 语义色常量

`Theme` 额外提供 4 个**语义色方法**（不是槽位，`SLOTS` 仍为 8）：

| 方法 | 语义 | DARK | LIGHT |
|---|---|---|---|
| `info_color()` | 信息（蓝） | (0.36, 0.62, 0.96) | (0.16, 0.42, 0.76) |
| `success_color()` | 成功（绿） | (0.36, 0.80, 0.52) | (0.18, 0.58, 0.32) |
| `warning_color()` | 警告（黄） | (0.95, 0.78, 0.32) | (0.72, 0.56, 0.12) |
| `error_color()` | 错误（红） | (0.95, 0.38, 0.38) | (0.76, 0.18, 0.18) |

用于 `Alert`（左侧色条 + 蒙层）、`Badge`（压暗 0.62 作实底）、`ErrorState`（图标与标题）。
`Alert(Error)` 与 `ErrorState` **共用 `error_color()`**，避免同屏出现两种"错误红"。

另外两个派生色也改为**按主题插值**（自动适配，不再写死）：

- `muted_text_color()`：`text` 前景向 `panel` 背景插值 35%
- `divider_color()`：`panel` 背景向 `text` 前景插值 12%
- `is_dark()`：按 `panel` 背景亮度判定，供上述方法分支

### WidgetStyle 的边界（容器型 vs 语义型）

`WidgetStyle` **只覆盖容器型视觉表面**：`bg` / `bg_to` / `radius` / `border`。
它**不覆盖语义色** —— `Switch` 的轨道色、`ErrorState` 的红、`EmptyState` 的灰都来自 `Theme`，
因为它们必须随 DARK/LIGHT 自动适配；要换这些颜色请改 `Theme`，而不是传 `WidgetStyle`。

已提供 `.style()` 的两个示例：`Alert`（底色调 + 圆角）、`Table`（表头底色）。
`Badge` / `ComboBox` 同样支持；`Popover` **不支持** —— 它自身不渲染任何像素（内容由 popup 层绘制）。

## 20. 验证纪律：必须在 clean 工作区上跑

`cargo check` / `cargo test` / `cargo clippy` 的 exit code **只有在 `git status --short` 为空时才可信**。

为什么：编译器看的是**工作区**，不是 HEAD。工作区里未提交的文件可以提供 HEAD 上**不存在的符号**，
于是"编译通过"是假象；等那个文件被移除，HEAD 就编译不了了，而问题会潜伏很多个 commit。

**实例**：`5d71b48` 提交时，工作区残留着并发进程的 `snapshot.rs`（含 `SnapshotOneshot`），
`examples/badge.rs` 里也带着调用 → 当时的 `cargo check` 报 exit 0；
并发进程撤走自己的文件后，**HEAD 连续 5 个 commit 都编译失败**，直到 `2764e08` 回滚才恢复。

**做法**：
1. 提交前先 `git status --short`，非空就先 stash / commit，再验证；
2. 三项验证（check / clippy / test）都**显式打印 exit code**，不要用"数 `test result: ok` 行"代替——
   编译失败打印的是 `error[E…]`，永远匹配不到 `FAILED`，求和会给出一个**看似合理**的数字；
3. 怀疑时用 `git stash` 后再跑一次，对比两次结果。

### 判据完整性

任何"通过 / 失败"的判断，都必须用**唯一可判定的信号**：exit code、排他颜色、完整的变量语义。
不得用局部证据（求和、单行匹配、变量名猜测）代替。

已经踩过的三次同类错误：

| 错误 | 当时的判据 | 为什么不完整 |
|---|---|---|
| Badge 采样误判 | "橙色像素 = 被覆盖的徽标" | 同排 Warning 徽标本来就是橙色，**颜色不唯一** |
| "838 用例全绿" | 求和 `test result: ok` 行 | 编译失败只打印 `error[E…]`，**求和对它完全盲** |
| ComboBox 占位色 | 看到 `TextStyle::fg(muted)` 就判定已区分 | 变量名是 `astyle`（**箭头**样式），文本仍用 `text_fg` |

共同点：**用一个"看起来对"的局部信号，替代了"唯一能判定"的完整信号**。
`$LASTEXITCODE`、`git status` 是否为空、变量实际被谁使用 —— 这些才是完整判据。
