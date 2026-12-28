//! 日期选择器：纯 Rust 日期值、约束校验与日历键盘导航。
//!
//! 主控件是 [`Role::COMBOBOX`]，展开后由框架 popup 承载私有的日历网格。
//! popup 与主控件只通过 [`Rc<Cell<Option<Date>>>`] 与打开标志同步；关闭
//! popup 后由框架归还焦点，主控件在 `Focus(true)` / `Tick` / `MouseUp`
//! 时吸收结果。字段按压遵循 `MouseDown -> 捕获 -> 同目标 MouseUp` 生命周期，
//! `MouseLeave` 与 `pointer_capture_lost` 会取消未完成的打开意图。组件不自行
//! 切换焦点，也不假设字符字体里存在箭头或日历符号。

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

use y901_ui::theme::ThemeTokens;
use y901_ui::widget::FlexItem;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Key, PopupKind, Pos, Rect, RenderCtx, Role,
    Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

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

/// 日期选择器的本地化显示文案与无障碍标签。
///
/// 默认值保持既有中文文案（`"2024年02月"`、`"一".."日"`、`"上个月"`/`"下个月"`），
/// 因此未调用 [`DatePicker::text`] 时行为与旧版本一致。这里只提供显式文案覆盖，
/// 不做 locale 自动检测、翻译或日历规则切换。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatePickerText {
    /// 上一月导航按钮的无障碍标签。
    pub previous_month: String,
    /// 下一月导航按钮的无障碍标签。
    pub next_month: String,
    /// 周一至周日的 7 个列标题（索引 0 = 周一，6 = 周日）。
    pub weekdays: [String; 7],
    /// 1 月至 12 月的名称（索引 0 = 一月），供 `{month_name}` 占位符使用。
    pub months: [String; 12],
    /// 日历月份标题模板；支持 `{year}`（四位年份）、`{month}`（两位月份）与
    /// `{month_name}`（`months` 中的名称）。其他文本与未知占位符按字面保留。
    pub month_title_format: String,
    /// 未显式设置 `DatePicker::label` 时，日历无障碍名称使用的前缀。
    /// 空字符串表示只报告月份标题，不添加前缀。
    pub calendar_label: String,
}

impl Default for DatePickerText {
    fn default() -> Self {
        Self {
            previous_month: "上个月".to_string(),
            next_month: "下个月".to_string(),
            weekdays: ["一", "二", "三", "四", "五", "六", "日"].map(|day| day.to_string()),
            months: [
                "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月",
                "12月",
            ]
            .map(|month| month.to_string()),
            month_title_format: "{year}年{month}月".to_string(),
            calendar_label: "日期选择".to_string(),
        }
    }
}

