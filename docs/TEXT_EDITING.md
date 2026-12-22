# 文本编辑指南（TEXT EDITING）

> 事实基线：workspace `0.15.0` 为**已发布**（crates.io `0.15.0`）。本文描述当前源码的文本编辑、光标、选区、撤销与 IME 契约；
> 文本 shaping 与字体见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md)，国际化见
> [I18N.md](I18N.md)，平台验收边界见 [PLATFORMS.md](PLATFORMS.md)。

文本编辑由三层组成：

```text
TextBuffer（y901-ui）        纯逻辑：UTF-8 文本、光标、选区、撤销、字素移动
    ▲
TextInput / TextArea（y901-widgets）
    控件：绘制、命中、按键、剪贴板、IME preedit、滚动与折行
    ▲
TextMetrics / shaped layout（y901-ui + y901-render）
    度量：比例/shaped 行盒、视觉 caret stops、Bidi 视觉区间
```

`TextBuffer` 不依赖渲染，控件在事件阶段没有 `TextMetrics` 时只能做保守的近似
排版；真实 shaped 位置在下一次 `measure`/`render` 校准。

## 1. 文本缓冲区（TextBuffer）

`TextBuffer` 位于 `crates/y901-ui/src/text.rs`。

### 1.1 不变量

1. `cursor` 与 `anchor` 永远落在**扩展字素簇边界**（不只是 UTF-8 char 边界）；
   越界或簇内部偏移会被向下吸附。
2. `anchor == cursor` 表示无选区；`selection()` 返回规范化的 `(min, max)`。
3. 所有编辑先替换选区，再写入新文本；连续输入按时间窗合并为一步撤销。
4. 文本总量上限为 `MAX_TEXT_LEN = 16 MiB`；超限写入按 UTF-8 边界截断，
   不会产生非法字符串。

### 1.2 光标与选区 API

- `set_cursor(byte)`、`set_selection(anchor, cursor)`、`select_all()`、
  `clear_selection()`；
- `move_left/right(extend)`、`move_word_left/right(extend)`、
  `move_line_start/end(extend)` 与 `select_word_at(byte)`；
- `selected_text()`、`has_selection()`；
- 词边界规则刻意简单、可预期：字母/数字/下划线成词，其余字符成界；不做
  语言相关词典分词，因此中文/无空格语言的 Ctrl+←/→ 行为是保守的。
- 逻辑行边界与 `wrap::paragraph_ranges` 共用同一组段落分隔符：LF、CR、CRLF、
  U+001C..=U+001E、U+0085、U+2028、U+2029。

移动与删除按字素簇进行：`e + ◌́`、Devanagari `कि`、emoji ZWJ/肤色/区域指示符
等按一个整体处理；阿拉伯语普通字母通常一字母一簇。

### 1.3 撤销、重做与事务

- 历史双上限：最多 200 步，且所有快照文本副本总字节不超过 4 MiB；
- 连续输入在 700 ms 窗口内合并为一步，光标移动/选区变化会打断合并；
- `undo()` / `redo()` / `can_undo()` / `can_redo()` / `undo_depth()` /
  `history_bytes()` / `clear_history()`；
- 事务 API：`begin_transaction()`、`commit_transaction()`、`abort_transaction()`、
  `in_transaction()`；事务可嵌套，提交时只入栈一个撤销步骤，中止恢复事务开始
  时的状态与选区。

### 1.4 编辑 API

`insert_str`、`insert_char`、`backspace`、`delete_forward`、
`delete_word_left/right`、`delete_selection`、`replace_text`、`cut`/`copy`/`paste`
（后两者在控件层通过 `Clipboard` 注入）均维护选区与撤销不变量。
`insert_str` 返回 `bool`，表示是否实际改变文本。

## 2. 控件：TextInput 与 TextArea

### 2.1 TextInput（单行）

`crates/y901-widgets/src/text_input.rs`：

- 单行编辑、光标闪烁、水平滚动跟随光标、占位提示、禁用态；
- `password(true)`：绘制、语义值和 IME 预编辑全部打码；`text()` 仍返回原文；
- 键盘：左右/Home/End、Ctrl/Word 移动、Shift 扩展选区、Ctrl+A、剪切/复制/
  粘贴、Enter 提交（不插入换行）、退格/Delete；粘贴中的换行会被规范化为单行；
- 指针：点击落点、Shift+点击扩展、拖拽选区、按平台双击时间窗选词；
- 提交/Ctrl+Enter/双击窗口等可覆盖；`on_change`、`on_submit`、
  `change_command`、`submit_command` 提供回调与命令出口；命令参数为
  `{"text","len","cursor","anchor"}`；
