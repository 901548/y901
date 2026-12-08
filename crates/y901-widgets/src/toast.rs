//! 非阻塞通知队列：超时、手动关闭、动作入口与实时区域语义。
//!
//! `ToastQueue` 在布局时占满可用区域，卡片从右下角向上堆叠；命中与裁剪
//! 只覆盖当前可见卡片的并集，空白区域不会挡住底层控件。组件不创建定时器：
//! 只有存在带超时的通知时 [`ToastQueue::wants_tick`] 才为真，框架收到
//! [`y901_ui::UiEvent::Tick`] 后再按 `web_time::Instant` 淘汰到期项。
//!
//! 默认交互命令（可用 [`ToastQueue::command`] 替换）：
//! - 关闭：`toast.dismiss`，参数 `{ "toast": "<id>", "action": "dismiss" }`；
//! - 动作：`toast.action`，参数 `{ "toast": "<id>", "action": "<动作 label>" }`。
//!
//! [`Toast::action`] 配置的命令优先于队列级命令，但使用相同参数；命令在
//! 通知被移除之前发出。超时过期只移除通知，不额外发命令。
//!
//! 队列存在可见按钮时可进入 Tab 焦点顺序：默认选中最新的可操作通知的
//! 第一个按钮（关闭优先，其次动作）。焦点在队列上时：
//! - 左右键在当前通知的“关闭 / 动作”按钮间移动；
//! - 上下键在当前可见通知间移动，并尽量保留按钮类型；
//! - Enter / Space 激活当前按钮；
//! - Delete / Escape 关闭当前通知；
//! - Tab / Shift+Tab 不拦截，继续走框架焦点遍历。
//!
//! 测试可通过 [`ToastQueue::expire_at`] 注入时间点，不依赖 sleep。

use std::ops::Range;
use std::time::Duration;

use web_time::Instant;
use y901_ui::{
    wrap, Color, Command, Constraints, Cursor, EventCtx, EventResult, FlexItem, Json, Key,
    LiveRegion, NodeInfo, Pos, Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics,
    TextStyle, UiEvent, Widget,
};

/// 默认自动过期时间。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// 默认队列保留上限。
pub const DEFAULT_MAX_QUEUE: usize = 8;

/// 默认同时可见上限。
pub const DEFAULT_MAX_VISIBLE: usize = 3;

const CARD_W: f32 = 340.0;
const MARGIN: f32 = 16.0;
const GAP: f32 = 8.0;
const PAD: f32 = 12.0;
const CLOSE: f32 = 24.0;
const BAR: f32 = 3.0;

/// 通知类型。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToastKind {
    /// 普通信息。
    #[default]
    Info,
    /// 成功。
    Success,
    /// 警告。
    Warning,
    /// 错误。
    Error,
}

impl ToastKind {
    /// 主题中的类型强调色。
    pub fn accent(self, theme: &y901_ui::Theme) -> Color {
        match self {
            Self::Info => theme.info_color(),
            Self::Success => theme.success_color(),
            Self::Warning => theme.warning_color(),
            Self::Error => theme.error_color(),
        }
    }

    /// 稳定的类型名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }

    /// 实时区域等级：错误/警告立即播报，其余礼貌播报。
    pub fn live(self) -> LiveRegion {
        match self {
            Self::Info | Self::Success => LiveRegion::Polite,
            Self::Warning | Self::Error => LiveRegion::Assertive,
        }
    }
}

/// 通知 id 类型。
pub type ToastId = String;

/// 一条通知上的动作按钮。
#[derive(Clone, Debug, PartialEq)]
pub struct ToastAction {
    label: String,
    command: Option<Command>,
}

impl ToastAction {
    /// 创建带自定义命令的动作。
    pub fn new(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            command: Some(command),
        }
    }

    /// 创建使用默认 `toast.action` 命令的动作。
    pub fn default_command(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            command: None,
        }
    }

    /// 动作按钮文字。
    pub fn label(&self) -> &str {
        &self.label
    }

    /// 自定义命令；`None` 表示使用队列默认命令。
    pub fn command(&self) -> Option<&Command> {
        self.command.as_ref()
    }
}

/// 一条可排队的通知。
pub struct Toast {
    id: ToastId,
    message: String,
    kind: ToastKind,
    timeout: Option<Duration>,
    deadline: Option<Instant>,
    manual_close: bool,
    action: Option<ToastAction>,
}

impl Toast {
    /// 创建通知。默认 5 秒超时，并显示关闭按钮。
    pub fn new(id: impl Into<ToastId>) -> Self {
        Self {
            id: id.into(),
            message: String::new(),
            kind: ToastKind::Info,
            timeout: Some(DEFAULT_TIMEOUT),
            deadline: None,
            manual_close: true,
            action: None,
        }
    }

    /// 创建通知并设置消息。
    pub fn with_message(id: impl Into<ToastId>, message: impl Into<String>) -> Self {
        Self::new(id).message(message)
    }

    /// 设置消息。
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    /// 设置类型。
    pub fn kind(mut self, kind: ToastKind) -> Self {
        self.kind = kind;
        self
    }

    /// 设置自动过期时间；零时长在下一次到期检查时立即过期。
    ///
    /// 若 `Instant::checked_add` 溢出，则退化为不自动过期，绝不 panic。
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// 关闭自动过期。
    pub fn no_timeout(mut self) -> Self {
        self.timeout = None;
        self
    }

    /// 是否显示关闭按钮（默认 `true`）。
    ///
    /// 程序化 [`ToastQueue::dismiss`] 不受此开关限制。
    pub fn manual_close(mut self, enabled: bool) -> Self {
        self.manual_close = enabled;
        self
    }

    /// 添加动作按钮和点击时发出的命令。
    ///
    /// 命令的目标/名称保持不变，参数替换为
    /// `{ "toast": id, "action": label }`。
    pub fn action(mut self, label: impl Into<String>, command: Command) -> Self {
        self.action = Some(ToastAction::new(label, command));
        self
    }

    /// 添加使用默认 `toast.action` 命令的动作按钮。
    pub fn action_default(mut self, label: impl Into<String>) -> Self {
        self.action = Some(ToastAction::default_command(label));
        self
    }

    /// 通知 id。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 消息。
    pub fn text(&self) -> &str {
        &self.message
    }

