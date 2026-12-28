//! ComboBox：下拉选择（走框架 popup 浮层）。
//!
//! 闭合态：输入框样式 + 当前值 + 右侧 ▾。
//! 展开态：**由 `ctx.request_popup` 弹出的独立列表 widget（`ComboList`）**，
//! 因此**不受父容器裁剪**，且自带框架的 150ms 弹出动画。
//!
//! 已知代价（框架 popup 的固有限制，已接受）：popup 内容与父组件**不共享状态**，
//! 所以选中结果通过 `Rc<Cell<Option<usize>>>` 回传，ComboBox 在**下一次事件**
//! （焦点恢复 / `Tick` / `MouseUp`）里读取并落库、再触发回调。焦点恢复这条
//! 最关键：它不依赖心跳，关浮层时当场吸收；否则菜单已关、值却要再等一帧。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::theme::ThemeTokens;
use y901_ui::widget::FlexItem;
use y901_ui::{
    Constraints, EventCtx, EventResult, FontGeneration, PopupKind, Pos, Rect, RenderCtx, Role,
    Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

/// 列表最小宽度。
const LIST_MIN_W: f32 = 180.0;
/// 弹出列表滚动条宽度。
const SCROLLBAR_W: f32 = 6.0;
/// 弹出列表滚动条滑块最小高度。
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
/// 弹出列表滚动条与列表右边缘的间距。
const SCROLLBAR_INSET: f32 = 2.0;

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// 下拉选择。
pub struct ComboBox {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    /// 未选中任何项目时显示的占位文本（默认 `"请选择"`）。
    placeholder: String,
    items: Vec<String>,
    selected: Option<usize>,
    /// 选中项变化时发出的命令（args = {"index": i}）。
    command: Option<y901_ui::Command>,
    /// 选中项变化回调。
    on_change: Option<Box<dyn FnMut(usize)>>,
    /// 待发送的命令（`absorb_shared` 没有 `ctx`，由 `event` 代发）。
    pending_command: Option<y901_ui::Command>,
    /// popup 侧写入的选中项（由 `ComboList` 设置）。
    shared: Rc<Cell<Option<usize>>>,
    /// 弹层是否打开。`ComboList` 在关闭/析构时回写，供 `aria-expanded` 使用。
    open: Rc<Cell<bool>>,
    /// 禁用后没有 `EventCtx` 可立即关浮层，记下意图等工作区下一次 `Tick` 收口。
    pending_close: bool,
    /// 禁用后不参与 Tab 遍历，也不能打开列表或接收动作。
    disabled: bool,
    rect: Rect,
    item: FlexItem,
    /// 可选样式覆盖（仅容器型表面）。
    style: Option<crate::style::WidgetStyle>,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// 最近一次 measure/arrange 得到的闭合框高度（已含 DPI 缩放）。
    /// `0` 表示尚未测量，回退到 `control.height * scale`。
    box_h: f32,
    /// **DPI 缩放**（`measure` 里唯一写入点；未 measure 时 1.0 = 兜底）。
    scale: f32,
    focused: bool,
    /// 最近一次聚焦是否应显示 `:focus-visible` 焦点环。
    focus_visible: bool,
    hovered: bool,
    pressed: bool,
    tokens: ThemeTokens,
    /// 最近一次布局消费的字体 generation；render-only 换字体时据此重建闭合框高度。
    layout_generation: Option<FontGeneration>,
}

/// 下拉选择控件的语义别名。
///
/// 与 [`ComboBox`] 完全等价：保留同一套展开、键盘导航、无障碍语义与
/// popup 生命周期契约，便于按控件用途书写代码。
pub type Select = ComboBox;

impl ComboBox {
    /// 创建下拉框。
    pub fn new(id: impl Into<String>, items: Vec<impl Into<String>>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            placeholder: "请选择".to_string(),
            items: items.into_iter().map(Into::into).collect(),
            selected: None,
            command: None,
            on_change: None,
            pending_command: None,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(false)),
            pending_close: false,
            disabled: false,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            typography: None,
            box_h: 0.0,
            scale: 1.0,
            focused: false,
            focus_visible: false,
            hovered: false,
            pressed: false,
            tokens: ThemeTokens::DEFAULT,
            layout_generation: None,
        }
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 为什么不给默认值：语义里曾经写 `format!("… {}", self.id)`，于是读屏器把
    /// **内部 id** 念给用户听（真机 UIA 验收抓到的缺陷之一）。组件编不出人话，
    /// 就该留空让使用方补 —— 空名字比"念实现细节"好。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 未选中任何项目时显示的占位文本（默认 `"请选择"`）。
    ///
    /// 只影响未选择状态下的显示文字与语义值；选中项目后始终显示当前项。
    /// 空字符串表示不显示占位提示。切换占位文本不会改变候选项或选中下标。
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = text.into();
        self
    }

    /// 预选中项。
    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.selected = index.filter(|i| *i < self.items.len());
        self
    }

    /// 选中项变化时发出的命令（参数 `{"index": usize}`）。
    ///
    /// 这是历史名称，等价于 [`ComboBox::change_command`]；两者写同一个槽位，
    /// 后调用者覆盖先调用者。
    pub fn command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 选中项变化命令（参数 `{"index": usize}`）。
    pub fn change_command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 选中项变化回调：参数为新的下标。
    ///
    /// 初始 `.selected(...)`、程序化读取和同值重选不会触发；弹层选择、
    /// 闭合态键盘 `↑` / `↓` 以及无障碍 `select` 动作共享同一通知出口。
    pub fn on_change(mut self, f: impl FnMut(usize) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// **覆盖容器型表面**（背景 / 描边 / 圆角）。
    ///
    /// 注意：语义色（如 switch 轨道、error 红、empty 灰）**不**由它覆盖 ——
    /// 那些走 `Theme`，否则会破坏 DARK/LIGHT 自适应。
    pub fn style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 闭合框的当前值与弹出列表的选项文字都会走 styled 度量/绘制 hook；文字颜色
    /// 仍来自控件主题状态（占位符保持 muted）。与 `TextLabel::typography` 采用
    /// 同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 运行时设置禁用状态。
    ///
    /// 返回 `true` 仅表示状态确实发生变化。禁用会清除悬停、按压、焦点与
    /// 拖动状态，但保留当前选中项；若列表正打开，会安排下一次 `Tick`
    /// 请求关闭浮层（本方法没有 `EventCtx`，不能当场提交关闭请求）。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.hovered = false;
            self.pressed = false;
            if self.open.get() {
                self.open.set(false);
                self.pending_close = true;
            }
        }
        true
    }

    /// 当前是否禁用。
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// 当前选中项。
    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    /// 浮层 id（`push_popup` 用它去重）。
    fn popup_id(&self) -> String {
        format!("{}-list", self.id)
    }

    /// 闭合框矩形。
    fn box_rect(&self) -> Rect {
        let scale = normalized_scale(self.scale);
        let fallback = self.tokens.control.height.max(0.0) * scale;
        let measured = if self.box_h.is_finite() && self.box_h > 0.0 {
            self.box_h
        } else {
            fallback
        };
        Rect::new(
            self.rect.x,
            self.rect.y,
            self.rect.w,
            measured.max(fallback).min(self.rect.h.max(0.0)),
        )
    }

    /// opt-in Typography 下的闭合框高度：不低于主题控件高度，并容纳 styled
    /// 行高与上下内边距。
    fn content_box_height(&self, m: &dyn TextMetrics) -> f32 {
        let scale = normalized_scale(m.scale());
        let tokens = m.theme_tokens();
        let base = tokens.control.height.max(0.0) * scale;
        match &self.typography {
            Some(typography) => {
                let line_h = m.line_height_styled(typography);
                let line_h = if line_h.is_finite() {
                    line_h.max(0.0)
                } else {
                    0.0
                };
                base.max(line_h + 2.0 * tokens.control.padding_y.max(0.0) * scale)
            }
            None => base,
        }
    }

    /// 当前度量身份变化时同步闭合框高度，避免绘制/点击仍落在旧几何上。
    fn sync_layout_metrics(&mut self, m: &dyn TextMetrics) {
        let scale = normalized_scale(m.scale());
        let tokens = m.theme_tokens();
        let generation = m.font_generation();
        if self.scale != scale
            || self.tokens != tokens
            || self.layout_generation != Some(generation)
        {
            self.scale = scale;
            self.tokens = tokens;
            self.box_h = self.content_box_height(m);
            self.layout_generation = Some(generation);
        }
    }

    /// 当前显示的文字。
    fn display_text(&self) -> &str {
        self.selected
            .and_then(|i| self.items.get(i))
            .map(String::as_str)
            .unwrap_or(self.placeholder.as_str())
    }

    /// 请求打开下拉列表。
    fn open_list(&mut self, ctx: &mut EventCtx) {
        if self.disabled || self.items.is_empty() || self.open.get() {
            return;
        }
        let scale = normalized_scale(self.scale);
        let anchor = self.box_rect();
        let gap = self.tokens.spacing.xs.max(0.0) * scale;
        let viewport_h = ctx.viewport.h.max(0.0);
        let below = (viewport_h - anchor.bottom() - gap).max(0.0);
        let above = (anchor.y - gap).max(0.0);
        let row_h = self.tokens.control.height.max(1.0) * scale;
        let pad = self.tokens.spacing.xs.max(0.0) * scale;
        let min_popup_h = (row_h + pad * 2.0).min(viewport_h);
        let max_height = below.max(above).max(min_popup_h);
        self.open.set(true);
        let list = ComboList {
            id: self.popup_id(),
            label: self.label.clone(),
            items: self.items.clone(),
            selected: self.selected,
            shared: self.shared.clone(),
            open: self.open.clone(),
            // 初始高亮 = 当前选中项（没有则 0）
            highlight: self.selected.unwrap_or(0),
            scroll: 0,
            width: anchor.w.max(LIST_MIN_W * scale),
            max_height,
            scale,
            tokens: self.tokens,
            typography: self.typography.clone(),
            measured_row_h: 0.0,
            layout_generation: None,
            rect: Rect::ZERO,
            hover: None,
            pressed: None,
            bar_dragging: false,
            bar_grab: 0.0,
            bar_hovered: false,
        };
        ctx.request_popup_following(Box::new(move || Box::new(list)), self.id.clone(), anchor);
    }

    /// 关闭下拉列表；返回是否确实有打开的浮层需要关闭。
    fn close_list(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.open.get() {
            return false;
        }
        self.open.set(false);
        ctx.request_close_popup(self.popup_id());
        true
    }

    /// 选中项发生变化的唯一出口：先回调，再准备命令。
    fn notify_change(&mut self, index: usize) {
        if let Some(cb) = self.on_change.as_mut() {
            cb(index);
        }
        if let Some(cmd) = self.command.as_ref() {
            let args = y901_ui::json::Json::obj().set("index", index as i32);
            self.pending_command = Some(crate::command_with_args(cmd, args));
        }
    }

    /// 写入新的选中项；返回 true = 值真的变了。
    ///
    /// **同值不重复通知**：三态列表里"又选了当前项"很常见，若每次都发
    /// `select`，应用会收到一串重复事件（幂等但噪音大，而且上位机可能把它
    /// 当成"用户确实改了"）。
    fn select_index(&mut self, index: usize) -> bool {
        if index >= self.items.len() || self.selected == Some(index) {
            return false;
        }
        self.selected = Some(index);
        self.notify_change(index);
        true
    }

    /// 把 popup 回传的选中项落库；返回 true = 有变化（需要重绘）。
    fn absorb_shared(&mut self) -> bool {
        let Some(index) = self.shared.take() else {
            return false;
        };
        self.select_index(index)
    }

    /// 发出由 `absorb_shared` / 键盘选择准备好的命令。
    fn emit_pending_command(&mut self, ctx: &mut EventCtx) {
        if let Some(cmd) = self.pending_command.take() {
            ctx.emit_command(cmd);
        }
    }

    fn flush_pending_popup(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.pending_close {
            return false;
        }
        self.pending_close = false;
        ctx.request_close_popup(self.popup_id());
        true
    }
}

