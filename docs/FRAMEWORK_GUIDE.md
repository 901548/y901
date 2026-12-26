# Y901 开发指南

本文面向使用 Y901 开发应用或自定义控件的开发者。历史案例和完整测试记录保存在
Git 标签 `v0.14.0`。

## 1. 建立项目

```bash
cargo run --manifest-path templates/y901-app/Cargo.toml
```

或依赖 crates.io 版本：

```toml
[dependencies]
y901 = "0.15.0"
```

`0.15.0` 已发布到 crates.io（上一版 `0.14.0`）。验证尚未发布的工作树改动时，
请使用 path/git 依赖。

常用 feature：

```toml
y901 = { version = "0.15.0", features = ["shaping", "a11y"] }
```

## 2. 声明式应用层（v1）

`y901::app` 是实验性的声明式入口。它用 `App + Msg + Element` 描述应用，
内部仍构建 retained-mode 的 `Widget` / `UiTree`。`0.15.0` 首次提供该层，
但在 1.0 前不承诺完整 API 稳定性；完整行为、状态迁移规则和限制见
[APP_LAYER.md](APP_LAYER.md) 与 [API_STABILITY.md](API_STABILITY.md)。

本节示例对应当前源码；`y901::app` 自 `0.15.0` 起提供，`0.14.0` 不包含该 API。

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

这条路径中，控件命令经 `AppHost::command` 转成 `Msg`，`Cx::send` 再把消息排入
下一轮 `Host::idle`；消息处理完后默认重建整棵根树。需要直接操作控件树、弹层、
异步唤醒或细粒度更新时，继续使用下面的 retained-mode API。

## 3. Retained-mode 最小应用

```rust
use y901::prelude::*;
use y901::ui::{Command, Edges, Flex};

struct AppHost {
    clicks: u32,
}

impl Host for AppHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, .. } = &cmd else {
            return false;
        };
        if name != "app.click" {
            return false;
        }
        self.clicks += 1;
        if let Some(label) = tree.node_as_mut::<TextLabel>("label") {
            label.set_text(format!("Clicked {}", self.clicks));
        }
        tree.invalidate_all();
        true
    }
}

fn build() -> UiTree {
    let root = Flex::column("root")
        .padding(Edges::all(24.0))
        .gap(12.0)
        .push(Box::new(TextLabel::new("label", "Not clicked")))
        .push(Box::new(
            Button::new("button", "Click")
                .on_click("app.click", y901::ui::Json::obj()),
        ));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    let options = Options::new("Y901 app", 640, 360);
    y901::create_runtime().run(Box::new(AppHost { clicks: 0 }), Box::new(build), options)
}
```

原则：

- Host 持有业务状态。
- 控件只发 `Command`，不直接改业务对象。
- 状态或控件字段变化后，由调用方显式标记失效。

## 4. 应用状态与命令

推荐流程：

1. 控件事件产生 `Command::App { name, payload }`。
2. `Host::command` 校验参数并更新状态。
3. Host 更新相关控件字段。
4. 调用 `tree.invalidate(id)` 或 `tree.invalidate_all()`。
5. 尺寸变化时调用 `tree.mark_layout_dirty(id)` 或 `tree.request_layout()`。

结构性树变化由框架自动请求布局；普通 `set_*` 不自动标脏，这是分层设计。

## 5. 自定义 Widget

最小叶子控件通常实现：

```rust
use y901_ui::layout::LayoutCache;
use y901_ui::{Constraints, Pos, Rect, RenderCtx, Role, Semantics, Size, TextMetrics, Widget};

struct StatusText {
    id: String,
    text: String,
    rect: Rect,
}

impl Widget for StatusText {
    fn id(&self) -> &str { &self.id }
    fn role(&self) -> Role { Role::LABEL }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        let measured = metrics.measure_text(&self.text, &Default::default());
        constraints.constrain(Size::new(measured.w, measured.h))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let _ = ctx.draw_text(
            Pos::new(self.rect.x, self.rect.y),
            &self.text,
            &Default::default(),
        );
    }

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true).label(self.text.clone())
    }
}
```

真实控件应保存 `arrange` 给出的矩形，并在 `render` 中使用它。不要同时维护两个不一致的
布局来源。

### 5.1 Widget Contract 矩阵

第三方控件只通过 `y901_ui::Widget` 公开 trait 与 `EventCtx` / `RenderCtx` /
`TextMetrics` / `Semantics` / `MountCtx` 交互，不依赖内部树结构或私有模块。

