//! 单行文本输入框。
//!
//! 完全不依赖平台：键盘、鼠标、IME 都只是 `UiEvent`，
//! 出图只经 `RenderCtx`，文本逻辑全在 [`TextBuffer`]。
//!
//! 关键设计：**事件里没有字体度量**，所以鼠标点击无法直接调用
//! `offset_for_x`。解决办法是在 measure/render 时缓存一份"字符 → X"的排版表，
//! 事件阶段查表即可，O(log n) 定位，不需要把 `TextMetrics` 塞进事件。

use std::time::Duration;
use web_time::Instant;

use y901_ui::text::TextBuffer;
use y901_ui::{
    cluster_boundaries, Color, Command, Constraints, Dimension, Edges, EventCtx, EventResult,
    FlexItem, Json, Key, Modifiers, Pos, Rect, RenderCtx, Role, Semantics, Size, State,
    TextMetrics, TextStyle, UiEvent, Widget, DEFAULT_DOUBLE_CLICK_WINDOW,
};

/// 光标闪烁周期。
const BLINK: Duration = Duration::from_millis(530);
/// 光标线宽。
const CARET_W: f32 = 1.5;

/// 文本变化 / 提交回调的统一签名。
type TextCallback = Box<dyn FnMut(&str)>;

/// 剪贴板：组件只认这个接口，具体实现由应用层注入。
pub trait Clipboard {
    /// 读取剪贴板文本；`None` 表示不可用或为空（控件只需安静地不粘）。
    fn get(&mut self) -> Option<String>;
    /// 写入剪贴板；失败被忽略——剪贴板不可用不应阻断 UI。
    fn set(&mut self, text: &str);
}

/// 默认空实现：没有系统剪贴板时复制/粘贴退化为无操作。
#[derive(Default)]
pub struct NullClipboard;

impl Clipboard for NullClipboard {
    fn get(&mut self) -> Option<String> {
        None
    }
    fn set(&mut self, _text: &str) {}
}

/// 内存实现：测试与无系统剪贴板的平台用。
#[derive(Default)]
pub struct MemoryClipboard {
    text: String,
}

impl Clipboard for MemoryClipboard {
    fn get(&mut self) -> Option<String> {
        if self.text.is_empty() {
            None
        } else {
            Some(self.text.clone())
        }
    }
    fn set(&mut self, text: &str) {
        self.text = text.to_string();
    }
}

/// 排版表里的一项：某个逻辑边界的起始字节与行内 X。
#[derive(Clone, Copy, Debug)]
struct GlyphX {
    byte: usize,
    x: f32,
}

/// 单行文本输入框：光标、选区、滚动、剪贴板、IME。
pub struct TextInput {
    id: String,
    /// **无障碍名称**（读屏器念的名字；空 = 未提供）。
    ///
    /// 与 `value` 分开：`value` 是**内容**（"可编辑文本"），名字是"这个框是干什么的"（"备注"）。
    /// 旧实现没有名字时拿内容顶替，读屏器只会念内容，用户不知道输入框的用途。
    a11y_label: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    buffer: TextBuffer,
    style: TextStyle,
    selection_color: Color,
    caret_color: Color,
    padding: Edges,
    /// **最近一次布局用到的 DPI 缩放**：`render`/`event` 路径拿不到 `metrics`，
    /// 但内边距要按同一口径缩放，所以在 measure/arrange 时缓存下来。
    ui_scale: f32,
    item: FlexItem,
    rect: Rect,

    /// 字符排版表（measure/render 时按需重建）。
    layout: Vec<GlyphX>,
    layout_width: f32,
    /// 权威排版表需要按 `TextMetrics` 重建。
    ///
    /// 事件阶段的近似表不能清这个标记：它只够命中测试兜底，
    /// 真正的 shaped caret / glyph 位置必须等下一次 `measure` / `render`。
    layout_dirty: bool,
    /// 事件阶段使用的近似排版表需要重建。
    ///
    /// 与 `layout_dirty` 分开：编辑后可以先重建近似表处理同帧点击，
    /// 但下一次 render 仍必须走真实 `TextMetrics` 重排。
    layout_approx_dirty: bool,
    /// 半角/全角字符宽度（最近一次按真实度量排版时实测）。
    ///
    /// 为什么缓存：**事件阶段拿不到 `TextMetrics`**，而编辑只返回 `Redraw`
    /// （不会重排），于是"同一帧里先删字、再点击"会用**旧排版表**映射坐标 ——
    /// 光标/选区落点偏移一个字符。有了这两个宽度，事件里可以就地重建排版表。
    cell_w: f32,
    wide_w: f32,

    /// 水平滚动：文本比可视区宽时，保证光标可见。
    scroll_x: f32,
    /// 最近一次 arrange 得到的内容宽度。
    inner_w: f32,
    /// 最近一次布局的行高（物理像素）；IME 候选锚点必须与文字同一 DPI。
    line_h: f32,

    focused: bool,
    /// 外部注入的控件样式（`None` = 走主题）。
    /// 注意：不能叫 `style`——本结构已有 `style: TextStyle`（文本样式）。
    widget_style: Option<crate::style::WidgetStyle>,
    dragging: bool,
    /// 本控件是否发起并仍持有指针捕获。
    ///
    /// `UiTree` 只保存一个全局捕获者；组件必须自己记录所有权。MouseUp
    /// 会沿 Capture → Target → Bubble 路由，祖先也可能收到事件；无条件
    /// 请求 `Release` 会误清子控件或其他控件的捕获。
    capture_owned: bool,
    caret_visible: bool,
    last_blink: Instant,
    /// 上一次左键按下的时间与位置：用于识别**双击**（选词）。
    last_click: Option<(Instant, Pos)>,
    /// 双击选词的最大间隔；未显式设置时跟随 `EventCtx` 中的平台值。
    double_click_window: Duration,
    /// `true` = 应用显式设置过间隔，平台注入值不得覆盖。
    double_click_window_explicit: bool,

    /// IME 预编辑串：画成覆盖层，不进 buffer。
    preedit: String,

    clipboard: Box<dyn Clipboard>,
    /// 内容版本：文本变化时 +1，供布局缓存判断。
    version: u64,
    /// 禁用：不参与 Tab，也不接收事件。
    disabled: bool,
    /// 密码模式：渲染与语义全部打码（原文仍可从 `text()` 读到）。
    password: bool,
    /// 占位提示（不进 buffer，空文本时临时绘制）。
    placeholder: Option<String>,
    /// 文本变化回调：用户编辑、粘贴、撤销、IME 提交与 RPC 写入都会触发。
    ///
    /// 程序侧 [`TextInput::set_text`] / [`TextInput::clear`] 是"外部同步状态"，
    /// 不触发回调，避免应用在回写自己的数据时收到伪事件。
    on_change: Option<TextCallback>,
    /// 文本变化命令：参数为 `{"text", "len", "cursor", "anchor"}`。
    change_command: Option<Command>,
    /// 提交回调：单行输入按 Enter 时触发（字符不插入缓冲区）。
    on_submit: Option<TextCallback>,
    /// 提交命令：参数同变化命令；单行输入按 Enter 时发出。
    submit_command: Option<Command>,
    /// 真实文本编辑计数；光标移动、选区变化与滚动不会递增。
    text_epoch: u64,
}

