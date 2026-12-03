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
let panes = SplitView::horizontal("split", Box::new(left), Box::new(right)).ratio(0.3);

// 下拉菜单（Overlay 层）
let mut menu = Menu::new("menu").items(vec!["Open".into(), "Quit".into()]);
menu.open(); // 键盘 Down/Up 移动高亮，Enter 触发

// 对话框（Modal 层）
let mut dlg = Dialog::new("dlg", "Confirm")
    .push(Box::new(TextLabel::new("body", "Sure?")))
    .buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
dlg.open();
```

**宿主约定**：Menu / Dialog 需要全屏宿主才有"点外部关闭/吞噬"的几何依据，
用 `Stack`（所有子节点同尺寸）把它们放在最外层。

## 9. 语义树与查询（网关已移除）

去 AI 阶段把 `y901-agent` / `y901-mcp` 从工作区物理删除：RPC、MCP、Token / 作用域 / 脱敏那一层不再存在。
保留在 `y901-ui` 内的是**语义树**本身——`Semantics`（label / value / state / actions / role）、
`query` 选择器、有效 revision 与语义面哈希。它们服务的是"外部工具/自动化读界面"，
默认 `exposed_to_ai = false`，组件必须显式 `.exposed(true)` 才会出现在语义输出里。
`UiTree::node_semantics(id)` 可读取真实节点（含浮层）的当前语义；自动化或调试工具
应先核对 `actions` 白名单，再通过 `dispatch_to` 投递，不应把任意动作名直接交给控件。

## 10. 测试

```
cargo test --workspace          # 工作区测试（测试数量以 scripts/test-count.ps1 为准）
cargo build --workspace         # 零警告
cargo clippy --workspace --all-targets   # 警告必须为 0（建议直接用 scripts/gate.ps1） 零警告
scripts/test-count.ps1          # 唯一可信的计数方式（把输出写文件再解析）
scripts/linux-verify.sh         # Linux 交付前验收：x11 check/golden/real_window + 字体敏感用例
scripts/test-doc-numbers-check.ps1  # 变异测试：证明 doc 数字检查器真的会抓漂移（gate 已接入）
```

`gate.ps1` 只在 Windows 宿主上跑；`#[cfg(unix)]` 代码与 X11 运行时只能靠
`scripts/linux-verify.sh`（或 CI 的 `xvfb-run`）覆盖，两者的证据都要附在发布记录里。
Windows 工作区测试运行记录（2026-12-03 复测）为 1645 项通过、77 项忽略（229 个测试目标）。
Linux 2026-12-03 记录为 1606 项通过、40 项忽略（229 个测试目标，见 `docs/evidence/linux-numbers.txt`）。

绝大多数测试无需窗口/GPU：布局、事件路由、裁剪命中、语义树、`query` 选择器、
图集打包、revision 语义面哈希都能在 CI 里跑。

设备重建相关的真机回归包括 `rebuild_reuploads_atlas`（图集重传）与
`device_rebuild_image_tests` 的两条用例（同一 `TextureId` 的图片像素、共享纹理
引用计数/CPU 阴影）。无显卡权限时它们会打印 `[skip]` 并返回。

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
与开发者探针分别暴露 `gpu_execute` 不可测原因、CPU/GPU 阶段、实例/批次/
图集上传字节和当前渲染器状态。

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
Win32 应用可以显式开启“越界时使用独立顶层窗口”：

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
- 鼠标事件从表面局部坐标换算回主窗口客户区坐标，再回灌同一棵树；
- Win32 原生表面复用窗口内浮层的“围绕中心缩放 + 淡入”开启动画；X11 首切片
  按当前帧直接绘制，不承诺跨表面动画与 Win32 完全一致；
- 主窗口失焦时只关闭原生浮层；窗口移动、缩放和 DPI 变化后每帧重新跟位；
- 表面创建或绘制失败时自动回退窗口内 Overlay，不终止应用；
- X11 尚未实现键盘 grab、独立键盘焦点与独立无障碍窗口；键盘和 IME 焦点继续
  留在主窗口。Web 尚未实现原生表面，开启选项也继续走窗口内 Overlay。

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

| API | 作用 |
|---|---|
| `len(n)` / `set_len(n)` | 总行数（\`set_len\` 返回是否变化） |
| `painter(f)` / `set_painter(f)` | 行绘制回调 `FnMut(usize, Rect, &mut dyn RenderCtx)` |
| `visible_range()` | 当前可见区间 |
| `row_rect(i)` / `invalidate_row(i)` | 单行屏幕矩形（已裁到可见区） |
| `stick_to_bottom` / `scroll_to_end` / `is_at_bottom` | 粘底（日志/聊天） |
| `scroll_to_row(i)` | 滚到指定行 |
| `from_strings(id, items)` | 便利构造：纯文本行（数据被捕获在回调里，**不进**字段） |
| `row_at(pos)` | 屏幕坐标命中的行下标（已考虚滚动） |
| `set_row_height_provider(f)` | 动态行高（聊天气泡/折叠行）；不设则用固定值 |
| `row_height_at(i)` | 某行高度（至少 1px） |
| `clear_row_height_provider()` | 回到固定行高 |

动态行高的实现：内部维护 `prefix[i] = 前 i 行高度和`，
`row_rect`/`row_at`/`visible_range`/`scroll_to_row` 全部走二分查找
（O(log n)）。提供者变更（`set_row_height_provider`）会作废前缀和，
下一次 `measure`/`arrange` 重算。

行**不再是子节点**：`children()` 为空，命中/标脏用 `row_rect`。
代价是每行没有独立的语义节点；因此 `semantics()` 只报
`rows/offset/first_visible/selected` 四个属性。若需逐行语义，用普通容器 + 子控件。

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

六个组件**不持有应用逻辑**，只表达"发生了什么"。事件通过 `Command` 发出，
由应用层（`Host::command`）或另一个节点（`Command::Node` → `UiEvent::Action`）接收。

| 组件 | 构造/配置 | 发出的命令参数 |
|---|---|---|
| `Switch` | `.command(Command)` | `args = bool`（切换后的状态） |
| `Alert` | `.on_dismiss(Command)` | `args = null` |
| `Table` | `.command(Command)` | `args = {"row": usize}` |
| `EmptyState` | `.action(label, Command)` | `args = null` |
| `ErrorState` | `.action(label, Command)` | `args = null` |
| `ComboBox` | `.command(Command)` | `args = {"index": usize}` |

```rust
use y901_ui::{Command, json::Json};

let sw = Switch::new("wifi", false)
    .command(Command::app("settings:wifi", Json::Null));
```

两条路由（互不影响）：

- `Command::App { name, args }` → `Host::command`（应用自己解释 `name`）
- `Command::Node { target, action, args }` → 树按 `target` 投递 `UiEvent::Action`，
  **组件之间无需互相认识**

组件侧发命令用 `EventCtx::emit_command`；`Command` 没有 `with_args`，
需要替换参数时用 `y901_widgets::command_with_args(&cmd, args)`（重建，不改框架定义）。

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