    /// 通知类型。
    pub fn toast_kind(&self) -> ToastKind {
        self.kind
    }

    /// 配置的超时；`None` 表示不自动过期。
    pub fn timeout_duration(&self) -> Option<Duration> {
        self.timeout
    }

    /// 是否显示手动关闭按钮。
    pub fn manual_close_enabled(&self) -> bool {
        self.manual_close
    }

    /// 动作配置。
    pub fn action_ref(&self) -> Option<&ToastAction> {
        self.action.as_ref()
    }

    fn deadline_from(&self, now: Instant) -> Option<Instant> {
        self.timeout.and_then(|timeout| now.checked_add(timeout))
    }
}

#[derive(Default)]
struct ToastLayout {
    card: Rect,
    action: Option<Rect>,
    dismiss: Option<Rect>,
    lines: Vec<String>,
    line_height: f32,
    text_x: f32,
    text_y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonHit {
    Dismiss,
    Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToastSelection {
    toast: ToastId,
    button: ButtonHit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualPart {
    Alert,
    Dismiss,
    Action,
}

/// 一个带超时、动作与实时区域语义的通知队列。
///
/// 容器在存在可见关闭/动作按钮时可聚焦；通知出现不会抢走键盘焦点。
pub struct ToastQueue {
    id: String,
    items: Vec<Toast>,
    layouts: Vec<ToastLayout>,
    max_queue: usize,
    max_visible: usize,
    default_command: Option<Command>,
    /// `arrange` 分配的完整可用区域；所有卡片定位以此为基准。
    area: Rect,
    /// 当前可见卡片的并集；无可见卡片时为 [`Rect::ZERO`]。
    rect: Rect,
    scale: f32,
    /// 框架焦点是否落在队列上；只由 `Focus(bool)` 更新。
    focused: bool,
    /// 键盘当前选中的虚拟按钮。
    selection: Option<ToastSelection>,
}

impl ToastQueue {
    /// 创建空队列。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            items: Vec::new(),
            layouts: Vec::new(),
            max_queue: DEFAULT_MAX_QUEUE,
            max_visible: DEFAULT_MAX_VISIBLE,
            default_command: None,
            area: Rect::ZERO,
            rect: Rect::ZERO,
            scale: 1.0,
            focused: false,
            selection: None,
        }
    }

    /// 设置队列保留上限；超出时确定性地淘汰最旧项。
    ///
    /// `max_queue == 0` 合法，后续 push 会立即被淘汰且不会 panic。
    pub fn max_queue(mut self, max_queue: usize) -> Self {
        self.max_queue = max_queue;
        self.enforce_queue_limit();
        self
    }

    /// 设置同时可见上限；超出的项仍保留在队列中。
    pub fn max_visible(mut self, max_visible: usize) -> Self {
        self.max_visible = max_visible;
        self.refresh_hit_rect();
        self.ensure_selection();
        self
    }

    /// 设置队列级默认命令，替换 `toast.dismiss` / `toast.action`。
    ///
    /// 命令参数仍包含 `toast` id 与 `action`；通知自身动作配置的命令优先。
    pub fn command(mut self, command: Command) -> Self {
        self.default_command = Some(command);
        self
    }

    /// 当前队列保留上限。
    pub fn queue_limit(&self) -> usize {
        self.max_queue
    }

    /// 当前同时可见上限。
    pub fn visible_limit(&self) -> usize {
        self.max_visible
    }

    /// 推入通知并返回 id；重复 id 替换旧项，超上限淘汰最旧项。
    pub fn push(&mut self, mut toast: Toast) -> ToastId {
        let id = toast.id.clone();
        toast.deadline = toast.deadline_from(Instant::now());
        if let Some(index) = self.items.iter().position(|item| item.id == toast.id) {
            self.remove_index(index);
        }
        self.items.push(toast);
        self.layouts.push(ToastLayout::default());
        self.enforce_queue_limit();
        self.ensure_selection();
        id
    }

    /// 按 id 移除通知；返回是否真的移除。程序化移除不发命令。
    pub fn dismiss(&mut self, id: impl AsRef<str>) -> bool {
        let Some(index) = self.items.iter().position(|item| item.id == id.as_ref()) else {
            return false;
        };
        self.remove_index(index).is_some()
    }

    /// 清空队列。
    pub fn clear(&mut self) {
        self.items.clear();
        self.layouts.clear();
        self.rect = Rect::ZERO;
        self.selection = None;
    }

    /// 保留的通知总数，包含因 `max_visible` 未显示的项。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 队列是否为空。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 当前可见通知切片，按最旧到最新排列；只含最后 `max_visible` 项。
    pub fn visible_toasts(&self) -> &[Toast] {
        let range = self.visible_range();
        &self.items[range]
    }

    /// 当前可见通知数。
    pub fn visible_count(&self) -> usize {
        self.visible_range().len()
    }

    /// 确定性到期检查；测试可传任意时间点，不依赖 sleep。
    pub fn expire_at(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let mut index = 0;
        while index < self.items.len() {
            let expired = self.items[index]
                .deadline
                .is_some_and(|deadline| deadline <= now);
            if expired {
                self.remove_index(index);
                changed = true;
            } else {
                index += 1;
            }
        }
        changed
    }

    fn visible_range(&self) -> Range<usize> {
        let visible = self.max_visible.min(self.items.len());
        self.items.len() - visible..self.items.len()
    }

    fn enforce_queue_limit(&mut self) {
        while self.items.len() > self.max_queue {
            self.remove_index(0);
        }
    }

    fn remove_index(&mut self, index: usize) -> Option<Toast> {
        if index >= self.items.len() {
            return None;
        }
        let removed_selected = self.selection.as_ref().is_some_and(|selection| {
            self.items
                .get(index)
                .is_some_and(|toast| toast.id == selection.toast)
        });
        if index < self.layouts.len() {
            self.layouts.remove(index);
        }
        let removed = self.items.remove(index);
        if removed_selected {
            self.selection = None;
        }
        self.refresh_hit_rect();
        self.ensure_selection();
        Some(removed)
    }

    fn emit_dismiss(&mut self, ctx: &mut EventCtx, index: usize) -> bool {
        let Some(toast) = self.items.get(index) else {
            return false;
        };
        let args = command_args(&toast.id, "dismiss");
        let command = self.default_command.clone();
        if let Some(command) = command {
            ctx.emit_command(crate::command_with_args(&command, args));
        } else {
            ctx.emit_app("toast.dismiss", args);
        }
        self.remove_index(index).is_some()
    }

    fn emit_action(&mut self, ctx: &mut EventCtx, index: usize) -> bool {
        let Some(toast) = self.items.get(index) else {
            return false;
        };
        let Some(action) = toast.action.as_ref() else {
            return false;
        };
        let action_name = if action.label.is_empty() {
            "action"
        } else {
            action.label.as_str()
        };
        let args = command_args(&toast.id, action_name);
        let command = action
            .command
            .clone()
            .or_else(|| self.default_command.clone());
        if let Some(command) = command {
            ctx.emit_command(crate::command_with_args(&command, args));
        } else {
            ctx.emit_app("toast.action", args);
        }
        self.remove_index(index).is_some()
    }

    fn request_dismiss(&mut self, ctx: &mut EventCtx, id: &str) -> bool {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return false;
        };
        self.emit_dismiss(ctx, index)
    }

