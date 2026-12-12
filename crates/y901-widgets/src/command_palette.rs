//! 命令面板：键盘优先的应用命令检索与执行入口。
//!
//! `CommandPalette` 是一个全屏的 `Stack` 覆盖层：打开时绘制遮罩和居中面板，
//! 关闭时既不绘制也不接收事件。它只负责“选中了哪条命令”，真正的业务动作
//! 通过 [`CommandPalette::command`] 配置的 [`y901_ui::Command`] 发出。

use std::ops::Range;

use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, FlexItem, InputKind, Json, Key,
    MouseButton, NodeInfo, Pos, Rect, RenderCtx, Role, Semantics, Shortcut, Size, State,
    TextMetrics, TextStyle, UiEvent, Widget,
};

use crate::single_line_text;

/// 面板最大宽度（逻辑像素）。
const PANEL_MAX_W: f32 = 640.0;
/// 面板最大高度（逻辑像素）。
const PANEL_MAX_H: f32 = 460.0;
/// 面板与视口边缘的最小留白。
const PANEL_MARGIN: f32 = 24.0;
/// 面板内边距。
const PANEL_PAD: f32 = 16.0;
/// 标题行高度。
const LABEL_H: f32 = 22.0;
/// 查询输入框高度。
const QUERY_H: f32 = 42.0;
/// 输入框与列表之间的间距。
const LIST_GAP: f32 = 10.0;
/// 命令行高度。
const ROW_H: f32 = 38.0;
/// 命令行左右内边距。
const ITEM_PAD: f32 = 12.0;
/// 一次最多显示的命令行数。
const MAX_VISIBLE_ROWS: usize = 8;

/// 命令面板中的一条命令。
///
/// `id` 是稳定的命令标识（用于日志、测试和应用层分派）；`title` 是用户看到
/// 的文字；`keywords` 只参与过滤，不参与显示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteCommand {
    /// 稳定命令 id；同一次会话内建议保持唯一。
    pub id: String,
    /// 显示给用户的标题。
    pub title: String,
    /// 额外的搜索关键字；匹配不区分大小写。
    pub keywords: Vec<String>,
    /// 可选的快捷键提示（仅显示，不在本组件里处理）。
    pub shortcut: Option<String>,
    /// 禁用项仍可被高亮，但不能执行。
    pub disabled: bool,
}

impl PaletteCommand {
    /// 创建一条启用状态的命令。
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            keywords: Vec::new(),
            shortcut: None,
            disabled: false,
        }
    }

    /// 追加一个搜索关键字。
    pub fn keyword(mut self, keyword: impl Into<String>) -> Self {
        self.keywords.push(keyword.into());
        self
    }

    /// 批量追加搜索关键字。
    pub fn keywords(mut self, keywords: Vec<impl Into<String>>) -> Self {
        self.keywords.extend(keywords.into_iter().map(Into::into));
        self
    }

    /// 设置右侧显示的快捷键提示。
    pub fn shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// 直接用应用级 [`Shortcut`] 设置右侧提示。
    ///
    /// 提示只负责显示，不会在组件内部注册或处理按键；该动作仍应由
    /// `UiTree::add_shortcut` 绑定到同一个命令。
    pub fn binding(mut self, shortcut: &Shortcut) -> Self {
        self.shortcut = Some(shortcut.to_string());
        self
    }

    /// 设置是否禁用。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 大小写不敏感地匹配标题、id 或关键字。
    fn matches(&self, needle: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        self.title.to_lowercase().contains(needle)
            || self.id.to_lowercase().contains(needle)
            || self
                .keywords
                .iter()
                .any(|keyword| keyword.to_lowercase().contains(needle))
    }
}

/// 命令面板。
///
/// 组件自身不打开 platform popup，而是作为应用 `Stack` 中的全屏覆盖层使用。
/// 打开/关闭会改变 [`Widget::is_open`]，因此如果在事件处理之外调用
/// [`CommandPalette::open`] / [`CommandPalette::close`]，调用方仍应让树重建
/// 索引并重绘（例如 `UiTree::invalidate_all` + `mark_layout_dirty`）。
pub struct CommandPalette {
    id: String,
    label: String,
    placeholder: String,
    commands: Vec<PaletteCommand>,
    /// 当前过滤结果：值是 `commands` 中的原始下标，顺序与 `commands` 一致。
    filtered: Vec<usize>,
    query: String,
    preedit: String,
    /// 当前高亮项在 `filtered` 中的下标。
    highlight: Option<usize>,
    /// 当前可见窗口在 `filtered` 中的起始下标。
    scroll: usize,
    open: bool,
    /// 选中时发出的命令。参数固定为 `{"id": …, "query": …}`。
    selection_command: Command,
    /// 外部显式指定的焦点归还目标。
    return_focus: Option<String>,
    /// 打开后从 `EventCtx::focus` 自动捕获的焦点归还目标。
    captured_return_focus: Option<String>,
    /// 全屏覆盖矩形。
    rect: Rect,
    /// 居中面板矩形。
    panel: Rect,
    /// 最近一次渲染查询框时得到的 IME 候选锚点。
    ///
    /// 查询文本变化后必须失效；`Widget::ime_anchor` 和 `Compose` 事件都只使用
    /// 已经由渲染确认过的坐标，避免候选窗先跳到面板左边缘再回跳。
    last_ime_anchor: Option<Pos>,
    scale: f32,
}

impl CommandPalette {
    /// 创建命令面板（初始关闭，查询为空）。
    pub fn new(id: impl Into<String>) -> Self {
        let mut palette = Self {
            id: id.into(),
            label: "命令面板".to_string(),
            placeholder: "搜索命令…".to_string(),
            commands: Vec::new(),
            filtered: Vec::new(),
            query: String::new(),
            preedit: String::new(),
            highlight: None,
            scroll: 0,
            open: false,
            selection_command: Command::app("command_palette.select", Json::Null),
            return_focus: None,
            captured_return_focus: None,
            rect: Rect::ZERO,
            panel: Rect::ZERO,
            last_ime_anchor: None,
            scale: 1.0,
        };
        palette.rebuild_filter(true);
        palette
    }

    /// 设置无障碍名称（同时用于面板标题）。
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// 设置查询框为空时的占位文字。
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// 替换完整命令列表。
    pub fn commands(mut self, commands: Vec<PaletteCommand>) -> Self {
        self.commands = commands;
        self.rebuild_filter(true);
        self
    }

    /// 追加一条命令。
    pub fn push_command(&mut self, command: PaletteCommand) {
        self.commands.push(command);
        self.rebuild_filter(false);
    }