- 程序侧 `set_text`/`clear` 是外部同步，不触发 `on_change`，避免回写循环；
- `SearchField` 是 `TextInput` 的类型别名，复用同一编辑/IME/无障碍契约。

### 2.2 TextArea（多行）

`crates/y901-widgets/src/text_area.rs`：

- 多行、可选软换行（`wrap(bool)` + `wrap_mode(WrapMode)`：`Word` 按 UAX #14
  词边界、`Character` 只在字素簇边界硬切、`NoWrap` 等价于关闭软换行）、
  垂直/水平滚动、`rows` 影响默认高度；
- `tab_indents(bool)` 默认关闭：开启后 Tab 插入空格（`tab_width`），焦点离开
  改由 `Ctrl+Tab`；这是显式让权，应用需自行保证键盘可达性；
- 含字面 `\t` 的行按**行内像素位置**对齐到 `tab_width × cell_w` 的整数倍制表位，
  命中、选区、折行与绘制共用同一推进；`\t` 本身不交给后端绘制。这类行不做
  shaped/Bidi 排版（走 cell 路径），这是已知限制；
- `line_numbers(bool)`：左侧行号槽，续行不重复编号；点击/拖拽行号槽按完整
  逻辑行选择；
- `auto_indent(bool)`：回车继承当前行前导空格/制表符，不做语言感知缩进；
- 上下移动保持目标 x（`goal_x`），避免连续移动横向漂移；
- `Ctrl+Enter` 提交，普通 Enter 换行；同样支持回调与命令。

### 2.3 状态保持与重建

两个控件都支持保存/恢复控件状态（选区、滚动、撤销历史等），通过
`UiTree::save_widget_states` / `restore_widget_states` 与
`replace_root_with_widget_states` 接入。**进行中的 IME 组合串不保存**：整树
重建会取消组合态，这是应用层 v1 的已知限制，不伪造恢复 preedit。

## 3. 视觉映射、Bidi 与选区几何

### 3.1 逻辑字节与视觉停靠点

- 编辑 API 只接受**逻辑 UTF-8 字节偏移**；光标与选区在文本存储上始终是逻辑
  连续区间。
- shaped 行通过 `TextMetrics` 返回视觉停靠点（`TextCaret` / `VisualCaretStop`）。
  RTL 与混合 Bidi 行的 X 不随逻辑偏移单调变化，因此命中反查线性扫描并按
  视觉顺序比较。
- 左右方向键按**视觉相邻**移动，而不是按字节顺序；混合 Bidi 行中这能避免
  “按右键光标向左跳”的错误。Shift+方向键同样按视觉移动扩展选区。
- 点击命中遵循 shaped caret 位置；鼠标落在单词/行号槽时按控件规则扩展为
  词/行选区；Shift+点击不会错误地种下双击状态。
- 近似排版只用于同帧编辑后的事件兜底；下一次 `render` 必须用真实
  `TextMetrics` 重新校准。布局表缓存的 DPI scale 与 `FontGeneration` 任一
  变化都会强制重排。

### 3.2 混合方向选区

- 一个逻辑选区在混合 Bidi 下可能对应多个不连续的视觉区间；控件返回每一段
  的矩形，而不是错误地画成一个连续大矩形。
- 跨软换行时，结合 shaped 行的绝对源码范围把选区切到各行。
- 选区变化与文本变化的脏区由 `selection_change_dirty_rects` /
  `text_dirty_rects` 等辅助函数计算；矩形选区（矩形选择模式）通过
  `rectangular_selection_ranges` 转成逻辑区间，再交给编辑操作替换。
- 一个 grapheme 被合法 shaping/Bidi 切成多个 fragment 时，选区仍覆盖完整源码
  范围；mapping 只允许合法 UTF-8 边界，不产生 grapheme 内部的 caret 停靠点。

## 4. IME 组合输入

### 4.1 事件契约

平台层发出：

```rust
RawEvent::Ime { text, composition, epoch }
```

- `composition = true` → 运行时转成 `UiEvent::Compose(text)`：**预编辑**，控件
  只画临时覆盖层并更新候选窗锚点，不写入正文；
- `composition = false` → 运行时转成 `UiEvent::Text(text)`：**提交**，沿用正常
  插入路径并进入撤销历史；
- `epoch` 是平台 IME 事实源的世代；运行时在分发前丢弃与当前世代不匹配的迟到
  事件，避免旧组合串落到刚获得焦点的新控件。