    fn request_action(&mut self, ctx: &mut EventCtx, id: &str) -> bool {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return false;
        };
        self.emit_action(ctx, index)
    }

    fn hit_button(&self, pos: Pos) -> Option<(usize, ButtonHit)> {
        for index in self.visible_range().rev() {
            let Some(layout) = self.layouts.get(index) else {
                continue;
            };
            if layout.dismiss.is_some_and(|rect| rect.contains(pos)) {
                return Some((index, ButtonHit::Dismiss));
            }
            if layout.action.is_some_and(|rect| rect.contains(pos)) {
                return Some((index, ButtonHit::Action));
            }
        }
        None
    }

    fn visible_cards_rect(&self) -> Rect {
        let mut union = Rect::ZERO;
        for index in self.visible_range() {
            if let Some(layout) = self.layouts.get(index) {
                union = union.union(layout.card);
            }
        }
        union
    }

    fn refresh_hit_rect(&mut self) {
        self.rect = self.visible_cards_rect();
    }

    fn layout_visible(&mut self, metrics: &dyn TextMetrics) {
        self.layouts.clear();
        self.layouts
            .resize_with(self.items.len(), ToastLayout::default);
        self.rect = Rect::ZERO;
        if self.area.is_empty() || self.items.is_empty() {
            self.ensure_selection();
            return;
        }
        self.scale = safe_scale(metrics.scale());
        let margin = MARGIN * self.scale;
        let width = (CARD_W * self.scale).min((self.area.w - margin * 2.0).max(0.0));
        if width <= 0.0 {
            self.ensure_selection();
            return;
        }
        let x = self.area.right() - margin - width;
        let mut bottom = self.area.bottom() - margin;
        for index in self.visible_range().rev() {
            let layout = layout_card(&self.items[index], metrics, self.scale, x, bottom, width);
            if layout.card.is_empty() {
                break;
            }
            self.layouts[index] = layout;
            bottom = self.layouts[index].card.y - GAP * self.scale;
        }
        self.refresh_hit_rect();
        self.ensure_selection();
    }

    fn virtual_parts(&self, target: &str) -> Option<(usize, VirtualPart)> {
        for index in self.visible_range() {
            let alert = format!("{}#toast-{}", self.id, self.items[index].id);
            if target == alert {
                return Some((index, VirtualPart::Alert));
            }
            if target == format!("{alert}#dismiss") {
                return Some((index, VirtualPart::Dismiss));
            }
            if target == format!("{alert}#action") {
                return Some((index, VirtualPart::Action));
            }
        }
        None
    }

    fn button_rect(&self, index: usize, button: ButtonHit) -> Option<Rect> {
        let layout = self.layouts.get(index)?;
        if layout.card.is_empty() {
            return None;
        }
        match button {
            ButtonHit::Dismiss => layout.dismiss,
            ButtonHit::Action => layout.action,
        }
    }

    fn first_visible_button(&self, index: usize) -> Option<ButtonHit> {
        if self.button_rect(index, ButtonHit::Dismiss).is_some() {
            Some(ButtonHit::Dismiss)
        } else if self.button_rect(index, ButtonHit::Action).is_some() {
            Some(ButtonHit::Action)
        } else {
            None
        }
    }

    fn button_in_preferred_order(&self, index: usize, preferred: ButtonHit) -> Option<ButtonHit> {
        if self.button_rect(index, preferred).is_some() {
            Some(preferred)
        } else {
            self.first_visible_button(index)
        }
    }

    fn has_visible_button(&self) -> bool {
        self.visible_range()
            .any(|index| self.first_visible_button(index).is_some())
    }

    fn virtual_button_id(&self, index: usize, button: ButtonHit) -> Option<String> {
        let toast = self.items.get(index)?;
        let suffix = match button {
            ButtonHit::Dismiss => "dismiss",
            ButtonHit::Action => "action",
        };
        Some(format!("{}#toast-{}#{}", self.id, toast.id, suffix))
    }

    fn selected_index(&self) -> Option<usize> {
        let selection = self.selection.as_ref()?;
        let index = self
            .items
            .iter()
            .position(|toast| toast.id == selection.toast)?;
        self.button_rect(index, selection.button)?;
        Some(index)
    }

    fn selected_virtual_button_id(&self) -> Option<String> {
        if !self.focused {
            return None;
        }
        let index = self.selected_index()?;
        let button = self.selection.as_ref()?.button;
        self.virtual_button_id(index, button)
    }

    fn focused_button_rect(&self) -> Option<Rect> {
        if !self.focused {
            return None;
        }
        let index = self.selected_index()?;
        let button = self.selection.as_ref()?.button;
        self.button_rect(index, button)
    }

    fn default_selection(&self) -> Option<ToastSelection> {
        for index in self.visible_range().rev() {
            let Some(button) = self.first_visible_button(index) else {
                continue;
            };
            let Some(toast) = self.items.get(index) else {
                continue;
            };
            return Some(ToastSelection {
                toast: toast.id.clone(),
                button,
            });
        }
        None
    }

    fn ensure_selection(&mut self) {
        if !self.focused {
            return;
        }
        if let Some(selection) = self.selection.clone() {
            if let Some(index) = self
                .items
                .iter()
                .position(|toast| toast.id == selection.toast)
            {
                if self.button_rect(index, selection.button).is_some() {
                    return;
                }
                if let Some(button) = self.first_visible_button(index) {
                    self.selection = Some(ToastSelection {
                        toast: selection.toast,
                        button,
                    });
                    return;
                }
            }
        }
        self.selection = self.default_selection();
    }

    fn move_button(&mut self, forward: bool) -> bool {
        self.ensure_selection();
        let Some(index) = self.selected_index() else {
            return false;
        };
        let Some(selection) = self.selection.as_ref() else {
            return false;
        };
        let has_dismiss = self.button_rect(index, ButtonHit::Dismiss).is_some();
        let has_action = self.button_rect(index, ButtonHit::Action).is_some();
        if !has_dismiss || !has_action {
            return false;
        }
        let next = match (selection.button, forward) {
            (ButtonHit::Dismiss, true) => ButtonHit::Action,
            (ButtonHit::Action, false) => ButtonHit::Dismiss,
            _ => return false,
        };
        let Some(toast) = self.items.get(index) else {
            return false;
        };
        self.selection = Some(ToastSelection {
            toast: toast.id.clone(),
            button: next,
        });
        true
    }

    fn move_toast(&mut self, delta: isize) -> bool {
        self.ensure_selection();
        let Some(index) = self.selected_index() else {
            return false;
        };
        let Some(selection) = self.selection.as_ref() else {
            return false;
        };
        let preferred = selection.button;
        let range = self.visible_range();
        let mut next = index as isize + delta;
        while next >= range.start as isize && next < range.end as isize {
            let next_index = next as usize;
            if let Some(button) = self.button_in_preferred_order(next_index, preferred) {
                let Some(toast) = self.items.get(next_index) else {
                    return false;
                };
                self.selection = Some(ToastSelection {
                    toast: toast.id.clone(),
                    button,
                });
                return true;
            }
            next += delta;
        }
        false
    }

    fn activate_selected(&mut self, ctx: &mut EventCtx) -> EventResult {
        self.ensure_selection();
        let Some(index) = self.selected_index() else {
            return EventResult::Ignored;
        };
        let Some(button) = self.selection.as_ref().map(|selection| selection.button) else {
            return EventResult::Ignored;
        };
        let changed = match button {
            ButtonHit::Dismiss => self.emit_dismiss(ctx, index),
            ButtonHit::Action => self.emit_action(ctx, index),
        };
        if changed {
            self.ensure_selection();
            EventResult::Relayout
        } else {
            EventResult::Ignored
        }
    }

    fn dismiss_selected(&mut self, ctx: &mut EventCtx) -> EventResult {
        self.ensure_selection();
        let Some(index) = self.selected_index() else {
            return EventResult::Ignored;
        };
        if self.emit_dismiss(ctx, index) {
            self.ensure_selection();
            EventResult::Relayout
        } else {
            EventResult::Ignored
        }
    }

    fn handle_key(&mut self, ctx: &mut EventCtx, key: Key) -> EventResult {
        if !self.focused {
            return EventResult::Ignored;
        }
        let moved = match key {
            Key::Left => self.move_button(false),
            Key::Right => self.move_button(true),
            Key::Up => self.move_toast(-1),
            Key::Down => self.move_toast(1),
            Key::Enter | Key::Char(' ') => return self.activate_selected(ctx),
            Key::Delete | Key::Escape => return self.dismiss_selected(ctx),
            _ => return EventResult::Ignored,
        };
        if moved {
            EventResult::Redraw
        } else {
            EventResult::Handled
        }
    }

    fn handle_key_repeat(&mut self, ctx: &mut EventCtx, key: Key) -> EventResult {
        if !self.focused {
            return EventResult::Ignored;
        }
        match key {
            Key::Left | Key::Right | Key::Up | Key::Down => self.handle_key(ctx, key),
            Key::Enter | Key::Char(' ') | Key::Delete | Key::Escape => EventResult::Handled,
            _ => EventResult::Ignored,
        }
    }
}

