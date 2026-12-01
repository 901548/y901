# Y901 v0.7.0 发布说明

> 版本：`0.7.0` · 上一版：[`RELEASE_NOTES_v0.6.0.md`](RELEASE_NOTES_v0.6.0.md)（2026-11-29 已发布）
>
> **状态：已于 2026-12-01 发布。** crates.io 上 12 个 crate 均为 `0.7.0`；
> 破坏窗口见 [`PLAN_0.7.0.md`](PLAN_0.7.0.md)。

## 为什么是 0.7.0

`0.6.0` 因为 `NodeInfo` 加字段破坏过一次。根因是**公开字段结构体**：
`Options` / `FontConfig` 的字段全是 `pub`，外部用字面量构造 —— 于是**每加一个字段都是一次破坏**。
这一版把它们收成"私有字段 + 构建器 + 只读访问器"，这个坑从此不再反复收费。

## 破坏性

```text
struct_pub_field_missing       y901_runtime::Options / FontConfig 的 pub 字段不再公开
struct_pub_field_now_doc_hidden（同一改动的另一条分类）
```

`cargo semver-checks` 对 `v0.6.0` 只报这两条，都是**同一个改动**（字段私有化），没有其它意外破坏。

### 同一未发布版本内追加的公开 API 变化

Web 的 W3/W4 收尾又动了一次公开事件类型；`0.7.0` 尚未发布，因此并入同一破坏窗口，
不额外升版本：

- `RawEvent::KeyDown` 新增 `repeat: bool`；
- 新增 `RawEvent::KeyUp`；
- `RawEvent::FileDrop` 与 `UiEvent::FileDrop` 新增 `files: Vec<DroppedFile>`；
- `UiEvent` 新增 `KeyRepeat` / `KeyUp`；
- `y901_ui::Semantics` 新增公开字段 `modal: Option<bool>` 与 `.modal(bool)`：用于声明
  对话框的 ARIA `aria-modal`，AccessKit 同步 `set_modal()`；默认 `None` 表示不声明。
- `y901_a11y::aria::AriaNode` 新增 `text: String`：普通 `textbox` 的可访问值改由
  文本内容表达，`aria-valuetext` 只保留给范围型角色。
- 新增 `y901_a11y::aria::dom_id()`：把任意 Y901 节点 id 编码成稳定、HTML 安全的 DOM id；
  纯新增函数，不破坏现有调用。

`RawEvent` / `UiEvent` 都不是 `#[non_exhaustive]`，穷尽匹配或按字面量构造的下游会编译失败。
迁移：键盘重复按 `repeat` 区分 `Key` / `KeyRepeat`；需要释放语义时处理 `KeyUp`；
文件拖放同时读取 `paths`（桌面）与 `files`（浏览器元数据）；直接构造 `AriaNode` 的下游
需补 `text` 字段，通常应消费 `to_aria_tree()` 的输出而不手写该结构。

### 同一未发布版本内的 Web 无障碍增强

- ARIA 镜像节点现在都带稳定 `id`，并映射 `aria-activedescendant` /
  `aria-labelledby` / `aria-describedby`；悬空引用会省略。
- 真实焦点所在的 IME `<input>` 增加只读焦点代理：`aria-label` + `aria-description`
  同步当前控件的名字与“角色/当前值”摘要。代理**不复制原生 value、不改 role、
  不额外调用 `focus()`**，敏感值只显示已隐藏。
- `sensitive=true` 的 ARIA 出口统一脱敏：textbox 只写“敏感内容已隐藏”，范围型角色
  不输出 `aria-valuenow`；焦点代理不读取敏感节点的 text / 数值属性。验收页用真实
  密码模式在 Chrome 中验证隐藏 DOM 泄漏计数为 0。
- Web canvas 将 `Tab` / `Shift+Tab` 交给 `UiTree` 的焦点序列处理并阻止浏览器默认
  跳转，真实焦点始终留在 `y901-ime`；Chrome 实测
  `user-in → pass-in → port-in → secret-note → port-in`，ARIA 镜像、IME 代理与
  AX 焦点逐步同步。