| 契约 | 实现方必须做到 | 框架保证 |
|---|---|---|
| Identity | `id()` 在树内唯一且挂载后稳定；`role()` 与语义角色一致 | 按 id 索引、命中、命令路由与焦点定位 |
| Layout | `measure` 只计算尺寸、不修改外部状态；尊重 `Constraints`；`arrange` 保存最终矩形；非有限输入安全退化 | 通过 `LayoutCache` 去重、脏标记与 DPI 变化重测 |
| Paint | 只使用 `RenderCtx` 的图元与 `ctx.theme()` 令牌；尺寸按 `ctx.scale()` 缩放；不越过声明的 `clip()` | 自动应用祖先裁剪与节点裁剪，不要求控件手写 clip 栈 |
| Event | 拒绝禁用输入；拖拽控件在按下时 `set_pointer_capture`、结束时释放；仅在有效松手时提交；处理 `pointer_capture_lost` | 目标/捕获路由、hover 维护、两阶段捕获+冒泡、指针取消不合成点击 |
| State | 程序侧 `set_*` 不伪造用户输入命令；用户输入与无障碍动作走同一通知出口；同值不重复通知 | `save_state` / `restore_state` 按 id 收集迁移，缺失或类型不匹配安全忽略 |
| Focus | `focusable()` 表示可接收焦点，不等于当前持有；通过 `UiEvent::Focus(bool)` 更新视觉；焦点环区分来源（`:focus-visible`） | Tab 遍历、焦点作用域、模态约束、关闭浮层后焦点归还 |
| Accessibility | 提供非空可读 label（不要拿内部 id 顶替）；同步 `disabled` / `selected` / `checked` / `expanded` / `value`；虚拟行通过 `a11y_virtual_*` 映射回真实控件 | 把语义合成到平台桥；虚拟子节点纳入无障碍树但不污染 RPC 树 |
| Disabled | 控件自身在 `event` 中检查 disabled 并保持状态不变；`is_disabled()` 与 `semantics().disabled` 一致 | 禁用节点及整棵子树不进入 Tab/焦点/指针捕获；交互事件在树层被拦截；滚轮可截断到外层已启用祖先 |
| Visibility | `is_open() == false` 或 `visibility() == Hidden` 时返回 `Relayout`；隐藏节点保留布局占位与挂载状态，但不绘制、不命中、不可聚焦、不接收事件、不参与拖放/捕获/语义/调试查询 | 可见性翻转后重建 paint order 与命中索引，并标脏旧、新矩形；整棵子树随隐藏祖先一起失效 |
| Lifecycle | `on_mount` 申请资源；`on_unmount` 自底向上释放；纹理用 `release_textures` 申报；容器实现 `children_mut_for_traversal` 让框架遍历隐藏子节点 | 卸载、替换根、弹层关闭、树析构保证恰好一次卸载与纹理释放 |

### 5.2 扩展 API 兼容规则

- `Widget` 是 **Level 2 Widget Extension API**；新增 trait 方法必须提供默认实现，
  不得在次要版本中把可选方法改成必需方法。
- `#[doc(hidden)] pub` 仍属于公开 API，受同样的兼容性约束；内部实现应保持私有，
  不要通过重新导出或隐藏文档规避 SemVer。
- 扩展 API 不得要求第三方控件访问 `UiTree` 的私有字段、弹层挂载时机或事件派发内部阶段；
  需要这些能力时由框架通过 `EventCtx` / `Widget` 钩子提供。
- `EventResult` 语义固定：`Ignored` 继续冒泡，`Handled` 阻止冒泡，`Redraw` 仅标脏，
  `Relayout` 触发重新布局；hover 等纯绘制变化不得返回 `Relayout`。
- 控件内部状态迁移类型保持私有；`restore_state` 必须容忍类型不匹配与缺失。
- 现有控件（Button/Checkbox/Radio/Slider/Switch/Tabs/ComboBox/Menu/Dialog 等）的行为矩阵
  是扩展控件的参考实现：hover、press、release、disabled、focus、keyboard、pointer capture、
  accessibility、High DPI 与 theme 必须同时成立。

## 6. 布局

- 使用 `min_content` / `max_content` 表达内在尺寸。
- 文本控件的高度应由行盒回填。
- 不要把字符数乘固定宽度写死到控件里。
- Flex/Grid 的 gap、padding、border 必须进入测量。
- DPI 变化时重新测量，不要复用未经缩放的缓存。

长文本容器的验收标准：缩放窗口时不裁字、不重叠、不出现负宽度。

## 7. 文本

默认 `CellGridEngine` 保持等宽兼容。需要比例排版时启用 `shaping`：

```toml
y901 = { version = "0.15.0", features = ["shaping"] }
```

要求：

- 光标只能落在字素簇边界。
- Home/End 作用于当前视觉行。
- 跨行选区每行返回独立矩形。
- 点击定位通过 `cluster_at`，不要按 UTF-8 字节猜。
- 布局缓存键必须包含字体、字号、feature、文本和宽度约束。

详见 `TEXT_PIPELINE.md`。

## 8. 弹层与焦点

- 窗口内浮层使用 `UiTree::popups`。
- 原生桌面弹层由平台后端提供，浏览器仍以窗口内浮层为准。
- 打开弹层时保存当前焦点，关闭时归还。
- 模态层必须阻止下层命中测试。
- `Esc`、`Enter` 和方向键路径必须可预测。

## 9. 无障碍

启用 `a11y` feature 后，`Widget::semantics` 会进入平台桥：

- 为可交互控件提供非空名字。
- 值变化时更新 `Semantics`。
- 不要向隐藏 ARIA 镜像复制密码或敏感输入内容。
- 虚拟列表/表格/树要暴露活动项和选中状态。

## 10. Web

```powershell
rustup target add wasm32-unknown-unknown
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
python -m http.server 8000 --directory www
```

入口：

- `www/index.html`
- `www/debug.html`
- `www/a11y-form.html`

调试构建使用 `-DevTools`，生产发布不要启用。详见 `WASM.md` 和 `runbooks/web.md`。

## 11. 调试

- 原生：启用 `desktop-debug` / `devtools`，使用 `DebugProbe` 读取完成帧快照。
- Web：`www/debug.html` 提供统一快照、语义树查询和有界 action trace。
- 静态检查：`cargo check --workspace --all-targets`。
- 零 C 守卫：`cargo test -p y901-shell --test no_c_deps`。

## 12. 提交前检查

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test -p y901-shell --test no_c_deps
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
```

发布前额外运行：

```powershell
pwsh -NoProfile -File scripts/check-packaging.ps1
```

不要在 `main` 提交测试日志、截图、设备证据或一次性验收脚本。
