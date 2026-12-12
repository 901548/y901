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
//! | Backspace | 删一个字符 |
//! | ← / → | 移动编辑光标 |
//! | Home / End / Ctrl+Home / Ctrl+End | 跳到缓冲文首/文末（Shift 扩展选区） |
//! | ↑ / ↓ | 按 `step` 加减（`Shift` × 10） |
//! | 滚轮 | 按 `step` 加减（正数向上；`Shift` × 10） |
//! | Enter | 提交（解析 → 钳制 → 规范化 → 发命令） |
//! | Esc | 放弃编辑，恢复上一个已提交值 |
//!
//! 未提交的编辑不会被外部读到 —— `value()` 始终返回**已提交值**。
//! 已提交值变化可通过 [`NumberInput::on_change`] / [`NumberInput::change_command`]
//! 观察；按 `Enter` 还可通过 [`NumberInput::on_submit`] / [`NumberInput::submit_command`]
//! 单独收到确认事件。命令参数均为 `{"value": f64}`。

use y901_ui::widget::FlexItem;
use y901_ui::TextBuffer;
use y901_ui::{
    Color, Constraints, EventCtx, EventPhase, EventResult, InputKind, Key, Pos, Rect, RenderCtx,
    Role, Semantics, Size, State, TextMetrics, TextStyle, UiEvent, Widget,
};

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
    /// 是否持有焦点。
    focused: bool,
    /// 步进值（↑↓ 的粒度）。
    step: f64,
    /// 最小值。
    min: Option<f64>,
    /// 最大值。
    max: Option<f64>,
    /// 展示的小数位数（`0` = 整数）。
    decimals: usize,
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
    item: FlexItem,
    scale: f32,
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
            focused: false,
            step: 1.0,
            min: None,
            max: None,
            decimals: 0,
            command: None,
            on_change: None,
            on_submit: None,
            submit_command: None,
            disabled: false,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            scale: 1.0,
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
        self.disabled = on;
        if on {
            self.buffer = None;
        } else if self.focused {
            // 框架焦点仍在同 id 时，set_disabled(false) 的调用方通常不会
            // （也无法）再触发一次 Focus(true)；把编辑缓冲恢复到当前值。
            self.buffer = Some(TextBuffer::from_text(format!(
                "{:.*}",
                self.decimals, self.value
            )));
        }
        true
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 当前**已提交**值。
    pub fn value(&self) -> f64 {
        self.value
    }

    /// 以编程方式设置值（钳制 + 规范化；会触发重绘）。
    ///
    /// 返回：`true` = 值真的变了。
    ///
    /// 这是应用把自己的状态同步给控件，**不会**触发变更回调/命令，
    /// 避免应用回写自身状态时收到伪事件。RPC / 无障碍 `set_value` 动作属于
    /// 外部编辑，仍会通知。
    pub fn set_value(&mut self, v: f64) -> bool {
        if self.store_value(v) {
            self.buffer = None;
            true
        } else {
            false
        }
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
        true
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
            None => format!("{:.*}", self.decimals, self.value),
        }
    }

    /// 解析并消费编辑缓冲。
    fn commit_buffer(&mut self) -> CommitOutcome {
        let Some(raw) = self.buffer.take() else {
            return CommitOutcome::NoBuffer;
        };
        let trimmed = raw.text().trim();
        // 空串 / 只有符号 / 只有点：视为非法输入，恢复旧值，不改数据。
        let parsed = trimmed.parse::<f64>().ok().filter(|v| v.is_finite());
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
        self.buffer.get_or_insert_with(|| {
            TextBuffer::from_text(format!("{:.*}", self.decimals, self.value))
        })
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

    /// 在光标处插入字符（只接受数字 / 一个点 / 前导负号）。
    fn push_char(&mut self, ch: char) -> bool {
        let decimals = self.decimals;
        let buf = self.ensure_buffer();
        let text = buf.text().to_string();
        match ch {
            '0'..='9' => buf.insert_char(ch),
            '.' if decimals > 0 && !text.contains('.') => buf.insert_char(ch),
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

    /// 按步进加减（`Shift` × 10）。
    fn nudge(&mut self, ctx: &mut EventCtx, dir: f64, fast: bool) -> bool {
        // 编辑态先消费缓冲，避免"看着 A 值、步进从 B 值开始"。
        // 同一次按键里"提交缓冲 + 步进"必须合并成一条最终值通知，
        // 否则应用会先收到中间值、再收到最终值。
        let base = match self.buffer.take() {
            Some(raw) => raw
                .text()
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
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
        Role::TEXT_INPUT
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = m.scale();
        let h = (m.line_height(&TextStyle::default()) + 8.0 * self.scale).max(28.0 * self.scale);
        c.constrain(Size::new(c.max.w, h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if ctx.phase == EventPhase::Capture {
            return EventResult::Ignored;
        }

        // 焦点撤销必须**即使控件已禁用**也处理：否则框架收回焦点时，
        // 内部 `focused` 会一直停在 true，临时缓冲也可能残留到重新启用之后。
        if matches!(event, UiEvent::Focus(false)) {
            let was_focused = self.focused;
            self.focused = false;
            if self.disabled {
                let had_buffer = self.buffer.take().is_some();
                return if was_focused || had_buffer {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                };
            }
            // 失焦即提交：与桌面输入框一致（点别处等于确认），非法输入则丢弃。
            return match self.commit_buffer() {
                CommitOutcome::Changed => {
                    self.notify_change(ctx);
                    EventResult::Redraw
                }
                // 缓冲被清掉后显示会从原始输入回到格式化值。
                CommitOutcome::Invalid => EventResult::Redraw,
                CommitOutcome::NoBuffer | CommitOutcome::Unchanged => EventResult::Ignored,
            };
        }

        if self.disabled {
            // 防住迟到的 Focus(true)：框架若仍试图把焦点送给已禁用控件，
            // 必须显式拒绝，不能只靠 focusable()/is_disabled() 的静态过滤。
            if matches!(event, UiEvent::Focus(true)) {
                let changed = self.focused || self.buffer.is_some();
                self.focused = false;
                self.buffer = None;
                ctx.veto_focus();
                return if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                };
            }
            return EventResult::Ignored;
        }

        match event {
            UiEvent::MouseDown { pos, .. } if self.rect.contains(*pos) => {
                // 只**请求**焦点，不在这里假定成功：请求可能被 Modal 作用域拒绝。
                // 真正的 focused/编辑缓冲由框架的 Focus(true) 事件建立（单一真相）。
                ctx.request_focus(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::Focus(true) => {
                // 首次获焦时预填当前值；重复 Focus(true) 不能覆盖用户正在编辑的缓冲。
                if !self.focused {
                    self.buffer = Some(TextBuffer::from_text(format!(
                        "{:.*}",
                        self.decimals, self.value
                    )));
                }
                self.focused = true;
                EventResult::Ignored
            }
            UiEvent::Wheel { delta, pos, mods } => {
                if !self.rect.contains(*pos) || *delta == 0.0 {
                    return EventResult::Ignored;
                }
                // 滚轮量在不同后端可能是 120 一格，也可能是高频触控板的小增量；
                // 这里只取方向、每个事件步进一次，避免一格滚轮直接跳过 120 步。
                let dir = if *delta > 0.0 { 1.0 } else { -1.0 };
                if self.nudge(ctx, dir, mods.shift) {
                    EventResult::Redraw
                } else {
                    // 已到范围边界也消费事件，避免数值框上的滚轮突然传给页面。
                    EventResult::Handled
                }
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                if matches!(event, UiEvent::KeyRepeat { .. }) && !key.is_repeatable() {
                    return EventResult::Handled;
                }
                match key {
                    Key::Backspace => {
                        if let Some(buf) = self.buffer.as_mut() {
                            if buf.backspace() {
                                return EventResult::Redraw;
                            }
                        }
                        EventResult::Handled
                    }
                    Key::Delete => {
                        if let Some(buf) = self.buffer.as_mut() {
                            if buf.delete_forward() {
                                return EventResult::Redraw;
                            }
                        }
                        EventResult::Handled
                    }
                    Key::Left | Key::Right => {
                        let moved = if matches!(key, Key::Left) {
                            self.ensure_buffer().move_left(modifiers.shift)
                        } else {
                            self.ensure_buffer().move_right(modifiers.shift)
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
                }
            }
            UiEvent::Text(text) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let mut changed = false;
                for ch in text.chars() {
                    changed |= self.push_char(ch);
                }
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "set_value" => {
                let v = match args.get("value").and_then(|v| v.as_f64()) {
                    Some(v) => v,
                    None => return EventResult::Ignored,
                };
                if self.set_value(v) {
                    self.notify_change(ctx);
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "step" => {
                let dir = args.get("delta").and_then(|v| v.as_f64()).unwrap_or(1.0);
                if self.nudge(ctx, dir, false) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let (bg, fg, border, muted) = {
            let theme = ctx.theme();
            let st = if self.disabled {
                State::Disabled
            } else if self.focused {
                State::Focused
            } else {
                State::Normal
            };
            let s = theme.style(Role::TEXT_INPUT, st);
            (s.bg, s.fg, s.fg, theme.muted_text_color())
        };
        ctx.fill_rect(self.rect, bg);
        ctx.stroke_round_rect(self.rect, border, 1.0, 0.0);

        let pad = 8.0 * self.scale;
        let text = self.display_text();
        let style = TextStyle::fg(if self.disabled { muted } else { fg });
        let line_h = ctx.line_height(&style);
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
                let x0 = ctx.measure_text(&text[..start], &style).w;
                let x1 = ctx.measure_text(&text[..end], &style).w;
                ctx.fill_rect(
                    Rect::new(origin_x + x0, ty, (x1 - x0).max(0.0), line_h),
                    Color::rgba(0.24, 0.45, 0.75, 0.55),
                );
            }
        }
        ctx.draw_text(Pos::new(origin_x, ty), &text, &style);
        if self.focused && !self.disabled {
            let caret_byte = self
                .buffer
                .as_ref()
                .map_or(text.len(), |buffer| buffer.cursor());
            let w = ctx
                .measure_text(&text[..caret_byte.min(text.len())], &style)
                .w;
            let caret_x = (origin_x + w).min(self.rect.right() - pad);
            ctx.fill_rect(Rect::new(caret_x, ty, 1.0, line_h), fg);
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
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
            .value(self.display_text())
            .action_spec("set_value", InputKind::Number)
            .action_spec_named("step", InputKind::Number, "delta")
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
        s.prop("step", self.step.to_string())
            .prop("disabled", if self.disabled { "true" } else { "false" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Command, Json, Modifiers, Size, TextStyle};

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
                pos: Pos::new(5.0, 5.0),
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
        let acts: Vec<_> = s.actions.iter().map(|a| a.name.as_str()).collect();
        assert!(acts.contains(&"set_value"));
        assert!(acts.contains(&"step"));
    }
}