- 表格获得可访问名称后，Web 焦点代理会解析 `aria-activedescendant`，在
  `aria-description` 中报告“表格；当前单元格：…”；敏感目标只报固定占位。
  Chrome 实测 `ArrowRight / ArrowDown / Home / End` 的活动格序列与
  AX `activedescendant` 目标逐步一致。
- `Table` 容器额外把“当前单元格：第 N 行，第 M 列”写进语义 `description`
  （不含单元格内容）。`accesskit_windows 0.35` 仍未映射 AccessKit 的
  `active_descendant`，但会把 description 映射成 UIA FullDescription 并在变化时
  发 PropertyChanged；这是 Windows 上可验证的位置兜底，不冒充真正的
  UIA active-descendant。NVDA 是否主动播报该属性变化仍需人耳确认。
- 修复 `UiTree::set_focus` 只返回 `Redraw`、却不标脏旧/新焦点节点的问题。该缺陷会使
  框架内 Tab 遍历在 Web 上整帧 `Skipped`，像素与 ARIA 镜像停在旧焦点；现在焦点真正
  变化时两侧节点都会进入脏区。
- 真实无头 Chrome 已验证 42 个镜像节点 / 42 个唯一 id、活动格引用目标存在、
  AX 焦点 `textbox/用户名` 描述 `当前值：adminZ`、原生 value 为空。
- `aria-roledescription` 的非 ASCII 值在 Chrome CDP AX 属性中实测会乱码，
  因此角色提示统一进入 `aria-description`，不依赖该属性。

### 同一未发布版本内的控件增强

- `TextArea` 新增 `password(bool)` / `set_password(bool)`。正文与 IME 预编辑串
  逐码点画 `*`，`Semantics::value` / `state("text")` 同步打码并设置
  `sensitive=true`；软换行、光标、选区与点击命中都按掩码字符宽度计算，
  `text()` 仍返回原文供 Host 提交。
- 新增 6 条 `text_area_password` 控件测试；Web 验收页同时覆盖单行与多行敏感值，
  两个已知明文在隐藏 DOM / AXTree 中的泄漏计数均为 0。
- `ListView` 新增 `.row_labeler(|index| label)`，让不持有业务数据的虚拟行进入
  无障碍树时仍有可访问名称；可见项同时输出 `posinset` / `setsize`，无选中时
  不再生成悬空活动项。
- `TreeView` 选中项输出标准 `aria-selected`；无选中时省略悬空
  `aria-activedescendant`。
- `Tabs` 支持显式标签栏可访问名称与 `Home/End`；选中变化现在返回 `Redraw`，
  修复 Web 内部选区已变但因为没有脏区而不推帧、ARIA 镜像停在旧页签的问题。
  `tab_list` 映射为 ARIA `tablist`，焦点代理报告“标签栏；当前标签页：…”。
- 浮层打开后会把焦点交给内部第一个可聚焦控件，键盘 / 文本 / 动作事件路由到该控件；
  关闭时焦点还给触发器。非模态浮层取得焦点但不限制 Tab，模态浮层仍把 Tab 循环锁在内部。
- ComboBox 弹层导出 `listbox` / `option` 与活动后代；MenuBar 菜单标题导出
  `menuitem`。`ListBox` / `ListBoxOption` 同步进入 AccessKit 与 ARIA 映射。
- 修复 ComboBox 键盘选中不回写：浮层关闭恢复 `Focus(true)` 时立即吸收共享选中值并
  发出命令，不再依赖 Web rAF 不会广播的 `Tick`。Menu 的 Enter 统一走
  `commit_selection()`，回调、命令和关闭只触发一次。
- Web smoke 增加 CDP 单触摸 e2e：`Input.dispatchTouchEvent` 的 touchStart /
  touchMove / touchEnd 经 Pointer Events 转成 MouseDown / MouseMove / MouseUp，
  并验证 TextInput 聚焦；`y901_event_probe()` 同步增加鼠标计数。
- wasm 演示页的 `TextInput` 注入同一个 `WidgetClipboard::system()`，此前默认
  `NullClipboard` 导致真实 Ctrl+C 不写系统剪贴板；CDP 现在用带 Ctrl 修饰键的真实
  键盘序列验证 Y901 ↔ 外部输入框双向复制粘贴，并新增双指触摸断言：第二根手指
  不会产生第二套主指针事件。