    /// 设置选中命令时发出的 [`Command`]。
    ///
    /// 命令的原有 `App` / `Node` 形状会被保留，只替换参数为
    /// `{"id": 命令 id, "query": 当前查询}`。
    pub fn command(mut self, command: Command) -> Self {
        self.selection_command = command;
        self
    }

    /// 打开面板，并清空查询、preedit、高亮和滚动位置。
    ///
    /// 这不是事件处理路径，不会访问组件树或伪造焦点事件。
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.preedit.clear();
        self.last_ime_anchor = None;
        self.captured_return_focus = None;
        self.rebuild_filter(true);
    }

    /// 关闭面板。
    ///
    /// 这不是事件处理路径，不会访问组件树；事件路径里的关闭会通过
    /// [`EventCtx::request_focus`] 归还焦点。
    pub fn close(&mut self) {
        self.open = false;
        self.preedit.clear();
        self.last_ime_anchor = None;
    }

    /// 面板当前是否打开。
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 当前查询文字。
    pub fn query(&self) -> &str {
        &self.query
    }

    /// 程序化设置查询并重建过滤结果；查询是单行语义，段落分隔符会归一化为空格。
    ///
    /// 这会清空 preedit，并把高亮重置到第一条结果。
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = single_line_text(query);
        self.preedit.clear();
        self.last_ime_anchor = None;
        self.rebuild_filter(true);
    }

    /// 当前高亮项在**过滤结果**中的下标。
    pub fn highlighted(&self) -> Option<usize> {
        self.highlight
    }

    /// 当前高亮的命令。
    pub fn active_command(&self) -> Option<&PaletteCommand> {
        self.highlight
            .and_then(|index| self.filtered.get(index))
            .and_then(|command_index| self.commands.get(*command_index))
    }

    /// 返回完整命令列表的只读切片。
    pub fn all_commands(&self) -> &[PaletteCommand] {
        &self.commands
    }

    /// 返回当前过滤结果（保持原始命令顺序）。
    pub fn filtered_commands(&self) -> Vec<&PaletteCommand> {
        self.filtered
            .iter()
            .filter_map(|index| self.commands.get(*index))
            .collect()
    }

    /// 当前 IME 预编辑串。
    ///
    /// preedit 只用于显示，永远不会写入 [`CommandPalette::query`]。
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// 当前可用的焦点归还目标。
    ///
    /// 显式设置的目标优先；否则返回打开后从焦点事件捕获的旧焦点。
    pub fn return_focus_target(&self) -> Option<&str> {
        self.return_focus
            .as_deref()
            .or(self.captured_return_focus.as_deref())
    }

    /// 显式设置焦点归还目标，覆盖后续从焦点事件自动捕获的值。
    pub fn set_return_focus(&mut self, target: impl Into<String>) {
        self.return_focus = Some(target.into());
        self.captured_return_focus = None;
    }

    /// 清除显式设置和自动捕获的焦点归还目标。
    pub fn clear_return_focus(&mut self) {
        self.return_focus = None;
        self.captured_return_focus = None;
    }

    /// 居中面板矩形（`arrange` 之后有效）。
    pub fn panel_rect(&self) -> Rect {
        self.panel
    }

    /// 当前可见命令在过滤结果中的下标范围（左闭右开）。
    pub fn visible_range(&self) -> Range<usize> {
        let start = self.scroll.min(self.filtered.len());
        let end = start
            .saturating_add(self.visible_rows())
            .min(self.filtered.len());
        start..end
    }

    /// 重建过滤结果，并按需重置/夹紧高亮和滚动位置。
    fn rebuild_filter(&mut self, reset_highlight: bool) {
        let needle = self.query.trim().to_lowercase();
        self.filtered = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(index, command)| command.matches(&needle).then_some(index))
            .collect();

        if self.filtered.is_empty() {
            self.highlight = None;
            self.scroll = 0;
            return;
        }

        let next = if reset_highlight {
            0
        } else {
            self.highlight
                .unwrap_or(0)
                .min(self.filtered.len().saturating_sub(1))
        };
        self.highlight = Some(next);
        if reset_highlight {
            self.scroll = 0;
        }
        self.ensure_highlight_visible();
    }

    /// 确保高亮项落在当前可见窗口内。
    fn ensure_highlight_visible(&mut self) {
        let Some(highlight) = self.highlight else {
            self.scroll = 0;
            return;
        };
        let rows = self.visible_rows().max(1);
        let max_scroll = self.filtered.len().saturating_sub(rows);
        if highlight < self.scroll {
            self.scroll = highlight;
        } else if highlight >= self.scroll.saturating_add(rows) {
            self.scroll = highlight.saturating_add(1).saturating_sub(rows);
        }
        self.scroll = self.scroll.min(max_scroll);
    }

    /// 当前列表区域能完整容纳的行数（至少 1，避免除零和空页导航）。
    fn visible_rows(&self) -> usize {
        let rows = (self.list_rect().h / self.row_height()).floor() as usize;
        rows.max(1).min(self.filtered.len().max(1))
    }

    fn ui_scale(&self) -> f32 {
        normalize_scale(self.scale)
    }

    fn row_height(&self) -> f32 {
        (ROW_H * self.ui_scale()).max(1.0)
    }

    fn label_rect(&self) -> Rect {
        let pad = PANEL_PAD * self.ui_scale();
        let h = if self.label.is_empty() {
            0.0
        } else {
            LABEL_H * self.ui_scale()
        };
        Rect::new(
            self.panel.x + pad,
            self.panel.y + pad,
            (self.panel.w - pad * 2.0).max(0.0),
            h,
        )
    }

    fn query_rect(&self) -> Rect {
        let scale = self.ui_scale();
        let pad = PANEL_PAD * scale;
        let label = self.label_rect();
        let y = if self.label.is_empty() {
            self.panel.y + pad
        } else {
            label.bottom()
        };
        Rect::new(
            self.panel.x + pad,
            y,
            (self.panel.w - pad * 2.0).max(0.0),
            (QUERY_H * scale).min((self.panel.bottom() - pad - y).max(0.0)),
        )
    }

    fn list_rect(&self) -> Rect {
        let scale = self.ui_scale();
        let pad = PANEL_PAD * scale;
        let top = self.query_rect().bottom() + LIST_GAP * scale;
        let bottom = self.panel.bottom() - pad;
        Rect::new(
            self.panel.x + pad,
            top,
            (self.panel.w - pad * 2.0).max(0.0),
            (bottom - top).max(0.0),
        )
    }

    fn item_rect(&self, filtered_index: usize) -> Rect {
        let visible_index = filtered_index.saturating_sub(self.scroll);
        Rect::new(
            self.list_rect().x,
            self.list_rect().y + visible_index as f32 * self.row_height(),
            self.list_rect().w,
            self.row_height(),
        )
    }

    /// 命中当前可见命令行，返回过滤结果下标。
    fn hit_test(&self, pos: Pos) -> Option<usize> {
        let list = self.list_rect();
        if !list.contains(pos) || list.h <= 0.0 {
            return None;
        }
        let row = ((pos.y - list.y) / self.row_height()).floor() as usize;
        let index = self.scroll.checked_add(row)?;
        (index < self.visible_range().end).then_some(index)
    }

    /// 设置高亮，并返回是否需要重绘（高亮或滚动发生了变化）。
    fn set_highlight(&mut self, index: usize) -> bool {
        if index >= self.filtered.len() {
            return false;
        }
        let old_highlight = self.highlight;
        let old_scroll = self.scroll;
        self.highlight = Some(index);
        self.ensure_highlight_visible();
        old_highlight != self.highlight || old_scroll != self.scroll
    }

    /// 在事件路径中关闭面板，并归还焦点。非事件 API 不调用这里。
    fn close_in_event(&mut self, ctx: &mut EventCtx) -> EventResult {
        let target = self
            .return_focus_target()
            .filter(|target| *target != self.id())
            .map(str::to_string);
        self.open = false;
        self.preedit.clear();
        self.last_ime_anchor = None;
        ctx.clear_ime_candidate();
        if let Some(target) = target {
            ctx.request_focus(target);
        }
        EventResult::Relayout
    }

    /// 执行过滤结果中的一条命令；禁用项和越界项不会执行。
    fn activate_filtered(&mut self, ctx: &mut EventCtx, index: usize) -> EventResult {
        let Some(command) = self
            .filtered
            .get(index)
            .and_then(|command_index| self.commands.get(*command_index))
        else {
            return EventResult::Handled;
        };
        if command.disabled {
            return EventResult::Handled;
        }

        let id = command.id.clone();
        let args = Json::obj().set("id", id).set("query", self.query.clone());
        let command = crate::command_with_args(&self.selection_command, args);
        ctx.emit_command(command);
        self.close_in_event(ctx)
    }

    fn virtual_item_id(&self, filtered_index: usize) -> String {
        format!("{}#item{filtered_index}", self.id)
    }

    /// 查询输入框的虚拟无障碍节点 id。
    fn search_id(&self) -> String {
        format!("{}#search", self.id)
    }

    /// 结果列表框的虚拟无障碍节点 id。
    fn listbox_id(&self) -> String {
        format!("{}#listbox", self.id)
    }

    /// 查询框的可访问名称。
    fn search_label(&self) -> String {
        if self.label.is_empty() {
            "搜索命令".to_string()
        } else {
            format!("{}搜索", self.label)
        }
    }

    /// 解析当前可见的虚拟命令项 id。
    fn filtered_index_from_virtual(&self, target: &str) -> Option<usize> {
        if !self.open {
            return None;
        }
        let index = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#item")?
            .parse()
            .ok()?;
        self.visible_range().contains(&index).then_some(index)
    }
}

