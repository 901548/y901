//! 日期选择器：纯 Rust 日期值、约束校验与日历键盘导航。
//!
//! 主控件是 [`Role::COMBOBOX`]，展开后由框架 popup 承载私有的日历网格。
//! popup 与主控件只通过 [`Rc<Cell<Option<Date>>>`] 与打开标志同步；关闭
//! popup 后由框架归还焦点，主控件在 `Focus(true)` / `Tick` / `MouseUp`
//! 时吸收结果。组件不自行切换焦点，也不假设字符字体里存在箭头或日历符号。

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

use y901_ui::widget::FlexItem;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Key, PopupKind, Pos, Rect, RenderCtx, Role,
    Semantics, Size, State, TextMetrics, TextStyle, UiEvent, Widget,
};

const FIELD_H: f32 = 32.0;
const FIELD_PAD: f32 = 10.0;
const ICON_SIZE: f32 = 16.0;
const POPUP_LOGICAL_W: f32 = 280.0;
const POPUP_LOGICAL_H: f32 = 250.0;
const POPUP_PAD: f32 = 8.0;
const HEADER_H: f32 = 36.0;
const WEEKDAY_H: f32 = 22.0;
const GRID_ROWS: usize = 6;
const GRID_COLS: usize = 7;
const NAV_SIZE: f32 = 28.0;

const DEFAULT_ACTIVE: Date = Date {
    year: 2000,
    month: 1,
    day: 1,
};

/// 公历日期。
///
/// 字段保持公开，便于值对象在业务层直接传递；但任何构造与写入路径都应
/// 优先经过 [`Date::new`] 或 [`Date::parse`]。`year` 的受支持范围是
/// `1..=9999`，超出范围或月份/日不存在时 [`Date::new`] 返回 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    /// 公历年（`1..=9999`）。
    pub year: i32,
    /// 公历月（`1..=12`）。
    pub month: u32,
    /// 公历日（`1..=31`，并按月份与闰年校验）。
    pub day: u32,
}