impl TextInput {
    /// 新建一个空输入框，默认样式（深色底 + 白字），未聚焦。
    ///
    /// 输入：`id`（树内唯一）。返回：未挂载的组件。
    /// 副作用：无（不读剪贴板、不订阅）。
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            id,
            a11y_label: String::new(),
            key,
            buffer: TextBuffer::new(),
            style: TextStyle::fg(Color::WHITE).with_bg(Color::rgba(0.10, 0.11, 0.14, 1.0)),
            selection_color: Color::rgba(0.24, 0.45, 0.75, 0.55),
            caret_color: Color::rgba(0.85, 0.90, 1.0, 1.0),
            padding: Edges::symmetric(8.0, 4.0),
            ui_scale: 1.0,
            item: FlexItem::default(),
            rect: Rect::ZERO,
            layout: Vec::new(),
            layout_width: 0.0,
            layout_dirty: true,
            layout_approx_dirty: true,
            cell_w: 8.0,
            wide_w: 16.0,
            scroll_x: 0.0,
            inner_w: 0.0,
            line_h: 16.0,
            focused: false,
            widget_style: None,
            dragging: false,
            capture_owned: false,
            caret_visible: true,
            last_blink: Instant::now(),
            last_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            preedit: String::new(),
            clipboard: Box::new(NullClipboard),
            version: 0,
            disabled: false,
            password: false,
            placeholder: None,
            on_change: None,
            change_command: None,
            on_submit: None,
            submit_command: None,
            text_epoch: 0,
        }
    }

    /// 无障碍名称（读屏器念的名字）。
    ///
    /// 见 `Switch::label` 的说明：没有名字时**不再拿内容顶替** —— 内容属于 `value`。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.a11y_label = text.into();
        self
    }

    /// 密码模式（构建器）：渲染与 `semantics()` 全部打码，`text()` 仍返回原文。
    ///
    /// 打码范围：正文每个字符画 `*`（空格也画，否则长度不可见）、IME 预编辑串
    /// 同样打码、`semantics().label/value/state("text")` 全部替换为 `*`，
    /// 并置 `sensitive = true`（网关二次脱敏）。
    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
        self
    }

    /// 设置双击选词的最大间隔。
    ///
    /// 未调用本方法时，控件跟随 `UiTree::set_double_click_window` 注入的平台值；
    /// 平台未提供时使用 400ms 兜底。调用本方法后，该值优先于平台值。
    /// `Duration::ZERO` 等价于禁用双击选词。
    ///
    /// 桌面运行时只在窗口启动时读取一次系统设置；系统值运行中变化时，应用需
    /// 再次调用 `UiTree::set_double_click_window`。控件在下一次收到事件后采用新值，
    /// 因此刚改完树级值、尚未派发事件时，[`Self::get_double_click_window`] 仍可能是旧值。
    pub fn double_click_window(mut self, window: Duration) -> Self {
        self.double_click_window = window;
        self.double_click_window_explicit = true;
        self
    }

    /// 当前双击选词判定间隔。
    ///
    /// 未显式覆盖时，该值在控件处理下一次事件时从树级平台值同步。
    pub fn get_double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 运行时开关密码模式（**不自动标脏**：调用方随后必须 `invalidate(id)`，
    /// 因为渲染结果变了但尺寸不变，不需要 `mark_layout_dirty`）。
    pub fn set_password(&mut self, on: bool) {
        if self.password == on {
            return;
        }
        self.password = on;
        // **布局表必须重建**：密码模式画的是 `*`，字宽与明文不同（CJK 尤其明显）。
        // 只让调用方 `invalidate(id)` 只能刷新像素，命中测试/光标位置仍按明文宽度算。
        self.mark_layout_dirty();
    }

    /// 占位提示（构建器）：**不进 `TextBuffer`**，只在
    /// `buffer.text().is_empty() && preedit.is_empty()` 时以暗灰绘制。
    ///
    /// 不参与布局、不参与语义；文本一变就自动消失。
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }

    /// 文本变化回调：`(最新全文)`。
    ///
    /// 触发时机包括键入、粘贴、剪切、退格/删除、撤销/重做、IME 提交，以及
    /// RPC/无障碍的 `set_text` / `insert_text`。光标移动、选区变化、滚动和
    /// 密码/占位提示切换**不会**触发。
    ///
    /// 程序侧 [`TextInput::set_text`] / [`TextInput::clear`] 不触发：那是应用
    /// 把自己的状态同步给控件，不应再收到一条"用户改了文本"的伪事件。
    /// 密码模式下回调拿到的是原文（应用仍需要提交真实值）；语义树与渲染才打码。
    pub fn on_change(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 文本变化命令：每次真实编辑发出一条，参数为
    /// `{"text": String, "len": usize, "cursor": usize, "anchor": usize}`。
    ///
    /// 适合单向数据流：应用在 `Host::command` 中接收全文，不需要每帧轮询控件。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 提交回调：单行输入按 `Enter` 时触发，参数为当前全文。
    ///
    /// `Enter` 不会插入换行；聚焦、未聚焦时都只有真实按键路径会触发。
    /// 自动重复的 Enter 会被框架的重复键规则吞掉，不会连续提交。
    pub fn on_submit(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_submit = Some(Box::new(f));
        self
    }

    /// 提交命令：单行输入按 `Enter` 时发出，参数同 [`TextInput::change_command`]。
    pub fn submit_command(mut self, cmd: Command) -> Self {
        self.submit_command = Some(cmd);
        self
    }

    /// 设置初始文本，并把光标放到末尾。
    ///
    /// 输入：任意文本（含中文/emoji）。返回：自身（构建器）。
    /// 副作用：版本号 +1、标记布局失效（挂载后调用会触发一次重排）。
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.reset_text_state(text);
        self.touch();
        self
    }

    /// 覆盖文本样式（前景/背景/粗体等）。
    ///
    /// 返回：自身。副作用：标记布局失效（字体变化会影响测量宽度）。
    pub fn style(mut self, style: TextStyle) -> Self {
        self.style = style;
        self.mark_layout_dirty();
        self
    }

    /// 设置内边距（文字与边框的距离）。
    ///
    /// **量的单位是 DIP**：实际值 = `padding × metrics.scale()`（与 `Flex` 同口径）。
    ///
    /// 返回：自身。副作用：影响 `measure` 结果，挂载后改需自行触发重排。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self
    }

    /// **实际内边距**：`padding()` 收的是 **DIP**，这里乘 `metrics.scale()`（DPI 策略同 `Flex`）。
    ///
    /// 为什么必须缩放：容器 `Flex::padding` 自 v0.2.0 起按 DPI 缩放，而输入框内部
    /// padding 若还是固定像素，125% 下输入框内边距会比周围留白更紧 ——
    /// "一半缩放一半不缩放"的问题会从容器搬进控件（审查 P1-6）。
    fn padding_scaled(&self, scale: f32) -> Edges {
        Edges {
            left: self.padding.left * scale,
            top: self.padding.top * scale,
            right: self.padding.right * scale,
            bottom: self.padding.bottom * scale,
        }
    }

    /// 设置 flex 伸缩参数（宽/高策略）。
    ///
    /// 返回：自身。副作用：无（只在父容器 `measure` 时被读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 禁用后不参与 Tab 遍历，也不接收任何事件。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 替换剪贴板实现（默认 `NullClipboard`：Ctrl+C/V 无效果）。
    ///
    /// 输入：`Box<dyn Clipboard>`（应用层接系统剪贴板）。
    /// 返回：自身。副作用：无（只换实现，不读写）。
    pub fn with_clipboard(mut self, clipboard: Box<dyn Clipboard>) -> Self {
        self.clipboard = clipboard;
        self
    }

    // ---------- 只读访问（测试 / 语义树） ----------

    /// 运行时设置文本（预填用）：重置光标到末尾、清空选区与预编辑。
    ///
    /// 输入：任意文本（含中文/emoji；非法 UTF-8 由 `&str` 类型排除）。
    /// 副作用：`version += 1` → `layout_version()` 变 → 测量缓存失效；
    /// **不自动标脏**（组件碰不到 `UiTree`）：调用方随后必须
    /// `tree.mark_layout_dirty(id)` + `tree.invalidate(id)`。
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.reset_text_state(text);
        self.touch();
    }

    /// 清空文本、光标、选区与预编辑（等价于 `set_text("")`）。
    ///
    /// 副作用：同 [`TextInput::set_text`]（版本 +1、需调用方标脏）。
    pub fn clear(&mut self) {
        self.set_text("");
    }

    /// 当前文本内容（不含 IME 预编辑串）。
    ///
    /// 返回：`&str`（借用内部缓冲，零拷贝）。副作用：无。
    /// 当前预编辑串（IME 组字中的拼音）。
    ///
    /// **读取用**：预编辑串与 `buffer` 是两份独立状态，提交（`UiEvent::Text`）
    /// 时必须清空，否则会与提交后的正文重叠渲染。
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// 当前正文（不含预编辑串）。
    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// 底层文本缓冲（含光标/选择/撤销等全部状态）。
    ///
    /// 返回：只读引用。副作用：无。复杂编辑逻辑（按行取文本等）走它。
    pub fn buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    /// 光标字节偏移（不是字符数；中文/emoji 各占多字节）。
    ///
    /// 返回：`0..=len_bytes()`。副作用：无。
    /// 注意：用它切字符串前必须确认落在 UTF-8 边界上（`TextBuffer` 保证是）。
    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    /// 选择锚点（Shift+方向键选区的另一端）。
    ///
    /// 返回：字节偏移；没有选区时等于 `cursor()`。副作用：无。
    pub fn anchor(&self) -> usize {
        self.buffer.anchor()
    }

    /// 当前选区（已排序的 `[start, end)` 字节区间）。
    ///
    /// 返回：`None` = 无选区（光标与锚点重合）。副作用：无。
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.buffer.selection()
    }

    /// 组件自己记录的聚焦状态（框架 `Focus` 事件的镜像）。
    ///
    /// 返回：`true` 表示正在接收键盘输入。副作用：无。
    ///
    /// **契约**：权威来源是 `UiTree::focus()`；正常路径下两者一致
    /// （框架派发 `UiEvent::Focus(bool)` 时本字段同步更新）。
    /// 若出现不一致，说明有代码绕过了框架直接改 `focused` 字段——那是调用方的 bug，
    /// 不是 `is_focused` 的责任（它只如实反映镜像值）。
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// 水平滚动偏移（文本比可视区宽时，为保证光标可见而滚动）。
    ///
    /// 返回：像素偏移（0 表示没滚动）。副作用：无。
    pub fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    // ---------- 内部 ----------

    /// 用新文本整体替换缓冲，并丢弃所有只对旧文本有意义的临时状态。
    ///
    /// 选区/光标由新的 [`TextBuffer`] 重置到末尾；IME 预编辑串、拖拽与
    /// 双击判定、水平滚动都必须一起清掉。否则一次程序化替换后，下一帧仍可能
    /// 画出上一个组合串，或把新输入拼到早已删除的旧文本位置上。
    fn reset_text_state(&mut self, text: impl Into<String>) {
        self.buffer = TextBuffer::from_text(text);
        self.preedit.clear();
        self.dragging = false;
        self.last_click = None;
        self.scroll_x = 0.0;
    }

    /// 只在本控件确实持有捕获时请求释放。
    ///
    /// 返回：`true` = 这次调用发出了 `Release`。无论是否发出，所有权标记
    /// 都会在调用后清掉，避免同一次拖拽重复释放。
    fn release_own_capture(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.capture_owned {
            return false;
        }
        self.capture_owned = false;
        ctx.release_pointer_capture();
        true
    }

    fn touch(&mut self) {
        self.version += 1;
        self.mark_layout_dirty();
        self.caret_visible = true;
        self.last_blink = Instant::now();
    }

    fn mark_layout_dirty(&mut self) {
        self.layout_dirty = true;
        self.layout_approx_dirty = true;
    }

    /// 文本真的被编辑时调用：常规脏标记 + 变更计数。
    fn touch_text(&mut self) {
        self.touch();
        self.text_epoch = self.text_epoch.wrapping_add(1);
    }

    /// 本次事件涉及的全文、光标与锚点参数。
    fn text_event_args(&self) -> Json {
        Json::obj()
            .set("text", self.buffer.text())
            .set("len", self.buffer.len_bytes())
            .set("cursor", self.buffer.cursor())
            .set("anchor", self.buffer.anchor())
    }

    /// 文本变化后的统一出口：先回调，再发命令。
    fn notify_text_change(&mut self, ctx: &mut EventCtx) {
        let text = self.buffer.text();
        if let Some(cb) = self.on_change.as_mut() {
            cb(text);
        }
        if let Some(cmd) = self.change_command.as_ref() {
            let cmd = crate::command_with_args(cmd, self.text_event_args());
            ctx.emit_command(cmd);
        }
    }

    /// `Enter` 的统一提交出口。
    fn notify_submit(&mut self, ctx: &mut EventCtx) {
        let text = self.buffer.text();
        if let Some(cb) = self.on_submit.as_mut() {
            cb(text);
        }
        if let Some(cmd) = self.submit_command.as_ref() {
            let cmd = crate::command_with_args(cmd, self.text_event_args());
            ctx.emit_command(cmd);
        }
    }

    /// 用任意"字符 → 宽度"函数重建排版表。
    ///
    /// 只写表，不负责清脏标记：调用方必须明确这次是近似表还是权威表。
    fn layout_with(&mut self, mut width_of: impl FnMut(char) -> f32) {
        self.layout.clear();
        let text_len = self.buffer.text().len();
        let mut pen = 0.0;
        // **密码模式按 `*` 的宽度排版**：渲染时每个字符画一个 `*`，
        // 而旧实现仍按**原文**逐字量宽 —— 一个 CJK/emoji 是两格宽，
        // 于是"画出来的 `*` 串"比"算出来的坐标"窄一半：光标浮在文字右侧，
        // 选区高亮越过可见文本，点击也映射到错误的字节。
        // 每个字符仍保留一条 `GlyphX`（字节位置来自原文），
        // 所以光标/选区/命中的字节偏移语义不变。
        // 先实测两类代表字符：事件阶段没有度量能力，靠这两个值就地重排。
        self.cell_w = width_of('M').max(0.0);
        self.wide_w = width_of('中').max(self.cell_w);
        let mask_w = if self.password {
            Some(width_of('*').max(0.0))
        } else {
            None
        };
        for (byte, ch) in self.buffer.text().char_indices() {
            let w = mask_w.unwrap_or_else(|| width_of(ch).max(0.0));
            self.layout.push(GlyphX { byte, x: pen });
            pen += w;
        }
        // 末尾也保留一个停靠点：shaped RTL 的末尾光标可能在 x=0，
        // 不能再靠“查不到就返回 layout_width”的旧约定。
        self.layout.push(GlyphX {
            byte: text_len,
            x: pen,
        });
        self.layout_width = pen;
    }

    /// 用**缓存的字符宽度**就地重建排版表（事件阶段用，不需要 `TextMetrics`）。
    ///
    /// 精度：与真实度量同阶（分类宽度来自上一次实测），足以让"编辑后立刻点击"
    /// 的落点正确；下一次 `render` 仍会用真实度量重建一次。
    fn relayout_cached(&mut self) {
        if !self.layout_approx_dirty {
            return;
        }
        let (cell_w, wide_w) = (self.cell_w, self.wide_w);
        self.layout_with(|ch| {
            if (ch as u32) >= 0x2E80 {
                wide_w
            } else {
                cell_w
            }
        });
        // 近似表只服务当前事件里的命中/IME；权威 shaped 排版仍待
        // `measure` / `render` 用 TextMetrics 重建。
        self.layout_approx_dirty = false;
    }

    fn layout_from_metrics(&mut self, metrics: &dyn TextMetrics) {
        if !self.layout_dirty {
            return;
        }
        let style = self.style;
        if self.password {
            self.layout_with(|ch| TextBuffer::char_width(ch, metrics, &style));
            self.layout_dirty = false;
            self.layout_approx_dirty = false;
            return;
        }

        self.cell_w = TextBuffer::char_width('M', metrics, &style).max(0.0);
        self.wide_w = TextBuffer::char_width('中', metrics, &style).max(self.cell_w);

        let text = self.buffer.text();
        let (layout, layout_width) = if let Some(shape) = metrics.shaped_line(text, &style) {
            let layout = shape
                .carets
                .into_iter()
                .map(|caret| GlyphX {
                    byte: caret.offset,
                    x: caret.x.max(0.0),
                })
                .collect();
            (layout, shape.width.max(0.0))
        } else {
            // 非 shaping 后端：按 cluster 增量量宽。不能对每个边界调用
            // 默认 `caret_x`——那会把每个前缀都重新量一遍，20 万字符
            // 单次排版退化成 O(n²)。
            let boundaries = cluster_boundaries(text);
            let mut layout = Vec::with_capacity(boundaries.len());
            layout.push(GlyphX { byte: 0, x: 0.0 });
            let mut pen = 0.0f32;
            for pair in boundaries.windows(2) {
                pen += metrics
                    .measure_text(&text[pair[0]..pair[1]], &style)
                    .w
                    .max(0.0);
                layout.push(GlyphX {
                    byte: pair[1],
                    x: pen,
                });
            }
            (layout, pen)
        };
        self.layout = layout;
        self.layout_width = layout_width;
        self.layout_dirty = false;
        self.layout_approx_dirty = false;
    }

    /// 字节偏移 → 行内 X。落不到字符上时按文本末尾处理。
    fn x_of_byte(&self, byte: usize) -> f32 {
        if self.layout.is_empty() {
            return 0.0;
        }
        match self.layout.binary_search_by_key(&byte, |g| g.byte) {
            Ok(idx) => self.layout[idx].x,
            Err(_) => self.layout_width,
        }
    }

    /// 行内 X → 最近的插入点（字符左半边取前、右半边取后）。
    fn byte_at_x(&self, x: f32) -> usize {
        let Some(first) = self.layout.first() else {
            return 0;
        };
        let mut best = first.byte;
        let mut best_dist = (x - first.x).abs();
        for g in self.layout.iter().skip(1) {
            let dist = (x - g.x).abs();
            if dist < best_dist {
                best = g.byte;
                best_dist = dist;
            }
        }
        best
    }

    /// 当前行的**视觉**左/右端 caret。
    ///
    /// bidi 行的逻辑首尾不一定等于视觉首尾（纯 RTL 行正好相反）。Home/End 是
    /// 视觉导航键，必须按 shaped caret 的 X 取端点，而不是按逻辑字节取。
    /// 端点有重复 X 时，左端取更小逻辑偏移、右端取更大逻辑偏移，保证结果稳定。
    fn visual_edge_byte(&self, left: bool) -> usize {
        let Some(first) = self.layout.first() else {
            return 0;
        };
        let mut best = first;
        for glyph in self.layout.iter().skip(1) {
            let dx = glyph.x - best.x;
            let better = if left {
                dx < -0.01 || (dx.abs() <= 0.01 && glyph.byte < best.byte)
            } else {
                dx > 0.01 || (dx.abs() <= 0.01 && glyph.byte > best.byte)
            };
            if better {
                best = glyph;
            }
        }
        best.byte
    }

    /// 让光标保持在可视区内。
    fn ensure_caret_visible(&mut self) {
        if self.inner_w <= 0.0 {
            return;
        }
        let caret = self.x_of_byte(self.buffer.cursor());
        let max_scroll = (self.layout_width - self.inner_w).max(0.0);

        if caret - self.scroll_x > self.inner_w {
            self.scroll_x = caret - self.inner_w;
        } else if caret < self.scroll_x {
            self.scroll_x = caret;
        }
        self.scroll_x = self.scroll_x.clamp(0.0, max_scroll);
    }

    /// 这次按下是否算**双击**（与上一次按下同位置、间隔在平台窗口内）。
    ///
    /// 位置容差 4 逻辑像素：真实双击时手会抖一两个像素，严格相等几乎永远不成立。
    fn is_double_click(&self, pos: Pos) -> bool {
        const TOLERANCE: f32 = 4.0;
        match self.last_click {
            Some((at, prev))
                if !self.double_click_window.is_zero()
                    && at.elapsed() <= self.double_click_window =>
            {
                (prev.x - pos.x).abs() <= TOLERANCE && (prev.y - pos.y).abs() <= TOLERANCE
            }
            _ => false,
        }
    }

    /// 未显式覆盖时跟随树级平台双击间隔。
    fn sync_double_click_window(&mut self, ctx: &EventCtx) {
        if !self.double_click_window_explicit {
            self.double_click_window = ctx.double_click_window();
        }
    }

    /// 鼠标 X（屏幕坐标）→ 字节偏移。
    fn byte_at_screen_x(&self, x: f32) -> usize {
        let pad = self.padding_scaled(self.ui_scale);
        let inner_x = self.rect.x + pad.left;
        let local = x - inner_x + self.scroll_x;
        self.byte_at_x(local)
    }

    fn handle_key(
        &mut self,
        ctx: &mut EventCtx,
        key: Key,
        mods: Modifiers,
        repeat: bool,
    ) -> EventResult {
        // 自动重复只驱动导航/删字。字符由 `Text` 事件插入；Enter/Tab/Escape/
        // 剪贴板/撤销等一次性动作在长按时必须被吞掉，不能重复执行。
        if repeat && !key.is_repeatable() {
            return EventResult::Handled;
        }
        // Ctrl 组合优先
        if mods.ctrl {
            match key {
                Key::Char('a') | Key::Char('A') => {
                    self.buffer.select_all();
                    return EventResult::Redraw;
                }
                Key::Char('c') | Key::Char('C') => {
                    if let Some(text) = self.buffer.selected_text() {
                        let owned = text.to_string();
                        self.clipboard.set(&owned);
                    }
                    return EventResult::Handled;
                }
                Key::Char('x') | Key::Char('X') => {
                    if let Some(text) = self.buffer.selected_text() {
                        let owned = text.to_string();
                        self.clipboard.set(&owned);
                        self.buffer.delete_selection();
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('v') | Key::Char('V') => {
                    if let Some(text) = self.clipboard.get() {
                        self.buffer.insert_str(&text);
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Z 撤销；Ctrl+Shift+Z 重做（与 Ctrl+Y 等价，两种习惯都支持）。
                Key::Char('z') | Key::Char('Z') => {
                    let changed = if mods.shift {
                        self.buffer.redo()
                    } else {
                        self.buffer.undo()
                    };
                    if changed {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('y') | Key::Char('Y') => {
                    if self.buffer.redo() {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+←/→：按**词**移动（Shift 同时扩展选区）。
                Key::Left => {
                    if self.buffer.move_word_left(mods.shift) {
                        self.caret_visible = true;
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Right => {
                    if self.buffer.move_word_right(mods.shift) {
                        self.caret_visible = true;
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Home/End：跳到缓冲文首/文末（Shift 扩展选区）。
                // 单行的普通 Home/End 是**视觉**行首/行尾（bidi 下可能不是
                // 逻辑首尾）；带 Ctrl 的版本按用户预期固定走文档边界。
                Key::Home => {
                    let target = 0;
                    if mods.shift {
                        let anchor = self.buffer.anchor();
                        self.buffer.set_selection(anchor, target);
                    } else {
                        self.buffer.set_cursor(target);
                    }
                    self.caret_visible = true;
                    return EventResult::Redraw;
                }
                Key::End => {
                    let target = self.buffer.len_bytes();
                    if mods.shift {
                        let anchor = self.buffer.anchor();
                        self.buffer.set_selection(anchor, target);
                    } else {
                        self.buffer.set_cursor(target);
                    }
                    self.caret_visible = true;
                    return EventResult::Redraw;
                }
                _ => return EventResult::Ignored,
            }
        }

        // **组字中不碰正文**：预编辑串非空时，删字归输入法管。
        //
        // 正常链路里 DOM 层已经把组字中的按键过滤掉（`event.isComposing`），
        // 但那是"不抛给我们"而不是"我们不能被误伤"。一旦下游直接投递
        // `UiEvent::Key`（测试、RPC、将来的其他后端），这里不设防就会删掉已提交的正文。
        if !self.preedit.is_empty() && matches!(key, Key::Backspace | Key::Delete) {
            return EventResult::Handled;
        }

        match key {
            Key::Backspace => {
                if self.buffer.backspace() {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Delete => {
                if self.buffer.delete_forward() {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Left => {
                if self.buffer.move_left(mods.shift) {
                    self.caret_visible = true;
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Right => {
                if self.buffer.move_right(mods.shift) {
                    self.caret_visible = true;
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Home => {
                let target = self.visual_edge_byte(true);
                if mods.shift {
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, target);
                } else {
                    self.buffer.set_cursor(target);
                }
                self.caret_visible = true;
                EventResult::Redraw
            }
            Key::End => {
                let target = self.visual_edge_byte(false);
                if mods.shift {
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, target);
                } else {
                    self.buffer.set_cursor(target);
                }
                self.caret_visible = true;
                EventResult::Redraw
            }
            // 单行输入：回车不插入换行，只提交。
            Key::Enter => {
                self.notify_submit(ctx);
                EventResult::Handled
            }
            Key::Char(c) if !c.is_control() => {
                self.buffer.insert_char(c);
                self.touch_text();
                EventResult::Redraw
            }
            _ => EventResult::Ignored,
        }
    }

    /// 注入控件样式（背景/圆角/描边/焦点圈）。返回 `self` 便于链式构造。
    ///
    /// 与 [`TextInput::style`] 的区别：那个是**文本**样式（字色/字体），
    /// 这个是**控件**样式（背景/圆角/描边）。
    pub fn widget_style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.widget_style = Some(style);
        self
    }
}

impl Widget for TextInput {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::TEXT_INPUT
    }

    /// 按输入框**自己的**文本样式算墨迹溢出（脏区外扩用）。
    ///
    /// 树级默认按 16px 算；输入框可以通过 `.style(TextStyle::fg(..).size(28.0))`
    /// 放大字号，那时真实溢出更大，用默认值会在局部重绘时留下下伸笔画残影。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        Some(y901_ui::ink_margin_for(metrics, &self.style))
    }

    fn focusable(&self) -> bool {
        true
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor(&self) -> y901_ui::Cursor {
        y901_ui::Cursor::Text
    }

    fn revision(&self) -> u64 {
        self.version
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    /// 向下转型：Host 需要拿到 `&mut TextInput` 本体（例如读光标、设选区）时用。
    ///
    /// 只读文本**优先**走 `semantics().value`（不需要 downcast）。
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn layout_version(&self) -> u64 {
        self.version
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.layout_from_metrics(metrics);

        self.ui_scale = metrics.scale();
        let line_h = metrics.line_height(&self.style);
        self.line_h = line_h;
        let pad = self.padding_scaled(metrics.scale());
        let padding_h = pad.horizontal();
        let padding_v = pad.vertical();

        // **宽度不能跟着内容走**。
        //
        // 旧实现：非定宽时返回 `layout_width + padding_h`，于是每敲一个字，
        // measure 就变宽 → 父 Flex 重算分配 → 整棵子树的 rect 变化 →
        // `layout()` 的"旧 ∪ 新"把卡片（昪 26%）甚至全屏标脏。
        // web 上表现就是"打字卡一下"。
        //
        // 现在：**单行输入框的宽度由父级分配决定**。
        // - 定宽（`Dimension::Px`）→ 用那个宽度；
        // - 有效上界（Flex 分配的剩余空间）→ **直接填满它**；
        // - 上界无限（例如被 loose 测量）→ 才回退到内容宽度。
        // 内容变长只影响内部滚动（`ensure_caret_visible`），不再影响布局。
        let content_w = match self.item.width {
            Dimension::Px(v) => v,
            _ if constraints.max.w.is_finite() => constraints.max.w,
            _ => self.layout_width + padding_h,
        };
        constraints.constrain(Size::new(
            content_w.max(padding_h + 1.0),
            line_h + padding_v,
        ))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.ui_scale = metrics.scale();
        self.line_h = metrics.line_height(&self.style);
        self.inner_w = (rect.w - self.padding_scaled(metrics.scale()).horizontal()).max(0.0);
        self.layout_from_metrics(metrics);
        self.ensure_caret_visible();
    }

    /// 只有获焦时才需要每帧 `Tick`（光标闪烁）；未获焦时不占用每帧广播。
    fn wants_tick(&self) -> bool {
        self.focused
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.capture_owned = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.sync_double_click_window(ctx);
        let epoch = self.text_epoch;
        // 事件主体放在一次性闭包里：这样 `return` 仍只结束本次处理，
        // 而文本真的变化后可以在外层统一回调 / 发命令。
        let result: EventResult = (|| {
            // 失焦必须清掉 IME 组合态：平台收回焦点后，下一次 Focus(true)
            // 前旧的 preedit 不能继续挂在游标上。即使控件此刻已禁用也要清，
            // 否则“组字中被禁用/失焦”会留下看不见但仍在绘制的残串。
            if matches!(event, UiEvent::Focus(false)) {
                let was_focused = self.focused;
                let had_preedit = !self.preedit.is_empty();
                self.focused = false;
                self.caret_visible = false;
                self.last_blink = Instant::now();
                self.preedit.clear();
                ctx.clear_ime_candidate();
                self.last_click = None;
                return if was_focused || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                };
            }
            if self.disabled {
                return EventResult::Ignored;
            }
            // **先保证排版表与当前文本一致**：编辑只返回 `Redraw`，重排要等下一次
            // `render`；而一帧里可能"先编辑、再点击/按键"，那时坐标映射必须用新表。
            self.relayout_cached();
            match event {
                UiEvent::Focus(on) => {
                    self.focused = *on;
                    self.caret_visible = *on;
                    self.last_blink = Instant::now();
                    EventResult::Redraw
                }

                // ---- 鼠标 ----
                UiEvent::MouseDown { pos, button, .. } => {
                    // 只有命中目标才能改光标/请求捕获。Capture/Bubble 阶段的
                    // 祖先输入框只是事件路径上的一站，不能抢走子控件的输入。
                    if !ctx.is_target() {
                        return EventResult::Ignored;
                    }
                    if !matches!(button, y901_ui::MouseButton::Left) {
                        return EventResult::Ignored;
                    }
                    if !self.rect.contains(*pos) {
                        return EventResult::Ignored;
                    }
                    // 只**请求**焦点，不在这里假定成功：请求可能被 Modal 作用域拒绝。
                    // 真正的 focused 只由框架的 Focus(true) 事件设置（单一真相）。
                    ctx.request_focus(self.id.clone());
                    // 捕获指针：拖出控件后仍能收到 MouseMove（拖拽选中靠它）
                    ctx.set_pointer_capture(self.id.clone());
                    self.capture_owned = true;
                    self.dragging = true;

                    let byte = self.byte_at_screen_x(pos.x);
                    // 双击（同一位置附近、两次间隔在阈值内）→ 选中整词；否则落光标。
                    if self.is_double_click(*pos) {
                        self.buffer.select_word_at(byte);
                    } else {
                        self.buffer.set_cursor(byte);
                    }
                    self.last_click = Some((Instant::now(), *pos));
                    EventResult::Redraw
                }

                UiEvent::MouseMove { pos } => {
                    if !self.dragging {
                        return EventResult::Ignored;
                    }
                    // 拖拽扩选：锚点保持按下时的位置，光标跟随鼠标
                    let byte = self.byte_at_screen_x(pos.x);
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, byte);
                    self.caret_visible = true;
                    EventResult::Redraw
                }

                UiEvent::MouseUp { .. } => {
                    if !ctx.is_target() {
                        return EventResult::Ignored;
                    }
                    let was_dragging = self.dragging;
                    self.dragging = false;
                    // 即使 `dragging` 已被程序化 `set_text` 清掉，只要捕获
                    // 仍是本控件持有，MouseUp 就必须释放；否则会卡住。
                    let released = self.release_own_capture(ctx);
                    if was_dragging || released {
                        EventResult::Handled
                    } else {
                        EventResult::Ignored
                    }
                }

                // ---- 文本（键盘输入 / 粘贴 / IME 提交）----
                UiEvent::Text(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if text.is_empty() {
                        let had_preedit = !self.preedit.is_empty();
                        self.preedit.clear();
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    // **提交即消费预编辑串**：`Compose` 只写 `preedit`，`Text` 才写 `buffer`。
                    // 若不清，上一次 `compositionupdate` 的字串会继续被画在游标处，
                    // 看上去就像"多出一个字"。
                    self.preedit.clear();
                    ctx.clear_ime_candidate();
                    self.buffer.insert_str(text);
                    self.touch_text();
                    // **布局不变**：宽度已由父级锁死（见 `measure`），
                    // 文字变长只影响内部滚动，那在 `render` 里完成。
                    EventResult::Redraw
                }

                UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                    ctx.clear_ime_candidate();
                    self.handle_key(ctx, *key, *modifiers, repeat)
                }

                // ---- IME 预编辑 ----
                UiEvent::Compose(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    self.preedit = text.clone();
                    // 让应用层把 IME 候选窗钉在光标处
                    let caret_x = self.rect.x
                        + self.padding_scaled(self.ui_scale).left
                        + self.x_of_byte(self.buffer.cursor())
                        - self.scroll_x;
                    let caret_y = self.rect.y + self.padding_scaled(self.ui_scale).top;
                    ctx.set_ime_candidate(Pos::new(caret_x, caret_y + self.line_h));
                    EventResult::Redraw
                }

                // ---- 光标闪烁 ----
                UiEvent::Tick => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if self.last_blink.elapsed() >= BLINK {
                        self.caret_visible = !self.caret_visible;
                        self.last_blink = Instant::now();
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }

                // ---- RPC 动作 ----
                UiEvent::Action { name, args } => match name.as_str() {
                    "set_text" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        self.reset_text_state(text);
                        self.touch_text();
                        // 整体替换清掉了拖拽态，之后不能依赖 MouseUp 再释放；
                        // 但只在本控件确实持有捕获时 Release，不能误清别人。
                        self.release_own_capture(ctx);
                        EventResult::Redraw
                    }
                    "focus" => {
                        // 同上：只请求，等框架的 Focus(true) 回来再置位
                        ctx.request_focus(self.id.clone());
                        EventResult::Redraw
                    }
                    "select_all" => {
                        self.buffer.select_all();
                        EventResult::Redraw
                    }
                    "insert_text" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        // 插入是新的文本提交，旧组合串不能继续叠在游标上。
                        self.preedit.clear();
                        ctx.clear_ime_candidate();
                        self.buffer.insert_str(&text);
                        self.touch_text();
                        EventResult::Redraw
                    }
                    // 浏览器隐藏输入代理的整体写回：正文与选区必须来自同一次
                    // DOM `input`/`compositionend` 快照，不能拆成两个事件。
                    "set_text_selection" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        let fallback = text.len();
                        let anchor = crate::action_arg_usize(args, "anchor", fallback);
                        let cursor = crate::action_arg_usize(args, "cursor", anchor);
                        let selection_before = (self.buffer.anchor(), self.buffer.cursor());
                        let had_preedit = !self.preedit.is_empty();
                        self.preedit.clear();
                        ctx.clear_ime_candidate();
                        let text_changed = self.buffer.replace_text(text, anchor, cursor);
                        let selection_changed =
                            selection_before != (self.buffer.anchor(), self.buffer.cursor());
                        if text_changed {
                            self.touch_text();
                            self.release_own_capture(ctx);
                            EventResult::Redraw
                        } else if selection_changed || had_preedit {
                            self.caret_visible = true;
                            self.last_blink = Instant::now();
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    }
                    _ => EventResult::Ignored,
                },

                _ => EventResult::Ignored,
            }
        })();
        if self.text_epoch != epoch {
            self.notify_text_change(ctx);
        }
        result
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let rect = self.rect;
        let inner = rect.inset(self.padding_scaled(self.ui_scale));
        if inner.is_empty() {
            return;
        }

        // **0) 光标跟随内部滚动**。
        //
        // 为什么放在渲染而不是 `arrange`：新状态机里编辑只返回
        // `Redraw`（宽度已锁死，布局不会变），因此 `arrange` 不会被再次调用。
        // 把 `ensure_caret_visible` 放在这里，"Redraw 也能让光标跑进可视区"。
        if self.focused && !self.inner_w.is_nan() {
            self.ensure_caret_visible();
        }

        // 1) 排版表（借用 ctx 的度量能力，用完立即释放）
        if self.layout_dirty {
            {
                let metrics: &dyn TextMetrics = &*ctx;
                self.layout_from_metrics(metrics);
            }
        }
        self.ensure_caret_visible();

        // 2) 背景（来自主题）
        let state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let themed = ctx.theme().style(Role::TEXT_INPUT, state);
        match self.widget_style {
            Some(style) if style.has_bg() => {
                style.paint_bg(ctx, rect);
                style.paint_border(ctx, rect);
                style.paint_focus(ctx, rect, self.focused);
            }
            _ => {
                ctx.fill_rect(rect, themed.bg);
                if self.focused {
                    ctx.stroke_round_rect(rect, themed.fg, 1.0, 0.0);
                }
            }
        }

        // **裁剪区向上撑 4px**：字形的上挑量可能超出 `inner` 顶边，
        // 严格按 `inner` 裁会把它切掉（"8080" → "ouou"）。
        ctx.push_clip(Rect::new(inner.x, inner.y - 4.0, inner.w, inner.h + 4.0));

        let line_h = ctx.line_height(&self.style);
        // **行框在 `inner` 里绝对居中**：不再 `max(0.0)`（它会在容器偏矮时
        // 退化为贴顶），也不再按字形高取小（那会把字往下推到溢出）。
        // 实测：inner=[222,242] (h=20)、line_h=16 → text_y = 224，行框 [224,240]，上下各 2px。
        let text_y = inner.y + (inner.h - line_h) * 0.5;
        let origin_x = inner.x - self.scroll_x;

        // 占位提示：只在"真的一点内容都没有"时画（含 IME 预编辑也算内容）。
        // 不参与布局，画完就结束——后续选区/正文/光标逻辑完全不感知它。
        if self.buffer.text().is_empty() && self.preedit.is_empty() {
            if let Some(hint) = self.placeholder.as_deref() {
                if !hint.is_empty() {
                    ctx.draw_text(
                        Pos::new(inner.x, text_y),
                        hint,
                        &TextStyle::fg(Color::rgba(0.55, 0.58, 0.64, 1.0)),
                    );
                }
            }
        }

        // 3) 选区高亮（画在文字下面）
        if let Some((start, end)) = self.buffer.selection() {
            let sx = origin_x + self.x_of_byte(start);
            let ex = origin_x + self.x_of_byte(end);
            let (sx, ex) = if sx <= ex { (sx, ex) } else { (ex, sx) };
            if ex > inner.x && sx < inner.right() {
                let x0 = sx.max(inner.x);
                let x1 = ex.min(inner.right());
                if x1 > x0 {
                    ctx.fill_rect(
                        Rect::new(x0, inner.y, x1 - x0, inner.h),
                        self.selection_color,
                    );
                }
            }
        }

        // 4) **整串交给渲染层排版**。
        //
        // 为什么不再逐字符画：组件层一旦自己算 x，就与渲染层的
        // `advance` 形成“两份布局”——比例字体下一旦不一致，就会出现
        // "有的字空隙大、有的字挤在一起"。现在 pen 推进只有一个来源：
        // `SoftBackend::draw_text`。`self.layout` 仅用于光标 / 选区 / 点击命中，
        // 它们与渲染层用**同一个** `measure_text`。
        //
        // 注意：字形样式必须用 `self.style`（**包含 `size`**）。
        // 旧代码用 `TextStyle::fg(fg)` 重建了一个样式，把 `size` 丢了 →
        // 排版按 A 字号、绘制按 B 字号。
        {
            let mut text = self.style;
            text.bg = Color::TRANSPARENT;
            text.underline = false;
            let display: String;
            let draw_str: &str = if self.password {
                display = "*".repeat(self.buffer.text().chars().count());
                &display
            } else {
                self.buffer.text()
            };
            if !draw_str.is_empty() {
                ctx.push_clip(Rect::new(inner.x, inner.y - 4.0, inner.w, inner.h + 4.0));
                ctx.draw_text(Pos::new(origin_x, text_y), draw_str, &text);
                ctx.pop_clip();
            }
        }

        // 5) IME 预编辑（画在光标处，带下划线）
        if !self.preedit.is_empty() {
            let mut pen = origin_x + self.x_of_byte(self.buffer.cursor());
            let preedit_style = TextStyle::fg(self.style.fg);
            for ch in self.preedit.chars() {
                let mut buf = [0u8; 4];
                // 密码模式：预编辑串同样打码（否则中文输入法会把明文画出来）
                let s = if self.password {
                    "*"
                } else {
                    ch.encode_utf8(&mut buf)
                };
                let w = ctx.measure_text(s, &preedit_style).w;
                if pen + w >= inner.x && pen <= inner.right() {
                    ctx.draw_text(Pos::new(pen, text_y), s, &preedit_style);
                    ctx.fill_rect(
                        Rect::new(pen, text_y + line_h - 2.0, w, 1.5),
                        Color::rgba(0.55, 0.72, 1.0, 1.0),
                    );
                }
                pen += w;
            }
        }

        // 6) 光标：只有聚焦时才画
        if self.focused && self.caret_visible {
            let cx = origin_x + self.x_of_byte(self.buffer.cursor());
            if cx >= inner.x - 1.0 && cx <= inner.right() {
                ctx.fill_rect(Rect::new(cx, inner.y, CARET_W, inner.h), self.caret_color);
            }
        }

        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        // 密码模式：**原文一个字都不能出现在语义里**（外部工具只读语义）。
        // 掩码长度用字符数而非字节数——"中" 显示 1 个 `*`，不是 3 个。
        let masked: String = if self.password {
            "*".repeat(self.buffer.text().chars().count())
        } else {
            self.buffer.text().to_string()
        };
        // **名字与内容分开**：
        // - 名字（`label`，读屏器念"这个框是干什么的"）来自 `.label(..)`；
        // - 内容（`value`，念"里面是什么"）来自缓冲区。
        //
        // 旧实现把**内容当名字**（空时退化成 "TextInput"），于是读屏器只会念
        // "可编辑文本"，用户不知道这个输入框的用途；而密码模式下名字恒为 "password"。
        // 现在没显式给名字就**不编名字**（`password_placeholder.rs` 也要求占位提示
        // 不得进语义），由使用方补 `.label(..)`。
        let sem = Semantics::default()
            .exposed(true)
            // **焦点是顶层语义字段**：外部工具/读屏器直接读 `sem.focused`，
            // 而不是去 `props` 里翻字符串。此前只写了 `prop("focused")`，
            // 于是"语义说没焦点、props 说有焦点"—— 同一件事两个来源。
            .focused(self.focused)
            .label(self.a11y_label.clone())
            .value(masked.clone())
            .action_spec("set_text", y901_ui::InputKind::Text)
            .action("focus")
            .prop("multiline", "false")
            .prop("cursor", self.buffer.cursor().to_string())
            .prop("anchor", self.buffer.anchor().to_string())
            .prop("len", self.buffer.len_bytes().to_string())
            .prop("focused", self.focused.to_string())
            .prop("scroll_x", format!("{:.1}", self.scroll_x))
            .state("text", masked)
            .state("caret", self.buffer.cursor())
            .state("anchor", self.buffer.anchor())
            // focused 是框架拥有的语义字段，由 UiTree 注入顶层；不进 state
            // disabled 是顶层语义字段，不进 state（与 Button 保持一致）
            .disabled(self.disabled)
            .sensitive(self.password);
        sem
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if !self.focused {
            return None;
        }
        let padding = self.padding_scaled(self.ui_scale);
        let caret_x =
            self.rect.x + padding.left + self.x_of_byte(self.buffer.cursor()) - self.scroll_x;
        let caret_y = self.rect.y + padding.top;
        Some(Pos::new(caret_x, caret_y + self.line_h))
    }

    fn padding(&self) -> Edges {
        self.padding
    }
}

/// 便捷构造：给 RPC `set_text` 用的参数。
pub fn set_text_args(text: impl Into<String>) -> Json {
    Json::obj().set("text", text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Axis, EventPhase, MouseButton, ShapedLineMetrics, TextCaret, UiTree};

    /// 等宽度量：ASCII 8px，CJK 16px。
    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            let mut w = 0.0;
            for ch in text.chars() {
                w += if (ch as u32) >= 0x2E80 { 16.0 } else { 8.0 };
            }
            Size::new(w, 16.0)
        }
        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    /// 模拟纯 RTL shaped 度量：逻辑偏移 0 在最右，末尾在 x=0。
    struct RtlProbe;

    impl TextMetrics for RtlProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }
        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            let width = text.chars().count() as f32 * 8.0;
            let carets = cluster_boundaries(text)
                .into_iter()
                .map(|offset| TextCaret {
                    offset,
                    x: width - text[..offset].chars().count() as f32 * 8.0,
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }
        fn caret_x(&self, text: &str, offset: usize, _style: &TextStyle) -> f32 {
            (text.chars().count() - offset) as f32 * 8.0
        }
        fn caret_offset(&self, text: &str, x: f32, _style: &TextStyle) -> usize {
            let mut best = 0;
            let mut best_dist = f32::INFINITY;
            for offset in 0..=text.chars().count() {
                let dist = (self.caret_x(text, offset, &TextStyle::default()) - x).abs();
                if dist < best_dist {
                    best = offset;
                    best_dist = dist;
                }
            }
            best
        }
        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    /// 记录绘制指令的后端。
    #[derive(Default)]
    struct Recorder {
        fills: Vec<Rect>,
        texts: Vec<(f32, String)>,
    }

    impl TextMetrics for Recorder {
        fn measure_text(&self, t: &str, s: &TextStyle) -> Size {
            Mono.measure_text(t, s)
        }
        fn line_height(&self, s: &TextStyle) -> f32 {
            Mono.line_height(s)
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for Recorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }
        fn fill_rect(&mut self, r: Rect, _c: Color) {
            self.fills.push(r);
        }
        fn stroke_rect(&mut self, r: Rect, _c: Color, _w: f32) {
            self.fills.push(r);
        }
        fn draw_text(&mut self, o: Pos, t: &str, _s: &TextStyle) -> f32 {
            self.texts.push((o.x, t.to_string()));
            t.chars().count() as f32 * 8.0
        }
        fn push_clip(&mut self, _r: Rect) {}
        fn pop_clip(&mut self) {}
    }

    fn mount(widget: &mut TextInput) {
        let mut cache = LayoutCache::new();
        widget.measure(
            &Mono,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        widget.arrange(Rect::new(0.0, 0.0, 240.0, 24.0), &Mono, &mut cache);
    }

    fn ctx() -> EventCtx {
        EventCtx::new(None, Size::new(240.0, 24.0))
    }

    /// 挂载并让"框架"授予焦点。
    ///
    /// 生产路径里 `focused` **只**由框架的 `Focus(true)` 事件设置；
    /// 单元测试里没有 UiTree，所以显式模拟一次。
    fn mount_focused(widget: &mut TextInput) {
        mount(widget);
        let mut c = ctx();
        let _ = widget.event(&mut c, &UiEvent::Focus(true));
    }

    fn ctrl_key(w: &mut TextInput, ctx: &mut EventCtx, key: Key, shift: bool) -> EventResult {
        w.event(
            ctx,
            &UiEvent::Key {
                key,
                modifiers: Modifiers {
                    ctrl: true,
                    shift,
                    ..Modifiers::default()
                },
            },
        )
    }

    #[test]
    fn ime_anchor_uses_the_scaled_line_height() {
        struct ScaledMono;

        impl TextMetrics for ScaledMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 16.0, 32.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                32.0
            }
            fn scale(&self) -> f32 {
                2.0
            }
        }

        let mut input = TextInput::new("scaled.ime");
        let mut cache = LayoutCache::new();
        input.measure(
            &ScaledMono,
            Constraints::loose(Size::new(480.0, 48.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 480.0, 48.0), &ScaledMono, &mut cache);
        let mut c = ctx();
        let _ = input.event(&mut c, &UiEvent::Focus(true));

        let anchor = input.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert_eq!(anchor.x, 16.0, "padding.left 必须按 DPI 缩放");
        assert_eq!(
            anchor.y, 40.0,
            "锚点应在 padding.top(8) + 缩放后行高(32) 处，而不是固定 16px"
        );
    }

    #[test]
    fn layout_uses_metrics_caret_positions_for_rtl() {
        let mut input = TextInput::new("rtl.layout");
        input.set_text("abc");
        let mut cache = LayoutCache::new();
        input.measure(
            &RtlProbe,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 24.0), &RtlProbe, &mut cache);

        assert_eq!(input.x_of_byte(0), 24.0);
        assert_eq!(input.x_of_byte(1), 16.0);
        assert_eq!(input.x_of_byte(3), 0.0);
        assert_eq!(input.byte_at_x(0.0), 3);
        assert_eq!(input.byte_at_x(23.0), 0);
    }

    #[test]
    fn duplicate_visual_x_tie_breaks_to_earlier_logical_boundary() {
        struct DuplicateStops;

        impl TextMetrics for DuplicateStops {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }
            fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
                if text != "abc" {
                    return None;
                }
                Some(ShapedLineMetrics {
                    width: 20.0,
                    carets: vec![
                        TextCaret { offset: 0, x: 0.0 },
                        TextCaret { offset: 1, x: 10.0 },
                        TextCaret { offset: 2, x: 10.0 },
                        TextCaret { offset: 3, x: 20.0 },
                    ],
                })
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }

        let mut input = TextInput::new("tie").with_text("abc");
        input.layout_from_metrics(&DuplicateStops);
        assert_eq!(
            input.byte_at_x(10.0),
            1,
            "同一个视觉 X 必须与 render/TextArea 一样取更早逻辑边界"
        );
    }

    /// 大文本排版必须按 cluster 增量量宽，不能对每个边界重走整段前缀。
    ///
    /// 旧实现逐个调用默认 `caret_x`，每个前缀都从 0 重新量，整体 O(n²)；
    /// 20 万字符的光标护栏测试因此从毫秒级变成数分钟。
    #[test]
    fn large_text_layout_measures_each_cluster_once() {
        struct CountingMono {
            calls: Cell<u64>,
        }
        impl TextMetrics for CountingMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                self.calls.set(self.calls.get() + 1);
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }

        let metrics = CountingMono {
            calls: Cell::new(0),
        };
        let text = "x".repeat(512);
        let mut input = TextInput::new("linear.layout").with_text(text);
        input.layout_from_metrics(&metrics);
        assert_eq!(input.layout.len(), 513, "每个 cluster 边界一条停靠点");
        assert!(
            metrics.calls.get() <= 520,
            "512 个 ASCII 字符触发了 {} 次 measure_text，说明又在重走前缀",
            metrics.calls.get()
        );
    }

    // ---------- 综合流程 ----------

    /// **回归**：编辑之后**同一帧内**的点击必须用新排版表映射。
    ///
    /// 编辑只返回 `Redraw`（不触发布局），旧实现在这一帧里仍用编辑前的排版表。
    /// 用"追加两个字符再点击"来区分：旧表只有 `a/b` 两格（中点在 4/12），
    /// 点行内 x=14 会一路走到"末尾"→ 光标 4；新表有 `a/b/c/d` 四格，
    /// x=14 落在 `c` 的左半边 → 光标 2。
    #[test]
    fn click_after_edit_in_the_same_frame_uses_fresh_layout() {
        let mut w = TextInput::new("input").with_text("ab");
        mount_focused(&mut w);
        // 渲染一次，让排版表按真实度量建好并缓存 cell 宽度
        let mut rec = Recorder::default();
        w.render(&mut rec);

        // 光标到末尾后追加两个字符：文本变 "abcd"，但**没有重排**
        w.buffer.set_cursor(w.buffer.len_bytes());
        for ch in ['c', 'd'] {
            let mut c = ctx();
            w.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Char(ch),
                    modifiers: Modifiers::default(),
                },
            );
        }
        assert_eq!(w.text(), "abcd");

        // 同一帧内点击：padding.left = 8，点 x = 22 → 行内 14
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(22.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            w.cursor(),
            2,
            "编辑后点击必须用新排版表（旧排版表里只有两格，会落到末尾 4）"
        );
    }
    #[test]
    fn full_flow_click_shift_select_replace_backspace() {
        let mut w = TextInput::new("input").with_text("abc中");
        mount_focused(&mut w);

        // 1) 点击：padding.left=8，文字起点 x=8；点 x=30 → 行内 22
        //    边界 0/8/16/24/40，22 更靠近 24（不是 16/24 的正中平局）→ byte 3
        let mut c = ctx();
        let r = w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(30.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(r.needs_redraw());
        // 新契约：点击只"请求"焦点，focused 由框架的 Focus(true) 设置\n        assert!(!w.is_focused(), "点击本身不应直接置位 focused");
        assert_eq!(c.focus_request.as_deref(), Some("input"));
        assert_eq!(w.cursor(), 3);
        assert_eq!(w.anchor(), 3);
        assert_eq!(w.selection(), None);

        // 2) Shift+Right 两次：先选 '中'，再尝试右移（已到末尾）
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.selection(), Some((3, 6)), "应选中整个 '中'");
        assert_eq!(w.buffer().selected_text(), Some("中"));

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.selection(), Some((3, 6)), "已在末尾，选区不变");

        // 3) 输入替换选区
        let r = w.event(&mut c, &UiEvent::Text("X".to_string()));
        // **新状态机：编辑只需 `Redraw`**。
        // 宽度已由父级锁死（`measure` 不再跟内容走），所以文字变化
        // 不会改变布局；旧期望 `Relayout` 是"宽度跟内容走"那个时代的产物，
        // 而那正是打字引发整窗重绘的根因，已被废弃。
        assert!(r.needs_redraw() && !r.needs_relayout());
        assert_eq!(w.text(), "abcX");
        assert_eq!(w.cursor(), 4);
        assert_eq!(w.anchor(), 4);
        assert_eq!(w.selection(), None);

        // 4) 退格删除 'X'
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.text(), "abc");
        assert_eq!(w.cursor(), 3);
        assert_eq!(w.anchor(), 3);
    }

    #[test]
    fn shift_selection_then_ctrl_a_then_replace() {
        let mut w = TextInput::new("i").with_text("hello");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.cursor(), 0);

        // Shift+Right 三次 → 选中 "hel"
        for _ in 0..3 {
            w.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Right,
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                },
            );
        }
        assert_eq!(w.selection(), Some((0, 3)));
        assert_eq!(w.buffer().selected_text(), Some("hel"));

        // Ctrl+A 全选
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('a'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.selection(), Some((0, 5)));

        // 输入替换全部
        w.event(&mut c, &UiEvent::Text("Y901".to_string()));
        assert_eq!(w.text(), "Y901");
        assert_eq!(w.cursor(), 4);
    }

    // ---------- 鼠标拖拽 ----------

    #[test]
    fn drag_creates_selection() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();

        // 按下在 x=8（byte 0）
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.anchor(), 0);

        // 拖到 x=8+24 → byte 3
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(32.0, 12.0),
            },
        );
        assert_eq!(w.selection(), Some((0, 3)));
        assert_eq!(w.buffer().selected_text(), Some("abc"));

        // 拖回 x=8+8 → byte 1（反向选择，锚点不动）
        // 拖回 x=8+8 → byte 1（反向选择，锚点不动；选区被规范化为 (0,1)）
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(16.0, 12.0),
            },
        );
        assert_eq!(w.selection(), Some((0, 1)));

        // 松开后继续移动不再改选区
        w.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(100.0, 12.0),
            },
        );
        assert_eq!(w.selection(), Some((0, 1)), "松开后选区保持");
    }

    // ---------- 键盘细节 ----------

    #[test]
    fn home_end_and_delete() {
        let mut w = TextInput::new("i").with_text("abc中");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::End,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.cursor(), 6);

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Home,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.cursor(), 0);

        // Delete 删掉光标后的 'a'
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Delete,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.text(), "bc中");
        assert_eq!(w.cursor(), 0);
    }

    #[test]
    fn ctrl_home_end_jump_to_document_bounds_and_extend_selection() {
        let mut w = TextInput::new("i").with_text("abc中");
        mount_focused(&mut w);
        let mut c = ctx();

        ctrl_key(&mut w, &mut c, Key::Home, false);
        assert_eq!(w.cursor(), 0, "Ctrl+Home 应到文首");
        ctrl_key(&mut w, &mut c, Key::End, false);
        assert_eq!(w.cursor(), 6, "Ctrl+End 应到文末");
        assert_eq!(w.selection(), None);

        ctrl_key(&mut w, &mut c, Key::Home, false);
        ctrl_key(&mut w, &mut c, Key::End, true);
        assert_eq!(w.selection(), Some((0, 6)), "Ctrl+Shift+End 应扩选到文末");
        ctrl_key(&mut w, &mut c, Key::Home, true);
        assert_eq!(
            w.selection(),
            None,
            "锚点已在文首时 Ctrl+Shift+Home 折叠选区"
        );

        // 反向扩选也要生效：从文末把锚点留在文末，光标移到文首。
        ctrl_key(&mut w, &mut c, Key::End, false);
        ctrl_key(&mut w, &mut c, Key::Home, true);
        assert_eq!(w.selection(), Some((0, 6)));
    }

    #[test]
    fn backspace_across_cjk() {
        let mut w = TextInput::new("i").with_text("a中");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(200.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.cursor(), 4, "点最右侧应落到末尾");

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.text(), "a", "一次退格删掉整个 '中'");
        assert_eq!(w.cursor(), 1);
    }

    #[test]
    fn unfocused_ignores_keyboard() {
        let mut w = TextInput::new("i").with_text("x");
        mount(&mut w);
        let mut c = ctx();

        let r = w.event(&mut c, &UiEvent::Text("z".to_string()));
        assert_eq!(r, EventResult::Ignored);
        assert_eq!(w.text(), "x");

        let r = w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Default::default(),
            },
        );
        assert_eq!(r, EventResult::Ignored);
        assert_eq!(w.text(), "x");
    }

    // ---------- 剪贴板 ----------

    #[test]
    fn copy_paste_through_clipboard() {
        let mut w = TextInput::new("i")
            .with_text("hello world")
            .with_clipboard(Box::new(MemoryClipboard::default()));
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        // 选中 "hello"
        for _ in 0..5 {
            w.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Right,
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                },
            );
        }
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('c'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );

        // 移到末尾粘贴
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::End,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('v'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.text(), "hello worldhello");
    }

    #[test]
    fn cut_copies_selection_and_undo_restores_it() {
        let mut w = TextInput::new("i")
            .with_text("hello world")
            .with_clipboard(Box::new(MemoryClipboard::default()));
        mount_focused(&mut w);
        let mut c = ctx();

        ctrl_key(&mut w, &mut c, Key::Char('a'), false);
        let r = ctrl_key(&mut w, &mut c, Key::Char('x'), false);
        assert!(r.needs_redraw(), "有选区时 Ctrl+X 应重画");
        assert_eq!(w.text(), "");
        assert_eq!(w.clipboard.get().as_deref(), Some("hello world"));
        assert_eq!(w.buffer().undo_depth(), 1, "Ctrl+X 必须记录一次撤销");

        let r = ctrl_key(&mut w, &mut c, Key::Char('z'), false);
        assert!(r.needs_redraw(), "Ctrl+Z 应恢复被剪切的正文");
        assert_eq!(w.text(), "hello world");
        assert_eq!(w.buffer().undo_depth(), 0);
        assert!(w.buffer().can_redo(), "撤销剪切后应可重做");
    }

    // ---------- 渲染 ----------

    #[test]
    fn render_draws_background_selection_caret() {
        let mut w = TextInput::new("i").with_text("ab");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );

        let mut rec = Recorder::default();
        w.render(&mut rec);

        assert!(
            rec.fills
                .iter()
                .any(|r| *r == Rect::new(0.0, 0.0, 240.0, 24.0)),
            "应画背景"
        );
        assert!(
            rec.fills.iter().any(|r| r.x == 8.0 && r.w == 8.0),
            "应有 8px 宽的选区高亮"
        );
        // **新行为：整串一次绘制**（不再逐字符），
        // 因此断言"画了整串"，而不是"画了单个 'a'"。
        // 逐字符绘制会让组件层与渲染层各自算一套字宽，
        // 比例字体下就会出现"有的字空隙大、有的字挤在一起"。
        assert!(
            rec.texts.iter().any(|(_, t)| t == "ab"),
            "应整串绘制文本，实际: {:?}",
            rec.texts
        );
        // 整串绘制：内容已在上一条断言里覆盖，这里只需确认没有逐字拆开。
        assert!(
            !rec.texts.iter().any(|(_, t)| t == "b"),
            "不应再逐字符绘制（否则字宽会被计两次）"
        );
        // 光标线（1.5px 宽）
        assert!(rec.fills.iter().any(|r| (r.w - 1.5).abs() < 0.01));
    }

    #[test]
    fn long_text_scrolls_to_follow_caret() {
        let mut w = TextInput::new("i");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        // 输入 40 个字符 = 320px，远超 224px 可视宽度
        w.event(&mut c, &UiEvent::Text("x".repeat(40)));
        assert_eq!(w.text().len(), 40);

        let mut rec = Recorder::default();
        w.render(&mut rec);
        assert!(w.scroll_x() > 0.0, "光标应把视口推着走");
        // 光标必须落在可视区内
        let caret_world = 8.0 + 40.0 * 8.0 - w.scroll_x();
        assert!(caret_world <= 240.0 - 8.0 + 1.0);
    }

    #[test]
    fn drag_outside_widget_still_selects_via_pointer_capture() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();

        // 在 x=16（byte 1）按下 → 请求指针捕获
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("i".to_string())),
            "MouseDown 必须请求指针捕获"
        );
        assert_eq!(w.cursor(), 1);

        // 拖到控件之外（x、y 都越界）：仍然要更新选区
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(1000.0, 500.0),
            },
        );
        assert_eq!(w.selection(), Some((1, 6)), "越界拖拽应扩选到末尾");

        // 在控件外抬起 → 释放捕获
        w.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(1000.0, 500.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "MouseUp 必须释放指针捕获"
        );
        assert!(!w.dragging);
    }

    #[test]
    fn set_text_during_drag_does_not_leave_pointer_capture_stuck() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(w.dragging);
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("i".to_string()))
        );

        w.set_text("new");
        assert!(!w.dragging, "整体替换必须清掉旧拖拽态");
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(1000.0, 500.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "拖拽态被 set_text 清掉后，MouseUp 仍必须释放捕获"
        );
    }

    #[test]
    fn semantics_expose_editor_state() {
        let mut w = TextInput::new("i").with_text("hi");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let sem = w.semantics();
        assert_eq!(sem.value, "hi");
        assert!(sem.actions.iter().any(|a| a.name == "set_text"));
        assert!(sem.props.iter().any(|(k, v)| k == "cursor" && v == "0"));
        assert!(sem.props.iter().any(|(k, _)| k == "focused"));
        assert_eq!(w.role(), Role::TEXT_INPUT);
        assert_eq!(Axis::Horizontal, Axis::Horizontal);
        let _ = set_text_args("x");
    }

    /// **提交即消费预编辑串**：`Compose` 写 `preedit`，`Text` 写 `buffer` 并清 `preedit`。
    ///
    /// 为何要测：真机上曾出现"多出一个字"，就是因为提交后 `preedit`
    /// 没清，界面把它叠在正文上又画了一遍。
    #[test]
    fn text_commit_clears_preedit() {
        let mut input = TextInput::new("t");
        let mut ctx = EventCtx::new(None, Size::new(200.0, 60.0));

        input.event(&mut ctx, &UiEvent::Focus(true));
        input.event(&mut ctx, &UiEvent::Compose("shezhi".into()));
        assert_eq!(input.preedit(), "shezhi", "组字中应显示拼音");

        input.event(&mut ctx, &UiEvent::Text("设置".into()));
        assert_eq!(input.text(), "设置", "提交的正文应进 buffer");
        assert!(input.preedit().is_empty(), "提交后必须清空预编辑串");
    }

    #[test]
    fn text_commit_clears_tree_pending_ime_candidate() {
        let mut tree = UiTree::new(Box::new(TextInput::new("ime.tree")));
        tree.layout(Size::new(240.0, 24.0), &Mono);
        tree.set_focus(Some("ime.tree".to_string()))
            .expect("文本框应可聚焦");

        tree.dispatch(&UiEvent::Compose("ni".into()));
        assert!(
            tree.take_pending_ime().is_some(),
            "组字事件必须产生候选窗请求"
        );

        tree.dispatch(&UiEvent::Compose("ni".into()));
        tree.dispatch(&UiEvent::Text("你".into()));
        assert_eq!(
            tree.take_pending_ime(),
            None,
            "提交后不得把提交前的候选窗坐标留给下一帧"
        );
    }

    #[test]
    fn empty_text_commit_only_clears_preedit() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let mut input = TextInput::new("t")
            .with_text("已有")
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        mount_focused(&mut input);

        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("ni".into()));
        assert_eq!(input.preedit(), "ni");
        let before = input.revision();

        let result = input.event(&mut c, &UiEvent::Text(String::new()));
        assert_eq!(result, EventResult::Redraw, "清掉可见预编辑需要重绘");
        assert_eq!(input.text(), "已有", "空提交不得改动正文");
        assert_eq!(input.revision(), before, "空提交不得让 revision 增长");
        assert_eq!(calls.get(), 0, "空提交不得触发 on_change");
        assert!(input.preedit().is_empty(), "空提交必须清掉预编辑串");

        let result = input.event(&mut c, &UiEvent::Text(String::new()));
        assert_eq!(
            result,
            EventResult::Ignored,
            "无预编辑的空提交必须是无副作用 no-op"
        );
        assert_eq!(input.text(), "已有");
        assert_eq!(input.revision(), before);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn focus_loss_clears_preedit_even_when_disabled() {
        let mut input = TextInput::new("t").with_text("abc");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("nihao".into()));
        assert_eq!(input.preedit(), "nihao");
        input.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));

        let mut c = ctx();
        let result = input.event(&mut c, &UiEvent::Focus(false));
        assert_eq!(result, EventResult::Redraw);
        assert!(!input.is_focused());
        assert!(input.preedit().is_empty(), "失焦不得保留 IME 组合串");
        assert!(
            input.last_click.is_none(),
            "失焦后不得保留上一次点击的双击判定"
        );

        let mut disabled = TextInput::new("d").with_text("abc").disabled(true);
        disabled.focused = true;
        disabled.preedit = "遗留".into();
        disabled.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));
        let mut c = ctx();
        let result = disabled.event(&mut c, &UiEvent::Focus(false));
        assert_eq!(result, EventResult::Redraw);
        assert!(!disabled.is_focused());
        assert!(
            disabled.preedit().is_empty(),
            "禁用状态收到迟到的失焦也必须清理组合串"
        );
        assert!(
            disabled.last_click.is_none(),
            "禁用状态收到迟到的失焦也必须清理双击判定"
        );
    }

    #[test]
    fn rpc_insert_text_clears_preedit() {
        let mut input = TextInput::new("t").with_text("a");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("zhong".into()));
        assert_eq!(input.preedit(), "zhong");

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", "中"),
            },
        );
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(input.text(), "a中");
        assert!(
            input.preedit().is_empty(),
            "RPC insert_text 是提交，旧组合串必须被消费"
        );
    }

    #[test]
    fn set_text_selection_applies_one_browser_snapshot() {
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen_for = Rc::clone(&seen);
        let mut input = TextInput::new("browser-snapshot")
            .with_text("old")
            .on_change(move |text| seen_for.borrow_mut().push(text.to_string()));
        mount_focused(&mut input);
        input.preedit = "ni".to_string();

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "ab你cd")
                    .set("anchor", 7usize)
                    .set("cursor", 2usize),
            },
        );
        assert!(result.needs_redraw());
        assert_eq!(input.text(), "ab你cd");
        assert_eq!(input.selection(), Some((2, 7)));
        assert_eq!(input.cursor(), 2);
        assert!(input.preedit().is_empty());
        assert_eq!(&*seen.borrow(), &["ab你cd".to_string()]);

        let depth = input.buffer().undo_depth();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "ab你cd")
                    .set("anchor", 0usize)
                    .set("cursor", 7usize),
            },
        );
        assert!(result.needs_redraw(), "只移动选区也要重画光标");
        assert_eq!(input.selection(), Some((0, 7)));
        assert_eq!(input.buffer().undo_depth(), depth, "选区移动不记撤销");
        assert_eq!(seen.borrow().len(), 1, "纯选区变化不得重复回调 on_change");

        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "ab你cd")
                    .set("anchor", 0usize)
                    .set("cursor", 7usize),
            },
        );
        assert!(!result.needs_redraw(), "同文本同选区必须是无副作用 no-op");
        assert_eq!(input.selection(), Some((0, 7)));
        assert_eq!(seen.borrow().len(), 1);
    }

    #[test]
    fn double_click_window_follows_tree_and_explicit_override_wins() {
        let mut input = TextInput::new("input");
        assert_eq!(input.get_double_click_window(), DEFAULT_DOUBLE_CLICK_WINDOW);

        let mut c = ctx();
        c.double_click_window = Duration::ZERO;
        input.event(&mut c, &UiEvent::Tick);
        assert!(
            input.get_double_click_window().is_zero(),
            "未显式覆盖时应跟随树级平台值"
        );

        let mut explicit = TextInput::new("explicit").double_click_window(Duration::from_secs(10));
        let mut c = ctx();
        c.double_click_window = Duration::ZERO;
        explicit.event(&mut c, &UiEvent::Tick);
        assert_eq!(
            explicit.get_double_click_window(),
            Duration::from_secs(10),
            "控件显式间隔必须优先于平台值"
        );
    }

    #[test]
    fn mouse_up_without_own_capture_does_not_release_another_owner() {
        let mut input = TextInput::new("i").with_text("abc");
        mount(&mut input);

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        assert_eq!(result, EventResult::Ignored);
        assert!(
            c.pointer_capture.is_none(),
            "没有自己的捕获时，MouseUp 不得请求 Release（会误清祖先/其他控件）"
        );
    }

    #[test]
    fn rpc_set_text_without_own_capture_does_not_release_another_owner() {
        let mut input = TextInput::new("i").with_text("abc");
        mount_focused(&mut input);

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text".into(),
                args: Json::obj().set("text", "external"),
            },
        );

        assert_eq!(result, EventResult::Redraw);
        assert_eq!(input.text(), "external");
        assert!(
            c.pointer_capture.is_none(),
            "RPC set_text 没有本控件捕获时不得误清其他捕获者"
        );
    }

    #[test]
    fn bubbled_mouse_down_does_not_take_focus_or_capture() {
        let mut input = TextInput::new("i").with_text("abc");
        mount(&mut input);
        input.buffer.set_cursor(0);

        let mut c = ctx();
        c.phase = EventPhase::Bubble;
        let result = input.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        assert_eq!(result, EventResult::Ignored);
        assert!(c.focus_request.is_none());
        assert!(c.pointer_capture.is_none());
        assert_eq!(input.cursor(), 0, "冒泡阶段的祖先不得改子控件的落点");
    }

    #[test]
    fn change_callback_and_command_follow_real_edits_only() {
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = seen.clone();
        let mut input = TextInput::new("input")
            .with_text("a")
            .on_change(move |text| sink.borrow_mut().push(text.to_string()))
            .change_command(Command::app("text:changed", Json::Null));
        mount_focused(&mut input);

        let mut c = ctx();
        input.event(&mut c, &UiEvent::Text("b".into()));
        assert_eq!(input.text(), "ab");
        assert_eq!(*seen.borrow(), vec!["ab".to_string()]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("文本变化必须发出应用命令");
        };
        assert_eq!(name, "text:changed");
        assert_eq!(args.get("text").and_then(Json::as_str), Some("ab"));
        assert_eq!(args.get("cursor").and_then(Json::as_f64), Some(2.0));

        // 光标移动与选区变化不是文本变化。
        let before = seen.borrow().len();
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(c.commands.is_empty());
        assert_eq!(seen.borrow().len(), before);

        // 退格是真编辑，必须再次通知。
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(input.text(), "b");
        assert_eq!(seen.borrow().last().map(String::as_str), Some("b"));
        assert_eq!(c.commands.len(), 1);

        // RPC / 无障碍写入同样属于外部可见的文本变化。
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", "!"),
            },
        );
        // 退格后光标停在开头，insert_text 应插在当前位置。
        assert_eq!(input.text(), "!b");
        assert_eq!(seen.borrow().last().map(String::as_str), Some("!b"));
        assert_eq!(c.commands.len(), 1);
    }

    #[test]
    fn programmatic_set_text_does_not_echo_change() {
        let calls = Rc::new(RefCell::new(0usize));
        let counter = calls.clone();
        let mut input = TextInput::new("input")
            .with_text("a")
            .on_change(move |_| *counter.borrow_mut() += 1);
        mount_focused(&mut input);
        input.set_text("external");

        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(*calls.borrow(), 0, "应用回写文本不应产生伪变更事件");
    }

    #[test]
    fn programmatic_set_text_clears_preedit_selection_and_transient_state() {
        let mut input = TextInput::new("input").with_text("旧文本");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("nihao".into()));
        assert_eq!(input.preedit(), "nihao");
        input.buffer.select_all();
        assert!(input.selection().is_some());
        input.scroll_x = 24.0;
        input.dragging = true;
        input.last_click = Some((Instant::now(), Pos::new(2.0, 2.0)));

        input.set_text("外部");
        assert_eq!(input.text(), "外部");
        assert!(input.preedit().is_empty(), "程序化整体替换必须清掉旧组合串");
        assert_eq!(input.selection(), None, "旧选区不能跨整体替换保留");
        assert_eq!(input.cursor(), "外部".len());
        assert_eq!(input.scroll_x(), 0.0, "新文本应从左侧开始显示");
        assert!(!input.dragging, "旧拖拽态不能跨文本替换继承");
        assert!(input.last_click.is_none(), "旧双击判定不能作用到新文本");

        let mut c = ctx();
        input.event(&mut c, &UiEvent::Text("X".into()));
        assert_eq!(input.text(), "外部X", "下一次输入必须接在替换后的文本上");
    }

    #[test]
    fn enter_submits_without_inserting_a_newline() {
        let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = submitted.clone();
        let mut input = TextInput::new("input")
            .with_text("query")
            .on_submit(move |text| sink.borrow_mut().push(text.to_string()))
            .submit_command(Command::app("search:submit", Json::Null));
        mount_focused(&mut input);

        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(input.text(), "query", "单行输入不能插入换行");
        assert_eq!(*submitted.borrow(), vec!["query".to_string()]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("Enter 必须发出提交命令");
        };
        assert_eq!(name, "search:submit");
        assert_eq!(args.get("text").and_then(Json::as_str), Some("query"));

        // 自动重复的 Enter 不能连续提交。
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::KeyRepeat {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(submitted.borrow().len(), 1);
        assert!(c.commands.is_empty());
    }
}