impl DatePickerText {
    fn month_title(&self, year: i32, month: u32) -> String {
        let month_name = month
            .checked_sub(1)
            .and_then(|index| self.months.get(index as usize))
            .map(String::as_str)
            .unwrap_or("");
        self.month_title_format
            .replace("{year}", &format!("{year:04}"))
            .replace("{month_name}", month_name)
            .replace("{month}", &format!("{month:02}"))
    }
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
    /// 最近一次 `Focus(true)` 是否来自 `:focus-visible` 来源。
    ///
    /// 只在键盘/程序化聚焦时为真，用于决定是否绘制主题焦点环；指针聚焦不画。
    focus_visible: bool,
    pressed: bool,
    item: FlexItem,
    scale: f32,
    tokens: ThemeTokens,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// 弹出日历使用的本地化文案。
    text: DatePickerText,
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
            focus_visible: false,
            pressed: false,
            item: FlexItem::default(),
            scale: 1.0,
            tokens: ThemeTokens::DEFAULT,
            typography: None,
            text: DatePickerText::default(),
        }
    }

    /// 设置无障碍名称。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 字段显示值与弹出日历的月份标题、星期行、日期数字都会走 styled 度量/绘制
    /// hook；字段高度与日历网格几何保持不变，文字颜色仍来自控件主题状态。
    /// 与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置弹出日历的本地化显示文案与无障碍标签。
    ///
    /// 未调用时保持默认中文文案。该设置只影响月份标题、星期列标题与导航标签，
    /// 不改变 `Date` 的 ISO `YYYY-MM-DD` 值、日历网格顺序或键盘行为。
    pub fn text(mut self, text: DatePickerText) -> Self {
        self.text = text;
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
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.pressed = false;
            if self.pending_open {
                self.pending_open = false;
                self.open.set(false);
            } else if self.open.get() {
                self.open.set(false);
                self.pending_close = true;
            }
        }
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
        let height = self.tokens.control.height.max(0.0) * normalized_scale(self.scale);
        Rect::new(
            self.rect.x,
            self.rect.y,
            self.rect.w,
            height.min(self.rect.h),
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
            focused: false,
            focus_visible: false,
            pressed: None,
            typography: self.typography.clone(),
            text: self.text.clone(),
        };
        self.open.set(true);
        ctx.request_popup_following(
            Box::new(move || Box::new(calendar)),
            self.id.clone(),
            self.box_rect(),
        );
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
        !self.disabled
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
        self.tokens = metrics.theme_tokens();
        constraints.constrain(Size::new(
            constraints.max.w,
            self.tokens.control.height.max(0.0) * self.scale,
        ))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = normalized_scale(metrics.scale());
        self.tokens = metrics.theme_tokens();
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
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
            let changed = self.focused || self.pressed;
            if self.pressed {
                ctx.release_pointer_capture();
            }
            self.focused = false;
            self.focus_visible = false;
            self.pressed = false;
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }

        if self.disabled {
            if matches!(event, UiEvent::Focus(true)) {
                self.focused = false;
                self.focus_visible = false;
                self.pressed = false;
                ctx.veto_focus();
                return EventResult::Handled;
            }
            return EventResult::Ignored;
        }

        if matches!(event, UiEvent::Focus(true)) {
            self.focused = true;
            self.focus_visible = ctx.is_focus_visible();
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
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.box_rect().contains(*pos) => {
                ctx.request_focus(self.id.clone());
                ctx.set_pointer_capture(self.id.clone());
                self.pressed = true;
                EventResult::Redraw
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.pressed => {
                self.pressed = false;
                ctx.release_pointer_capture();
                if self.box_rect().contains(*pos) {
                    ctx.request_focus(self.id.clone());
                    if self.request_open_now(ctx) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    }
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                if self.pressed {
                    self.pressed = false;
                    ctx.release_pointer_capture();
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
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

    fn pointer_capture_lost(&mut self) {
        self.pressed = false;
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        {
            let metrics: &dyn TextMetrics = &*ctx;
            self.scale = normalized_scale(metrics.scale());
            self.tokens = metrics.theme_tokens();
        }
        let scale = normalized_scale(self.scale);
        let tokens = self.tokens;
        let (background, border, text, muted, error, focused_border) = {
            let theme = ctx.theme();
            let state = if self.disabled {
                State::Disabled
            } else if self.pressed {
                State::Pressed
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
        let radius = tokens.radius.md * scale;
        let border_width = tokens.border.width * scale;
        let border_color = if self.is_invalid() {
            error
        } else if self.focused && !self.disabled {
            focused_border
        } else {
            border
        };
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        ctx.fill_round_rect(field, background, radius);
        ctx.stroke_round_rect(field, border_color, border_width, radius);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, field, radius);
        }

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
        let typography = self.typography.clone();
        let style = match typography.as_ref() {
            Some(typography) => crate::style::typography_text_style(typography, text_color),
            None => TextStyle::fg(text_color),
        };
        let line_height = match typography.as_ref() {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&style),
        };
        let top = field.y + (field.h - line_height) * 0.5;
        let pad = tokens.control.padding_x * scale;
        let icon_size = tokens.control.icon_size * scale;
        let content_left = (field.x + pad).min(field.right());
        let content_right = (field.right() - pad).max(content_left);
        let content_width = content_right - content_left;
        let show_icon = icon_size > 0.0 && content_width >= icon_size;
        let icon_reserve = if show_icon {
            icon_size + tokens.spacing.lg * scale
        } else {
            0.0
        };
        let text_width = (content_width - icon_reserve).max(0.0);
        ctx.push_clip(Rect::new(content_left, field.y, text_width, field.h));
        match typography.as_ref() {
            Some(typography) => {
                ctx.draw_text_styled(Pos::new(content_left, top), &text_value, &style, typography);
            }
            None => {
                ctx.draw_text(Pos::new(content_left, top), &text_value, &style);
            }
        }
        ctx.pop_clip();

        if show_icon {
            let icon = Rect::new(
                content_right - icon_size,
                field.y + (field.h - icon_size) * 0.5,
                icon_size,
                icon_size,
            );
            draw_calendar_icon(ctx, icon, if self.disabled { muted } else { text }, scale);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let actionable = !self.disabled && self.range_is_valid();
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.value_text())
            .expanded(self.open.get())
            .required(self.required)
            .invalid(self.is_invalid())
            .disabled(self.disabled)
            .focused(self.focused)
            .prop("format", "YYYY-MM-DD");
        if actionable {
            semantics = semantics
                .has_popup(PopupKind::Grid)
                .action("click")
                .action("select")
                .action("expand")
                .action("collapse");
        }
        if actionable && self.open.get() {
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
    let radius = ctx.theme().tokens().radius.sm * scale;
    let line = (1.0 * scale).max(1.0);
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
    focused: bool,
    focus_visible: bool,
    pressed: Option<CalendarPress>,
    /// 从 `DatePicker` 继承的 opt-in Typography 样式；`None` 走旧路径。
    typography: Option<TypographyStyle>,
    /// 从 `DatePicker` 继承的本地化文案。
    text: DatePickerText,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CalendarPress {
    PreviousMonth,
    NextMonth,
    Day(Date),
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
        self.text.month_title(self.active.year, self.active.month)
    }

    fn semantics_label(&self) -> String {
        let prefix = if self.label.trim().is_empty() {
            self.text.calendar_label.trim()
        } else {
            self.label.trim()
        };
        let title = self.month_title();
        if prefix.is_empty() {
            title
        } else {
            format!("{prefix} {title}")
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

    fn virtual_target_is_exported(&self, target: &str) -> bool {
        if !self.open.get() || self.layout().is_none() {
            return false;
        }
        let Some(suffix) = target
            .strip_prefix(self.id.as_str())
            .and_then(|suffix| suffix.strip_prefix('#'))
        else {
            return false;
        };
        match suffix {
            "nav-row" | "weekday-row" | "nav-prev" | "nav-next" | "nav-prev-cell"
            | "nav-next-cell" => true,
            _ => {
                if let Some(column) = suffix
                    .strip_prefix("weekday-")
                    .and_then(|value| value.parse::<usize>().ok())
                {
                    return column < GRID_COLS;
                }
                if let Some(row) = suffix
                    .strip_prefix("row-")
                    .and_then(|value| value.parse::<usize>().ok())
                {
                    if row >= GRID_ROWS {
                        return false;
                    }
                    let dates = self.grid_dates();
                    let start = row * GRID_COLS;
                    return dates
                        .get(start..start + GRID_COLS)
                        .is_some_and(|cells| cells.iter().any(Option::is_some));
                }
                if let Some(date) = suffix.strip_prefix("day-").and_then(Date::parse) {
                    return self.grid_index(date).is_some();
                }
                false
            }
        }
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

    fn press_target(&self, pos: Pos, layout: CalendarLayout) -> Option<CalendarPress> {
        let (previous, next) = self.nav_rects(layout);
        if previous.contains(pos) {
            return Some(CalendarPress::PreviousMonth);
        }
        if next.contains(pos) {
            return Some(CalendarPress::NextMonth);
        }
        self.date_at(pos, layout).map(CalendarPress::Day)
    }

    fn press_enabled(&self, target: CalendarPress) -> bool {
        match target {
            CalendarPress::PreviousMonth => self.can_shift_months(-1),
            CalendarPress::NextMonth => self.can_shift_months(1),
            CalendarPress::Day(date) => self.within_bounds(date),
        }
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
        self.open.get()
    }

    fn is_open(&self) -> bool {
        self.open.get()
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
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = normalized_scale(metrics.scale());
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        crate::style::popup_ink_overflow(metrics, self.typography.as_ref())
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if !self.open.get() {
            self.pressed = None;
            self.focused = false;
            self.focus_visible = false;
            return EventResult::Ignored;
        }
        if ctx.scale().is_finite() && ctx.scale() > 0.0 {
            self.scale = ctx.scale();
        }
        if let UiEvent::Focus(focused) = event {
            let visible = *focused && ctx.is_focus_visible();
            if self.focused == *focused && self.focus_visible == visible {
                return EventResult::Ignored;
            }
            self.focused = *focused;
            self.focus_visible = visible;
            if !*focused {
                self.pressed = None;
            }
            return EventResult::Redraw;
        }
        if let UiEvent::Action { name, args } = event {
            if name == "shift_month" {
                let months = args
                    .get("months")
                    .and_then(|value| value.as_f64())
                    .filter(|months| {
                        months.is_finite()
                            && months.fract() == 0.0
                            && (i64::MIN as f64..=i64::MAX as f64).contains(months)
                    })
                    .map(|months| months as i64);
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

        if let UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            ..
        } = event
        {
            let Some(layout) = self.layout() else {
                return EventResult::Ignored;
            };
            let Some(target) = self.press_target(*pos, layout) else {
                return EventResult::Ignored;
            };
            if !self.press_enabled(target) {
                return EventResult::Handled;
            }
            ctx.request_focus(self.id.clone());
            ctx.set_pointer_capture(self.id.clone());
            self.pressed = Some(target);
            return EventResult::Redraw;
        }

        if let UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            ..
        } = event
        {
            let Some(pressed) = self.pressed.take() else {
                return EventResult::Ignored;
            };
            ctx.release_pointer_capture();
            let Some(layout) = self.layout() else {
                return EventResult::Redraw;
            };
            if self.press_target(*pos, layout) != Some(pressed) {
                return EventResult::Redraw;
            }
            return match pressed {
                CalendarPress::PreviousMonth => {
                    if self.shift_months(-1) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    }
                }
                CalendarPress::NextMonth => {
                    if self.shift_months(1) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    }
                }
                CalendarPress::Day(date) => {
                    if self.commit(date, ctx) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    }
                }
            };
        }

        if matches!(event, UiEvent::MouseLeave) && self.pressed.take().is_some() {
            ctx.release_pointer_capture();
            return EventResult::Redraw;
        }
        EventResult::Ignored
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = None;
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if !self.open.get() || self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let tokens = {
            let metrics: &dyn TextMetrics = &*ctx;
            self.scale = normalized_scale(metrics.scale());
            metrics.theme_tokens()
        };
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

        let panel_radius = tokens.radius.lg * scale;
        let border_width = tokens.border.width * scale;
        let cell_radius = tokens.radius.md * scale;
        let typography = self.typography.clone();
        crate::style::paint_popup_shadow(ctx, self.rect, panel_radius);
        ctx.fill_round_rect(self.rect, background, panel_radius);
        ctx.stroke_round_rect(self.rect, border, border_width, panel_radius);

        let title = self.month_title();
        let title_style = match typography.as_ref() {
            Some(typography) => crate::style::typography_text_style(typography, text),
            None => TextStyle::fg(text).bold(),
        };
        let (title_width, title_line_h) = match typography.as_ref() {
            Some(typography) => (
                ctx.measure_text_styled(&title, typography).w,
                ctx.line_height_styled(typography),
            ),
            None => (
                ctx.measure_text(&title, &title_style).w,
                ctx.line_height(&title_style),
            ),
        };
        let title_y = self.rect.y + layout.pad + (layout.header_h - title_line_h) * 0.5;
        let title_origin = Pos::new(self.rect.x + (self.rect.w - title_width) * 0.5, title_y);
        match typography.as_ref() {
            Some(typography) => {
                ctx.draw_text_styled(title_origin, &title, &title_style, typography);
            }
            None => {
                ctx.draw_text(title_origin, &title, &title_style);
            }
        }

        let (previous, next) = self.nav_rects(layout);
        let arrow_box = Rect::new(0.0, 0.0, 8.0 * scale, 10.0 * scale);
        for (rect, months, point_left) in [(previous, -1_i64, true), (next, 1_i64, false)] {
            let enabled = self.can_shift_months(months);
            if !enabled {
                ctx.push_opacity(tokens.disabled_alpha());
            }
            draw_horizontal_triangle(
                ctx,
                Rect::new(
                    rect.x + (rect.w - arrow_box.w) * 0.5,
                    rect.y + (rect.h - arrow_box.h) * 0.5,
                    arrow_box.w,
                    arrow_box.h,
                ),
                point_left,
                muted,
            );
            if !enabled {
                ctx.pop_opacity();
            }
        }

        let weekdays = &self.text.weekdays;
        let weekday_style = match typography.as_ref() {
            Some(typography) => crate::style::typography_text_style(typography, muted),
            None => TextStyle::fg(muted),
        };
        let weekday_line_h = match typography.as_ref() {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&weekday_style),
        };
        let weekday_y =
            self.rect.y + layout.pad + layout.header_h + (layout.weekday_h - weekday_line_h) * 0.5;
        for (column, weekday) in weekdays.iter().enumerate() {
            let width = match typography.as_ref() {
                Some(typography) => ctx.measure_text_styled(weekday, typography).w,
                None => ctx.measure_text(weekday, &weekday_style).w,
            };
            let origin = Pos::new(
                self.rect.x
                    + layout.pad
                    + column as f32 * layout.cell_w
                    + (layout.cell_w - width) * 0.5,
                weekday_y,
            );
            match typography.as_ref() {
                Some(typography) => {
                    ctx.draw_text_styled(origin, weekday, &weekday_style, typography);
                }
                None => {
                    ctx.draw_text(origin, weekday, &weekday_style);
                }
            }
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
                ctx.fill_round_rect(inner, active_bg, cell_radius);
            } else if is_selected {
                ctx.fill_round_rect(inner, selected_bg, cell_radius);
            }
            if is_active {
                ctx.stroke_round_rect(inner, accent, border_width, cell_radius);
            }
            let same_month = date.year == self.active.year && date.month == self.active.month;
            let day_color = if disabled || !same_month {
                muted
            } else if is_active {
                accent
            } else {
                text
            };
            let day_style = match typography.as_ref() {
                Some(typography) => crate::style::typography_text_style(typography, day_color),
                None => TextStyle::fg(day_color),
            };
            let label = date.day.to_string();
            let (width, line_h) = match typography.as_ref() {
                Some(typography) => (
                    ctx.measure_text_styled(&label, typography).w,
                    ctx.line_height_styled(typography),
                ),
                None => (
                    ctx.measure_text(&label, &day_style).w,
                    ctx.line_height(&day_style),
                ),
            };
            let y = cell.y + (cell.h - line_h) * 0.5;
            let origin = Pos::new(cell.x + (cell.w - width) * 0.5, y);
            match typography.as_ref() {
                Some(typography) => {
                    ctx.draw_text_styled(origin, &label, &day_style, typography);
                }
                None => {
                    ctx.draw_text(origin, &label, &day_style);
                }
            }
            if is_active && self.focused && self.focus_visible {
                crate::style::paint_focus_ring(ctx, inner, cell_radius);
            }
        }
    }

    fn semantics(&self) -> Semantics {
        if !self.open.get() {
            return Semantics::default().exposed(false);
        }
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.semantics_label())
            .value(self.active.format())
            .focused(self.focused)
            .prop("month", self.month_title())
            .prop("format", "YYYY-MM-DD")
            .action("select");
        if self.layout().is_some() && self.grid_index(self.active).is_some() {
            semantics = semantics.active_descendant(self.day_id(self.active));
        }
        semantics
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        if !self.open.get() {
            return Vec::new();
        }
        let Some(layout) = self.layout() else {
            return Vec::new();
        };
        let mut children = Vec::with_capacity(2 + GRID_ROWS);

        let (previous_rect, next_rect) = self.nav_rects(layout);
        let mut nav_cells = Vec::with_capacity(2);
        for (months, label, rect) in [
            (-1_i64, self.text.previous_month.as_str(), previous_rect),
            (1_i64, self.text.next_month.as_str(), next_rect),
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

        let weekdays = &self.text.weekdays;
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
                    .label(weekday.clone())
                    .value(weekday.clone()),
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
                let enabled = self.within_bounds(date);
                let mut semantics = Semantics::default()
                    .exposed(true)
                    .label(date.format())
                    .value(date.format())
                    .selected(self.selected == Some(date))
                    .disabled(!enabled);
                if enabled {
                    semantics = semantics.action("select");
                }
                if date == self.active {
                    semantics = semantics.state("highlighted", true);
                }
                let rect = self.day_rect(index, layout);
                row_rect = Some(row_rect.map_or(rect, |union| union.union(rect)));
                cells.push(y901_ui::NodeInfo {
                    id: self.day_id(date),
                    role: Role::GRID_CELL,
                    rect,
                    focused: self.focused && date == self.active,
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
        self.virtual_target_is_exported(target)
            .then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if !self.virtual_target_is_exported(target) {
            return None;
        }
        let suffix = target.strip_prefix(self.id.as_str())?;
        let (action_name, args) = match suffix {
            "#nav-prev" if self.can_shift_months(-1) => {
                ("shift_month", y901_ui::json::Json::obj().set("months", -1))
            }
            "#nav-next" if self.can_shift_months(1) => {
                ("shift_month", y901_ui::json::Json::obj().set("months", 1))
            }
            _ => {
                let date = Date::parse(suffix.strip_prefix("#day-")?)?;
                if self.grid_index(date).is_none() || !self.within_bounds(date) {
                    return None;
                }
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
    use crate::typography_test_support::{expected_popup_shadow_overflow, GaussianShadowCall};
    use std::cell::RefCell;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{
        BorderTokens, ControlMetrics, FocusRing, RadiusTokens, ShadowTokens, SpacingTokens,
        ThemeTokens, TypographyTokens,
    };
    use y901_ui::Theme;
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

        fn theme_tokens(&self) -> ThemeTokens {
            ThemeTokens::DEFAULT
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
            focused: false,
            focus_visible: false,
            pressed: None,
            typography: None,
            text: DatePickerText::default(),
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

    fn mouse_down(pos: Pos) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_up(pos: Pos) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn click_calendar(popup: &mut Calendar, ctx: &mut EventCtx, pos: Pos) -> EventResult {
        let down = popup.event(ctx, &mouse_down(pos));
        assert!(down.is_handled(), "日期格/导航按下应被处理: {down:?}");
        popup.event(ctx, &mouse_up(pos))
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
        assert!(
            (field.h - 32.0 * 1.5).abs() < 0.001,
            "默认控件高度令牌必须按 DPI 缩放"
        );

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
            focused: false,
            focus_visible: false,
            pressed: None,
            typography: None,
            text: DatePickerText::default(),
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

        let pos = Pos::new(20.0, 10.0);
        let mut picker = DatePicker::new("d");
        arrange_picker(&mut picker);
        let mut press_ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut press_ctx, &mouse_down(pos)),
            EventResult::Redraw
        );
        assert!(!picker.is_open(), "按下阶段不得提前打开弹层");
        assert!(press_ctx.popup_requests.is_empty());
        assert_eq!(press_ctx.focus_request.as_deref(), Some("d"));
        assert_eq!(
            press_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("d".to_string()))
        );

        let mut release_ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut release_ctx, &mouse_up(pos)),
            EventResult::Redraw
        );
        assert!(picker.is_open());
        assert_eq!(release_ctx.popup_requests.len(), 1);
        assert_eq!(release_ctx.focus_request.as_deref(), Some("d"));
        assert_eq!(
            release_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn disabled_picker_vetoes_focus_and_cannot_open() {
        let mut picker = DatePicker::new("d").disabled(true);
        arrange_picker(&mut picker);
        assert!(!picker.focusable(), "禁用字段不得参与焦点遍历");
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut ctx, &mouse_down(Pos::new(20.0, 10.0))),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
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
        assert_eq!(semantics.has_popup, None, "禁用控件不得声明可展开浮层");
        for action in ["click", "select", "expand", "collapse"] {
            assert!(
                !has_action(&semantics, action),
                "禁用控件不得暴露 {action} 动作"
            );
        }
    }

    #[test]
    fn disabling_after_programmatic_open_clears_unmounted_open_intent() {
        let mut picker = DatePicker::new("d");
        assert!(picker.open());
        assert!(picker.is_open());
        assert!(picker.wants_tick());

        let picker = picker.disabled(true);
        assert!(!picker.is_open(), "禁用后不得保留尚未挂载的打开意图");
        assert!(
            !picker.wants_tick(),
            "未挂载的打开意图被清除后不得继续请求 Tick"
        );
        assert_eq!(picker.semantics().expanded, Some(false));
    }

    #[test]
    fn enabled_picker_semantics_declares_click_and_popup_actions() {
        let mut picker = DatePicker::new("d");
        arrange_picker(&mut picker);
        let semantics = picker.semantics();
        for action in ["click", "select", "expand", "collapse"] {
            assert!(
                has_action(&semantics, action),
                "可用日期字段必须声明 {action} 动作"
            );
        }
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
    fn programmatic_close_hides_calendar_virtuals_immediately() {
        use y901_ui::json::Json;
        use y901_ui::{Flex, UiTree};

        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(
                DatePicker::new("d")
                    .label("截止日期")
                    .value(date(2024, 2, 15)),
            )),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics::new(1.0));
        assert!(tree.set_focus(Some("d".to_string())).is_ok());
        assert_eq!(tree.dispatch(&key(Key::Enter)), EventResult::Redraw);
        assert!(tree.has_popup());
        tree.layout(Size::new(400.0, 300.0), &Metrics::new(1.0));

        let day_target = "d-calendar#day-2024-02-15";
        let before = tree.snapshot();
        assert!(before.find("d-calendar").is_some());
        assert!(before.find(day_target).is_some());

        assert!(tree.node_as_mut::<DatePicker>("d").expect("picker").close());
        assert!(
            tree.has_popup(),
            "close 只登记 pending_close，实际摘除要等下一次分发"
        );
        let after = tree.snapshot();
        assert!(
            after.find("d-calendar").is_none(),
            "关闭后的日历不得继续出现在语义树中"
        );
        assert!(after.find(day_target).is_none());
        assert_eq!(tree.a11y_focus_target(day_target), None);

        let action = UiEvent::Action {
            name: "select".to_string(),
            args: Json::Null,
        };
        assert_eq!(tree.dispatch_to(day_target, &action), EventResult::Ignored);
        assert!(!tree.has_popup(), "下一次分发应摘除已关闭的浮层");
        assert_eq!(
            tree.node_as_mut::<DatePicker>("d")
                .expect("picker")
                .current_value(),
            Some(date(2024, 2, 15))
        );
        assert_eq!(tree.focus(), Some("d"));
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
        let day_pos = center(popup.day_rect(index, layout));
        assert_eq!(
            click_calendar(&mut popup, &mut ctx, day_pos),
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
            click_calendar(&mut navigated, &mut ctx, center(next)),
            EventResult::Redraw
        );
        assert_eq!(navigated.active, date(2024, 3, 10));
        let (previous, _) = navigated.nav_rects(layout);
        assert_eq!(
            click_calendar(&mut navigated, &mut ctx, center(previous)),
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
            popup.event(&mut ctx, &mouse_down(center(popup.day_rect(index, layout)))),
            EventResult::Handled
        );
        assert!(ctx.pointer_capture.is_none());
        assert_eq!(popup.pressed, None);
        assert_eq!(
            popup.event(&mut ctx, &mouse_up(center(popup.day_rect(index, layout)))),
            EventResult::Ignored
        );
        assert_eq!(popup.shared.get(), None);
        assert!(popup.open.get());
        assert!(ctx.close_popup_requests.is_empty());

        let target = popup.day_id(date(2024, 2, 21));
        let children = popup.a11y_virtual_children();
        let cell = find_virtual_node(&children, &target).expect("越界日期仍应作为禁用格暴露");
        assert!(cell.semantics.disabled);
        assert!(!has_action(&cell.semantics, "select"));
        assert!(popup
            .a11y_virtual_event(
                &target,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::json::Json::Null,
                },
            )
            .is_none());
    }

    fn english_calendar_text() -> DatePickerText {
        DatePickerText {
            previous_month: "Previous month".to_string(),
            next_month: "Next month".to_string(),
            weekdays: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(|day| day.to_string()),
            months: [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ]
            .map(|month| month.to_string()),
            month_title_format: "{month_name} {year}".to_string(),
            calendar_label: "Date picker".to_string(),
        }
    }

    #[test]
    fn custom_calendar_text_localizes_title_weekdays_and_navigation() {
        let english = english_calendar_text();
        assert_eq!(english.month_title(2024, 2), "February 2024");

        let mut popup = calendar(date(2024, 2, 15), None, None, None);
        popup.text = english.clone();
        popup.label = String::new();
        assert_eq!(popup.month_title(), "February 2024");
        assert_eq!(popup.semantics_label(), "Date picker February 2024");

        let mut recorder = Recorder::default();
        popup.render(&mut recorder);
        assert_eq!(
            recorder.texts.first().map(String::as_str),
            Some("February 2024")
        );
        for weekday in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] {
            assert!(
                recorder.texts.iter().any(|text| text == weekday),
                "missing localized weekday {weekday}"
            );
        }
        assert!(
            !recorder.texts.iter().any(|text| text == "一"),
            "default weekday labels must be replaced"
        );

        let children = popup.a11y_virtual_children();
        let previous = find_virtual_node(&children, "cal#nav-prev").expect("previous nav node");
        let next = find_virtual_node(&children, "cal#nav-next").expect("next nav node");
        assert_eq!(previous.semantics.label, "Previous month");
        assert_eq!(next.semantics.label, "Next month");
        for (column, expected) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
            .iter()
            .enumerate()
        {
            let header = find_virtual_node(&children, &format!("cal#weekday-{column}"))
                .expect("weekday header node");
            assert_eq!(header.semantics.label, *expected);
            assert_eq!(header.semantics.value, *expected);
        }

        let semantics = popup.semantics();
        assert_eq!(semantics.label, "Date picker February 2024");
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "month" && value == "February 2024"));

        popup.text.calendar_label.clear();
        assert_eq!(popup.semantics_label(), "February 2024");
        popup.label = "Explicit".to_string();
        assert_eq!(popup.semantics_label(), "Explicit February 2024");
    }

    #[test]
    fn date_picker_forwards_text_to_mounted_calendar() {
        let english = english_calendar_text();
        let mut picker = DatePicker::new("d").text(english).value(date(2024, 2, 15));
        arrange_picker(&mut picker);
        let mut ctx = event_ctx(1.0);
        assert!(picker.request_open_now(&mut ctx));
        let request = ctx.popup_requests.pop().expect("popup request");
        let mut popup = (request.factory)();
        let mut cache = LayoutCache::new();
        let size = popup.measure(
            &Metrics::new(1.0),
            Constraints::loose(Size::new(320.0, 320.0)),
            &mut cache,
        );
        popup.arrange(
            Rect::new(0.0, 0.0, size.w, size.h),
            &Metrics::new(1.0),
            &mut cache,
        );

        let semantics = popup.semantics();
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "month" && value == "February 2024"));
        let mut recorder = Recorder::default();
        popup.render(&mut recorder);
        assert_eq!(
            recorder.texts.first().map(String::as_str),
            Some("February 2024")
        );
        assert!(recorder.texts.iter().any(|text| text == "Mon"));
        let children = popup.a11y_virtual_children();
        let previous = find_virtual_node(&children, "d-calendar#nav-prev")
            .expect("mounted calendar must localize navigation");
        assert_eq!(previous.semantics.label, "Previous month");
    }

    #[test]
    fn calendar_text_format_defaults_and_unknown_tokens() {
        let default = DatePickerText::default();
        assert_eq!(default.month_title(2024, 2), "2024年02月");
        assert_eq!(default.weekdays[0], "一");
        assert_eq!(default.weekdays[6], "日");
        assert_eq!(default.previous_month, "上个月");
        assert_eq!(default.next_month, "下个月");

        let custom = DatePickerText {
            month_title_format: "{year}/{month} {month_name} {unknown}".to_string(),
            ..DatePickerText::default()
        };
        assert_eq!(custom.month_title(2024, 2), "2024/02 2月 {unknown}");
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
            focused: false,
            focus_visible: false,
            pressed: None,
            typography: None,
            text: DatePickerText::default(),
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

    #[derive(Clone, Copy)]
    struct RecordedFill {
        rect: Rect,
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
        gaussian_shadows: Vec<GaussianShadowCall>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<RecordedText>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
        clips: Vec<Rect>,
    }

    impl TokenRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                gaussian_shadows: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
                clips: Vec::new(),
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
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(RecordedFill {
                rect,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, _color: Color, radius: f32) {
            self.fills.push(RecordedFill {
                rect,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn fill_gaussian_shadow(
            &mut self,
            rect: Rect,
            color: Color,
            radius: f32,
            offset: (f32, f32),
            sigma: f32,
        ) {
            self.gaussian_shadows
                .push((rect, color, radius, offset, sigma));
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

        fn push_clip(&mut self, rect: Rect) {
            self.clip_depth += 1;
            self.clips.push(rect);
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

    #[test]
    fn render_consumes_theme_tokens_for_field_geometry() {
        let mut picker = DatePicker::new("d").value(date(2024, 2, 15));
        arrange_picker(&mut picker);

        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        picker.render(&mut recorder);
        let field = picker.box_rect();

        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == field)
            .expect("字段背景");
        assert_eq!(fill.radius, tokens.radius.md, "字段圆角必须来自令牌");
        let stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == field)
            .expect("字段描边");
        assert_eq!(stroke.width, tokens.border.width);
        assert_eq!(stroke.radius, tokens.radius.md);

        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "2024-02-15")
            .expect("日期文本");
        assert_eq!(
            text.origin.x,
            field.x + tokens.control.padding_x,
            "字段内边距必须来自 ControlMetrics::padding_x"
        );

        let icon = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect != field)
            .expect("几何日历图标描边");
        assert_eq!(icon.rect.w, tokens.control.icon_size);
        assert_eq!(icon.rect.h, tokens.control.icon_size);
        assert_eq!(
            icon.rect.x,
            field.right() - tokens.control.padding_x - tokens.control.icon_size
        );
        assert_eq!(
            icon.rect.y,
            field.y + (field.h - tokens.control.icon_size) * 0.5
        );
        assert_eq!(icon.radius, tokens.radius.sm, "图标圆角必须来自令牌");
        assert!(!recorder.fills.is_empty(), "图标几何仍应产生填充");
        assert_eq!(recorder.clip_depth, 0);
        assert!(!recorder.opacity_mismatch);
        assert!(recorder.opacity_pushes.is_empty(), "启用态不应推入透明度");

        // 默认主题：圆角/边框/控件度量均与默认令牌一致，文本内容不变。
        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        picker.render(&mut default_recorder);
        let field = picker.box_rect();
        let fill = default_recorder
            .fills
            .iter()
            .find(|fill| fill.rect == field)
            .expect("默认字段背景");
        assert_eq!(fill.radius, ThemeTokens::DEFAULT.radius.md);
        let stroke = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == field)
            .expect("默认字段描边");
        assert_eq!(stroke.width, ThemeTokens::DEFAULT.border.width);
        let text = default_recorder
            .texts
            .iter()
            .find(|text| text.text == "2024-02-15")
            .expect("默认日期文本");
        assert_eq!(
            text.origin.x,
            field.x + ThemeTokens::DEFAULT.control.padding_x
        );
        let icon = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect != field)
            .expect("默认图标描边");
        assert_eq!(icon.rect.w, ThemeTokens::DEFAULT.control.icon_size);
        assert_eq!(icon.radius, ThemeTokens::DEFAULT.radius.sm);
    }

    #[test]
    fn measure_and_field_geometry_use_control_height_token() {
        let tokens = custom_tokens();
        let mut picker = DatePicker::new("d").value(date(2024, 2, 15));
        let metrics = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        let mut cache = LayoutCache::new();
        let size = picker.measure(
            &metrics,
            Constraints::loose(Size::new(180.0, 80.0)),
            &mut cache,
        );
        assert_eq!(size.h, tokens.control.height);
        picker.arrange(Rect::new(4.0, 6.0, 180.0, size.h), &metrics, &mut cache);
        assert_eq!(picker.box_rect().h, tokens.control.height);

        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        picker.render(&mut recorder);
        let field = recorder
            .fills
            .iter()
            .find(|fill| fill.rect.x == 4.0)
            .expect("字段背景");
        assert_eq!(field.rect.h, tokens.control.height);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "2024-02-15")
            .expect("日期文本");
        assert_eq!(text.origin.x, 4.0 + tokens.control.padding_x);
    }

    #[test]
    fn disabled_picker_uses_opacity_token_and_focus_ring_follows_tokens() {
        let mut disabled = DatePicker::new("d").value(date(2024, 2, 15)).disabled(true);
        arrange_picker(&mut disabled);
        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        disabled.render(&mut recorder);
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
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));

        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        disabled.render(&mut default_recorder);
        assert_eq!(
            default_recorder.opacity_pushes,
            vec![ThemeTokens::DEFAULT.disabled_opacity]
        );

        let mut picker = DatePicker::new("d").value(date(2024, 2, 15));
        arrange_picker(&mut picker);
        let mut focus_ctx = event_ctx(1.0);
        focus_ctx.focus_visible = true;
        assert_eq!(
            picker.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(picker.focused);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        picker.render(&mut recorder);
        let field = picker.box_rect();
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘聚焦必须绘制主题焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                field.x + tokens.focus_ring.offset,
                field.y + tokens.focus_ring.offset,
                field.w - tokens.focus_ring.offset * 2.0,
                field.h - tokens.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(
            ring.radius,
            (tokens.radius.md - tokens.focus_ring.offset).max(0.0)
        );

        // 指针来源聚焦不得绘制焦点环；原有聚焦态字段描边仍在。
        let mut pointer_ctx = event_ctx(1.0);
        pointer_ctx.focus_visible = false;
        picker.event(&mut pointer_ctx, &UiEvent::Focus(true));
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        picker.render(&mut recorder);
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
        assert!(recorder.strokes.iter().any(|stroke| stroke.rect == field));

        // 默认主题沿用默认焦点环令牌。
        let mut focus_ctx = event_ctx(1.0);
        focus_ctx.focus_visible = true;
        picker.event(&mut focus_ctx, &UiEvent::Focus(true));
        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        picker.render(&mut default_recorder);
        let field = picker.box_rect();
        let ring = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == ThemeTokens::DEFAULT.focus_ring.color)
            .expect("默认焦点环");
        assert_eq!(ring.width, ThemeTokens::DEFAULT.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                field.x + ThemeTokens::DEFAULT.focus_ring.offset,
                field.y + ThemeTokens::DEFAULT.focus_ring.offset,
                field.w - ThemeTokens::DEFAULT.focus_ring.offset * 2.0,
                field.h - ThemeTokens::DEFAULT.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(
            ring.radius,
            (ThemeTokens::DEFAULT.radius.md - ThemeTokens::DEFAULT.focus_ring.offset).max(0.0)
        );
    }

    #[test]
    fn render_scales_theme_tokens_by_dpi() {
        let mut picker = DatePicker::new("d").value(date(2024, 2, 15));
        let mut cache = LayoutCache::new();
        let metrics = Metrics::new(2.0);
        let size = picker.measure(
            &metrics,
            Constraints::loose(Size::new(480.0, 160.0)),
            &mut cache,
        );
        picker.arrange(Rect::new(0.0, 0.0, size.w, size.h), &metrics, &mut cache);
        let mut focus_ctx = event_ctx(2.0);
        focus_ctx.focus_visible = true;
        picker.event(&mut focus_ctx, &UiEvent::Focus(true));

        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 2.0);
        picker.render(&mut recorder);
        let field = picker.box_rect();
        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == field)
            .expect("字段背景");
        assert_eq!(fill.radius, tokens.radius.md * 2.0);
        let stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == field)
            .expect("字段描边");
        assert_eq!(stroke.width, tokens.border.width * 2.0);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "2024-02-15")
            .expect("日期文本");
        assert_eq!(text.origin.x, field.x + tokens.control.padding_x * 2.0);
        let icon = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect != field && stroke.color != tokens.focus_ring.color)
            .expect("图标描边");
        assert_eq!(icon.rect.w, tokens.control.icon_size * 2.0);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width * 2.0);
        assert_eq!(
            ring.rect,
            Rect::new(
                field.x + tokens.focus_ring.offset * 2.0,
                field.y + tokens.focus_ring.offset * 2.0,
                field.w - tokens.focus_ring.offset * 4.0,
                field.h - tokens.focus_ring.offset * 4.0,
            )
        );
    }

    #[test]
    fn calendar_render_consumes_radius_and_border_tokens() {
        let active = date(2024, 2, 15);
        let mut calendar = calendar(active, Some(date(2024, 2, 20)), None, None);
        let layout = calendar.layout().expect("日历布局");
        let index = calendar.grid_index(active).expect("活动日期下标");
        let cell = calendar.day_rect(index, layout);
        let inner = Rect::new(cell.x + 2.0, cell.y + 2.0, cell.w - 4.0, cell.h - 4.0);
        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        calendar.render(&mut recorder);

        let panel_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == calendar.rect)
            .expect("浮层背景");
        assert_eq!(panel_fill.radius, tokens.radius.lg);
        assert_eq!(
            recorder.gaussian_shadows,
            vec![(
                calendar.rect,
                Color::rgba(0.0, 0.0, 0.0, tokens.shadow.alpha),
                tokens.radius.lg,
                (0.0, tokens.shadow.offset_y),
                tokens.shadow.blur * 0.5,
            )],
            "Calendar 必须按主题投影令牌绘制阴影"
        );
        assert_eq!(
            calendar.ink_overflow(&recorder),
            Some(expected_popup_shadow_overflow(&recorder))
        );
        let panel_stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == calendar.rect)
            .expect("浮层描边");
        assert_eq!(panel_stroke.width, tokens.border.width);
        assert_eq!(panel_stroke.radius, tokens.radius.lg);

        let active_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == inner)
            .expect("活动日期背景");
        assert_eq!(active_fill.radius, tokens.radius.md);
        let active_stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == inner)
            .expect("活动日期描边");
        assert_eq!(active_stroke.width, tokens.border.width);
        assert_eq!(active_stroke.radius, tokens.radius.md);
        assert!(recorder.fills.iter().any(|fill| {
            fill.rect != calendar.rect && fill.rect != inner && fill.radius == tokens.radius.md
        }));
        assert_eq!(recorder.clip_depth, 0);
        assert!(!recorder.opacity_mismatch);

        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        calendar.render(&mut default_recorder);
        let panel_fill = default_recorder
            .fills
            .iter()
            .find(|fill| fill.rect == calendar.rect)
            .expect("默认浮层背景");
        assert_eq!(panel_fill.radius, ThemeTokens::DEFAULT.radius.lg);
        let panel_stroke = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == calendar.rect)
            .expect("默认浮层描边");
        assert_eq!(panel_stroke.width, ThemeTokens::DEFAULT.border.width);
        let active_fill = default_recorder
            .fills
            .iter()
            .find(|fill| fill.rect == inner)
            .expect("默认活动日期背景");
        assert_eq!(active_fill.radius, ThemeTokens::DEFAULT.radius.md);
        let active_stroke = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == inner)
            .expect("默认活动日期描边");
        assert_eq!(active_stroke.width, ThemeTokens::DEFAULT.border.width);
    }

    #[test]
    fn field_pointer_lifecycle_requires_matching_release() {
        let pos = Pos::new(20.0, 10.0);
        let outside = Pos::new(320.0, 320.0);

        // MouseLeave 取消未完成的按压。
        let mut picker = DatePicker::new("d");
        arrange_picker(&mut picker);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut ctx, &mouse_down(pos)),
            EventResult::Redraw
        );
        assert!(picker.pressed);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("d".to_string()))
        );
        assert!(ctx.popup_requests.is_empty());
        let mut leave_ctx = event_ctx(1.0);
        assert_eq!(
            picker.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!picker.pressed);
        assert_eq!(
            leave_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert_eq!(
            picker.event(&mut leave_ctx, &mouse_up(pos)),
            EventResult::Ignored
        );
        assert!(!picker.is_open());
        assert!(leave_ctx.popup_requests.is_empty());

        // pointer_capture_lost 取消未完成的按压。
        let mut lost = DatePicker::new("d");
        arrange_picker(&mut lost);
        let mut ctx = event_ctx(1.0);
        assert_eq!(lost.event(&mut ctx, &mouse_down(pos)), EventResult::Redraw);
        lost.pointer_capture_lost();
        assert!(!lost.pressed);
        let mut release_ctx = event_ctx(1.0);
        assert_eq!(
            lost.event(&mut release_ctx, &mouse_up(pos)),
            EventResult::Ignored
        );
        assert!(release_ctx.popup_requests.is_empty());
        assert!(!lost.is_open());

        // 在字段外释放不触发打开。
        let mut outside_release = DatePicker::new("d");
        arrange_picker(&mut outside_release);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            outside_release.event(&mut ctx, &mouse_down(pos)),
            EventResult::Redraw
        );
        assert_eq!(
            outside_release.event(&mut ctx, &mouse_up(outside)),
            EventResult::Redraw
        );
        assert!(!outside_release.pressed);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(ctx.popup_requests.is_empty());
        assert!(!outside_release.is_open());

        // 没有按下记录的孤立 MouseUp 不得激活控件。
        let mut orphan = DatePicker::new("d");
        arrange_picker(&mut orphan);
        let mut ctx = event_ctx(1.0);
        assert_eq!(orphan.event(&mut ctx, &mouse_up(pos)), EventResult::Ignored);
        assert!(!orphan.is_open());
        assert!(ctx.popup_requests.is_empty());

        // 同目标释放才会打开，并释放捕获。
        let mut opened = DatePicker::new("d");
        arrange_picker(&mut opened);
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            opened.event(&mut ctx, &mouse_down(pos)),
            EventResult::Redraw
        );
        assert_eq!(opened.event(&mut ctx, &mouse_up(pos)), EventResult::Redraw);
        assert!(opened.is_open());
        assert!(!opened.pressed);
        assert_eq!(ctx.popup_requests.len(), 1);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
    }

    #[test]
    fn field_pointer_capture_lost_in_tree_cancels_open() {
        use y901_ui::{Flex, UiTree};

        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(DatePicker::new("d"))),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics::new(1.0));
        let pos = {
            let picker = tree.node_as_mut::<DatePicker>("d").expect("picker");
            center(picker.box_rect())
        };

        assert_eq!(tree.dispatch(&mouse_down(pos)), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("d"));
        assert!(tree.notify_pointer_capture_lost(), "字段应持有指针捕获");
        assert_eq!(tree.dispatch(&mouse_up(pos)), EventResult::Ignored);
        assert!(!tree.has_popup());
        let picker = tree.node_as_mut::<DatePicker>("d").expect("picker");
        assert!(!picker.pressed);
        assert!(!picker.is_open());
    }

    #[test]
    fn calendar_pointer_lifecycle_cancels_on_leave_mismatch_and_capture_loss() {
        let mut popup = calendar(
            date(2024, 2, 10),
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let layout = popup.layout().expect("日历布局");
        let index15 = popup.grid_index(date(2024, 2, 15)).expect("15 日");
        let index16 = popup.grid_index(date(2024, 2, 16)).expect("16 日");
        let day15 = center(popup.day_rect(index15, layout));
        let day16 = center(popup.day_rect(index16, layout));

        // MouseLeave 取消。
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &mouse_down(day15)),
            EventResult::Redraw
        );
        assert_eq!(popup.pressed, Some(CalendarPress::Day(date(2024, 2, 15))));
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("cal".to_string()))
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("cal"));
        assert_eq!(popup.shared.get(), None);
        assert_eq!(
            popup.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(popup.pressed, None);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        let mut orphan_ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut orphan_ctx, &mouse_up(day15)),
            EventResult::Ignored
        );
        assert_eq!(popup.shared.get(), None);

        // 捕获丢失取消。
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &mouse_down(day15)),
            EventResult::Redraw
        );
        popup.pointer_capture_lost();
        assert_eq!(popup.pressed, None);
        let mut orphan_ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut orphan_ctx, &mouse_up(day15)),
            EventResult::Ignored
        );
        assert_eq!(popup.shared.get(), None);

        // 不同目标释放取消。
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &mouse_down(day15)),
            EventResult::Redraw
        );
        assert_eq!(popup.event(&mut ctx, &mouse_up(day16)), EventResult::Redraw);
        assert_eq!(popup.pressed, None);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert_eq!(popup.shared.get(), None);
        assert!(popup.open.get());

        // 同目标释放才提交。
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &mouse_down(day15)),
            EventResult::Redraw
        );
        assert_eq!(popup.event(&mut ctx, &mouse_up(day15)), EventResult::Redraw);
        assert_eq!(popup.shared.get(), Some(date(2024, 2, 15)));
        assert!(!popup.open.get());
        assert_eq!(ctx.close_popup_requests, vec!["cal".to_string()]);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
    }

    #[test]
    fn calendar_disabled_nav_uses_disabled_opacity_and_pointer_guards() {
        let min = date(2024, 1, 1);
        let max = date(2024, 3, 31);
        let mut popup = calendar(min, None, Some(min), Some(max));
        let layout = popup.layout().expect("日历布局");
        let (previous, next) = popup.nav_rects(layout);

        let mut disabled_ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut disabled_ctx, &mouse_down(center(previous))),
            EventResult::Handled
        );
        assert!(disabled_ctx.pointer_capture.is_none());
        assert_eq!(popup.pressed, None);
        assert_eq!(
            popup.event(&mut disabled_ctx, &mouse_up(center(previous))),
            EventResult::Ignored
        );
        assert_eq!(popup.active, min);

        // 按下下个月，但在上个月按钮上释放：取消且不移动。
        let mut mismatch_ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut mismatch_ctx, &mouse_down(center(next))),
            EventResult::Redraw
        );
        assert_eq!(
            popup.event(&mut mismatch_ctx, &mouse_up(center(previous))),
            EventResult::Redraw
        );
        assert_eq!(popup.active, min);
        assert_eq!(popup.pressed, None);

        // 同一导航按钮上按下并释放：切换月份。
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            click_calendar(&mut popup, &mut ctx, center(next)),
            EventResult::Redraw
        );
        assert_eq!(popup.active, date(2024, 2, 1));
        assert_eq!(popup.shared.get(), None);

        // 越界日期格按下被吸收但不产生捕获/提交。
        let mut bounded = calendar(
            date(2024, 2, 10),
            None,
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let layout = bounded.layout().expect("日历布局");
        let out_of_range = bounded.grid_index(date(2024, 2, 21)).expect("21 日应可见");
        let out_pos = center(bounded.day_rect(out_of_range, layout));
        let mut ctx = event_ctx(1.0);
        assert_eq!(
            bounded.event(&mut ctx, &mouse_down(out_pos)),
            EventResult::Handled
        );
        assert!(ctx.pointer_capture.is_none());
        assert_eq!(bounded.pressed, None);
        assert_eq!(
            bounded.event(&mut ctx, &mouse_up(out_pos)),
            EventResult::Ignored
        );
        assert_eq!(bounded.shared.get(), None);
        assert!(bounded.open.get());
    }

    #[test]
    fn calendar_focus_tracks_source_and_paints_focus_ring_on_active_cell() {
        let tokens = custom_tokens();
        let mut popup = calendar(date(2024, 2, 15), None, None, None);
        let inner_for = |calendar: &Calendar| {
            let layout = calendar.layout().expect("日历布局");
            let index = calendar
                .grid_index(calendar.active)
                .expect("活动日期应在网格内");
            let cell = calendar.day_rect(index, layout);
            Rect::new(cell.x + 2.0, cell.y + 2.0, cell.w - 4.0, cell.h - 4.0)
        };

        let mut visible_ctx = event_ctx(1.0);
        visible_ctx.focus_visible = true;
        assert_eq!(
            popup.event(&mut visible_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(popup.focused);
        assert!(popup.focus_visible);
        assert!(popup.semantics().focused);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        popup.render(&mut recorder);
        let inner = inner_for(&popup);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘聚焦应绘制日历焦点环");
        assert_eq!(
            ring.rect,
            Rect::new(
                inner.x + tokens.focus_ring.offset,
                inner.y + tokens.focus_ring.offset,
                inner.w - tokens.focus_ring.offset * 2.0,
                inner.h - tokens.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.radius,
            (tokens.radius.md - tokens.focus_ring.offset).max(0.0)
        );
        assert_eq!(recorder.clip_depth, 0);

        // 指针来源聚焦不画焦点环。
        let mut pointer_ctx = event_ctx(1.0);
        pointer_ctx.focus_visible = false;
        assert_eq!(
            popup.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(popup.focused);
        assert!(!popup.focus_visible);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        popup.render(&mut recorder);
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
        assert!(popup.semantics().focused);

        // 键盘移动活动日期后焦点环跟随新格子。
        let mut visible_ctx = event_ctx(1.0);
        visible_ctx.focus_visible = true;
        assert_eq!(
            popup.event(&mut visible_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(
            popup.event(&mut visible_ctx, &key(Key::Right)),
            EventResult::Redraw
        );
        assert_eq!(popup.active, date(2024, 2, 16));
        let moved_inner = inner_for(&popup);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        popup.render(&mut recorder);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("焦点环应随活动日期迁移");
        assert_eq!(
            ring.rect,
            Rect::new(
                moved_inner.x + tokens.focus_ring.offset,
                moved_inner.y + tokens.focus_ring.offset,
                moved_inner.w - tokens.focus_ring.offset * 2.0,
                moved_inner.h - tokens.focus_ring.offset * 2.0,
            )
        );

        assert_eq!(
            popup.event(&mut visible_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!popup.focused);
        assert!(!popup.focus_visible);
        assert!(!popup.semantics().focused);
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        popup.render(&mut recorder);
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
    }

    #[test]
    fn calendar_disabled_nav_is_dimmed_and_virtual_actions_follow_bounds() {
        let tokens = custom_tokens();
        let min_max = date(2024, 2, 10);
        let mut locked = calendar(min_max, Some(min_max), Some(min_max), Some(min_max));
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        locked.render(&mut recorder);
        assert_eq!(
            recorder.opacity_pushes,
            vec![tokens.disabled_opacity, tokens.disabled_opacity],
            "上下月都禁用时两个箭头都必须变淡"
        );
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert!(recorder
            .fills
            .iter()
            .any(|fill| fill.opacity == tokens.disabled_opacity));

        let mut open_range = calendar(
            date(2024, 2, 10),
            None,
            Some(date(2024, 1, 1)),
            Some(date(2024, 3, 31)),
        );
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        open_range.render(&mut recorder);
        assert!(recorder.opacity_pushes.is_empty());
        assert!(recorder.fills.iter().all(|fill| fill.opacity == 1.0));

        let mut bounded = calendar(
            date(2024, 2, 10),
            None,
            Some(date(2024, 2, 10)),
            Some(date(2024, 2, 20)),
        );
        let children = bounded.a11y_virtual_children();
        let previous = find_virtual_node(&children, "cal#nav-prev").expect("上个月按钮");
        assert!(previous.semantics.disabled);
        assert!(!has_action(&previous.semantics, "click"));
        let next = find_virtual_node(&children, "cal#nav-next").expect("下个月按钮");
        assert!(!next.semantics.disabled);
        assert!(has_action(&next.semantics, "click"));

        let disabled_day = bounded.day_id(date(2024, 2, 21));
        let disabled_cell = find_virtual_node(&children, &disabled_day).expect("越界日期格");
        assert!(disabled_cell.semantics.disabled);
        assert!(!has_action(&disabled_cell.semantics, "select"));
        let enabled_day = bounded.day_id(date(2024, 2, 15));
        let enabled_cell = find_virtual_node(&children, &enabled_day).expect("合法日期格");
        assert!(!enabled_cell.semantics.disabled);
        assert!(has_action(&enabled_cell.semantics, "select"));
        assert_eq!(
            bounded.a11y_virtual_parent("cal#nav-next").as_deref(),
            Some("cal")
        );
        assert_eq!(
            bounded.a11y_virtual_parent("cal#row-0").as_deref(),
            Some("cal")
        );
        assert_eq!(bounded.a11y_virtual_parent("cal#unknown"), None);
        assert_eq!(bounded.a11y_virtual_parent("cal2#nav-next"), None);

        let action = |name: &str| UiEvent::Action {
            name: name.to_string(),
            args: y901_ui::json::Json::Null,
        };
        assert!(bounded
            .a11y_virtual_event(&disabled_day, &action("select"))
            .is_none());
        assert!(bounded
            .a11y_virtual_event("cal#nav-prev", &action("click"))
            .is_none());
        assert!(bounded
            .a11y_virtual_event("cal#day-2024-04-15", &action("select"))
            .is_none());
        assert!(bounded
            .a11y_virtual_event("cal#day-2024-02-30", &action("select"))
            .is_none());
        assert!(bounded
            .a11y_virtual_event("cal#unknown", &action("select"))
            .is_none());
        let translated = bounded
            .a11y_virtual_event(&enabled_day, &action("select"))
            .expect("合法日期格应翻译为 select_date");
        assert!(matches!(
            translated,
            UiEvent::Action { name, args }
                if name == "select_date"
                    && args.get("date").and_then(|value| value.as_str())
                        == Some("2024-02-15")
        ));
        let translated_nav = bounded
            .a11y_virtual_event("cal#nav-next", &action("click"))
            .expect("可用导航应翻译为 shift_month");
        assert!(matches!(
            translated_nav,
            UiEvent::Action { name, args }
                if name == "shift_month"
                    && args.get("months").and_then(|value| value.as_f64()) == Some(1.0)
        ));

        bounded.rect = Rect::ZERO;
        assert_eq!(bounded.a11y_virtual_parent(&enabled_day), None);
        assert!(bounded
            .a11y_virtual_event(&enabled_day, &action("select"))
            .is_none());
    }

    #[test]
    fn closed_calendar_fails_closed_for_events_semantics_and_virtual_nodes() {
        let mut popup = calendar(date(2024, 2, 15), Some(date(2024, 2, 15)), None, None);
        let layout = popup.layout().expect("日历布局");
        let next_day = date(2024, 2, 16);
        let next_rect = popup.day_rect(popup.grid_index(next_day).expect("次日格"), layout);
        popup.pressed = Some(CalendarPress::Day(next_day));
        popup.focused = true;
        popup.focus_visible = true;
        popup.open.set(false);
        assert!(!popup.is_open());
        assert!(!popup.focusable());

        let mut ctx = event_ctx(1.0);
        assert_eq!(
            popup.event(&mut ctx, &mouse_down(center(next_rect))),
            EventResult::Ignored
        );
        assert_eq!(popup.pressed, None);
        assert!(!popup.focused);
        assert!(!popup.focus_visible);
        assert_eq!(
            popup.event(&mut ctx, &key(Key::Enter)),
            EventResult::Ignored
        );
        assert_eq!(popup.shared.get(), None);
        assert_eq!(popup.active, date(2024, 2, 15));
        assert!(ctx.close_popup_requests.is_empty());

        let semantics = popup.semantics();
        assert!(!semantics.exposed_to_ai);
        assert!(!has_action(&semantics, "select"));
        assert!(semantics.active_descendant.is_none());

        assert!(popup.a11y_virtual_children().is_empty());
        assert_eq!(popup.a11y_virtual_parent("cal#nav-next"), None);
        let day_id = popup.day_id(next_day);
        let action = UiEvent::Action {
            name: "select".to_string(),
            args: y901_ui::json::Json::Null,
        };
        assert!(popup.a11y_virtual_event(&day_id, &action).is_none());

        let mut recorder = Recorder::default();
        popup.render(&mut recorder);
        assert!(recorder.fills.is_empty());
        assert!(recorder.texts.is_empty());
    }

    #[test]
    fn calendar_rejects_non_integer_shift_month_actions() {
        let mut popup = calendar(date(2024, 2, 10), None, None, None);
        let shift = |months: y901_ui::json::Json| UiEvent::Action {
            name: "shift_month".to_string(),
            args: y901_ui::json::Json::obj().set("months", months),
        };
        let mut ctx = event_ctx(1.0);
        for invalid in [
            y901_ui::json::Json::Num(1.5),
            y901_ui::json::Json::Num(-0.5),
            y901_ui::json::Json::Num(f64::NAN),
            y901_ui::json::Json::Num(f64::INFINITY),
            y901_ui::json::Json::Num(1.0e30),
            y901_ui::json::Json::Str("1".to_string()),
        ] {
            assert_eq!(popup.event(&mut ctx, &shift(invalid)), EventResult::Ignored);
            assert_eq!(popup.active, date(2024, 2, 10));
        }
        assert_eq!(
            popup.event(&mut ctx, &shift(y901_ui::json::Json::Num(0.0))),
            EventResult::Handled
        );
        assert_eq!(popup.active, date(2024, 2, 10));
        assert_eq!(
            popup.event(&mut ctx, &shift(y901_ui::json::Json::Num(1.0))),
            EventResult::Redraw
        );
        assert_eq!(popup.active, date(2024, 3, 10));
        assert_eq!(popup.shared.get(), None, "换月不等于提交日期");
    }

    #[test]
    fn narrow_field_keeps_content_clip_and_icon_inside_bounds() {
        let tokens = ThemeTokens::DEFAULT;
        let metrics = Metrics::new(1.0);
        let mut cache = LayoutCache::new();
        for width in [1.0_f32, 8.0, 24.0, 30.0, 39.0, 40.0, 56.0, 240.0] {
            let mut picker = DatePicker::new("d").value(date(2024, 2, 15));
            picker.measure(
                &metrics,
                Constraints::loose(Size::new(width, 80.0)),
                &mut cache,
            );
            picker.arrange(
                Rect::new(0.0, 0.0, width, tokens.control.height),
                &metrics,
                &mut cache,
            );
            let field = picker.box_rect();
            let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
            picker.render(&mut recorder);
            assert_eq!(recorder.clip_depth, 0);
            for fill in &recorder.fills {
                assert!(
                    fill.rect.x >= field.x - 0.001 && fill.rect.right() <= field.right() + 0.001,
                    "width={width}: fill {:?} 越出字段 {field:?}",
                    fill.rect
                );
            }
            for stroke in &recorder.strokes {
                assert!(
                    stroke.rect.x >= field.x - 0.001
                        && stroke.rect.right() <= field.right() + 0.001,
                    "width={width}: stroke {:?} 越出字段 {field:?}",
                    stroke.rect
                );
            }
            for clip in &recorder.clips {
                assert!(
                    clip.x >= field.x - 0.001 && clip.right() <= field.right() + 0.001,
                    "width={width}: clip {clip:?} 越出字段 {field:?}"
                );
            }
        }

        // 内容宽度不足以容纳图标时省略图标，避免负坐标或越界。
        let mut narrow = DatePicker::new("d");
        narrow.measure(
            &metrics,
            Constraints::loose(Size::new(30.0, 80.0)),
            &mut cache,
        );
        narrow.arrange(
            Rect::new(0.0, 0.0, 30.0, tokens.control.height),
            &metrics,
            &mut cache,
        );
        let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
        narrow.render(&mut recorder);
        assert_eq!(
            recorder.strokes.len(),
            1,
            "极窄字段应只保留字段描边并省略日历图标"
        );
    }

    #[test]
    fn typography_date_picker_uses_styled_hooks_for_field_and_calendar() {
        use crate::typography_test_support::{
            probe_typography, StyledProbe, STYLED_ADVANCE, STYLED_HEIGHT,
        };

        let typography = probe_typography();
        let mut picker = DatePicker::new("styled.date")
            .value(date(2024, 3, 15))
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = picker.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.w, 200.0);
        assert_eq!(size.h, 32.0);
        assert_eq!(picker.ink_overflow(&probe), Some(6.0));
        picker.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut field_probe = StyledProbe::default();
        picker.render(&mut field_probe);
        assert_eq!(field_probe.legacy_draws.get(), 0);
        {
            let calls = field_probe.styled_calls.borrow();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].text, "2024-03-15");
            assert_eq!(calls[0].typography, typography);
            assert_eq!(calls[0].style.size, Some(18.0));
            assert!(calls[0].style.italic);
            assert!(!calls[0].style.bold);
            assert!((calls[0].origin.x - 12.0).abs() < 1e-4);
            assert!((calls[0].origin.y - (32.0 - STYLED_HEIGHT) * 0.5).abs() < 1e-4);
        }

        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        picker.mount_popup(&mut ctx);
        assert_eq!(ctx.popup_requests.len(), 1);
        let request = ctx.popup_requests.pop().expect("popup request");
        let mut calendar = (request.factory)();
        let calendar_probe = StyledProbe::default();
        let calendar_size = calendar.measure(
            &calendar_probe,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(calendar_size, Size::new(POPUP_LOGICAL_W, POPUP_LOGICAL_H));
        assert_eq!(
            calendar.ink_overflow(&calendar_probe),
            Some(expected_popup_shadow_overflow(&calendar_probe))
        );
        calendar.arrange(
            Rect::new(0.0, 0.0, calendar_size.w, calendar_size.h),
            &calendar_probe,
            &mut cache,
        );
        let mut render_probe = StyledProbe::default();
        calendar.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        assert_eq!(calls.len(), 1 + 7 + GRID_ROWS * GRID_COLS);
        assert_eq!(calls[0].text, "2024年03月");
        assert_eq!(
            calls[1..8]
                .iter()
                .map(|call| call.text.as_str())
                .collect::<Vec<_>>(),
            vec!["一", "二", "三", "四", "五", "六", "日"]
        );
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        let title_w = calls[0].text.chars().count() as f32 * STYLED_ADVANCE;
        assert!((calls[0].origin.x - (POPUP_LOGICAL_W - title_w) * 0.5).abs() < 1e-4);
        let expected_day_y = POPUP_PAD
            + HEADER_H
            + WEEKDAY_H
            + (calendar_size.h - POPUP_PAD * 2.0 - HEADER_H - WEEKDAY_H) / GRID_ROWS as f32 * 0.5
            - STYLED_HEIGHT * 0.5;
        assert!((calls[8].origin.y - expected_day_y).abs() < 1e-2);
    }

    #[test]
    fn render_only_metrics_changes_reflow_date_field_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::FontGeneration;

        let tokens = ThemeTokens {
            control: ControlMetrics {
                padding_x: 10.0,
                icon_size: 14.0,
                ..ControlMetrics::DEFAULT
            },
            radius: RadiusTokens {
                md: 5.0,
                ..RadiusTokens::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let mut picker = DatePicker::new("reflow.date")
            .value(date(2024, 3, 15))
            .typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        let size = picker.measure(
            &base,
            Constraints::loose(Size::new(220.0, 140.0)),
            &mut cache,
        );
        assert_eq!(size.h, 32.0);
        let arranged = ReflowProbe::new(1.5, FontGeneration::legacy(1), 20.0);
        picker.arrange(Rect::new(10.0, 20.0, 220.0, 140.0), &arranged, &mut cache);
        assert_eq!(
            picker.scale, 1.5,
            "arrange 也必须消费当前 DPI，而不是只沿用 measure 的旧值"
        );

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 48.0).with_tokens(tokens);
        picker.render(&mut scaled);

        assert_eq!(picker.scale, 2.0);
        assert_eq!(picker.tokens, tokens);
        assert!(scaled.clips_balanced());
        assert!(scaled.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(10.0, 20.0, 220.0, 64.0) && (*radius - 10.0).abs() < 1e-4
        }));
        assert_eq!(scaled.draws.len(), 1);
        assert_eq!(scaled.draws[0].text, "2024-03-15");
        assert_eq!(scaled.draws[0].origin, Pos::new(30.0, 28.0));
        assert_eq!(scaled.draws[0].style.size, Some(18.0));
        assert!(scaled.draws[0].typography.is_some());
    }

    #[test]
    fn render_only_metrics_changes_reflow_calendar_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::FontGeneration;

        let active = date(2024, 3, 15);
        let mut calendar = Calendar {
            id: "reflow.calendar".to_string(),
            label: "日期".to_string(),
            active,
            selected: Some(active),
            min: None,
            max: None,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            width: POPUP_LOGICAL_W,
            rect: Rect::ZERO,
            scale: 1.0,
            focused: false,
            focus_visible: false,
            pressed: None,
            typography: Some(probe_typography()),
            text: DatePickerText::default(),
        };
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        calendar.measure(
            &base,
            Constraints::loose(Size::new(560.0, 500.0)),
            &mut cache,
        );
        let arranged = ReflowProbe::new(1.5, FontGeneration::legacy(1), 20.0);
        calendar.arrange(Rect::new(0.0, 0.0, 560.0, 500.0), &arranged, &mut cache);
        assert_eq!(calendar.scale, 1.5);

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 48.0);
        calendar.render(&mut scaled);

        assert_eq!(calendar.scale, 2.0);
        let layout = calendar.layout().expect("calendar layout");
        assert!((layout.pad - 16.0).abs() < 1e-4);
        assert!((layout.header_h - 72.0).abs() < 1e-4);
        assert!((layout.weekday_h - 44.0).abs() < 1e-4);
        assert!((layout.grid_top - 132.0).abs() < 1e-4);
        assert!((layout.cell_w - 528.0 / 7.0).abs() < 1e-4);
        assert!((layout.cell_h - 352.0 / 6.0).abs() < 1e-4);
        assert!(scaled.clips_balanced());
        assert!(scaled.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(0.0, 0.0, 560.0, 500.0) && (*radius - 16.0).abs() < 1e-4
        }));

        let title = scaled
            .draws
            .iter()
            .find(|call| call.text == "2024年03月")
            .expect("month title draw");
        assert_eq!(title.origin, Pos::new(216.0, 28.0));
        assert_eq!(title.style.size, Some(18.0));
        assert!(title.typography.is_some());
        let weekday = scaled
            .draws
            .iter()
            .find(|call| call.text == "一")
            .expect("first weekday draw");
        assert!((weekday.origin.x - 45.714_287).abs() < 1e-3);
        assert!((weekday.origin.y - 86.0).abs() < 1e-4);
    }

    #[test]
    fn legacy_date_picker_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut picker = DatePicker::new("legacy.date").value(date(2024, 3, 15));
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = picker.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.h, 32.0);
        assert_eq!(picker.ink_overflow(&probe), None);
        picker.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut field_probe = StyledProbe::default();
        picker.render(&mut field_probe);
        assert!(field_probe.styled_calls.borrow().is_empty());
        assert_eq!(field_probe.legacy_draws.get(), 1);

        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        picker.mount_popup(&mut ctx);
        let request = ctx.popup_requests.pop().expect("popup request");
        let mut calendar = (request.factory)();
        let calendar_size = calendar.measure(
            &probe,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(
            calendar.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe)),
            "未启用 Typography 的 Calendar 仍必须报告主题投影 halo"
        );
        calendar.arrange(
            Rect::new(0.0, 0.0, calendar_size.w, calendar_size.h),
            &probe,
            &mut cache,
        );
        let mut render_probe = StyledProbe::default();
        calendar.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(
            render_probe.legacy_draws.get(),
            1 + 7 + GRID_ROWS * GRID_COLS
        );
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
    }
}
