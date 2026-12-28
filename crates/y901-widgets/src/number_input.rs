//! NumberInput：**可键盘编辑的数值输入框**（带步进、范围钳制与格式化）。
//!
//! ## 为什么单独做一个组件
//!
//! `TextInput` 是"任意文本"，而数值输入有它自己的规则：
//! 只能出现数字 / 一个小数点 / 前导负号；↑↓ 要步进；失焦或回车要**规范化**
//! （`"007"` → `7`、`"1."` → `1`、越界 → 夹到 min/max）。把这些塞进 `TextInput`
//! 会让两个组件的语义都变模糊。
//!
//! ## 交互约定
//!
//! | 输入 | 行为 |
//! |---|---|
//! | 数字 / `-` / `.` | 追加到编辑缓冲（越界字符直接忽略） |
//! | 换行 / 段落分隔符 | 直接忽略（数值框永远保持单行） |
//! | Backspace / Delete | 删光标前/后一个字符（有选区时删选区） |
//! | Ctrl+Backspace / Ctrl+Delete | 按 UAX #29 字素簇边界删前/后一个词 |
//! | ← / → / Ctrl+← / Ctrl+→ | 移动编辑光标 / 按词移动（Shift 扩展选区） |
//! | Ctrl+A / C / X / V | 全选、复制、剪切、粘贴（只保留数值字符） |
//! | Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z | 撤销 / 重做 |
//! | Home / End / Ctrl+Home / Ctrl+End | 跳到缓冲文首/文末（Shift 扩展选区） |
//! | ↑ / ↓ | 按 `step` 加减（`Shift` × 10） |
//! | 滚轮 | 按 `step` 加减（正数向上；`Shift` × 10） |
//! | 鼠标单击 / 拖拽 | 按实测字形宽度定位光标 / 扩展选区 |
//! | 鼠标双击 | 全选当前数值文本 |
//! | Enter | 提交（解析 → 钳制 → 规范化 → 发命令） |
//! | Esc | 放弃编辑，恢复上一个已提交值 |
//! | IME 组合输入 | 预编辑串只覆盖显示，不写入数值缓冲；提交后按数值规则过滤，组合中 Esc 先取消组合 |
//!
//! 未提交的编辑不会被外部读到 —— `value()` 始终返回**已提交值**。
//! 已提交值变化可通过 [`NumberInput::on_change`] / [`NumberInput::change_command`]
//! 观察；按 `Enter` 还可通过 [`NumberInput::on_submit`] / [`NumberInput::submit_command`]
//! 单独收到确认事件。命令参数均为 `{"value": f64}`。

use std::ops::Range;
use std::time::Duration;

use crate::clipboard::{Clipboard, NullClipboard};
use crate::single_line_text;
use crate::text_input::{
    ime_surrounding_window, paint_preedit_composition, preedit_after_x, preedit_cursor_x_in_shape,
    preedit_origin_x, shape_visual_text, single_line_offset, visual_line_approx,
    PreeditMetricsCache, VisualLineShape,
};
use web_time::Instant;
use y901_ui::theme::ThemeTokens;
use y901_ui::typography::TypographyMetrics;
use y901_ui::widget::FlexItem;
use y901_ui::TextBuffer;
use y901_ui::{
    Color, Composition, CompositionAttributeRange, CompositionClauseRange, Constraints,
    DocumentSelection, EventCtx, EventPhase, EventResult, FontGeneration, InputKind, Key, Pos,
    Rect, RenderCtx, Role, Semantics, Size, State, TextDirection, TextMetrics,
    TextStoreCapabilities, TextStoreRevision, TextStoreSnapshot, TextStyle, TypographyStyle,
    UiEvent, Widget, DEFAULT_DOUBLE_CLICK_WINDOW,
};

/// 光标线宽；绘制与 IME caret 矩形共用同一几何。
const CARET_W: f32 = 1.0;

/// 数值变化 / 提交回调的统一签名。
type ValueCallback = Box<dyn FnMut(f64)>;

/// 编辑缓冲提交后的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommitOutcome {
    /// 没有编辑缓冲；当前已提交值仍然有效。
    NoBuffer,
    /// 缓冲无法解析成有限数值。
    Invalid,
    /// 解析成功，但规范化后与原值相同。
    Unchanged,
    /// 解析成功并改变了已提交值。
    Changed,
}

/// 把浏览器/剪贴板文本过滤成数值框可接受的单行文本。
///
/// 返回的 `offsets` 把原文字节偏移映射到净化后的偏移；非法字符区间折叠到同一
/// 位置，因此快照里的选区不会指向半个字符或越界。负号沿用逐键规则：空缓冲
/// 可直接插入，只有前导零时把负号移到最前面。
fn normalized_decimal_separator(separator: char) -> char {
    if separator == ',' {
        ','
    } else {
        '.'
    }
}

fn is_decimal_input(ch: char, separator: char) -> bool {
    ch == separator || (separator == ',' && ch == '.')
}

fn parse_numeric_text(text: &str, separator: char) -> Option<f64> {
    let trimmed = text.trim();
    let parsed = if separator == ',' {
        trimmed.replace(',', ".").parse::<f64>()
    } else {
        trimmed.parse::<f64>()
    };
    parsed.ok().filter(|value| value.is_finite())
}

fn format_numeric_text(value: f64, decimals: usize, separator: char) -> String {
    let text = format!("{:.*}", decimals, value);
    if separator == ',' {
        text.replace('.', ",")
    } else {
        text
    }
}

fn sanitize_numeric_text(text: &str, decimals: usize, separator: char) -> (String, Vec<usize>) {
    let separator = normalized_decimal_separator(separator);
    let mut out = String::new();
    let mut offsets = vec![0usize; text.len() + 1];
    let mut seen_separator = false;
    let mut leading_minus = false;
    for (start, ch) in text.char_indices() {
        let end = start + ch.len_utf8();
        let new_start = out.len();
        for slot in &mut offsets[start..end] {
            *slot = new_start;
        }
        match ch {
            '0'..='9' => out.push(ch),
            ch if is_decimal_input(ch, separator) && decimals > 0 && !seen_separator => {
                seen_separator = true;
                out.push(separator);
            }
            '-' if out.is_empty() => out.push('-'),
            '-' if !leading_minus && !out.contains('-') && out.chars().all(|c| c == '0') => {
                // 延迟插入：先按原位置记录所有偏移，最后统一后移一位，
                // 否则负号之前的光标会被映射到 "-0" 的负号与零之间。
                leading_minus = true;
            }
            _ => {}
        }
        offsets[end] = out.len();
    }
    if leading_minus {
        out.insert(0, '-');
        for offset in &mut offsets {
            *offset += 1;
        }
    }
    offsets[text.len()] = out.len();
    (out, offsets)
}

fn action_arg_usize(args: &y901_ui::json::Json, key: &str, fallback: usize) -> usize {
    args.get(key)
        .and_then(|value| value.as_f64())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value.min(usize::MAX as f64) as usize)
        .unwrap_or(fallback)
}

/// 数值输入框。
pub struct NumberInput {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（不再拿 id 顶替）。
    label: String,
    key: u64,
    /// 已提交值。
    value: f64,
    /// 编辑缓冲（聚焦时用它渲染；`None` = 不在编辑态）。
    ///
    /// 用 [`TextBuffer`] 而不是 `String`：`Home/End` / `Ctrl+Home/End`
    /// 需要真实的光标与 Shift 选区；数值框只接受很少的字符，但光标语义
    /// 应与单行文本输入一致。
    buffer: Option<TextBuffer>,
    /// 剪贴板：默认空实现；应用可注入系统剪贴板。
    clipboard: Box<dyn Clipboard>,
    /// 是否持有焦点。
    focused: bool,
    /// 最近一次 `Focus(true)` 是否来自 `:focus-visible` 来源。
    ///
    /// 只在键盘/程序化聚焦时为真，用于决定是否绘制主题焦点环；指针聚焦不画。
    focus_visible: bool,
    /// 步进值（↑↓ 的粒度）。
    step: f64,
    /// 最小值。
    min: Option<f64>,
    /// 最大值。
    max: Option<f64>,
    /// 展示的小数位数（`0` = 整数）。
    decimals: usize,
    /// 小数分隔符（只使用 `'.'` 或 `','`；默认 `'.'`）。
    decimal_separator: char,
    /// 已提交值变化时发出的命令（历史 `.command()` 别名共用此槽位）。
    command: Option<y901_ui::Command>,
    /// 已提交值变化回调。
    on_change: Option<ValueCallback>,
    /// 按 Enter 确认时的回调。
    on_submit: Option<ValueCallback>,
    /// 按 Enter 确认时的命令。
    submit_command: Option<y901_ui::Command>,
    /// 是否禁用。
    disabled: bool,
    rect: Rect,
    /// 编辑文本各字节边界的横坐标，供鼠标点击定位光标。
    ///
    /// 数值框虽然字符集很小，但比例字体下 `1`、`.`、`-` 的宽度并不相同，
    /// 不能按 `字符数 × 单元格宽` 推算。这里保存的是最近一次
    /// `measure`/`render` 用真实字体度量出的结果。
    caret_stops: Vec<(usize, f32)>,
    /// `caret_stops` 对应的文本；文本变化时重建。
    caret_stops_text: String,
    /// `caret_stops` 使用的 DPI 缩放；缩放变化时同一文本也必须重建。
    caret_stops_scale: f32,
    /// `caret_stops` 使用的字体 generation；字体上下文或 revision 变化时必须重建。
    caret_stops_generation: Option<FontGeneration>,
    /// 首次点击发生在 `Focus(true)` 之前时，先记住目标字节，等焦点真正
    /// 授予后再落到新建立的编辑缓冲上。
    pending_caret: Option<usize>,
    /// 首次点击若是双击，焦点授予后应全选而不是只落光标。
    pending_select_all: bool,
    /// 当前左键拖拽是否仍在扩展选区。
    dragging: bool,
    /// 指针捕获是否由本控件持有；MouseUp 只在持有时请求释放。
    capture_owned: bool,
    /// 上一次左键按下的时间与位置，用于识别双击。
    last_click: Option<(Instant, Pos)>,
    /// 双击判定间隔；未显式设置时跟随 `EventCtx` 的平台值。
    double_click_window: Duration,
    double_click_window_explicit: bool,
    item: FlexItem,
    scale: f32,
    tokens: ThemeTokens,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// 有效文档文本纪元；文本内容变化时递增，用于同步 IME 文本存储修订号。
    text_epoch: u64,
    /// IME surrounding-text 快照修订号。
    text_store_revision: TextStoreRevision,
    /// 活动 IME 组合态；提交前不会写入数值缓冲。
    preedit: Composition,
    /// 最近一次真实渲染的 preedit 几何，供事件阶段复用。
    preedit_metrics: Option<PreeditMetricsCache>,
    /// 当前度量下的行高；绘制、候选锚点与 IME caret 矩形共用。
    line_h: f32,
    /// 事件阶段近似 preedit 时使用的 ASCII / CJK 字符宽度。
    cell_w: f32,
    wide_w: f32,
    /// 上次渲染使用的前景色；事件阶段据此重建 preedit 样式。
    last_text_fg: Option<Color>,
}

/// `NumberInput` 跨整树重建时保留的未提交编辑状态。
///
/// `buffer` 是完整克隆：文本、光标/选区与撤销历史一起迁移。
/// `value` 用于拒绝把旧草稿恢复到已被外部改成另一值的控件上。
/// 焦点由 `UiTree` 统一管理，不在此快照里。
#[derive(Clone, Debug)]
pub struct NumberInputState {
    buffer: Option<TextBuffer>,
    value: f64,
    preedit: Composition,
    dragging: bool,
    capture_owned: bool,
}