- Web 无头 Chrome smoke 扩为全量场景，新增 `www/collections.html` / `www/tabs.html` /
  `www/composites.html` / `www/overlays.html` 与 CDP `collections` / `tabs` /
  `composites` / `overlays` 模式，真实验证 TreeView、ListView、Tabs、ComboBox、
  MenuBar 的方向键与 Enter、触摸 pointer 事件，以及 ContextMenu / Dialog 的 Enter、Esc、
  `aria-modal`、焦点陷阱与关闭后的焦点恢复；每步核对 IME 代理摘要及
  AX `activedescendant` 同步。
- `collections` 模式还验证 TreeView 的展开/折叠、ListView 的可访问项名与
  `posinset/setsize`，并逐步核对 IME 代理摘要与 AX 活动项。

### 同一未发布版本内的 Web 运行时增强

- `WasmWindow::set_fullscreen` 不再是 trait 默认的空实现：进入调用
  `canvas.requestFullscreen()`，退出调用 `document.exitFullscreen()`。
  无用户手势（`navigator.userActivation.isActive=false`）或
  `document.fullscreenEnabled=false` 时返回明确错误；异步 Promise 拒绝会挂
  `catch` 并写入可读状态，不再留下 unhandled rejection。
- 新增 `y901_set_fullscreen(bool)` 与只读 `y901_fullscreen_probe()`。
  真实无头 Chrome smoke 先断言无手势调用被拒绝，再通过按钮点击进入全屏、
  验证 `document.fullscreenElement` 指向 canvas，最后退出并确认清空。

### 迁移方式

```rust
// 之前
let options = y901_runtime::Options {
    title: "窗口".to_string(),
    width: 800,
    height: 600,
    theme: None,
    font: Some(y901_runtime::FontConfig { family: "JetBrains Mono".to_string(), size: 20.0 }),
    fullscreen: false,
};

// 之后
let options = y901_runtime::Options::new("窗口", 800, 600)
    .font(Some(y901_runtime::FontConfig::new("JetBrains Mono", 20.0)))
    .fullscreen(false);
```

只想要尺寸、标题用默认：`Options::sized(420, 240)`。
读字段改用访问器：`options.title()` / `width()` / `height()` / `theme_ref()` / `font_ref()` /
`fullscreen_enabled()`；`FontConfig` 用 `family()` / `size()`。

**仓库内 49 处调用点已全部迁移**，行为零变化（像素哈希 `0xF7455CCE7781A864` 不变）。

## 这次迁移是怎么做成的（记档）

前两次尝试都失败并已回滚：

1. **按大括号配对切块**：`if let ... { Options { ... } }` 这类嵌套让配对错位，切掉半段代码；
2. **收紧成正则**：全仓 59 处 `Options {`，只有 8 处格式规整。

成功的是**第三版**：写了一个够用的 Rust 词法扫描（识别字符串 / 字符字面量 / 行块注释，
只在代码区计数大括号），先干跑打印每一处改写，确认 49 处全部可转换、0 处跳过，再 `--apply`。
之后剩下的字段读取点由编译器逐条报出来（`E0616` / `E0451`），逐条改。

教训：**Rust 源码的批量结构改写要靠"认语法"的脚本，不能靠行/正则**；而且必须先在已提交的
干净树上干跑 + 可回滚（`git checkout -- crates`）。

## 兼容性检查

- `cargo semver-checks`（对 `v0.6.0`）：仅上述字段私有化两条；发布前已在包含
  `KeyDown.repeat` / `KeyUp` / `FileDrop.files` / `UiEvent` 新变体 /
  `AriaNode.text` / `dom_id` 的提交上重跑并通过；
- 像素哈希不变：本次没有任何绘制改动；
- Linux Xvfb 验收 11 步全过（golden 37、real_window 23+2 ignored、AT-SPI 59+1
  doctest、全量 workspace 1507 passed / 35 ignored / 225 targets）。

## 发布步骤

```powershell
cargo login
powershell -NoProfile -File scripts/gate.ps1
powershell -NoProfile -File scripts/check-release-readiness.ps1
powershell -NoProfile -File scripts/publish-crates.ps1
git tag -a v0.7.0 -m "Y901 v0.7.0" && git push origin v0.7.0
```