impl Widget for ComboBox {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"下拉框"（配色仍走 text_input 槽，见 `Theme::slot`）。
        Role::COMBOBOX
    }

    fn focusable(&self) -> bool {
        !self.disabled && !self.items.is_empty()
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.sync_layout_metrics(m);
        let height = self.box_h;
        c.constrain(Size::new(c.max.w, height))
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

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    /// 需要每帧 `Tick`：用来**吸收 popup 回传的选中项**
    /// （popup 与父组件不共享状态，只能靠共享单元 + Tick 同步）。
    fn wants_tick(&self) -> bool {
        self.open.get() || self.shared.get().is_some() || self.pending_close
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if ctx.scale().is_finite() && ctx.scale() > 0.0 {
            let scale = ctx.scale();
            if self.scale != scale {
                self.scale = scale;
                self.layout_generation = None;
            }
        }

        if matches!(event, UiEvent::Focus(false)) {
            let changed = self.focused || self.focus_visible || self.hovered || self.pressed;
            self.focused = false;
            self.focus_visible = false;
            self.hovered = false;
            if self.pressed {
                self.pressed = false;
                ctx.release_pointer_capture();
            }
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }

        let flushed_close = matches!(event, UiEvent::Tick) && self.flush_pending_popup(ctx);
        if self.disabled {
            if matches!(event, UiEvent::Focus(true)) {
                self.focused = false;
                self.focus_visible = false;
                self.hovered = false;
                self.pressed = false;
                ctx.veto_focus();
                return EventResult::Handled;
            }
            return if flushed_close {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }

        let mut focus_changed = false;
        if matches!(event, UiEvent::Focus(true)) {
            let visible = ctx.is_focus_visible();
            focus_changed = !self.focused || self.focus_visible != visible;
            self.focused = true;
            self.focus_visible = visible;
        }

        let mut selection_changed = false;
        if matches!(
            event,
            UiEvent::Focus(true) | UiEvent::Tick | UiEvent::MouseUp { .. }
        ) {
            selection_changed = self.absorb_shared();
            self.emit_pending_command(ctx);
        }

        // 先吸收 popup 的选中结果。**焦点恢复必须包含在内**：浮层关闭时
        // `close_popup` 会把焦点还给 ComboBox，这是最常见、也最及时的时机；
        // 只靠 Tick 会让选中值多等一帧，键盘用户会先看到旧值。
        if selection_changed && matches!(event, UiEvent::Focus(true) | UiEvent::Tick) {
            return EventResult::Redraw;
        }
        if flushed_close {
            return EventResult::Redraw;
        }

        match event {
            // **闭合态键盘**：↑↓ 直接改选中（不打开列表），Enter 打开列表。
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } => {
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                let n = self.items.len();
                if repeat && !key.is_repeatable() {
                    return EventResult::Handled;
                }
                let changed = match key {
                    y901_ui::Key::Enter | y901_ui::Key::Char(' ') if n > 0 => {
                        self.open_list(ctx);
                        return EventResult::Redraw;
                    }
                    y901_ui::Key::Down if n > 0 => {
                        let next = match self.selected {
                            Some(index) => (index + 1).min(n - 1),
                            None => 0,
                        };
                        self.select_index(next)
                    }
                    y901_ui::Key::Up if n > 0 => {
                        let next = match self.selected {
                            Some(index) => index.saturating_sub(1),
                            None => n - 1,
                        };
                        self.select_index(next)
                    }
                    y901_ui::Key::Escape if self.open.get() => {
                        self.close_list(ctx);
                        return EventResult::Redraw;
                    }
                    _ => false,
                };
                if changed {
                    self.emit_pending_command(ctx);
                    return EventResult::Redraw;
                }
                EventResult::Ignored
            }
            UiEvent::Focus(_) => {
                if focus_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.box_rect().contains(*pos) => {
                ctx.request_focus(self.id.clone());
                self.focus_visible = false;
                self.hovered = true;
                self.pressed = true;
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let hovered = self.box_rect().contains(*pos);
                if hovered == self.hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                let was_active = self.hovered || self.pressed;
                self.hovered = false;
                if self.pressed {
                    self.pressed = false;
                    ctx.release_pointer_capture();
                }
                if was_active {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp { pos, button, .. } => {
                if *button != y901_ui::MouseButton::Left {
                    return if selection_changed {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    };
                }
                let was_pressed = self.pressed;
                self.pressed = false;
                let inside = self.box_rect().contains(*pos);
                self.hovered = inside;
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                if was_pressed && inside {
                    ctx.request_focus(self.id.clone());
                    self.open_list(ctx);
                    EventResult::Redraw
                } else if was_pressed || selection_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, .. }
                if name == "click" || name == "select" || name == "expand" =>
            {
                if self.items.is_empty() {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                self.open_list(ctx);
                EventResult::Redraw
            }
            UiEvent::Action { name, .. } if name == "collapse" => {
                if self.items.is_empty() {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                if self.close_list(ctx) {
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
        {
            let metrics: &dyn TextMetrics = &*ctx;
            self.sync_layout_metrics(metrics);
        }
        let scale = normalized_scale(self.scale);
        let tokens = self.tokens;
        let (box_bg, box_border, text_fg, muted) = {
            let theme = ctx.theme();
            let input = theme.style(
                Role::TEXT_INPUT,
                if self.disabled {
                    State::Disabled
                } else if self.pressed {
                    State::Pressed
                } else if self.focused {
                    State::Focused
                } else if self.hovered {
                    State::Hovered
                } else {
                    State::Normal
                },
            );
            (
                input.bg,
                input.border,
                if self.disabled {
                    input.fg
                } else {
                    theme.style(Role::TEXT, State::Normal).fg
                },
                theme.muted_text_color(),
            )
        };
        let b = self.box_rect();
        let theme_radius = tokens.radius.md.max(0.0) * scale;
        let radius = self
            .style
            .map(|style| {
                if style.radius.is_finite() {
                    style.radius.max(0.0)
                } else {
                    theme_radius
                }
            })
            .unwrap_or(theme_radius);
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        if let Some(style) = self.style {
            if style.has_bg() {
                style.paint_bg(ctx, b);
            } else if radius > 0.0 {
                ctx.fill_round_rect(b, box_bg, radius);
            } else {
                ctx.fill_rect(b, box_bg);
            }
            style.paint_border(ctx, b);
        } else {
            ctx.fill_round_rect(b, box_bg, radius);
            ctx.stroke_round_rect(b, box_border, tokens.border.width.max(0.0) * scale, radius);
        }

        // **占位符不能和选中值同色**：未选中时 `display_text()` 返回
        // 占位提示，那是"还没选"的语义，应用 muted；选中后才用 text fg。
        // 之前两者共用 `text_fg`，于是占位提示和真正的值看上去一样。
        let is_placeholder = self.selected.is_none();
        let text_color = if self.disabled {
            text_fg
        } else if is_placeholder {
            muted
        } else {
            text_fg
        };
        let arrow_color = if self.disabled { text_fg } else { muted };
        let style = match &self.typography {
            Some(typography) => crate::style::typography_text_style(typography, text_color),
            None => TextStyle::fg(text_color),
        };
        let pad = tokens.control.padding_x.max(0.0) * scale;
        let icon_size = tokens.control.icon_size.max(0.0) * scale;
        let icon_reserve = icon_size + tokens.control.gap.max(0.0) * scale;
        let text_width = (b.w - pad * 2.0 - icon_reserve).max(0.0);
        let line_h = match &self.typography {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&style),
        };
        let ty = b.y + (b.h - line_h) * 0.5;
        ctx.push_clip(Rect::new(b.x + pad, b.y, text_width, b.h));
        match &self.typography {
            Some(typography) => {
                ctx.draw_text_styled(
                    Pos::new(b.x + pad, ty),
                    self.display_text(),
                    &style,
                    typography,
                );
            }
            None => {
                ctx.draw_text(Pos::new(b.x + pad, ty), self.display_text(), &style);
            }
        }
        ctx.pop_clip();

        // **几何画箭头**，不用 `▾`：字体缺这个字形时 draw_text 会静默什么都不画
        // （示例应用真机跑时箭头消失过）。几何绘制不依赖字体、任何 DPI 都清晰。
        let tri = (icon_size * 0.5).max(4.0 * scale);
        let icon_center_x = b.right() - pad - icon_size * 0.5;
        crate::triangle::draw_triangle(
            ctx,
            icon_center_x - tri * 0.5,
            b.y + (b.h - tri) * 0.5,
            tri,
            true,
            arrow_color,
        );
        if self.focused && self.focus_visible && !self.disabled {
            match self.style {
                Some(style) if style.focus_border.is_some() => {
                    style.paint_focus(ctx, b, true);
                }
                _ => crate::style::paint_focus_ring(ctx, b, radius),
            }
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let actionable = !self.disabled && !self.items.is_empty();
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.display_text().to_string())
            .expanded(self.open.get())
            .prop("items", self.items.len().to_string())
            .focused(self.focused)
            .disabled(self.disabled);
        if !self.items.is_empty() {
            semantics = semantics.has_popup(PopupKind::Listbox);
        }
        if actionable {
            semantics = semantics
                .action("select")
                .action("expand")
                .action("collapse");
        }
        if self.open.get() && !self.items.is_empty() {
            semantics = semantics.controls(self.popup_id());
        }
        semantics
    }
}

/// **私有**：ComboBox 弹出的列表（由 popup 层承载，因此不受父容器裁剪）。
struct ComboList {
    id: String,
    label: String,
    items: Vec<String>,
    selected: Option<usize>,
    shared: Rc<Cell<Option<usize>>>,
    open: Rc<Cell<bool>>,
    /// 高亮项（键盘 ↑↓ 移动，**到边界停住**）。
    highlight: usize,
    /// 首个可见项下标（固定行高，按行滚动）。
    scroll: usize,
    width: f32,
    /// 视口可用高度；`INFINITY` 表示不额外限制（直接构造/测试）。
    max_height: f32,
    rect: Rect,
    hover: Option<usize>,
    pressed: Option<usize>,
    bar_dragging: bool,
    bar_grab: f32,
    bar_hovered: bool,
    scale: f32,
    tokens: ThemeTokens,
    /// 从父 `ComboBox` 继承的 opt-in Typography 样式；`None` 走旧路径。
    typography: Option<TypographyStyle>,
    /// 最近一次 measure/arrange 得到的 styled 行高（已含 DPI 缩放）。
    /// `0` 表示未设置 typography 或尚未测量，行高回退到 `control.height * scale`。
    measured_row_h: f32,
    /// 最近一次布局消费的字体 generation；render-only 换字体时据此重建行高。
    layout_generation: Option<FontGeneration>,
}

impl ComboList {
    fn row_h(&self) -> f32 {
        let base = self.tokens.control.height.max(1.0) * normalized_scale(self.scale);
        if self.measured_row_h.is_finite() && self.measured_row_h > 0.0 {
            base.max(self.measured_row_h)
        } else {
            base
        }
    }

    /// opt-in Typography 下的行高：styled 行高 + 上下内边距（不小于主题控件高度，
    /// 由 [`ComboList::row_h`] 取最大值）。
    fn styled_row_h(&self, m: &dyn TextMetrics) -> f32 {
        let Some(typography) = &self.typography else {
            return 0.0;
        };
        let line_h = m.line_height_styled(typography);
        let line_h = if line_h.is_finite() {
            line_h.max(0.0)
        } else {
            0.0
        };
        line_h + 2.0 * self.tokens.control.padding_y.max(0.0) * normalized_scale(self.scale)
    }

    fn sync_layout_metrics(&mut self, m: &dyn TextMetrics) -> bool {
        let scale = normalized_scale(m.scale());
        let tokens = m.theme_tokens();
        let generation = m.font_generation();
        if self.scale == scale
            && self.tokens == tokens
            && self.layout_generation == Some(generation)
        {
            return false;
        }
        self.scale = scale;
        self.tokens = tokens;
        self.measured_row_h = self.styled_row_h(m);
        self.layout_generation = Some(generation);
        true
    }

    fn pad(&self) -> f32 {
        self.tokens.spacing.xs.max(0.0) * normalized_scale(self.scale)
    }

    fn total_content_h(&self) -> f32 {
        self.items.len() as f32 * self.row_h() + self.pad() * 2.0
    }

    fn inner_rect(&self) -> Rect {
        let pad = self.pad();
        Rect::new(
            self.rect.x + pad,
            self.rect.y + pad,
            (self.rect.w - pad * 2.0).max(0.0),
            (self.rect.h - pad * 2.0).max(0.0),
        )
    }

    fn visible_count(&self) -> usize {
        if self.items.is_empty() {
            return 0;
        }
        let capacity = ((self.inner_rect().h / self.row_h()).floor() as usize).max(1);
        self.items.len().min(capacity)
    }

    fn max_scroll(&self) -> usize {
        self.items.len().saturating_sub(self.visible_count())
    }

    fn visible_range(&self) -> std::ops::Range<usize> {
        let start = self.scroll.min(self.items.len());
        let count = self.visible_count();
        start..(start + count).min(self.items.len())
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.min(self.max_scroll());
    }

    fn ensure_highlight_visible(&mut self) {
        if self.items.is_empty() {
            self.highlight = 0;
            self.scroll = 0;
            return;
        }
        self.highlight = self.highlight.min(self.items.len() - 1);
        let visible = self.visible_count().max(1);
        if self.highlight < self.scroll {
            self.scroll = self.highlight;
        } else if self.highlight >= self.scroll + visible {
            self.scroll = self.highlight + 1 - visible;
        }
        self.clamp_scroll();
    }

    fn set_scroll(&mut self, scroll: usize) -> bool {
        let next = scroll.min(self.max_scroll());
        if next == self.scroll {
            return false;
        }
        self.scroll = next;
        true
    }

    /// 第 i 项矩形（与闭合框的位置无关：popup 层会按 anchor 摆放整块）。
    fn item_rect(&self, i: usize) -> Rect {
        let delta = i as isize - self.scroll as isize;
        Rect::new(
            self.rect.x,
            self.rect.y + self.pad() + delta as f32 * self.row_h(),
            self.rect.w,
            self.row_h(),
        )
    }

    fn scrollbar_rect(&self) -> Option<Rect> {
        if self.items.len() <= self.visible_count() {
            return None;
        }
        let scale = normalized_scale(self.scale);
        let width = (SCROLLBAR_W * scale).min(self.inner_rect().w.max(0.0));
        if width <= 0.0 || self.inner_rect().h <= 0.0 {
            return None;
        }
        Some(Rect::new(
            self.rect.right() - SCROLLBAR_INSET * scale - width,
            self.rect.y + self.pad(),
            width,
            self.inner_rect().h,
        ))
    }

    fn reserved_bar_width(&self) -> f32 {
        if self.scrollbar_rect().is_none() {
            0.0
        } else {
            (SCROLLBAR_W + SCROLLBAR_INSET + self.tokens.spacing.xs.max(0.0))
                * normalized_scale(self.scale)
        }
    }

    fn scrollbar_thumb_height(&self, track: Rect) -> f32 {
        let visible = self.visible_count() as f32;
        let total = self.items.len().max(1) as f32;
        (track.h * (visible / total))
            .max(SCROLLBAR_MIN_THUMB * normalized_scale(self.scale))
            .min(track.h)
    }

    fn scrollbar_thumb(&self) -> Option<Rect> {
        let track = self.scrollbar_rect()?;
        let thumb_h = self.scrollbar_thumb_height(track);
        let max_scroll = self.max_scroll();
        let travel = (track.h - thumb_h).max(0.0);
        let y = if max_scroll == 0 {
            track.y
        } else {
            track.y + travel * (self.scroll as f32 / max_scroll as f32)
        };
        Some(Rect::new(track.x, y, track.w, thumb_h))
    }

    fn scrollbar_offset_for_y(&self, y: f32, grab: f32) -> usize {
        let Some(track) = self.scrollbar_rect() else {
            return self.scroll;
        };
        let thumb_h = self.scrollbar_thumb_height(track);
        let travel = (track.h - thumb_h).max(0.0);
        if travel <= 0.0 {
            return 0;
        }
        let top = (y - grab).clamp(track.y, track.y + travel);
        let ratio = (top - track.y) / travel;
        ((ratio * self.max_scroll() as f32).round() as usize).min(self.max_scroll())
    }

    fn index_at(&self, pos: Pos) -> Option<usize> {
        if !self.inner_rect().contains(pos) {
            return None;
        }
        if self.scrollbar_rect().is_some_and(|bar| bar.contains(pos)) {
            return None;
        }
        self.visible_range()
            .find(|index| self.item_rect(*index).contains(pos))
    }

    fn close(&mut self, ctx: &mut EventCtx) -> EventResult {
        if !self.open.get() {
            return EventResult::Ignored;
        }
        self.open.set(false);
        ctx.request_close_popup(self.id.clone());
        EventResult::Relayout
    }

    fn commit(&mut self, ctx: &mut EventCtx, index: usize) -> EventResult {
        if !self.open.get() || index >= self.items.len() {
            return EventResult::Ignored;
        }
        self.shared.set(Some(index));
        self.close(ctx)
    }

    fn scroll_by_delta(&mut self, delta: f32) -> EventResult {
        if !delta.is_finite() || delta == 0.0 {
            return EventResult::Ignored;
        }
        let rows = (delta.abs() / self.row_h().max(1.0)).ceil().max(1.0) as usize;
        let next = if delta < 0.0 {
            self.scroll.saturating_add(rows)
        } else {
            self.scroll.saturating_sub(rows)
        };
        if self.set_scroll(next) {
            EventResult::Redraw
        } else {
            EventResult::Ignored
        }
    }
}

impl Widget for ComboList {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::LISTBOX
    }

    fn focusable(&self) -> bool {
        self.open.get() && !self.items.is_empty()
    }

    fn is_open(&self) -> bool {
        self.open.get()
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        _c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.sync_layout_metrics(m);
        let natural = self.total_content_h();
        let max_height = if self.max_height.is_finite() {
            self.max_height.max(0.0)
        } else {
            natural
        };
        Size::new(self.width.max(0.0), natural.min(max_height))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.sync_layout_metrics(m);
        self.clamp_scroll();
        self.ensure_highlight_visible();
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        crate::style::popup_ink_overflow(metrics, self.typography.as_ref())
    }

    fn cursor_at(&self, pos: Pos) -> y901_ui::Cursor {
        if self.scrollbar_rect().is_some_and(|bar| bar.contains(pos)) {
            if self.bar_dragging {
                y901_ui::Cursor::Grab
            } else {
                y901_ui::Cursor::Pointer
            }
        } else if self.index_at(pos).is_some() {
            y901_ui::Cursor::Pointer
        } else {
            y901_ui::Cursor::Default
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = None;
        self.bar_dragging = false;
        self.bar_grab = 0.0;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if !self.open.get() {
            return EventResult::Ignored;
        }
        if ctx.scale().is_finite() && ctx.scale() > 0.0 {
            let scale = normalized_scale(ctx.scale());
            if self.scale != scale {
                self.scale = scale;
                self.layout_generation = None;
                self.clamp_scroll();
                self.ensure_highlight_visible();
            }
        }

        if let UiEvent::Action { name, args } = event {
            if name == "select" {
                let Some(index) = crate::action_arg_index(args, self.items.len()) else {
                    return EventResult::Ignored;
                };
                return self.commit(ctx, index);
            }
        }

        // **键盘：** Esc 关闭（不改选中）、↑↓ 移动高亮（到边界**停住**）、Enter 确认。
        if let UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } = event {
            let repeat = matches!(event, UiEvent::KeyRepeat { .. });
            if repeat && !key.is_repeatable() {
                return EventResult::Handled;
            }
            match key {
                y901_ui::Key::Escape => return self.close(ctx),
                y901_ui::Key::Up => {
                    let next = self.highlight.saturating_sub(1);
                    if next != self.highlight {
                        self.highlight = next;
                        self.ensure_highlight_visible();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                y901_ui::Key::Down => {
                    let last = self.items.len().saturating_sub(1);
                    let next = (self.highlight + 1).min(last);
                    if next != self.highlight {
                        self.highlight = next;
                        self.ensure_highlight_visible();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                y901_ui::Key::Home => {
                    if self.items.is_empty() {
                        return EventResult::Ignored;
                    }
                    if self.highlight == 0 {
                        return EventResult::Handled;
                    }
                    self.highlight = 0;
                    self.ensure_highlight_visible();
                    return EventResult::Redraw;
                }
                y901_ui::Key::End => {
                    let Some(last) = self.items.len().checked_sub(1) else {
                        return EventResult::Ignored;
                    };
                    if self.highlight == last {
                        return EventResult::Handled;
                    }
                    self.highlight = last;
                    self.ensure_highlight_visible();
                    return EventResult::Redraw;
                }
                y901_ui::Key::PageUp => {
                    if self.items.is_empty() {
                        return EventResult::Ignored;
                    }
                    let page = self.visible_count().max(1);
                    let next = self.highlight.saturating_sub(page);
                    if next == self.highlight {
                        return EventResult::Handled;
                    }
                    self.highlight = next;
                    self.ensure_highlight_visible();
                    return EventResult::Redraw;
                }
                y901_ui::Key::PageDown => {
                    if self.items.is_empty() {
                        return EventResult::Ignored;
                    }
                    let page = self.visible_count().max(1);
                    let next = (self.highlight.saturating_add(page)).min(self.items.len() - 1);
                    if next == self.highlight {
                        return EventResult::Handled;
                    }
                    self.highlight = next;
                    self.ensure_highlight_visible();
                    return EventResult::Redraw;
                }
                y901_ui::Key::Enter | y901_ui::Key::Char(' ') => {
                    if self.highlight < self.items.len() {
                        return self.commit(ctx, self.highlight);
                    }
                    return EventResult::Ignored;
                }
                _ => return EventResult::Ignored,
            }
        }

        match event {
            UiEvent::Wheel { delta, .. } => self.scroll_by_delta(*delta),
            UiEvent::Scroll { delta, .. } => self.scroll_by_delta(delta.y),
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self
                .scrollbar_rect()
                .is_some_and(|track| track.contains(*pos)) =>
            {
                let Some(thumb) = self.scrollbar_thumb() else {
                    return EventResult::Ignored;
                };
                let grab = if thumb.contains(*pos) {
                    pos.y - thumb.y
                } else {
                    thumb.h * 0.5
                };
                self.bar_grab = grab;
                self.bar_dragging = true;
                self.bar_hovered = true;
                self.hover = None;
                ctx.set_pointer_capture(self.id.clone());
                let next = self.scrollbar_offset_for_y(pos.y, grab);
                if self.set_scroll(next) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some(index) = self.index_at(*pos) else {
                    return EventResult::Ignored;
                };
                self.pressed = Some(index);
                self.highlight = index;
                self.hover = Some(index);
                self.bar_hovered = false;
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } if self.bar_dragging => {
                self.bar_hovered = self
                    .scrollbar_rect()
                    .is_some_and(|track| track.contains(*pos));
                let next = self.scrollbar_offset_for_y(pos.y, self.bar_grab);
                if self.set_scroll(next) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseUp { button, .. } if self.bar_dragging => {
                if *button != y901_ui::MouseButton::Left {
                    return EventResult::Ignored;
                }
                self.bar_dragging = false;
                self.bar_grab = 0.0;
                ctx.release_pointer_capture();
                EventResult::Redraw
            }
            UiEvent::MouseLeave if self.bar_dragging => EventResult::Handled,
            UiEvent::MouseMove { pos } => {
                let over_bar = self
                    .scrollbar_rect()
                    .is_some_and(|track| track.contains(*pos));
                let hover = if over_bar { None } else { self.index_at(*pos) };
                if self.bar_hovered == over_bar && self.hover == hover {
                    return EventResult::Ignored;
                }
                self.bar_hovered = over_bar;
                self.hover = hover;
                EventResult::Redraw
            }
            UiEvent::MouseLeave => {
                let changed = self.hover.is_some() || self.pressed.is_some() || self.bar_hovered;
                self.hover = None;
                self.bar_hovered = false;
                if self.pressed.take().is_some() {
                    ctx.release_pointer_capture();
                }
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp { pos, button, .. } => {
                if *button != y901_ui::MouseButton::Left {
                    return EventResult::Ignored;
                }
                let Some(index) = self.pressed.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                let inside = self.visible_range().contains(&index)
                    && self.item_rect(index).contains(*pos)
                    && !self
                        .scrollbar_rect()
                        .is_some_and(|track| track.contains(*pos));
                if inside {
                    self.commit(ctx, index)
                } else {
                    EventResult::Redraw
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let metrics_changed = {
            let metrics: &dyn TextMetrics = &*ctx;
            self.sync_layout_metrics(metrics)
        };
        if metrics_changed {
            self.clamp_scroll();
            self.ensure_highlight_visible();
        }
        let scale = normalized_scale(self.scale);
        let tokens = self.tokens;
        let scroll_state = if self.bar_dragging {
            State::Pressed
        } else if self.bar_hovered {
            State::Hovered
        } else {
            State::Normal
        };
        let (
            bg,
            border,
            text_fg,
            zebra_bg,
            hover_bg,
            selected_bg,
            pressed_bg,
            focused_bg,
            focused_border,
            scrollbar_track,
            scrollbar_thumb,
        ) = {
            let theme = ctx.theme();
            let input = theme.style(Role::TEXT_INPUT, State::Normal);
            let item_normal = theme.style(Role::LIST_ITEM, State::Normal);
            let item_hover = theme.style(Role::LIST_ITEM, State::Hovered);
            let item_selected = theme.style(Role::LIST_ITEM, State::Selected);
            let item_pressed = theme.style(Role::LIST_ITEM, State::Pressed);
            let item_focused = theme.style(Role::LIST_ITEM, State::Focused);
            let scrollbar = theme.style(Role::SCROLLBAR, scroll_state);
            (
                input.bg,
                input.border,
                item_normal.fg,
                item_normal.blend_toward(item_hover, 0.35).bg,
                item_hover.bg,
                item_selected.bg,
                item_pressed.bg,
                item_focused.bg,
                item_focused.border,
                theme.style(Role::SCROLLBAR, State::Normal).bg,
                scrollbar.bg,
            )
        };
        let radius = tokens.radius.lg.max(0.0) * scale;
        let border_width = tokens.border.width.max(0.0) * scale;
        crate::style::paint_popup_shadow(ctx, self.rect, radius);
        ctx.fill_round_rect(self.rect, bg, radius);
        let inner = self.inner_rect();
        let text_right = inner.right() - self.reserved_bar_width();
        let highlight_width = tokens.border.emphasis.max(0.0) * scale;
        ctx.push_clip(inner);
        for i in self.visible_range() {
            let r = self.item_rect(i);
            let highlighted = i == self.highlight;
            let fill = if self.selected == Some(i) {
                Some(selected_bg)
            } else if self.pressed == Some(i) {
                Some(pressed_bg)
            } else if self.hover == Some(i) {
                Some(hover_bg)
            } else if highlighted {
                Some(focused_bg)
            } else if i % 2 == 1 {
                Some(zebra_bg)
            } else {
                None
            };
            if let Some(color) = fill {
                ctx.fill_rect(r, color);
            }
            if highlighted && highlight_width > 0.0 {
                let inset = highlight_width * 0.5;
                ctx.stroke_rect(
                    Rect::new(
                        r.x + inset,
                        r.y + inset,
                        (r.w - highlight_width).max(0.0),
                        (r.h - highlight_width).max(0.0),
                    ),
                    focused_border,
                    highlight_width,
                );
            }
            let style = match &self.typography {
                Some(typography) => crate::style::typography_text_style(typography, text_fg),
                None => TextStyle::fg(text_fg),
            };
            let line_h = match &self.typography {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&style),
            };
            let ly = r.y + (r.h - line_h) * 0.5;
            let text_x = r.x + self.pad();
            let text_width = (text_right - text_x).max(0.0);
            ctx.push_clip(Rect::new(text_x, r.y, text_width, r.h));
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(Pos::new(text_x, ly), &self.items[i], &style, typography);
                }
                None => {
                    ctx.draw_text(Pos::new(text_x, ly), &self.items[i], &style);
                }
            }
            ctx.pop_clip();
        }
        ctx.pop_clip();
        if let Some(track) = self.scrollbar_rect() {
            if scrollbar_track.a > 0.0 {
                ctx.fill_rect(track, scrollbar_track);
            }
            if let Some(thumb) = self.scrollbar_thumb() {
                ctx.fill_round_rect(thumb, scrollbar_thumb, thumb.w * 0.5);
            }
        }
        ctx.stroke_round_rect(self.rect, border, border_width, radius);
    }

    fn semantics(&self) -> Semantics {
        let open = self.open.get();
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .prop("items", self.items.len().to_string());
        if open && !self.items.is_empty() {
            semantics = semantics.action_spec_named("select", y901_ui::InputKind::Number, "index");
        }
        if self.visible_range().contains(&self.highlight) {
            semantics = semantics.active_descendant(format!("{}#opt{}", self.id, self.highlight));
        }
        semantics
    }

    /// 弹层里的**每个选项**都要作为列表项进无障碍树。
    ///
    /// 为什么：浮层里的选项此前只是"画出来的文字"，无障碍树里只有容器的
    /// `items=N` —— 读屏器用户打开下拉框后**念不出任何选项**，
    /// 而键盘 `↑↓` 高亮的变化更是完全无反馈。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        if !self.open.get() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in self.visible_range() {
            let text = &self.items[i];
            let mut sem = Semantics::default()
                .exposed(true)
                .label(text.clone())
                .selected(self.selected == Some(i));
            sem = sem.action("select");
            // `highlight` 是键盘焦点在弹层里的位置；`selected` 是已经确认的选中项。
            if i == self.highlight {
                sem = sem.state("highlighted", true);
            }
            out.push(y901_ui::NodeInfo {
                id: format!("{}#opt{}", self.id, i),
                role: Role::OPTION,
                rect: self.item_rect(i),
                focused: false,
                semantics: sem,
                active_descendant: None,
                children: Vec::new(),
            });
        }
        out
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        if !self.open.get() {
            return None;
        }
        self.virtual_option(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if !self.open.get() {
            return None;
        }
        let index = self.virtual_option(target)?;
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "select" => {
                Some(UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::obj().set("index", index as i32),
                })
            }
            _ => None,
        }
    }
}

impl Drop for ComboList {
    fn drop(&mut self) {
        self.open.set(false);
    }
}

impl ComboList {
    /// 解析合成选项 id（`<id>#opt<index>`）。
    fn virtual_option(&self, target: &str) -> Option<usize> {
        let index: usize = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#opt")?
            .parse()
            .ok()?;
        self.visible_range().contains(&index).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typography_test_support::{expected_popup_shadow_overflow, GaussianShadowCall};
    use std::cell::{Cell, RefCell};
    use y901_ui::layout::LayoutCache;

    const BOX_H: f32 = ThemeTokens::DEFAULT.control.height;
    const ITEM_H: f32 = ThemeTokens::DEFAULT.control.height;
    const LIST_PAD: f32 = ThemeTokens::DEFAULT.spacing.xs;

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

    type RecordedGradient = (Rect, y901_ui::Color, y901_ui::Color, (f32, f32), f32);

    struct PaintRec {
        scale: f32,
        tokens: ThemeTokens,
        fills: RefCell<Vec<(Rect, y901_ui::Color)>>,
        round_fills: RefCell<Vec<(Rect, y901_ui::Color, f32)>>,
        gradients: RefCell<Vec<RecordedGradient>>,
        gaussian_shadows: RefCell<Vec<GaussianShadowCall>>,
        strokes: RefCell<Vec<(Rect, y901_ui::Color, f32)>>,
        round_strokes: RefCell<Vec<(Rect, y901_ui::Color, f32, f32)>>,
        texts: RefCell<Vec<(String, y901_ui::Color)>>,
        opacity_pushes: RefCell<Vec<f32>>,
        opacity_pops: Cell<u32>,
    }

    impl PaintRec {
        fn new(scale: f32) -> Self {
            Self::with_tokens(scale, ThemeTokens::DEFAULT)
        }

        fn with_tokens(scale: f32, tokens: ThemeTokens) -> Self {
            Self {
                scale,
                tokens,
                fills: RefCell::new(Vec::new()),
                round_fills: RefCell::new(Vec::new()),
                gradients: RefCell::new(Vec::new()),
                gaussian_shadows: RefCell::new(Vec::new()),
                strokes: RefCell::new(Vec::new()),
                round_strokes: RefCell::new(Vec::new()),
                texts: RefCell::new(Vec::new()),
                opacity_pushes: RefCell::new(Vec::new()),
                opacity_pops: Cell::new(0),
            }
        }
    }

    impl TextMetrics for PaintRec {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            self.tokens
        }
    }

    impl RenderCtx for PaintRec {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: y901_ui::Color) {
            self.fills.borrow_mut().push((rect, color));
        }

        fn stroke_rect(&mut self, rect: Rect, color: y901_ui::Color, width: f32) {
            self.strokes.borrow_mut().push((rect, color, width));
        }

        fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.texts.borrow_mut().push((text.to_string(), style.fg));
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn fill_round_rect(&mut self, rect: Rect, color: y901_ui::Color, radius: f32) {
            self.round_fills.borrow_mut().push((rect, color, radius));
        }

        fn fill_gaussian_shadow(
            &mut self,
            rect: Rect,
            color: y901_ui::Color,
            radius: f32,
            offset: (f32, f32),
            sigma: f32,
        ) {
            self.gaussian_shadows
                .borrow_mut()
                .push((rect, color, radius, offset, sigma));
        }

        fn fill_gradient_round_rect(
            &mut self,
            rect: Rect,
            from: y901_ui::Color,
            to: y901_ui::Color,
            dir: (f32, f32),
            radius: f32,
        ) {
            self.gradients
                .borrow_mut()
                .push((rect, from, to, dir, radius));
        }

        fn stroke_round_rect(
            &mut self,
            rect: Rect,
            color: y901_ui::Color,
            width: f32,
            radius: f32,
        ) {
            self.round_strokes
                .borrow_mut()
                .push((rect, color, width, radius));
        }

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_pushes.borrow_mut().push(opacity);
        }

        fn pop_opacity(&mut self) {
            self.opacity_pops.set(self.opacity_pops.get() + 1);
        }
    }

    #[test]
    fn click_box_requests_popup() {
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"]).selected(Some(1));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert!(ctx.popup_requests.is_empty());
        let down = cb.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(down, EventResult::Redraw);
        assert!(
            ctx.popup_requests.is_empty(),
            "按下闭合框只进入 pressed，不应立即弹出列表"
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("c".to_string())),
            "按下后应捕获指针，松开或拖出才提交/取消"
        );
        let r = cb.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(r, EventResult::Redraw);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "松开后应释放指针捕获"
        );
        assert_eq!(ctx.popup_requests.len(), 1, "点击闭合框应请求弹出列表");
        assert!(ctx.popup_requests[0].anchor.w > 0.0);
    }

    #[test]
    fn popup_writes_selection_back_to_combo() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b"])
            .command(y901_ui::Command::app(
                "combo_box:select",
                y901_ui::json::Json::Null,
            ))
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        // 模拟 popup 侧写入 index 1
        cb.shared.set(Some(1));
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Redraw);
        assert_eq!(cb.selected_index(), Some(1));
        assert_eq!(ctx.commands.len(), 1, "选中后应发出命令");
        assert_eq!(*seen.borrow(), vec![1], "选中后应回调恰好一次");
        // 第二次 Tick：已吸收，无变化
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert_eq!(ctx.commands.len(), 1, "选中后应发出命令");
        assert_eq!(*seen.borrow(), vec![1], "同值重选不应重复回调");
    }

    #[test]
    fn initial_selection_and_same_value_reselect_do_not_notify() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"])
            .selected(Some(1))
            .change_command(y901_ui::Command::app(
                "combo_box:select",
                y901_ui::json::Json::Null,
            ))
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        assert!(seen.borrow().is_empty(), "构造器预选不是用户变化");

        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        cb.shared.set(Some(1));
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert!(seen.borrow().is_empty());
        assert!(ctx.commands.is_empty());

        cb.shared.set(Some(2));
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Redraw);
        assert_eq!(*seen.borrow(), vec![2]);
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn keyboard_selection_notifies_once_and_stops_at_boundaries() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"])
            .selected(Some(0))
            .change_command(y901_ui::Command::app(
                "combo_box:select",
                y901_ui::json::Json::Null,
            ))
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(cb.selected_index(), Some(1));
        assert_eq!(*seen.borrow(), vec![1]);
        assert_eq!(ctx.commands.len(), 1, "键盘切换也应发出命令");

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(cb.selected_index(), Some(2));
        assert_eq!(*seen.borrow(), vec![1, 2]);
        assert_eq!(ctx.commands.len(), 2);

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Ignored,
            "到末项后不再变化"
        );
        assert_eq!(*seen.borrow(), vec![1, 2]);
        assert_eq!(ctx.commands.len(), 2, "边界按键不能重复发命令");

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(*seen.borrow(), vec![1, 2, 1]);
        assert_eq!(ctx.commands.len(), 3);
    }

    fn popup_list_with(
        selected: Option<usize>,
        n: usize,
        visible_rows: usize,
        max_height: f32,
        scale: f32,
        tokens: ThemeTokens,
    ) -> ComboList {
        let items: Vec<String> = (0..n).map(|i| format!("item{i}")).collect();
        let mut list = ComboList {
            id: "c-list".to_string(),
            label: "城市".to_string(),
            items,
            selected,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            highlight: selected.unwrap_or(0),
            scroll: 0,
            width: 200.0,
            max_height,
            rect: Rect::ZERO,
            hover: None,
            pressed: None,
            bar_dragging: false,
            bar_grab: 0.0,
            bar_hovered: false,
            scale,
            tokens,
            typography: None,
            measured_row_h: 0.0,
            layout_generation: None,
        };
        let metrics = PaintRec::with_tokens(scale, tokens);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let row_h = tokens.control.height.max(1.0) * scale;
        let pad = tokens.spacing.xs.max(0.0) * scale;
        list.arrange(
            Rect::new(0.0, 0.0, 200.0, visible_rows as f32 * row_h + pad * 2.0),
            &metrics,
            &mut cache,
        );
        list
    }

    /// 构造一个已布局的 ComboBox，并把它的列表弹出物取出来。
    fn popup_list(selected: Option<usize>, n: usize) -> ComboList {
        popup_list_with(selected, n, 3, f32::INFINITY, 1.0, ThemeTokens::DEFAULT)
    }

    fn key(k: y901_ui::Key) -> UiEvent {
        UiEvent::Key {
            key: k,
            modifiers: y901_ui::Modifiers::default(),
        }
    }

    fn mouse_down(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button,
            modifiers: y901_ui::Modifiers::default(),
        }
    }

    fn mouse_up(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button,
            modifiers: y901_ui::Modifiers::default(),
        }
    }

    #[test]
    fn escape_closes_without_changing_selection() {
        let mut list = popup_list(Some(1), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Escape)),
            EventResult::Relayout
        );
        assert_eq!(ctx.close_popup_requests.len(), 1, "Esc 应请求关闭浮层");
        assert_eq!(list.shared.get(), None, "Esc 不应改变选中");
    }

    #[test]
    fn down_moves_highlight_and_stops_at_bottom() {
        let mut list = popup_list(Some(0), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(list.highlight, 1);
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(list.highlight, 2);
        // 已到最后一项：再按不动（停住，不循环）
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Handled
        );
        assert_eq!(list.highlight, 2);
    }

    #[test]
    fn up_moves_highlight_and_stops_at_top() {
        let mut list = popup_list(Some(1), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(list.highlight, 0);
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Handled
        );
        assert_eq!(list.highlight, 0);
    }

    /// 键盘高亮**必须真的画在屏幕上**（旧实现只改字段，屏幕上看不出 Enter 会选谁）。
    ///
    /// 用第 3 行（下标 2，偶数行）做精确颜色与矩形断言：斑马纹只给奇数行上底色，
    /// 高亮既有独立的 `Focused` 底色，也有主题焦点描边。
    #[test]
    fn keyboard_highlight_is_actually_painted_on_an_even_row() {
        let mut list = popup_list_with(Some(0), 5, 5, f32::INFINITY, 1.0, ThemeTokens::DEFAULT);
        let mut arranged = EventCtx::new(None, Size::new(400.0, 400.0));
        let _ = list.event(&mut arranged, &key(y901_ui::Key::Down));
        let _ = list.event(&mut arranged, &key(y901_ui::Key::Down));
        assert_eq!(list.highlight, 2);
        let mut ctx = PaintRec::new(1.0);
        list.render(&mut ctx);
        let theme = y901_ui::Theme::DARK;
        let focused_bg = theme.style(Role::LIST_ITEM, State::Focused).bg;
        let focused_border = theme.style(Role::LIST_ITEM, State::Focused).border;
        let selected_bg = theme.style(Role::LIST_ITEM, State::Selected).bg;
        let highlight = list.item_rect(2);
        let other_even = list.item_rect(4);
        let fills = ctx.fills.borrow();
        assert!(
            fills
                .iter()
                .any(|(rect, color)| *rect == highlight && *color == focused_bg),
            "键盘高亮行必须使用 Focused 底色：{fills:?}"
        );
        assert!(
            fills
                .iter()
                .any(|(rect, color)| *rect == list.item_rect(0) && *color == selected_bg),
            "已选中项必须保持独立 Selected 底色"
        );
        assert!(
            !fills.iter().any(|(rect, _)| *rect == other_even),
            "未高亮的偶数行不应有行底色"
        );
        let strokes = ctx.strokes.borrow();
        let expected_ring = Rect::new(
            highlight.x + 1.0,
            highlight.y + 1.0,
            highlight.w - 2.0,
            highlight.h - 2.0,
        );
        assert!(
            strokes.iter().any(|(rect, color, width)| {
                *rect == expected_ring && *color == focused_border && *width == 2.0
            }),
            "键盘高亮行必须带主题强调描边：{strokes:?}"
        );
    }

    #[test]
    fn enter_commits_highlighted_item_and_closes() {
        let mut list = popup_list(Some(0), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        let _ = list.event(&mut ctx, &key(y901_ui::Key::Down));
        let _ = list.event(&mut ctx, &key(y901_ui::Key::Down));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Enter)),
            EventResult::Relayout
        );
        assert_eq!(list.shared.get(), Some(2), "应提交高亮项");
        assert_eq!(ctx.close_popup_requests.len(), 1);
    }

    #[test]
    fn exposes_select_action() {
        let cb = ComboBox::new("c", vec!["a", "b"]);
        let acts = cb.semantics().actions;
        assert!(
            acts.iter().any(|a| a.name == "select"),
            "combo_box 应暴露 select"
        );
    }

    #[test]
    fn expand_and_collapse_actions_drive_popup_lifecycle() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        let closed = cb.semantics();
        assert_eq!(closed.expanded, Some(false));
        assert_eq!(closed.has_popup, Some(PopupKind::Listbox));
        assert!(closed.controls.is_empty());

        let expand = UiEvent::Action {
            name: "expand".to_string(),
            args: y901_ui::json::Json::Null,
        };
        assert_eq!(cb.event(&mut ctx, &expand), EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        assert_eq!(ctx.popup_requests.len(), 1, "expand 应挂载下拉浮层");
        let open = cb.semantics();
        assert_eq!(open.expanded, Some(true));
        assert_eq!(open.has_popup, Some(PopupKind::Listbox));
        assert_eq!(open.controls, vec!["c-list".to_string()]);

        // 已展开时重复 expand 必须幂等，不能再挂一层。
        assert_eq!(cb.event(&mut ctx, &expand), EventResult::Redraw);
        assert_eq!(ctx.popup_requests.len(), 1);

        let collapse = UiEvent::Action {
            name: "collapse".to_string(),
            args: y901_ui::json::Json::Null,
        };
        assert_eq!(cb.event(&mut ctx, &collapse), EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        let closed = cb.semantics();
        assert_eq!(closed.expanded, Some(false));
        assert_eq!(closed.has_popup, Some(PopupKind::Listbox));
        assert!(closed.controls.is_empty());
        assert_eq!(
            ctx.close_popup_requests,
            vec!["c-list".to_string()],
            "collapse 应请求关闭自己的浮层"
        );

        // 已闭合时 collapse 是空操作，不能重复发关闭请求。
        assert_eq!(cb.event(&mut ctx, &collapse), EventResult::Handled);
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        assert_eq!(ctx.close_popup_requests.len(), 1);
    }

    #[test]
    fn enter_opens_popup_and_keyboard_selection_works_through_ui_tree() {
        use y901_ui::{Command, Flex, UiTree};

        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(
                ComboBox::new("c", vec!["低", "中", "高"])
                    .label("优先级")
                    .command(Command::app("priority", y901_ui::json::Json::Null))
                    .on_change(move |index| sink.borrow_mut().push(index)),
            )),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert!(tree.set_focus(Some("c".to_string())).is_ok());

        assert_eq!(
            tree.dispatch(&key(y901_ui::Key::Enter)),
            EventResult::Redraw
        );
        assert!(tree.has_popup(), "Enter 应打开下拉列表");
        assert_eq!(tree.focus(), Some("c-list"), "弹层打开后焦点应进入 listbox");
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        assert_eq!(tree.dispatch(&key(y901_ui::Key::Down)), EventResult::Redraw);
        assert_eq!(tree.dispatch(&key(y901_ui::Key::Down)), EventResult::Redraw);
        assert_eq!(
            tree.dispatch(&key(y901_ui::Key::Enter)),
            EventResult::Relayout
        );
        assert!(!tree.has_popup(), "Enter 确认后列表应关闭");
        assert_eq!(tree.focus(), Some("c"), "关闭后焦点应还给 ComboBox");

        let combo = tree
            .node_as_mut::<ComboBox>("c")
            .expect("ComboBox 应仍在树里");
        assert_eq!(
            combo.selected_index(),
            Some(2),
            "焦点恢复时就应吸收弹层回传的第三项（不能等 Tick）"
        );
        assert_eq!(combo.semantics().value, "高");
        assert_eq!(combo.semantics().expanded, Some(false));

        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1, "选中变化应只发一条命令");
        assert_eq!(*seen.borrow(), vec![2], "选中变化应只回调一次");
        assert!(
            matches!(&commands[0], Command::App { name, args }
                if name == "priority" && args.to_string().contains("\"index\":2")),
            "命令应携带最终选中项：{commands:?}"
        );
    }

    #[test]
    fn popup_follows_combo_box_when_scroll_view_moves_it() {
        use crate::scroll::ScrollView;
        use y901_ui::{Flex, ScrollSource, UiTree};

        let content = Flex::column("content")
            .push(Box::new(ComboBox::new("c", vec!["低", "中", "高"])))
            .push(Box::new(
                Flex::column("filler").flex_item(FlexItem::height(600.0)),
            ));
        let mut tree = UiTree::new(Box::new(ScrollView::new("scroll", Box::new(content))));
        tree.layout(Size::new(400.0, 200.0), &Metrics);
        assert!(tree.set_focus(Some("c".to_string())).is_ok());
        assert_eq!(
            tree.dispatch(&key(y901_ui::Key::Enter)),
            EventResult::Redraw
        );
        assert!(tree.has_popup());
        tree.layout(Size::new(400.0, 200.0), &Metrics);

        let owner_before = tree.rect_of("c").expect("ComboBox 已布局");
        let popup_before = tree.popup_rect("c-list").expect("列表应已布局");
        assert!(tree.with_node_mut("scroll", &mut |node| {
            let scroll = node
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<ScrollView>())
                .expect("scroll node");
            assert!(scroll.scroll_to_offset(24.0, ScrollSource::Programmatic));
        }));
        tree.mark_layout_dirty("scroll");
        tree.clear_layout_cache();
        tree.request_layout();
        tree.layout(Size::new(400.0, 200.0), &Metrics);

        let owner_after = tree.rect_of("c").expect("ComboBox 布局后仍在");
        let popup_after = tree.popup_rect("c-list").expect("列表应跟随重排");
        assert!(
            owner_after.y < owner_before.y - 20.0,
            "前提：ScrollView 应把 ComboBox 上移；before={owner_before:?}, after={owner_after:?}"
        );
        assert!(
            popup_after.y < popup_before.y - 20.0,
            "ComboBox 的 popup 应随 owner 一起上移；before={popup_before:?}, after={popup_after:?}"
        );
    }

    #[test]
    fn mouse_selection_closes_popup_through_the_tree() {
        use y901_ui::{Command, Flex, MouseButton, UiTree};

        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(
                ComboBox::new("c", vec!["低", "中", "高"])
                    .change_command(Command::app("priority", y901_ui::json::Json::Null))
                    .on_change(move |index| sink.borrow_mut().push(index)),
            )),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let box_rect = tree.rect_of("c").expect("ComboBox 已布局");
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(box_rect.x + 4.0, box_rect.y + 4.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos: Pos::new(box_rect.x + 4.0, box_rect.y + 4.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let popup = tree.popup_rect("c-list").expect("列表应已布局");

        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(popup.x + 8.0, popup.y + LIST_PAD + ITEM_H + 2.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos: Pos::new(popup.x + 8.0, popup.y + LIST_PAD + ITEM_H + 2.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(!tree.has_popup(), "鼠标选中后浮层应关闭");
        assert_eq!(tree.focus(), Some("c"), "关闭后焦点应还给 ComboBox");

        assert_eq!(
            tree.node_as_mut::<ComboBox>("c").unwrap().selected_index(),
            Some(1),
            "鼠标选中也应在焦点恢复时立即吸收"
        );
        assert_eq!(*seen.borrow(), vec![1], "鼠标选择应回调恰好一次");
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1, "鼠标选择应只发一条命令");
        assert!(
            matches!(&commands[0], Command::App { name, args }
                if name == "priority" && args.to_string().contains("\"index\":1")),
            "命令应携带鼠标选中项：{commands:?}"
        );
    }

    #[test]
    fn disabled_combo_box_ignores_pointer_keyboard_and_expand_actions() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]).disabled(true);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));

        for event in [
            UiEvent::MouseDown {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::MouseUp {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::MouseMove {
                pos: Pos::new(20.0, 10.0),
            },
            UiEvent::MouseLeave,
            key(y901_ui::Key::Enter),
            key(y901_ui::Key::Down),
            UiEvent::Action {
                name: "expand".to_string(),
                args: y901_ui::Json::Null,
            },
        ] {
            assert_eq!(cb.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert_eq!(cb.selected_index(), None);
        assert!(ctx.popup_requests.is_empty());
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(cb.is_disabled());
        assert!(cb.semantics().disabled);
    }

    #[test]
    fn wants_tick_tracks_open_shared_and_pending_close() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        assert!(!cb.wants_tick(), "静止控件不应请求帧心跳");

        let expand = UiEvent::Action {
            name: "expand".to_string(),
            args: y901_ui::Json::Null,
        };
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        assert_eq!(cb.event(&mut ctx, &expand), EventResult::Redraw);
        assert!(cb.wants_tick(), "展开期间必须请求 Tick");
        let request = ctx.popup_requests.remove(0);
        let popup = (request.factory)();
        assert!(cb.wants_tick(), "浮层仍存活时保持 Tick 订阅");
        drop(popup);
        assert!(!cb.wants_tick(), "浮层关闭后停止 Tick 订阅");

        cb.shared.set(Some(1));
        assert!(cb.wants_tick(), "待吸收的选中值需要 Tick");
        let mut sync_ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        assert_eq!(cb.event(&mut sync_ctx, &UiEvent::Tick), EventResult::Redraw);
        assert_eq!(cb.selected_index(), Some(1));
        assert!(!cb.wants_tick());

        assert_eq!(cb.event(&mut sync_ctx, &expand), EventResult::Redraw);
        assert!(cb.wants_tick());
        assert!(cb.set_disabled(true));
        assert!(cb.wants_tick(), "禁用后的待关闭浮层需要一次 Tick 收口");
        let mut close_ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        assert_eq!(
            cb.event(&mut close_ctx, &UiEvent::Tick),
            EventResult::Redraw
        );
        assert_eq!(
            close_ctx.close_popup_requests,
            vec!["c-list".to_string()],
            "禁用打开中的 ComboBox 必须请求关闭浮层"
        );
        assert!(!cb.wants_tick());
    }

    #[test]
    fn disabling_parent_immediately_blocks_stale_popup_events_and_actions() {
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"]).selected(Some(0));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        cb.open_list(&mut ctx);
        let request = ctx.popup_requests.pop().expect("popup request");
        let mut boxed = (request.factory)();
        let list = boxed
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<ComboList>())
            .expect("ComboList popup");
        let size = list.measure(
            &Metrics,
            Constraints::loose(Size::new(300.0, 220.0)),
            &mut cache,
        );
        list.arrange(Rect::from_size(size), &Metrics, &mut cache);
        assert!(list.is_open());
        assert!(list
            .semantics()
            .actions
            .iter()
            .any(|action| action.name == "select"));
        let canonical = list
            .a11y_virtual_event(
                "c-list#opt1",
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::Null,
                },
            )
            .expect("canonical select must map through visible option");
        assert!(matches!(
            canonical,
            UiEvent::Action { ref name, .. } if name == "select"
        ));

        assert!(cb.set_disabled(true));
        assert!(!list.is_open(), "父级禁用必须立即关闭共享 open 状态");
        assert!(!list.focusable());
        assert!(list.a11y_virtual_children().is_empty());
        assert!(list.semantics().actions.is_empty());
        assert!(list
            .a11y_virtual_event(
                "c-list#opt1",
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::Null,
                }
            )
            .is_none());

        let before = list.shared.get();
        let mut stale_ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        for event in [
            UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", 1),
            },
            key(y901_ui::Key::Down),
            key(y901_ui::Key::Enter),
        ] {
            assert_eq!(
                list.event(&mut stale_ctx, &event),
                EventResult::Ignored,
                "关闭后的列表不得继续消费输入：{event:?}"
            );
            assert_eq!(list.shared.get(), before);
        }
        assert!(stale_ctx.commands.is_empty());
        assert!(stale_ctx.close_popup_requests.is_empty());
    }

    #[test]
    fn empty_combo_is_not_focusable_and_exposes_no_actions_or_popup() {
        let mut cb = ComboBox::new("c", Vec::<&str>::new());
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        assert!(
            !cb.focusable(),
            "空 ComboBox 没有可选择项，不应进入焦点顺序"
        );
        let semantics = cb.semantics();
        assert!(semantics.actions.is_empty());
        assert_eq!(semantics.has_popup, None);
        assert_eq!(semantics.expanded, Some(false));

        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Enter)),
            EventResult::Ignored
        );
        assert_eq!(
            cb.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "expand".to_string(),
                    args: y901_ui::Json::Null,
                }
            ),
            EventResult::Ignored
        );
        assert!(ctx.popup_requests.is_empty());
        assert!(ctx.focus_request.is_none());
    }

    #[test]
    fn runtime_disabled_setter_clears_transient_state_and_vetoes_focus() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]).selected(Some(1));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(Some("c".to_string()), Size::new(400.0, 300.0));
        assert_eq!(
            cb.event(
                &mut ctx,
                &mouse_down(Pos::new(12.0, 12.0), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        ctx.focus_visible = true;
        assert_eq!(
            cb.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(cb.hovered && cb.pressed && cb.focused && cb.focus_visible);
        assert!(cb.semantics().focused);

        assert!(cb.set_disabled(true));
        assert!(!cb.set_disabled(true), "重复禁用不是状态变化");
        assert!(cb.is_disabled());
        assert!(!cb.focusable());
        assert!(!cb.hovered && !cb.pressed && !cb.focused && !cb.focus_visible);
        assert_eq!(cb.selected_index(), Some(1), "禁用不得丢失当前选择");
        let semantics = cb.semantics();
        assert!(semantics.disabled);
        assert!(!semantics.focused);
        assert!(semantics.actions.is_empty());
        assert_eq!(semantics.value, "b");

        let mut veto_ctx = EventCtx::new(Some("c".to_string()), Size::new(400.0, 300.0));
        assert_eq!(
            cb.event(&mut veto_ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(veto_ctx.focus_vetoed, "禁用控件必须拒绝直接焦点请求");
        assert!(!cb.focused);

        assert!(cb.set_disabled(false));
        assert!(!cb.is_disabled());
        assert!(cb.focusable());
        assert_eq!(cb.semantics().value, "b");
    }

    #[test]
    fn focus_ring_is_only_painted_for_focus_visible_sources() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(10.0, 12.0, 200.0, 100.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(Some("c".to_string()), Size::new(400.0, 300.0));
        assert_eq!(
            cb.event(
                &mut ctx,
                &mouse_down(Pos::new(20.0, 20.0), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        ctx.focus_visible = false;
        assert_eq!(
            cb.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let ring = y901_ui::Theme::DARK.tokens().focus_ring;

        let mut pointer_rec = PaintRec::new(1.0);
        cb.render(&mut pointer_rec);
        assert!(
            !pointer_rec
                .round_strokes
                .borrow()
                .iter()
                .any(|(_, color, _, _)| *color == ring.color),
            "指针聚焦不得显示焦点环"
        );

        assert_eq!(
            cb.event(&mut ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut keyboard_ctx = EventCtx::new(Some("c".to_string()), Size::new(400.0, 300.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            cb.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut keyboard_rec = PaintRec::new(1.0);
        cb.render(&mut keyboard_rec);
        let field = cb.box_rect();
        let expected = Rect::new(
            field.x + ring.offset,
            field.y + ring.offset,
            field.w - ring.offset * 2.0,
            field.h - ring.offset * 2.0,
        );
        assert!(
            keyboard_rec
                .round_strokes
                .borrow()
                .iter()
                .any(|(rect, color, width, radius)| {
                    *rect == expected
                        && *color == ring.color
                        && *width == ring.width
                        && *radius == (cb.tokens.radius.md - ring.offset).max(0.0)
                }),
            "键盘聚焦必须绘制主题焦点环：{:?}",
            keyboard_rec.round_strokes.borrow()
        );

        assert_eq!(
            cb.event(&mut keyboard_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut blurred_rec = PaintRec::new(1.0);
        cb.render(&mut blurred_rec);
        assert!(
            !blurred_rec
                .round_strokes
                .borrow()
                .iter()
                .any(|(_, color, _, _)| *color == ring.color),
            "失焦后不得残留焦点环"
        );
    }

    #[test]
    fn widget_style_gradient_zero_radius_border_and_focus_render_directly() {
        let from = y901_ui::Color::rgba(0.1, 0.4, 0.8, 1.0);
        let to = y901_ui::Color::rgba(0.7, 0.2, 0.5, 1.0);
        let focus = y901_ui::Color::rgba(1.0, 0.9, 0.2, 1.0);
        let mut cb = ComboBox::new("c", vec!["a", "b"]).style(
            crate::style::WidgetStyle::default()
                .gradient(from, to, (1.0, 0.0))
                .radius(0.0)
                .border(y901_ui::Color::WHITE, 2.5)
                .focus_border(focus, 3.0),
        );
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(10.0, 12.0, 200.0, 100.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(Some("c".to_string()), Size::new(400.0, 300.0));
        ctx.focus_visible = true;
        assert_eq!(
            cb.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );

        let mut rec = PaintRec::new(1.0);
        cb.render(&mut rec);
        let field = cb.box_rect();
        assert_eq!(
            *rec.gradients.borrow(),
            vec![(field, from, to, (1.0, 0.0), 0.0)],
            "自定义渐变必须替代主题底色，且显式 radius=0 不得回退主题圆角"
        );
        assert!(rec
            .round_strokes
            .borrow()
            .contains(&(field, y901_ui::Color::WHITE, 2.5, 0.0)));
        assert!(rec
            .round_strokes
            .borrow()
            .contains(&(field, focus, 3.0, 0.0)));
        let ring = y901_ui::Theme::DARK.tokens().focus_ring;
        assert!(rec
            .round_strokes
            .borrow()
            .iter()
            .all(|(_, color, _, _)| *color != ring.color));
    }

    #[test]
    fn theme_tokens_drive_box_popup_geometry_and_disabled_opacity() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.height = 40.0;
        tokens.control.padding_x = 14.0;
        tokens.control.icon_size = 20.0;
        tokens.control.gap = 7.0;
        tokens.radius.md = 5.0;
        tokens.radius.lg = 9.0;
        tokens.border.width = 1.5;
        tokens.spacing.xs = 3.0;
        tokens.disabled_opacity = 0.35;
        let metrics = PaintRec::with_tokens(2.0, tokens);
        let mut cache = LayoutCache::new();

        let mut cb = ComboBox::new("c", vec!["a", "b"]).selected(Some(0));
        let measured = cb.measure(
            &metrics,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(300.0, 80.0));
        cb.arrange(Rect::new(10.0, 20.0, 240.0, 120.0), &metrics, &mut cache);
        assert_eq!(cb.box_rect(), Rect::new(10.0, 20.0, 240.0, 80.0));
        let mut rec = PaintRec::with_tokens(2.0, tokens);
        cb.render(&mut rec);
        let round_fills = rec.round_fills.borrow();
        assert_eq!(round_fills[0].0, cb.box_rect());
        assert_eq!(round_fills[0].2, 10.0, "圆角应为 radius.md × scale");
        drop(round_fills);
        assert!(rec
            .round_strokes
            .borrow()
            .iter()
            .any(|(rect, _, width, radius)| {
                *rect == cb.box_rect() && *width == 3.0 && *radius == 10.0
            }));

        assert!(cb.set_disabled(true));
        let mut disabled_rec = PaintRec::with_tokens(2.0, tokens);
        cb.render(&mut disabled_rec);
        assert_eq!(*disabled_rec.opacity_pushes.borrow(), vec![0.35]);
        assert_eq!(disabled_rec.opacity_pops.get(), 1);

        let mut list = ComboList {
            id: "c-list".to_string(),
            label: "城市".to_string(),
            items: vec!["a".to_string(), "b".to_string(), "c".to_string()],
            selected: Some(0),
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            highlight: 0,
            scroll: 0,
            width: 200.0,
            max_height: 172.0,
            rect: Rect::ZERO,
            hover: None,
            pressed: None,
            bar_dragging: false,
            bar_grab: 0.0,
            bar_hovered: false,
            scale: 2.0,
            tokens,
            typography: None,
            measured_row_h: 0.0,
            layout_generation: None,
        };
        let measured = list.measure(
            &metrics,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(200.0, 172.0));
        list.arrange(Rect::new(0.0, 0.0, 200.0, 172.0), &metrics, &mut cache);
        assert_eq!(list.visible_count(), 2);
        assert_eq!(list.pad(), 6.0);
        assert_eq!(list.item_rect(0), Rect::new(0.0, 6.0, 200.0, 80.0));
        let mut popup_rec = PaintRec::with_tokens(2.0, tokens);
        list.render(&mut popup_rec);
        let round_fills = popup_rec.round_fills.borrow();
        assert_eq!(round_fills[0].0, list.rect);
        assert_eq!(round_fills[0].2, 18.0);
        drop(round_fills);
        let shadows = popup_rec.gaussian_shadows.borrow();
        assert_eq!(
            shadows.as_slice(),
            &[(
                list.rect,
                y901_ui::Color::rgba(0.0, 0.0, 0.0, tokens.shadow.alpha),
                18.0,
                (0.0, tokens.shadow.offset_y * 2.0),
                tokens.shadow.blur,
            )]
        );
        drop(shadows);
        assert_eq!(
            list.ink_overflow(&metrics),
            Some(expected_popup_shadow_overflow(&metrics))
        );
    }

    #[test]
    fn popup_height_is_bounded_by_available_viewport_space() {
        let items: Vec<String> = (0..10).map(|i| format!("item{i}")).collect();
        let mut cb = ComboBox::new("c", items);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 100.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 220.0));
        assert_eq!(
            cb.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "expand".to_string(),
                    args: y901_ui::Json::Null,
                }
            ),
            EventResult::Redraw
        );
        let request = ctx.popup_requests.remove(0);
        assert_eq!(request.anchor, Rect::new(0.0, 100.0, 200.0, BOX_H));
        let mut popup = (request.factory)();
        let measured = popup.measure(
            &Metrics,
            Constraints::loose(Size::new(300.0, 220.0)),
            &mut cache,
        );
        assert_eq!(
            measured,
            Size::new(200.0, 96.0),
            "上方可用 96px 大于下方 84px，弹层高度应取 96px 并保留滚动"
        );
        assert!(popup.as_any_mut().unwrap().is::<ComboList>());
    }

    #[test]
    fn popup_viewport_scrolling_keeps_keyboard_highlight_visible() {
        let mut list = popup_list_with(None, 10, 3, 104.0, 1.0, ThemeTokens::DEFAULT);
        let mut cache = LayoutCache::new();
        let measured = list.measure(
            &Metrics,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 104.0);
        assert_eq!(list.visible_count(), 3);
        assert_eq!(list.visible_range(), 0..3);
        assert_eq!(list.a11y_virtual_children().len(), 3);
        assert_eq!(
            list.a11y_virtual_parent("c-list#opt1").as_deref(),
            Some("c-list")
        );
        assert_eq!(list.a11y_virtual_parent("c-list#opt5"), None);
        list.open.set(false);
        assert_eq!(
            list.a11y_virtual_parent("c-list#opt1"),
            None,
            "关闭后不得继续把已消失的选项映射回弹层"
        );
        list.open.set(true);
        assert_eq!(
            list.a11y_virtual_event(
                "c-list#opt5",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::Null,
                }
            ),
            None,
            "屏幕外选项不得经虚拟无障碍事件被激活"
        );

        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        for _ in 0..4 {
            assert_eq!(
                list.event(&mut ctx, &key(y901_ui::Key::Down)),
                EventResult::Redraw
            );
        }
        assert_eq!(list.highlight, 4);
        assert_eq!(list.scroll, 2);
        assert_eq!(list.visible_range(), 2..5);
        let ids: Vec<String> = list
            .a11y_virtual_children()
            .into_iter()
            .map(|child| child.id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "c-list#opt2".to_string(),
                "c-list#opt3".to_string(),
                "c-list#opt4".to_string()
            ]
        );
        assert_eq!(
            list.semantics().active_descendant.as_deref(),
            Some("c-list#opt4")
        );
        let mapped = list
            .a11y_virtual_event(
                "c-list#opt3",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::Null,
                },
            )
            .expect("可见项应映射为 select 动作");
        match mapped {
            UiEvent::Action { name, args } => {
                assert_eq!(name, "select");
                assert_eq!(args.get("index").and_then(|v| v.as_f64()), Some(3.0));
            }
            other => panic!("应映射为 Action，实际 {other:?}"),
        }

        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::End)),
            EventResult::Redraw
        );
        assert_eq!((list.highlight, list.scroll), (9, 7));
        assert_eq!(list.visible_range(), 7..10);
        assert_eq!(
            list.semantics().active_descendant.as_deref(),
            Some("c-list#opt9")
        );
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Home)),
            EventResult::Redraw
        );
        assert_eq!((list.highlight, list.scroll), (0, 0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::PageDown)),
            EventResult::Redraw
        );
        assert_eq!((list.highlight, list.scroll), (3, 1));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::PageDown)),
            EventResult::Redraw
        );
        assert_eq!((list.highlight, list.scroll), (6, 4));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::PageUp)),
            EventResult::Redraw
        );
        assert_eq!((list.highlight, list.scroll), (3, 3));
        assert!(list.visible_range().contains(&list.highlight));
    }

    #[test]
    fn popup_wheel_and_scrollbar_drag_scroll_and_clamp() {
        let mut list = popup_list_with(None, 10, 3, 104.0, 1.0, ThemeTokens::DEFAULT);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        let wheel = |delta: f32| UiEvent::Wheel {
            delta,
            pos: Pos::new(20.0, 20.0),
            mods: y901_ui::Modifiers::default(),
        };
        assert_eq!(list.event(&mut ctx, &wheel(-64.0)), EventResult::Redraw);
        assert_eq!(list.scroll, 2);
        assert_eq!(list.event(&mut ctx, &wheel(32.0)), EventResult::Redraw);
        assert_eq!(list.scroll, 1);
        assert_eq!(list.event(&mut ctx, &wheel(1_000.0)), EventResult::Redraw);
        assert_eq!(list.scroll, 0);
        assert_eq!(
            list.event(&mut ctx, &wheel(32.0)),
            EventResult::Ignored,
            "到顶后滚轮应向上冒泡"
        );
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::End)),
            EventResult::Redraw
        );
        assert_eq!(list.scroll, 7);
        assert_eq!(
            list.event(&mut ctx, &wheel(-32.0)),
            EventResult::Ignored,
            "到底后滚轮应向上冒泡"
        );
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Home)),
            EventResult::Redraw
        );

        let track = list.scrollbar_rect().expect("溢出列表必须有滚动条");
        let thumb = list.scrollbar_thumb().expect("滚动条必须有滑块");
        assert_eq!(thumb.y, track.y);
        assert_eq!(thumb.w, SCROLLBAR_W);
        let bottom = Pos::new(track.x + track.w * 0.5, track.bottom() - 0.5);
        assert_eq!(
            list.event(&mut ctx, &mouse_down(bottom, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert!(list.bar_dragging);
        assert_eq!(list.scroll, 7);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("c-list".to_string()))
        );
        let bottom_thumb = list.scrollbar_thumb().unwrap();
        assert!((bottom_thumb.bottom() - track.bottom()).abs() < 0.01);
        assert_eq!(
            list.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Handled,
            "拖动滚动条期间 MouseLeave 不得取消手势"
        );
        assert!(list.bar_dragging);
        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(track.x + track.w * 0.5, track.y),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(list.scroll, 0);
        assert_eq!(
            list.event(&mut ctx, &mouse_up(bottom, y901_ui::MouseButton::Right)),
            EventResult::Ignored,
            "非左键松开不得结束拖拽"
        );
        assert!(list.bar_dragging);
        assert_eq!(
            list.event(&mut ctx, &mouse_up(bottom, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert!(!list.bar_dragging);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));

        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::End)),
            EventResult::Redraw
        );
        let mut rec = PaintRec::new(1.0);
        list.render(&mut rec);
        let thumb_rect = list.scrollbar_thumb().unwrap();
        assert!(list.bar_hovered, "拖动结束后指针仍在轨道上应保持 hover");
        let thumb_color = y901_ui::Theme::DARK
            .style(Role::SCROLLBAR, State::Hovered)
            .bg;
        assert!(
            rec.round_fills
                .borrow()
                .iter()
                .any(|(rect, color, _)| *rect == thumb_rect && *color == thumb_color),
            "渲染必须绘制主题滚动条滑块"
        );

        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(12.0, 12.0),
                }
            ),
            EventResult::Redraw
        );
        assert!(!list.bar_hovered);
        let mut normal_rec = PaintRec::new(1.0);
        list.render(&mut normal_rec);
        let normal_color = y901_ui::Theme::DARK
            .style(Role::SCROLLBAR, State::Normal)
            .bg;
        assert!(
            normal_rec
                .round_fills
                .borrow()
                .iter()
                .any(|(rect, color, _)| *rect == thumb_rect && *color == normal_color),
            "移出轨道后滚动条应恢复 Normal 主题色"
        );

        assert_eq!(
            list.event(&mut ctx, &mouse_down(bottom, y901_ui::MouseButton::Left)),
            EventResult::Handled
        );
        assert!(list.bar_dragging);
        list.pointer_capture_lost();
        assert!(!list.bar_dragging);
        assert_eq!(list.bar_grab, 0.0);
    }

    #[test]
    fn popup_mouse_selection_requires_matching_left_press_and_capture() {
        let mut list = popup_list_with(None, 3, 3, f32::INFINITY, 1.0, ThemeTokens::DEFAULT);
        let row_pos: Vec<Pos> = (0..3)
            .map(|index| {
                let rect = list.item_rect(index);
                Pos::new(rect.x + 8.0, rect.y + 8.0)
            })
            .collect();
        let row = |index: usize| row_pos[index];
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &mouse_down(row(1), y901_ui::MouseButton::Right)),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());

        assert_eq!(
            list.event(&mut ctx, &mouse_down(row(1), y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(list.pressed, Some(1));
        assert_eq!(list.highlight, 1);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("c-list".to_string()))
        );
        assert_eq!(
            list.event(&mut ctx, &mouse_up(row(1), y901_ui::MouseButton::Right)),
            EventResult::Ignored,
            "右键松开不能提交左键按压"
        );
        assert_eq!(list.pressed, Some(1));
        assert_eq!(list.shared.get(), None);
        assert!(ctx.close_popup_requests.is_empty());

        assert_eq!(
            list.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(list.pressed, None);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert_eq!(
            list.event(&mut ctx, &mouse_up(row(1), y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );

        assert_eq!(
            list.event(&mut ctx, &mouse_down(row(2), y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        list.pointer_capture_lost();
        assert_eq!(list.pressed, None);
        assert_eq!(
            list.event(&mut ctx, &mouse_up(row(2), y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );

        assert_eq!(
            list.event(&mut ctx, &mouse_down(row(2), y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(
            list.event(&mut ctx, &mouse_up(row(0), y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(list.shared.get(), None);
        assert!(ctx.close_popup_requests.is_empty());

        assert_eq!(
            list.event(&mut ctx, &mouse_down(row(1), y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(
            list.event(&mut ctx, &mouse_up(row(1), y901_ui::MouseButton::Left)),
            EventResult::Relayout
        );
        assert_eq!(list.shared.get(), Some(1));
        assert!(!list.open.get());
        assert_eq!(ctx.close_popup_requests, vec!["c-list".to_string()]);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));

        let before = list.shared.get();
        for index in [y901_ui::Json::Num(1.5), y901_ui::Json::Num(f64::NAN)] {
            let invalid = UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", index),
            };
            assert_eq!(list.event(&mut ctx, &invalid), EventResult::Ignored);
            assert_eq!(list.shared.get(), before);
        }
    }

    #[test]
    fn combo_pointer_requires_matching_left_release_and_capture() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        let inside = Pos::new(20.0, 12.0);

        assert_eq!(
            cb.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Right)),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert!(!cb.pressed);

        assert_eq!(
            cb.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(
            cb.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Right)),
            EventResult::Ignored
        );
        assert!(cb.pressed, "非左键松开不得取消左键按压");
        assert!(ctx.popup_requests.is_empty());
        assert_eq!(
            cb.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!cb.pressed && !cb.hovered);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert_eq!(
            cb.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(ctx.popup_requests.is_empty());

        assert_eq!(
            cb.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        cb.pointer_capture_lost();
        assert!(!cb.pressed);
        assert_eq!(
            cb.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(ctx.popup_requests.is_empty());

        assert_eq!(
            cb.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(
            cb.event(
                &mut ctx,
                &mouse_up(Pos::new(300.0, 12.0), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        assert!(!cb.pressed);
        assert!(ctx.popup_requests.is_empty(), "拖出后松开不得打开列表");
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
    }

    #[test]
    fn closed_keyboard_without_selection_selects_endpoints_and_space_opens() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"])
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(cb.selected_index(), Some(0), "无选择时向下应选第一项");
        assert_eq!(*seen.borrow(), vec![0]);
        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Ignored
        );

        let mut from_none = ComboBox::new("c2", vec!["a", "b", "c"]);
        from_none.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        assert_eq!(
            from_none.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(
            from_none.selected_index(),
            Some(2),
            "无选择时向上应选最后一项"
        );

        let mut space_cb = ComboBox::new("c3", vec!["a", "b"]);
        space_cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut open_ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        assert_eq!(
            space_cb.event(&mut open_ctx, &key(y901_ui::Key::Char(' '))),
            EventResult::Redraw
        );
        assert_eq!(open_ctx.popup_requests.len(), 1);
    }

    #[test]
    fn typography_combo_box_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut cb = ComboBox::new("styled.combo", vec!["Alpha", "Beta"])
            .selected(Some(0))
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = cb.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.w, 200.0);
        assert_eq!(
            size.h, BOX_H,
            "styled 行高 20 + 上下内边距 12 不超过主题控件高度 32"
        );
        assert_eq!(cb.ink_overflow(&probe), Some(6.0));
        assert!(probe.line_height_styled_calls.get() > 0);

        cb.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut render_probe = StyledProbe::default();
        cb.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].text, "Alpha");
        assert_eq!(calls[0].typography, typography);
        assert_eq!(calls[0].style.size, Some(18.0));
        assert!(calls[0].style.italic);
        assert!(!calls[0].style.bold);
        let pad = ThemeTokens::DEFAULT.control.padding_x;
        assert!((calls[0].origin.x - pad).abs() < 1e-4);
        assert!((calls[0].origin.y - (BOX_H - STYLED_HEIGHT) * 0.5).abs() < 1e-4);
    }

    #[test]
    fn typography_combo_box_forwards_style_to_popup_list() {
        use crate::typography_test_support::{probe_typography, StyledProbe};

        let typography = probe_typography();
        let mut cb = ComboBox::new("styled.combo.popup", vec!["Alpha", "Beta", "Gamma"])
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = cb.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        cb.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        cb.open_list(&mut ctx);
        assert_eq!(ctx.popup_requests.len(), 1);
        let request = ctx.popup_requests.pop().expect("popup request");
        assert!(request.anchor.w >= 200.0);

        let mut list = (request.factory)();
        let list_probe = StyledProbe::default();
        let list_size = list.measure(
            &list_probe,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(list_size.w, 200.0, "列表宽度沿用锚点宽度");
        assert_eq!(list_size.h, 3.0 * BOX_H + LIST_PAD * 2.0);
        list.arrange(
            Rect::new(0.0, 0.0, list_size.w, list_size.h),
            &list_probe,
            &mut cache,
        );
        assert_eq!(
            list.ink_overflow(&list_probe),
            Some(expected_popup_shadow_overflow(&list_probe)),
            "仅 Typography 生效时，Popup 仍必须保留主题投影 halo"
        );

        let mut render_probe = StyledProbe::default();
        list.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        let texts: Vec<&str> = calls.iter().map(|call| call.text.as_str()).collect();
        assert_eq!(texts, vec!["Alpha", "Beta", "Gamma"]);
        for (row, call) in calls.iter().enumerate() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
            let expected_y = LIST_PAD + row as f32 * BOX_H + 6.0;
            assert!((call.origin.y - expected_y).abs() < 1e-4);
        }
    }

    #[test]
    fn render_only_metrics_changes_reflow_combo_box_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::theme::{ControlMetrics, RadiusTokens};
        use y901_ui::FontGeneration;

        let tokens = ThemeTokens {
            control: ControlMetrics {
                padding_x: 10.0,
                ..ControlMetrics::DEFAULT
            },
            radius: RadiusTokens {
                md: 5.0,
                ..RadiusTokens::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let mut cb = ComboBox::new("reflow.combo", vec!["Alpha", "Beta"])
            .selected(Some(0))
            .typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        cb.measure(
            &base,
            Constraints::loose(Size::new(220.0, 200.0)),
            &mut cache,
        );
        cb.arrange(Rect::new(10.0, 20.0, 220.0, 140.0), &base, &mut cache);
        assert_eq!(cb.box_h, BOX_H);

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 60.0).with_tokens(tokens);
        cb.render(&mut scaled);

        assert_eq!(cb.scale, 2.0);
        assert_eq!(cb.layout_generation, Some(generation));
        assert_eq!(cb.tokens, tokens);
        assert_eq!(cb.box_h, 84.0);
        assert!(scaled.clips_balanced());
        assert!(scaled.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(10.0, 20.0, 220.0, 84.0) && (*radius - 10.0).abs() < 1e-4
        }));
        assert_eq!(scaled.draws.len(), 1);
        assert_eq!(scaled.draws[0].text, "Alpha");
        assert_eq!(scaled.draws[0].origin, Pos::new(30.0, 32.0));
        assert_eq!(scaled.draws[0].style.size, Some(18.0));
        assert!(scaled.draws[0].typography.is_some());

        let generation = FontGeneration::legacy(3);
        let mut taller = ReflowProbe::new(2.0, generation, 90.0).with_tokens(tokens);
        cb.render(&mut taller);

        assert_eq!(cb.layout_generation, Some(generation));
        assert_eq!(cb.scale, 2.0);
        assert_eq!(cb.box_h, 114.0);
        assert!(taller.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(10.0, 20.0, 220.0, 114.0) && (*radius - 10.0).abs() < 1e-4
        }));
        assert_eq!(taller.draws[0].origin, Pos::new(30.0, 32.0));
    }

    #[test]
    fn render_only_metrics_changes_reflow_combo_list_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::theme::ControlMetrics;
        use y901_ui::FontGeneration;

        let tokens = ThemeTokens {
            control: ControlMetrics {
                padding_y: 6.0,
                ..ControlMetrics::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let mut cb = ComboBox::new("reflow.combo.list", vec!["Alpha", "Beta", "Gamma", "Delta"])
            .selected(Some(0))
            .typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        cb.measure(
            &base,
            Constraints::loose(Size::new(220.0, 200.0)),
            &mut cache,
        );
        cb.arrange(Rect::new(10.0, 20.0, 220.0, 140.0), &base, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(600.0, 500.0));
        cb.open_list(&mut ctx);
        let request = ctx.popup_requests.pop().expect("popup request");
        let mut boxed = (request.factory)();
        let list = boxed
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<ComboList>())
            .expect("ComboList popup");
        list.measure(
            &base,
            Constraints::loose(Size::new(600.0, 400.0)),
            &mut cache,
        );
        list.arrange(Rect::new(10.0, 20.0, 220.0, 240.0), &base, &mut cache);
        assert_eq!(list.row_h(), BOX_H);

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 50.0).with_tokens(tokens);
        list.render(&mut scaled);

        assert_eq!(list.scale, 2.0);
        assert_eq!(list.layout_generation, Some(generation));
        assert_eq!(list.tokens, tokens);
        assert_eq!(list.row_h(), 74.0);
        assert_eq!(list.visible_count(), 3);
        assert_eq!(list.visible_range(), 0..3);
        assert_eq!(list.item_rect(0), Rect::new(10.0, 28.0, 220.0, 74.0));
        assert_eq!(list.item_rect(1), Rect::new(10.0, 102.0, 220.0, 74.0));
        assert!(scaled.clips_balanced());
        assert!(scaled.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(10.0, 20.0, 220.0, 240.0) && (*radius - 16.0).abs() < 1e-4
        }));
        let origins: Vec<_> = scaled
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(
            origins,
            vec![
                ("Alpha", Pos::new(18.0, 40.0)),
                ("Beta", Pos::new(18.0, 114.0)),
                ("Gamma", Pos::new(18.0, 188.0)),
            ]
        );

        let generation = FontGeneration::legacy(3);
        let mut taller = ReflowProbe::new(2.0, generation, 60.0).with_tokens(tokens);
        list.render(&mut taller);

        assert_eq!(list.layout_generation, Some(generation));
        assert_eq!(list.scale, 2.0);
        assert_eq!(list.row_h(), 84.0);
        assert_eq!(list.visible_count(), 2);
        assert_eq!(list.visible_range(), 0..2);
        assert_eq!(list.item_rect(1), Rect::new(10.0, 112.0, 220.0, 84.0));
        let origins: Vec<_> = taller
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(
            origins,
            vec![
                ("Alpha", Pos::new(18.0, 40.0)),
                ("Beta", Pos::new(18.0, 124.0)),
            ]
        );
    }

    #[test]
    fn placeholder_builder_controls_unselected_display_and_semantics() {
        let metrics = PaintRec::new(1.0);
        let mut cache = LayoutCache::new();
        let mut cb = ComboBox::new("city", vec!["Beijing", "Shanghai"]).placeholder("Select city");
        assert_eq!(cb.display_text(), "Select city");
        assert_eq!(cb.semantics().value, "Select city");

        let size = cb.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        cb.arrange(Rect::new(0.0, 0.0, size.w, size.h), &metrics, &mut cache);
        let mut rec = PaintRec::new(1.0);
        cb.render(&mut rec);
        let muted = rec.theme().muted_text_color();
        let texts = rec.texts.borrow();
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].0, "Select city");
        assert_eq!(texts[0].1, muted, "unselected placeholder stays muted");
        drop(texts);

        let mut selected = ComboBox::new("city", vec!["Beijing", "Shanghai"])
            .placeholder("Select city")
            .selected(Some(1));
        let size = selected.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        selected.arrange(Rect::new(0.0, 0.0, size.w, size.h), &metrics, &mut cache);
        assert_eq!(selected.display_text(), "Shanghai");
        assert_eq!(selected.semantics().value, "Shanghai");
        let mut rec = PaintRec::new(1.0);
        selected.render(&mut rec);
        let normal = rec.theme().style(Role::TEXT, State::Normal).fg;
        let texts = rec.texts.borrow();
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].0, "Shanghai");
        assert_eq!(texts[0].1, normal);
        drop(texts);

        let empty = ComboBox::new("empty", Vec::<String>::new()).placeholder("");
        assert_eq!(empty.display_text(), "");
        assert_eq!(empty.semantics().value, "");
        let default = ComboBox::new("default", Vec::<String>::new());
        assert_eq!(default.display_text(), "请选择");
    }

    #[test]
    fn legacy_combo_box_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut cb = ComboBox::new("legacy.combo", vec!["Alpha", "Beta"]).selected(Some(1));
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = cb.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.h, BOX_H);
        assert_eq!(cb.ink_overflow(&probe), None);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(probe.ink_bounds_styled_calls.get(), 0);
        cb.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut render_probe = StyledProbe::default();
        cb.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(render_probe.legacy_draws.get(), 1);

        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        cb.open_list(&mut ctx);
        let request = ctx.popup_requests.pop().expect("popup request");
        let mut list = (request.factory)();
        let list_size = list.measure(
            &probe,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        list.arrange(
            Rect::new(0.0, 0.0, list_size.w, list_size.h),
            &probe,
            &mut cache,
        );
        assert_eq!(
            list.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe)),
            "未启用 Typography 的 Popup 仍随主题投影报告 halo"
        );
        let mut list_probe = StyledProbe::default();
        list.render(&mut list_probe);
        assert!(list_probe.styled_calls.borrow().is_empty());
        assert_eq!(list_probe.legacy_draws.get(), 2);
    }
}