fn command_args(toast: &str, action: &str) -> Json {
    Json::obj()
        .set("toast", toast.to_string())
        .set("action", action.to_string())
}

fn safe_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn sanitize_rect(rect: Rect) -> Rect {
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return Rect::ZERO;
    }
    Rect::new(rect.x, rect.y, rect.w.max(0.0), rect.h.max(0.0))
}

fn layout_card(
    toast: &Toast,
    metrics: &dyn TextMetrics,
    scale: f32,
    x: f32,
    bottom: f32,
    width: f32,
) -> ToastLayout {
    let pad = PAD * scale;
    let close = CLOSE * scale;
    let bar = BAR * scale;
    let style = TextStyle::default();
    let close_space = if toast.manual_close {
        close + 6.0 * scale
    } else {
        0.0
    };
    let text_w = (width - pad * 2.0 - bar - close_space).max(1.0);
    let lines: Vec<String> = wrap(&toast.message, text_w, |text| {
        metrics.measure_text(text, &style).w
    })
    .into_iter()
    .map(|line| line.text)
    .collect();
    let line_height = {
        let h = metrics.line_height(&style);
        if h.is_finite() && h > 0.0 {
            h
        } else {
            14.0 * scale
        }
    };
    let lines = if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    };
    let text_h = lines.len() as f32 * line_height;
    let button_h = toast
        .action
        .as_ref()
        .map(|_| (line_height + 10.0 * scale).max(24.0 * scale));
    let gap = if button_h.is_some() { 6.0 * scale } else { 0.0 };
    let height = pad * 2.0 + text_h + gap + button_h.unwrap_or(0.0);
    let card = Rect::new(x, bottom - height, width, height);
    let dismiss = toast
        .manual_close
        .then(|| Rect::new(card.right() - pad - close, card.y + pad, close, close));
    let action = toast.action.as_ref().and_then(|action| {
        let h = button_h?;
        let w = (metrics.measure_text(action.label(), &style).w + 20.0 * scale)
            .min((width - pad * 2.0).max(1.0))
            .max(1.0);
        Some(Rect::new(card.x + pad + bar, card.bottom() - pad - h, w, h))
    });
    ToastLayout {
        card,
        action,
        dismiss,
        lines,
        line_height,
        text_x: card.x + pad + bar,
        text_y: card.y + pad,
    }
}