impl Date {
    /// 构造并校验一个真实公历日期。
    ///
    /// 闰年按公历规则判断：能被 4 整除但不能被 100 整除，或能被 400
    /// 整除。非法月份、非法日、年份 `0` 或大于 `9999` 都返回 `None`。
    pub fn new(year: i32, month: u32, day: u32) -> Option<Self> {
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        if day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day })
    }

    /// 严格解析 `YYYY-MM-DD`。
    ///
    /// 只接受恰好 10 个 ASCII 字节、固定位置为连字符、四位年份和两位
    /// 月/日的输入；空白、`2024-2-09`、尾随字符和非法日期均返回 `None`。
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        for (index, byte) in bytes.iter().enumerate() {
            if index == 4 || index == 7 {
                continue;
            }
            if !byte.is_ascii_digit() {
                return None;
            }
        }
        let year = text[0..4].parse::<i32>().ok()?;
        let month = text[5..7].parse::<u32>().ok()?;
        let day = text[8..10].parse::<u32>().ok()?;
        Self::new(year, month, day)
    }

    /// 稳定格式化为 `YYYY-MM-DD`。
    pub fn format(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// 返回加减天数后的日期；越过公历支持范围时返回 `None`。
    ///
    /// `days` 为负数表示向过去移动。跨月、跨年、闰日均按真实公历计算。
    pub fn add_days(self, days: i64) -> Option<Self> {
        if !self.is_valid() {
            return None;
        }
        let shifted = days_from_civil(self.year, self.month, self.day).checked_add(days)?;
        civil_from_days(shifted)
    }

    /// 返回加减月份后的日期；月末自动夹取。
    ///
    /// 例如 `2024-01-31` 加一个月得到 `2024-02-29`，平年则得到
    /// `2024-02-28`。结果越过公历支持范围时返回 `None`。
    pub fn add_months(self, months: i64) -> Option<Self> {
        if !self.is_valid() {
            return None;
        }
        let zero_based_month = (self.year as i64 - 1)
            .checked_mul(12)?
            .checked_add(self.month as i64 - 1)?;
        let target = zero_based_month.checked_add(months)?;
        let year = target.div_euclid(12) + 1;
        let month = target.rem_euclid(12) as u32 + 1;
        if !(1..=9999).contains(&year) {
            return None;
        }
        let day = self.day.min(days_in_month(year as i32, month));
        Self::new(year as i32, month, day)
    }

    /// 当前字段是否组成一个受支持的真实公历日期。
    pub fn is_valid(self) -> bool {
        Self::new(self.year, self.month, self.day).is_some()
    }

    fn weekday_monday0(self) -> u32 {
        let days = days_from_civil(self.year, self.month, self.day);
        // 1970-01-01 是星期四，在“周一 = 0”的编号里是 3。
        (days + 3).rem_euclid(7) as u32
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant 的 civil-date 算法：返回相对 1970-01-01 的天数。
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = if month <= 2 {
        year as i64 - 1
    } else {
        year as i64
    };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let month_prime = (month as i64 + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> Option<Date> {
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year + if month <= 2 { 1 } else { 0 };
    if !(1..=9999).contains(&year) {
        return None;
    }
    Date::new(year as i32, month as u32, day as u32)
}

/// 日期选择器。
///
/// # 写入语义
///
/// [`DatePicker::value`] 是构造器初始值构建方法；由于 Rust 不支持同名
/// 的零参 getter，读取当前值请用 [`DatePicker::current_value`]（等价别名
/// [`DatePicker::get_value`]）。
///
/// [`DatePicker::set_value`] **明确拒绝**非法日期以及 `min_date` /
/// `max_date` 之外的值，保留旧值并返回 `false`；被拒绝的值可通过
/// [`DatePicker::last_rejected_value`] 读取，同时控件会报告 `invalid`，
/// 直到下一次成功写入。`None` 总是可写入，`required(true)` 时通过语义
/// 的 `invalid` 报告“必填但为空”。
///
/// 程序化 [`DatePicker::set_value`] 不触发 `on_change` / `change_command`；
/// 只有用户在弹层中选择日期才会通知，且同值重选不会通知第二次。
pub struct DatePicker {
    id: String,
    label: String,
    value: Option<Date>,
    min: Option<Date>,
    max: Option<Date>,
    disabled: bool,
    required: bool,
    invalid: bool,
    command: Option<y901_ui::Command>,
    on_change: Option<Box<dyn FnMut(Date)>>,
    pending_command: Option<y901_ui::Command>,
    shared: Rc<Cell<Option<Date>>>,
    open: Rc<Cell<bool>>,
    pending_open: bool,
    pending_close: bool,
    last_rejected: Option<Date>,
    rect: Rect,
    focused: bool,
    item: FlexItem,
    scale: f32,
}

impl DatePicker {
    /// 创建日期选择器。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            value: None,
            min: None,
            max: None,
            disabled: false,
            required: false,
            invalid: false,
            command: None,
            on_change: None,
            pending_command: None,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(false)),
            pending_open: false,
            pending_close: false,
            last_rejected: None,
            rect: Rect::ZERO,
            focused: false,
            item: FlexItem::default(),
            scale: 1.0,
        }
    }

    /// 设置无障碍名称。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置初始值。
    ///
    /// 该构造器不会拒绝越界值：控件会保留它并报告 `invalid`，便于应用在
    /// 启动时发现状态不一致。运行时的严格写入请用 [`DatePicker::set_value`]。
    pub fn value(mut self, value: impl Into<Option<Date>>) -> Self {
        self.value = value.into();
        self.last_rejected = None;
        self
    }

    /// 当前值的只读访问器。
    pub fn current_value(&self) -> Option<Date> {
        self.value
    }

    /// [`DatePicker::current_value`] 的别名，兼容习惯用 `get_` 前缀的调用方。
    pub fn get_value(&self) -> Option<Date> {
        self.current_value()
    }

    /// 设置最小日期（含边界）。
    pub fn min_date(mut self, date: impl Into<Option<Date>>) -> Self {
        self.min = date.into();
        self
    }

    /// 设置最大日期（含边界）。
    pub fn max_date(mut self, date: impl Into<Option<Date>>) -> Self {
        self.max = date.into();
        self
    }

    /// 读取最小日期。
    pub fn min_date_value(&self) -> Option<Date> {
        self.min
    }

    /// 读取最大日期。
    pub fn max_date_value(&self) -> Option<Date> {
        self.max
    }

    /// 设置禁用状态。禁用时不参与聚焦，也不响应打开/选择事件。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置必填语义。必填只影响 `invalid` 报告，不阻止 `set_value(None)`。
    pub fn required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// 设置应用显式声明的无效状态。
    ///
    /// 控件最终报告的 `invalid` 还会叠加：区间非法、初始值越界、必填为空、
    /// 或最近一次 [`DatePicker::set_value`] 被拒绝。
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// 日期变化时发出的命令，参数为 `{"date": "YYYY-MM-DD"}`。
    pub fn change_command(mut self, command: y901_ui::Command) -> Self {
        self.command = Some(command);
        self
    }

    /// 用户选择日期后的回调。
    ///
    /// 构造器初始值、程序化 `set_value`、同值重选与控制台无障碍读取都不
    /// 触发回调；弹层中通过鼠标或 Enter 确认才会触发。
    pub fn on_change(mut self, callback: impl FnMut(Date) + 'static) -> Self {
        self.on_change = Some(Box::new(callback));
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 请求打开日历。
    ///
    /// 本方法没有 `EventCtx`，因此只把打开意图记入共享状态；下一次
    /// `Tick`（或用户事件）会真正向框架提交 popup 请求。已经打开时返回
    /// `true`（幂等）；返回 `false` 只表示禁用或区间非法。
    pub fn open(&mut self) -> bool {
        if self.disabled || !self.range_is_valid() {
            return false;
        }
        if self.open.get() {
            return true;
        }
        self.open.set(true);
        self.pending_open = true;
        self.pending_close = false;
        true
    }

    /// 请求关闭日历。
    ///
    /// 实际关闭仍由框架在下一轮分发中执行；焦点归还也由框架 popup 逻辑
    /// 完成，组件不自行请求焦点。返回 `false` 表示本来就没有打开意图。
    pub fn close(&mut self) -> bool {
        if !self.open.get() && !self.pending_open {
            return false;
        }
        self.open.set(false);
        self.pending_open = false;
        self.pending_close = true;
        true
    }

    /// 当前是否打开（包含已记录、尚待下一次分发挂载的打开意图）。
    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// 写入值；非法或越界时明确拒绝。
    ///
    /// 返回 `true` 仅表示值真的发生变化并已写入。返回 `false` 表示：
    /// 值未变化、日期非法、越过 `min_date` / `max_date`，或控件当前区间
    /// 本身非法。被拒绝的非 `None` 值会记录到
    /// [`DatePicker::last_rejected_value`] 并令 `invalid` 变为真。
    ///
    /// 本方法不触发 `on_change` / `change_command`。
    pub fn set_value(&mut self, value: Option<Date>) -> bool {
        if let Some(date) = value {
            if !self.within_bounds(date) {
                self.last_rejected = Some(date);
                return false;
            }
        }
        self.last_rejected = None;
        if self.value == value {
            return false;
        }
        self.value = value;
        true
    }

    /// 当前是否应向无障碍工具报告 `invalid`。
    pub fn is_invalid(&self) -> bool {
        self.invalid
            || !self.range_is_valid()
            || self
                .value
                .map_or(self.required, |value| !self.within_bounds(value))
            || self.last_rejected.is_some()
    }

    /// 最近一次被 [`DatePicker::set_value`] 拒绝的值。
    pub fn last_rejected_value(&self) -> Option<Date> {
        self.last_rejected
    }

    fn popup_id(&self) -> String {
        format!("{}-calendar", self.id)
    }

    fn box_rect(&self) -> Rect {
        Rect::new(
            self.rect.x,
            self.rect.y,
            self.rect.w,
            (FIELD_H * normalized_scale(self.scale)).min(self.rect.h),
        )
    }

    fn value_text(&self) -> String {
        self.value.map(Date::format).unwrap_or_default()
    }

    fn range_is_valid(&self) -> bool {
        if self.min.is_some_and(|date| !date.is_valid())
            || self.max.is_some_and(|date| !date.is_valid())
        {
            return false;
        }
        match (self.min, self.max) {
            (Some(min), Some(max)) => min <= max,
            _ => true,
        }
    }

    fn within_bounds(&self, date: Date) -> bool {
        date.is_valid()
            && self.range_is_valid()
            && self.min.is_none_or(|min| date >= min)
            && self.max.is_none_or(|max| date <= max)
    }

    fn clamp_to_bounds(&self, date: Date) -> Option<Date> {
        if !self.range_is_valid() {
            return None;
        }
        let mut date = if date.is_valid() {
            date
        } else {
            self.min.or(self.max).unwrap_or(DEFAULT_ACTIVE)
        };
        if let Some(min) = self.min {
            date = date.max(min);
        }
        if let Some(max) = self.max {
            date = date.min(max);
        }
        self.within_bounds(date).then_some(date)
    }

    fn initial_active(&self) -> Option<Date> {
        let seed = self
            .value
            .filter(|date| date.is_valid())
            .or(self.min)
            .or(self.max)
            .unwrap_or(DEFAULT_ACTIVE);
        self.clamp_to_bounds(seed)
    }

    fn notify_change(&mut self, date: Date) {
        if let Some(callback) = self.on_change.as_mut() {
            callback(date);
        }
        if let Some(command) = self.command.as_ref() {
            let args = y901_ui::json::Json::obj().set("date", date.format());
            self.pending_command = Some(crate::command_with_args(command, args));
        }
    }

    fn emit_pending_command(&mut self, ctx: &mut EventCtx) {
        if let Some(command) = self.pending_command.take() {
            ctx.emit_command(command);
        }
    }

    fn absorb_shared(&mut self) -> bool {
        let Some(date) = self.shared.take() else {
            return false;
        };
        self.open.set(false);
        if !self.within_bounds(date) {
            self.last_rejected = Some(date);
            return false;
        }
        self.last_rejected = None;
        if self.value == Some(date) {
            return false;
        }
        self.value = Some(date);
        self.notify_change(date);
        true
    }

    fn mount_popup(&mut self, ctx: &mut EventCtx) {
        let Some(active) = self.initial_active() else {
            self.open.set(false);
            return;
        };
        let scale = normalized_scale(self.scale);
        let calendar = Calendar {
            id: self.popup_id(),
            label: self.label.clone(),
            active,
            selected: self.value.filter(|date| date.is_valid()),
            min: self.min,
            max: self.max,
            shared: self.shared.clone(),
            open: self.open.clone(),
            width: POPUP_LOGICAL_W * scale,
            rect: Rect::ZERO,
            scale,
        };
        self.open.set(true);
        ctx.request_popup(Box::new(move || Box::new(calendar)), self.box_rect());
    }

    fn request_open_now(&mut self, ctx: &mut EventCtx) -> bool {
        if self.disabled || self.open.get() || !self.range_is_valid() {
            return false;
        }
        self.mount_popup(ctx);
        true
    }

    fn flush_pending_popup(&mut self, ctx: &mut EventCtx) {
        if self.pending_close {
            ctx.request_close_popup(self.popup_id());
            self.pending_close = false;
        }
        if self.pending_open {
            self.pending_open = false;
            if self.open.get() {
                self.mount_popup(ctx);
            }
        }
    }
}

impl Widget for DatePicker {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::COMBOBOX
    }

    fn focusable(&self) -> bool {
        true
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalized_scale(metrics.scale());
        constraints.constrain(Size::new(constraints.max.w, FIELD_H * self.scale))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn wants_tick(&self) -> bool {
        self.pending_open || self.pending_close || self.open.get() || self.shared.get().is_some()
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if ctx.scale().is_finite() && ctx.scale() > 0.0 {
            self.scale = ctx.scale();
        }

        if matches!(event, UiEvent::Focus(false)) {
            let changed = self.focused;
            self.focused = false;
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }

        if self.disabled {
            if matches!(event, UiEvent::Focus(true)) {
                self.focused = false;
                ctx.veto_focus();
                return EventResult::Handled;
            }
            return EventResult::Ignored;
        }

        if matches!(event, UiEvent::Focus(true)) {
            self.focused = true;
        }
        let mut changed = false;
        if matches!(
            event,
            UiEvent::Focus(true) | UiEvent::MouseUp { .. } | UiEvent::Tick
        ) {
            changed = self.absorb_shared();
            self.emit_pending_command(ctx);
        }
        if matches!(event, UiEvent::Tick) {
            self.flush_pending_popup(ctx);
        }
        if changed {
            return EventResult::Redraw;
        }

        match event {
            UiEvent::Focus(true) => {
                self.focused = true;
                EventResult::Handled
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.box_rect().contains(*pos) => {
                ctx.request_focus(self.id.clone());
                if self.request_open_now(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } => {
                if matches!(event, UiEvent::KeyRepeat { .. }) && !key.is_repeatable() {
                    return EventResult::Handled;
                }
                match key {
                    Key::Enter | Key::Char(' ') => {
                        ctx.request_focus(self.id.clone());
                        if self.request_open_now(ctx) {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Escape if self.open.get() => {
                        self.open.set(false);
                        self.pending_open = false;
                        ctx.request_close_popup(self.popup_id());
                        EventResult::Redraw
                    }
                    _ => EventResult::Ignored,
                }
            }
            UiEvent::Action { name, .. } if name == "select" || name == "click" => {
                ctx.request_focus(self.id.clone());
                if self.request_open_now(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, .. } if name == "expand" => {
                ctx.request_focus(self.id.clone());
                if self.request_open_now(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, .. } if name == "collapse" => {
                ctx.request_focus(self.id.clone());
                if self.close() {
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
        let scale = normalized_scale(self.scale);
        let (background, border, text, muted, error, focused_border) = {
            let theme = ctx.theme();
            let state = if self.disabled {
                State::Disabled
            } else if self.focused {
                State::Focused
            } else {
                State::Normal
            };
            let input = theme.style(Role::TEXT_INPUT, state);
            (
                input.bg,
                input.border,
                input.fg,
                theme.muted_text_color(),
                theme.error_color(),
                theme.style(Role::TEXT_INPUT, State::Focused).border,
            )
        };
        let field = self.box_rect();
        let radius = 5.0 * scale;
        let border_color = if self.is_invalid() {
            error
        } else if self.focused && !self.disabled {
            focused_border
        } else {
            border
        };
        ctx.fill_round_rect(field, background, radius);
        ctx.stroke_round_rect(field, border_color, 1.0 * scale, radius);

        let text_value = if self.value.is_some() {
            self.value_text()
        } else {
            "YYYY-MM-DD".to_string()
        };
        let text_color = if self.disabled || self.value.is_none() {
            muted
        } else {
            text
        };
        let style = TextStyle::fg(text_color);
        let line_height = ctx.line_height(&style);
        let top = field.y + (field.h - line_height) * 0.5;
        let icon_reserve = (ICON_SIZE + 18.0) * scale;
        let text_width = (field.w - FIELD_PAD * scale * 2.0 - icon_reserve).max(0.0);
        ctx.push_clip(Rect::new(
            field.x + FIELD_PAD * scale,
            field.y,
            text_width,
            field.h,
        ));
        ctx.draw_text(
            Pos::new(field.x + FIELD_PAD * scale, top),
            &text_value,
            &style,
        );
        ctx.pop_clip();

        let icon = Rect::new(
            field.right() - FIELD_PAD * scale - ICON_SIZE * scale,
            field.y + (field.h - ICON_SIZE * scale) * 0.5,
            ICON_SIZE * scale,
            ICON_SIZE * scale,
        );
        draw_calendar_icon(ctx, icon, if self.disabled { muted } else { text }, scale);
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.value_text())
            .expanded(self.open.get())
            .has_popup(PopupKind::Grid)
            .required(self.required)
            .invalid(self.is_invalid())
            .disabled(self.disabled)
            .focused(self.focused)
            .action("select")
            .action("expand")
            .action("collapse")
            .prop("format", "YYYY-MM-DD");
        if self.open.get() {
            semantics = semantics.controls(self.popup_id());
        }
        if let Some(min) = self.min {
            semantics = semantics.prop("min_date", min.format());
        }
        if let Some(max) = self.max {
            semantics = semantics.prop("max_date", max.format());
        }
        if let Some(rejected) = self.last_rejected {
            semantics = semantics.prop("last_rejected_value", rejected.format());
        }
        semantics
    }
}

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn draw_calendar_icon(ctx: &mut dyn RenderCtx, rect: Rect, color: Color, scale: f32) {
    if rect.is_empty() {
        return;
    }
    let line = (1.0 * scale).max(1.0);
    let radius = 2.0 * scale;
    ctx.stroke_round_rect(rect, color, line, radius);
    // 顶栏
    ctx.fill_rect(
        Rect::new(rect.x, rect.y + rect.h * 0.32, rect.w, line),
        color,
    );
    // 两个装订耳
    let tab_w = (2.0 * scale).max(1.0);
    let tab_h = rect.h * 0.20;
    let left_x = rect.x + rect.w * 0.28;
    let right_x = rect.x + rect.w * 0.68;
    ctx.fill_rect(
        Rect::new(left_x, rect.y + rect.h * 0.08, tab_w, tab_h),
        color,
    );
    ctx.fill_rect(
        Rect::new(right_x, rect.y + rect.h * 0.08, tab_w, tab_h),
        color,
    );
    // 2×3 个日期点
    let dot = (2.0 * scale).max(1.0);
    for row in 0..2 {
        for column in 0..3 {
            ctx.fill_rect(
                Rect::new(
                    rect.x + rect.w * (0.22 + column as f32 * 0.25),
                    rect.y + rect.h * (0.50 + row as f32 * 0.22),
                    dot,
                    dot,
                ),
                color,
            );
        }
    }
}

fn draw_horizontal_triangle(ctx: &mut dyn RenderCtx, rect: Rect, point_left: bool, color: Color) {
    let size = rect.w.min(rect.h).max(1.0);
    let columns = size.round().max(1.0) as i32;
    for index in 0..columns {
        let t = (index as f32 + 0.5) / columns as f32;
        let height = size * if point_left { t } else { 1.0 - t };
        if height < 1.0 {
            continue;
        }
        ctx.fill_rect(
            Rect::new(
                rect.x + index as f32,
                rect.y + (rect.h - height) * 0.5,
                1.0,
                height,
            ),
            color,
        );
    }
}

#[derive(Clone, Copy)]
struct CalendarLayout {
    pad: f32,
    header_h: f32,
    weekday_h: f32,
    cell_w: f32,
    cell_h: f32,
    grid_top: f32,
}

/// 私有日历浮层。只负责编辑活动日期并把确认值写回共享单元。
struct Calendar {
    id: String,
    label: String,
    active: Date,
    selected: Option<Date>,
    min: Option<Date>,
    max: Option<Date>,
    shared: Rc<Cell<Option<Date>>>,
    open: Rc<Cell<bool>>,
    width: f32,
    rect: Rect,
    scale: f32,
}

impl Calendar {
    fn range_is_valid(&self) -> bool {
        if self.min.is_some_and(|date| !date.is_valid())
            || self.max.is_some_and(|date| !date.is_valid())
        {
            return false;
        }
        match (self.min, self.max) {
            (Some(min), Some(max)) => min <= max,
            _ => true,
        }
    }

    fn within_bounds(&self, date: Date) -> bool {
        date.is_valid()
            && self.range_is_valid()
            && self.min.is_none_or(|min| date >= min)
            && self.max.is_none_or(|max| date <= max)
    }

    fn clamp_to_bounds(&self, date: Date) -> Option<Date> {
        if !self.range_is_valid() {
            return None;
        }
        let mut date = if date.is_valid() {
            date
        } else {
            self.selected
                .or(self.min)
                .or(self.max)
                .unwrap_or(DEFAULT_ACTIVE)
        };
        if let Some(min) = self.min {
            date = date.max(min);
        }
        if let Some(max) = self.max {
            date = date.min(max);
        }
        self.within_bounds(date).then_some(date)
    }

    fn set_active(&mut self, date: Date) -> bool {
        let Some(date) = self.clamp_to_bounds(date) else {
            return false;
        };
        if self.active == date {
            return false;
        }
        self.active = date;
        true
    }

    fn shift_days(&mut self, days: i64) -> bool {
        let Some(target) = self.active.add_days(days) else {
            return false;
        };
        self.set_active(target)
    }

    fn shift_months(&mut self, months: i64) -> bool {
        let Some(target) = self.active.add_months(months) else {
            return false;
        };
        self.set_active(target)
    }

    fn can_shift_months(&self, months: i64) -> bool {
        self.active
            .add_months(months)
            .and_then(|target| self.clamp_to_bounds(target))
            .is_some_and(|target| target != self.active)
    }

    fn jump_week(&mut self, to_end: bool) -> bool {
        let weekday = self.active.weekday_monday0() as i64;
        let delta = if to_end { 6 - weekday } else { -weekday };
        let Some(target) = self.active.add_days(delta) else {
            return false;
        };
        self.set_active(target)
    }

    fn commit(&mut self, date: Date, ctx: &mut EventCtx) -> bool {
        if !self.within_bounds(date) {
            return false;
        }
        self.active = date;
        self.selected = Some(date);
        self.shared.set(Some(date));
        self.open.set(false);
        ctx.request_close_popup(self.id.clone());
        true
    }

    fn close(&mut self, ctx: &mut EventCtx) {
        self.open.set(false);
        ctx.request_close_popup(self.id.clone());
    }

    fn month_title(&self) -> String {
        format!("{}年{:02}月", self.active.year, self.active.month)
    }

    fn semantics_label(&self) -> String {
        if self.label.is_empty() {
            format!("日期选择 {}", self.month_title())
        } else {
            format!("{} {}", self.label, self.month_title())
        }
    }

    fn day_id(&self, date: Date) -> String {
        format!("{}#day-{}", self.id, date.format())
    }

    fn nav_id(&self, months: i64) -> String {
        let suffix = if months < 0 { "prev" } else { "next" };
        format!("{}#nav-{suffix}", self.id)
    }

    fn nav_cell_id(&self, months: i64) -> String {
        let suffix = if months < 0 { "prev" } else { "next" };
        format!("{}#nav-{suffix}-cell", self.id)
    }

    fn grid_start(&self) -> Option<Date> {
        let first = Date::new(self.active.year, self.active.month, 1)?;
        let weekday = first.weekday_monday0() as i64;
        first.add_days(-weekday).or(Some(first))
    }

    fn grid_dates(&self) -> Vec<Option<Date>> {
        let Some(start) = self.grid_start() else {
            return vec![None; GRID_ROWS * GRID_COLS];
        };
        (0..GRID_ROWS * GRID_COLS)
            .map(|index| start.add_days(index as i64))
            .collect()
    }

    fn grid_index(&self, date: Date) -> Option<usize> {
        self.grid_dates()
            .iter()
            .position(|candidate| *candidate == Some(date))
    }

    fn layout(&self) -> Option<CalendarLayout> {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return None;
        }
        let scale = normalized_scale(self.scale);
        let pad = POPUP_PAD * scale;
        let header_h = HEADER_H * scale;
        let weekday_h = WEEKDAY_H * scale;
        let grid_top = self.rect.y + pad + header_h + weekday_h;
        let grid_w = self.rect.w - pad * 2.0;
        let grid_h = self.rect.bottom() - pad - grid_top;
        if grid_w <= 0.0 || grid_h <= 0.0 {
            return None;
        }
        Some(CalendarLayout {
            pad,
            header_h,
            weekday_h,
            cell_w: grid_w / GRID_COLS as f32,
            cell_h: grid_h / GRID_ROWS as f32,
            grid_top,
        })
    }

    fn day_rect(&self, index: usize, layout: CalendarLayout) -> Rect {
        let column = index % GRID_COLS;
        let row = index / GRID_COLS;
        Rect::new(
            self.rect.x + layout.pad + column as f32 * layout.cell_w,
            layout.grid_top + row as f32 * layout.cell_h,
            layout.cell_w,
            layout.cell_h,
        )
    }

    fn nav_rects(&self, layout: CalendarLayout) -> (Rect, Rect) {
        let scale = normalized_scale(self.scale);
        let size = NAV_SIZE * scale;
        let y = self.rect.y + layout.pad + (layout.header_h - size) * 0.5;
        (
            Rect::new(self.rect.x + layout.pad, y, size, size),
            Rect::new(self.rect.right() - layout.pad - size, y, size, size),
        )
    }

    fn date_at(&self, pos: Pos, layout: CalendarLayout) -> Option<Date> {
        let dates = self.grid_dates();
        for (index, date) in dates.into_iter().enumerate() {
            if let Some(date) = date {
                if self.day_rect(index, layout).contains(pos) {
                    return Some(date);
                }
            }
        }
        None
    }
}

impl Widget for Calendar {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role("grid")
    }

    fn focusable(&self) -> bool {
        true
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalized_scale(metrics.scale());
        constraints.constrain(Size::new(
            self.width.max(POPUP_LOGICAL_W * self.scale),
            POPUP_LOGICAL_H * self.scale,
        ))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if ctx.scale().is_finite() && ctx.scale() > 0.0 {
            self.scale = ctx.scale();
        }
        if let UiEvent::Action { name, args } = event {
            if name == "shift_month" {
                let months = args
                    .get("months")
                    .and_then(|value| value.as_f64())
                    .filter(|months| months.is_finite())
                    .map(|months| months.trunc() as i64);
                return match months {
                    Some(months) if months != 0 && self.shift_months(months) => EventResult::Redraw,
                    Some(_) => EventResult::Handled,
                    None => EventResult::Ignored,
                };
            }
            let date = if name == "select_date" {
                args.get("date")
                    .and_then(|value| value.as_str())
                    .and_then(Date::parse)
            } else if name == "select" {
                Some(self.active)
            } else {
                None
            };
            if let Some(date) = date {
                return if self.commit(date, ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                };
            }
        }

        if let UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } = event {
            if matches!(event, UiEvent::KeyRepeat { .. }) && !key.is_repeatable() {
                return EventResult::Handled;
            }
            let changed = match key {
                Key::Escape => {
                    self.close(ctx);
                    return EventResult::Redraw;
                }
                Key::Enter => {
                    return if self.commit(self.active, ctx) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                Key::Left => self.shift_days(-1),
                Key::Right => self.shift_days(1),
                Key::Up => self.shift_days(-7),
                Key::Down => self.shift_days(7),
                Key::PageUp => self.shift_months(-1),
                Key::PageDown => self.shift_months(1),
                Key::Home => self.jump_week(false),
                Key::End => self.jump_week(true),
                _ => return EventResult::Ignored,
            };
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Handled
            };
        }

        let UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            ..
        } = event
        else {
            return EventResult::Ignored;
        };
        let Some(layout) = self.layout() else {
            return EventResult::Ignored;
        };
        let (previous, next) = self.nav_rects(layout);
        if previous.contains(*pos) {
            return if self.shift_months(-1) {
                EventResult::Redraw
            } else {
                EventResult::Handled
            };
        }
        if next.contains(*pos) {
            return if self.shift_months(1) {
                EventResult::Redraw
            } else {
                EventResult::Handled
            };
        }
        if let Some(date) = self.date_at(*pos, layout) {
            return if self.commit(date, ctx) {
                EventResult::Redraw
            } else {
                EventResult::Handled
            };
        }
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let Some(layout) = self.layout() else {
            return;
        };
        let scale = normalized_scale(self.scale);
        let (background, border, text, muted, selected_bg, active_bg, accent) = {
            let theme = ctx.theme();
            (
                theme.style(Role::PANEL, State::Normal).bg,
                theme.style(Role::PANEL, State::Normal).border,
                theme.style(Role::TEXT, State::Normal).fg,
                theme.muted_text_color(),
                theme.style(Role::LIST_ITEM, State::Selected).bg,
                theme.style(Role::LIST_ITEM, State::Focused).bg,
                theme.style(Role::BUTTON, State::Focused).fg,
            )
        };

        ctx.fill_round_rect(self.rect, background, 8.0 * scale);
        ctx.stroke_round_rect(self.rect, border, 1.0 * scale, 8.0 * scale);

        let title = self.month_title();
        let title_style = TextStyle::fg(text).bold();
        let title_width = ctx.measure_text(&title, &title_style).w;
        let title_y =
            self.rect.y + layout.pad + (layout.header_h - ctx.line_height(&title_style)) * 0.5;
        ctx.draw_text(
            Pos::new(self.rect.x + (self.rect.w - title_width) * 0.5, title_y),
            &title,
            &title_style,
        );

        let (previous, next) = self.nav_rects(layout);
        let arrow_box = Rect::new(0.0, 0.0, 8.0 * scale, 10.0 * scale);
        draw_horizontal_triangle(
            ctx,
            Rect::new(
                previous.x + (previous.w - arrow_box.w) * 0.5,
                previous.y + (previous.h - arrow_box.h) * 0.5,
                arrow_box.w,
                arrow_box.h,
            ),
            true,
            muted,
        );
        draw_horizontal_triangle(
            ctx,
            Rect::new(
                next.x + (next.w - arrow_box.w) * 0.5,
                next.y + (next.h - arrow_box.h) * 0.5,
                arrow_box.w,
                arrow_box.h,
            ),
            false,
            muted,
        );

        let weekdays = ["一", "二", "三", "四", "五", "六", "日"];
        let weekday_style = TextStyle::fg(muted);
        let weekday_y = self.rect.y
            + layout.pad
            + layout.header_h
            + (layout.weekday_h - ctx.line_height(&weekday_style)) * 0.5;
        for (column, weekday) in weekdays.iter().enumerate() {
            let width = ctx.measure_text(weekday, &weekday_style).w;
            ctx.draw_text(
                Pos::new(
                    self.rect.x
                        + layout.pad
                        + column as f32 * layout.cell_w
                        + (layout.cell_w - width) * 0.5,
                    weekday_y,
                ),
                weekday,
                &weekday_style,
            );
        }

        let dates = self.grid_dates();
        for (index, maybe_date) in dates.into_iter().enumerate() {
            let Some(date) = maybe_date else {
                continue;
            };
            let cell = self.day_rect(index, layout);
            let disabled = !self.within_bounds(date);
            let is_active = date == self.active;
            let is_selected = self.selected == Some(date);
            let inset = 2.0 * scale;
            let inner = Rect::new(
                cell.x + inset,
                cell.y + inset,
                (cell.w - inset * 2.0).max(0.0),
                (cell.h - inset * 2.0).max(0.0),
            );
            if is_active {
                ctx.fill_round_rect(inner, active_bg, 4.0 * scale);
            } else if is_selected {
                ctx.fill_round_rect(inner, selected_bg, 4.0 * scale);
            }
            if is_active {
                ctx.stroke_round_rect(inner, accent, 1.0 * scale, 4.0 * scale);
            }
            let same_month = date.year == self.active.year && date.month == self.active.month;
            let day_color = if disabled || !same_month {
                muted
            } else if is_active {
                accent
            } else {
                text
            };
            let day_style = TextStyle::fg(day_color);
            let label = date.day.to_string();
            let width = ctx.measure_text(&label, &day_style).w;
            let y = cell.y + (cell.h - ctx.line_height(&day_style)) * 0.5;
            ctx.draw_text(
                Pos::new(cell.x + (cell.w - width) * 0.5, y),
                &label,
                &day_style,
            );
        }
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.semantics_label())
            .value(self.active.format())
            .prop("month", self.month_title())
            .prop("format", "YYYY-MM-DD")
            .action("select");
        if self.layout().is_some() && self.grid_index(self.active).is_some() {
            semantics = semantics.active_descendant(self.day_id(self.active));
        }
        semantics
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        let Some(layout) = self.layout() else {
            return Vec::new();
        };
        let mut children = Vec::with_capacity(2 + GRID_ROWS);

        let (previous_rect, next_rect) = self.nav_rects(layout);
        let mut nav_cells = Vec::with_capacity(2);
        for (months, label, rect) in [
            (-1_i64, "上个月", previous_rect),
            (1_i64, "下个月", next_rect),
        ] {
            let enabled = self.can_shift_months(months);
            let mut button_semantics = Semantics::default().exposed(true).label(label);
            button_semantics = if enabled {
                button_semantics.action("click")
            } else {
                button_semantics.disabled(true)
            };
            nav_cells.push(y901_ui::NodeInfo {
                id: self.nav_cell_id(months),
                role: Role::GRID_CELL,
                rect,
                focused: false,
                semantics: Semantics::default().exposed(true),
                active_descendant: None,
                children: vec![y901_ui::NodeInfo {
                    id: self.nav_id(months),
                    role: Role::BUTTON,
                    rect,
                    focused: false,
                    semantics: button_semantics,
                    active_descendant: None,
                    children: Vec::new(),
                }],
            });
        }
        children.push(y901_ui::NodeInfo {
            id: format!("{}#nav-row", self.id),
            role: Role::ROW,
            rect: previous_rect.union(next_rect),
            focused: false,
            semantics: Semantics::default().exposed(true).prop("header", "true"),
            active_descendant: None,
            children: nav_cells,
        });

        let weekdays = ["一", "二", "三", "四", "五", "六", "日"];
        let mut weekday_children = Vec::with_capacity(GRID_COLS);
        for (column, weekday) in weekdays.iter().enumerate() {
            weekday_children.push(y901_ui::NodeInfo {
                id: format!("{}#weekday-{column}", self.id),
                role: Role::COLUMN_HEADER,
                rect: Rect::new(
                    self.rect.x + layout.pad + column as f32 * layout.cell_w,
                    self.rect.y + layout.pad + layout.header_h,
                    layout.cell_w,
                    layout.weekday_h,
                ),
                focused: false,
                semantics: Semantics::default()
                    .exposed(true)
                    .label((*weekday).to_string())
                    .value((*weekday).to_string()),
                active_descendant: None,
                children: Vec::new(),
            });
        }
        let weekday_rect = Rect::new(
            self.rect.x + layout.pad,
            self.rect.y + layout.pad + layout.header_h,
            layout.cell_w * GRID_COLS as f32,
            layout.weekday_h,
        );
        children.push(y901_ui::NodeInfo {
            id: format!("{}#weekday-row", self.id),
            role: Role::ROW,
            rect: weekday_rect,
            focused: false,
            semantics: Semantics::default()
                .exposed(true)
                .prop("row", "0")
                .prop("header", "true"),
            active_descendant: None,
            children: weekday_children,
        });

        let dates = self.grid_dates();
        for row in 0..GRID_ROWS {
            let mut cells = Vec::with_capacity(GRID_COLS);
            let mut row_rect: Option<Rect> = None;
            for column in 0..GRID_COLS {
                let index = row * GRID_COLS + column;
                let Some(date) = dates.get(index).copied().flatten() else {
                    continue;
                };
                let mut semantics = Semantics::default()
                    .exposed(true)
                    .label(date.format())
                    .value(date.format())
                    .selected(self.selected == Some(date))
                    .disabled(!self.within_bounds(date))
                    .action("select");
                if date == self.active {
                    semantics = semantics.state("highlighted", true);
                }
                let rect = self.day_rect(index, layout);
                row_rect = Some(row_rect.map_or(rect, |union| union.union(rect)));
                cells.push(y901_ui::NodeInfo {
                    id: self.day_id(date),
                    role: Role::GRID_CELL,
                    rect,
                    focused: false,
                    semantics,
                    active_descendant: None,
                    children: Vec::new(),
                });
            }
            if cells.is_empty() {
                continue;
            }
            children.push(y901_ui::NodeInfo {
                id: format!("{}#row-{row}", self.id),
                role: Role::ROW,
                rect: row_rect.unwrap_or(Rect::ZERO),
                focused: false,
                semantics: Semantics::default()
                    .exposed(true)
                    .prop("row", (row + 1).to_string()),
                active_descendant: None,
                children: cells,
            });
        }

        children
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        target
            .starts_with(self.id.as_str())
            .then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let suffix = target.strip_prefix(self.id.as_str())?;
        let (action_name, args) = match suffix {
            "#nav-prev" => ("shift_month", y901_ui::json::Json::obj().set("months", -1)),
            "#nav-next" => ("shift_month", y901_ui::json::Json::obj().set("months", 1)),
            _ => {
                let date = Date::parse(suffix.strip_prefix("#day-")?)?;
                (
                    "select_date",
                    y901_ui::json::Json::obj().set("date", date.format()),
                )
            }
        };
        match event {
            UiEvent::Action { name, .. } if name == "select" || name == "click" => {
                Some(UiEvent::Action {
                    name: action_name.to_string(),
                    args,
                })
            }
            _ => None,
        }
    }
}

impl Drop for Calendar {
    fn drop(&mut self) {
        self.open.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Command, Modifiers, MouseButton};

    #[derive(Clone, Copy)]
    struct Metrics {
        scale: f32,
    }

    impl Metrics {
        fn new(scale: f32) -> Self {
            Self { scale }
        }
    }

    impl TextMetrics for Metrics {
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
    }

    #[derive(Default)]
    struct Recorder {
        fills: Vec<Rect>,
        texts: Vec<String>,
    }

    impl TextMetrics for Recorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for Recorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(rect);
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(text.to_string());
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn date(year: i32, month: u32, day: u32) -> Date {
        Date::new(year, month, day).expect("测试日期本身必须合法")
    }

    fn find_virtual_node<'a>(
        nodes: &'a [y901_ui::NodeInfo],
        id: &str,
    ) -> Option<&'a y901_ui::NodeInfo> {
        for node in nodes {
            if node.id == id {
                return Some(node);
            }
            if let Some(found) = find_virtual_node(&node.children, id) {
                return Some(found);
            }
        }
        None
    }

    fn arrange_picker(picker: &mut DatePicker) {
        let mut cache = LayoutCache::new();
        let size = picker.measure(
            &Metrics::new(1.0),
            Constraints::loose(Size::new(240.0, 80.0)),
            &mut cache,
        );
        picker.arrange(
            Rect::new(0.0, 0.0, size.w, size.h),
            &Metrics::new(1.0),
            &mut cache,
        );
    }

    fn calendar(
        active: Date,
        selected: Option<Date>,
        min: Option<Date>,
        max: Option<Date>,
    ) -> Calendar {
        let mut calendar = Calendar {
            id: "cal".to_string(),
            label: "日期".to_string(),
            active,
            selected,
            min,
            max,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            width: POPUP_LOGICAL_W,
            rect: Rect::ZERO,
            scale: 1.0,
        };
        let mut cache = LayoutCache::new();
        let size = calendar.measure(
            &Metrics::new(1.0),
            Constraints::loose(Size::new(320.0, 320.0)),
            &mut cache,
        );
        calendar.arrange(
            Rect::new(0.0, 0.0, size.w, size.h),
            &Metrics::new(1.0),
            &mut cache,
        );
        calendar
    }

    fn event_ctx(scale: f32) -> EventCtx {
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        ctx.scale = scale;
        ctx
    }

    fn key(key: Key) -> UiEvent {
        UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        }
    }

    fn left_click(pos: Pos) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn center(rect: Rect) -> Pos {
        Pos::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
    }

    fn has_action(semantics: &Semantics, name: &str) -> bool {
        semantics.actions.iter().any(|action| action.name == name)
    }

    #[test]
    fn leap_years_and_month_lengths_are_validated() {
        assert!(Date::new(2024, 2, 29).is_some());
        assert!(Date::new(2000, 2, 29).is_some());
        assert!(Date::new(2023, 2, 29).is_none());
        assert!(Date::new(1900, 2, 29).is_none());
        assert!(Date::new(2024, 4, 31).is_none());
        assert!(Date::new(2024, 6, 31).is_none());
        assert!(Date::new(2024, 0, 1).is_none());
        assert!(Date::new(2024, 13, 1).is_none());
        assert!(Date::new(2024, 1, 0).is_none());
        assert!(Date::new(0, 1, 1).is_none());
        assert!(Date::new(10_000, 12, 31).is_none());
    }

    #[test]
    fn parse_is_strict_and_format_roundtrips() {
        let parsed = Date::parse("2024-02-29").expect("闰日应可解析");
        assert_eq!(parsed, date(2024, 2, 29));
        assert_eq!(parsed.format(), "2024-02-29");
        assert_eq!(parsed.to_string(), "2024-02-29");
        assert_eq!(format!("{parsed}"), "2024-02-29");
        assert_eq!(Date::parse("0001-01-01"), Some(date(1, 1, 1)));
        assert_eq!(Date::parse("9999-12-31"), Some(date(9999, 12, 31)));
        for text in [
            "",
            "2024-2-29",
            "2024-02-9",
            "2024-02-29 ",
            " 2024-02-29",
            "2024-02-29\n",
            "2024-02-30",
            "2023-02-29",
            "2024-13-01",
            "2024-00-01",
            "0000-01-01",
            "+024-01-01",
            "２０２４-０２-２９",
        ] {
            assert_eq!(Date::parse(text), None, "不应接受 {text:?}");
        }
    }

    #[test]
    fn add_days_handles_leap_cross_year_and_range_edges() {
        assert_eq!(date(2024, 2, 28).add_days(1), Some(date(2024, 2, 29)));
        assert_eq!(date(2024, 2, 28).add_days(2), Some(date(2024, 3, 1)));
        assert_eq!(date(2024, 3, 1).add_days(-1), Some(date(2024, 2, 29)));
        assert_eq!(date(2023, 12, 31).add_days(1), Some(date(2024, 1, 1)));
        assert_eq!(date(1, 1, 1).add_days(-1), None);
        assert_eq!(date(9999, 12, 31).add_days(1), None);
    }

    #[test]
    fn add_months_clamps_month_end() {
        assert_eq!(date(2024, 1, 31).add_months(1), Some(date(2024, 2, 29)));
        assert_eq!(date(2023, 1, 31).add_months(1), Some(date(2023, 2, 28)));
        assert_eq!(date(2024, 3, 31).add_months(-1), Some(date(2024, 2, 29)));
        assert_eq!(date(2024, 12, 15).add_months(1), Some(date(2025, 1, 15)));
        assert_eq!(date(2024, 1, 31).add_months(-2), Some(date(2023, 11, 30)));
        assert_eq!(date(9999, 12, 15).add_months(1), None);
    }

    #[test]
    fn set_value_rejects_out_of_range_and_invalid_dates() {
        let mut picker = DatePicker::new("d")
            .min_date(date(2024, 2, 10))
            .max_date(date(2024, 2, 20))
            .value(date(2024, 2, 15));

        assert!(!picker.set_value(Some(date(2024, 2, 9))));
        assert_eq!(picker.current_value(), Some(date(2024, 2, 15)));
        assert_eq!(picker.last_rejected_value(), Some(date(2024, 2, 9)));
        assert!(picker.is_invalid());
        assert_eq!(picker.semantics().invalid, Some(true));

        assert!(picker.set_value(Some(date(2024, 2, 18))));
        assert_eq!(picker.current_value(), Some(date(2024, 2, 18)));
        assert_eq!(picker.last_rejected_value(), None);
        assert!(!picker.is_invalid());

        assert!(!picker.set_value(Some(date(2024, 2, 18))));
        assert_eq!(picker.current_value(), Some(date(2024, 2, 18)));

        let impossible = Date {
            year: 2024,
            month: 2,
            day: 30,
        };
        assert!(!picker.set_value(Some(impossible)));
        assert_eq!(picker.last_rejected_value(), Some(impossible));
        assert!(picker.is_invalid());
    }

    #[test]
    fn required_empty_and_initial_out_of_range_are_observable() {
        let required = DatePicker::new("required").required(true);
        let semantics = required.semantics();
        assert_eq!(semantics.required, Some(true));
        assert_eq!(semantics.invalid, Some(true));
        assert_eq!(semantics.value, "");

        let mut picker = DatePicker::new("initial")
            .min_date(date(2024, 2, 10))
            .max_date(date(2024, 2, 20))
            .value(date(2024, 2, 25));
        assert_eq!(picker.current_value(), Some(date(2024, 2, 25)));
        assert!(picker.is_invalid());
        let semantics = picker.semantics();
        assert_eq!(semantics.invalid, Some(true));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "min_date" && value == "2024-02-10"));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "max_date" && value == "2024-02-20"));

        assert!(picker.set_value(None));
        assert_eq!(picker.current_value(), None);
        assert!(!picker.is_invalid());
    }

    #[test]
    fn measure_scales_field_and_popup_by_dpi() {
        let mut cache = LayoutCache::new();
        let mut picker = DatePicker::new("d");
        let field = picker.measure(
            &Metrics::new(1.5),
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        assert!((field.h - FIELD_H * 1.5).abs() < 0.001);

        let mut popup = Calendar {
            id: "cal".to_string(),
            label: "日期".to_string(),
            active: date(2024, 2, 15),
            selected: None,
            min: None,
            max: None,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            width: POPUP_LOGICAL_W * 1.5,
            rect: Rect::ZERO,
            scale: 1.0,
        };
        let popup_size = popup.measure(
            &Metrics::new(1.5),
            Constraints::loose(Size::new(500.0, 500.0)),
            &mut cache,
        );
        assert!((popup_size.h - POPUP_LOGICAL_H * 1.5).abs() < 0.001);
        assert!((popup_size.w - POPUP_LOGICAL_W * 1.5).abs() < 0.001);
    }

    #[test]
    fn click_action_enter_and_space_open_popup() {
        let events = vec![
            left_click(Pos::new(20.0, 10.0)),
            UiEvent::Action {
                name: "click".to_string(),
                args: y901_ui::json::Json::Null,
            },
            key(Key::Enter),
            key(Key::Char(' ')),
        ];
        for event in events {
            let mut picker = DatePicker::new("d");
            arrange_picker(&mut picker);
            let mut ctx = event_ctx(1.0);
            let result = picker.event(&mut ctx, &event);
            assert_eq!(result, EventResult::Redraw, "打开动作应请求重绘");
            assert!(picker.is_open());
            assert_eq!(ctx.popup_requests.len(), 1, "应提交一个 popup 请求");
            assert!(ctx.popup_requests[0].anchor.w > 0.0);
            assert_eq!(ctx.focus_request.as_deref(), Some("d"));
        }
    }

    #[test]
    fn disabled_picker_vetoes_focus_and_cannot_open() {
        let mut picker = DatePicker::new("d").disabled(true);
        arrange_picker(&mut picker);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut ctx, &left_click(Pos::new(20.0, 10.0))),
            EventResult::Ignored
        );
        assert!(ctx.popup_requests.is_empty());
        assert!(!picker.is_open());
        assert_eq!(
            picker.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(ctx.focus_vetoed);
        let semantics = picker.semantics();
        assert!(semantics.disabled);
        assert_eq!(semantics.expanded, Some(false));
        assert!(
            has_action(&semantics, "select"),
            "禁用只影响行为；语义仍应声明 select 动作"
        );
    }

    #[test]
    fn programmatic_open_and_close_are_flushed_on_tick() {
        let mut picker = DatePicker::new("d");
        arrange_picker(&mut picker);
        assert!(picker.open());
        assert!(picker.is_open());

        let mut ctx = event_ctx(1.0);
        assert_eq!(picker.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert_eq!(ctx.popup_requests.len(), 1);
        assert_eq!(ctx.close_popup_requests.len(), 0);

        assert!(picker.close());
        assert!(!picker.is_open());
        let mut ctx = event_ctx(1.0);
        assert_eq!(picker.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert_eq!(ctx.close_popup_requests, vec!["d-calendar".to_string()]);
    }

    #[test]
    fn expand_and_collapse_actions_follow_popup_lifecycle() {
        let mut picker = DatePicker::new("d");
        arrange_picker(&mut picker);
        assert_eq!(picker.semantics().expanded, Some(false));
        assert_eq!(picker.semantics().has_popup, Some(PopupKind::Grid));
        assert!(picker.semantics().controls.is_empty());

        let mut ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "expand".to_string(),
                    args: y901_ui::json::Json::Null,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("d"));
        assert_eq!(ctx.popup_requests.len(), 1, "expand 应挂载日历");
        assert!(picker.is_open());
        let open = picker.semantics();
        assert_eq!(open.expanded, Some(true));
        assert_eq!(open.has_popup, Some(PopupKind::Grid));
        assert_eq!(open.controls, vec!["d-calendar".to_string()]);

        let mut ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "collapse".to_string(),
                    args: y901_ui::json::Json::Null,
                }
            ),
            EventResult::Redraw
        );
        assert!(!picker.is_open());
        let closed = picker.semantics();
        assert_eq!(closed.expanded, Some(false));
        assert!(closed.controls.is_empty());
        assert!(
            ctx.close_popup_requests.is_empty(),
            "关闭请求由下一次 Tick 统一 flush"
        );

        assert_eq!(picker.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert_eq!(ctx.close_popup_requests, vec!["d-calendar".to_string()]);

        // 已闭合时 collapse 是空操作。
        assert_eq!(
            picker.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "collapse".to_string(),
                    args: y901_ui::json::Json::Null,
                }
            ),
            EventResult::Handled
        );
        assert_eq!(ctx.close_popup_requests.len(), 1);
    }

    #[test]
    fn popup_result_is_absorbed_on_focus_and_notifies_once() {
        let seen = Rc::new(RefCell::new(Vec::<Date>::new()));
        let sink = seen.clone();
        let mut picker = DatePicker::new("d")
            .min_date(date(2024, 2, 1))
            .max_date(date(2024, 2, 29))
            .value(date(2024, 2, 10))
            .change_command(Command::app("date:change", y901_ui::json::Json::Null))
            .on_change(move |value| sink.borrow_mut().push(value));
        arrange_picker(&mut picker);

        picker.shared.set(Some(date(2024, 2, 15)));
        picker.open.set(false);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(picker.current_value(), Some(date(2024, 2, 15)));
        assert!(picker.focused, "吸收回传值不能吞掉焦点事件");
        assert_eq!(*seen.borrow(), vec![date(2024, 2, 15)]);
        assert_eq!(ctx.commands.len(), 1);
        assert!(matches!(
            &ctx.commands[0],
            Command::App { name, args }
                if name == "date:change"
                    && args.get("date").and_then(|value| value.as_str())
                        == Some("2024-02-15")
        ));

        assert_eq!(picker.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert_eq!(*seen.borrow(), vec![date(2024, 2, 15)]);
        assert_eq!(ctx.commands.len(), 1, "同一次回传只能发一次命令");
    }

    #[test]
    fn real_tree_popup_commit_round_trips_selection() {
        use y901_ui::{Flex, UiTree};

        let seen = Rc::new(RefCell::new(Vec::<Date>::new()));
        let sink = seen.clone();
        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(
                DatePicker::new("d")
                    .label("截止日期")
                    .value(date(2024, 2, 15))
                    .change_command(Command::app("date:change", y901_ui::json::Json::Null))
                    .on_change(move |value| sink.borrow_mut().push(value)),
            )),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics::new(1.0));
        assert!(tree.set_focus(Some("d".to_string())).is_ok());

        assert_eq!(
            tree.dispatch(&key(Key::Enter)),
            EventResult::Redraw,
            "Enter 应打开日历"
        );
        assert!(tree.has_popup());
        assert_eq!(tree.focus(), Some("d-calendar"));
        tree.layout(Size::new(400.0, 300.0), &Metrics::new(1.0));

        assert_eq!(
            tree.dispatch(&key(Key::Right)),
            EventResult::Redraw,
            "右方向键应移动日历高亮"
        );
        assert_eq!(
            tree.dispatch(&key(Key::Enter)),
            EventResult::Redraw,
            "Enter 应提交高亮日期"
        );
        assert!(!tree.has_popup(), "提交后框架应收起 popup");
        assert_eq!(tree.focus(), Some("d"), "框架应把焦点还给主控件");

        {
            let picker = tree
                .node_as_mut::<DatePicker>("d")
                .expect("DatePicker 仍应存在");
            assert_eq!(picker.current_value(), Some(date(2024, 2, 16)));
            assert!(picker.focused, "焦点恢复时主控件应更新焦点镜像");
            assert_eq!(picker.semantics().expanded, Some(false));
        }
        assert_eq!(*seen.borrow(), vec![date(2024, 2, 16)]);
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            &commands[0],
            Command::App { name, args }
                if name == "date:change"
                    && args.get("date").and_then(|value| value.as_str())
                        == Some("2024-02-16")
        ));
    }

    #[test]
    fn arrow_keys_move_by_day_and_week_with_boundary_clamping() {
        let mut popup = calendar(
            date(2024, 2, 12),
            None,
            Some(date(2024, 2, 12)),
            Some(date(2024, 2, 19)),
        );
        let mut ctx = event_ctx(1.0);

        assert_eq!(popup.event(&mut ctx, &key(Key::Left)), EventResult::Handled);
        assert_eq!(popup.active, date(2024, 2, 12));
        assert_eq!(popup.event(&mut ctx, &key(Key::Right)), EventResult::Redraw);
        assert_eq!(popup.active, date(2024, 2, 13));
        assert_eq!(popup.event(&mut ctx, &key(Key::Down)), EventResult::Redraw);
        assert_eq!(popup.active, date(2024, 2, 19));
        assert_eq!(popup.event(&mut ctx, &key(Key::Up)), EventResult::Redraw);
        assert_eq!(popup.active, date(2024, 2, 12));
        assert!(popup.within_bounds(popup.active));
    }

    #[test]
    fn page_keys_change_month_and_preserve_day() {
        let mut popup = calendar(date(2024, 1, 15), None, None, None);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &key(Key::PageDown)),
            EventResult::Redraw
        );
        assert_eq!(popup.active, date(2024, 2, 15));
        assert_eq!(popup.month_title(), "2024年02月");
        assert_eq!(
            popup.event(&mut ctx, &key(Key::PageUp)),
            EventResult::Redraw
        );
        assert_eq!(popup.active, date(2024, 1, 15));
        assert_eq!(popup.month_title(), "2024年01月");
    }

    #[test]
    fn home_end_jump_to_week_edges_and_clamp_to_bounds() {
        let mut popup = calendar(
            date(2024, 2, 14),
            None,
            Some(date(2024, 2, 13)),
            Some(date(2024, 2, 17)),
        );
        let mut ctx = event_ctx(1.0);
        assert_eq!(popup.event(&mut ctx, &key(Key::Home)), EventResult::Redraw);
        assert_eq!(popup.active, date(2024, 2, 13));
        assert_eq!(popup.event(&mut ctx, &key(Key::End)), EventResult::Redraw);
        assert_eq!(popup.active, date(2024, 2, 17));
    }

    #[test]
    fn enter_commits_and_escape_closes_without_value() {
        let mut committed = calendar(date(2024, 2, 15), None, None, None);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            committed.event(&mut ctx, &key(Key::Enter)),
            EventResult::Redraw
        );
        assert_eq!(committed.shared.get(), Some(date(2024, 2, 15)));
        assert!(!committed.open.get());
        assert_eq!(ctx.close_popup_requests, vec!["cal".to_string()]);

        let mut escaped = calendar(date(2024, 2, 15), None, None, None);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            escaped.event(&mut ctx, &key(Key::Escape)),
            EventResult::Redraw
        );
        assert_eq!(escaped.shared.get(), None);
        assert!(!escaped.open.get());
        assert_eq!(ctx.close_popup_requests, vec!["cal".to_string()]);
    }

    #[test]
    fn mouse_clicks_dates_and_month_navigation_buttons() {
        let mut popup = calendar(
            date(2024, 2, 10),
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let layout = popup.layout().expect("已布局的弹层应有网格");
        let index = popup
            .grid_index(date(2024, 2, 15))
            .expect("15 日应在六周网格中");
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &left_click(center(popup.day_rect(index, layout)))),
            EventResult::Redraw
        );
        assert_eq!(popup.shared.get(), Some(date(2024, 2, 15)));
        assert!(!popup.open.get());
        assert_eq!(ctx.close_popup_requests, vec!["cal".to_string()]);

        let mut navigated = calendar(date(2024, 2, 10), None, None, None);
        let layout = navigated.layout().expect("已布局的弹层应有网格");
        let (_, next) = navigated.nav_rects(layout);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            navigated.event(&mut ctx, &left_click(center(next))),
            EventResult::Redraw
        );
        assert_eq!(navigated.active, date(2024, 3, 10));
        let (previous, _) = navigated.nav_rects(layout);
        assert_eq!(
            navigated.event(&mut ctx, &left_click(center(previous))),
            EventResult::Redraw
        );
        assert_eq!(navigated.active, date(2024, 2, 10));
        assert_eq!(navigated.shared.get(), None, "换月不等于提交日期");
    }

    #[test]
    fn out_of_range_date_cell_is_disabled_and_unclickable() {
        let mut popup = calendar(
            date(2024, 2, 10),
            None,
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let layout = popup.layout().expect("已布局的弹层应有网格");
        let index = popup.grid_index(date(2024, 2, 21)).expect("21 日应可见");
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &left_click(center(popup.day_rect(index, layout)))),
            EventResult::Handled
        );
        assert_eq!(popup.shared.get(), None);
        assert!(popup.open.get());
        assert!(ctx.close_popup_requests.is_empty());

        let target = popup.day_id(date(2024, 2, 21));
        let children = popup.a11y_virtual_children();
        let cell = find_virtual_node(&children, &target).expect("越界日期仍应作为禁用格暴露");
        assert!(cell.semantics.disabled);
    }

    #[test]
    fn semantics_expose_combobox_and_calendar_grid() {
        let active = date(2024, 2, 15);
        let picker = DatePicker::new("d")
            .label("截止日期")
            .min_date(date(2024, 2, 1))
            .max_date(date(2024, 2, 29))
            .required(true)
            .value(active);
        assert_eq!(picker.role(), Role::COMBOBOX);
        let semantics = picker.semantics();
        assert_eq!(semantics.label, "截止日期");
        assert_eq!(semantics.value, "2024-02-15");
        assert_eq!(semantics.expanded, Some(false));
        assert_eq!(semantics.has_popup, Some(PopupKind::Grid));
        assert!(semantics.controls.is_empty());
        assert_eq!(semantics.required, Some(true));
        assert_eq!(semantics.invalid, Some(false));
        assert!(!semantics.disabled);
        assert!(has_action(&semantics, "select"));

        let popup = calendar(active, Some(active), None, None);
        assert_eq!(popup.role(), Role("grid"));
        let semantics = popup.semantics();
        assert!(semantics.label.contains("2024年02月"));
        let active_id = popup.day_id(active);
        assert_eq!(
            semantics.active_descendant.as_deref(),
            Some(active_id.as_str())
        );

        let children = popup.a11y_virtual_children();
        assert_eq!(
            children.len(),
            2 + GRID_ROWS,
            "月份导航行 + 星期行 + 6 个日期行；月标题由 grid 的 label/value 承载"
        );
        assert!(
            !children.iter().any(|node| node.id == "cal#title"),
            "title 不该破坏 grid -> row -> columnheader/cell 结构"
        );
        let nav_row = find_virtual_node(&children, "cal#nav-row")
            .expect("上/下月按钮必须位于独立的 header row 下");
        assert_eq!(nav_row.role, Role::ROW);
        for (id, label) in [("cal#nav-prev", "上个月"), ("cal#nav-next", "下个月")] {
            let button = find_virtual_node(&children, id).expect("月份导航按钮必须导出");
            assert_eq!(button.role, Role::BUTTON);
            assert_eq!(button.semantics.label, label);
            assert!(has_action(&button.semantics, "click"));
        }
        let weekday_row =
            find_virtual_node(&children, "cal#weekday-row").expect("星期头必须位于独立 row 下");
        assert_eq!(weekday_row.role, Role::ROW);
        assert!(weekday_row
            .semantics
            .props
            .iter()
            .any(|(key, value)| key == "row" && value == "0"));
        assert!(weekday_row
            .children
            .iter()
            .any(|node| node.role == Role::COLUMN_HEADER && node.semantics.label == "一"));
        let cell = find_virtual_node(&children, &active_id).expect("活动日期必须嵌套在日期行中");
        assert_eq!(cell.role, Role::GRID_CELL);
        assert!(
            children.iter().any(|row| {
                row.role == Role::ROW && row.children.iter().any(|child| child.id == active_id)
            }),
            "日期格必须直接隶属于某一行"
        );
        assert_eq!(cell.semantics.value, "2024-02-15");
        assert_eq!(cell.semantics.selected, Some(true));
        assert!(!cell.semantics.disabled);
        assert!(has_action(&cell.semantics, "select"));
        assert_eq!(
            cell.semantics
                .state
                .get("highlighted")
                .and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn virtual_cell_select_maps_to_date_action_and_commits() {
        let mut popup = calendar(date(2024, 2, 15), None, None, None);
        let target = popup.day_id(date(2024, 2, 15));
        let translated = popup
            .a11y_virtual_event(
                &target,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::json::Json::Null,
                },
            )
            .expect("日期格 select 应翻译成 select_date");
        let UiEvent::Action { name, args } = translated else {
            panic!("翻译结果必须是 Action");
        };
        assert_eq!(name, "select_date");
        assert_eq!(
            args.get("date").and_then(|value| value.as_str()),
            Some("2024-02-15")
        );

        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &UiEvent::Action { name, args }),
            EventResult::Redraw
        );
        assert_eq!(popup.shared.get(), Some(date(2024, 2, 15)));
        assert_eq!(ctx.close_popup_requests, vec!["cal".to_string()]);
    }

    #[test]
    fn virtual_month_buttons_shift_without_committing() {
        let mut popup = calendar(
            date(2024, 2, 10),
            Some(date(2024, 2, 10)),
            Some(date(2024, 1, 1)),
            Some(date(2024, 3, 31)),
        );
        let mut ctx = event_ctx(1.0);

        for (target, expected) in [
            ("cal#nav-prev", date(2024, 1, 10)),
            ("cal#nav-next", date(2024, 2, 10)),
        ] {
            assert_eq!(
                popup.a11y_virtual_parent(target).as_deref(),
                Some("cal"),
                "导航虚拟节点必须映射回 Calendar"
            );
            let translated = popup
                .a11y_virtual_event(
                    target,
                    &UiEvent::Action {
                        name: "click".to_string(),
                        args: y901_ui::json::Json::Null,
                    },
                )
                .expect("导航按钮 click 应翻译成换月动作");
            assert_eq!(
                popup.event(&mut ctx, &translated),
                EventResult::Redraw,
                "换月应请求重绘"
            );
            assert_eq!(popup.active, expected);
        }

        assert_eq!(popup.selected, Some(date(2024, 2, 10)));
        assert_eq!(popup.shared.get(), None, "换月不等于提交日期");
        assert!(popup.open.get(), "换月必须保持日历打开");
        assert!(ctx.close_popup_requests.is_empty(), "换月不得请求关闭弹层");
    }

    #[test]
    fn virtual_month_buttons_disable_at_range_edges() {
        let at_min = calendar(
            date(2024, 2, 10),
            None,
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let children = at_min.a11y_virtual_children();
        let previous = find_virtual_node(&children, "cal#nav-prev").expect("上个月按钮必须导出");
        let next = find_virtual_node(&children, "cal#nav-next").expect("下个月按钮必须导出");
        assert!(previous.semantics.disabled);
        assert!(!has_action(&previous.semantics, "click"));
        assert!(!next.semantics.disabled);
        assert!(has_action(&next.semantics, "click"));

        let at_max = calendar(
            date(2024, 2, 20),
            None,
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let children = at_max.a11y_virtual_children();
        let previous = find_virtual_node(&children, "cal#nav-prev").expect("上个月按钮必须导出");
        let next = find_virtual_node(&children, "cal#nav-next").expect("下个月按钮必须导出");
        assert!(!previous.semantics.disabled);
        assert!(has_action(&previous.semantics, "click"));
        assert!(next.semantics.disabled);
        assert!(!has_action(&next.semantics, "click"));
    }

    #[test]
    fn render_uses_theme_and_geometric_icon() {
        let mut picker = DatePicker::new("d").value(date(2024, 2, 15));
        arrange_picker(&mut picker);
        let mut recorder = Recorder::default();
        picker.render(&mut recorder);
        assert!(!recorder.fills.is_empty(), "主字段与几何图标应产生绘制");
        assert_eq!(recorder.texts, vec!["2024-02-15".to_string()]);
        assert!(
            recorder
                .texts
                .iter()
                .all(|text| !text.contains('▾') && !text.contains('📅')),
            "图标不能依赖字体中的特殊符号"
        );
    }

    #[test]
    fn non_positive_rect_render_is_a_noop() {
        let mut cache = LayoutCache::new();
        let mut picker = DatePicker::new("d");
        picker.arrange(
            Rect::new(5.0, 5.0, -10.0, 32.0),
            &Metrics::new(1.0),
            &mut cache,
        );
        let mut recorder = Recorder::default();
        picker.render(&mut recorder);
        assert!(recorder.fills.is_empty());
        assert!(recorder.texts.is_empty());

        let mut popup = Calendar {
            id: "cal".to_string(),
            label: "日期".to_string(),
            active: date(2024, 2, 15),
            selected: None,
            min: None,
            max: None,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            width: POPUP_LOGICAL_W,
            rect: Rect::ZERO,
            scale: 1.0,
        };
        popup.arrange(
            Rect::new(0.0, 0.0, 0.0, -20.0),
            &Metrics::new(1.0),
            &mut cache,
        );
        let mut recorder = Recorder::default();
        popup.render(&mut recorder);
        assert!(recorder.fills.is_empty());
        assert!(recorder.texts.is_empty());
    }

    #[test]
    fn wants_tick_only_while_open_or_synchronizing() {
        let mut picker = DatePicker::new("d");
        arrange_picker(&mut picker);
        assert!(!picker.wants_tick(), "普通静止控件不应请求帧心跳");

        assert!(picker.open());
        assert!(picker.wants_tick(), "pending_open 必须请求 Tick");
        let mut ctx = event_ctx(1.0);
        picker.event(&mut ctx, &UiEvent::Tick);
        assert!(picker.is_open());
        assert!(picker.wants_tick(), "实际打开期间必须请求 Tick");

        assert!(picker.close());
        assert!(picker.wants_tick(), "pending_close 必须请求 Tick 完成收口");
        let mut ctx = event_ctx(1.0);
        picker.event(&mut ctx, &UiEvent::Tick);
        assert!(!picker.is_open());
        assert!(!picker.wants_tick(), "关闭请求吸收后应停止帧心跳");

        picker.shared.set(Some(date(2024, 2, 15)));
        assert!(picker.wants_tick(), "待吸收共享值必须请求 Tick");
    }
}
