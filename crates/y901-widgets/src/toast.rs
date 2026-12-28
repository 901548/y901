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
    TextStyle, TypographyStyle, UiEvent, Widget,
};

/// 默认自动过期时间。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// 默认队列保留上限。
pub const DEFAULT_MAX_QUEUE: usize = 8;

/// 默认同时可见上限。
pub const DEFAULT_MAX_VISIBLE: usize = 3;

const CARD_W: f32 = 340.0;
const CLOSE: f32 = 24.0;
const BAR: f32 = 3.0;

fn token_metric(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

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
struct ToastButtonRef {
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
    /// 当前焦点是否应显示 `:focus-visible` 焦点环。
    focus_visible: bool,
    /// 键盘当前选中的虚拟按钮。
    selection: Option<ToastButtonRef>,
    /// 鼠标当前悬停的虚拟按钮。
    hovered: Option<ToastButtonRef>,
    /// 左键按下并持有指针捕获的虚拟按钮。
    pressed: Option<ToastButtonRef>,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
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
            focus_visible: false,
            selection: None,
            hovered: None,
            pressed: None,
            typography: None,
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

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 通知正文与动作按钮标签走 styled 度量、折行与绘制 hook（卡片换行宽度与
    /// 高度随之重算）；关闭符号 `×` 与卡片几何保持既有约定，文字颜色仍来自
    /// 主题状态。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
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
        self.hovered = None;
        self.pressed = None;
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

    /// 当前可见切片中的通知数（由 `max_visible` 与队列长度决定）。
    ///
    /// 视口过矮时实际排入视口的卡片可能更少；布局后语义里的 `visible`
    /// 状态与虚拟无障碍子节点数使用实际排入数。
    pub fn visible_count(&self) -> usize {
        self.visible_range().len()
    }

    /// 当前视口内实际排入布局的可见卡片数。
    fn laid_out_visible_count(&self) -> usize {
        self.visible_range()
            .filter(|index| {
                self.layouts
                    .get(*index)
                    .is_some_and(|layout| !layout.card.is_empty())
            })
            .count()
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
        let removed_id = self.items[index].id.clone();
        let removed_selected = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.toast == removed_id);
        if self
            .hovered
            .as_ref()
            .is_some_and(|target| target.toast == removed_id)
        {
            self.hovered = None;
        }
        if self
            .pressed
            .as_ref()
            .is_some_and(|target| target.toast == removed_id)
        {
            self.pressed = None;
        }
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
        if !self.rect.contains(pos) {
            return None;
        }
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

    fn button_target_at(&self, pos: Pos) -> Option<ToastButtonRef> {
        let (index, button) = self.hit_button(pos)?;
        Some(ToastButtonRef {
            toast: self.items.get(index)?.id.clone(),
            button,
        })
    }

    fn resolve_button_target(&self, target: &ToastButtonRef) -> Option<(usize, ButtonHit)> {
        let index = self
            .items
            .iter()
            .position(|toast| toast.id == target.toast)?;
        self.button_rect(index, target.button)?;
        Some((index, target.button))
    }

    fn update_hover(&mut self, pos: Pos) -> bool {
        let next = self.hit_button(pos);
        let current = self
            .hovered
            .as_ref()
            .and_then(|target| self.resolve_button_target(target));
        if next == current {
            return false;
        }
        self.hovered = next.and_then(|(index, button)| {
            Some(ToastButtonRef {
                toast: self.items.get(index)?.id.clone(),
                button,
            })
        });
        true
    }

    fn button_is(&self, target: &Option<ToastButtonRef>, toast: &str, button: ButtonHit) -> bool {
        target
            .as_ref()
            .is_some_and(|target| target.toast == toast && target.button == button)
    }

    fn button_state(&self, toast: &str, button: ButtonHit) -> State {
        if self.button_is(&self.pressed, toast, button) {
            State::Pressed
        } else if self.button_is(&self.hovered, toast, button) {
            State::Hovered
        } else {
            State::Normal
        }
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
        let visible = self.visible_cards_rect().intersect(self.area);
        self.rect = if visible.is_empty() {
            Rect::ZERO
        } else {
            visible
        };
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
        let tokens = metrics.theme_tokens();
        let margin = token_metric(tokens.spacing.lg) * self.scale;
        let gap = token_metric(tokens.control.gap) * self.scale;
        let width = (CARD_W * self.scale).min((self.area.w - margin * 2.0).max(0.0));
        if width <= 0.0 {
            self.ensure_selection();
            return;
        }
        let x = self.area.right() - margin - width;
        let mut bottom = self.area.bottom() - margin;
        for index in self.visible_range().rev() {
            let layout = layout_card(
                &self.items[index],
                metrics,
                self.scale,
                x,
                bottom,
                width,
                self.typography.as_ref(),
            );
            if layout.card.is_empty() || layout.card.y < self.area.y + margin {
                break;
            }
            self.layouts[index] = layout;
            bottom = self.layouts[index].card.y - gap;
        }
        self.refresh_hit_rect();
        self.ensure_selection();
    }

    fn virtual_parts(&self, target: &str) -> Option<(usize, VirtualPart)> {
        for index in self.visible_range() {
            let toast = self.items.get(index)?;
            let layout = self.layouts.get(index)?;
            if layout.card.is_empty() {
                continue;
            }
            let alert = format!("{}#toast-{}", self.id, toast.id);
            if target == alert {
                return Some((index, VirtualPart::Alert));
            }
            if layout.dismiss.is_some() && target == format!("{alert}#dismiss") {
                return Some((index, VirtualPart::Dismiss));
            }
            if toast.action.is_some()
                && layout.action.is_some()
                && target == format!("{alert}#action")
            {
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
        if !self.focused || !self.focus_visible {
            return None;
        }
        let index = self.selected_index()?;
        let button = self.selection.as_ref()?.button;
        self.button_rect(index, button)
    }

    fn default_selection(&self) -> Option<ToastButtonRef> {
        for index in self.visible_range().rev() {
            let Some(button) = self.first_visible_button(index) else {
                continue;
            };
            let Some(toast) = self.items.get(index) else {
                continue;
            };
            return Some(ToastButtonRef {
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
                    self.selection = Some(ToastButtonRef {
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
        self.selection = Some(ToastButtonRef {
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
                self.selection = Some(ToastButtonRef {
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

fn safe_radius(radius: f32) -> f32 {
    if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        0.0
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
    typography: Option<&TypographyStyle>,
) -> ToastLayout {
    let tokens = metrics.theme_tokens();
    let pad = token_metric(tokens.spacing.md) * scale;
    let close = CLOSE * scale;
    let bar = BAR * scale;
    let text_gap = token_metric(tokens.control.padding_y) * scale;
    let button_pad = token_metric(tokens.spacing.md) + token_metric(tokens.spacing.sm);
    let button_min_h = token_metric(tokens.spacing.xl);
    let button_extra_y = token_metric(tokens.control.padding_y) + token_metric(tokens.spacing.xs);
    let style = TextStyle::default();
    let close_space = if toast.manual_close {
        close + text_gap
    } else {
        0.0
    };
    let text_w = (width - pad * 2.0 - bar - close_space).max(1.0);
    let lines: Vec<String> = wrap(&toast.message, text_w, |text| match typography {
        Some(typography) => metrics.measure_text_styled(text, typography).w,
        None => metrics.measure_text(text, &style).w,
    })
    .into_iter()
    .map(|line| line.text)
    .collect();
    let line_height = {
        let h = match typography {
            Some(typography) => metrics.line_height_styled(typography),
            None => metrics.line_height(&style),
        };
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
        .map(|_| (line_height + button_extra_y * scale).max(button_min_h * scale));
    let gap = if button_h.is_some() { text_gap } else { 0.0 };
    let height = pad * 2.0 + text_h + gap + button_h.unwrap_or(0.0);
    let card = Rect::new(x, bottom - height, width, height);
    let dismiss = toast
        .manual_close
        .then(|| Rect::new(card.right() - pad - close, card.y + pad, close, close));
    let action = toast.action.as_ref().and_then(|action| {
        let h = button_h?;
        let label_w = match typography {
            Some(typography) => metrics.measure_text_styled(action.label(), typography).w,
            None => metrics.measure_text(action.label(), &style).w,
        };
        let w = (label_w + button_pad * scale)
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

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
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

    fn pointer_capture_lost(&mut self) {
        self.hovered = None;
        self.pressed = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Focus(focused) => {
                let visible = *focused && ctx.is_focus_visible();
                let changed = self.focused != *focused || self.focus_visible != visible;
                self.focused = *focused;
                self.focus_visible = visible;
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
            UiEvent::MouseMove { pos } => {
                if self.update_hover(*pos) {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some(target) = self.button_target_at(*pos) else {
                    return EventResult::Ignored;
                };
                self.hovered = Some(target.clone());
                self.pressed = Some(target);
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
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
                let Some(pressed) = self.pressed.take() else {
                    return EventResult::Ignored;
                };
                let released_on = self.button_target_at(*pos);
                self.hovered = released_on.clone();
                ctx.release_pointer_capture();
                ctx.stop_propagation();
                if released_on.as_ref() != Some(&pressed) {
                    return EventResult::Redraw;
                }
                let Some((index, hit)) = self.resolve_button_target(&pressed) else {
                    return EventResult::Redraw;
                };
                let changed = match hit {
                    ButtonHit::Dismiss => self.emit_dismiss(ctx, index),
                    ButtonHit::Action => self.emit_action(ctx, index),
                };
                if changed {
                    self.ensure_selection();
                    EventResult::Relayout
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                let had_hover = self.hovered.take().is_some();
                let had_press = self.pressed.take().is_some();
                if had_press {
                    ctx.release_pointer_capture();
                }
                if had_hover || had_press {
                    EventResult::Redraw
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
        let tokens = *ctx.theme().tokens();
        let card_radius = safe_radius(tokens.radius.lg) * scale;
        let button_radius = safe_radius(tokens.radius.md) * scale;
        let border_width = safe_radius(tokens.border.width) * scale;
        let text_fg = ctx.theme().style(Role::TEXT, State::Normal).fg;
        let muted_fg = ctx.theme().muted_text_color();
        let border = ctx.theme().divider_color();
        let panel_bg = ctx.theme().style(Role::PANEL, State::Hovered).bg;
        let focused_rect = self.focused_button_rect();
        let typography = self.typography.clone();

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
            ctx.fill_round_rect(layout.card, panel_bg, card_radius);
            if border_width > 0.0 {
                ctx.stroke_round_rect(layout.card, border, border_width, card_radius);
            }
            ctx.fill_rect(
                Rect::new(layout.card.x, layout.card.y, BAR * scale, layout.card.h),
                accent,
            );
            let text_style = match typography.as_ref() {
                Some(typography) => crate::style::typography_text_style(typography, text_fg),
                None => TextStyle::fg(text_fg),
            };
            let mut y = layout.text_y;
            for line in &layout.lines {
                match typography.as_ref() {
                    Some(typography) => {
                        ctx.draw_text_styled(
                            Pos::new(layout.text_x, y),
                            line,
                            &text_style,
                            typography,
                        );
                    }
                    None => {
                        ctx.draw_text(Pos::new(layout.text_x, y), line, &text_style);
                    }
                }
                y += layout.line_height;
            }
            if let (Some(action), Some(rect)) = (toast.action.as_ref(), layout.action) {
                let state = self.button_state(&toast.id, ButtonHit::Action);
                let (bg, fg) = {
                    let style = ctx.theme().style(Role::BUTTON, state);
                    (style.bg, style.fg)
                };
                ctx.fill_round_rect(rect, bg, button_radius);
                let label_style = match typography.as_ref() {
                    Some(typography) => crate::style::typography_text_style(typography, fg),
                    None => TextStyle::fg(fg),
                };
                let (label_w, label_h) = match typography.as_ref() {
                    Some(typography) => (
                        ctx.measure_text_styled(action.label(), typography).w,
                        ctx.line_height_styled(typography),
                    ),
                    None => (
                        ctx.measure_text(action.label(), &label_style).w,
                        ctx.line_height(&label_style),
                    ),
                };
                let label_origin = Pos::new(
                    rect.x + (rect.w - label_w) * 0.5,
                    rect.y + (rect.h - label_h) * 0.5,
                );
                match typography.as_ref() {
                    Some(typography) => {
                        ctx.draw_text_styled(
                            label_origin,
                            action.label(),
                            &label_style,
                            typography,
                        );
                    }
                    None => {
                        ctx.draw_text(label_origin, action.label(), &label_style);
                    }
                }
            }
            if let Some(rect) = layout.dismiss {
                let state = self.button_state(&toast.id, ButtonHit::Dismiss);
                let (bg, fg) = {
                    let style = ctx.theme().style(Role::BUTTON, state);
                    (style.bg, style.fg)
                };
                if state != State::Normal {
                    ctx.fill_round_rect(rect, bg, button_radius);
                }
                let close_style = TextStyle::fg(if state == State::Normal { muted_fg } else { fg });
                let close_w = ctx.measure_text("×", &close_style).w;
                let close_h = ctx.line_height(&close_style);
                ctx.draw_text(
                    Pos::new(
                        rect.x + (rect.w - close_w) * 0.5,
                        rect.y + (rect.h - close_h) * 0.5,
                    ),
                    "×",
                    &close_style,
                );
            }
            if let Some(rect) = focused_rect {
                crate::style::paint_focus_ring(ctx, rect, button_radius);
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
            .state("visible", self.laid_out_visible_count() as u32);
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

    struct FocusRecorder {
        theme: y901_ui::Theme,
        fills: Vec<(Rect, Color)>,
        round_fills: Vec<(Rect, Color, f32)>,
        round_strokes: Vec<(Rect, Color, f32, f32)>,
        texts: Vec<(String, Color)>,
        text_origins: Vec<(Pos, String)>,
    }

    impl Default for FocusRecorder {
        fn default() -> Self {
            Self {
                theme: y901_ui::Theme::DARK,
                fills: Vec::new(),
                round_fills: Vec::new(),
                round_strokes: Vec::new(),
                texts: Vec::new(),
                text_origins: Vec::new(),
            }
        }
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

        fn theme_tokens(&self) -> y901_ui::theme::ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for FocusRecorder {
        fn size(&self) -> Size {
            Size::new(640.0, 480.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.round_fills.push((rect, color, radius));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.round_strokes.push((rect, color, width, radius));
        }

        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.text_origins.push((origin, text.to_string()));
            self.texts.push((text.to_string(), style.fg));
            text.chars().count() as f32 * 7.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &y901_ui::Theme {
            &self.theme
        }
    }

    fn click(queue: &mut ToastQueue, pos: Pos) -> (EventResult, EventCtx) {
        let mut ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        let _ = queue.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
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

    fn mouse_down(queue: &mut ToastQueue, pos: Pos) -> (EventResult, EventCtx) {
        let mut ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        let result = queue.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        (result, ctx)
    }

    fn mouse_up(queue: &mut ToastQueue, pos: Pos) -> (EventResult, EventCtx) {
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

    fn button_center(rect: Rect) -> Pos {
        Pos::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
    }

    fn button_fill(recorder: &FocusRecorder, rect: Rect) -> Option<(Color, f32)> {
        recorder
            .round_fills
            .iter()
            .find(|(fill, _, _)| *fill == rect)
            .map(|(_, color, radius)| (*color, *radius))
    }

    fn text_color(recorder: &FocusRecorder, text: &str) -> Option<Color> {
        recorder
            .texts
            .iter()
            .find(|(drawn, _)| drawn == text)
            .map(|(_, color)| *color)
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
    fn orphan_mouse_up_and_non_left_buttons_do_not_activate() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .action_default("Retry"),
        );
        arrange(&mut queue);
        let dismiss = queue.layouts[0].dismiss.expect("dismiss button");
        let pos = button_center(dismiss);

        let mut ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        assert_eq!(
            queue.event(
                &mut ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            queue.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: MouseButton::Right,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            queue.event(
                &mut ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: MouseButton::Right,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.commands.is_empty());
        assert!(queue.pressed.is_none());
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn pointer_gesture_requires_same_button_and_drag_out_cancels() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .action_default("Retry"),
        );
        arrange(&mut queue);
        let dismiss = queue.layouts[0].dismiss.expect("dismiss button");
        let action = queue.layouts[0].action.expect("action button");

        let (result, down_ctx) = mouse_down(&mut queue, button_center(dismiss));
        assert_eq!(result, EventResult::Redraw);
        assert!(matches!(
            &down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture(id)) if id == "toast"
        ));
        assert!(queue.button_is(&queue.pressed, "a", ButtonHit::Dismiss));
        assert!(queue.button_is(&queue.hovered, "a", ButtonHit::Dismiss));

        let mut move_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        assert_eq!(
            queue.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: button_center(action)
                }
            ),
            EventResult::Redraw
        );
        assert!(queue.button_is(&queue.pressed, "a", ButtonHit::Dismiss));
        assert!(queue.button_is(&queue.hovered, "a", ButtonHit::Action));

        let (result, up_ctx) = mouse_up(&mut queue, button_center(action));
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert!(up_ctx.stop_propagation);
        assert!(up_ctx.commands.is_empty());
        assert!(queue.pressed.is_none());
        assert!(queue.button_is(&queue.hovered, "a", ButtonHit::Action));
        assert_eq!(queue.len(), 1);

        let (_, down_ctx) = mouse_down(&mut queue, button_center(dismiss));
        assert!(matches!(
            &down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture(id)) if id == "toast"
        ));
        let (result, up_ctx) = mouse_up(&mut queue, Pos::new(10.0, 10.0));
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert!(up_ctx.commands.is_empty());
        assert!(queue.pressed.is_none());
        assert!(queue.hovered.is_none());
        assert_eq!(queue.len(), 1);

        let (result, ctx) = click(&mut queue, button_center(dismiss));
        assert_eq!(result, EventResult::Relayout);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(queue.is_empty());
        let (name, args) = app_command(&ctx.commands[0]);
        assert_eq!(name, "toast.dismiss");
        assert_eq!(args.get("toast").and_then(Json::as_str), Some("a"));
    }

    #[test]
    fn mouse_leave_and_capture_loss_cancel_pending_activation() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("hello").no_timeout());
        arrange(&mut queue);
        let dismiss = queue.layouts[0].dismiss.expect("dismiss button");
        let pos = button_center(dismiss);

        let (_, down_ctx) = mouse_down(&mut queue, pos);
        assert!(matches!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture(_))
        ));
        let mut leave_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        assert_eq!(
            queue.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(
            leave_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert!(queue.hovered.is_none());
        assert!(queue.pressed.is_none());

        let (_, _) = mouse_down(&mut queue, pos);
        queue.pointer_capture_lost();
        assert!(queue.hovered.is_none());
        assert!(queue.pressed.is_none());
        let (result, ctx) = mouse_up(&mut queue, pos);
        assert_eq!(result, EventResult::Ignored);
        assert!(ctx.commands.is_empty());
        assert_eq!(queue.len(), 1);

        let mut tree = layered_tree();
        let dismiss = tree
            .node_as_mut::<ToastQueue>("toast")
            .expect("toast queue")
            .layouts[0]
            .dismiss
            .expect("dismiss button");
        let pos = button_center(dismiss);
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        assert!(
            tree.notify_pointer_capture_lost(),
            "Toast 按钮按下后必须持有真实树指针捕获"
        );
        let queue = tree
            .node_as_mut::<ToastQueue>("toast")
            .expect("toast queue");
        assert!(queue.hovered.is_none());
        assert!(queue.pressed.is_none());

        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        assert!(tree.drain_commands().is_empty());
        assert_eq!(
            tree.node_as_mut::<ToastQueue>("toast")
                .expect("toast queue")
                .len(),
            1
        );
    }

    #[test]
    fn hover_press_and_release_render_theme_button_states() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .action_default("Retry"),
        );
        arrange(&mut queue);
        let dismiss = queue.layouts[0].dismiss.expect("dismiss button");
        let action = queue.layouts[0].action.expect("action button");
        let theme = y901_ui::Theme::DARK;
        let normal = theme.style(Role::BUTTON, State::Normal);
        let hovered = theme.style(Role::BUTTON, State::Hovered);
        let pressed = theme.style(Role::BUTTON, State::Pressed);
        let expected_radius = theme.tokens().radius.md;

        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert_eq!(
            button_fill(&recorder, action),
            Some((normal.bg, expected_radius))
        );
        assert!(button_fill(&recorder, dismiss).is_none());
        assert_eq!(text_color(&recorder, "Retry"), Some(normal.fg));
        assert_eq!(text_color(&recorder, "×"), Some(theme.muted_text_color()));

        let mut move_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        assert_eq!(
            queue.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: button_center(action)
                }
            ),
            EventResult::Redraw
        );
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert_eq!(
            button_fill(&recorder, action),
            Some((hovered.bg, expected_radius))
        );
        assert_eq!(text_color(&recorder, "Retry"), Some(hovered.fg));

        let (_, _) = mouse_down(&mut queue, button_center(action));
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert_eq!(
            button_fill(&recorder, action),
            Some((pressed.bg, expected_radius))
        );
        assert_eq!(text_color(&recorder, "Retry"), Some(pressed.fg));

        let _ = mouse_up(&mut queue, Pos::new(10.0, 10.0));
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert_eq!(
            button_fill(&recorder, action),
            Some((normal.bg, expected_radius))
        );
        assert!(button_fill(&recorder, dismiss).is_none());

        let mut move_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        assert_eq!(
            queue.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: button_center(dismiss),
                },
            ),
            EventResult::Redraw
        );
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert_eq!(
            button_fill(&recorder, dismiss),
            Some((hovered.bg, expected_radius))
        );
        assert_eq!(text_color(&recorder, "×"), Some(hovered.fg));

        let (_, _) = mouse_down(&mut queue, button_center(dismiss));
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert_eq!(
            button_fill(&recorder, dismiss),
            Some((pressed.bg, expected_radius))
        );
        assert_eq!(text_color(&recorder, "×"), Some(pressed.fg));
    }

    #[test]
    fn toast_layout_and_render_consume_theme_tokens() {
        let mut tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        tokens.control.gap = 7.0;
        tokens.control.padding_y = 4.0;
        tokens.spacing.xs = 3.0;
        tokens.spacing.sm = 5.0;
        tokens.spacing.md = 10.0;
        tokens.spacing.lg = 20.0;
        tokens.spacing.xl = 40.0;
        tokens.radius.md = 6.0;
        tokens.radius.lg = 12.0;
        tokens.border.width = 2.0;
        let theme = y901_ui::Theme::DARK.with_tokens(tokens);

        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("old")
                .no_timeout()
                .action_default("OldAction"),
        );
        queue.push(
            Toast::new("b")
                .message("hello")
                .no_timeout()
                .action_default("Retry"),
        );
        let metrics = FocusRecorder {
            theme,
            ..FocusRecorder::default()
        };
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(640.0, 480.0));
        queue.measure(&metrics, constraints, &mut cache);
        queue.arrange(Rect::new(0.0, 0.0, 640.0, 480.0), &metrics, &mut cache);

        let older = queue.layouts[0].card;
        let newer = queue.layouts[1].card;
        assert_eq!(newer, Rect::new(280.0, 382.0, 340.0, 78.0));
        assert_eq!(older.right(), newer.right());
        assert_eq!(older.w, 340.0);
        assert_eq!(older.h, 78.0);
        assert_eq!(older.bottom(), newer.y - tokens.control.gap);
        assert_eq!(queue.layouts[1].text_x, 293.0);
        assert_eq!(queue.layouts[1].text_y, 392.0);
        assert_eq!(
            queue.layouts[1].dismiss,
            Some(Rect::new(586.0, 392.0, 24.0, 24.0))
        );
        assert_eq!(
            queue.layouts[1].action,
            Some(Rect::new(293.0, 410.0, 50.0, 40.0)),
            "动作按钮必须消费 spacing.md/sm、control.padding_y、spacing.xs/xl"
        );

        let mut recorder = FocusRecorder {
            theme,
            ..FocusRecorder::default()
        };
        queue.render(&mut recorder);
        let panel_bg = theme.style(Role::PANEL, State::Hovered).bg;
        let button_bg = theme.style(Role::BUTTON, State::Normal).bg;
        assert!(recorder.round_fills.iter().any(|(rect, color, radius)| {
            *rect == newer && *color == panel_bg && *radius == tokens.radius.lg
        }));
        assert!(recorder.round_fills.iter().any(|(rect, color, radius)| {
            *rect == Rect::new(293.0, 410.0, 50.0, 40.0)
                && *color == button_bg
                && *radius == tokens.radius.md
        }));
        assert!(recorder
            .round_strokes
            .iter()
            .any(|(rect, _, width, radius)| {
                *rect == newer
                    && (*width - tokens.border.width).abs() < 0.001
                    && *radius == tokens.radius.lg
            }));
        assert!(recorder
            .text_origins
            .iter()
            .any(|(origin, text)| *origin == Pos::new(293.0, 392.0) && text == "hello"));
        assert!(recorder
            .text_origins
            .iter()
            .any(|(origin, text)| *origin == Pos::new(300.5, 423.0) && text == "Retry"));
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
    fn semantics_visible_count_matches_laid_out_cards_in_short_viewport() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("first").no_timeout());
        queue.push(Toast::new("b").message("second").no_timeout());
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(640.0, 100.0));
        queue.measure(&Metrics, constraints, &mut cache);
        queue.arrange(Rect::new(0.0, 0.0, 640.0, 100.0), &Metrics, &mut cache);

        assert_eq!(queue.visible_count(), 2, "可见切片仍包含两条通知");
        let nodes = queue.a11y_virtual_children();
        assert_eq!(nodes.len(), 1, "矮视口只能排入一张卡片");
        let visible = queue
            .semantics()
            .state
            .get("visible")
            .and_then(Json::as_f64)
            .expect("visible 语义状态");
        assert_eq!(
            visible,
            nodes.len() as f64,
            "语义 visible 必须等于实际排入的卡片数"
        );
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
        assert_eq!(
            queue.a11y_virtual_parent("toast#toast-a").as_deref(),
            Some("toast")
        );
        assert_eq!(queue.a11y_virtual_parent("toast#toast-a#dismiss"), None);
        assert_eq!(queue.a11y_virtual_parent("toast#toast-a#action"), None);
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::obj(),
        };
        assert!(queue
            .a11y_virtual_event("toast#toast-a#dismiss", &click)
            .is_none());
        assert!(queue
            .a11y_virtual_event("toast#toast-a#action", &click)
            .is_none());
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
        let tokens = y901_ui::Theme::DARK.tokens();
        let ring = tokens.focus_ring;
        let expected_ring = Rect::new(
            target.x + ring.offset,
            target.y + ring.offset,
            target.w - ring.offset * 2.0,
            target.h - ring.offset * 2.0,
        );
        assert!(
            recorder
                .round_strokes
                .iter()
                .any(|(rect, color, width, radius)| {
                    *color == ring.color
                        && *rect == expected_ring
                        && (*width - ring.width).abs() < 0.001
                        && (*radius - (tokens.radius.md - ring.offset).max(0.0)).abs() < 0.001
                }),
            "当前 active_descendant 的按钮应收到主题令牌色的可见焦点环"
        );
    }

    #[test]
    fn focus_ring_requires_focus_visible_source() {
        let mut queue = ToastQueue::new("toast");
        queue.push(
            Toast::new("a")
                .message("hello")
                .no_timeout()
                .action_default("Retry"),
        );
        arrange(&mut queue);

        let mut pointer_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            queue.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(queue.focused);
        assert!(!queue.focus_visible);
        assert!(queue.focused_button_rect().is_none());
        let ring = y901_ui::Theme::DARK.tokens().focus_ring;
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert!(recorder
            .round_strokes
            .iter()
            .all(|(_, color, _, _)| *color != ring.color));

        let mut keyboard_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            queue.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "仅焦点可见性变化也必须重绘"
        );
        assert!(queue.focused);
        assert!(queue.focus_visible);
        assert!(queue.focused_button_rect().is_some());
        let mut recorder = FocusRecorder::default();
        queue.render(&mut recorder);
        assert!(recorder.round_strokes.iter().any(|(_, color, width, _)| {
            *color == ring.color && (*width - ring.width).abs() < 0.001
        }));
    }

    #[test]
    fn short_viewport_keeps_cards_and_hit_rects_inside_area() {
        let mut queue = ToastQueue::new("toast");
        queue.push(Toast::new("a").message("first").no_timeout());
        queue.push(Toast::new("b").message("second").no_timeout());
        let mut cache = LayoutCache::new();

        let tiny = Rect::new(10.0, 20.0, 180.0, 36.0);
        queue.measure(
            &Metrics,
            Constraints::loose(Size::new(tiny.w, tiny.h)),
            &mut cache,
        );
        queue.arrange(tiny, &Metrics, &mut cache);
        assert!(queue.layouts.iter().all(|layout| layout.card.is_empty()));
        assert_eq!(queue.rect(), Rect::ZERO);
        assert_eq!(queue.clip(), Some(Rect::ZERO));
        assert_eq!(
            queue.button_target_at(Pos::new(tiny.right() - 24.0, tiny.bottom() - 18.0)),
            None
        );

        let larger = Rect::new(10.0, 20.0, 200.0, 80.0);
        queue.measure(
            &Metrics,
            Constraints::loose(Size::new(larger.w, larger.h)),
            &mut cache,
        );
        queue.arrange(larger, &Metrics, &mut cache);
        assert!(
            queue.layouts[0].card.is_empty(),
            "older card must not overflow"
        );
        let card = queue.layouts[1].card;
        assert!(!card.is_empty());
        assert!(card.y >= larger.y);
        assert!(card.bottom() <= larger.bottom());
        assert_eq!(queue.rect(), card);
        assert_eq!(queue.clip(), Some(card));
        assert_eq!(
            queue.button_target_at(Pos::new(larger.x + 2.0, larger.bottom() - 2.0)),
            None,
            "area outside the visible card must not accept button hits"
        );
    }

    #[test]
    fn typography_toast_queue_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut queue = ToastQueue::new("styled.toast").typography(typography.clone());
        queue.push(
            Toast::new("t1")
                .message("Hello")
                .no_timeout()
                .action("Undo", Command::app("undo", Json::obj())),
        );
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = queue.measure(
            &probe,
            Constraints::loose(Size::new(640.0, 480.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(640.0, 480.0));
        assert_eq!(queue.ink_overflow(&probe), Some(6.0));
        queue.arrange(Rect::new(0.0, 0.0, 640.0, 480.0), &probe, &mut cache);
        assert!(probe.measure_styled_calls.get() > 0);

        let tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        let card_w = CARD_W;
        let card_x = 640.0 - tokens.spacing.lg - card_w;
        let text_x = card_x + tokens.spacing.md + BAR;
        let text_w =
            (card_w - 2.0 * tokens.spacing.md - BAR - (CLOSE + tokens.control.padding_y)).max(1.0);
        assert!(text_w > 0.0);

        let mut render_probe = StyledProbe::default();
        queue.render(&mut render_probe);
        // `×` 关闭符号保持 legacy 绘制，其余文字走 styled 路径。
        assert!(render_probe.legacy_draws.get() >= 1);
        let calls = render_probe.styled_calls.borrow();
        let texts: Vec<&str> = calls.iter().map(|call| call.text.as_str()).collect();
        assert_eq!(texts, vec!["Hello", "Undo"]);
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        assert!((calls[0].origin.x - text_x).abs() < 1e-4);
        let pad = tokens.spacing.md;
        let button_h =
            (STYLED_HEIGHT + tokens.control.padding_y + tokens.spacing.xs).max(tokens.spacing.xl);
        let card_h = pad * 2.0 + STYLED_HEIGHT + tokens.control.padding_y + button_h;
        let card_y = 480.0 - tokens.spacing.lg - card_h;
        assert!((calls[0].origin.y - (card_y + pad)).abs() < 1e-4);
        let button_w = 4.0 * 7.0 + tokens.spacing.md + tokens.spacing.sm;
        let button_x = text_x;
        let button_y = 480.0 - tokens.spacing.lg - pad - button_h;
        let expected_label_x = button_x + (button_w - 4.0 * 7.0) * 0.5;
        let expected_label_y = button_y + (button_h - STYLED_HEIGHT) * 0.5;
        assert!((calls[1].origin.x - expected_label_x).abs() < 1e-4);
        assert!((calls[1].origin.y - expected_label_y).abs() < 1e-4);
    }

    #[test]
    fn legacy_toast_queue_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut queue = ToastQueue::new("legacy.toast");
        queue.push(
            Toast::new("t1")
                .message("Hello")
                .no_timeout()
                .action("Undo", Command::app("undo", Json::obj())),
        );
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        queue.measure(
            &probe,
            Constraints::loose(Size::new(640.0, 480.0)),
            &mut cache,
        );
        assert_eq!(queue.ink_overflow(&probe), None);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        queue.arrange(Rect::new(0.0, 0.0, 640.0, 480.0), &probe, &mut cache);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        let mut render_probe = StyledProbe::default();
        queue.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(render_probe.legacy_draws.get(), 3);
    }
}