### 4.2 控件行为

- 空 `Compose` 字符串结束组合；提交时清空 `preedit` 再写入 buffer；
- 组合期间忽略导航、选区编辑与鼠标操作，防止在未提交字符串上移动光标；
- `preedit()` 只读预览；密码模式下显示为等长 `*`，语义也打码；
- preedit 以完整组合串做方向化 shaping，再画下划线；
- 候选窗位置通过 `EventCtx::set_ime_candidate(pos)` 暴露；需要显式清空时调用
  `clear_ime_candidate()`（仅 `ime_candidate = None` 不会清除树中待处理请求）。
  树层用 `UiTree::take_pending_ime()` 取走并交给平台后端；
- 控件的 `ime_anchor()` 使用与当前 DPI 一致的行高与 shaped caret 位置。

### 4.3 平台接线与边界

- **Windows**：手写 IMM 绑定，覆盖组合/提交、候选窗定位、失焦取消与来源
  世代隔离；真实输入法验收未在本轮重跑（**NOT VERIFIED**）。
- **Linux/X11**：`ime` 模块基于 D-Bus 的 IBus 客户端（独立线程 + 非阻塞
  `try_recv`），失焦/切换 owner 时 reset；IBus 不可用或 D-Bus 不可达时降级为
  `NoIme`，按键原样放行，行为与无 IME 完全一致。真实中文输入法运行验收为
  **NOT VERIFIED**；X11 已支持死键/Compose（系统 Compose 表 + 内置西欧后备，
  IME 仍优先），完整 XKB group 切换与真实布局验收仍未完成。
- **Web**：隐藏 `input`/`textarea` 承接浏览器 IME，支持 `composition` 与
  `web-editable-mirror` 下的可编辑镜像；真实浏览器 IME 与读屏器验收为
  **NOT VERIFIED**。

## 5. 无障碍与平台缺口

- 文本输入框提供可访问名称、值、只读/禁用/密码等语义；敏感字段在出口脱敏。
- 原生 AccessKit 出口已实现 selection/caret 映射：非敏感文本控件导出合成的
  `Role::TextRun` 子节点、字素级 `character_lengths`、`TextSelection` 与
  `SetTextSelection` 动作；平台动作按 UTF-8 字节偏移回派并在控件内吸附到字素
  边界。密码框不导出选区。
- Web 只读 ARIA 镜像不复制选区；Web 编辑焦点由隐藏原生输入代理持有。字符级
  选区几何（屏幕放大镜）与真实平台读屏器验收仍未完成。
- Linux Orca/AT-SPI、Windows Narrator/UIA、浏览器真实读屏器与 IME 验收均未在
  当前候选版本重跑，不能以单元测试代替。

## 6. 测试与验证入口

| 范围 | 源码/测试 |
|---|---|
| 缓冲区不变量、字素删除、撤销/事务 | `crates/y901-ui/src/text.rs` `tests` |
| 折行、kinsoku、软换行几何 | `crates/y901-ui/src/wrap.rs`、`crates/y901-widgets/src/text_area.rs` `tests` |
| shaping/Bidi 光标、命中、选区 | `text_input.rs` / `text_area.rs` 的 `shaped_*`、`mixed_bidi_*`、`ime_*` 测试 |
| mapping 与布局验证 | `crates/y901-render/src/text/layout.rs`、`crates/y901-render/src/text/mapping.rs` |
| 鲁棒性 | `crates/y901-ui/tests/robustness.rs`、`crates/y901/tests/reconcile_event_robustness.rs` |

常用命令（独立 `CARGO_TARGET_DIR`）：

```powershell
cargo test -p y901-ui --lib text
cargo test -p y901-widgets --lib text_input
cargo test -p y901-widgets --lib text_area
cargo test -p y901-ui --test robustness
```

## 7. 已知限制

- 不提供富文本/多样式 inline 编辑；`RichText` 只做显示与方向排版。
- 没有语言词典分词、拼写检查、语法高亮或代码补全。
- `TextBuffer` 本身不折行、不做 Bidi 重排；视觉结果依赖控件的 shaped 布局。
- 没有独立的 IME 组合安全事务层：应用层整树重建仍可能取消未提交组合串。
- Web 只读 ARIA 镜像不提供字符级选区几何；真实平台读屏器验收未完成。

相关文档：[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[I18N.md](I18N.md)、
[LAYOUT.md](LAYOUT.md)、[COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)、
[ACCESSIBILITY.md](ACCESSIBILITY.md)、[WINDOW_GUIDE.md](WINDOW_GUIDE.md)。