impl NumberInput {
    /// 新建数值输入框（默认值 0，step 1，无范围，整数显示）。
    pub fn new(id: impl Into<String>, value: f64) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        // **非法初值不进入状态**：`NaN`/`inf` 一旦落进 `value`，格式化与钳制都会
        // 传下去（`clamp` 只比大小，不做有限性检查），最后是界面显示 `NaN`。
        let value = if value.is_finite() { value } else { 0.0 };
        Self {
            label: String::new(),
            id,
            key,
            value,
            buffer: None,
            clipboard: Box::new(NullClipboard),
            focused: false,
            focus_visible: false,
            step: 1.0,
            min: None,
            max: None,
            decimals: 0,
            decimal_separator: '.',
            command: None,
            on_change: None,
            on_submit: None,
            submit_command: None,
            disabled: false,
            rect: Rect::ZERO,
            caret_stops: Vec::new(),
            caret_stops_text: String::new(),
            caret_stops_scale: 0.0,
            caret_stops_generation: None,
            pending_caret: None,
            pending_select_all: false,
            dragging: false,
            capture_owned: false,
            last_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            item: FlexItem::default(),
            scale: 1.0,
            tokens: ThemeTokens::DEFAULT,
            typography: None,
            text_epoch: 0,
            text_store_revision: TextStoreRevision::new(0),
            preedit: Composition::empty(),
            preedit_metrics: None,
            line_h: 0.0,
            cell_w: 0.0,
            wide_w: 0.0,
            last_text_fg: None,
        }
    }

    /// 无障碍名称（读屏器念的名字）。见 `Switch::label` 的说明。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 步进值（`↑`/`↓` 每次加减这么多；`Shift` 时 ×10）。
    pub fn step(mut self, step: f64) -> Self {
        if step.is_finite() && step > 0.0 {
            self.step = step;
        }
        self
    }

    /// 取值范围（提交时钳制到这里）。
    pub fn range(mut self, min: f64, max: f64) -> Self {
        if min.is_finite() && max.is_finite() && min <= max {
            self.min = Some(min);
            self.max = Some(max);
            // **钳制后再按 `decimals` 规范化**：否则 `value()` 会保留比任何提交路径
            // 都多的精度（显示 1.23、语义里是 1.23456），两边对不上。
            self.value = self.clamp(self.round(self.value));
        }
        self
    }

    /// 小数位数（`0..=6`；会用于展示与规范化的四舍五入）。
    pub fn decimals(mut self, places: usize) -> Self {
        self.decimals = places.min(6);
        // 改小数位后**立刻按新精度规范化**：`NumberInput::new("n", 1.23456).decimals(2)`
        // 旧实现里 `value()` 仍是 1.23456，而框里显示 1.23、`semantics` 也写 1.23。
        self.value = self.clamp(self.round(self.value));
        self
    }

    /// 设置小数分隔符（只接受 `'.'` 或 `','`；默认 `'.'`）。
    ///
    /// 设为 `','` 后，展示文本、编辑缓冲与语义值都使用逗号；键入、粘贴与
    /// 全文快照同时接受逗号或点号，并统一规范化为逗号。默认 `'.'` 保持旧行为
    /// （逗号被过滤）。其他字符会被忽略并保留当前分隔符。
    pub fn decimal_separator(mut self, separator: char) -> Self {
        if !matches!(separator, '.' | ',') {
            return self;
        }
        if self.decimal_separator == separator {
            return self;
        }
        let mark = self.text_store_mark();
        let before_display = self.buffer.is_none().then(|| self.display_text());
        self.decimal_separator = separator;
        self.preedit.clear();
        self.preedit_metrics = None;
        let mut buffer_changed = false;
        if let Some(buf) = self.buffer.take() {
            let raw = buf.text().to_string();
            let raw_len = raw.len();
            let anchor = buf.anchor().min(raw_len);
            let cursor = buf.cursor().min(raw_len);
            let (text, offsets) = sanitize_numeric_text(&raw, self.decimals, separator);
            let mut next = TextBuffer::from_text(text);
            next.set_selection(offsets[anchor], offsets[cursor]);
            buffer_changed = raw != next.text();
            self.buffer = Some(next);
        }
        if buffer_changed {
            self.note_text_epoch();
        }
        if self.buffer.is_none() && before_display.as_deref() != Some(self.display_text().as_str())
        {
            self.note_text_epoch();
        }
        self.sync_text_store_revision(mark);
        self
    }

    /// 注入剪贴板实现（默认 `NullClipboard`：复制/剪切/粘贴退化为无操作）。
    ///
    /// 数值框只会把可接受数字、单个小数点和前导负号写入缓冲；粘贴内容里的
    /// 其它字符会被忽略，与逐键输入使用同一套过滤规则。
    pub fn with_clipboard(mut self, clipboard: Box<dyn Clipboard>) -> Self {
        self.clipboard = clipboard;
        self
    }

    /// 设置双击全选的最大间隔。
    ///
    /// 未调用本方法时，控件跟随 [`y901_ui::UiTree::set_double_click_window`]
    /// 注入的平台值；`Duration::ZERO` 等价于禁用双击全选。
    pub fn double_click_window(mut self, window: Duration) -> Self {
        self.double_click_window = window;
        self.double_click_window_explicit = true;
        self
    }

    /// 当前双击全选判定间隔。
    pub fn get_double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 已提交值变化时发出的命令（参数 `{"value": f64}`）。
    ///
    /// 这是历史名称，等价于 [`NumberInput::change_command`]；两者写同一个槽位，
    /// 后调用者覆盖先调用者。
    pub fn command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 已提交值变化命令（参数 `{"value": f64}`）。
    ///
    /// 覆盖按 `Enter` / 失焦提交、`↑` / `↓` 步进、RPC `set_value` 与 `step`；
    /// 普通键入只修改编辑缓冲，在值真正提交前不会发命令。程序侧
    /// [`NumberInput::set_value`] 是外部状态同步，不触发该命令。
    pub fn change_command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 已提交值变化回调：参数为规范化后的 `f64`。
    ///
    /// 触发边界与 [`NumberInput::change_command`] 一致；`Esc` 放弃编辑、
    /// 非法输入和程序侧 `set_value()` 均不会触发。
    pub fn on_change(mut self, f: impl FnMut(f64) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 提交回调：按 `Enter` 确认时触发。
    ///
    /// 没有编辑缓冲（例如 Tab 聚焦后直接回车）时确认当前已提交值；
    /// 有缓冲时必须能解析成有限数值。即使规范化后的值与当前值相同也会触发；
    /// 非法/空缓冲不会提交。失焦只提交值变化，不算一次显式提交。
    pub fn on_submit(mut self, f: impl FnMut(f64) + 'static) -> Self {
        self.on_submit = Some(Box::new(f));
        self
    }

    /// 提交命令：按 `Enter` 确认时发出，参数 `{"value": f64}`。
    ///
    /// 自动重复的 `Enter` 会被框架的重复键规则吞掉，不会连续提交。
    pub fn submit_command(mut self, cmd: y901_ui::Command) -> Self {
        self.submit_command = Some(cmd);
        self
    }

    /// 是否禁用（禁用后不接收事件，也不进 Tab 遍历）。
    ///
    /// 禁用会丢弃未提交的编辑缓冲；内部焦点镜像仍由 `UiTree` 事件维护，
    /// 运行时切换请用
    /// [`NumberInput::set_disabled`]。
    pub fn disabled(mut self, on: bool) -> Self {
        self.set_disabled(on);
        self
    }

    /// 运行时切换禁用状态。
    ///
    /// 返回：`true` = 状态确实改变。
    ///
    /// 切换为禁用时**丢弃未提交的编辑缓冲**，但保留内部焦点镜像：
    /// `focused` 是 `UiTree` 焦点状态的镜像，不能由组件在禁用时擅自清零。
    /// 框架对“同 id `set_focus`”是合法 no-op（不会重发 `Focus(true)`）；
    /// 若这里先清掉镜像，重新启用后会永久卡在未聚焦状态。
    ///
    /// 若调用方在禁用期间真的把焦点移走，框架会派发 `Focus(false)`，这里
    /// 仍会清掉镜像；重新启用后再正常 `set_focus` 即可。已提交值保持不变。
    ///
    /// **焦点迁移由调用方决定**：组件拿不到 `UiTree`。如果禁用时它正持有
    /// 框架焦点，调用方可以保持原位（重新启用后可直接继续编辑），也可以把
    /// 焦点移到其他节点；后者会通过 `Focus(false)` 清掉这里的镜像。
    /// **不自动标脏**：随后调用 `tree.invalidate(id)`（尺寸不变，无需重排）。
    pub fn set_disabled(&mut self, on: bool) -> bool {
        if self.disabled == on {
            return false;
        }
        let mark = self.text_store_mark();
        self.disabled = on;
        self.preedit.clear();
        self.preedit_metrics = None;
        if on {
            self.clear_pointer_gesture();
            self.buffer = None;
        } else if self.focused {
            // 框架焦点仍在同 id 时，set_disabled(false) 的调用方通常不会
            // （也无法）再触发一次 Focus(true)；把编辑缓冲恢复到当前值。
            self.buffer = Some(TextBuffer::from_text(format_numeric_text(
                self.value,
                self.decimals,
                self.decimal_separator,
            )));
        }
        self.sync_text_store_revision(mark);
        true
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 数值文本、选区几何、光标停靠点与 caret 都走 styled 度量/绘制 hook；
    /// 文字颜色仍来自控件主题状态。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 当前**已提交**值。
    pub fn value(&self) -> f64 {
        self.value
    }

    /// 当前 IME 预编辑串（尚未写入数值缓冲）。
    pub fn preedit(&self) -> &str {
        self.preedit.text()
    }

    /// 当前只读 IME 文本存储修订号。
    ///
    /// 已提交文档文本或选区变化时递增；瞬时 preedit 生命周期不推进修订号，
    /// 平台在组合前缓存的快照在组合期间仍可校验。平台异步回调必须携带并
    /// 核对该值，过期结果不得写回。
    pub fn text_store_revision(&self) -> TextStoreRevision {
        self.text_store_revision
    }

    /// 截取经校验的只读 IME surrounding-text 快照。
    ///
    /// `window` 是完整文档中的 UTF-8 字节半开区间，两端必须落在字素簇边界；
    /// 当前选区必须完整落在窗口内。禁用或活动组合态一律 fail closed。
    pub fn text_store_snapshot(
        &self,
        window: Range<usize>,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.disabled {
            return None;
        }
        let (document, selection) = self.document_parts();
        TextStoreSnapshot::capture(
            self.text_store_revision,
            document.as_ref(),
            window,
            selection,
            true,
            self.preedit.is_active(),
            capabilities,
        )
    }

    /// 以编程方式设置值（钳制 + 规范化；会触发重绘）。
    ///
    /// 返回：`true` = 值真的变了。
    ///
    /// 这是应用把自己的状态同步给控件，**不会**触发变更回调/命令，
    /// 避免应用回写自身状态时收到伪事件。RPC / 无障碍 `set_value` 动作属于
    /// 外部编辑，仍会通知。
    pub fn set_value(&mut self, v: f64) -> bool {
        let mark = self.text_store_mark();
        let changed = self.store_value(v);
        // 有效的程序化写入即使与已提交值相同，也必须丢弃残留草稿和指针手势，
        // 否则界面会继续显示旧草稿，与 `value()` 不一致。非有限值仍整体拒绝。
        if v.is_finite() {
            self.clear_pointer_gesture();
            self.buffer = None;
            self.preedit.clear();
            self.preedit_metrics = None;
        }
        self.sync_text_store_revision(mark);
        changed
    }

    /// 写入规范化后的有限值；不碰编辑缓冲，也不发通知。
    fn store_value(&mut self, v: f64) -> bool {
        if !v.is_finite() {
            return false;
        }
        let v = self.clamp(self.round(v));
        if (self.value - v).abs() < f64::EPSILON {
            return false;
        }
        self.value = v;
        self.note_text_epoch();
        true
    }

    fn note_text_epoch(&mut self) {
        self.text_epoch = self.text_epoch.wrapping_add(1);
    }

    fn bump_text_store_revision(&mut self) {
        self.text_store_revision = self.text_store_revision.next();
    }

    fn text_store_signature(&self) -> (u64, Option<(usize, usize)>) {
        (
            self.text_epoch,
            self.buffer
                .as_ref()
                .map(|buffer| (buffer.anchor(), buffer.cursor())),
        )
    }

    fn text_store_mark(&self) -> (TextStoreRevision, (u64, Option<(usize, usize)>)) {
        (self.text_store_revision, self.text_store_signature())
    }

    fn sync_text_store_revision(
        &mut self,
        mark: (TextStoreRevision, (u64, Option<(usize, usize)>)),
    ) {
        let (revision, signature) = mark;
        if self.text_store_revision == revision && self.text_store_signature() != signature {
            self.bump_text_store_revision();
        }
    }

    fn document_parts(&self) -> (std::borrow::Cow<'_, str>, DocumentSelection) {
        match &self.buffer {
            Some(buffer) => (
                std::borrow::Cow::Borrowed(buffer.text()),
                DocumentSelection::new(buffer.anchor(), buffer.cursor()),
            ),
            None => {
                let text = format_numeric_text(self.value, self.decimals, self.decimal_separator);
                let len = text.len();
                (
                    std::borrow::Cow::Owned(text),
                    DocumentSelection::new(len, len),
                )
            }
        }
    }

    fn clamp(&self, v: f64) -> f64 {
        let mut v = v;
        if let Some(min) = self.min {
            v = v.max(min);
        }
        if let Some(max) = self.max {
            v = v.min(max);
        }
        v
    }

    fn round(&self, v: f64) -> f64 {
        let factor = 10f64.powi(self.decimals as i32);
        (v * factor).round() / factor
    }

    /// 展示用文本（编辑态用缓冲，否则用格式化后的值）。
    fn display_text(&self) -> String {
        match &self.buffer {
            Some(b) => b.text().to_string(),
            None => format_numeric_text(self.value, self.decimals, self.decimal_separator),
        }
    }

    /// 同步布局度量里的 DPI/主题，并按新的 scale 刷新 caret 停靠表。
    ///
    /// `measure` 与 `arrange` 必须共用同一入口：否则仅重新 arrange（例如窗口跨
    /// 显示器导致 DPI 变化）会留下旧 scale / 旧 caret stops，造成绘制、命中和光标
    /// 位置使用两套几何。
    fn sync_layout_metrics(&mut self, m: &dyn TextMetrics) {
        self.scale = crate::normalized_scale(m.scale());
        self.tokens = m.theme_tokens();
        let text = self.display_text();
        let style = TextStyle::default();
        let generation = m.font_generation();
        let typography = self.typography.clone();
        self.line_h = match typography.as_ref() {
            Some(typography) => m.line_height_styled(typography),
            None => m.line_height(&style),
        };
        match typography.as_ref() {
            Some(typography) => {
                if self.preedit.is_active() {
                    let styled = TypographyMetrics::new(m, typography);
                    self.cell_w = TextBuffer::char_width('M', &styled, &style).max(0.0);
                    self.wide_w = TextBuffer::char_width('中', &styled, &style).max(self.cell_w);
                }
                self.refresh_caret_stops(&text, generation, |offset| {
                    m.caret_x_styled(&text, offset, typography)
                });
            }
            None => {
                self.cell_w = TextBuffer::char_width('M', m, &style).max(0.0);
                self.wide_w = TextBuffer::char_width('中', m, &style).max(self.cell_w);
                self.refresh_caret_stops(&text, generation, |offset| {
                    m.caret_x(&text, offset, &style)
                });
            }
        }
    }

    /// 解析并消费编辑缓冲。
    fn commit_buffer(&mut self) -> CommitOutcome {
        self.clear_pointer_gesture();
        let Some(raw) = self.buffer.take() else {
            return CommitOutcome::NoBuffer;
        };
        // 空串 / 只有符号 / 只有点：视为非法输入，恢复旧值，不改数据。
        let parsed = parse_numeric_text(raw.text(), self.decimal_separator);
        let Some(v) = parsed else {
            return CommitOutcome::Invalid;
        };
        if self.store_value(v) {
            CommitOutcome::Changed
        } else {
            CommitOutcome::Unchanged
        }
    }

    /// 本次事件的命令参数。
    fn event_args(&self) -> y901_ui::json::Json {
        y901_ui::json::Json::obj().set("value", self.value)
    }

    /// 已提交值变化后的统一出口：先回调，再发命令。
    fn notify_change(&mut self, ctx: &mut EventCtx) {
        let value = self.value;
        if let Some(cb) = self.on_change.as_mut() {
            cb(value);
        }
        if let Some(cmd) = self.command.as_ref() {
            let cmd = crate::command_with_args(cmd, self.event_args());
            ctx.emit_command(cmd);
        }
    }

    /// `Enter` 确认后的统一提交出口。
    fn notify_submit(&mut self, ctx: &mut EventCtx) {
        let value = self.value;
        if let Some(cb) = self.on_submit.as_mut() {
            cb(value);
        }
        if let Some(cmd) = self.submit_command.as_ref() {
            let cmd = crate::command_with_args(cmd, self.event_args());
            ctx.emit_command(cmd);
        }
    }

    /// 当前编辑缓冲；没有时用已提交值初始化，光标落在末尾。
    fn ensure_buffer(&mut self) -> &mut TextBuffer {
        let text = format_numeric_text(self.value, self.decimals, self.decimal_separator);
        self.buffer
            .get_or_insert_with(|| TextBuffer::from_text(text))
    }

    /// 把光标/选区移到缓冲首尾。`extend` = Shift 扩展选区。
    fn move_document_edge(&mut self, end: bool, extend: bool) -> bool {
        let buf = self.ensure_buffer();
        let target = if end { buf.len_bytes() } else { 0 };
        let before = (buf.anchor(), buf.cursor());
        if extend {
            let anchor = buf.anchor();
            buf.set_selection(anchor, target);
        } else {
            buf.set_cursor(target);
        }
        before != (buf.anchor(), buf.cursor())
    }

    /// 在缓冲中插入一个字符（只接受数字 / 一个小数分隔符 / 前导负号）。
    fn push_char_into(buf: &mut TextBuffer, ch: char, decimals: usize, separator: char) -> bool {
        let separator = normalized_decimal_separator(separator);
        let text = buf.text().to_string();
        match ch {
            '0'..='9' => buf.insert_char(ch),
            ch if is_decimal_input(ch, separator) && decimals > 0 && !text.contains(separator) => {
                buf.insert_char(separator)
            }
            // **负号**：缓冲在聚焦时会被预填成当前值（例如 "0"），若只允许"空缓冲"
            // 才能输入负号，用户永远打不出负数（`-5` 变成 `05`）。
            // 规则：缓冲为空、或只有一个 '0'、或已经全是前导零时，把负号放到最前面。
            '-' if text.is_empty() || text.chars().all(|c| c == '0' || c == '-') => {
                let next = if let Some(rest) = text.strip_prefix('-') {
                    rest.to_string()
                } else if text.trim_start_matches('0').is_empty() {
                    format!("-{text}")
                } else {
                    return false;
                };
                let end = next.len();
                buf.replace_text(next, end, end);
            }
            _ => return false,
        }
        true
    }

    /// 复制当前选区；返回是否真的写入了剪贴板。
    fn copy_selection(&mut self) -> bool {
        let selected = self
            .buffer
            .as_ref()
            .and_then(TextBuffer::selected_text)
            .map(str::to_string);
        if let Some(selected) = selected {
            self.clipboard.set(&selected);
            true
        } else {
            false
        }
    }

    /// 批量输入文本（粘贴 / IME / 多字符键入）。
    ///
    /// 逐字符复用与键入完全相同的数值过滤，但最终只向真实缓冲写一次，
    /// 因此整次粘贴是**一个撤销步骤**。若逐字符直接编辑真实缓冲，负号归一化
    /// 走 `replace_text`（另一编辑类别），再输入数字就会被拆成两步撤销。
    fn insert_filtered_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let decimals = self.decimals;
        let separator = self.decimal_separator;
        let (base, anchor, cursor) = {
            let buf = self.ensure_buffer();
            (buf.text().to_string(), buf.anchor(), buf.cursor())
        };
        let mut scratch = TextBuffer::from_text(base);
        scratch.set_selection(anchor, cursor);
        // 过滤必须在“选区已被替换”的文本上进行：否则覆盖 "-2.5" / ".5" 时，
        // 旧的整数/小数点会误拒负号或小数点。scratch 只在至少接受一个字符后写回。
        scratch.delete_selection();
        let mut accepted = false;
        for ch in text.chars() {
            accepted |= Self::push_char_into(&mut scratch, ch, decimals, separator);
        }
        if !accepted {
            return false;
        }
        let next_text = scratch.text().to_string();
        let anchor = scratch.anchor();
        let cursor = scratch.cursor();
        let text_changed = self
            .buffer
            .as_mut()
            .is_some_and(move |buf| buf.replace_text(next_text, anchor, cursor));
        if text_changed {
            self.note_text_epoch();
        }
        true
    }

    /// 重建点击定位表。`caret_x_at` 必须与绘制消费同一份 shaped 行结果。
    fn refresh_caret_stops(
        &mut self,
        text: &str,
        generation: FontGeneration,
        mut caret_x_at: impl FnMut(usize) -> f32,
    ) {
        if self.caret_stops_text == text
            && self.caret_stops_scale == self.scale
            && self.caret_stops_generation == Some(generation)
        {
            return;
        }
        self.caret_stops.clear();
        self.caret_stops.push((0, 0.0));
        let mut previous = 0.0f32;
        for (start, ch) in text.char_indices() {
            let end = start + ch.len_utf8();
            let measured = caret_x_at(end);
            let x = if measured.is_finite() {
                measured.max(0.0)
            } else {
                previous
            };
            self.caret_stops.push((end, x));
            previous = x;
        }
        self.caret_stops_text.clear();
        self.caret_stops_text.push_str(text);
        self.caret_stops_scale = self.scale;
        self.caret_stops_generation = Some(generation);
    }

    /// 屏幕 X → 最近的字符边界（最终由 `TextBuffer` 吸附到字素簇）。
    /// 点击落在字符左半边时取前边界，
    /// 右半边时取后边界；超出文本宽度则落到末尾。
    fn caret_byte_at(&self, x: f32) -> usize {
        if self.caret_stops.is_empty() {
            return 0;
        }
        let pad = self.tokens.control.padding_x.max(0.0) * self.scale;
        let local = x - (self.rect.x + pad);
        let mut best = self.caret_stops[0].0;
        let mut best_distance = f32::INFINITY;
        for &(byte, stop_x) in &self.caret_stops {
            let distance = (local - stop_x).abs();
            if distance < best_distance {
                best = byte;
                best_distance = distance;
            }
        }
        best
    }

    fn approx_char_width(&self, ch: char) -> f32 {
        let (cached, fallback) = if (ch as u32) >= 0x2E80 {
            (self.wide_w, 16.0)
        } else {
            (self.cell_w, 8.0)
        };
        if cached.is_finite() && cached > 0.0 {
            cached
        } else {
            fallback * self.scale.max(0.0)
        }
    }

    fn caret_x_for(&self, text: &str, offset: usize) -> f32 {
        if self.caret_stops_text == text {
            if let Some((_, x)) = self.caret_stops.iter().find(|(byte, _)| *byte == offset) {
                return *x;
            }
        }
        let offset = offset.min(text.len());
        if !text.is_char_boundary(offset) {
            return 0.0;
        }
        text[..offset]
            .chars()
            .map(|ch| self.approx_char_width(ch))
            .sum()
    }

    fn approximate_preedit_shape(&self) -> VisualLineShape {
        let display = self.preedit.text();
        let cell_w = self.cell_w;
        let wide_w = self.wide_w;
        let scale = self.scale;
        visual_line_approx(display, 0..display.len(), |ch| {
            let (cached, fallback) = if (ch as u32) >= 0x2E80 {
                (wide_w, 16.0)
            } else {
                (cell_w, 8.0)
            };
            if cached.is_finite() && cached > 0.0 {
                cached
            } else {
                fallback * scale.max(0.0)
            }
        })
    }

    fn preedit_paint_style(&self) -> TextStyle {
        let fg = self.last_text_fg.unwrap_or(Color::WHITE);
        let mut style = match &self.typography {
            Some(typography) => crate::style::typography_text_style(typography, fg),
            None => TextStyle::fg(fg),
        };
        style.bg = Color::TRANSPARENT;
        style.underline = false;
        style
    }

    fn ime_anchor_x(&self) -> f32 {
        let pad = self.tokens.control.padding_x.max(0.0) * self.scale;
        let left = self.rect.x + pad;
        let right = (self.rect.right() - pad).max(left);
        let (document, _) = self.document_parts();
        let document = document.as_ref();
        let offset = self
            .buffer
            .as_ref()
            .map_or(document.len(), |buffer| buffer.cursor().min(document.len()));
        let base_x = (left + self.caret_x_for(document, offset)).clamp(left, right);
        if !self.preedit.is_active() {
            return base_x;
        }
        let display = self.preedit.text();
        let preedit = self.approximate_preedit_shape();
        let preedit_style = self.preedit_paint_style();
        if let Some(cache) = self.preedit_metrics.as_ref().filter(|cache| {
            cache.matches(
                display,
                &preedit_style,
                self.typography.as_ref(),
                self.scale,
                self.caret_stops_generation,
                false,
            )
        }) {
            return cache
                .after_x(&self.preedit, display, base_x, &preedit)
                .clamp(left, right);
        }
        let origin = preedit_origin_x(base_x, preedit.direction, preedit.width);
        let x = preedit_cursor_x_in_shape(&preedit, &self.preedit, display, false, origin)
            .unwrap_or_else(|| preedit_after_x(base_x, preedit.direction, preedit.width));
        x.clamp(left, right)
    }

    fn ime_line_rect(&self, caret_x: f32) -> Rect {
        let line_h = if self.line_h.is_finite() {
            self.line_h.max(0.0)
        } else {
            0.0
        };
        let top = self.rect.y + (self.rect.h - line_h) * 0.5;
        Rect::new(caret_x, top, CARET_W, line_h)
    }

    fn candidate_anchor(&self) -> Pos {
        let line = self.ime_line_rect(self.ime_anchor_x());
        Pos::new(line.x, line.bottom())
    }

    /// 这次按下是否算双击（同位置、间隔在平台窗口内）。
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

    /// 丢弃只对旧文本/旧指针手势有效的状态。
    ///
    /// **不清 `capture_owned`**：整体替换可能发生在拖拽中，后续 MouseUp
    /// 仍必须由本控件释放捕获，否则指针会被永久卡住。
    fn clear_pointer_gesture(&mut self) {
        self.pending_caret = None;
        self.pending_select_all = false;
        self.dragging = false;
        self.last_click = None;
    }

    /// 只在本控件确实持有捕获时请求释放。
    fn release_own_capture(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.capture_owned {
            return false;
        }
        self.capture_owned = false;
        ctx.release_pointer_capture();
        true
    }

    /// 应用一次全文 + 选区快照；`raw` 中非法字符会被过滤并重映射选区。
    fn apply_text_snapshot(&mut self, raw: &str, anchor: usize, cursor: usize) -> bool {
        self.clear_pointer_gesture();
        let raw_len = raw.len();
        let anchor = anchor.min(raw_len);
        let cursor = cursor.min(raw_len);
        let (text, offsets) = sanitize_numeric_text(raw, self.decimals, self.decimal_separator);
        let anchor = offsets[anchor];
        let cursor = offsets[cursor];
        let before = self.buffer.as_ref().map(|b| (b.anchor(), b.cursor()));
        let text_changed = self.ensure_buffer().replace_text(text, anchor, cursor);
        if text_changed {
            self.note_text_epoch();
        }
        let after = self.buffer.as_ref().map(|b| (b.anchor(), b.cursor()));
        text_changed || before != after
    }

    fn replace_document_range_filtered(&mut self, range: Range<usize>, replacement: &str) -> bool {
        let before_text = self.display_text();
        if range.start > range.end
            || range.end > before_text.len()
            || !before_text.is_char_boundary(range.start)
            || !before_text.is_char_boundary(range.end)
        {
            return false;
        }
        let mut candidate = String::with_capacity(
            before_text.len() - (range.end - range.start) + replacement.len(),
        );
        candidate.push_str(&before_text[..range.start]);
        candidate.push_str(replacement);
        candidate.push_str(&before_text[range.end..]);
        let (sanitized, offsets) =
            sanitize_numeric_text(&candidate, self.decimals, self.decimal_separator);
        if !replacement.is_empty() {
            let mut kept = String::with_capacity(before_text.len() - (range.end - range.start));
            kept.push_str(&before_text[..range.start]);
            kept.push_str(&before_text[range.end..]);
            let (kept, _) = sanitize_numeric_text(&kept, self.decimals, self.decimal_separator);
            if sanitized == kept {
                return false;
            }
        }
        let removed = range.end - range.start;
        let inserted_end = range.start + replacement.len();
        let map_position = |position: usize| {
            if position < range.start {
                position
            } else if position >= range.end {
                if position == range.end {
                    inserted_end
                } else {
                    position - removed + replacement.len()
                }
            } else {
                inserted_end
            }
        };
        let (anchor, cursor) =
            self.buffer
                .as_ref()
                .map_or((sanitized.len(), sanitized.len()), |buffer| {
                    let raw_anchor = map_position(buffer.anchor()).min(candidate.len());
                    let raw_cursor = map_position(buffer.cursor()).min(candidate.len());
                    (offsets[raw_anchor], offsets[raw_cursor])
                });
        let mut text_changed = false;
        let changed = if let Some(buffer) = self.buffer.as_mut() {
            let before_selection = (buffer.anchor(), buffer.cursor());
            text_changed = buffer.replace_text(sanitized, anchor, cursor);
            before_selection != (buffer.anchor(), buffer.cursor()) || text_changed
        } else {
            false
        };
        if text_changed {
            self.note_text_epoch();
        }
        changed
    }

    /// 按步进加减（`Shift` × 10）。
    fn nudge(&mut self, ctx: &mut EventCtx, dir: f64, fast: bool) -> bool {
        // 编辑态先消费缓冲，避免"看着 A 值、步进从 B 值开始"。
        // 同一次按键里"提交缓冲 + 步进"必须合并成一条最终值通知，
        // 否则应用会先收到中间值、再收到最终值。
        let base = match self.buffer.take() {
            Some(raw) => parse_numeric_text(raw.text(), self.decimal_separator)
                .map(|v| self.clamp(self.round(v)))
                .unwrap_or(self.value),
            None => self.value,
        };
        let delta = self.step * if fast { 10.0 } else { 1.0 } * dir;
        let next = self.clamp(self.round(base + delta));
        if !self.store_value(next) {
            return false;
        }
        self.notify_change(ctx);
        true
    }
}

