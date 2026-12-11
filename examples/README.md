# Y901 examples

这里收录的是**框架内部示例**，用于验证控件、布局、输入和平台路径；不要把它们当成
新项目脚手架。新项目请从 [`templates/y901-app`](../templates/y901-app/README.md)
开始。

所有命令都在仓库根目录执行。

## 参考应用

| 示例 | 命令 | 重点 |
|---|---|---|
| `workbench` | `cargo run --manifest-path examples/workbench/Cargo.toml` | 独立 Cargo 工程，只依赖 `y901` 公开 API；三窗口会话 + CommandPalette/Table/Toast/DatePicker |

`examples/workbench` 不是内部测试示例，而是可复制成新项目的参考应用：
桌面三个窗口、Web 单窗口降级、共享业务模型与运行期开/关/聚焦窗口。
构建、快捷键与 Web 步骤见
[`examples/workbench/README.md`](workbench/README.md)。

## 最小入口

| 示例 | 命令 | 重点 |
|---|---|---|
| `y901` facade hello | `cargo run --example hello -p y901` | 只依赖 `y901` 一个 crate |
| shell hello | `cargo run -p y901-shell --example hello` | 直接使用 `y901-shell` |
| shell hello world | `cargo run -p y901-shell --example hello_world` | 最小窗口 + 运行时生命周期 |
| 端到端 demo | `cargo run -p y901-shell --example app_demo` | 组合页面和真实事件路径 |
| M3 产品组件综合 | `cargo run -p y901-shell --example product_components` | CommandPalette + Toast + DatePicker + 可编辑 Table |

## 最小自定义 Widget

真实可编译文件：[`crates/y901-shell/examples/custom_widget.rs`](../crates/y901-shell/examples/custom_widget.rs)。
运行：

```bash
cargo run -p y901-shell --example custom_widget
```

自定义控件只需要实现 `Widget` 的布局、矩形和绘制契约；不修改框架 crate，也不依赖
某个平台后端。最小叶子控件通常实现 `id`、`measure`、`arrange`、`rect`、`render`，
需要读屏器识别时再补 `semantics`。下面是从该示例抽取的核心结构：

```rust
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, Pos, Rect, RenderCtx, Role, Semantics, Size, TextMetrics, TextStyle,
    Widget,
};

struct StatusCard {
    id: String,
    label: String,
    accent: Color,
    rect: Rect,
}

impl Widget for StatusCard {
    fn id(&self) -> &str { &self.id }
    fn role(&self) -> Role { Role::PANEL }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        let style = TextStyle::fg(Color::WHITE).size(18.0);
        let text = metrics.measure_text(&self.label, &style);
        constraints.constrain(Size::new(text.w + 32.0, 72.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect { self.rect }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let style = TextStyle::fg(Color::WHITE).size(18.0);
        ctx.fill_round_rect(self.rect, self.accent, 14.0);
        let text = ctx.measure_text(&self.label, &style);
        let x = self.rect.x + (self.rect.w - text.w) * 0.5;
        let y = self.rect.y + (self.rect.h - ctx.line_height(&style)) * 0.5;
        let _ = ctx.draw_text(Pos::new(x, y), &self.label, &style);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true).label(self.label.clone())
    }
}
```

把它放进任意 `Flex`/`Stack` 容器即可：`Box::new(StatusCard { ... })`。测量与绘制必须
使用同一份 `TextStyle`，否则布局和像素会出现偏差；交互控件再实现 `event`，并通过
`EventResult::Redraw` / `Relayout` 声明失效。

## 控件与页面