impl Widget for CommandPalette {
    fn id(&self) -> &str {
        &self.id
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn role(&self) -> Role {
        Role("dialog")
    }

    fn focusable(&self) -> bool {
        self.open
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn is_modal(&self) -> bool {
        self.open
    }

    fn flex(&self) -> FlexItem {
        FlexItem::fill()
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalize_scale(metrics.scale());
        let width = finite_extent(constraints.max.w, constraints.min.w);
        let height = finite_extent(constraints.max.h, constraints.min.h);
        constraints.constrain(Size::new(width, height))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.last_ime_anchor = None;
        self.scale = normalize_scale(metrics.scale());
        let scale = self.ui_scale();
        let margin = PANEL_MARGIN * scale;
        let label_h = if self.label.is_empty() {
            0.0
        } else {
            LABEL_H * scale
        };
        let rows = self.filtered.len().clamp(1, MAX_VISIBLE_ROWS) as f32;
        let desired_h =
            PANEL_PAD * 2.0 + label_h + QUERY_H * scale + LIST_GAP * scale + rows * ROW_H * scale;
        let max_w = PANEL_MAX_W * scale;
        let max_h = PANEL_MAX_H * scale;
        let avail_w = (rect.w - margin * 2.0).max(0.0);
        let avail_h = (rect.h - margin * 2.0).max(0.0);
        let width = max_w.min(avail_w).max(0.0);
        let height = desired_h.min(max_h).min(avail_h).max(0.0);
        self.panel = Rect::new(
            rect.x + (rect.w - width) * 0.5,
            rect.y + (rect.h - height) * 0.5,
            width,
            height,
        );
        self.ensure_highlight_visible();
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if !self.open {
            return EventResult::Ignored;
        }

        match event {
            UiEvent::Focus(true) => {
                if self.return_focus.is_none() && self.captured_return_focus.is_none() {
                    if let Some(previous) = ctx.focus.as_ref() {
                        if previous != &self.id {
                            self.captured_return_focus = Some(previous.clone());
                        }
                    }
                }
                EventResult::Handled
            }
            UiEvent::Focus(false) => {
                let had_preedit = !self.preedit.is_empty();
                self.preedit.clear();
                self.last_ime_anchor = None;
                ctx.clear_ime_candidate();
                if had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "select" => {
                let Some(index) = crate::action_arg_index(args, self.filtered.len()) else {
                    return EventResult::Handled;
                };
                let changed = self.set_highlight(index);
                if self
                    .active_command()
                    .map(|command| command.disabled)
                    .unwrap_or(true)
                {
                    return if changed {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                self.activate_filtered(ctx, index)
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                if repeat && !key.is_repeatable() {
                    return EventResult::Handled;
                }
                match key {
                    Key::Escape => self.close_in_event(ctx),
                    Key::Enter => {
                        let Some(index) = self.highlight else {
                            return EventResult::Handled;
                        };
                        self.activate_filtered(ctx, index)
                    }
                    Key::Up => self.move_highlight(-1),
                    Key::Down => self.move_highlight(1),
                    Key::Home => self.jump_highlight(0),
                    Key::End => self.jump_highlight(self.filtered.len().saturating_sub(1)),
                    Key::PageUp => self.move_highlight(-(self.visible_rows().max(1) as isize)),
                    Key::PageDown => self.move_highlight(self.visible_rows().max(1) as isize),
                    Key::Backspace => {
                        if self.query.pop().is_some() {
                            self.preedit.clear();
                            self.last_ime_anchor = None;
                            ctx.clear_ime_candidate();
                            self.rebuild_filter(true);
                            EventResult::Relayout
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Char(character)
                        if !character.is_control() && !modifiers.ctrl && !modifiers.alt =>
                    {
                        self.query
                            .push_str(&single_line_text(character.to_string()));
                        self.preedit.clear();
                        self.last_ime_anchor = None;
                        ctx.clear_ime_candidate();
                        self.rebuild_filter(true);
                        EventResult::Relayout
                    }
                    _ => EventResult::Handled,
                }
            }
            UiEvent::Text(text) => {
                let text = single_line_text(text.clone());
                if text.is_empty() {
                    return EventResult::Handled;
                }
                self.query.push_str(&text);
                self.preedit.clear();
                self.last_ime_anchor = None;
                ctx.clear_ime_candidate();
                self.rebuild_filter(true);
                EventResult::Relayout
            }
            UiEvent::Compose(text) => {
                let text = single_line_text(text.clone());
                if self.preedit == text {
                    return EventResult::Handled;
                }
                let anchor = self.last_ime_anchor;
                self.preedit = text;
                self.last_ime_anchor = None;
                if let Some(anchor) = anchor {
                    ctx.set_ime_candidate(anchor);
                }
                EventResult::Redraw
            }
            UiEvent::MouseUp {
                pos,
                button: MouseButton::Left,
                ..
            } => {
                if !self.panel.contains(*pos) {
                    return self.close_in_event(ctx);
                }
                let Some(index) = self.hit_test(*pos) else {
                    return EventResult::Handled;
                };
                let changed = self.set_highlight(index);
                if self
                    .active_command()
                    .map(|command| command.disabled)
                    .unwrap_or(true)
                {
                    return if changed {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                self.activate_filtered(ctx, index)
            }
            // 打开时是模态覆盖层：未知/底层事件也要在这里截断。
            _ => EventResult::Handled,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if !self.open || self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            self.last_ime_anchor = None;
            return;
        }
        let scale = self.ui_scale();
        let (panel_bg, panel_border, text_fg, muted, input_bg, input_border, item_bg) = {
            let theme = ctx.theme();
            let panel = theme.style(Role::PANEL, State::Normal);
            let text = theme.style(Role::TEXT, State::Normal);
            let input = theme.style(Role::TEXT_INPUT, State::Focused);
            let item = theme.style(Role::LIST_ITEM, State::Hovered);
            (
                panel.bg,
                panel.border,
                text.fg,
                theme.muted_text_color(),
                input.bg,
                input.border,
                item.bg,
            )
        };

        ctx.fill_rect(self.rect, Color::rgba(0.0, 0.0, 0.0, 0.55));
        ctx.fill_round_rect(self.panel, panel_bg, 8.0 * scale);
        ctx.stroke_round_rect(self.panel, panel_border, 1.0, 8.0 * scale);

        if !self.label.is_empty() {
            let label_rect = self.label_rect();
            let style = TextStyle::fg(text_fg).bold();
            let y = label_rect.y + ((label_rect.h - ctx.line_height(&style)) * 0.5).max(0.0);
            ctx.draw_text(Pos::new(label_rect.x, y), &self.label, &style);
        }

        let query = self.query_rect();
        let radius = 5.0 * scale;
        ctx.fill_round_rect(query, input_bg, radius);
        ctx.stroke_round_rect(query, input_border, 1.0, radius);

        let line_h = ctx.line_height(&TextStyle::fg(text_fg));
        let text_y = query.y + ((query.h - line_h) * 0.5).max(0.0);
        let text_x = query.x + ITEM_PAD * scale;
        let mut caret_x = text_x;
        ctx.push_clip(query);
        if self.query.is_empty() && self.preedit.is_empty() {
            ctx.draw_text(
                Pos::new(text_x, text_y),
                &self.placeholder,
                &TextStyle::fg(muted),
            );
        } else {
            let mut x = text_x;
            let text_style = TextStyle::fg(text_fg);
            if !self.query.is_empty() {
                x += ctx.draw_text(Pos::new(x, text_y), &self.query, &text_style);
            }
            if !self.preedit.is_empty() {
                let preedit_style = TextStyle::fg(text_fg).underline();
                ctx.draw_text(Pos::new(x, text_y), &self.preedit, &preedit_style);
            }
            caret_x = x;
        }
        ctx.pop_clip();
        let max_x = (query.right() - ITEM_PAD * scale).max(text_x);
        self.last_ime_anchor = Some(Pos::new(caret_x.clamp(text_x, max_x), text_y + line_h));

        let list = self.list_rect();
        if self.filtered.is_empty() {
            let style = TextStyle::fg(muted);
            let y = list.y + ((list.h - ctx.line_height(&style)) * 0.5).max(0.0);
            ctx.push_clip(list);
            ctx.draw_text(Pos::new(list.x + ITEM_PAD * scale, y), "无匹配命令", &style);
            ctx.pop_clip();
            return;
        }

        ctx.push_clip(list);
        for filtered_index in self.visible_range() {
            let Some(command) = self
                .filtered
                .get(filtered_index)
                .and_then(|command_index| self.commands.get(*command_index))
            else {
                continue;
            };
            let row = self.item_rect(filtered_index);
            let highlighted = self.highlight == Some(filtered_index);
            if highlighted {
                ctx.fill_round_rect(
                    Rect::new(row.x, row.y + 1.0, row.w, (row.h - 2.0).max(0.0)),
                    item_bg,
                    4.0 * scale,
                );
            }

            let title_color = if command.disabled { muted } else { text_fg };
            let style = TextStyle::fg(title_color);
            let y = row.y + ((row.h - ctx.line_height(&style)) * 0.5).max(0.0);
            ctx.draw_text(
                Pos::new(row.x + ITEM_PAD * scale, y),
                &command.title,
                &style,
            );

            if let Some(shortcut) = command.shortcut.as_ref() {
                let shortcut_style = TextStyle::fg(muted);
                let width = ctx.measure_text(shortcut, &shortcut_style).w;
                let sx = row.right() - ITEM_PAD * scale - width;
                ctx.draw_text(Pos::new(sx, y), shortcut, &shortcut_style);
            }
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .modal(self.open)
            .state("open", self.open)
            .state("results", self.filtered.len())
            .prop("commands", self.commands.len().to_string());
        if self.open && self.filtered.is_empty() {
            semantics = semantics.description("无匹配命令");
        }
        if self.open && !self.filtered.is_empty() {
            semantics = semantics.action_spec_named("select", InputKind::Number, "index");
        }
        semantics
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if self.open {
            self.last_ime_anchor
        } else {
            None
        }
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        if !self.open {
            return Vec::new();
        }

        let mut options = Vec::with_capacity(self.visible_range().len());
        for filtered_index in self.visible_range() {
            let Some(command) = self
                .filtered
                .get(filtered_index)
                .and_then(|command_index| self.commands.get(*command_index))
            else {
                continue;
            };
            let highlighted = self.highlight == Some(filtered_index);
            let mut semantics = Semantics::default()
                .exposed(true)
                .label(command.title.clone())
                .action("select")
                .selected(highlighted)
                .disabled(command.disabled)
                .state("highlighted", highlighted)
                .prop("command_id", command.id.clone());
            if let Some(shortcut) = command.shortcut.as_ref() {
                semantics = semantics
                    .description(shortcut.clone())
                    .prop("shortcut", shortcut.clone());
            }
            options.push(NodeInfo {
                id: self.virtual_item_id(filtered_index),
                role: Role::OPTION,
                rect: self.item_rect(filtered_index),
                focused: false,
                semantics,
                active_descendant: None,
                children: Vec::new(),
            });
        }

        let search = NodeInfo {
            id: self.search_id(),
            role: Role::TEXT_INPUT,
            rect: self.query_rect(),
            focused: false,
            semantics: Semantics::default()
                .exposed(true)
                .label(self.search_label())
                .value(self.query.clone())
                .action("focus")
                .prop("placeholder", self.placeholder.clone())
                .state("preedit", self.preedit.clone()),
            active_descendant: None,
            children: Vec::new(),
        };

        let mut listbox = Semantics::default()
            .exposed(true)
            .label("命令列表")
            .state("results", self.filtered.len())
            .prop("items", options.len().to_string());
        if self.filtered.is_empty() {
            listbox = listbox.description("无匹配命令");
        }
        if let Some(index) = self.highlight {
            if self.visible_range().contains(&index) {
                listbox = listbox.active_descendant(self.virtual_item_id(index));
            }
        }
        let list = NodeInfo {
            id: self.listbox_id(),
            role: Role::LISTBOX,
            rect: self.list_rect(),
            focused: false,
            semantics: listbox,
            active_descendant: None,
            children: options,
        };

        vec![search, list]
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        if !self.open {
            return None;
        }
        let known = target == self.search_id()
            || target == self.listbox_id()
            || self.filtered_index_from_virtual(target).is_some();
        known.then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let index = self.filtered_index_from_virtual(target)?;
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "select" => {
                Some(UiEvent::Action {
                    name: "select".to_string(),
                    args: Json::obj().set("index", index as i32),
                })
            }
            _ => None,
        }
    }
}

impl CommandPalette {
    /// 移动高亮并夹紧到边界；返回是否需要重绘。
    fn move_highlight(&mut self, delta: isize) -> EventResult {
        if self.filtered.is_empty() {
            return EventResult::Handled;
        }
        let current = self.highlight.unwrap_or(0) as isize;
        let last = self.filtered.len().saturating_sub(1) as isize;
        let next = current.saturating_add(delta).clamp(0, last) as usize;
        if self.set_highlight(next) {
            EventResult::Redraw
        } else {
            EventResult::Handled
        }
    }

    fn jump_highlight(&mut self, index: usize) -> EventResult {
        if self.filtered.is_empty() {
            return EventResult::Handled;
        }
        if self.set_highlight(index.min(self.filtered.len().saturating_sub(1))) {
            EventResult::Redraw
        } else {
            EventResult::Handled
        }
    }
}

fn normalize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn finite_extent(max: f32, min: f32) -> f32 {
    if max.is_finite() {
        max.max(0.0)
    } else if min.is_finite() {
        min.max(1.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextInput;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{FocusError, Modifiers, Stack, UiTree};

    const W: f32 = 800.0;
    const H: f32 = 600.0;

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[derive(Default)]
    struct Recorder {
        fills: Vec<Rect>,
        texts: Vec<String>,
        clip_depth: usize,
    }

    impl TextMetrics for Recorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for Recorder {
        fn size(&self) -> Size {
            Size::new(W, H)
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(rect);
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(text.to_string());
            text.chars().count() as f32 * 8.0
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth = self.clip_depth.saturating_sub(1);
        }
    }

    fn arrange(palette: &mut CommandPalette) {
        let mut cache = LayoutCache::new();
        let constraints = Constraints::tight(Size::new(W, H));
        let size = palette.measure(&Metrics, constraints, &mut cache);
        assert_eq!(size, Size::new(W, H));
        palette.arrange(Rect::new(0.0, 0.0, W, H), &Metrics, &mut cache);
    }

    fn ctx() -> EventCtx {
        EventCtx::new(None, Size::new(W, H))
    }

    fn key(palette: &mut CommandPalette, ctx: &mut EventCtx, key: Key) -> EventResult {
        palette.event(
            ctx,
            &UiEvent::Key {
                key,
                modifiers: Default::default(),
            },
        )
    }

    fn key_repeat(palette: &mut CommandPalette, ctx: &mut EventCtx, key: Key) -> EventResult {
        palette.event(
            ctx,
            &UiEvent::KeyRepeat {
                key,
                modifiers: Default::default(),
            },
        )
    }

    fn mouse_up(palette: &mut CommandPalette, ctx: &mut EventCtx, pos: Pos) -> EventResult {
        palette.event(
            ctx,
            &UiEvent::MouseUp {
                pos,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        )
    }

    fn sample() -> CommandPalette {
        CommandPalette::new("palette").commands(vec![
            PaletteCommand::new("vcs.commit", "提交变更")
                .keyword("Git")
                .keyword("SCM")
                .shortcut("Ctrl+Enter"),
            PaletteCommand::new("tool.log", "Git 日志").keyword("history"),
            PaletteCommand::new("edit.undo", "撤销").shortcut("Ctrl+Z"),
        ])
    }

    #[test]
    fn binding_reuses_shortcut_display() {
        let binding = Shortcut::ctrl_shift(Key::Char('s'), Command::app("save", Json::Null));
        let command = PaletteCommand::new("save", "保存").binding(&binding);
        assert_eq!(command.shortcut.as_deref(), Some("Ctrl+Shift+S"));
    }

    fn app_command(ctx: &EventCtx) -> (&str, &Json) {
        match ctx.commands.first().expect("expected one command") {
            Command::App { name, args } => (name, args),
            Command::Node { .. } => panic!("expected app command"),
        }
    }

    #[test]
    fn filter_matches_title_id_and_keywords_case_insensitively_in_original_order() {
        let mut palette = sample();
        palette.open();

        palette.set_query("GIT");
        let ids: Vec<&str> = palette
            .filtered_commands()
            .iter()
            .map(|command| command.id.as_str())
            .collect();
        assert_eq!(ids, vec!["vcs.commit", "tool.log"]);

        palette.set_query("VCS");
        assert_eq!(
            palette
                .filtered_commands()
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec!["vcs.commit"]
        );

        palette.set_query("history");
        assert_eq!(
            palette
                .filtered_commands()
                .iter()
                .map(|command| command.id.as_str())
                .collect::<Vec<_>>(),
            vec!["tool.log"]
        );
    }

    #[test]
    fn empty_result_has_no_active_command_and_explicit_description() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);
        palette.set_query("does-not-exist");

        assert_eq!(palette.highlighted(), None);
        assert!(palette.active_command().is_none());
        assert!(palette.filtered_commands().is_empty());
        assert_eq!(palette.semantics().description, "无匹配命令");
        let children = palette.a11y_virtual_children();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].role, Role::TEXT_INPUT);
        assert_eq!(children[0].semantics.value, "does-not-exist");
        let listbox = &children[1];
        assert_eq!(listbox.role, Role::LISTBOX);
        assert!(listbox.children.is_empty());
        assert_eq!(listbox.semantics.description, "无匹配命令");
        assert!(listbox.semantics.active_descendant.is_none());
    }

    #[test]
    fn up_down_and_repeat_move_highlight_without_wrapping() {
        let mut palette = sample();
        palette.open();
        let mut ctx = ctx();

        assert_eq!(key(&mut palette, &mut ctx, Key::Up), EventResult::Handled);
        assert_eq!(palette.highlighted(), Some(0));
        assert_eq!(key(&mut palette, &mut ctx, Key::Down), EventResult::Redraw);
        assert_eq!(palette.highlighted(), Some(1));
        assert_eq!(
            key_repeat(&mut palette, &mut ctx, Key::Down),
            EventResult::Redraw
        );
        assert_eq!(palette.highlighted(), Some(2));
        assert_eq!(
            key_repeat(&mut palette, &mut ctx, Key::Down),
            EventResult::Handled
        );
        assert_eq!(palette.highlighted(), Some(2));
    }

    #[test]
    fn home_end_page_keys_and_auto_scroll_keep_highlight_visible() {
        let commands = (0..24)
            .map(|index| PaletteCommand::new(format!("cmd.{index}"), format!("命令 {index}")))
            .collect();
        let mut palette = CommandPalette::new("palette").commands(commands);
        let mut viewport = EventCtx::new(None, Size::new(W, 300.0));
        let mut cache = LayoutCache::new();
        let constraints = Constraints::tight(Size::new(W, 300.0));
        palette.measure(&Metrics, constraints, &mut cache);
        palette.arrange(Rect::new(0.0, 0.0, W, 300.0), &Metrics, &mut cache);
        palette.open();

        assert_eq!(
            key(&mut palette, &mut viewport, Key::End),
            EventResult::Redraw
        );
        assert_eq!(palette.highlighted(), Some(23));
        assert!(palette.visible_range().contains(&23));
        assert!(palette.scroll > 0);

        assert_eq!(
            key(&mut palette, &mut viewport, Key::Home),
            EventResult::Redraw
        );
        assert_eq!(palette.highlighted(), Some(0));
        assert_eq!(palette.scroll, 0);

        let page = palette.visible_rows();
        assert_eq!(
            key(&mut palette, &mut viewport, Key::PageDown),
            EventResult::Redraw
        );
        assert_eq!(palette.highlighted(), Some(page));
        assert_eq!(
            key(&mut palette, &mut viewport, Key::PageUp),
            EventResult::Redraw
        );
        assert_eq!(palette.highlighted(), Some(0));
    }

    #[test]
    fn enter_executes_active_command_with_id_and_query_then_returns_focus() {
        let mut palette = sample();
        palette.open();
        let mut focus_ctx = EventCtx::new(Some("editor".to_string()), Size::new(W, H));
        palette.event(&mut focus_ctx, &UiEvent::Focus(true));
        palette.set_query("history");
        let mut ctx = ctx();

        assert_eq!(
            key(&mut palette, &mut ctx, Key::Enter),
            EventResult::Relayout
        );
        assert!(!palette.is_open());
        let (name, args) = app_command(&ctx);
        assert_eq!(name, "command_palette.select");
        assert_eq!(args.get("id").and_then(Json::as_str), Some("tool.log"));
        assert_eq!(args.get("query").and_then(Json::as_str), Some("history"));
        assert_eq!(ctx.focus_request.as_deref(), Some("editor"));
    }

    #[test]
    fn escape_closes_and_returns_captured_focus_but_repeat_is_ignored() {
        let mut palette = sample();
        palette.open();
        let mut focus_ctx = EventCtx::new(Some("editor".to_string()), Size::new(W, H));
        palette.event(&mut focus_ctx, &UiEvent::Focus(true));
        assert_eq!(palette.return_focus_target(), Some("editor"));

        let mut repeat_ctx = ctx();
        assert_eq!(
            key_repeat(&mut palette, &mut repeat_ctx, Key::Escape),
            EventResult::Handled
        );
        assert!(palette.is_open());
        assert!(repeat_ctx.focus_request.is_none());

        let mut close_ctx = ctx();
        assert_eq!(
            key(&mut palette, &mut close_ctx, Key::Escape),
            EventResult::Relayout
        );
        assert!(!palette.is_open());
        assert_eq!(close_ctx.focus_request.as_deref(), Some("editor"));
    }

    fn open_palette_tree() -> UiTree {
        let editor = TextInput::new("editor");
        let mut palette = sample();
        palette.set_return_focus("editor");
        let root = Stack::new("root")
            .push(Box::new(editor))
            .push(Box::new(palette));
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(W, H), &Metrics);
        assert!(tree.set_focus(Some("editor".to_string())).is_ok());
        let palette = tree
            .node_as_mut::<CommandPalette>("palette")
            .expect("palette node");
        palette.open();
        tree.mark_layout_dirty("palette");
        tree.request_layout();
        tree.layout(Size::new(W, H), &Metrics);
        assert_eq!(
            tree.set_focus(Some("editor".to_string())),
            Err(FocusError::Vetoed),
            "打开的面板必须构成真实模态作用域"
        );
        assert!(tree.set_focus(Some("palette".to_string())).is_ok());
        tree
    }

    fn assert_palette_closed_and_focus_restored(mut tree: UiTree) {
        tree.layout(Size::new(W, H), &Metrics);
        assert!(!tree.find("palette").expect("palette node").is_open());
        assert_eq!(tree.focus(), Some("editor"));
    }

    #[test]
    fn real_tree_escape_returns_focus_after_modal_scope_rebuild() {
        let mut tree = open_palette_tree();
        let event = UiEvent::Key {
            key: Key::Escape,
            modifiers: Default::default(),
        };
        assert!(tree.dispatch(&event).needs_relayout());
        assert_palette_closed_and_focus_restored(tree);
    }

    #[test]
    fn real_tree_enter_returns_focus_after_executing_command() {
        let mut tree = open_palette_tree();
        let event = UiEvent::Key {
            key: Key::Enter,
            modifiers: Default::default(),
        };
        assert!(tree.dispatch(&event).needs_relayout());
        assert_palette_closed_and_focus_restored(tree);
    }

    #[test]
    fn real_tree_backdrop_click_returns_focus() {
        let mut tree = open_palette_tree();
        let event = UiEvent::MouseUp {
            pos: Pos::new(2.0, 2.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        };
        assert!(tree.dispatch(&event).needs_relayout());
        assert_palette_closed_and_focus_restored(tree);
    }

    #[test]
    fn explicit_return_focus_wins_and_is_not_overwritten_by_focus_event() {
        let mut palette = sample();
        palette.set_return_focus("inspector");
        palette.open();
        let mut focus_ctx = EventCtx::new(Some("editor".to_string()), Size::new(W, H));
        palette.event(&mut focus_ctx, &UiEvent::Focus(true));
        assert_eq!(palette.return_focus_target(), Some("inspector"));

        let mut ctx = ctx();
        palette.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(1.0, 1.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("inspector"));
    }

    #[test]
    fn disabled_command_cannot_execute_by_keyboard_or_click() {
        let mut palette = CommandPalette::new("palette").commands(vec![
            PaletteCommand::new("disabled", "禁用命令").disabled(true),
            PaletteCommand::new("enabled", "可用命令"),
        ]);
        palette.open();
        arrange(&mut palette);
        let mut ctx = ctx();

        assert_eq!(
            key(&mut palette, &mut ctx, Key::Enter),
            EventResult::Handled
        );
        assert!(palette.is_open());
        assert!(ctx.commands.is_empty());

        let row = palette.item_rect(0);
        let pos = Pos::new(row.x + row.w * 0.5, row.y + row.h * 0.5);
        assert_eq!(mouse_up(&mut palette, &mut ctx, pos), EventResult::Handled);
        assert!(palette.is_open());
        assert!(ctx.commands.is_empty());
    }

    #[test]
    fn text_edits_query_while_compose_only_updates_preedit() {
        let mut palette = sample();
        palette.open();
        let mut ctx = ctx();

        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Text("git".to_string())),
            EventResult::Relayout
        );
        assert_eq!(palette.query(), "git");
        assert_eq!(palette.filtered_commands().len(), 2);

        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose("提交".to_string())),
            EventResult::Redraw
        );
        assert_eq!(palette.query(), "git");
        assert_eq!(palette.preedit(), "提交");

        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose(String::new())),
            EventResult::Redraw
        );
        assert_eq!(palette.preedit(), "");
        assert_eq!(palette.query(), "git");

        assert_eq!(
            key_repeat(&mut palette, &mut ctx, Key::Backspace),
            EventResult::Relayout
        );
        assert_eq!(palette.query(), "gi");
    }

    #[test]
    fn query_and_preedit_normalize_unicode_line_separators() {
        let mut palette =
            CommandPalette::new("palette").commands(vec![PaletteCommand::new("x", "alpha beta")]);
        palette.open();
        let mut ctx = ctx();

        palette.set_query("alpha\u{0085}beta");
        assert_eq!(palette.query(), "alpha beta");
        assert_eq!(
            palette.filtered_commands().len(),
            1,
            "过滤必须使用归一化后的查询"
        );

        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose("组\u{2028}字".into())),
            EventResult::Redraw
        );
        assert_eq!(palette.preedit(), "组 字");
        assert_eq!(palette.query(), "alpha beta");

        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Text(" gamma\r\ndelta".into())),
            EventResult::Relayout
        );
        assert_eq!(palette.query(), "alpha beta gamma delta");

        assert_eq!(
            palette.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Char('\u{2028}'),
                    modifiers: Default::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(palette.query(), "alpha beta gamma delta ");
        assert!(!palette
            .query()
            .chars()
            .any(|ch| matches!(ch, '\r' | '\n' | '\u{0085}' | '\u{2028}')));
    }

    #[test]
    fn select_action_rejects_fraction_non_finite_and_out_of_range_indexes() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);
        let before = palette.highlighted();
        let mut ctx = ctx();

        for value in [0.5_f64, -1.0, f64::NAN, f64::INFINITY, 99.0] {
            assert_eq!(
                palette.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "select".to_string(),
                        args: Json::obj().set("index", value),
                    },
                ),
                EventResult::Handled
            );
            assert!(palette.is_open(), "无效索引不得执行命令或关闭面板：{value}");
            assert!(ctx.commands.is_empty());
            assert_eq!(palette.highlighted(), before);
        }
    }

    #[test]
    fn compose_uses_rendered_caret_anchor_instead_of_query_left_edge() {
        let mut palette = sample();
        palette.open();
        palette.set_query("git");
        arrange(&mut palette);
        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        let anchor = palette.ime_anchor().expect("查询框渲染后必须发布 IME 锚点");
        assert!(anchor.x > palette.query_rect().x);

        let mut ctx = ctx();
        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose("提交".to_string())),
            EventResult::Redraw
        );
        assert_eq!(
            ctx.ime_candidate,
            Some(anchor),
            "组字事件必须复用上一帧的插入符坐标"
        );
        assert!(
            palette.ime_anchor().is_none(),
            "查询框内容变化后必须等待下一帧重新校准"
        );

        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        assert!(palette.ime_anchor().is_some());
        palette.close();
        assert!(palette.ime_anchor().is_none(), "关闭后不得残留 IME 锚点");
    }

    #[test]
    fn real_tree_exposes_command_palette_ime_anchor_and_pending_candidate() {
        let mut palette = sample();
        palette.open();
        let mut tree = UiTree::new(Box::new(palette));
        tree.layout(Size::new(W, H), &Metrics);
        tree.set_focus(Some("palette".to_string()))
            .expect("打开的命令面板应可聚焦");

        let mut recorder = Recorder::default();
        tree.render(&mut recorder);
        let anchor = tree
            .focused_ime_anchor()
            .expect("真实树中渲染后必须能查询到命令面板 IME 锚点");

        tree.dispatch(&UiEvent::Compose("重新".to_string()));
        assert_eq!(
            tree.take_pending_ime(),
            Some(anchor),
            "真实事件分发必须把候选窗请求钉到查询框插入符"
        );

        let mut recorder = Recorder::default();
        tree.render(&mut recorder);
        assert!(
            tree.focused_ime_anchor().is_some(),
            "组字串重绘后应重新发布持续 IME 锚点"
        );

        tree.dispatch(&UiEvent::Compose("提交".to_string()));
        assert!(
            tree.take_pending_ime().is_some(),
            "重新组字后必须产生新的候选窗请求"
        );
        tree.dispatch(&UiEvent::Text("提交".to_string()));
        assert_eq!(
            tree.take_pending_ime(),
            None,
            "提交查询文本后必须清掉提交前的候选窗坐标"
        );
    }

    #[test]
    fn blur_clears_preedit_ime_anchor_and_pending_candidate() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);
        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        assert!(palette.ime_anchor().is_some());

        let mut compose_ctx = ctx();
        assert_eq!(
            palette.event(&mut compose_ctx, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert_eq!(palette.preedit(), "ni");
        assert!(compose_ctx.ime_candidate.is_some());

        let mut blur_ctx = ctx();
        assert_eq!(
            palette.event(&mut blur_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(palette.preedit().is_empty(), "失焦必须清空组字串");
        assert!(
            palette.ime_anchor().is_none(),
            "失焦后不得继续发布旧插入符锚点"
        );
        assert!(
            blur_ctx.ime_candidate.is_none(),
            "失焦不得提交新的候选窗位置"
        );
    }

    #[test]
    fn key_char_appends_space_but_rejects_control_ctrl_and_plain_repeat() {
        let mut palette = sample();
        palette.open();
        let mut ctx = ctx();

        assert_eq!(
            key(&mut palette, &mut ctx, Key::Char(' ')),
            EventResult::Relayout
        );
        assert_eq!(palette.query(), " ");
        assert_eq!(
            key_repeat(&mut palette, &mut ctx, Key::Char(' ')),
            EventResult::Relayout
        );
        assert_eq!(palette.query(), "  ");

        assert_eq!(
            palette.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Char('\u{7}'),
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Handled
        );
        assert_eq!(palette.query(), "  ");

        assert_eq!(
            palette.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Char('x'),
                    modifiers: Modifiers {
                        ctrl: true,
                        ..Modifiers::default()
                    },
                },
            ),
            EventResult::Handled
        );
        assert_eq!(palette.query(), "  ");

        assert_eq!(
            key_repeat(&mut palette, &mut ctx, Key::Char('x')),
            EventResult::Handled
        );
        assert_eq!(palette.query(), "  ");
    }

    #[test]
    fn semantics_exposes_visible_options_and_virtual_select_action() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);

        assert_eq!(Widget::role(&palette), Role("dialog"));
        let semantics = palette.semantics();
        assert_eq!(semantics.label, "命令面板");
        assert_eq!(semantics.value, "");
        assert!(semantics.active_descendant.is_none());
        assert_eq!(semantics.modal, Some(true));

        // dialog 下只放查询框和结果列表；option 必须是 listbox 的子节点，
        // 否则 Web ARIA 镜像会因 option 缺少合法父角色而被读屏器忽略。
        let children = palette.a11y_virtual_children();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].id, "palette#search");
        assert_eq!(children[0].role, Role::TEXT_INPUT);
        assert_eq!(children[0].semantics.label, "命令面板搜索");
        assert_eq!(children[0].semantics.value, "");
        assert_eq!(children[0].rect, palette.query_rect());

        let listbox = &children[1];
        assert_eq!(listbox.id, "palette#listbox");
        assert_eq!(listbox.role, Role::LISTBOX);
        assert_eq!(listbox.semantics.label, "命令列表");
        assert_eq!(listbox.rect, palette.list_rect());
        let active_id = listbox
            .semantics
            .active_descendant
            .clone()
            .expect("active descendant");
        assert_eq!(active_id, "palette#item0");

        let options = &listbox.children;
        assert_eq!(options.len(), palette.visible_range().len());
        let first = &options[0];
        assert_eq!(first.id, active_id);
        assert_eq!(first.role, Role::OPTION);
        assert!(first
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "select"));
        assert_eq!(first.semantics.selected, Some(true));
        assert_eq!(
            first
                .semantics
                .state
                .get("highlighted")
                .and_then(Json::as_bool),
            Some(true)
        );
        assert!(options.iter().all(|child| !child.semantics.disabled));

        assert_eq!(
            palette.a11y_virtual_parent("palette#search").as_deref(),
            Some("palette")
        );
        assert_eq!(
            palette.a11y_virtual_parent("palette#listbox").as_deref(),
            Some("palette")
        );
        assert_eq!(
            palette.a11y_virtual_parent(&active_id).as_deref(),
            Some("palette")
        );

        let translated = palette
            .a11y_virtual_event(
                &active_id,
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                },
            )
            .expect("click should map to select");
        match translated {
            UiEvent::Action { name, args } => {
                assert_eq!(name, "select");
                assert_eq!(args.get("index").and_then(Json::as_f64), Some(0.0));
            }
            _ => panic!("expected action"),
        }
    }

    #[test]
    fn disabled_option_reports_disabled_in_semantics() {
        let mut palette = CommandPalette::new("palette").commands(vec![PaletteCommand::new(
            "disabled",
            "禁用命令",
        )
        .disabled(true)]);
        palette.open();
        arrange(&mut palette);
        let children = palette.a11y_virtual_children();
        let child = &children[1].children[0];
        assert!(child.semantics.disabled);
        assert!(child
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "select"));
    }

    #[test]
    fn click_option_executes_and_click_backdrop_closes_without_command() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);
        let row = palette.item_rect(1);
        let item_pos = Pos::new(row.x + 12.0, row.y + row.h * 0.5);
        let mut item_ctx = ctx();
        assert_eq!(
            mouse_up(&mut palette, &mut item_ctx, item_pos),
            EventResult::Relayout
        );
        assert!(!palette.is_open());
        let (_, args) = app_command(&item_ctx);
        assert_eq!(args.get("id").and_then(Json::as_str), Some("tool.log"));

        palette.open();
        arrange(&mut palette);
        let mut backdrop_ctx = ctx();
        assert_eq!(
            mouse_up(&mut palette, &mut backdrop_ctx, Pos::new(2.0, 2.0)),
            EventResult::Relayout
        );
        assert!(!palette.is_open());
        assert!(backdrop_ctx.commands.is_empty());
    }

    #[test]
    fn closed_palette_ignores_events_and_does_not_render() {
        let mut palette = sample();
        let mut ctx = ctx();
        assert_eq!(
            key(&mut palette, &mut ctx, Key::Escape),
            EventResult::Ignored
        );
        assert_eq!(
            mouse_up(&mut palette, &mut ctx, Pos::new(10.0, 10.0)),
            EventResult::Ignored
        );
        assert!(palette.a11y_virtual_children().is_empty());

        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        assert!(recorder.fills.is_empty());
        assert!(recorder.texts.is_empty());
    }

    #[test]
    fn open_palette_renders_scrim_panel_and_empty_result_message() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);
        palette.set_query("no-match");
        let mut recorder = Recorder::default();
        palette.render(&mut recorder);

        assert!(recorder.fills.contains(&palette.rect));
        assert!(recorder.texts.iter().any(|text| text == "无匹配命令"));
        assert_eq!(recorder.clip_depth, 0, "render 必须成对 push/pop clip");
    }
}