impl Widget for ToastQueue {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn focusable(&self) -> bool {
        self.has_visible_button()
    }

    fn flex(&self) -> FlexItem {
        FlexItem::fill()
    }

    fn wants_tick(&self) -> bool {
        self.items.iter().any(|toast| toast.deadline.is_some())
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        constraints.constrain(constraints.max)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.area = sanitize_rect(rect);
        self.layout_visible(metrics);
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn clip(&self) -> Option<Rect> {
        Some(self.rect)
    }

    fn cursor_at(&self, pos: Pos) -> Cursor {
        if self.hit_button(pos).is_some() {
            Cursor::Pointer
        } else {
            Cursor::Default
        }
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Focus(focused) => {
                let changed = self.focused != *focused;
                self.focused = *focused;
                if *focused {
                    self.ensure_selection();
                } else {
                    self.selection = None;
                }
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Key { key, .. } => self.handle_key(ctx, *key),
            UiEvent::KeyRepeat { key, .. } => self.handle_key_repeat(ctx, *key),
            UiEvent::Tick => {
                if self.expire_at(Instant::now()) {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some((index, hit)) = self.hit_button(*pos) else {
                    return EventResult::Ignored;
                };
                let changed = match hit {
                    ButtonHit::Dismiss => self.emit_dismiss(ctx, index),
                    ButtonHit::Action => self.emit_action(ctx, index),
                };
                if changed {
                    ctx.stop_propagation();
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args } if name == "dismiss" => {
                let Some(id) = args.get("toast").and_then(Json::as_str) else {
                    return EventResult::Ignored;
                };
                if self.request_dismiss(ctx, id) {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args } if name == "action" => {
                let Some(id) = args.get("toast").and_then(Json::as_str) else {
                    return EventResult::Ignored;
                };
                if self.request_action(ctx, id) {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.is_empty() || self.items.is_empty() {
            return;
        }
        let scale = safe_scale(self.scale);
        let radius = 8.0 * scale;
        let text_style = TextStyle::fg(ctx.theme().style(Role::TEXT, State::Normal).fg);
        let muted_style = TextStyle::fg(ctx.theme().muted_text_color());
        let button_bg = ctx.theme().style(Role::BUTTON, State::Normal).bg;
        let button_fg = ctx.theme().style(Role::BUTTON, State::Normal).fg;
        let button_style = TextStyle::fg(button_fg);
        let border = ctx.theme().divider_color();
        let panel_bg = ctx.theme().style(Role::PANEL, State::Hovered).bg;
        let focus_color = ctx.theme().style(Role::TEXT, State::Focused).fg;
        let focused_rect = self.focused_button_rect();

        ctx.push_clip(self.rect);
        for index in self.visible_range() {
            let Some(toast) = self.items.get(index) else {
                continue;
            };
            let Some(layout) = self.layouts.get(index) else {
                continue;
            };
            if layout.card.is_empty() {
                continue;
            }
            let accent = toast.kind.accent(ctx.theme());
            ctx.push_clip(layout.card);
            ctx.fill_round_rect(layout.card, panel_bg, radius);
            ctx.stroke_round_rect(layout.card, border, 1.0, radius);
            ctx.fill_rect(
                Rect::new(layout.card.x, layout.card.y, 3.0 * scale, layout.card.h),
                accent,
            );
            let mut y = layout.text_y;
            for line in &layout.lines {
                ctx.draw_text(Pos::new(layout.text_x, y), line, &text_style);
                y += layout.line_height;
            }
            if let (Some(action), Some(rect)) = (toast.action.as_ref(), layout.action) {
                ctx.fill_round_rect(rect, button_bg, 5.0 * scale);
                let label_w = ctx.measure_text(action.label(), &button_style).w;
                let label_h = ctx.line_height(&button_style);
                ctx.draw_text(
                    Pos::new(
                        rect.x + (rect.w - label_w) * 0.5,
                        rect.y + (rect.h - label_h) * 0.5,
                    ),
                    action.label(),
                    &button_style,
                );
            }
            if let Some(rect) = layout.dismiss {
                let close_w = ctx.measure_text("×", &muted_style).w;
                let close_h = ctx.line_height(&muted_style);
                ctx.draw_text(
                    Pos::new(
                        rect.x + (rect.w - close_w) * 0.5,
                        rect.y + (rect.h - close_h) * 0.5,
                    ),
                    "×",
                    &muted_style,
                );
            }
            if let Some(rect) = focused_rect {
                ctx.stroke_round_rect(rect, focus_color, 2.0 * scale, 5.0 * scale);
            }
            ctx.pop_clip();
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label("通知")
            .state("count", self.len() as u32)
            .state("visible", self.visible_count() as u32);
        if let Some(id) = self.selected_virtual_button_id() {
            semantics = semantics.active_descendant(id);
        }
        semantics
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        let mut out = Vec::new();
        let selected = self.selected_virtual_button_id();
        for index in self.visible_range() {
            let Some(toast) = self.items.get(index) else {
                continue;
            };
            let Some(layout) = self.layouts.get(index) else {
                continue;
            };
            if layout.card.is_empty() {
                continue;
            }
            let alert_id = format!("{}#toast-{}", self.id, toast.id);
            let mut children = Vec::new();
            if let Some(rect) = layout.dismiss {
                let id = format!("{alert_id}#dismiss");
                children.push(virtual_button(
                    id.clone(),
                    "关闭",
                    "dismiss",
                    &toast.id,
                    rect,
                    selected.as_deref() == Some(id.as_str()),
                ));
            }
            if let (Some(action), Some(rect)) = (toast.action.as_ref(), layout.action) {
                let id = format!("{alert_id}#action");
                children.push(virtual_button(
                    id.clone(),
                    action.label(),
                    "action",
                    &toast.id,
                    rect,
                    selected.as_deref() == Some(id.as_str()),
                ));
            }
            out.push(NodeInfo {
                id: alert_id,
                role: Role::ALERT,
                rect: layout.card,
                focused: false,
                semantics: Semantics::default()
                    .exposed(true)
                    .label(toast.message.clone())
                    .prop("kind", toast.kind.as_str())
                    .prop("toast", toast.id.clone())
                    .live(toast.kind.live()),
                active_descendant: None,
                children,
            });
        }
        out
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_parts(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let (index, part) = self.virtual_parts(target)?;
        let id = self.items.get(index)?.id.clone();
        let action = match (part, event) {
            (VirtualPart::Dismiss, UiEvent::Action { name, .. })
                if name == "click" || name == "dismiss" =>
            {
                "dismiss"
            }
            (VirtualPart::Action, UiEvent::Action { name, .. })
                if name == "click" || name == "action" =>
            {
                "action"
            }
            _ => return None,
        };
        Some(UiEvent::Action {
            name: action.to_string(),
            args: Json::obj().set("toast", id),
        })
    }
}

fn virtual_button(
    id: String,
    label: &str,
    action: &str,
    toast: &str,
    rect: Rect,
    focused: bool,
) -> NodeInfo {
    NodeInfo {
        id,
        role: Role::BUTTON,
        rect,
        focused,
        semantics: Semantics::default()
            .exposed(true)
            .label(label)
            .focused(focused)
            .action("click")
            .action(action)
            .prop("toast", toast)
            .prop("action", action),
        active_descendant: None,
        children: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Modifiers, MouseButton, UiTree};

    struct Metrics;

    impl TextMetrics for Metrics {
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

    fn arrange(queue: &mut ToastQueue) {
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(640.0, 480.0));
        queue.measure(&Metrics, constraints, &mut cache);
        queue.arrange(Rect::new(0.0, 0.0, 640.0, 480.0), &Metrics, &mut cache);
    }

    fn layered_tree() -> UiTree {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("hello").no_timeout());
        let root = y901_ui::Stack::new("root")
            .push(Box::new(
                crate::Button::new("underlay", "Under").on_click("underlay.click", Json::obj()),
            ))
            .push(Box::new(queue));
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(640.0, 480.0), &Metrics);
        tree
    }

    fn key_event(key: Key) -> UiEvent {
        UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        }
    }

    fn keyboard_tree(toasts: Vec<Toast>) -> UiTree {
        let input = crate::TextInput::new("input");
        let after = crate::Button::new("after", "After").on_click("after.click", Json::obj());
        let mut queue = ToastQueue::new("toast");
        for toast in toasts {
            queue.push(toast);
        }
        let root = y901_ui::Stack::new("root")
            .push(Box::new(input))
            .push(Box::new(after))
            .push(Box::new(queue));
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(640.0, 480.0), &Metrics);
        assert!(tree.set_focus(Some("input".to_string())).is_ok());
        tree
    }

    fn tab_to_toast(tree: &mut UiTree) {
        assert_eq!(tree.focus(), Some("input"));
        let _ = tree.dispatch(&key_event(Key::Tab));
        assert_eq!(tree.focus(), Some("after"));
        let _ = tree.dispatch(&key_event(Key::Tab));
        assert_eq!(tree.focus(), Some("toast"));
    }

    fn assert_keyboard_selection(queue: &ToastQueue, expected: &str) {
        assert_eq!(
            queue.semantics().active_descendant.as_deref(),
            Some(expected),
            "队列的 active_descendant 应与当前键盘按钮一致"
        );
        let mut focused = Vec::new();
        let mut selected_rect = None;
        for alert in queue.a11y_virtual_children() {
            for button in alert.children {
                assert_eq!(
                    button.focused, button.semantics.focused,
                    "虚拟按钮的 focused 字段与语义必须一致"
                );
                if button.focused {
                    focused.push(button.id.clone());
                    selected_rect = Some(button.rect);
                }
            }
        }
        assert_eq!(focused, vec![expected.to_string()]);
        assert_eq!(queue.focused_button_rect(), selected_rect);
    }

    fn rect_overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    #[derive(Default)]
    struct FocusRecorder {
        fills: Vec<(Rect, Color)>,
    }

    impl TextMetrics for FocusRecorder {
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

    impl RenderCtx for FocusRecorder {
        fn size(&self) -> Size {
            Size::new(640.0, 480.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn click(queue: &mut ToastQueue, pos: Pos) -> (EventResult, EventCtx) {
        let mut ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        let result = queue.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        (result, ctx)
    }

    fn tick(queue: &mut ToastQueue) -> EventResult {
        let mut ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        queue.event(&mut ctx, &UiEvent::Tick)
    }

    fn ids(queue: &ToastQueue) -> Vec<&str> {
        queue.visible_toasts().iter().map(Toast::id).collect()
    }

    fn app_command(command: &Command) -> (&str, &Json) {
        match command {
            Command::App { name, args } => (name.as_str(), args),
            Command::Node { .. } => panic!("expected app command"),
        }
    }

    #[test]
    fn queue_limit_evicts_oldest_fifo() {
        let mut queue = ToastQueue::new("toast").max_queue(2).max_visible(8);
        queue.push(Toast::new("a"));
        queue.push(Toast::new("b"));
        queue.push(Toast::new("c"));
        assert_eq!(queue.len(), 2);
        assert_eq!(ids(&queue), vec!["b", "c"]);
    }

    #[test]
    fn visible_limit_keeps_items_in_the_queue() {
        let mut queue = ToastQueue::new("toast").max_queue(8).max_visible(2);
        queue.push(Toast::new("a").no_timeout());
        queue.push(Toast::new("b").no_timeout());
        queue.push(Toast::new("c").no_timeout());
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.visible_count(), 2);
        assert_eq!(ids(&queue), vec!["b", "c"]);
    }

    #[test]
    fn manual_dismiss_removes_only_matching_id() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").no_timeout());
        queue.push(Toast::new("b").no_timeout());
        assert!(queue.dismiss("a"));
        assert!(!queue.dismiss("a"));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.visible_toasts()[0].id(), "b");
    }

    #[test]
    fn clicking_blank_space_does_not_close() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("hello").no_timeout());
        arrange(&mut queue);
        let (result, ctx) = click(&mut queue, Pos::new(5.0, 5.0));
        assert_eq!(result, EventResult::Ignored);
        assert!(ctx.commands.is_empty());
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn empty_queue_hit_rect_is_zero() {
        let mut queue = ToastQueue::new("toast");
        assert_eq!(queue.rect(), Rect::ZERO);
        assert_eq!(queue.clip(), Some(Rect::ZERO));
        arrange(&mut queue);
        assert_eq!(queue.area, Rect::new(0.0, 0.0, 640.0, 480.0));
        assert_eq!(queue.rect(), Rect::ZERO);
        assert_eq!(queue.clip(), Some(Rect::ZERO));
    }

    #[test]
    fn hit_rect_is_union_of_visible_cards() {
        let mut queue = ToastQueue::new("toast").max_visible(2);
        queue.push(Toast::new("a").message("first").no_timeout());
        queue.push(Toast::new("b").message("second").no_timeout());
        queue.push(Toast::new("c").message("third").no_timeout());
        arrange(&mut queue);

        assert!(queue.layouts[0].card.is_empty());
        let expected = queue.layouts[1].card.union(queue.layouts[2].card);
        assert!(!expected.is_empty());
        assert_eq!(queue.rect(), expected);
        assert_eq!(queue.clip(), Some(expected));
        assert!(queue.rect().w < queue.area.w);
        assert!(queue.rect().h < queue.area.h);
    }

    #[test]
    fn blank_overlay_area_passes_click_to_underlay() {
        let mut tree = layered_tree();
        let card = tree.rect_of("toast").expect("toast is laid out");
        assert!(!card.is_empty());
        assert_eq!(
            tree.hit_test(Pos::new(card.x + 1.0, card.y + 1.0))
                .as_deref(),
            Some("toast")
        );

        let blank = Pos::new(10.0, 10.0);
        assert!(!card.contains(blank));
        assert_eq!(tree.hit_test(blank).as_deref(), Some("underlay"));

        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos: blank,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos: blank,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1);
        let (name, _) = app_command(&commands[0]);
        assert_eq!(name, "underlay.click");
    }

    #[test]
    fn clicking_close_emits_dismiss_args_and_removes() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("hello").no_timeout());
        arrange(&mut queue);
        let rect = queue.layouts[0].dismiss.expect("dismiss button");
        let (result, ctx) = click(&mut queue, Pos::new(rect.x + 2.0, rect.y + 2.0));
        assert_eq!(result, EventResult::Relayout);
        assert_eq!(queue.len(), 0);
        let (name, args) = app_command(&ctx.commands[0]);
        assert_eq!(name, "toast.dismiss");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("a"));
        assert_eq!(args.get("action").and_then(Json::as_str), Some("dismiss"));
    }

    #[test]
    fn clicking_action_uses_configured_command_and_same_args() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .action("Retry", Command::app("my.retry", Json::Null)),
        );
        arrange(&mut queue);
        let rect = queue.layouts[0].action.expect("action button");
        let (result, ctx) = click(&mut queue, Pos::new(rect.x + 2.0, rect.y + 2.0));
        assert_eq!(result, EventResult::Relayout);
        assert_eq!(queue.len(), 0);
        let (name, args) = app_command(&ctx.commands[0]);
        assert_eq!(name, "my.retry");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("a"));
        assert_eq!(args.get("action").and_then(Json::as_str), Some("Retry"));
    }

    #[test]
    fn queue_level_command_is_used_for_default_actions() {
        let mut queue = ToastQueue::new("toast").command(Command::app("toast.event", Json::Null));
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .action_default("Open"),
        );
        arrange(&mut queue);
        let rect = queue.layouts[0].action.expect("action button");
        let (_, ctx) = click(&mut queue, Pos::new(rect.x + 2.0, rect.y + 2.0));
        let (name, args) = app_command(&ctx.commands[0]);
        assert_eq!(name, "toast.event");
        assert_eq!(args.get("action").and_then(Json::as_str), Some("Open"));
    }

    #[test]
    fn timeout_removes_only_the_target_item() {
        let mut queue = ToastQueue::new("toast").max_queue(8);
        queue.push(
            Toast::new("old")
                .no_timeout()
                .timeout(Duration::from_secs(10)),
        );
        queue.push(
            Toast::new("new")
                .no_timeout()
                .timeout(Duration::from_secs(20)),
        );
        let deadline = queue.items[0].deadline.expect("old deadline");
        assert!(queue.expire_at(deadline));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.visible_toasts()[0].id(), "new");
    }

    #[test]
    fn wants_tick_tracks_timed_items_and_recovers_after_push() {
        let mut queue = ToastQueue::new("toast");
        assert!(!queue.wants_tick(), "空队列不应请求 Tick");
        queue.push(Toast::new("a").timeout(Duration::from_secs(1)));
        assert!(queue.wants_tick());
        let deadline = queue.items[0].deadline.expect("deadline");
        assert!(queue.expire_at(deadline));
        assert!(!queue.wants_tick());
        queue.push(Toast::new("b").timeout(Duration::from_secs(1)));
        assert!(queue.wants_tick(), "重新 push 后 Tick 订阅应恢复");
    }

    #[test]
    fn tick_cleans_expired_items() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").timeout(Duration::ZERO));
        assert_eq!(tick(&mut queue), EventResult::Relayout);
        assert!(queue.is_empty());
        assert!(!queue.wants_tick());
    }

    #[test]
    fn semantics_have_alert_and_button_virtual_children() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("disk almost full")
                .kind(ToastKind::Warning)
                .no_timeout()
                .action_default("Retry"),
        );
        arrange(&mut queue);
        assert_eq!(queue.role(), Role::PANEL);
        assert!(queue.focusable());
        let nodes = queue.a11y_virtual_children();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].role, Role::ALERT);
        assert_eq!(nodes[0].semantics.live, LiveRegion::Assertive);
        assert_eq!(nodes[0].children.len(), 2);
        assert!(nodes[0]
            .children
            .iter()
            .all(|node| node.role == Role::BUTTON));
        assert!(nodes[0].children.iter().all(|node| node
            .semantics
            .actions
            .iter()
            .any(|a| a.name == "click")));
    }

    #[test]
    fn virtual_button_action_routes_to_parent_and_removes() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("hello").no_timeout());
        arrange(&mut queue);
        let nodes = queue.a11y_virtual_children();
        let dismiss = nodes[0]
            .children
            .iter()
            .find(|node| node.id.ends_with("#dismiss"))
            .expect("dismiss virtual button");
        let translated = queue
            .a11y_virtual_event(
                &dismiss.id,
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::obj(),
                },
            )
            .expect("translated action");
        let mut ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        let result = queue.event(&mut ctx, &translated);
        assert_eq!(result, EventResult::Relayout);
        assert!(queue.is_empty());
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn clear_removes_all_and_stops_ticking() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").timeout(Duration::from_secs(10)));
        queue.push(Toast::new("b").no_timeout());
        queue.clear();
        assert_eq!(queue.len(), 0);
        assert!(queue.visible_toasts().is_empty());
        assert!(!queue.wants_tick());
    }

    #[test]
    fn max_queue_zero_is_safe_and_discards_pushes() {
        let mut queue = ToastQueue::new("toast").max_queue(0);
        queue.push(Toast::new("a"));
        assert!(queue.is_empty());
        assert!(!queue.wants_tick());
    }

    #[test]
    fn manual_close_can_be_disabled() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .manual_close(false),
        );
        arrange(&mut queue);
        assert!(queue.layouts[0].dismiss.is_none());
        assert!(queue.a11y_virtual_children()[0].children.is_empty());
    }

    #[test]
    fn real_tree_tab_focus_and_keyboard_navigation_track_active_descendant() {
        let mut tree = keyboard_tree(vec![
            Toast::new("a")
                .message("first")
                .no_timeout()
                .action_default("Retry"),
            Toast::new("b")
                .message("second")
                .no_timeout()
                .action_default("Open"),
        ]);

        tab_to_toast(&mut tree);
        let queue = tree
            .node_as_mut::<ToastQueue>("toast")
            .expect("toast queue");
        assert!(queue.focused);
        assert_keyboard_selection(queue, "toast#toast-b#dismiss");

        let _ = tree.dispatch(&key_event(Key::Right));
        assert_keyboard_selection(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue"),
            "toast#toast-b#action",
        );

        let _ = tree.dispatch(&key_event(Key::Left));
        assert_keyboard_selection(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue"),
            "toast#toast-b#dismiss",
        );

        let _ = tree.dispatch(&key_event(Key::Up));
        assert_keyboard_selection(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue"),
            "toast#toast-a#dismiss",
        );

        let _ = tree.dispatch(&key_event(Key::Down));
        assert_keyboard_selection(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue"),
            "toast#toast-b#dismiss",
        );

        let _ = tree.dispatch(&key_event(Key::Tab));
        assert_eq!(tree.focus(), Some("input"), "普通 Tab 不应被 Toast 吞掉");
        assert!(tree
            .find("toast")
            .expect("toast queue")
            .semantics()
            .active_descendant
            .is_none());
    }

    #[test]
    fn real_tree_enter_space_activate_and_delete_escape_close() {
        let mut tree = keyboard_tree(vec![
            Toast::new("a")
                .message("first")
                .no_timeout()
                .action("Retry", Command::app("toast.retry", Json::Null)),
            Toast::new("b")
                .message("second")
                .no_timeout()
                .action("Open", Command::app("toast.open", Json::Null)),
        ]);
        tab_to_toast(&mut tree);

        let _ = tree.dispatch(&key_event(Key::Char(' ')));
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1);
        let (name, args) = app_command(&commands[0]);
        assert_eq!(name, "toast.dismiss");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("b"));
        assert_keyboard_selection(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue"),
            "toast#toast-a#dismiss",
        );
        tree.layout(Size::new(640.0, 480.0), &Metrics);

        let _ = tree.dispatch(&key_event(Key::Right));
        let _ = tree.dispatch(&key_event(Key::Enter));
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1);
        let (name, args) = app_command(&commands[0]);
        assert_eq!(name, "toast.retry");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("a"));
        assert_eq!(args.get("action").and_then(Json::as_str), Some("Retry"));
        assert!(tree
            .node_as_mut::<ToastQueue>("toast")
            .expect("toast queue")
            .is_empty());

        let mut tree = keyboard_tree(vec![
            Toast::new("a").message("first").no_timeout(),
            Toast::new("b").message("second").no_timeout(),
        ]);
        tab_to_toast(&mut tree);
        let _ = tree.dispatch(&key_event(Key::Escape));
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1);
        let (name, args) = app_command(&commands[0]);
        assert_eq!(name, "toast.dismiss");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("b"));
        tree.layout(Size::new(640.0, 480.0), &Metrics);

        let _ = tree.dispatch(&key_event(Key::Delete));
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1);
        let (name, args) = app_command(&commands[0]);
        assert_eq!(name, "toast.dismiss");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("a"));
        assert!(tree
            .node_as_mut::<ToastQueue>("toast")
            .expect("toast queue")
            .is_empty());
    }

    #[test]
    fn real_tree_tab_skips_toast_without_visible_buttons() {
        let mut tree = keyboard_tree(vec![Toast::new("a")
            .message("no actions")
            .no_timeout()
            .manual_close(false)]);
        assert!(!tree.find("toast").expect("toast queue").focusable());
        assert_eq!(tree.focus_order_len(), 2, "无按钮 Toast 不应进入 Tab 顺序");

        let _ = tree.dispatch(&key_event(Key::Tab));
        assert_eq!(tree.focus(), Some("after"));
        let _ = tree.dispatch(&key_event(Key::Tab));
        assert_eq!(tree.focus(), Some("input"));
    }

    #[test]
    fn real_tree_focus_ring_matches_active_descendant() {
        let mut tree = keyboard_tree(vec![
            Toast::new("a")
                .message("first")
                .no_timeout()
                .action_default("Retry"),
            Toast::new("b")
                .message("second")
                .no_timeout()
                .action_default("Open"),
        ]);
        tab_to_toast(&mut tree);
        let target = tree
            .node_as_mut::<ToastQueue>("toast")
            .expect("toast queue")
            .focused_button_rect()
            .expect("focused button rect");
        assert_keyboard_selection(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue"),
            "toast#toast-b#dismiss",
        );

        let mut recorder = FocusRecorder::default();
        tree.node_as_mut::<ToastQueue>("toast")
            .expect("toast queue")
            .render(&mut recorder);
        let focus_color = y901_ui::Theme::DARK.style(Role::TEXT, State::Focused).fg;
        assert!(
            recorder
                .fills
                .iter()
                .any(|(rect, color)| { *color == focus_color && rect_overlaps(*rect, target) }),
            "当前 active_descendant 的按钮应收到可见焦点环"
        );
    }
}