| 示例 | 命令 | 重点 |
|---|---|---|
| 静态页面 | `cargo run -p y901-shell --example static_page` | 排版、颜色、圆角、设置页 |
| 组件全家桶 | `cargo run -p y901-shell --example component_gallery` | MenuBar、SplitView、RadioGroup、TooltipHost、ScrollView、ContextMenu |
| 表单字段 | `cargo run -p y901-shell --example form_field` | `FormField` + 聚合校验 |
| 表格 | `cargo run -p y901-shell --example table` | 多选、多键排序、列宽、过滤 |
| 列表 | `cargo run -p y901-shell --example list_view` | 虚拟列表、多选、实时过滤 |
| 树 | `cargo run -p y901-shell --example tree_view` | 层级导航、虚拟化、键盘操作 |
| 计数器 | `cargo run -p y901-shell --example counter` | Host 状态与 `Command::App` |
| 一次性任务 | `cargo run -p y901-shell --example ui_task` | `Timer` / `UiTask` 启动、取消与到期命令 |
| 文本区 | `cargo run -p y901-shell --example text_area` | 多行编辑与光标 |
| 图片 | `cargo run -p y901-shell --example image_gallery` | PNG/纹理路径 |
| 多窗口 | `cargo run -p y901-shell --example multi_window` | `run_many` |
| 弹层 | `cargo run -p y901-shell --example popover` | 窗口内浮层 |
| 组合框 | `cargo run -p y901-shell --example combo_box` | 选择控件 |
| Alert | `cargo run -p y901-shell --example alert` | 四种反馈状态 |
| Badge | `cargo run -p y901-shell --example badge` | 小尺寸状态标记 |
| 空状态 | `cargo run -p y901-shell --example empty_state` | 空数据反馈 |
| 错误状态 | `cargo run -p y901-shell --example error_state` | 错误反馈 |
| 骨架屏 | `cargo run -p y901-shell --example skeleton` | 加载骨架 |
| Spinner | `cargo run -p y901-shell --example spinner` | 动画 Tick |
| 开关 | `cargo run -p y901-shell --example switch` | 布尔控件 |

## 文本、无障碍与内部基准

| 示例 | 命令 | 重点 |
|---|---|---|
| shaped 文本 | `cargo run -p y901-shell --features shaping --example text_i18n` | Arabic/Hebrew/Devanagari/emoji/bidi |
| 无障碍 demo | `cargo run -p y901-shell --features a11y --example a11y_demo` | 语义树桥接 |
| IME 双文本框验收 | `cargo run -p y901-shell --features a11y --example ime_acceptance` | 两个单行 `TextInput`，供 Win32 真实微软拼音 A→B 切焦矩阵使用 |
| 原生调试 probe | `cargo run -p y901-shell --features desktop-debug --example native_debug -- --stats` | `DebugProbe` 统一快照；需桌面会话，见 [runbook](../docs/runbooks/win32-debug.md) |
| 原生 Inspector overlay | `cargo run -p y901-shell --example native_inspector --features devtools` | F12 打开业务树外 overlay；F2 或右上角 `Export JSON` 导出脱敏诊断包（示例同时写文件并复制剪贴板）；最近帧 p99/慢帧/阶段三态/阶段占比/最近 action 脱敏摘要；关闭无分配、Close/SessionEnd 复位；Win32 真实窗口、X11 Xvfb/llvmpipe 与 Chrome 28 阶段 PASS，不是真实 WM/物理 GPU 验收；见 [runbook](../docs/runbooks/win32-debug.md) |
| 哈希基准 | `cargo run -p y901-ui --example hash_bench` | 内部基准，不是普通 UI 示例 |

Web 验收页面位于 [`www/`](../www/)，由 `scripts/web-build.ps1` 重建 `www/pkg`。
开发者诊断从 [`www/debug.html`](../www/debug.html) 开始；ARIA 验收页是
[`www/a11y.html`](../www/a11y.html) 与 [`www/a11y-form.html`](../www/a11y-form.html)。
模板的 Web 入口、构建、smoke 与排障见 [`docs/runbooks/web.md`](../docs/runbooks/web.md)。

平台环境、日志和常见故障：

- [Windows](../docs/runbooks/win32.md)
- [Win32 native debug](../docs/runbooks/win32-debug.md)
- [Linux/X11](../docs/runbooks/x11.md)
- [Web](../docs/runbooks/web.md)