impl Widget for NumberInput {
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    /// 保存未提交的编辑缓冲（含光标、选区与撤销历史）和当时的已提交值。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(NumberInputState {
            buffer: self.buffer.clone(),
            value: self.value,
            preedit: self.preedit.clone(),
            dragging: self.dragging,
            capture_owned: self.capture_owned,
        }))
    }

    /// 恢复与当前已提交值一致的编辑缓冲；外部值已变化时整份忽略。
    ///
    /// 光标与选区随 [`TextBuffer`] 一起迁移；焦点由 `UiTree` 恢复，本方法
    /// 不改 `focused`。恢复后的一次 `Focus(true)` 会保留这份草稿而不是用
    /// 已提交值重建缓冲。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<NumberInputState>() else {
            return;
        };
        let NumberInputState {
            buffer,
            value,
            preedit,
            dragging,
            capture_owned,
        } = *state;
        if self.value != value {
            return;
        }
        self.buffer = buffer;
        self.preedit = preedit;
        self.preedit_metrics = None;
        self.clear_pointer_gesture();
        self.dragging = dragging;
        self.capture_owned = capture_owned;
        self.caret_stops.clear();
        self.caret_stops_text.clear();
        self.caret_stops_generation = None;
        self.note_text_epoch();
        self.bump_text_store_revision();
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    /// **必须可聚焦**：它是一个可编辑的数值输入框。
    ///
    /// 之前没实现 `focusable()`（默认 `false`）—— 键盘用户 Tab 不到它，
    /// 于是这个控件**只能靠鼠标点**才能编辑。`TextInput` 一直是对的，这里漏了。
    fn focusable(&self) -> bool {
        !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn role(&self) -> Role {
        Role::NUMBER_INPUT
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.capture_owned = false;
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.sync_layout_metrics(m);
        let scale = self.scale;
        let tokens = self.tokens;
        let line_h = self.line_h;
        let padded_h = line_h + tokens.control.padding_y.max(0.0) * scale * 2.0;
        let h = padded_h.max(tokens.control.height.max(0.0) * scale);
        c.constrain(Size::new(c.max.w, h))
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.sync_layout_metrics(m);
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if ctx.phase == EventPhase::Capture {
            return EventResult::Ignored;
        }
        self.sync_double_click_window(ctx);

        // 焦点撤销必须**即使控件已禁用**也处理：否则框架收回焦点时，
        // 内部 `focused` 会一直停在 true，临时缓冲也可能残留到重新启用之后。
        if matches!(event, UiEvent::Focus(false)) {
            let mark = self.text_store_mark();
            let was_focused = self.focused;
            let was_dragging = self.dragging;
            let had_preedit = self.preedit.clear();
            self.preedit_metrics = None;
            self.clear_pointer_gesture();
            let released = self.release_own_capture(ctx);
            self.focused = false;
            self.focus_visible = false;
            ctx.clear_ime_candidate();
            if self.disabled {
                let had_buffer = self.buffer.take().is_some();
                self.sync_text_store_revision(mark);
                return if was_focused || was_dragging || had_preedit || released || had_buffer {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                };
            }
            // 失焦即提交：与桌面输入框一致（点别处等于确认），非法输入则丢弃。
            let result = match self.commit_buffer() {
                CommitOutcome::Changed => {
                    self.notify_change(ctx);
                    EventResult::Redraw
                }
                // 缓冲被清掉后显示会从原始输入回到格式化值。
                CommitOutcome::Invalid => EventResult::Redraw,
                CommitOutcome::NoBuffer | CommitOutcome::Unchanged => {
                    if was_focused || was_dragging || had_preedit || released {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
            };
            self.sync_text_store_revision(mark);
            return result;
        }

        if self.disabled {
            if matches!(
                event,
                UiEvent::MouseUp {
                    button: y901_ui::MouseButton::Left,
                    ..
                }
            ) && ctx.is_target()
            {
                let released = self.release_own_capture(ctx);
                self.dragging = false;
                if released {
                    return EventResult::Redraw;
                }
            }
            // 防住迟到的 Focus(true)：框架若仍试图把焦点送给已禁用控件，
            // 必须显式拒绝，不能只靠 focusable()/is_disabled() 的静态过滤。
            if matches!(event, UiEvent::Focus(true)) {
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                self.preedit_metrics = None;
                ctx.clear_ime_candidate();
                let changed = self.focused || self.buffer.is_some() || had_preedit;
                self.focused = false;
                self.focus_visible = false;
                self.buffer = None;
                ctx.veto_focus();
                self.sync_text_store_revision(mark);
                return if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                };
            }
            return EventResult::Ignored;
        }

        match event {
            UiEvent::MouseDown {
                pos,
                button,
                modifiers,
            } if self.rect.contains(*pos) => {
                if !ctx.is_target() || !matches!(button, y901_ui::MouseButton::Left) {
                    return EventResult::Ignored;
                }
                // 组字中点击正文不得改光标/选区；让输入法先完成或取消组字。
                if self.preedit.is_active() {
                    return EventResult::Handled;
                }
                let mark = self.text_store_mark();
                // 只**请求**焦点，不在这里假定成功：请求可能被 Modal 作用域拒绝。
                // 真正的 focused/编辑缓冲由框架的 Focus(true) 事件建立（单一真相）。
                ctx.request_focus(self.id.clone());
                // 捕获指针：拖出控件后仍能收到 MouseMove（拖拽选中靠它）。
                ctx.set_pointer_capture(self.id.clone());
                self.capture_owned = true;
                self.dragging = true;

                let caret = self.caret_byte_at(pos.x);
                let extend = modifiers.shift && self.focused;
                let select_all = !extend && self.is_double_click(*pos);
                if self.focused {
                    let buf = self.ensure_buffer();
                    if extend {
                        let anchor = buf.anchor();
                        buf.set_selection(anchor, caret);
                    } else if select_all {
                        buf.select_all();
                    } else {
                        buf.set_cursor(caret);
                    }
                } else {
                    // 首次点击的落点要等 Focus(true) 建好缓冲后才能应用。
                    self.pending_caret = Some(caret);
                    self.pending_select_all = select_all;
                }
                self.last_click = if extend {
                    None
                } else {
                    Some((Instant::now(), *pos))
                };
                self.sync_text_store_revision(mark);
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                if !self.dragging || !self.focused {
                    return EventResult::Ignored;
                }
                let mark = self.text_store_mark();
                let byte = self.caret_byte_at(pos.x);
                let Some(buf) = self.buffer.as_mut() else {
                    return EventResult::Ignored;
                };
                let anchor = buf.anchor();
                buf.set_selection(anchor, byte);
                self.sync_text_store_revision(mark);
                EventResult::Redraw
            }
            UiEvent::MouseUp {
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                if !ctx.is_target() {
                    return EventResult::Ignored;
                }
                let was_dragging = self.dragging;
                self.dragging = false;
                // 拖拽态可能已被程序化替换清掉，但捕获仍是本控件持有；
                // MouseUp 必须释放，否则指针会被永久卡住。
                let released = self.release_own_capture(ctx);
                if was_dragging || released {
                    EventResult::Handled
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Focus(true) => {
                let mark = self.text_store_mark();
                // 首次获焦时预填当前值；重复 Focus(true) 与恢复状态后的获焦
                // 都不能覆盖用户正在编辑的缓冲。
                if !self.focused {
                    self.preedit.clear();
                    self.preedit_metrics = None;
                    ctx.clear_ime_candidate();
                    let pending_caret = self.pending_caret.take();
                    let pending_select_all = self.pending_select_all;
                    self.pending_select_all = false;
                    if let Some(buffer) = self.buffer.as_mut() {
                        if pending_select_all {
                            buffer.select_all();
                        } else if let Some(caret) = pending_caret {
                            buffer.set_cursor(caret);
                        }
                    } else {
                        let text =
                            format_numeric_text(self.value, self.decimals, self.decimal_separator);
                        let mut buffer = TextBuffer::from_text(text);
                        if pending_select_all {
                            buffer.select_all();
                        } else if let Some(caret) = pending_caret {
                            buffer.set_cursor(caret);
                        }
                        self.buffer = Some(buffer);
                    }
                } else {
                    self.pending_caret = None;
                    self.pending_select_all = false;
                }
                self.focused = true;
                self.focus_visible = ctx.is_focus_visible();
                self.sync_text_store_revision(mark);
                EventResult::Ignored
            }
            UiEvent::Wheel { delta, pos, mods } => {
                if !self.rect.contains(*pos) || *delta == 0.0 {
                    return EventResult::Ignored;
                }
                if self.preedit.is_active() {
                    return EventResult::Handled;
                }
                let mark = self.text_store_mark();
                // 滚轮量在不同后端可能是 120 一格，也可能是高频触控板的小增量；
                // 这里只取方向、每个事件步进一次，避免一格滚轮直接跳过 120 步。
                let dir = if *delta > 0.0 { 1.0 } else { -1.0 };
                let result = if self.nudge(ctx, dir, mods.shift) {
                    EventResult::Redraw
                } else {
                    // 已到范围边界也消费事件，避免数值框上的滚轮突然传给页面。
                    EventResult::Handled
                };
                self.sync_text_store_revision(mark);
                result
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                if matches!(event, UiEvent::KeyRepeat { .. }) && !key.is_repeatable() {
                    return EventResult::Handled;
                }
                if self.preedit.is_active() {
                    if matches!(key, Key::Escape) {
                        self.preedit.clear();
                        self.preedit_metrics = None;
                        ctx.clear_ime_candidate();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                ctx.clear_ime_candidate();
                let mark = self.text_store_mark();
                let result = match key {
                    Key::Char('a') | Key::Char('A') if modifiers.ctrl => {
                        self.ensure_buffer().select_all();
                        EventResult::Redraw
                    }
                    Key::Char('c') | Key::Char('C') if modifiers.ctrl => {
                        self.copy_selection();
                        EventResult::Handled
                    }
                    Key::Char('x') | Key::Char('X') if modifiers.ctrl => {
                        if self.copy_selection() {
                            let changed = self
                                .buffer
                                .as_mut()
                                .is_some_and(TextBuffer::delete_selection);
                            if changed {
                                self.note_text_epoch();
                            }
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Char('v') | Key::Char('V') if modifiers.ctrl => {
                        let pasted = self.clipboard.get();
                        let changed = pasted
                            .as_deref()
                            .is_some_and(|text| self.insert_filtered_text(text));
                        if changed {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Char('z') | Key::Char('Z') if modifiers.ctrl => {
                        let changed = self.buffer.as_mut().is_some_and(|buf| {
                            if modifiers.shift {
                                buf.redo()
                            } else {
                                buf.undo()
                            }
                        });
                        if changed {
                            self.note_text_epoch();
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Char('y') | Key::Char('Y') if modifiers.ctrl => {
                        let changed = self.buffer.as_mut().is_some_and(TextBuffer::redo);
                        if changed {
                            self.note_text_epoch();
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Backspace => {
                        let changed = self.buffer.as_mut().is_some_and(|buf| {
                            if modifiers.ctrl {
                                buf.delete_word_left()
                            } else {
                                buf.backspace()
                            }
                        });
                        if changed {
                            self.note_text_epoch();
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Delete => {
                        let changed = self.buffer.as_mut().is_some_and(|buf| {
                            if modifiers.ctrl {
                                buf.delete_word_right()
                            } else {
                                buf.delete_forward()
                            }
                        });
                        if changed {
                            self.note_text_epoch();
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Left | Key::Right => {
                        let buf = self.ensure_buffer();
                        let moved = if modifiers.ctrl {
                            if matches!(key, Key::Left) {
                                buf.move_word_left(modifiers.shift)
                            } else {
                                buf.move_word_right(modifiers.shift)
                            }
                        } else if matches!(key, Key::Left) {
                            buf.move_left(modifiers.shift)
                        } else {
                            buf.move_right(modifiers.shift)
                        };
                        if moved {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    // 单行数值框的普通 Home/End 与 Ctrl+Home/End 都是
                    // 缓冲文首/文末；Shift 扩展选区（与 TextInput/TextArea 一致）。
                    Key::Home => {
                        if self.move_document_edge(false, modifiers.shift) {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::End => {
                        if self.move_document_edge(true, modifiers.shift) {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Enter => {
                        match self.commit_buffer() {
                            CommitOutcome::Changed => {
                                self.notify_change(ctx);
                                self.notify_submit(ctx);
                            }
                            // Tab 聚焦后直接 Enter：提交当前已提交值。
                            CommitOutcome::NoBuffer | CommitOutcome::Unchanged => {
                                self.notify_submit(ctx);
                            }
                            // 非法输入不能冒充一次有效确认。
                            CommitOutcome::Invalid => {}
                        }
                        EventResult::Redraw
                    }
                    Key::Escape => {
                        // 放弃编辑：丢弃缓冲，回到已提交值。
                        self.clear_pointer_gesture();
                        self.buffer = None;
                        EventResult::Redraw
                    }
                    Key::Up | Key::Down => {
                        let dir = if matches!(key, Key::Up) { 1.0 } else { -1.0 };
                        if self.nudge(ctx, dir, modifiers.shift) {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    _ => EventResult::Ignored,
                };
                self.sync_text_store_revision(mark);
                result
            }
            UiEvent::Text(text) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                }
                ctx.clear_ime_candidate();
                let changed = self.insert_filtered_text(text);
                self.sync_text_store_revision(mark);
                if changed || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Compose(text) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let had_preedit = self.preedit.is_active();
                let text = single_line_text(text.clone());
                self.preedit.set(text, None, None);
                self.preedit_metrics = None;
                if !self.preedit.is_active() {
                    ctx.clear_ime_candidate();
                    return if had_preedit {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    };
                }
                ctx.set_ime_candidate(self.candidate_anchor());
                EventResult::Redraw
            }
            UiEvent::ComposeSnapshot(preedit) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let source = preedit.text();
                let normalized_text = single_line_text(preedit.text().to_owned());
                let selection = preedit.selection().map(|(start, end)| {
                    (
                        single_line_offset(source, start),
                        single_line_offset(source, end),
                    )
                });
                let cursor = preedit
                    .cursor()
                    .map(|offset| single_line_offset(source, offset));
                let attributes = preedit
                    .attributes()
                    .iter()
                    .filter_map(|range| {
                        let start = single_line_offset(source, range.start);
                        let end = single_line_offset(source, range.end);
                        (start < end).then_some(CompositionAttributeRange {
                            start,
                            end,
                            attribute: range.attribute,
                        })
                    })
                    .collect::<Vec<_>>();
                let clauses = preedit
                    .clauses()
                    .iter()
                    .filter_map(|range| {
                        let start = single_line_offset(source, range.start);
                        let end = single_line_offset(source, range.end);
                        (start < end).then_some(CompositionClauseRange { start, end })
                    })
                    .collect::<Vec<_>>();
                let had_preedit = self.preedit.is_active();
                self.preedit.set_with_metadata(
                    normalized_text,
                    selection,
                    cursor,
                    attributes,
                    clauses,
                );
                self.preedit_metrics = None;
                if !self.preedit.is_active() {
                    ctx.clear_ime_candidate();
                    return if had_preedit {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    };
                }
                ctx.set_ime_candidate(self.candidate_anchor());
                EventResult::Redraw
            }
            UiEvent::DeleteSurroundingText(request) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let revision = self.text_store_revision;
                let matches = {
                    let (document, selection) = self.document_parts();
                    request.matches_buffer(revision, document.as_ref(), selection)
                };
                if !matches {
                    return EventResult::Ignored;
                }
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                }
                let changed = self.ensure_buffer().delete_range(request.range());
                if changed {
                    self.note_text_epoch();
                }
                self.sync_text_store_revision(mark);
                if changed || had_preedit {
                    ctx.clear_ime_candidate();
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::ReplaceTextRange(request) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let replacement = single_line_text(request.replacement().to_owned());
                if replacement != request.replacement() {
                    return EventResult::Ignored;
                }
                let revision = self.text_store_revision;
                let matches = {
                    let (document, selection) = self.document_parts();
                    request.matches_buffer(revision, document.as_ref(), selection)
                };
                if !matches {
                    return EventResult::Ignored;
                }
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                }
                let changed = self.replace_document_range_filtered(request.range(), &replacement);
                self.sync_text_store_revision(mark);
                if changed || had_preedit {
                    ctx.clear_ime_candidate();
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            // 外部/无障碍写入是"设置值"，不是浏览器镜像的草稿同步。
            // 可解析的值立即提交；非法文本被拒绝，保留已提交值。
            // 浏览器全文快照走 `set_text_selection`，不会误触发这里。
            UiEvent::Action { name, args } if name == "set_text" => {
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                    ctx.clear_ime_candidate();
                }
                let raw = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let (text, _) = sanitize_numeric_text(raw, self.decimals, self.decimal_separator);
                self.clear_pointer_gesture();
                let had_buffer = self.buffer.take().is_some();
                let result = if let Some(value) = parse_numeric_text(&text, self.decimal_separator)
                {
                    let changed = self.set_value(value);
                    if changed {
                        self.notify_change(ctx);
                    }
                    // 值没变时也要清掉旧草稿，让显示回到已提交的规范格式。
                    EventResult::Redraw
                } else if had_buffer || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                };
                self.sync_text_store_revision(mark);
                result
            }
            // 浏览器隐藏代理的全文 + 选区快照：正文和光标必须来自同一次同步。
            UiEvent::Action { name, args } if name == "set_text_selection" => {
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                }
                ctx.clear_ime_candidate();
                let raw = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let raw_len = raw.len();
                let anchor = action_arg_usize(args, "anchor", raw_len).min(raw_len);
                let cursor = action_arg_usize(args, "cursor", anchor).min(raw_len);
                let changed = self.apply_text_snapshot(raw, anchor, cursor);
                self.sync_text_store_revision(mark);
                if changed || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "set_value" => {
                let v = match args.get("value").and_then(|v| v.as_f64()) {
                    Some(v) if v.is_finite() => v,
                    _ => return EventResult::Ignored,
                };
                ctx.request_focus(self.id.clone());
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                    ctx.clear_ime_candidate();
                }
                let had_draft = self.buffer.is_some();
                let changed = self.set_value(v);
                if changed {
                    self.notify_change(ctx);
                }
                self.sync_text_store_revision(mark);
                if changed || had_draft || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "step" => {
                let dir = match args.get("delta") {
                    Some(value) => {
                        let Some(delta) = value.as_f64().filter(|delta| delta.is_finite()) else {
                            return EventResult::Ignored;
                        };
                        delta
                    }
                    None => 1.0,
                };
                ctx.request_focus(self.id.clone());
                let mark = self.text_store_mark();
                let had_preedit = self.preedit.clear();
                if had_preedit {
                    self.preedit_metrics = None;
                    ctx.clear_ime_candidate();
                }
                let changed = self.nudge(ctx, dir, false);
                self.sync_text_store_revision(mark);
                if changed || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            // Web 读屏器对 spinbutton 的默认激活是 click：进入编辑态即可，
            // 不改变数值，也不伪造一次用户输入。
            UiEvent::Action { name, .. } if name == "click" => {
                ctx.request_focus(self.id.clone());
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let scale = ctx.scale();
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale;
        }
        let tokens = *ctx.theme().tokens();
        self.tokens = tokens;
        let (bg, fg, border, muted, selection, caret) = {
            let theme = ctx.theme();
            let st = if self.disabled {
                State::Disabled
            } else if self.focused {
                State::Focused
            } else {
                State::Normal
            };
            let s = theme.style(Role::TEXT_INPUT, st);
            let fallback_border = theme.style(Role::TEXT_INPUT, State::Normal).border;
            let border = if s.border.a > 0.0 {
                s.border
            } else {
                fallback_border
            };
            (
                s.bg,
                s.fg,
                border,
                theme.muted_text_color(),
                s.selection,
                s.caret,
            )
        };
        let radius = tokens.radius.md * self.scale;
        let border_width = tokens.border.width * self.scale;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        ctx.fill_round_rect(self.rect, bg, radius);
        ctx.stroke_round_rect(self.rect, border, border_width, radius);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, self.rect, radius);
        }

        let pad = tokens.control.padding_x.max(0.0) * self.scale;
        let text = self.display_text();
        let text_fg = if self.disabled { muted } else { fg };
        self.last_text_fg = Some(text_fg);
        let typography = self.typography.clone();
        let style = match typography.as_ref() {
            Some(typography) => crate::style::typography_text_style(typography, text_fg),
            None => TextStyle::fg(text_fg),
        };
        let generation = ctx.font_generation();
        if self.preedit.is_active() {
            let metrics: &dyn TextMetrics = &*ctx;
            match typography.as_ref() {
                Some(typography) => {
                    let styled = TypographyMetrics::new(metrics, typography);
                    self.cell_w = TextBuffer::char_width('M', &styled, &style).max(0.0);
                    self.wide_w = TextBuffer::char_width('中', &styled, &style).max(self.cell_w);
                }
                None => {
                    self.cell_w = TextBuffer::char_width('M', metrics, &style).max(0.0);
                    self.wide_w = TextBuffer::char_width('中', metrics, &style).max(self.cell_w);
                }
            }
        }
        match typography.as_ref() {
            Some(typography) => {
                self.refresh_caret_stops(&text, generation, |offset| {
                    ctx.caret_x_styled(&text, offset, typography)
                });
            }
            None => {
                self.refresh_caret_stops(&text, generation, |offset| {
                    ctx.caret_x(&text, offset, &style)
                });
            }
        }
        let line_h = match typography.as_ref() {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&style),
        };
        self.line_h = line_h;
        let ty = self.rect.y + (self.rect.h - line_h) * 0.5;
        ctx.push_clip(Rect::new(
            self.rect.x + pad,
            self.rect.y,
            (self.rect.w - pad * 2.0).max(0.0),
            self.rect.h,
        ));
        let origin_x = self.rect.x + pad;
        if let Some(buffer) = self.buffer.as_ref() {
            if let Some((start, end)) = buffer.selection() {
                let (x0, x1) = match typography.as_ref() {
                    Some(typography) => (
                        ctx.caret_x_styled(&text, start, typography),
                        ctx.caret_x_styled(&text, end, typography),
                    ),
                    None => (
                        ctx.caret_x(&text, start, &style),
                        ctx.caret_x(&text, end, &style),
                    ),
                };
                ctx.fill_rect(
                    Rect::new(origin_x + x0, ty, (x1 - x0).max(0.0), line_h),
                    selection,
                );
            }
        }
        match typography.as_ref() {
            Some(typography) => {
                ctx.draw_text_styled(Pos::new(origin_x, ty), &text, &style, typography);
            }
            None => {
                ctx.draw_text(Pos::new(origin_x, ty), &text, &style);
            }
        }
        let caret_byte = self
            .buffer
            .as_ref()
            .map_or(text.len(), |buffer| buffer.cursor().min(text.len()));
        let base_caret_x = match typography.as_ref() {
            Some(typography) => ctx.caret_x_styled(&text, caret_byte, typography),
            None => ctx.caret_x(&text, caret_byte, &style),
        };
        let mut caret_x = origin_x + base_caret_x;
        if self.preedit.is_active() {
            let display = self.preedit.text().to_owned();
            let preedit_style = self.preedit_paint_style();
            let shape = match typography.as_ref() {
                Some(typography) => {
                    let view = TypographyMetrics::new(&*ctx, typography);
                    shape_visual_text(&view, &display, &preedit_style, TextDirection::Auto)
                }
                None => shape_visual_text(&*ctx, &display, &preedit_style, TextDirection::Auto),
            };
            self.preedit_metrics = Some(PreeditMetricsCache::capture(
                &display,
                &preedit_style,
                typography.as_ref(),
                self.scale,
                generation,
                false,
                &shape,
            ));
            let base_x = origin_x + base_caret_x;
            let preedit_x = preedit_origin_x(base_x, shape.direction, shape.width);
            if shape.width > 0.0 {
                paint_preedit_composition(
                    ctx,
                    &self.preedit,
                    &display,
                    false,
                    &preedit_style,
                    typography.as_ref(),
                    &shape,
                    Pos::new(preedit_x, ty),
                    line_h,
                );
            }
            caret_x = preedit_cursor_x_in_shape(&shape, &self.preedit, &display, false, preedit_x)
                .or_else(|| {
                    let approximate = self.approximate_preedit_shape();
                    let approximate_x =
                        preedit_origin_x(base_x, approximate.direction, approximate.width);
                    preedit_cursor_x_in_shape(
                        &approximate,
                        &self.preedit,
                        &display,
                        false,
                        approximate_x,
                    )
                })
                .unwrap_or_else(|| preedit_after_x(base_x, shape.direction, shape.width));
        }
        if self.focused && !self.disabled {
            let caret_x = caret_x.min(self.rect.right() - pad);
            ctx.fill_rect(Rect::new(caret_x, ty, CARET_W, line_h), caret);
        }
        ctx.pop_clip();
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let display = self.display_text();
        let display_len = display.len();
        let (anchor, cursor) = self
            .buffer
            .as_ref()
            .map_or((display_len, display_len), |buf| {
                (buf.anchor(), buf.cursor())
            });
        let mut s = Semantics::default()
            // **禁用 ≠ 不可见**：读屏器要能念到"这个数值框不可用"。
            // 旧实现用 `exposed(!self.disabled)`，于是禁用后整个节点**从无障碍树里消失** ——
            // 屏幕阅读器用户看到的是一个"什么都没有"的界面，而真实原因是控件被禁用了。
            // 正确做法是 `exposed(true)` + `disabled(true)`（与 `Button` 一致）。
            .exposed(true)
            .disabled(self.disabled)
            .focused(self.focused)
            // 不再把内部 id 拼进名字（见 `Switch::label` 的说明）。
            .label(self.label.clone())
            .value(display)
            // Web 隐藏代理据此维护原生全文与选区；数值框永远是单行。
            .prop("multiline", "false")
            .prop("anchor", anchor.to_string())
            .prop("cursor", cursor.to_string())
            .prop("len", display_len.to_string())
            .state("value", self.value)
            .state("focused", self.focused as u32)
            // 无障碍：范围与步进是一等字段（屏幕阅读器要念 "3 / 100"）。
            .value_step(self.step);
        if let (Some(min), Some(max)) = (self.min, self.max) {
            s = s.value_range(min, max);
        }
        if let Some(min) = self.min {
            s = s.prop("min", min.to_string());
        }
        if let Some(max) = self.max {
            s = s.prop("max", max.to_string());
        }
        if !self.disabled {
            s = s
                .action_spec("set_text", InputKind::Text)
                .action_spec("set_value", InputKind::Number)
                .action_spec_named("step", InputKind::Number, "delta");
        }
        s.prop("step", self.step.to_string())
            .prop("disabled", if self.disabled { "true" } else { "false" })
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if !self.focused || self.disabled {
            return None;
        }
        Some(self.candidate_anchor())
    }

    fn ime_caret_rect(&self) -> Option<Rect> {
        if !self.focused || self.disabled {
            return None;
        }
        let pad = self.tokens.control.padding_x.max(0.0) * self.scale;
        let inner_w = self.rect.w - pad * 2.0;
        if self.line_h <= 0.0
            || inner_w <= 0.0
            || !self.rect.x.is_finite()
            || !self.rect.y.is_finite()
            || !self.rect.w.is_finite()
            || !self.rect.h.is_finite()
            || !self.line_h.is_finite()
            || !inner_w.is_finite()
        {
            return None;
        }
        let caret_x = self.ime_anchor_x();
        if !caret_x.is_finite() {
            return None;
        }
        Some(self.ime_line_rect(caret_x))
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.disabled || self.preedit.is_active() {
            return None;
        }
        let (document, selection) = self.document_parts();
        let window = ime_surrounding_window(document.as_ref(), selection)?;
        self.text_store_snapshot(window, capabilities)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{
        BorderTokens, ControlMetrics, FocusRing, RadiusTokens, ShadowTokens, SpacingTokens,
        ThemeTokens, TypographyTokens,
    };
    use y901_ui::Theme;
    use y901_ui::{Color, Command, Json, Modifiers, Size, TextStyle};

    struct Metrics;
    impl TextMetrics for Metrics {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0, 14.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct ScaledMetrics(f32);
    impl TextMetrics for ScaledMetrics {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0 * self.0, 14.0 * self.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0 * self.0
        }
        fn scale(&self) -> f32 {
            self.0
        }
    }

    fn focus(w: &mut NumberInput, ctx: &mut EventCtx) {
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        w.event(
            ctx,
            &UiEvent::MouseDown {
                // 点文本右侧：获焦后光标留在末尾，保持所有"聚焦后继续输入"
                // 测试的原语义。点击定位另由专门用例覆盖。
                pos: Pos::new(115.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        w.event(
            ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(115.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        // 生产路径里 `focused` 只由框架的 `Focus(true)` 设置：
        // 单元测试没有 UiTree，这里显式模拟框架授予焦点。
        w.event(ctx, &UiEvent::Focus(true));
    }

    fn key(w: &mut NumberInput, ctx: &mut EventCtx, k: Key) {
        w.event(
            ctx,
            &UiEvent::Key {
                key: k,
                modifiers: Modifiers::default(),
            },
        );
    }

    fn ctrl_key(w: &mut NumberInput, ctx: &mut EventCtx, k: Key, shift: bool) {
        w.event(
            ctx,
            &UiEvent::Key {
                key: k,
                modifiers: Modifiers {
                    ctrl: true,
                    shift,
                    ..Modifiers::default()
                },
            },
        );
    }

    fn buf_text(w: &NumberInput) -> Option<&str> {
        w.buffer.as_ref().map(TextBuffer::text)
    }

    fn wheel(
        w: &mut NumberInput,
        ctx: &mut EventCtx,
        delta: f32,
        pos: Pos,
        shift: bool,
    ) -> EventResult {
        w.event(
            ctx,
            &UiEvent::Wheel {
                delta,
                pos,
                mods: Modifiers {
                    shift,
                    ..Default::default()
                },
            },
        )
    }

    #[test]
    fn starts_with_given_value_and_formats_decimals() {
        // **`value()` 必须等于显示与语义里的值**：旧实现保留原始精度
        // （`value() == 1.23456` 而框里显示 `1.23`），任何读取 `value()`
        // 的下游都会拿到一个界面上根本不存在、也不可能是提交结果的小数。
        let w = NumberInput::new("n", 1.23456).decimals(2);
        assert_eq!(w.value(), 1.23, "decimals(2) 之后 value() 应已规范化");
        assert_eq!(w.display_text(), "1.23");
        assert_eq!(
            format!("{}", w.value()),
            w.display_text(),
            "value() 与展示文本必须一致"
        );
        let w = NumberInput::new("n", 7.6).decimals(0);
        assert_eq!(w.display_text(), "8", "decimals(0) 展示时四舍五入");
        assert_eq!(w.value(), 8.0, "decimals(0) 之后 value() 也应取整");
    }

    #[test]
    fn range_normalizes_precision_too() {
        // range() 之前只 clamp 不 round：value() 会保留比任何提交路径都多的精度。
        let w = NumberInput::new("n", 1.23456).decimals(2).range(0.0, 10.0);
        assert_eq!(w.value(), 1.23);
        let w = NumberInput::new("n", 12.3456).decimals(1).range(0.0, 10.0);
        assert_eq!(w.value(), 10.0, "越界先夹到 max 再按小数位取整");
    }

    #[test]
    fn non_finite_initial_value_is_rejected() {
        let w = NumberInput::new("n", f64::NAN);
        assert_eq!(w.value(), 0.0, "NaN 初值不得进入状态");
        let w = NumberInput::new("n", f64::INFINITY);
        assert_eq!(w.value(), 0.0);
    }

    #[test]
    fn range_clamps_programmatic_and_keyboard_values() {
        let mut w = NumberInput::new("n", 5.0).range(0.0, 10.0);
        assert!(w.set_value(50.0), "越界值仍会改变状态（被夹到 max）");
        assert_eq!(w.value(), 10.0, "set_value 越界被夹到 max");
        assert!(!w.set_value(10.0), "同值写入返回 false");
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        for _ in 0..20 {
            key(&mut w, &mut ctx, Key::Up);
        }
        assert_eq!(w.value(), 10.0, "连续 ↑ 不会越过 max");
    }

    #[test]
    fn typing_then_enter_commits_parsed_value() {
        let mut w = NumberInput::new("n", 0.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.event(&mut ctx, &UiEvent::Text("42".to_string()));
        assert_eq!(w.value(), 0.0, "未提交前 value 不变");
        key(&mut w, &mut ctx, Key::Enter);
        assert_eq!(w.value(), 42.0, "Enter 提交解析值");
    }

    #[test]
    fn ctrl_home_end_edit_buffer_edges_and_extend_selection() {
        let mut w = NumberInput::new("n", 123.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert_eq!(buf_text(&w), Some("123"));

        ctrl_key(&mut w, &mut ctx, Key::Home, false);
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(0));

        ctrl_key(&mut w, &mut ctx, Key::End, true);
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            Some((0, 3)),
            "Ctrl+Shift+End 应扩展选区到文末"
        );

        // 折叠选区后在文首插入，证明 Ctrl+Home 不是无响应。
        ctrl_key(&mut w, &mut ctx, Key::Home, false);
        w.event(&mut ctx, &UiEvent::Text("9".into()));
        assert_eq!(buf_text(&w), Some("9123"));
        key(&mut w, &mut ctx, Key::Enter);
        assert_eq!(w.value(), 9123.0);

        // 另一端：Ctrl+End 把光标放到文末，输入追加而不是插到中间。
        let mut w = NumberInput::new("m", 120.0);
        focus(&mut w, &mut ctx);
        ctrl_key(&mut w, &mut ctx, Key::Home, false);
        ctrl_key(&mut w, &mut ctx, Key::End, false);
        w.event(&mut ctx, &UiEvent::Text("9".into()));
        key(&mut w, &mut ctx, Key::Enter);
        assert_eq!(w.value(), 1209.0);
    }

    #[test]
    fn ctrl_word_delete_removes_whole_numeric_segments() {
        let mut w = NumberInput::new("n", 123.45).decimals(2);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert_eq!(buf_text(&w), Some("123.45"));

        ctrl_key(&mut w, &mut ctx, Key::Backspace, false);
        assert_eq!(
            buf_text(&w),
            Some(""),
            "UAX #29 把小数点连接的数值视为一个词段"
        );
        ctrl_key(&mut w, &mut ctx, Key::Backspace, false);
        assert_eq!(buf_text(&w), Some(""));

        let mut w = NumberInput::new("m", 123.45).decimals(2);
        focus(&mut w, &mut ctx);
        ctrl_key(&mut w, &mut ctx, Key::Home, false);
        ctrl_key(&mut w, &mut ctx, Key::Delete, false);
        assert_eq!(buf_text(&w), Some(""));
        ctrl_key(&mut w, &mut ctx, Key::Delete, false);
        assert_eq!(buf_text(&w), Some(""));
    }

    #[test]
    fn ctrl_clipboard_and_history_use_the_same_buffer() {
        let mut w = NumberInput::new("n", 12.0)
            .with_clipboard(Box::new(crate::clipboard::MemoryClipboard::default()));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        ctrl_key(&mut w, &mut ctx, Key::Char('a'), false);
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            Some((0, 2))
        );
        ctrl_key(&mut w, &mut ctx, Key::Char('c'), false);
        assert_eq!(w.clipboard.get().as_deref(), Some("12"));

        ctrl_key(&mut w, &mut ctx, Key::Char('x'), false);
        assert_eq!(buf_text(&w), Some(""));
        assert_eq!(w.clipboard.get().as_deref(), Some("12"));

        ctrl_key(&mut w, &mut ctx, Key::Char('v'), false);
        assert_eq!(buf_text(&w), Some("12"));
        ctrl_key(&mut w, &mut ctx, Key::Char('z'), false);
        assert_eq!(buf_text(&w), Some(""));
        ctrl_key(&mut w, &mut ctx, Key::Char('y'), false);
        assert_eq!(buf_text(&w), Some("12"));

        ctrl_key(&mut w, &mut ctx, Key::Char('z'), false);
        ctrl_key(&mut w, &mut ctx, Key::Char('z'), true);
        assert_eq!(buf_text(&w), Some("12"), "Ctrl+Shift+Z 与 Ctrl+Y 等价");
    }

    #[test]
    fn multi_character_input_and_paste_are_single_undo_steps() {
        let mut w = NumberInput::new("n", 0.0)
            .with_clipboard(Box::new(crate::clipboard::MemoryClipboard::default()));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert_eq!(buf_text(&w), Some("0"));
        assert_eq!(w.buffer.as_ref().map(TextBuffer::undo_depth), Some(0));

        // 前导负号会走整段归一化；后面的数字不能再被拆成第二个撤销步骤。
        assert_eq!(
            w.event(&mut ctx, &UiEvent::Text("-12.5".to_string())),
            EventResult::Redraw
        );
        assert_eq!(buf_text(&w), Some("-0125"), "整数模式下小数点应被过滤");
        assert_eq!(w.buffer.as_ref().map(TextBuffer::undo_depth), Some(1));
        ctrl_key(&mut w, &mut ctx, Key::Char('z'), false);
        assert_eq!(buf_text(&w), Some("0"), "一次 Ctrl+Z 必须撤掉整段输入");
        assert_eq!(w.buffer.as_ref().map(TextBuffer::undo_depth), Some(0));

        w.clipboard.set("-3");
        ctrl_key(&mut w, &mut ctx, Key::Char('v'), false);
        assert_eq!(buf_text(&w), Some("-03"));
        assert_eq!(w.buffer.as_ref().map(TextBuffer::undo_depth), Some(1));
        ctrl_key(&mut w, &mut ctx, Key::Char('z'), false);
        assert_eq!(buf_text(&w), Some("0"), "一次 Ctrl+Z 必须撤掉整次粘贴");
    }

    #[test]
    fn filtered_paste_replaces_selection_before_sign_and_decimal_checks() {
        let mut w = NumberInput::new("n", 12.0)
            .decimals(1)
            .with_clipboard(Box::new(crate::clipboard::MemoryClipboard::default()));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        w.buffer.as_mut().expect("focused buffer").select_all();
        w.clipboard.set("-2.5");
        ctrl_key(&mut w, &mut ctx, Key::Char('v'), false);
        assert_eq!(
            buf_text(&w),
            Some("-2.5"),
            "覆盖全选区时负号应针对被替换后的空文本校验"
        );
        ctrl_key(&mut w, &mut ctx, Key::Char('z'), false);
        assert_eq!(buf_text(&w), Some("12.0"));

        w.buffer.as_mut().expect("focused buffer").select_all();
        w.clipboard.set(".5");
        ctrl_key(&mut w, &mut ctx, Key::Char('v'), false);
        assert_eq!(
            buf_text(&w),
            Some(".5"),
            "覆盖旧小数点后，粘贴的小数点不应被错误判为重复"
        );
    }

    #[test]
    fn set_value_same_value_discards_dirty_draft_and_redraws() {
        let mut w = NumberInput::new("n", 5.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.buffer.as_mut().expect("focused buffer").select_all();
        w.event(&mut ctx, &UiEvent::Text("59".to_string()));
        assert_eq!(buf_text(&w), Some("59"));

        let mut action_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(
                &mut action_ctx,
                &UiEvent::Action {
                    name: "set_value".to_string(),
                    args: Json::obj().set("value", 5.0),
                }
            ),
            EventResult::Redraw,
            "同值 set_value 清掉草稿后显示会回到已提交值，必须重绘"
        );
        assert_eq!(w.value(), 5.0);
        assert!(w.buffer.is_none());

        w.event(&mut ctx, &UiEvent::Text("77".to_string()));
        assert_eq!(buf_text(&w), Some("577"));
        assert!(!w.set_value(5.0), "值未变仍返回 false");
        assert!(
            w.buffer.is_none(),
            "公开 set_value 对有效同值写入也必须丢弃旧草稿"
        );
    }

    #[test]
    fn mouse_click_positions_caret_by_measured_glyph_advance() {
        let mut w = NumberInput::new("n", 123.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let pad = ThemeTokens::DEFAULT.control.padding_x;
        // 3 个字符各 7px；点击第二个字符右半边。
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 11.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(w.buffer.is_none(), "焦点未授予前不能建立编辑缓冲");
        w.event(&mut ctx, &UiEvent::Focus(true));
        assert_eq!(buf_text(&w), Some("123"));
        assert_eq!(
            w.buffer.as_ref().map(TextBuffer::cursor),
            Some(2),
            "首次点击的落点必须在 Focus(true) 后生效"
        );

        w.event(&mut ctx, &UiEvent::Text("9".to_string()));
        assert_eq!(buf_text(&w), Some("1293"));

        // 编辑后重建点击表，再点第二个字符左半边：光标应落到该字符之前。
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 5.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(1));
    }

    #[test]
    fn caret_stops_rebuild_when_dpi_changes_without_text_changes() {
        let mut w = NumberInput::new("n", 12.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &ScaledMetrics(1.0),
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        assert_eq!(w.caret_stops.last().map(|(_, x)| *x), Some(14.0));
        w.measure(
            &ScaledMetrics(2.0),
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        assert_eq!(
            w.caret_stops.last().map(|(_, x)| *x),
            Some(28.0),
            "同一文本在 DPI 变化后必须按新度量重建点击表"
        );
    }

    #[test]
    fn drag_selects_numeric_text_and_releases_pointer_capture() {
        let mut w = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        let pad = ThemeTokens::DEFAULT.control.padding_x;
        // 行内 4px，靠近第一个字符右边界（7px）→ byte 1。
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 4.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(1));
        assert!(w.dragging);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("n".to_string()))
        );

        // 指针移出控件也要继续扩展选区，并夹到文本末尾。
        w.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(1000.0, 500.0),
            },
        );
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            Some((1, 5))
        );
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selected_text),
            Some("2345")
        );

        w.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(1000.0, 500.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(!w.dragging);
        assert!(!w.capture_owned);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
    }

    #[test]
    fn non_left_release_does_not_end_drag_selection() {
        let mut w = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        let pad = ThemeTokens::DEFAULT.control.padding_x;

        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 4.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(w.dragging);
        w.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(1000.0, 500.0),
            },
        );
        let selection_before = w.buffer.as_ref().and_then(TextBuffer::selection);
        assert!(selection_before.is_some(), "拖拽应产生选区");

        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(w.dragging, "非左键抬起不得结束左键拖拽选区");
        assert!(w.capture_owned, "非左键抬起不得放弃指针捕获");
        assert!(right_ctx.pointer_capture.is_none());
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            selection_before
        );

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(!w.dragging);
        assert!(!w.capture_owned);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn focus_loss_releases_pointer_capture_and_clears_drag_state() {
        let mut w = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        let pad = ThemeTokens::DEFAULT.control.padding_x;
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 4.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(w.dragging);
        assert!(w.capture_owned);
        w.disabled = true;

        let mut blur = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(&mut blur, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert_eq!(blur.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(!w.dragging);
        assert!(!w.capture_owned);
    }

    #[test]
    fn disabling_mid_drag_releases_capture_on_direct_left_mouse_up() {
        let mut w = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        let pad = ThemeTokens::DEFAULT.control.padding_x;
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 4.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(w.capture_owned, "前置：按下左键后由控件持有捕获");

        assert!(w.set_disabled(true));
        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(pad + 4.0, 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw,
            "禁用后迟到的左键 MouseUp 仍须释放本控件持有的捕获"
        );
        assert!(!w.capture_owned);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn state_roundtrip_continues_active_drag_and_preserves_capture() {
        let mut source = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        source.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        source.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut focus_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut source, &mut focus_ctx);
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let pad = ThemeTokens::DEFAULT.control.padding_x;
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(pad + 4.0, 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(source.dragging);
        assert!(source.capture_owned);
        let state = source.save_state().expect("number input state");

        let mut restored = NumberInput::new("n", 12345.0);
        restored.restore_state(state);
        let mut cache = LayoutCache::new();
        restored.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        restored.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        assert!(restored.dragging, "活动拖拽必须随快照迁移");
        assert!(restored.capture_owned, "捕获归属必须随快照迁移");
        let mut restored_focus_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        restored.event(&mut restored_focus_ctx, &UiEvent::Focus(true));

        let mut move_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(1000.0, 500.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            restored.buffer.as_ref().and_then(TextBuffer::selection),
            Some((1, 5)),
            "恢复后的数值输入框必须继续扩展同一拖拽选区"
        );

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(!restored.dragging);
        assert!(!restored.capture_owned);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let state = source.save_state().expect("number input state");
        let mut changed_value = NumberInput::new("n", 999.0);
        changed_value.restore_state(state);
        assert!(
            !changed_value.dragging && !changed_value.capture_owned,
            "已提交值不一致拒绝快照时不得继承拖拽或捕获归属"
        );
    }

    #[test]
    fn shift_click_extends_selection_without_seeding_double_click() {
        let mut w = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        let pad = ThemeTokens::DEFAULT.control.padding_x;
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 12.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(2));
        assert_eq!(w.buffer.as_ref().and_then(TextBuffer::selection), None);

        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(pad + 26.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            },
        );
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            Some((2, 4))
        );
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selected_text),
            Some("34")
        );
        assert!(
            w.last_click.is_none(),
            "Shift+点击不得作为下一次双击全选的起点"
        );
    }

    #[test]
    fn mouse_up_without_own_capture_does_not_release_another_owner() {
        let mut w = NumberInput::new("n", 1.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let result = w.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(10.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(result, EventResult::Ignored);
        assert!(
            ctx.pointer_capture.is_none(),
            "没有自己的捕获时不得请求 Release（会误清祖先/其他控件）"
        );
    }

    #[test]
    fn double_click_before_focus_selects_all_after_focus() {
        let mut w = NumberInput::new("n", 12345.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        for _ in 0..2 {
            w.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(19.0, 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            );
            w.event(
                &mut ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(19.0, 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            );
        }
        assert!(w.buffer.is_none(), "双击不能越过 Focus(true) 自建缓冲");
        assert!(w.pending_select_all);

        w.event(&mut ctx, &UiEvent::Focus(true));
        assert_eq!(buf_text(&w), Some("12345"));
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            Some((0, 5)),
            "首次双击的全选必须在焦点授予后生效"
        );
    }

    #[test]
    fn double_click_window_follows_tree_and_explicit_override_wins() {
        let mut w = NumberInput::new("n", 1.0);
        assert_eq!(w.get_double_click_window(), DEFAULT_DOUBLE_CLICK_WINDOW);

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        ctx.double_click_window = Duration::ZERO;
        w.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(1.0, 1.0),
            },
        );
        assert!(w.get_double_click_window().is_zero());

        let mut explicit = NumberInput::new("e", 1.0).double_click_window(Duration::from_secs(10));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        ctx.double_click_window = Duration::ZERO;
        explicit.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(1.0, 1.0),
            },
        );
        assert_eq!(
            explicit.get_double_click_window(),
            Duration::from_secs(10),
            "控件显式间隔必须优先于平台值"
        );
    }

    #[test]
    fn browser_snapshot_filters_invalid_chars_and_remaps_selection() {
        let mut w = NumberInput::new("n", 0.0).decimals(2);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        let result = w.event(
            &mut ctx,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "12a.5.6")
                    .set("anchor", 8usize)
                    .set("cursor", 8usize),
            },
        );
        assert!(result.needs_redraw());
        assert_eq!(buf_text(&w), Some("12.56"));
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(5));

        w.event(
            &mut ctx,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "1a2")
                    .set("anchor", 3usize)
                    .set("cursor", 1usize),
            },
        );
        assert_eq!(buf_text(&w), Some("12"));
        assert_eq!(
            w.buffer.as_ref().and_then(TextBuffer::selection),
            Some((1, 2))
        );

        w.event(
            &mut ctx,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "0-")
                    .set("anchor", 1usize)
                    .set("cursor", 1usize),
            },
        );
        assert_eq!(buf_text(&w), Some("-0"), "前导零后的负号仍应移到最前");
        assert_eq!(
            w.buffer.as_ref().map(TextBuffer::cursor),
            Some(2),
            "负号前移时，负号之前的原光标也必须同步后移"
        );

        w.event(
            &mut ctx,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "0-")
                    .set("anchor", 2usize)
                    .set("cursor", 2usize),
            },
        );
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(2));
    }

    #[test]
    fn only_valid_characters_are_accepted() {
        let mut w = NumberInput::new("n", 0.0).decimals(1);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        // 先清空缓冲（默认缓冲是 "0.0"）
        for _ in 0..3 {
            key(&mut w, &mut ctx, Key::Backspace);
        }
        w.event(&mut ctx, &UiEvent::Text("abc1.5.".to_string()));
        let buf = w.buffer.as_ref().unwrap().text();
        assert_eq!(buf, "1.5", "字母与第二个小数点被忽略");
        // 整数模式不接受小数点
        let mut int = NumberInput::new("i", 0.0);
        let mut ctx2 = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut int, &mut ctx2);
        for _ in 0..1 {
            key(&mut int, &mut ctx2, Key::Backspace);
        }
        int.event(&mut ctx2, &UiEvent::Text("1.5".to_string()));
        assert_eq!(buf_text(&int), Some("15"), "小数点为 0 时不接受点");
    }

    #[test]
    fn comma_decimal_separator_formats_and_commits_without_changing_value() {
        let mut w = NumberInput::new("n", 123.45)
            .decimals(2)
            .decimal_separator(',');
        assert_eq!(w.value(), 123.45);
        assert_eq!(w.display_text(), "123,45");
        assert_eq!(w.semantics().value, "123,45");

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert_eq!(buf_text(&w), Some("123,45"));
        w.event(&mut ctx, &UiEvent::Text(".6".into()));
        assert_eq!(
            buf_text(&w),
            Some("123,456"),
            "dot is accepted as an alias but normalized to the configured separator"
        );
        key(&mut w, &mut ctx, Key::Enter);
        assert_eq!(w.value(), 123.46);
        assert_eq!(w.display_text(), "123,46");
        assert_eq!(w.semantics().value, "123,46");
    }

    #[test]
    fn comma_decimal_separator_filters_duplicate_separators_and_aliases() {
        let mut w = NumberInput::new("n", 0.0)
            .decimals(2)
            .decimal_separator(',');
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert_eq!(buf_text(&w), Some("0,00"));
        ctrl_key(&mut w, &mut ctx, Key::Char('a'), false);
        w.event(&mut ctx, &UiEvent::Text("1.2,3".into()));
        assert_eq!(buf_text(&w), Some("1,23"));
        key(&mut w, &mut ctx, Key::Enter);
        assert_eq!(w.value(), 1.23);
        assert_eq!(w.display_text(), "1,23");

        let mut integer = NumberInput::new("i", 12.0).decimal_separator(',');
        focus(&mut integer, &mut ctx);
        assert_eq!(buf_text(&integer), Some("12"));
        ctrl_key(&mut integer, &mut ctx, Key::Char('a'), false);
        integer.event(&mut ctx, &UiEvent::Text("7,5".into()));
        assert_eq!(
            buf_text(&integer),
            Some("75"),
            "decimals(0) must reject the separator in both forms"
        );

        let invalid = NumberInput::new("x", 1.25)
            .decimals(2)
            .decimal_separator(';');
        assert_eq!(
            invalid.display_text(),
            "1.25",
            "unsupported separators must be ignored"
        );
    }

    #[test]
    fn comma_decimal_separator_maps_snapshots_caret_and_semantic_writes() {
        let mut w = NumberInput::new("n", 0.0)
            .decimals(2)
            .decimal_separator(',');
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.event(
            &mut ctx,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "12a,5,6")
                    .set("anchor", 8usize)
                    .set("cursor", 8usize),
            },
        );
        assert_eq!(buf_text(&w), Some("12,56"));
        assert_eq!(w.buffer.as_ref().map(TextBuffer::cursor), Some(5));

        w.event(
            &mut ctx,
            &UiEvent::Action {
                name: "set_text".into(),
                args: Json::obj().set("text", "1,25"),
            },
        );
        assert_eq!(w.value(), 1.25);
        assert_eq!(w.display_text(), "1,25");
        assert_eq!(w.semantics().value, "1,25");

        focus(&mut w, &mut ctx);
        key(&mut w, &mut ctx, Key::Up);
        assert_eq!(w.value(), 2.25);
        assert_eq!(w.display_text(), "2,25");
    }

    #[test]
    fn unicode_line_separators_cannot_enter_the_numeric_buffer() {
        let mut w = NumberInput::new("n", 0.0).decimals(2);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        for _ in 0..4 {
            key(&mut w, &mut ctx, Key::Backspace);
        }
        w.event(&mut ctx, &UiEvent::Text("1\u{0085}2\u{2028}3\r\n4".into()));
        assert_eq!(buf_text(&w), Some("1234"));
        assert!(!buf_text(&w)
            .unwrap()
            .chars()
            .any(|ch| matches!(ch, '\r' | '\n' | '\u{0085}' | '\u{2028}')));
    }

    #[test]
    fn escape_restores_committed_value() {
        let mut w = NumberInput::new("n", 12.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        for _ in 0..2 {
            key(&mut w, &mut ctx, Key::Backspace);
        }
        w.event(&mut ctx, &UiEvent::Text("99".to_string()));
        key(&mut w, &mut ctx, Key::Escape);
        assert_eq!(w.value(), 12.0);
        assert_eq!(w.display_text(), "12");
    }

    #[test]
    fn shift_arrow_uses_ten_times_step() {
        let mut w = NumberInput::new("n", 0.0).step(2.0).range(-100.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        key(&mut w, &mut ctx, Key::Up);
        assert_eq!(w.value(), 2.0);
        w.event(
            &mut ctx,
            &UiEvent::Key {
                key: Key::Up,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.value(), 22.0, "Shift+↑ = step × 10");
    }

    #[test]
    fn wheel_steps_once_per_event_and_shift_is_fast() {
        let mut w = NumberInput::new("n", 0.0).step(2.0).range(-100.0, 100.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        let pos = Pos::new(10.0, 10.0);
        assert_eq!(
            wheel(&mut w, &mut ctx, 120.0, pos, false),
            EventResult::Redraw
        );
        assert_eq!(
            w.value(),
            2.0,
            "一格滚轮只步进一次，不能按 delta=120 跳 120 步"
        );
        assert_eq!(
            wheel(&mut w, &mut ctx, -120.0, pos, false),
            EventResult::Redraw
        );
        assert_eq!(w.value(), 0.0);
        assert_eq!(
            wheel(&mut w, &mut ctx, 120.0, pos, true),
            EventResult::Redraw
        );
        assert_eq!(w.value(), 20.0, "Shift+滚轮 = step × 10");
    }

    #[test]
    fn wheel_coalesces_buffer_commit_and_step_into_one_change() {
        let seen = Rc::new(RefCell::new(Vec::<f64>::new()));
        let sink = seen.clone();
        let mut w = NumberInput::new("n", 0.0)
            .on_change(move |value| sink.borrow_mut().push(value))
            .change_command(Command::app("number:changed", Json::Null));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.event(&mut ctx, &UiEvent::Text("9".to_string()));
        assert_eq!(buf_text(&w), Some("09"));

        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            wheel(&mut w, &mut c, 120.0, Pos::new(10.0, 10.0), false),
            EventResult::Redraw
        );
        assert_eq!(w.value(), 10.0, "先采用缓冲值 9，再步进到 10");
        assert_eq!(
            *seen.borrow(),
            vec![10.0],
            "一次滚轮只能通知最终值，不能先发 9 再发 10"
        );
        assert_eq!(c.commands.len(), 1);
    }

    #[test]
    fn wheel_ignores_outside_disabled_and_zero_delta_but_consumes_boundary() {
        let calls = Rc::new(RefCell::new(0usize));
        let counter = calls.clone();
        let mut w = NumberInput::new("n", 10.0)
            .range(0.0, 10.0)
            .on_change(move |_| *counter.borrow_mut() += 1);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let inside = Pos::new(10.0, 10.0);

        assert_eq!(
            wheel(&mut w, &mut ctx, 120.0, inside, false),
            EventResult::Handled,
            "已到 max：滚轮应被消费，不能穿透给页面"
        );
        assert_eq!(w.value(), 10.0);
        assert_eq!(*calls.borrow(), 0, "边界步进不算值变化");

        assert_eq!(
            wheel(&mut w, &mut ctx, -120.0, inside, false),
            EventResult::Redraw
        );
        assert_eq!(w.value(), 9.0);
        assert_eq!(*calls.borrow(), 1);

        assert_eq!(
            wheel(&mut w, &mut ctx, 120.0, Pos::new(150.0, 10.0), false),
            EventResult::Ignored,
            "控件外的滚轮必须放行给底层容器"
        );
        assert_eq!(
            wheel(&mut w, &mut ctx, 0.0, inside, false),
            EventResult::Ignored,
            "零增量不是用户滚动"
        );
        assert_eq!(w.value(), 9.0);
        assert_eq!(*calls.borrow(), 1);

        let mut disabled = NumberInput::new("d", 3.0).disabled(true);
        disabled.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        disabled.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        assert_eq!(
            wheel(&mut disabled, &mut ctx, 120.0, inside, false),
            EventResult::Ignored
        );
        assert_eq!(disabled.value(), 3.0, "禁用时滚轮无效");
    }

    #[test]
    fn change_callback_and_command_cover_enter_focus_loss_and_rpc() {
        let seen = Rc::new(RefCell::new(Vec::<f64>::new()));
        let sink = seen.clone();
        let mut w = NumberInput::new("n", 0.0)
            .on_change(move |value| sink.borrow_mut().push(value))
            .change_command(Command::app("number:changed", Json::Null));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        // 编辑缓冲本身不是已提交值变化。
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        w.event(&mut c, &UiEvent::Text("42".to_string()));
        assert_eq!(w.value(), 0.0);
        assert!(seen.borrow().is_empty());
        assert!(c.commands.is_empty());

        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Enter);
        assert_eq!(w.value(), 42.0);
        assert_eq!(*seen.borrow(), vec![42.0]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("Enter 提交改值必须发出变化命令");
        };
        assert_eq!(name, "number:changed");
        assert_eq!(args.get("value").and_then(Json::as_f64), Some(42.0));

        // 失焦也是提交：从 42 输入 "3" 得到 423。
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.event(&mut ctx, &UiEvent::Text("3".to_string()));
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        w.event(&mut c, &UiEvent::Focus(false));
        assert_eq!(w.value(), 423.0);
        assert_eq!(*seen.borrow(), vec![42.0, 423.0]);
        assert_eq!(c.commands.len(), 1);

        // RPC / 无障碍写入也属于外部可见的数值变化。
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        w.event(
            &mut c,
            &UiEvent::Action {
                name: "set_value".into(),
                args: Json::obj().set("value", 7.0),
            },
        );
        assert_eq!(w.value(), 7.0);
        assert_eq!(*seen.borrow(), vec![42.0, 423.0, 7.0]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("RPC 改值必须发出变化命令");
        };
        assert_eq!(name, "number:changed");
        assert_eq!(args.get("value").and_then(Json::as_f64), Some(7.0));
    }

    #[test]
    fn enter_submits_unchanged_value_but_repeat_is_ignored() {
        let changed = Rc::new(RefCell::new(Vec::<f64>::new()));
        let submitted = Rc::new(RefCell::new(Vec::<f64>::new()));
        let change_sink = changed.clone();
        let submit_sink = submitted.clone();
        let mut w = NumberInput::new("n", 5.0)
            .on_change(move |value| change_sink.borrow_mut().push(value))
            .on_submit(move |value| submit_sink.borrow_mut().push(value))
            .submit_command(Command::app("number:submit", Json::Null));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Enter);
        assert!(changed.borrow().is_empty(), "值没变就不该发变化事件");
        assert_eq!(*submitted.borrow(), vec![5.0], "Enter 仍应确认当前值");
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("Enter 必须发出提交命令");
        };
        assert_eq!(name, "number:submit");
        assert_eq!(args.get("value").and_then(Json::as_f64), Some(5.0));

        // 自动重复的 Enter 不能连续提交。
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        w.event(
            &mut c,
            &UiEvent::KeyRepeat {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(*submitted.borrow(), vec![5.0]);
        assert!(c.commands.is_empty());

        // 第一次提交已消费编辑缓冲；再次按 Enter 仍应确认当前值。
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Enter);
        assert_eq!(*submitted.borrow(), vec![5.0, 5.0]);
        assert_eq!(c.commands.len(), 1);
    }

    #[test]
    fn invalid_or_escaped_buffer_does_not_notify() {
        let changed = Rc::new(RefCell::new(Vec::<f64>::new()));
        let submitted = Rc::new(RefCell::new(Vec::<f64>::new()));
        let change_sink = changed.clone();
        let submit_sink = submitted.clone();
        let mut w = NumberInput::new("n", 3.0)
            .on_change(move |value| change_sink.borrow_mut().push(value))
            .on_submit(move |value| submit_sink.borrow_mut().push(value));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);

        // 清空缓冲后 Enter：非法输入不能冒充有效确认。
        key(&mut w, &mut ctx, Key::Backspace);
        assert_eq!(buf_text(&w), Some(""));
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Enter);
        assert_eq!(w.value(), 3.0);
        assert!(changed.borrow().is_empty());
        assert!(submitted.borrow().is_empty());
        assert!(c.commands.is_empty());

        // Esc 放弃编辑，同样不产生变化/提交事件。
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.event(&mut ctx, &UiEvent::Text("9".to_string()));
        assert_eq!(buf_text(&w), Some("39"));
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Escape);
        assert_eq!(w.value(), 3.0);
        assert!(changed.borrow().is_empty());
        assert!(submitted.borrow().is_empty());
        assert!(c.commands.is_empty());
    }

    #[test]
    fn nudge_coalesces_buffer_commit_and_step_into_one_change() {
        let seen = Rc::new(RefCell::new(Vec::<f64>::new()));
        let sink = seen.clone();
        let mut w = NumberInput::new("n", 0.0)
            .on_change(move |value| sink.borrow_mut().push(value))
            .change_command(Command::app("number:changed", Json::Null));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        w.event(&mut ctx, &UiEvent::Text("9".to_string()));
        assert_eq!(buf_text(&w), Some("09"));

        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Up);
        assert_eq!(w.value(), 10.0, "先采用缓冲值 9，再步进到 10");
        assert_eq!(
            *seen.borrow(),
            vec![10.0],
            "一次按键只能通知最终值，不能先发 9 再发 10"
        );
        assert_eq!(c.commands.len(), 1);
    }

    #[test]
    fn programmatic_set_value_does_not_echo_change() {
        let calls = Rc::new(RefCell::new(0usize));
        let counter = calls.clone();
        let mut w = NumberInput::new("n", 1.0)
            .on_change(move |_| *counter.borrow_mut() += 1)
            .change_command(Command::app("number:changed", Json::Null));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert!(w.set_value(8.0));

        // 下一帧事件里也不应该补发：回写是应用同步状态，不是用户编辑。
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        key(&mut w, &mut c, Key::Left);
        assert_eq!(*calls.borrow(), 0, "应用回写数值不应产生伪变更事件");
        assert!(c.commands.is_empty());
    }

    #[test]
    fn state_roundtrip_restores_uncommitted_buffer_cursor_and_selection() {
        let mut source = NumberInput::new("n", 5.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut source, &mut ctx);
        source.event(&mut ctx, &UiEvent::Text("123".to_string()));
        {
            let buffer = source.buffer.as_mut().expect("focused input has a buffer");
            buffer.set_selection(1, 3);
        }

        let state = source.save_state().expect("number input state");
        let cloned = state
            .downcast_ref::<NumberInputState>()
            .expect("state type")
            .clone();
        let mut restored = NumberInput::new("n", 5.0);
        restored.restore_state(Box::new(cloned));

        assert_eq!(buf_text(&restored), Some("5123"));
        assert_eq!(restored.buffer.as_ref().map(TextBuffer::cursor), Some(3));
        assert_eq!(
            restored.buffer.as_ref().and_then(TextBuffer::selection),
            Some((1, 3))
        );
        assert_eq!(restored.value(), 5.0, "恢复草稿不能改动已提交值");
        assert_eq!(restored.display_text(), "5123");

        let mut focus_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        restored.event(&mut focus_ctx, &UiEvent::Focus(true));
        assert!(restored.focused);
        assert_eq!(
            buf_text(&restored),
            Some("5123"),
            "恢复后的首次 Focus(true) 不得用已提交值覆盖草稿"
        );
        assert_eq!(
            restored.buffer.as_ref().and_then(TextBuffer::selection),
            Some((1, 3))
        );
    }

    #[test]
    fn restored_buffer_commits_and_cancels_normally() {
        let mut source = NumberInput::new("n", 5.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut source, &mut ctx);
        source.event(&mut ctx, &UiEvent::Text("9".to_string()));
        assert_eq!(buf_text(&source), Some("59"));

        let commit_state = source.save_state().expect("number input state");
        let cancel_state = source.save_state().expect("number input state");

        let mut commit = NumberInput::new("n", 5.0);
        commit.restore_state(commit_state);
        let mut commit_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        commit.event(&mut commit_ctx, &UiEvent::Focus(true));
        key(&mut commit, &mut commit_ctx, Key::Enter);
        assert_eq!(commit.value(), 59.0, "恢复的草稿必须能正常提交");
        assert!(commit.buffer.is_none());

        let mut cancel = NumberInput::new("n", 5.0);
        cancel.restore_state(cancel_state);
        let mut cancel_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        cancel.event(&mut cancel_ctx, &UiEvent::Focus(true));
        key(&mut cancel, &mut cancel_ctx, Key::Escape);
        assert_eq!(cancel.value(), 5.0, "Esc 仍应放弃恢复的草稿");
        assert!(cancel.buffer.is_none());
        assert_eq!(cancel.display_text(), "5");
    }

    #[test]
    fn disabled_ignores_input() {
        let mut w = NumberInput::new("n", 1.0).disabled(true);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        key(&mut w, &mut ctx, Key::Up);
        assert_eq!(w.value(), 1.0, "禁用时按键无效");
        // **禁用 ≠ 不可见**（2026-11-29 更正）：旧断言要求禁用时"不对外部暴露"，
        // 那会让节点从无障碍树里整个消失 —— 读屏器用户看到的是"这里什么都没有"，
        // 而真实原因是控件被禁用了。正确做法是仍然暴露、但标 `disabled`。
        let sem = w.semantics();
        assert!(sem.exposed_to_ai, "禁用后仍应暴露（读屏器要念不可用）");
        assert!(sem.disabled, "禁用后语义必须标 disabled");
        assert!(
            sem.actions.is_empty(),
            "禁用数值框不得暴露 set_text / set_value / step"
        );
        let enabled = NumberInput::new("n-enabled", 1.0).semantics();
        for name in ["set_text", "set_value", "step"] {
            assert!(
                enabled.actions.iter().any(|action| action.name == name),
                "启用数值框必须暴露 {name}"
            );
        }
    }

    #[test]
    fn click_only_requests_focus_and_framework_owns_the_state() {
        let mut w = NumberInput::new("n", 7.0);
        let mut cache = LayoutCache::new();
        w.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let result = w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(5.0, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("n"));
        assert!(!w.focused, "鼠标按下只请求焦点，不能自行宣布已聚焦");
        assert!(w.buffer.is_none(), "焦点未获准时不能建立编辑缓冲");

        w.event(&mut ctx, &UiEvent::Focus(true));
        assert!(w.focused);
        assert_eq!(buf_text(&w), Some("7"));
    }

    #[test]
    fn accessibility_click_requests_focus_without_editing_the_value() {
        let mut w = NumberInput::new("n", 7.0);
        let mut cache = LayoutCache::new();
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                }
            ),
            EventResult::Handled
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("n"));
        assert!(w.buffer.is_none(), "读屏激活不能伪造编辑缓冲");
        assert_eq!(w.value(), 7.0);
        assert!(ctx.commands.is_empty(), "读屏激活不能提交数值变化");
    }

    #[test]
    fn accessibility_value_actions_request_focus_after_validation() {
        let mut w = NumberInput::new("n", 7.0);
        let mut cache = LayoutCache::new();
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            w.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_value".to_string(),
                    args: Json::obj().set("value", 8.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("n"));
        assert_eq!(w.value(), 8.0);

        assert_eq!(
            w.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "step".to_string(),
                    args: Json::obj().set("delta", 1.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("n"));
        assert_eq!(w.value(), 9.0);

        let mut invalid_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            w.event(
                &mut invalid_ctx,
                &UiEvent::Action {
                    name: "set_value".to_string(),
                    args: Json::obj().set("value", "nine"),
                }
            ),
            EventResult::Ignored
        );
        assert!(invalid_ctx.focus_request.is_none());
        assert_eq!(w.value(), 9.0);

        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut invalid_value_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                w.event(
                    &mut invalid_value_ctx,
                    &UiEvent::Action {
                        name: "set_value".to_string(),
                        args: Json::obj().set("value", value),
                    }
                ),
                EventResult::Ignored
            );
            assert!(
                invalid_value_ctx.focus_request.is_none(),
                "非有限值拒绝前不得抢占焦点"
            );
            assert_eq!(w.value(), 9.0);
        }

        for args in [
            Json::obj().set("delta", "one"),
            Json::obj().set("delta", f64::NAN),
            Json::obj().set("delta", f64::INFINITY),
        ] {
            let mut invalid_step_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                w.event(
                    &mut invalid_step_ctx,
                    &UiEvent::Action {
                        name: "step".to_string(),
                        args,
                    }
                ),
                EventResult::Ignored
            );
            assert!(invalid_step_ctx.focus_request.is_none());
            assert_eq!(w.value(), 9.0);
        }
    }

    #[test]
    fn accessibility_set_text_commits_parseable_values_and_rejects_junk() {
        let changed = Rc::new(RefCell::new(Vec::<f64>::new()));
        let sink = changed.clone();
        let mut w = NumberInput::new("n", 1.0)
            .range(0.0, 10.0)
            .decimals(2)
            .on_change(move |value| sink.borrow_mut().push(value))
            .change_command(Command::app("number:changed", Json::Null));
        let mut cache = LayoutCache::new();
        w.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        // 文本 ValuePattern 的 SetValue 必须立即落地并通知，而不是停在草稿里。
        assert_eq!(
            w.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_text".to_string(),
                    args: Json::obj().set("text", "7.5"),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(w.value(), 7.5);
        assert_eq!(*changed.borrow(), vec![7.5]);
        assert_eq!(ctx.commands.len(), 1);

        // 越界值按既有 set_value 契约钳制。
        assert_eq!(
            w.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_text".to_string(),
                    args: Json::obj().set("text", "99"),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(w.value(), 10.0);
        assert_eq!(*changed.borrow(), vec![7.5, 10.0]);

        // 非法文本不提交、不通知，也不留下会污染显示的草稿。
        assert_eq!(
            w.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_text".to_string(),
                    args: Json::obj().set("text", "abc"),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(w.value(), 10.0);
        assert_eq!(*changed.borrow(), vec![7.5, 10.0]);
        assert_eq!(ctx.commands.len(), 2, "非法文本不能重复发变更命令");
    }

    #[test]
    fn disabling_while_editing_discards_buffer_and_blocks_input_until_reenabled() {
        let changed = Rc::new(RefCell::new(Vec::<f64>::new()));
        let sink = changed.clone();
        let mut w = NumberInput::new("n", 5.0)
            .on_change(move |value| sink.borrow_mut().push(value))
            .change_command(Command::app("number:changed", Json::Null));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut w, &mut ctx);
        assert!(w.focused);
        w.event(&mut ctx, &UiEvent::Text("9".to_string()));
        assert_eq!(buf_text(&w), Some("59"));
        assert_eq!(w.display_text(), "59");

        assert!(w.set_disabled(true));
        assert!(!w.set_disabled(true), "重复禁用不是状态变化");
        assert!(w.is_disabled());
        assert!(
            w.focused,
            "禁用不得擅自清掉框架焦点镜像（同 id set_focus 不会重发 Focus(true)）"
        );
        assert!(w.buffer.is_none(), "禁用必须丢弃未提交的编辑缓冲");
        assert_eq!(w.value(), 5.0, "禁用不能偷偷提交半截编辑");
        assert_eq!(w.display_text(), "5");
        assert!(changed.borrow().is_empty(), "禁用不是一次值变化");
        assert!(
            w.semantics().focused,
            "语义焦点应继续反映框架焦点，而不是被禁用动作清掉"
        );
        assert!(w.semantics().disabled);

        // 即使框架/旧事件还在往这里投递，也不得改动任何状态。
        let mut c = EventCtx::new(Some("n".to_string()), Size::new(200.0, 100.0));
        w.event(&mut c, &UiEvent::Text("99".to_string()));
        key(&mut w, &mut c, Key::Up);
        assert_eq!(
            wheel(&mut w, &mut c, 120.0, Pos::new(5.0, 5.0), false),
            EventResult::Ignored
        );
        assert_eq!(w.value(), 5.0);

        // 重新启用后从已提交值开始，且不依赖同 id set_focus 重发 Focus(true)。
        assert!(w.set_disabled(false));
        assert!(w.focused, "框架焦点未移走时，重新启用后镜像仍应一致");
        assert_eq!(buf_text(&w), Some("5"));
        assert_eq!(w.value(), 5.0);
        let mut c = EventCtx::new(None, Size::new(200.0, 100.0));
        w.event(&mut c, &UiEvent::Text("7".to_string()));
        key(&mut w, &mut c, Key::Enter);
        assert_eq!(w.value(), 57.0);
        assert_eq!(*changed.borrow(), vec![57.0]);
        assert!(w.semantics().focused);

        // 若调用方在禁用期间真的把焦点送给它（迟到 Focus(true)），
        // 必须 veto 并清掉镜像；随后的 Focus(false) 不得提交任何旧缓冲。
        assert!(w.set_disabled(true));
        let mut c = EventCtx::new(Some("n".to_string()), Size::new(200.0, 100.0));
        assert_eq!(w.event(&mut c, &UiEvent::Focus(true)), EventResult::Redraw);
        assert!(c.focus_vetoed, "禁用控件的 Focus(true) 必须显式 veto");
        assert!(!w.focused);
        assert!(w.buffer.is_none());

        let mut c = EventCtx::new(Some("n".to_string()), Size::new(200.0, 100.0));
        w.event(&mut c, &UiEvent::Focus(false));
        assert_eq!(w.value(), 57.0);
        assert!(c.commands.is_empty());
        assert_eq!(*changed.borrow(), vec![57.0]);

        assert!(w.set_disabled(false));
        assert!(!w.focused);
        assert!(w.buffer.is_none());
    }

    #[test]
    fn semantics_exposes_range_and_value() {
        let w = NumberInput::new("n", 5.0).range(1.0, 9.0).step(0.5);
        assert_eq!(w.role(), Role::NUMBER_INPUT);
        let s = w.semantics();
        assert!(s.exposed_to_ai);
        let props: Vec<_> = s
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert!(props.contains(&("min", "1")));
        assert!(props.contains(&("max", "9")));
        assert!(props.contains(&("step", "0.5")));
        assert!(props.contains(&("multiline", "false")));
        assert!(props.iter().any(|(key, _)| *key == "anchor"));
        assert!(props.iter().any(|(key, _)| *key == "cursor"));
        let acts: Vec<_> = s.actions.iter().map(|a| a.name.as_str()).collect();
        assert!(acts.contains(&"set_text"));
        assert!(acts.contains(&"set_value"));
        assert!(acts.contains(&"step"));
    }

    #[derive(Clone, Copy)]
    struct RecordedFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    #[derive(Clone, Copy)]
    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct RecordedText {
        origin: Pos,
        text: String,
        opacity: f32,
    }

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<RecordedFill>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<RecordedText>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
    }

    impl TokenRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.last().copied().unwrap_or(1.0)
        }
    }

    impl TextMetrics for TokenRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                14.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for TokenRecorder {
        fn size(&self) -> Size {
            Size::new(200.0, 100.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(RecordedText {
                origin,
                text: text.to_string(),
                opacity: self.current_opacity(),
            });
            text.chars().count() as f32 * 7.0 * self.scale
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
        }

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_stack.push(opacity);
            self.opacity_pushes.push(opacity);
        }

        fn pop_opacity(&mut self) {
            if self.opacity_stack.pop().is_none() {
                self.opacity_mismatch = true;
            }
        }

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    fn custom_tokens() -> ThemeTokens {
        ThemeTokens {
            spacing: SpacingTokens {
                xs: 5.0,
                sm: 9.0,
                md: 13.0,
                lg: 18.0,
                xl: 26.0,
            },
            radius: RadiusTokens {
                sm: 3.0,
                md: 6.0,
                lg: 10.0,
            },
            border: BorderTokens {
                width: 3.0,
                emphasis: 5.0,
            },
            shadow: ShadowTokens {
                offset_y: 1.0,
                blur: 4.0,
                alpha: 0.5,
            },
            control: ControlMetrics {
                height: 30.0,
                padding_x: 14.0,
                padding_y: 7.0,
                gap: 9.0,
                icon_size: 20.0,
            },
            focus_ring: FocusRing {
                width: 4.0,
                offset: 3.0,
                color: Color::rgba(1.0, 0.9, 0.2, 1.0),
            },
            typography: TypographyTokens::DEFAULT,
            disabled_opacity: 0.7,
        }
    }

    fn arrange_number_input(w: &mut NumberInput, metrics: &ScaledMetrics, rect: Rect) {
        let mut cache = LayoutCache::new();
        w.measure(
            metrics,
            Constraints::loose(Size::new(rect.w, rect.h)),
            &mut cache,
        );
        w.arrange(rect, metrics, &mut cache);
    }

    fn focus_with_visibility(w: &mut NumberInput, visible: bool) {
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        ctx.focus_visible = visible;
        w.event(&mut ctx, &UiEvent::Focus(true));
    }

    #[test]
    fn render_consumes_theme_tokens_for_geometry_and_focus_ring() {
        let tokens = custom_tokens();
        let mut w = NumberInput::new("n", 12.0);
        arrange_number_input(
            &mut w,
            &ScaledMetrics(1.0),
            Rect::new(0.0, 0.0, 120.0, 32.0),
        );

        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        w.render(&mut recorder);
        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == w.rect)
            .expect("输入框背景");
        assert_eq!(fill.radius, tokens.radius.md, "输入框圆角必须来自令牌");
        let stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == w.rect)
            .expect("输入框描边");
        assert_eq!(stroke.width, tokens.border.width);
        assert_eq!(stroke.radius, tokens.radius.md);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "12")
            .expect("数值文本");
        assert_eq!(
            text.origin.x,
            w.rect.x + tokens.control.padding_x,
            "文本内距必须来自控件令牌"
        );
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder.opacity_pushes.is_empty());

        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        w.render(&mut default_recorder);
        let fill = default_recorder
            .fills
            .iter()
            .find(|fill| fill.rect == w.rect)
            .expect("默认输入框背景");
        assert_eq!(fill.radius, ThemeTokens::DEFAULT.radius.md);
        let stroke = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == w.rect)
            .expect("默认输入框描边");
        assert_eq!(stroke.width, ThemeTokens::DEFAULT.border.width);
        assert_eq!(stroke.radius, ThemeTokens::DEFAULT.radius.md);

        // 键盘/程序化聚焦绘制主题焦点环。
        focus_with_visibility(&mut w, true);
        assert!(w.focused);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        w.render(&mut recorder);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘聚焦必须绘制主题焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                w.rect.x + tokens.focus_ring.offset,
                w.rect.y + tokens.focus_ring.offset,
                w.rect.w - tokens.focus_ring.offset * 2.0,
                w.rect.h - tokens.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(
            ring.radius,
            (tokens.radius.md - tokens.focus_ring.offset).max(0.0)
        );
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| (fill.rect.w - 1.0).abs() < 0.001 && fill.rect.h > 1.0),
            "聚焦时既有光标绘制保持不变"
        );

        // 指针来源聚焦复用同一 Focus 事件路径，不得显示焦点环。
        focus_with_visibility(&mut w, false);
        let mut pointer_recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        w.render(&mut pointer_recorder);
        assert!(pointer_recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
        assert!(pointer_recorder
            .strokes
            .iter()
            .any(|stroke| stroke.rect == w.rect));

        // 默认主题沿用默认焦点环令牌。
        focus_with_visibility(&mut w, true);
        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        w.render(&mut default_recorder);
        let ring = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == ThemeTokens::DEFAULT.focus_ring.color)
            .expect("默认焦点环");
        assert_eq!(ring.width, ThemeTokens::DEFAULT.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                w.rect.x + ThemeTokens::DEFAULT.focus_ring.offset,
                w.rect.y + ThemeTokens::DEFAULT.focus_ring.offset,
                w.rect.w - ThemeTokens::DEFAULT.focus_ring.offset * 2.0,
                w.rect.h - ThemeTokens::DEFAULT.focus_ring.offset * 2.0,
            )
        );
    }

    #[test]
    fn disabled_number_input_uses_disabled_opacity_token() {
        let tokens = custom_tokens();
        let mut w = NumberInput::new("n", 12.0).disabled(true);
        arrange_number_input(
            &mut w,
            &ScaledMetrics(1.0),
            Rect::new(0.0, 0.0, 120.0, 32.0),
        );
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        w.render(&mut recorder);
        assert!(!recorder.fills.is_empty());
        assert!(recorder
            .fills
            .iter()
            .all(|fill| fill.opacity == tokens.disabled_opacity));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.opacity == tokens.disabled_opacity));
        assert!(recorder
            .texts
            .iter()
            .all(|text| text.opacity == tokens.disabled_opacity));
        assert_eq!(recorder.opacity_pushes, vec![tokens.disabled_opacity]);
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));

        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        w.render(&mut default_recorder);
        assert_eq!(
            default_recorder.opacity_pushes,
            vec![ThemeTokens::DEFAULT.disabled_opacity]
        );
    }

    #[test]
    fn render_scales_theme_tokens_by_dpi() {
        let tokens = custom_tokens();
        let mut w = NumberInput::new("n", 12.0);
        arrange_number_input(
            &mut w,
            &ScaledMetrics(2.0),
            Rect::new(0.0, 0.0, 240.0, 64.0),
        );
        focus_with_visibility(&mut w, true);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 2.0);
        w.render(&mut recorder);

        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == w.rect)
            .expect("输入框背景");
        assert_eq!(fill.radius, tokens.radius.md * 2.0);
        let stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == w.rect)
            .expect("输入框描边");
        assert_eq!(stroke.width, tokens.border.width * 2.0);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "12")
            .expect("数值文本");
        assert_eq!(text.origin.x, w.rect.x + tokens.control.padding_x * 2.0);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width * 2.0);
        assert_eq!(
            ring.rect,
            Rect::new(
                w.rect.x + tokens.focus_ring.offset * 2.0,
                w.rect.y + tokens.focus_ring.offset * 2.0,
                w.rect.w - tokens.focus_ring.offset * 4.0,
                w.rect.h - tokens.focus_ring.offset * 4.0,
            )
        );
    }

    #[test]
    fn arrange_only_recomputes_scale_and_caret_stops() {
        let mut w = NumberInput::new("n", 12.0);
        arrange_number_input(
            &mut w,
            &ScaledMetrics(1.0),
            Rect::new(0.0, 0.0, 120.0, 32.0),
        );
        let before = w.caret_stops.last().copied().expect("caret stops");
        assert_eq!(w.scale, 1.0);

        let mut cache = LayoutCache::new();
        let rect = Rect::new(0.0, 0.0, 240.0, 64.0);
        w.arrange(rect, &ScaledMetrics(2.0), &mut cache);
        assert_eq!(w.scale, 2.0);
        assert_eq!(w.caret_stops_scale, 2.0);
        let after = w.caret_stops.last().copied().expect("caret stops");
        assert_eq!(after.0, before.0, "DPI 变化不能改变文本字节边界");
        assert!(
            (after.1 - before.1 * 2.0).abs() < 0.01,
            "arrange 后的 caret stop 必须按新 scale 重建：{} -> {}",
            before.1,
            after.1
        );

        let tokens = ThemeTokens::DEFAULT;
        let mut recorder = TokenRecorder::new(Theme::DARK, 2.0);
        w.render(&mut recorder);
        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == w.rect)
            .expect("input fill");
        assert_eq!(fill.radius, tokens.radius.md * 2.0);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "12")
            .expect("value text");
        assert_eq!(text.origin.x, w.rect.x + tokens.control.padding_x * 2.0);
    }

    #[test]
    fn measure_and_hit_geometry_use_control_metrics() {
        let tokens = ThemeTokens {
            control: y901_ui::theme::ControlMetrics {
                height: 44.0,
                padding_x: 21.0,
                padding_y: 9.0,
                gap: 8.0,
                icon_size: 16.0,
            },
            ..ThemeTokens::DEFAULT
        };
        let mut w = NumberInput::new("n", 42.0);
        let recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        let mut cache = LayoutCache::new();
        let size = w.measure(
            &recorder,
            Constraints::loose(Size::new(120.0, 100.0)),
            &mut cache,
        );
        assert_eq!(size.h, tokens.control.height, "控件高度必须来自令牌");
        w.arrange(Rect::new(3.0, 5.0, 120.0, size.h), &recorder, &mut cache);

        let mut rendered = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        w.render(&mut rendered);
        let text = rendered
            .texts
            .iter()
            .find(|text| text.text == "42")
            .expect("数值文本");
        assert_eq!(text.origin.x, w.rect.x + tokens.control.padding_x);

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        w.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(w.rect.x + tokens.control.padding_x + 13.0, w.rect.y + 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.pending_caret, Some(2), "点击定位必须与同一水平内距对齐");
    }

    #[derive(Default)]
    struct StyledNumberRec {
        fills: Vec<Rect>,
        styled_draws: Vec<(Pos, String, TextStyle, TypographyStyle)>,
        styled_measure_calls: std::cell::Cell<usize>,
        styled_caret_x_calls: std::cell::Cell<usize>,
        generation_revision: std::cell::Cell<u64>,
        line_height_styled_calls: std::cell::Cell<usize>,
        legacy_draws: usize,
    }

    impl StyledNumberRec {
        fn shaped_caret_x(&self, text: &str, offset: usize) -> f32 {
            let offset = offset.min(text.len());
            let kerning = if self.generation_revision.get() == 0 {
                3.0
            } else {
                2.0
            };
            let mut x = 0.0;
            for (start, ch) in text.char_indices() {
                let end = start + ch.len_utf8();
                if end > offset {
                    break;
                }
                x += 7.0;
                if text[..end].ends_with("12") {
                    x -= kerning;
                }
            }
            x
        }
    }

    impl TextMetrics for StyledNumberRec {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn styled_metrics_supported(&self) -> bool {
            true
        }

        fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
            self.styled_measure_calls
                .set(self.styled_measure_calls.get() + 1);
            Size::new(text.chars().count() as f32 * 7.0, 20.0)
        }

        fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
            self.line_height_styled_calls
                .set(self.line_height_styled_calls.get() + 1);
            20.0
        }

        fn caret_x_styled(&self, text: &str, offset: usize, _style: &TypographyStyle) -> f32 {
            self.styled_caret_x_calls
                .set(self.styled_caret_x_calls.get() + 1);
            self.shaped_caret_x(text, offset)
        }

        fn font_generation(&self) -> FontGeneration {
            FontGeneration::legacy(self.generation_revision.get())
        }

        fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
            (0.0, 26.0)
        }
    }

    impl RenderCtx for StyledNumberRec {
        fn size(&self) -> Size {
            Size::new(200.0, 100.0)
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(rect);
        }

        fn fill_round_rect(&mut self, rect: Rect, _color: Color, _radius: f32) {
            self.fills.push(rect);
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn stroke_round_rect(&mut self, _rect: Rect, _color: Color, _width: f32, _radius: f32) {}

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.legacy_draws += 1;
            text.chars().count() as f32 * 10.0
        }

        fn draw_text_styled(
            &mut self,
            origin: Pos,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
        ) -> f32 {
            self.styled_draws
                .push((origin, text.to_string(), *style, typography.clone()));
            self.shaped_caret_x(text, text.len())
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn styled_probe_typography() -> TypographyStyle {
        TypographyStyle::new("DejaVu Sans")
            .with_weight(y901_ui::FontWeight::NORMAL)
            .with_style(y901_ui::FontStyle::Italic)
            .with_size(18.0)
    }

    #[test]
    fn typography_number_input_uses_styled_metrics_for_text_selection_and_caret() {
        let typography = styled_probe_typography();
        let mut input = NumberInput::new("styled.num", 12.0).typography(typography.clone());
        let mut rec = StyledNumberRec::default();
        let mut cache = LayoutCache::new();
        let size = input.measure(
            &rec,
            Constraints::loose(Size::new(120.0, 100.0)),
            &mut cache,
        );
        assert_eq!(size.w, 120.0);
        assert_eq!(
            size.h, 32.0,
            "styled 行高 20 + 上下内边距 12 与主题高度 32 一致"
        );
        assert_eq!(input.ink_overflow(&rec), Some(6.0));
        assert!(rec.line_height_styled_calls.get() > 0);
        assert_eq!(
            input.caret_stops,
            vec![(0, 0.0), (1, 7.0), (2, 11.0)],
            "点击停靠点必须直接采用全串 shaped caret 位置"
        );
        assert_eq!(rec.styled_caret_x_calls.get(), 2);
        input.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &rec, &mut cache);

        input.focused = true;
        let mut buffer = TextBuffer::from_text("12");
        input.buffer = Some(buffer);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        input.event(
            &mut event_ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(21.5, 5.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            input.buffer.as_ref().map(TextBuffer::cursor),
            Some(2),
            "点击定位必须使用 shaped 停靠点，而不是前缀测量 0/7/14"
        );
        buffer = input.buffer.take().expect("buffer");
        buffer.select_all();
        input.buffer = Some(buffer);
        input.render(&mut rec);

        assert_eq!(rec.legacy_draws, 0);
        assert_eq!(
            rec.styled_measure_calls.get(),
            0,
            "选区与光标不得再通过前缀 measure_text_styled 反推位置"
        );
        assert_eq!(rec.styled_draws.len(), 1);
        let (origin, text, style, drawn_typography) = &rec.styled_draws[0];
        assert_eq!(text, "12");
        assert_eq!(*origin, Pos::new(12.0, 6.0));
        assert_eq!(style.size, Some(18.0));
        assert!(style.italic);
        assert!(!style.bold);
        assert_eq!(*drawn_typography, typography);
        // 背景 → 选区（全串 shaped 宽度 11）→ 光标（shaped x=11 → x=23）。
        assert_eq!(rec.fills.len(), 3);
        assert_eq!(rec.fills[1], Rect::new(12.0, 6.0, 11.0, 20.0));
        assert_eq!(rec.fills[2], Rect::new(23.0, 6.0, 1.0, 20.0));
    }

    #[test]
    fn typography_number_input_rebuilds_caret_stops_when_font_generation_changes() {
        let typography = styled_probe_typography();
        let mut input = NumberInput::new("styled.num.gen", 12.0).typography(typography);
        let rec = StyledNumberRec::default();
        let mut cache = LayoutCache::new();
        input.measure(
            &rec,
            Constraints::loose(Size::new(120.0, 100.0)),
            &mut cache,
        );
        assert_eq!(input.caret_stops, vec![(0, 0.0), (1, 7.0), (2, 11.0)]);
        let calls_before = rec.styled_caret_x_calls.get();

        rec.generation_revision.set(1);
        input.measure(
            &rec,
            Constraints::loose(Size::new(120.0, 100.0)),
            &mut cache,
        );
        assert_eq!(
            input.caret_stops,
            vec![(0, 0.0), (1, 7.0), (2, 12.0)],
            "同一文本与 DPI 下字体 generation 变化也必须重建 shaped 点击表"
        );
        assert_eq!(rec.styled_caret_x_calls.get(), calls_before + 2);
    }

    #[test]
    fn legacy_number_input_without_typography_never_uses_styled_hooks() {
        let mut input = NumberInput::new("legacy.num", 12.0);
        let mut rec = StyledNumberRec::default();
        let mut cache = LayoutCache::new();
        let size = input.measure(
            &rec,
            Constraints::loose(Size::new(120.0, 100.0)),
            &mut cache,
        );
        assert_eq!(size.h, 32.0);
        assert_eq!(input.ink_overflow(&rec), None);
        input.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &rec, &mut cache);
        input.render(&mut rec);
        assert!(rec.styled_draws.is_empty());
        assert_eq!(rec.legacy_draws, 1);
        assert_eq!(rec.styled_measure_calls.get(), 0);
        assert_eq!(rec.line_height_styled_calls.get(), 0);
    }

    #[test]
    fn render_selection_and_caret_follow_theme_styles() {
        let mut custom_style = Theme::LIGHT.style(Role::TEXT_INPUT, State::Focused);
        custom_style.selection = Color::rgba(0.42, 0.52, 0.62, 0.5);
        custom_style.caret = Color::rgba(0.22, 0.32, 0.42, 1.0);
        let custom = Theme::LIGHT.with_role_style(Role::TEXT_INPUT, State::Focused, custom_style);

        for theme in [Theme::DARK, Theme::LIGHT, Theme::HIGH_CONTRAST, custom] {
            let themed = theme.style(Role::TEXT_INPUT, State::Focused);
            let mut input = NumberInput::new("theme.number", 12.0);
            arrange_number_input(
                &mut input,
                &ScaledMetrics(1.0),
                Rect::new(0.0, 0.0, 120.0, 32.0),
            );
            focus_with_visibility(&mut input, false);
            let mut buffer = TextBuffer::from_text("12");
            buffer.set_selection(0, 1);
            input.buffer = Some(buffer);

            let mut rec = TokenRecorder::new(theme, 1.0);
            input.render(&mut rec);
            assert!(
                rec.fills
                    .iter()
                    .any(|fill| fill.color == themed.selection && fill.rect.w > 0.0),
                "数值框选区必须使用主题 Style::selection"
            );
            assert!(
                rec.fills
                    .iter()
                    .any(|fill| { fill.color == themed.caret && (fill.rect.w - 1.0).abs() < 0.01 }),
                "数值框光标必须使用主题 Style::caret"
            );
        }
    }

    #[test]
    fn ime_compose_previews_without_mutating_buffer_and_escape_cancels() {
        let mut unfocused = NumberInput::new("ime.unfocused", 12.0);
        let mut stray_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            unfocused.event(&mut stray_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Ignored,
            "未聚焦控件不得接受预编辑串"
        );
        assert_eq!(unfocused.preedit(), "");

        let mut input = NumberInput::new("ime.compose", 12.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);
        let revision = input.text_store_revision();

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "ni");
        assert_eq!(buf_text(&input), Some("12"), "preedit 不得写入数值缓冲");
        assert_eq!(input.value(), 12.0);
        assert!(event_ctx.ime_candidate.is_some(), "组合输入必须定位候选窗");
        assert_eq!(
            input.text_store_revision(),
            revision,
            "preedit 生命周期不得推进已提交修订号"
        );

        key(&mut input, &mut event_ctx, Key::Escape);
        assert_eq!(input.preedit(), "", "组合中的 Esc 只取消 preedit");
        assert_eq!(buf_text(&input), Some("12"));
        assert_eq!(input.value(), 12.0);
        assert!(
            event_ctx.ime_candidate.is_none(),
            "取消组字必须清除候选窗锚点"
        );
        assert_eq!(input.text_store_revision(), revision);

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Text("3".into())),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "");
        assert_eq!(
            buf_text(&input),
            Some("123"),
            "提交必须走数值过滤并写入缓冲"
        );
        assert!(event_ctx.ime_candidate.is_none());
        assert_eq!(input.value(), 12.0, "未按 Enter/失焦前已提交值不变");
        assert!(input.text_store_revision() > revision);

        let committed_revision = input.text_store_revision();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("hao".into())),
            EventResult::Redraw
        );
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Text("abc".into())),
            EventResult::Redraw,
            "即使提交串被完全过滤，也必须清除 preedit 并重绘"
        );
        assert_eq!(input.preedit(), "");
        assert_eq!(buf_text(&input), Some("123"));
        assert_eq!(input.text_store_revision(), committed_revision);

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose(String::new())),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "");
        assert!(event_ctx.ime_candidate.is_none());

        key(&mut input, &mut event_ctx, Key::Enter);
        assert_eq!(input.value(), 123.0);
    }

    #[test]
    fn ime_compose_snapshot_normalizes_single_line_and_remaps_metadata() {
        let mut input = NumberInput::new("ime.snapshot", 12.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);
        let revision = input.text_store_revision();

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "é\r\nx",
            Some((2, 4)),
            Some(4),
            [
                CompositionAttributeRange {
                    start: 0,
                    end: 4,
                    attribute: y901_ui::CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 4,
                    end: 5,
                    attribute: y901_ui::CompositionAttribute::Underline,
                },
            ],
            [
                CompositionClauseRange { start: 0, end: 2 },
                CompositionClauseRange { start: 2, end: 5 },
            ],
        ));
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "é x");
        assert_eq!(input.preedit.cursor(), Some(3));
        assert_eq!(input.preedit.selection(), Some((2, 3)));
        assert_eq!(
            input.preedit.attributes(),
            &[
                CompositionAttributeRange {
                    start: 0,
                    end: 3,
                    attribute: y901_ui::CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: y901_ui::CompositionAttribute::Underline,
                },
            ]
        );
        assert_eq!(
            input.preedit.clauses(),
            &[
                CompositionClauseRange { start: 0, end: 2 },
                CompositionClauseRange { start: 2, end: 4 },
            ]
        );
        assert_eq!(buf_text(&input), Some("12"), "预编辑快照不得改动正文");
        assert_eq!(input.text_store_revision(), revision);
        assert!(event_ctx.ime_candidate.is_some());

        assert_eq!(
            input.event(
                &mut event_ctx,
                &UiEvent::ComposeSnapshot(Composition::empty())
            ),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "");
        assert!(event_ctx.ime_candidate.is_none());
    }

    #[test]
    fn ime_anchor_and_caret_rect_share_rendered_preedit_geometry() {
        let mut input = NumberInput::new("ime.geometry", 12.0);
        assert!(input.ime_anchor().is_none());
        assert!(input.ime_caret_rect().is_none());

        let mut cache = LayoutCache::new();
        input.measure(
            &Metrics,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 120.0, 32.0), &Metrics, &mut cache);
        assert!(input.ime_anchor().is_none(), "未聚焦不得暴露锚点");
        assert!(input.ime_caret_rect().is_none(), "未聚焦不得暴露 caret");

        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);

        let base_caret = Rect::new(26.0, 9.0, CARET_W, 14.0);
        let base_anchor = Pos::new(26.0, 23.0);
        assert_eq!(input.ime_caret_rect(), Some(base_caret));
        assert_eq!(input.ime_anchor(), Some(base_anchor));

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        let preedit_caret = Rect::new(40.0, 9.0, CARET_W, 14.0);
        let preedit_anchor = Pos::new(40.0, 23.0);
        assert_eq!(input.ime_caret_rect(), Some(preedit_caret));
        assert_eq!(input.ime_anchor(), Some(preedit_anchor));
        assert_eq!(event_ctx.ime_candidate, Some(preedit_anchor));

        let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
        input.render(&mut recorder);
        let preedit_draw = recorder
            .texts
            .iter()
            .find(|text| text.text == "ni")
            .expect("preedit 必须绘制");
        assert_eq!(preedit_draw.origin, Pos::new(26.0, 9.0));
        let themed = Theme::DARK.style(Role::TEXT_INPUT, State::Focused);
        assert!(recorder.fills.iter().any(|fill| {
            fill.color == themed.caret
                && (fill.rect.x - 26.0).abs() < 0.01
                && (fill.rect.y - 21.0).abs() < 0.01
                && (fill.rect.w - 14.0).abs() < 0.01
                && (fill.rect.h - 1.5).abs() < 0.01
        }));
        let caret_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.color == themed.caret && (fill.rect.w - CARET_W).abs() < 0.01)
            .expect("caret 必须绘制");
        assert_eq!(caret_fill.rect, preedit_caret);
        assert_eq!(input.ime_caret_rect(), Some(preedit_caret));
        assert_eq!(input.ime_anchor(), Some(preedit_anchor));
        assert_eq!(recorder.clip_depth, 0);

        let mut at_start = Composition::empty();
        assert!(at_start.set("ni", None, Some(0)));
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(at_start)),
            EventResult::Redraw
        );
        assert_eq!(input.ime_caret_rect(), Some(base_caret));
        assert_eq!(event_ctx.ime_candidate, Some(base_anchor));
    }

    #[test]
    fn ime_surrounding_snapshot_tracks_revision_and_fails_closed() {
        let mut input = NumberInput::new("ime.store", 12.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let revision = input.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("聚焦后的数值框应提供只读 surrounding 快照");
        assert_eq!(snapshot.revision(), revision);
        assert_eq!(snapshot.text(), "12");
        assert_eq!(snapshot.window_start(), 0);
        assert_eq!(snapshot.window_end(), 2);
        assert_eq!(snapshot.document_len(), 2);
        assert_eq!(snapshot.selection(), DocumentSelection::new(2, 2));
        assert!(snapshot.is_editable());
        assert!(snapshot.is_full_document());
        assert!(input.text_store_snapshot(0..99, capabilities).is_none());

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(
            input.text_store_revision(),
            revision,
            "preedit 生命周期不得推进修订号"
        );
        assert!(
            Widget::ime_text_store_snapshot(&input, capabilities).is_none(),
            "活动组合态必须 fail closed"
        );
        assert!(input.text_store_snapshot(0..2, capabilities).is_none());

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose(String::new())),
            EventResult::Redraw
        );
        assert_eq!(input.text_store_revision(), revision);
        let restored =
            Widget::ime_text_store_snapshot(&input, capabilities).expect("取消组合后应恢复快照");
        assert_eq!(restored.text(), "12");

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Text("3".into())),
            EventResult::Redraw
        );
        let after_text = input.text_store_revision();
        assert!(after_text > revision);
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("编辑后应产生新修订号快照");
        assert_eq!(snapshot.revision(), after_text);
        assert_eq!(snapshot.text(), "123");
        assert_eq!(snapshot.selection(), DocumentSelection::new(3, 3));

        assert_eq!(
            input.event(
                &mut event_ctx,
                &UiEvent::Key {
                    key: Key::Home,
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                }
            ),
            EventResult::Redraw
        );
        assert!(
            input.text_store_revision() > after_text,
            "选区变化必须推进修订号"
        );
        let selected =
            Widget::ime_text_store_snapshot(&input, capabilities).expect("覆盖选区的快照");
        assert_eq!(selected.selection(), DocumentSelection::new(3, 0));
        assert_eq!(selected.text(), "123");

        assert!(input.set_disabled(true));
        assert!(Widget::ime_text_store_snapshot(&input, capabilities).is_none());
        assert!(input.text_store_snapshot(0..0, capabilities).is_none());
        assert!(input.ime_anchor().is_none());
        assert!(input.ime_caret_rect().is_none());
    }

    #[test]
    fn ime_delete_surrounding_text_is_revision_checked_and_cancels_preedit() {
        let mut input = NumberInput::new("ime.delete", 123.45).decimals(2);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);
        assert_eq!(buf_text(&input), Some("123.45"));
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = input.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("聚焦后的数值框必须提供可写 surrounding 快照");
        let request = y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, 17, 1, 0)
            .expect("删除末尾 5 是合法的相邻字素区间");

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Redraw
        );
        assert_eq!(buf_text(&input), Some("123.4"));
        assert_eq!(input.buffer.as_ref().map(TextBuffer::cursor), Some(5));
        assert!(input.text_store_revision() > revision);
        assert!(input.buffer.as_ref().is_some_and(TextBuffer::can_undo));

        let before_stale = input.text_store_revision();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored,
            "旧修订号的删除事务必须 fail closed"
        );
        assert_eq!(buf_text(&input), Some("123.4"));
        assert_eq!(input.text_store_revision(), before_stale);

        let next =
            Widget::ime_text_store_snapshot(&input, capabilities).expect("编辑后应产生新快照");
        let delete_tail = y901_ui::TextStoreDeleteRequest::from_wayland(&next, 18, 2, 0)
            .expect("删除完整的 .4 区间");
        let revision_before_composition = input.text_store_revision();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert!(event_ctx.ime_candidate.is_some());
        assert_eq!(
            input.text_store_revision(),
            revision_before_composition,
            "组合态不得使快照修订号失效"
        );
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(delete_tail)),
            EventResult::Redraw,
            "组字前捕获的快照仍可用于周围文本删除事务"
        );
        assert_eq!(buf_text(&input), Some("123"));
        assert_eq!(input.buffer.as_ref().map(TextBuffer::cursor), Some(3));
        assert_eq!(input.preedit(), "");
        assert!(event_ctx.ime_candidate.is_none());
        assert!(input.text_store_revision() > revision_before_composition);
        assert!(input.buffer.as_ref().is_some_and(TextBuffer::can_undo));
    }

    #[test]
    fn ime_replace_text_range_filters_and_cancels_preedit() {
        let mut input = NumberInput::new("ime.replace", 12.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = input.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("聚焦后的数值框必须提供可写 surrounding 快照");
        let request = y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, 19, 0..1, "9")
            .expect("替换完整数字区间");

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Redraw
        );
        assert_eq!(buf_text(&input), Some("92"));
        assert_eq!(input.buffer.as_ref().map(TextBuffer::cursor), Some(2));
        assert!(input.text_store_revision() > revision);
        assert_eq!(input.buffer.as_ref().map(TextBuffer::undo_depth), Some(1));

        let before_stale = input.text_store_revision();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request)),
            EventResult::Ignored,
            "旧修订号的替换事务必须 fail closed"
        );
        assert_eq!(buf_text(&input), Some("92"));
        assert_eq!(input.text_store_revision(), before_stale);

        let fresh =
            Widget::ime_text_store_snapshot(&input, capabilities).expect("替换后应产生新快照");
        let newline = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 20, 0..1, "\n")
            .expect("请求本身区间合法，但单行控件必须拒绝换行替换");
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(newline)),
            EventResult::Ignored
        );
        assert_eq!(buf_text(&input), Some("92"));
        assert_eq!(input.text_store_revision(), before_stale);

        let letters = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 21, 0..1, "abc")
            .expect("区间合法；但过滤后无有效数值字符应整体拒绝");
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(letters)),
            EventResult::Ignored,
            "全被过滤的替换不得静默删除原区间"
        );
        assert_eq!(buf_text(&input), Some("92"));
        assert_eq!(input.text_store_revision(), before_stale);

        let filtered = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 22, 0..1, "x7")
            .expect("混合替换按数值规则过滤");
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(filtered)),
            EventResult::Redraw
        );
        assert_eq!(buf_text(&input), Some("72"));
        assert_eq!(input.buffer.as_ref().map(TextBuffer::cursor), Some(2));
        assert!(input.text_store_revision() > before_stale);

        let next =
            Widget::ime_text_store_snapshot(&input, capabilities).expect("过滤替换后应产生新快照");
        let replace_last = y901_ui::TextStoreReplaceRequest::from_snapshot(&next, 23, 1..2, "5")
            .expect("替换最后一个数字");
        let revision_before_composition = input.text_store_revision();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(input.text_store_revision(), revision_before_composition);
        assert!(event_ctx.ime_candidate.is_some());
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(replace_last)),
            EventResult::Redraw,
            "组字前捕获的快照仍可用于原子替换事务"
        );
        assert_eq!(buf_text(&input), Some("75"));
        assert_eq!(input.preedit(), "");
        assert!(event_ctx.ime_candidate.is_none());
        assert!(input.text_store_revision() > revision_before_composition);
    }

    #[test]
    fn ime_focus_disable_and_programmatic_value_clear_preedit() {
        let mut input = NumberInput::new("ime.clear", 12.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut input, &mut event_ctx);

        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert!(event_ctx.ime_candidate.is_some());
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "", "失焦必须取消未提交 preedit");
        assert!(event_ctx.ime_candidate.is_none(), "失焦必须清除候选窗锚点");
        assert!(!input.focused);
        assert!(input.buffer.is_none(), "失焦提交后编辑缓冲被消费");

        input.event(&mut event_ctx, &UiEvent::Focus(true));
        assert!(input.focused);
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "ni");
        assert!(input.set_disabled(true));
        assert_eq!(input.preedit(), "", "禁用必须取消预编辑串");
        assert!(input.buffer.is_none());
        assert!(input.ime_anchor().is_none());
        assert!(input.ime_caret_rect().is_none());
        assert!(Widget::ime_text_store_snapshot(
            &input,
            TextStoreCapabilities::READ_ONLY_SURROUNDING
        )
        .is_none());

        let mut late_focus = EventCtx::new(Some("ime.clear".into()), Size::new(200.0, 100.0));
        late_focus.ime_candidate = Some(Pos::new(1.0, 2.0));
        assert_eq!(
            input.event(&mut late_focus, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(late_focus.focus_vetoed);
        assert!(!input.focused);
        assert!(late_focus.ime_candidate.is_none());

        assert!(input.set_disabled(false));
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        input.event(&mut event_ctx, &UiEvent::Focus(true));
        assert!(input.focused);
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        let before_value = input.text_store_revision();
        assert!(!input.set_value(12.0), "同值写入返回 false");
        assert_eq!(input.preedit(), "", "set_value 必须丢弃残留 preedit");
        assert!(input.buffer.is_none(), "set_value 必须丢弃残留草稿");
        assert!(input.text_store_revision() > before_value);
        assert!(Widget::ime_text_store_snapshot(
            &input,
            TextStoreCapabilities::READ_ONLY_SURROUNDING
        )
        .is_some());
    }

    #[test]
    fn ime_state_restore_preserves_preedit_fail_closed() {
        let mut source = NumberInput::new("ime.state", 12.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus(&mut source, &mut event_ctx);
        assert_eq!(
            source.event(&mut event_ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        let state = source.save_state().expect("NumberInput 状态");
        let mut restored = NumberInput::new("ime.state", 12.0);
        restored.restore_state(state);
        assert_eq!(restored.preedit(), "ni");
        assert_eq!(restored.value(), 12.0);
        assert!(
            Widget::ime_text_store_snapshot(
                &restored,
                TextStoreCapabilities::READ_ONLY_SURROUNDING
            )
            .is_none(),
            "恢复出的活动组合态仍必须对 surrounding 查询 fail closed"
        );
        assert!(
            restored.text_store_revision() > TextStoreRevision::new(0),
            "状态恢复必须推进修订号，旧平台请求不得误写回"
        );
    }
}
