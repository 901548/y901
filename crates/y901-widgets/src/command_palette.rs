//! 命令面板：键盘优先的应用命令检索与执行入口。
//!
//! `CommandPalette` 是一个全屏的 `Stack` 覆盖层：打开时绘制遮罩和居中面板，
//! 关闭时既不绘制也不接收事件。它只负责“选中了哪条命令”，真正的业务动作
//! 通过 [`CommandPalette::command`] 配置的 [`y901_ui::Command`] 发出。

use std::ops::Range;

use y901_ui::theme::ThemeTokens;
use y901_ui::typography::TypographyMetrics;
use y901_ui::{
    BidiParagraph, Color, Command, Constraints, DocumentSelection, EventCtx, EventResult, FlexItem,
    FontGeneration, InputKind, Json, Key, MouseButton, NodeInfo, Pos, Rect, RenderCtx, Role,
    Semantics, Shortcut, Size, State, TextDirection, TextMetrics, TextStoreCapabilities,
    TextStoreRevision, TextStoreSnapshot, TextStyle, TypographyStyle, UiEvent, Widget,
};

use crate::{
    single_line_text,
    text_input::{ime_surrounding_window, shape_visual_text, VisualLineShape},
};

/// 面板最大宽度（逻辑像素）。
const PANEL_MAX_W: f32 = 640.0;
/// 面板最大高度（逻辑像素）。
const PANEL_MAX_H: f32 = 460.0;
/// 面板与视口边缘的最小留白。
const PANEL_MARGIN: f32 = 24.0;
/// 一次最多显示的命令行数。
const MAX_VISIBLE_ROWS: usize = 8;
/// 查询框插入符线宽（与 `TextInput` 保持一致）。
const CARET_W: f32 = 1.5;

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
    /// 与上述锚点同帧缓存的完整插入符矩形。
    last_ime_caret_rect: Option<Rect>,
    /// 查询内容或组合生命周期变化时推进的 IME 快照修订号。
    text_store_revision: TextStoreRevision,
    /// 最近一次 `Focus(true)` 是否来自 `:focus-visible` 来源。
    ///
    /// 只在键盘/程序化聚焦时为真，用于决定是否绘制主题焦点环；指针聚焦不画。
    focus_visible: bool,
    /// 框架 `UiEvent::Focus(bool)` 的本地镜像，供敏感写回事件做失败关闭门控。
    focused: bool,
    scale: f32,
    tokens: ThemeTokens,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// 最近一次 measure/arrange 得到的 styled 行高（物理像素）。
    styled_line_h: f32,
    /// 最近一次面板布局消费的字体 generation；render-only 换字体时据此重建面板。
    layout_generation: Option<FontGeneration>,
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
            last_ime_caret_rect: None,
            text_store_revision: TextStoreRevision::new(0),
            focus_visible: false,
            focused: false,
            scale: 1.0,
            tokens: ThemeTokens::DEFAULT,
            typography: None,
            styled_line_h: 0.0,
            layout_generation: None,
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

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 面板标题、查询框（含占位与 IME preedit）、空态提示、命令标题与快捷键
    /// 全部走 styled 度量/绘制 hook；标题栏、查询框和命令行会在 styled 行高
    /// 超过主题基线时增高，不改变未设置时的既有几何。文字颜色仍来自主题状态。
    /// 与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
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
        self.focus_visible = false;
        self.query.clear();
        self.preedit.clear();
        self.touch_ime_text_state();
        self.captured_return_focus = None;
        self.rebuild_filter(true);
    }

    /// 关闭面板。
    ///
    /// 这不是事件处理路径，不会访问组件树；事件路径里的关闭会通过
    /// [`EventCtx::request_focus`] 归还焦点。
    pub fn close(&mut self) {
        let was_open = self.open;
        self.open = false;
        self.focus_visible = false;
        self.focused = false;
        self.preedit.clear();
        if was_open {
            self.bump_text_store_revision();
        }
        self.invalidate_ime_anchor();
    }

    /// 面板当前是否打开。
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 组件记录的聚焦状态（框架 `UiEvent::Focus(bool)` 的镜像）。
    ///
    /// 权威来源仍是 `UiTree::focus()`；正常派发路径下两者一致。该状态只用于
    /// IME 删除等必须确认控件仍持有焦点的敏感写回门控，不改变打开/关闭语义。
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// 当前查询文字。
    pub fn query(&self) -> &str {
        &self.query
    }

    /// 程序化设置查询并重建过滤结果；查询是单行语义，段落分隔符会归一化为空格。
    ///
    /// 这会清空 preedit，并把高亮重置到第一条结果。
    pub fn set_query(&mut self, query: impl Into<String>) {
        let next = single_line_text(query);
        let query_changed = self.query != next;
        self.query = next;
        self.preedit.clear();
        if query_changed {
            self.touch_ime_text_state();
        } else {
            self.invalidate_ime_anchor();
        }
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

    fn panel_pad(&self) -> f32 {
        self.tokens.spacing.lg.max(0.0) * self.ui_scale()
    }

    fn update_styled_line_h(&mut self, metrics: &dyn TextMetrics) {
        self.styled_line_h = match &self.typography {
            Some(typography) => {
                let line_h = metrics.line_height_styled(typography);
                if line_h.is_finite() {
                    line_h.max(0.0)
                } else {
                    0.0
                }
            }
            None => 0.0,
        };
    }

    fn effective_styled_line_h(&self) -> f32 {
        if self.typography.is_some() && self.styled_line_h.is_finite() {
            self.styled_line_h.max(0.0)
        } else {
            0.0
        }
    }

    fn label_height(&self) -> f32 {
        if self.label.is_empty() {
            0.0
        } else {
            let base = self.tokens.typography.line_height.max(0.0) * self.ui_scale();
            if self.typography.is_some() {
                base.max(self.effective_styled_line_h())
            } else {
                base
            }
        }
    }

    fn query_height(&self) -> f32 {
        let base = self.tokens.control.height.max(0.0) * self.ui_scale();
        if self.typography.is_some() {
            base.max(
                self.effective_styled_line_h()
                    + 2.0 * self.tokens.control.padding_y.max(0.0) * self.ui_scale(),
            )
        } else {
            base
        }
    }

    fn list_gap(&self) -> f32 {
        self.tokens.control.gap.max(0.0) * self.ui_scale()
    }

    fn row_height(&self) -> f32 {
        let logical = self.tokens.control.height.max(0.0) + self.tokens.spacing.xs.max(0.0);
        let base = (logical * self.ui_scale()).max(1.0);
        if self.typography.is_some() {
            let padded =
                self.effective_styled_line_h() + self.tokens.spacing.xs.max(0.0) * self.ui_scale();
            base.max(padded).max(1.0)
        } else {
            base
        }
    }

    fn label_rect(&self) -> Rect {
        let pad = self.panel_pad();
        let h = self.label_height();
        Rect::new(
            self.panel.x + pad,
            self.panel.y + pad,
            (self.panel.w - pad * 2.0).max(0.0),
            h,
        )
    }

    fn query_rect(&self) -> Rect {
        let pad = self.panel_pad();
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
            self.query_height()
                .min((self.panel.bottom() - pad - y).max(0.0))
                .max(0.0),
        )
    }

    fn list_rect(&self) -> Rect {
        let pad = self.panel_pad();
        let top = self.query_rect().bottom() + self.list_gap();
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

    /// 按当前度量重建居中面板与内部区域；render-only 缩放/换字体也必须复用。
    fn apply_layout_metrics(&mut self, metrics: &dyn TextMetrics) {
        self.invalidate_ime_anchor();
        self.scale = normalize_scale(metrics.scale());
        self.tokens = metrics.theme_tokens();
        self.update_styled_line_h(metrics);
        self.layout_generation = Some(metrics.font_generation());
        let scale = self.ui_scale();
        let margin = PANEL_MARGIN * scale;
        let label_h = self.label_height();
        let rows = self.filtered.len().clamp(1, MAX_VISIBLE_ROWS) as f32;
        let desired_h = self.panel_pad() * 2.0
            + label_h
            + self.query_height()
            + self.list_gap()
            + rows * self.row_height();
        let max_w = PANEL_MAX_W * scale;
        let max_h = PANEL_MAX_H * scale;
        let avail_w = (self.rect.w - margin * 2.0).max(0.0);
        let avail_h = (self.rect.h - margin * 2.0).max(0.0);
        let width = max_w.min(avail_w).max(0.0);
        let height = desired_h.min(max_h).min(avail_h).max(0.0);
        self.panel = Rect::new(
            self.rect.x + (self.rect.w - width) * 0.5,
            self.rect.y + (self.rect.h - height) * 0.5,
            width,
            height,
        );
        self.ensure_highlight_visible();
    }

    fn sync_layout_metrics(&mut self, metrics: &dyn TextMetrics) {
        let scale = normalize_scale(metrics.scale());
        let tokens = metrics.theme_tokens();
        let generation = metrics.font_generation();
        if self.scale != scale
            || self.tokens != tokens
            || self.layout_generation != Some(generation)
        {
            self.apply_layout_metrics(metrics);
        }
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
        let store_changed = self.open;
        self.open = false;
        self.focus_visible = false;
        self.focused = false;
        self.preedit.clear();
        if store_changed {
            self.bump_text_store_revision();
        }
        self.invalidate_ime_anchor();
        ctx.clear_ime_candidate();
        if let Some(target) = target {
            ctx.request_focus(target);
        }
        EventResult::Relayout
    }

    fn invalidate_ime_anchor(&mut self) {
        self.last_ime_anchor = None;
        self.last_ime_caret_rect = None;
    }

    fn bump_text_store_revision(&mut self) {
        self.text_store_revision = self.text_store_revision.next();
    }

    fn touch_ime_text_state(&mut self) {
        self.bump_text_store_revision();
        self.invalidate_ime_anchor();
    }

    /// 仅 preedit 内容或生命周期变化：保持已提交修订号不变，只使上一帧坐标失效。
    fn touch_ime_preedit_state(&mut self) {
        self.invalidate_ime_anchor();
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

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        crate::style::popup_ink_overflow(metrics, self.typography.as_ref())
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalize_scale(metrics.scale());
        self.tokens = metrics.theme_tokens();
        self.update_styled_line_h(metrics);
        // measure 不重建面板；清空 generation，确保随后 render 会用新度量重排。
        self.layout_generation = None;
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
        self.apply_layout_metrics(metrics);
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
                self.focused = true;
                self.focus_visible = ctx.is_focus_visible();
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
                self.focused = false;
                self.focus_visible = false;
                self.preedit.clear();
                self.invalidate_ime_anchor();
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
                            self.touch_ime_text_state();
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
                        self.touch_ime_text_state();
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
                self.touch_ime_text_state();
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
                self.touch_ime_preedit_state();
                if let Some(anchor) = anchor {
                    ctx.set_ime_candidate(anchor);
                }
                EventResult::Redraw
            }
            UiEvent::ComposeSnapshot(preedit) => {
                let text = single_line_text(preedit.text().to_owned());
                if self.preedit == text {
                    return EventResult::Handled;
                }
                let anchor = self.last_ime_anchor;
                self.preedit = text;
                self.touch_ime_preedit_state();
                if let Some(anchor) = anchor {
                    ctx.set_ime_candidate(anchor);
                }
                EventResult::Redraw
            }
            UiEvent::DeleteSurroundingText(request) => {
                if !self.open || !self.focused {
                    return EventResult::Ignored;
                }
                let cursor = self.query.len();
                if !request.matches_buffer(
                    self.text_store_revision,
                    &self.query,
                    DocumentSelection::new(cursor, cursor),
                ) {
                    return EventResult::Ignored;
                }
                self.query.replace_range(request.range(), "");
                self.preedit.clear();
                self.touch_ime_text_state();
                ctx.clear_ime_candidate();
                self.rebuild_filter(true);
                EventResult::Relayout
            }
            UiEvent::ReplaceTextRange(request) => {
                if !self.open || !self.focused {
                    return EventResult::Ignored;
                }
                let replacement = single_line_text(request.replacement().to_owned());
                if replacement != request.replacement() {
                    return EventResult::Ignored;
                }
                let cursor = self.query.len();
                if !request.matches_buffer(
                    self.text_store_revision,
                    &self.query,
                    DocumentSelection::new(cursor, cursor),
                ) {
                    return EventResult::Ignored;
                }
                let range = request.range();
                let had_preedit = !self.preedit.is_empty();
                let replaced = &self.query[range.clone()] != replacement.as_str();
                if replaced {
                    self.query.replace_range(range, &replacement);
                }
                if replaced || had_preedit {
                    self.preedit.clear();
                    self.touch_ime_text_state();
                    ctx.clear_ime_candidate();
                    self.rebuild_filter(true);
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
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
            self.invalidate_ime_anchor();
            return;
        }
        {
            let metrics: &dyn TextMetrics = &*ctx;
            self.sync_layout_metrics(metrics);
        }
        let scale = self.ui_scale();
        let tokens = self.tokens;
        let typography = self.typography.clone();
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
        let panel_radius = tokens.radius.lg * scale;
        let border_width = tokens.border.width * scale;
        crate::style::paint_popup_shadow(ctx, self.panel, panel_radius);
        ctx.fill_round_rect(self.panel, panel_bg, panel_radius);
        ctx.stroke_round_rect(self.panel, panel_border, border_width, panel_radius);

        if !self.label.is_empty() {
            let label_rect = self.label_rect();
            let style = match &typography {
                Some(typography) => crate::style::typography_text_style(typography, text_fg),
                None => TextStyle::fg(text_fg).bold(),
            };
            let line_h = match &typography {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&style),
            };
            let y = label_rect.y + ((label_rect.h - line_h) * 0.5).max(0.0);
            let origin = Pos::new(label_rect.x, y);
            ctx.push_clip(label_rect);
            match &typography {
                Some(typography) => {
                    ctx.draw_text_styled(origin, &self.label, &style, typography);
                }
                None => {
                    ctx.draw_text(origin, &self.label, &style);
                }
            }
            ctx.pop_clip();
        }

        let query = self.query_rect();
        let radius = tokens.radius.md * scale;
        ctx.fill_round_rect(query, input_bg, radius);
        ctx.stroke_round_rect(query, input_border, border_width, radius);
        if self.focus_visible {
            crate::style::paint_focus_ring(ctx, query, radius);
        }

        let query_style = match &typography {
            Some(typography) => crate::style::typography_text_style(typography, text_fg),
            None => TextStyle::fg(text_fg),
        };
        let line_h = match &typography {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&query_style),
        };
        let text_y = query.y + ((query.h - line_h) * 0.5).max(0.0);
        let item_pad = tokens.control.padding_x * scale;
        let text_x = query.x + item_pad;
        let query_clip = Rect::new(
            text_x,
            query.y,
            (query.right() - item_pad - text_x).max(0.0),
            query.h,
        );
        let mut caret_x = text_x;
        ctx.push_clip(query_clip);
        if self.query.is_empty() && self.preedit.is_empty() {
            let placeholder_style = match &typography {
                Some(typography) => crate::style::typography_text_style(typography, muted),
                None => TextStyle::fg(muted),
            };
            let origin = Pos::new(text_x, text_y);
            match &typography {
                Some(typography) => {
                    ctx.draw_text_styled(origin, &self.placeholder, &placeholder_style, typography);
                }
                None => {
                    ctx.draw_text(origin, &self.placeholder, &placeholder_style);
                }
            }
        } else {
            let preedit_style = match &typography {
                Some(typography) => {
                    let mut style = crate::style::typography_text_style(typography, text_fg);
                    style.underline = true;
                    style
                }
                None => TextStyle::fg(text_fg).underline(),
            };
            let (base_direction, pieces) = layout_command_text(
                &*ctx,
                &self.query,
                &self.preedit,
                &query_style,
                &preedit_style,
                typography.as_ref(),
            );
            let total_width = pieces
                .iter()
                .map(|piece| piece.width)
                .fold(0.0_f32, |sum, width| sum + width);
            let content_right = query.right() - item_pad;
            let mut pen_x = if base_direction == TextDirection::Rtl {
                (content_right - total_width).max(text_x)
            } else {
                text_x
            };
            for piece in pieces {
                let (text, style) = match piece.source {
                    CommandTextSource::Query => (&self.query[piece.range.clone()], &query_style),
                    CommandTextSource::Preedit => {
                        (&self.preedit[piece.range.clone()], &preedit_style)
                    }
                };
                let origin = Pos::new(pen_x, text_y);
                match typography.as_ref() {
                    Some(typography) => {
                        ctx.draw_text_directional_styled(
                            origin,
                            text,
                            style,
                            typography,
                            piece.direction,
                        );
                    }
                    None => {
                        ctx.draw_text_directional(origin, text, style, piece.direction);
                    }
                }
                if let Some(end_x) = piece.logical_end_x {
                    caret_x = pen_x + end_x;
                }
                pen_x += piece.width;
            }
        }
        ctx.pop_clip();
        let max_x = (query.right() - item_pad).max(text_x);
        let caret_x = caret_x.clamp(text_x, max_x);
        if caret_x.is_finite() && text_y.is_finite() && line_h.is_finite() && line_h > 0.0 {
            self.last_ime_anchor = Some(Pos::new(caret_x, text_y + line_h));
            self.last_ime_caret_rect = Some(Rect::new(caret_x, text_y, CARET_W, line_h));
        } else {
            self.invalidate_ime_anchor();
        }

        let list = self.list_rect();
        if self.filtered.is_empty() {
            let style = match &typography {
                Some(typography) => crate::style::typography_text_style(typography, muted),
                None => TextStyle::fg(muted),
            };
            let line_h = match &typography {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&style),
            };
            let y = list.y + ((list.h - line_h) * 0.5).max(0.0);
            let origin = Pos::new(list.x + item_pad, y);
            ctx.push_clip(list);
            match &typography {
                Some(typography) => {
                    ctx.draw_text_styled(origin, "无匹配命令", &style, typography);
                }
                None => {
                    ctx.draw_text(origin, "无匹配命令", &style);
                }
            }
            ctx.pop_clip();
            return;
        }

        let disabled_opacity = tokens.disabled_alpha();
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
                    tokens.radius.md * scale,
                );
            }

            let dimmed = command.disabled;
            if dimmed {
                ctx.push_opacity(disabled_opacity);
            }
            let title_color = if dimmed { muted } else { text_fg };
            let style = match &typography {
                Some(typography) => crate::style::typography_text_style(typography, title_color),
                None => TextStyle::fg(title_color),
            };
            let line_h = match &typography {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&style),
            };
            let y = row.y + ((row.h - line_h) * 0.5).max(0.0);
            let inner_left = row.x + item_pad;
            let inner_right = (row.right() - item_pad).max(inner_left);
            let shortcut_width = command
                .shortcut
                .as_ref()
                .map(|shortcut| {
                    let shortcut_style = match &typography {
                        Some(typography) => crate::style::typography_text_style(typography, muted),
                        None => TextStyle::fg(muted),
                    };
                    match &typography {
                        Some(typography) => ctx.measure_text_styled(shortcut, typography).w,
                        None => ctx.measure_text(shortcut, &shortcut_style).w,
                    }
                    .max(0.0)
                })
                .unwrap_or(0.0);
            let shortcut_left = if command.shortcut.is_some() {
                (inner_right - shortcut_width).clamp(inner_left, inner_right)
            } else {
                inner_right
            };
            let title_right = if command.shortcut.is_some() {
                (shortcut_left - tokens.control.gap.max(0.0) * scale).max(inner_left)
            } else {
                inner_right
            };
            let title_clip = Rect::new(
                inner_left,
                row.y,
                (title_right - inner_left).max(0.0),
                row.h,
            );
            let title_origin = Pos::new(inner_left, y);
            ctx.push_clip(title_clip);
            match &typography {
                Some(typography) => {
                    ctx.draw_text_styled(title_origin, &command.title, &style, typography);
                }
                None => {
                    ctx.draw_text(title_origin, &command.title, &style);
                }
            }
            ctx.pop_clip();

            if let Some(shortcut) = command.shortcut.as_ref() {
                let shortcut_style = match &typography {
                    Some(typography) => crate::style::typography_text_style(typography, muted),
                    None => TextStyle::fg(muted),
                };
                let sx = inner_right - shortcut_width;
                let shortcut_clip = Rect::new(
                    shortcut_left,
                    row.y,
                    (inner_right - shortcut_left).max(0.0),
                    row.h,
                );
                let shortcut_origin = Pos::new(sx, y);
                ctx.push_clip(shortcut_clip);
                match &typography {
                    Some(typography) => {
                        ctx.draw_text_styled(
                            shortcut_origin,
                            shortcut,
                            &shortcut_style,
                            typography,
                        );
                    }
                    None => {
                        ctx.draw_text(shortcut_origin, shortcut, &shortcut_style);
                    }
                }
                ctx.pop_clip();
            }
            if dimmed {
                ctx.pop_opacity();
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

    fn ime_caret_rect(&self) -> Option<Rect> {
        if self.open {
            self.last_ime_caret_rect
        } else {
            None
        }
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if !self.open {
            return None;
        }
        let selection = DocumentSelection::new(self.query.len(), self.query.len());
        let window = ime_surrounding_window(&self.query, selection)?;
        TextStoreSnapshot::capture(
            self.text_store_revision,
            &self.query,
            window,
            selection,
            true,
            !self.preedit.is_empty(),
            capabilities,
        )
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
                .selected(highlighted)
                .disabled(command.disabled)
                .state("highlighted", highlighted)
                .prop("command_id", command.id.clone());
            if !command.disabled {
                semantics = semantics.action("select");
            }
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
        let disabled = self
            .filtered
            .get(index)
            .and_then(|command_index| self.commands.get(*command_index))
            .is_none_or(|command| command.disabled);
        if disabled {
            return None;
        }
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

#[derive(Clone, Copy)]
enum CommandTextSource {
    Query,
    Preedit,
}

struct CommandTextPiece {
    source: CommandTextSource,
    range: Range<usize>,
    direction: TextDirection,
    width: f32,
    logical_end_x: Option<f32>,
}

fn layout_command_text(
    metrics: &dyn TextMetrics,
    query: &str,
    preedit: &str,
    query_style: &TextStyle,
    preedit_style: &TextStyle,
    typography: Option<&TypographyStyle>,
) -> (TextDirection, Vec<CommandTextPiece>) {
    let mut combined = String::with_capacity(query.len().saturating_add(preedit.len()));
    combined.push_str(query);
    combined.push_str(preedit);
    let bidi = BidiParagraph::new(&combined, TextDirection::Auto);
    let base_direction = bidi.direction();
    let query_len = query.len();
    let total_len = combined.len();
    let mut pieces = Vec::new();
    for run in bidi.runs_for_line(0..total_len) {
        let query_part =
            (run.range.start < query_len).then(|| run.range.start..run.range.end.min(query_len));
        let preedit_part =
            (run.range.end > query_len).then(|| run.range.start.max(query_len)..run.range.end);
        let part_order = if run.direction == TextDirection::Rtl {
            [
                preedit_part.map(|range| (CommandTextSource::Preedit, range)),
                query_part.map(|range| (CommandTextSource::Query, range)),
            ]
        } else {
            [
                query_part.map(|range| (CommandTextSource::Query, range)),
                preedit_part.map(|range| (CommandTextSource::Preedit, range)),
            ]
        };
        for (source, global_range) in part_order.into_iter().flatten() {
            if global_range.is_empty() {
                continue;
            }
            let (slice, style, local_range) = match source {
                CommandTextSource::Query => (
                    &query[global_range.clone()],
                    query_style,
                    global_range.clone(),
                ),
                CommandTextSource::Preedit => {
                    let range = (global_range.start - query_len)..(global_range.end - query_len);
                    (&preedit[range.clone()], preedit_style, range)
                }
            };
            let shape = shape_command_text(metrics, slice, style, typography, run.direction);
            pieces.push(CommandTextPiece {
                source,
                range: local_range,
                direction: run.direction,
                width: shape.width,
                logical_end_x: (global_range.end == total_len)
                    .then(|| shaped_logical_end_x(&shape, slice, run.direction)),
            });
        }
    }
    (base_direction, pieces)
}

fn shape_command_text(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    direction: TextDirection,
) -> VisualLineShape {
    match typography {
        Some(typography) => {
            let view = TypographyMetrics::new(metrics, typography);
            shape_visual_text(&view, text, style, direction)
        }
        None => shape_visual_text(metrics, text, style, direction),
    }
}

fn shaped_logical_end_x(shape: &VisualLineShape, text: &str, direction: TextDirection) -> f32 {
    let mut end_x: Option<f32> = None;
    for caret in &shape.carets {
        if caret.offset != text.len() || !caret.x.is_finite() {
            continue;
        }
        end_x = Some(match end_x {
            Some(previous) if direction == TextDirection::Rtl => previous.min(caret.x),
            Some(previous) => previous.max(caret.x),
            None => caret.x,
        });
    }
    end_x.unwrap_or_else(|| {
        if direction == TextDirection::Rtl {
            0.0
        } else {
            shape.width.max(0.0)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typography_test_support::GaussianShadowCall;
    use crate::TextInput;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{
        BorderTokens, ControlMetrics, FocusRing, RadiusTokens, ShadowTokens, SpacingTokens,
        ThemeTokens, TypographyTokens,
    };
    use y901_ui::Theme;
    use y901_ui::{
        cluster_boundaries, FocusError, Modifiers, ShapedLineMetrics, Stack, TextCaret, UiTree,
    };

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
    fn render_aligns_rtl_query_to_content_right_and_anchors_logical_end() {
        for styled in [false, true] {
            let mut palette = sample();
            if styled {
                palette = palette.typography(TypographyStyle::new("DejaVu Sans"));
            }
            palette.open();
            palette.set_query("אב");
            arrange(&mut palette);

            let tokens = *Theme::DARK.tokens();
            let query = palette.query_rect();
            let content_left = query.x + tokens.control.padding_x;
            let content_right = query.right() - tokens.control.padding_x;
            let expected_clip = Rect::new(
                content_left,
                query.y,
                (content_right - content_left).max(0.0),
                query.h,
            );
            let expected_x = content_right - 16.0;

            let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
            palette.render(&mut recorder);
            assert_eq!(
                recorder.directional_texts.len(),
                1,
                "纯 RTL 查询应作为一个方向化 run 绘制"
            );
            let rendered = &recorder.directional_texts[0];
            assert_eq!(rendered.text, "אב");
            assert_eq!(
                rendered.origin.x, expected_x,
                "RTL 查询必须在查询内容区右对齐"
            );
            assert_eq!(rendered.direction, TextDirection::Rtl);
            assert!(!rendered.underline, "正文查询不得带 preedit 下划线");
            assert_eq!(rendered.clip, Some(expected_clip));

            let anchor = palette.ime_anchor().expect("渲染后必须发布 IME 锚点");
            let rect = Widget::ime_caret_rect(&palette).expect("渲染后必须发布 caret 矩形");
            assert_eq!(
                anchor.x, expected_x,
                "RTL 查询的逻辑末端位于视觉左缘，不能按 LTR 宽度累加"
            );
            assert_eq!(anchor.x, rect.x);
            assert_eq!(rect.bottom(), anchor.y);

            let mut compose_ctx = ctx();
            assert_eq!(
                palette.event(&mut compose_ctx, &UiEvent::Compose("גד".to_string())),
                EventResult::Redraw
            );
            assert_eq!(
                compose_ctx.ime_candidate,
                Some(anchor),
                "RTL 查询进入组合态时必须复用上一帧逻辑末端锚点"
            );
            assert_eq!(recorder.clip_depth, 0);
            assert!(recorder.clip_stack.is_empty());
            assert!(!recorder.clip_mismatch);
        }
    }

    #[test]
    fn render_orders_rtl_query_after_preedit_and_anchors_preedit_logical_end() {
        let mut palette = sample();
        palette.open();
        palette.set_query("אב");
        arrange(&mut palette);
        let mut event_ctx = ctx();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Compose("גד".to_string())),
            EventResult::Redraw
        );

        let tokens = *Theme::DARK.tokens();
        let query = palette.query_rect();
        let content_left = query.x + tokens.control.padding_x;
        let content_right = query.right() - tokens.control.padding_x;
        let expected_clip = Rect::new(
            content_left,
            query.y,
            (content_right - content_left).max(0.0),
            query.h,
        );
        let preedit_x = content_right - 32.0;
        let query_x = content_right - 16.0;

        let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut recorder);
        assert_eq!(
            recorder
                .directional_texts
                .iter()
                .map(|text| text.text.as_str())
                .collect::<Vec<_>>(),
            vec!["גד", "אב"],
            "RTL 段落中 preedit 是逻辑后缀，必须在视觉左侧先绘制"
        );
        let preedit = &recorder.directional_texts[0];
        assert_eq!(preedit.origin.x, preedit_x);
        assert_eq!(preedit.direction, TextDirection::Rtl);
        assert!(preedit.underline, "preedit 必须保留下划线样式");
        assert_eq!(preedit.clip, Some(expected_clip));
        let query = &recorder.directional_texts[1];
        assert_eq!(query.origin.x, query_x);
        assert_eq!(query.direction, TextDirection::Rtl);
        assert!(!query.underline);
        assert_eq!(query.clip, Some(expected_clip));

        let anchor = palette.ime_anchor().expect("渲染后必须发布 IME 锚点");
        let rect = Widget::ime_caret_rect(&palette).expect("渲染后必须发布 caret 矩形");
        assert_eq!(
            anchor.x, preedit_x,
            "活动 RTL preedit 的逻辑末端位于整段视觉左缘"
        );
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder.clip_stack.is_empty());
        assert!(!recorder.clip_mismatch);
    }

    #[test]
    fn render_places_mixed_direction_preedit_at_logical_end_boundary() {
        // RTL query + LTR preedit：段落方向仍为 RTL，preedit 在视觉左侧，
        // 其逻辑末端位于预编辑块右缘、紧贴查询起点。
        let mut palette = sample();
        palette.open();
        palette.set_query("אב");
        arrange(&mut palette);
        let mut event_ctx = ctx();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Compose("cd".to_string())),
            EventResult::Redraw
        );
        let tokens = *Theme::DARK.tokens();
        let query = palette.query_rect();
        let content_left = query.x + tokens.control.padding_x;
        let content_right = query.right() - tokens.control.padding_x;
        let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut recorder);
        assert_eq!(
            recorder
                .directional_texts
                .iter()
                .map(|text| (text.text.as_str(), text.origin.x, text.direction))
                .collect::<Vec<_>>(),
            vec![
                ("cd", content_right - 32.0, TextDirection::Ltr),
                ("אב", content_right - 16.0, TextDirection::Rtl),
            ]
        );
        let anchor = palette.ime_anchor().expect("混合方向 preedit 锚点");
        let rect = Widget::ime_caret_rect(&palette).expect("混合方向 preedit caret");
        assert_eq!(
            anchor.x,
            content_right - 16.0,
            "LTR preedit 逻辑末端在右缘，而非 RTL 段落视觉左缘"
        );
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);

        // LTR query + RTL preedit：查询从左侧开始，preedit 在其右侧；
        // RTL preedit 的逻辑末端位于自身左缘，即查询/preedit 边界。
        let mut palette = sample();
        palette.open();
        palette.set_query("ab");
        arrange(&mut palette);
        let mut event_ctx = ctx();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Compose("גד".to_string())),
            EventResult::Redraw
        );
        let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut recorder);
        assert_eq!(
            recorder
                .directional_texts
                .iter()
                .map(|text| (text.text.as_str(), text.origin.x, text.direction))
                .collect::<Vec<_>>(),
            vec![
                ("ab", content_left, TextDirection::Ltr),
                ("גד", content_left + 16.0, TextDirection::Rtl),
            ]
        );
        let anchor = palette.ime_anchor().expect("混合方向 preedit 锚点");
        let rect = Widget::ime_caret_rect(&palette).expect("混合方向 preedit caret");
        assert_eq!(
            anchor.x,
            content_left + 16.0,
            "RTL preedit 的逻辑末端位于预编辑块左缘"
        );
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
    }

    #[test]
    fn ime_caret_rect_tracks_query_and_fails_closed_while_composing() {
        let mut palette = sample();
        palette.open();
        palette.set_query("git");
        arrange(&mut palette);
        assert!(
            Widget::ime_caret_rect(&palette).is_none(),
            "查询框渲染前不得发明 caret 矩形"
        );

        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        let anchor = Widget::ime_anchor(&palette).expect("渲染后必须发布 anchor");
        let rect = Widget::ime_caret_rect(&palette).expect("渲染后必须发布 caret 矩形");
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        assert_eq!((rect.w, rect.h), (CARET_W, 16.0));
        assert!(rect.x > palette.query_rect().x);

        let mut ctx = ctx();
        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose("提交".to_string())),
            EventResult::Redraw
        );
        assert!(Widget::ime_anchor(&palette).is_none());
        assert!(
            Widget::ime_caret_rect(&palette).is_none(),
            "组字串变化后、重渲染前不得复用旧矩形"
        );
        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        let composing = Widget::ime_caret_rect(&palette).expect("活动组合态仍应发布几何矩形");
        let composing_anchor = Widget::ime_anchor(&palette).expect("活动组合态仍应发布锚点");
        assert_eq!(composing.x, composing_anchor.x);
        assert_eq!(composing.bottom(), composing_anchor.y);

        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Text("x".to_string())),
            EventResult::Relayout
        );
        assert!(Widget::ime_caret_rect(&palette).is_none());
        assert!(Widget::ime_anchor(&palette).is_none());
        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        let appended = Widget::ime_caret_rect(&palette).expect("提交后应重建矩形");
        assert!(appended.x > rect.x, "查询增长后插入符必须右移");
    }

    #[test]
    fn ime_surrounding_snapshot_is_revisioned_bounded_and_fail_closed() {
        let mut palette = sample();
        assert!(
            Widget::ime_text_store_snapshot(&palette, TextStoreCapabilities::READ_ONLY_SURROUNDING)
                .is_none(),
            "关闭的命令面板不得导出 surrounding text"
        );

        palette.open();
        palette.set_query("e\u{0301}x");
        arrange(&mut palette);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING.with_caret_rect(true);
        let initial = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("打开的命令面板应导出查询文本快照");
        assert_eq!(initial.revision(), palette.text_store_revision);
        assert_eq!(initial.text(), "e\u{0301}x");
        assert_eq!(initial.window_start(), 0);
        assert_eq!(initial.window_end(), 4);
        assert_eq!(initial.document_len(), 4);
        assert_eq!(initial.selection(), DocumentSelection::new(4, 4));
        assert!(initial.is_editable());
        assert!(initial.is_full_document());
        assert_eq!(initial.capabilities(), capabilities);

        let mut recorder = Recorder::default();
        palette.render(&mut recorder);
        let after_render =
            Widget::ime_text_store_snapshot(&palette, capabilities).expect("纯渲染不得改变快照");
        assert_eq!(
            after_render.revision(),
            initial.revision(),
            "渲染、布局和滚动不得推进文本存储修订号"
        );

        let mut ctx = ctx();
        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert!(
            Widget::ime_text_store_snapshot(&palette, capabilities).is_none(),
            "活动组合态不得导出已提交正文快照"
        );
        assert_eq!(
            palette.event(&mut ctx, &UiEvent::Compose(String::new())),
            EventResult::Redraw
        );
        let after_compose = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("取消组合后必须恢复快照");
        assert_eq!(
            after_compose.revision(),
            initial.revision(),
            "preedit lifecycle must not advance the committed revision"
        );
        assert_eq!(after_compose.text(), "e\u{0301}x");

        let text = format!("{}e\u{0301}x{}", "a".repeat(600), "b".repeat(600));
        palette.set_query(&text);
        let bounded = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("长查询应返回包含插入符的有界窗口");
        assert!(!bounded.is_full_document());
        assert!(bounded.text().len() <= crate::text_input::IME_SURROUNDING_MAX_BYTES);
        assert_eq!(bounded.document_len(), text.len());
        assert_eq!(bounded.window_end(), text.len());
        assert_eq!(
            bounded.selection(),
            DocumentSelection::new(text.len(), text.len())
        );
        assert_eq!(
            y901_ui::snap(&text, bounded.window_start()),
            bounded.window_start()
        );

        palette.close();
        assert!(Widget::ime_text_store_snapshot(&palette, capabilities).is_none());
        assert!(Widget::ime_caret_rect(&palette).is_none());
        assert!(Widget::ime_anchor(&palette).is_none());
    }

    #[test]
    fn ime_delete_surrounding_text_updates_query_and_rejects_stale_revisions() {
        let mut palette = sample();
        palette.open();
        palette.set_query("a中x");
        arrange(&mut palette);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = palette.text_store_revision;
        let snapshot = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("open palette query must expose a writable snapshot");
        let request = y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, 31, 1, 0)
            .expect("delete trailing x");

        let mut event_ctx = ctx();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored,
            "打开但未聚焦的面板不得接受直接投递的 IME 写回"
        );
        assert_eq!(palette.query, "a中x");
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(palette.is_focused());
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Relayout
        );
        assert_eq!(palette.query, "a中");
        assert!(palette.text_store_revision > revision);
        let before_stale = palette.query.clone();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored
        );
        assert_eq!(palette.query, before_stale);

        let fresh = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("fresh snapshot after query deletion");
        let delete_during_preedit = y901_ui::TextStoreDeleteRequest::from_wayland(&fresh, 32, 3, 0)
            .expect("delete 中 on the pre-composition revision");
        let revision_before_composition = palette.text_store_revision;
        let _ = palette.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(
            palette.text_store_revision, revision_before_composition,
            "preedit lifecycle must not advance the committed revision"
        );
        assert_eq!(
            palette.event(
                &mut event_ctx,
                &UiEvent::DeleteSurroundingText(delete_during_preedit)
            ),
            EventResult::Relayout
        );
        assert_eq!(palette.query, "a");
        assert_eq!(palette.preedit, "");
        assert!(palette.text_store_revision > revision_before_composition);
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Focus(false)),
            EventResult::Handled
        );
        assert!(!palette.is_focused());
    }

    #[test]
    fn ime_replace_text_range_updates_query_filter_and_rejects_stale_or_newline() {
        let mut palette = sample();
        palette.open();
        palette.set_query("a中x");
        arrange(&mut palette);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = palette.text_store_revision;
        let snapshot = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("open palette query must expose a writable snapshot");
        let request = y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, 31, 1..4, "文")
            .expect("replace the complete CJK cluster");

        let mut event_ctx = ctx();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Ignored,
            "打开但未聚焦的面板不得接受直接投递的 IME 写回"
        );
        assert_eq!(palette.query, "a中x");
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Relayout
        );
        assert_eq!(palette.query, "a文x");
        assert!(palette.text_store_revision > revision);
        let before_stale = palette.query.clone();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request)),
            EventResult::Ignored
        );
        assert_eq!(palette.query, before_stale);

        let fresh = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("fresh snapshot after query replacement");
        let newline = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 32, 0..0, "\n")
            .expect("empty-range insertion request");
        let before_invalid = palette.text_store_revision;
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::ReplaceTextRange(newline)),
            EventResult::Ignored
        );
        assert_eq!(palette.query, before_stale);
        assert_eq!(palette.text_store_revision, before_invalid);

        let filter_snapshot = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("snapshot before filter-rebuilding replacement");
        let filter_request =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&filter_snapshot, 33, 0..5, "git")
                .expect("replace the whole query");
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::ReplaceTextRange(filter_request)),
            EventResult::Relayout
        );
        assert_eq!(palette.query, "git");
        assert_eq!(
            palette.filtered_commands().len(),
            2,
            "replacement must rebuild the filtered command list"
        );

        let preedit_snapshot = Widget::ime_text_store_snapshot(&palette, capabilities)
            .expect("snapshot before composition");
        let clear_request =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&preedit_snapshot, 34, 0..3, "")
                .expect("delete query during composition");
        let revision_before_compose = palette.text_store_revision;
        let _ = palette.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(palette.text_store_revision, revision_before_compose);
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::ReplaceTextRange(clear_request)),
            EventResult::Relayout
        );
        assert_eq!(palette.query, "");
        assert_eq!(palette.preedit, "");
        assert_eq!(palette.filtered_commands().len(), 3);
        assert!(palette.text_store_revision > revision_before_compose);
    }

    #[test]
    fn real_tree_exposes_command_palette_ime_anchor_and_pending_candidate() {
        let mut palette = sample();
        palette.open();
        let revision = palette.text_store_revision;
        let mut tree = UiTree::new(Box::new(palette));
        tree.layout(Size::new(W, H), &Metrics);
        tree.set_focus(Some("palette".to_string()))
            .expect("打开的命令面板应可聚焦");

        let mut recorder = Recorder::default();
        tree.render(&mut recorder);
        let anchor = tree
            .focused_ime_anchor()
            .expect("真实树中渲染后必须能查询到命令面板 IME 锚点");
        let rect = tree
            .focused_ime_caret_rect()
            .expect("真实树中渲染后必须能查询到命令面板完整 caret 矩形");
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        let snapshot = tree
            .focused_ime_text_store_snapshot(TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .expect("真实树中焦点命令面板必须导出只读快照");
        assert_eq!(snapshot.text(), "");
        assert_eq!(snapshot.selection(), DocumentSelection::new(0, 0));
        assert_eq!(snapshot.revision(), revision);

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
        assert!(
            child.semantics.actions.is_empty(),
            "disabled options must not expose executable semantic actions"
        );
        assert!(
            palette
                .a11y_virtual_event(
                    &child.id,
                    &UiEvent::Action {
                        name: "click".to_string(),
                        args: Json::Null,
                    },
                )
                .is_none(),
            "disabled options must reject virtual accessibility actions"
        );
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

    struct ScaledMetrics(f32);

    impl TextMetrics for ScaledMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0 * self.0, 16.0 * self.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.0
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    #[derive(Clone, Copy)]
    struct RecordedFill {
        rect: Rect,
        radius: f32,
    }

    #[derive(Clone, Copy)]
    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
    }

    struct RecordedText {
        origin: Pos,
        text: String,
        opacity: f32,
        clip: Option<Rect>,
    }

    struct RecordedDirectionalText {
        origin: Pos,
        text: String,
        direction: TextDirection,
        underline: bool,
        clip: Option<Rect>,
    }

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<RecordedFill>,
        gaussian_shadows: Vec<GaussianShadowCall>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<RecordedText>,
        directional_texts: Vec<RecordedDirectionalText>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
        clip_stack: Vec<Rect>,
        clip_mismatch: bool,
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
                directional_texts: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
                clip_stack: Vec::new(),
                clip_mismatch: false,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.last().copied().unwrap_or(1.0)
        }
    }

    impl TextMetrics for TokenRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 8.0 * self.scale,
                16.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
            self.shaped_line_directional(text, style, TextDirection::Auto)
        }

        fn shaped_line_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            direction: TextDirection,
        ) -> Option<ShapedLineMetrics> {
            let direction = if direction == TextDirection::Auto {
                BidiParagraph::new(text, TextDirection::Auto).direction()
            } else {
                direction
            };
            let width = text.chars().count() as f32 * 8.0 * self.scale;
            let carets = cluster_boundaries(text)
                .into_iter()
                .map(|offset| {
                    let before = text[..offset].chars().count() as f32 * 8.0 * self.scale;
                    TextCaret {
                        offset,
                        x: if direction == TextDirection::Rtl {
                            width - before
                        } else {
                            before
                        },
                    }
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for TokenRecorder {
        fn size(&self) -> Size {
            Size::new(W, H)
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(RecordedFill { rect, radius: 0.0 });
        }

        fn fill_round_rect(&mut self, rect: Rect, _color: Color, radius: f32) {
            self.fills.push(RecordedFill { rect, radius });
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
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius,
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(RecordedText {
                origin,
                text: text.to_string(),
                opacity: self.current_opacity(),
                clip: self.clip_stack.last().copied(),
            });
            text.chars().count() as f32 * 8.0 * self.scale
        }

        fn draw_text_directional(
            &mut self,
            origin: Pos,
            text: &str,
            style: &TextStyle,
            direction: TextDirection,
        ) -> f32 {
            self.directional_texts.push(RecordedDirectionalText {
                origin,
                text: text.to_string(),
                direction,
                underline: style.underline,
                clip: self.clip_stack.last().copied(),
            });
            self.draw_text(origin, text, style)
        }

        fn draw_text_directional_styled(
            &mut self,
            origin: Pos,
            text: &str,
            style: &TextStyle,
            _typography: &TypographyStyle,
            direction: TextDirection,
        ) -> f32 {
            self.directional_texts.push(RecordedDirectionalText {
                origin,
                text: text.to_string(),
                direction,
                underline: style.underline,
                clip: self.clip_stack.last().copied(),
            });
            self.draw_text(origin, text, style)
        }

        fn push_clip(&mut self, rect: Rect) {
            self.clip_depth += 1;
            self.clip_stack.push(rect);
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
            if self.clip_stack.pop().is_none() {
                self.clip_mismatch = true;
            }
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
    fn render_consumes_theme_tokens_for_surfaces_padding_and_disabled_opacity() {
        let mut palette = CommandPalette::new("palette").commands(vec![
            PaletteCommand::new("off", "禁用命令")
                .shortcut("Ctrl+D")
                .disabled(true),
            PaletteCommand::new("on", "启用命令").shortcut("Ctrl+E"),
        ]);
        palette.open();
        arrange(&mut palette);

        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        palette.render(&mut recorder);

        let panel = palette.panel_rect();
        let panel_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == panel)
            .expect("面板背景");
        assert_eq!(panel_fill.radius, tokens.radius.lg, "面板圆角必须来自令牌");
        let panel_stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == panel)
            .expect("面板描边");
        assert_eq!(panel_stroke.width, tokens.border.width);
        assert_eq!(panel_stroke.radius, tokens.radius.lg);
        assert_eq!(
            recorder.gaussian_shadows.len(),
            1,
            "面板必须绘制一层主题投影"
        );
        let (shadow_rect, shadow_color, shadow_radius, shadow_offset, shadow_sigma) =
            recorder.gaussian_shadows[0];
        assert_eq!(shadow_rect, panel);
        assert_eq!(shadow_radius, tokens.radius.lg);
        assert_eq!(
            shadow_color,
            Color::rgba(0.0, 0.0, 0.0, tokens.shadow.alpha)
        );
        assert_eq!(shadow_offset, (0.0, tokens.shadow.offset_y));
        assert_eq!(
            shadow_sigma,
            tokens.shadow.blur * 0.5,
            "blur 半径按 CSS 语义换算为 σ"
        );
        assert_eq!(
            palette.ink_overflow(&recorder),
            Some(tokens.shadow.offset_y + (3.0 * tokens.shadow.blur * 0.5).ceil()),
            "面板脏区边距必须覆盖投影 halo"
        );

        let query = palette.query_rect();
        let query_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == query)
            .expect("查询框背景");
        assert_eq!(
            query_fill.radius, tokens.radius.md,
            "查询框圆角必须来自令牌"
        );
        let query_stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == query)
            .expect("查询框描边");
        assert_eq!(query_stroke.width, tokens.border.width);
        assert_eq!(query_stroke.radius, tokens.radius.md);

        let row = palette.item_rect(0);
        let row_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect.x == row.x && (fill.rect.y - (row.y + 1.0)).abs() < 0.001)
            .expect("高亮行背景");
        assert_eq!(row_fill.radius, tokens.radius.md, "高亮行圆角必须来自令牌");

        let title = recorder
            .texts
            .iter()
            .find(|text| text.text == "禁用命令")
            .expect("禁用命令标题");
        assert_eq!(
            title.origin.x,
            row.x + tokens.control.padding_x,
            "行内边距必须来自 ControlMetrics::padding_x"
        );
        assert_eq!(
            title.opacity, tokens.disabled_opacity,
            "禁用命令必须使用主题的 disabled_opacity"
        );
        let shortcut = recorder
            .texts
            .iter()
            .find(|text| text.text == "Ctrl+D")
            .expect("禁用命令快捷键");
        let inner_left = row.x + tokens.control.padding_x;
        let inner_right = row.right() - tokens.control.padding_x;
        let shortcut_width = "Ctrl+D".chars().count() as f32 * 8.0;
        let shortcut_left = inner_right - shortcut_width;
        assert_eq!(
            title.clip,
            Some(Rect::new(
                inner_left,
                row.y,
                (shortcut_left - tokens.control.gap - inner_left).max(0.0),
                row.h,
            )),
            "禁用行标题必须裁剪到快捷键左侧"
        );
        assert_eq!(
            shortcut.clip,
            Some(Rect::new(shortcut_left, row.y, shortcut_width, row.h,)),
            "快捷键必须裁剪到行内自己的内容矩形"
        );
        let enabled = recorder
            .texts
            .iter()
            .find(|text| text.text == "启用命令")
            .expect("启用命令标题");
        assert_eq!(enabled.opacity, 1.0, "启用命令不得被禁用透明度污染");

        assert_eq!(recorder.opacity_pushes, vec![tokens.disabled_opacity]);
        assert!(recorder.opacity_stack.is_empty(), "pop_opacity 必须配对");
        assert!(!recorder.opacity_mismatch);
        assert_eq!(recorder.clip_depth, 0, "render 必须成对 push/pop clip");
        assert!(recorder.clip_stack.is_empty());
        assert!(!recorder.clip_mismatch);

        // 默认主题：与默认令牌一致的常量保持原视觉。
        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut default_recorder);
        let panel = palette.panel_rect();
        let query = palette.query_rect();
        let row = palette.item_rect(0);
        let panel_fill = default_recorder
            .fills
            .iter()
            .find(|fill| fill.rect == panel)
            .expect("默认面板背景");
        assert_eq!(panel_fill.radius, ThemeTokens::DEFAULT.radius.lg);
        let query_fill = default_recorder
            .fills
            .iter()
            .find(|fill| fill.rect == query)
            .expect("默认查询框背景");
        assert_eq!(query_fill.radius, ThemeTokens::DEFAULT.radius.md);
        let title = default_recorder
            .texts
            .iter()
            .find(|text| text.text == "禁用命令")
            .expect("默认禁用标题");
        assert_eq!(title.opacity, ThemeTokens::DEFAULT.disabled_opacity);
        assert_eq!(
            title.origin.x,
            row.x + ThemeTokens::DEFAULT.control.padding_x
        );
    }

    #[test]
    fn render_clips_long_label_query_placeholder_and_preedit_to_content_rects() {
        let long_label = "L".repeat(120);
        let long_placeholder = "P".repeat(120);
        let long_query = "Q".repeat(120);
        let long_preedit = "I".repeat(120);
        let mut palette = CommandPalette::new("palette")
            .label(long_label.clone())
            .placeholder(long_placeholder.clone())
            .commands(vec![PaletteCommand::new("noop", "noop")]);
        palette.open();
        arrange(&mut palette);

        let tokens = *Theme::DARK.tokens();
        let item_pad = tokens.control.padding_x;
        let label_rect = palette.label_rect();
        let query = palette.query_rect();
        let expected_query_clip = Rect::new(
            query.x + item_pad,
            query.y,
            (query.right() - item_pad - (query.x + item_pad)).max(0.0),
            query.h,
        );
        assert!(
            expected_query_clip.x >= query.x + tokens.border.width,
            "查询文字裁剪区必须避开左边框"
        );
        assert!(
            expected_query_clip.right() <= query.right() - tokens.border.width,
            "查询文字裁剪区必须避开右边框"
        );

        let mut empty_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut empty_recorder);
        let label = empty_recorder
            .texts
            .iter()
            .find(|text| text.text == long_label)
            .expect("超长标题必须绘制");
        assert_eq!(label.clip, Some(label_rect));
        let placeholder = empty_recorder
            .texts
            .iter()
            .find(|text| text.text == long_placeholder)
            .expect("超长占位文字必须绘制");
        assert_eq!(placeholder.clip, Some(expected_query_clip));
        assert_eq!(empty_recorder.clip_depth, 0);
        assert!(empty_recorder.clip_stack.is_empty());
        assert!(!empty_recorder.clip_mismatch);

        palette.set_query(long_query.clone());
        let mut event_ctx = ctx();
        assert_eq!(
            palette.event(&mut event_ctx, &UiEvent::Compose(long_preedit.clone())),
            EventResult::Redraw
        );
        let mut query_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut query_recorder);
        let query_text = query_recorder
            .texts
            .iter()
            .find(|text| text.text == long_query)
            .expect("超长查询文字必须绘制");
        assert_eq!(query_text.clip, Some(expected_query_clip));
        let preedit = query_recorder
            .texts
            .iter()
            .find(|text| text.text == long_preedit)
            .expect("超长预编辑文字必须绘制");
        assert_eq!(preedit.clip, Some(expected_query_clip));
        assert!(
            query_recorder
                .texts
                .iter()
                .all(|text| text.text != long_placeholder),
            "有查询内容时不得继续绘制占位文字"
        );
        assert_eq!(query_recorder.clip_depth, 0);
        assert!(query_recorder.clip_stack.is_empty());
        assert!(!query_recorder.clip_mismatch);
    }

    #[test]
    fn render_clips_row_title_and_shortcut_without_overlap() {
        let long_title = "T".repeat(120);
        let shortcut = "Ctrl+Shift+Alt+Meta+F12";
        let oversized_shortcut = "K".repeat(120);
        let mut palette = CommandPalette::new("palette").commands(vec![
            PaletteCommand::new("row0", long_title.clone()).shortcut(shortcut),
            PaletteCommand::new("row1", "second row"),
            PaletteCommand::new("row2", "oversized shortcut").shortcut(oversized_shortcut.clone()),
        ]);
        palette.open();
        arrange(&mut palette);

        let tokens = *Theme::DARK.tokens();
        let item_pad = tokens.control.padding_x;
        let gap = tokens.control.gap;
        let list = palette.list_rect();
        let row0 = palette.item_rect(0);
        let row1 = palette.item_rect(1);
        let row2 = palette.item_rect(2);
        let inner_left = row0.x + item_pad;
        let inner_right = row0.right() - item_pad;
        let inner_width = (inner_right - inner_left).max(0.0);
        let shortcut_width = shortcut.chars().count() as f32 * 8.0;
        let shortcut_left = inner_right - shortcut_width;
        let expected_title_clip = Rect::new(
            inner_left,
            row0.y,
            (shortcut_left - gap - inner_left).max(0.0),
            row0.h,
        );
        let expected_shortcut_clip = Rect::new(shortcut_left, row0.y, shortcut_width, row0.h);

        let mut recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut recorder);
        let title = recorder
            .texts
            .iter()
            .find(|text| text.text == long_title)
            .expect("超长标题必须绘制");
        let shortcut_text = recorder
            .texts
            .iter()
            .find(|text| text.text == shortcut)
            .expect("快捷键必须绘制");
        assert_eq!(title.clip, Some(expected_title_clip));
        assert_eq!(shortcut_text.clip, Some(expected_shortcut_clip));
        let title_clip = title.clip.expect("标题裁剪区");
        let shortcut_clip = shortcut_text.clip.expect("快捷键裁剪区");
        assert!(
            title_clip.right() <= shortcut_clip.x,
            "标题裁剪区不得覆盖快捷键"
        );
        assert!(
            (shortcut_clip.x - title_clip.right() - gap).abs() < 0.001,
            "标题与快捷键之间必须保留控制间距"
        );
        assert!(title_clip.x >= inner_left && title_clip.right() <= inner_right);
        assert!(shortcut_clip.x >= inner_left && shortcut_clip.right() <= inner_right);
        assert!(title_clip.y >= list.y && title_clip.bottom() <= list.bottom());
        assert!(shortcut_clip.y >= list.y && shortcut_clip.bottom() <= list.bottom());
        assert_eq!(title.origin.x, title_clip.x);
        assert_eq!(shortcut_text.origin.x, shortcut_clip.x);

        let second = recorder
            .texts
            .iter()
            .find(|text| text.text == "second row")
            .expect("无快捷键行标题必须绘制");
        assert_eq!(
            second.clip,
            Some(Rect::new(row1.x + item_pad, row1.y, inner_width, row1.h,)),
            "无快捷键时标题应裁剪到整行内容区"
        );

        let oversized_title = recorder
            .texts
            .iter()
            .find(|text| text.text == "oversized shortcut")
            .expect("超长快捷键行标题必须绘制");
        let oversized_clip = recorder
            .texts
            .iter()
            .find(|text| text.text == oversized_shortcut)
            .expect("超长快捷键必须绘制");
        assert_eq!(
            oversized_title.clip,
            Some(Rect::new(row2.x + item_pad, row2.y, 0.0, row2.h)),
            "快捷键占满整行时标题内容区必须收缩为零宽"
        );
        assert_eq!(
            oversized_clip.clip,
            Some(Rect::new(row2.x + item_pad, row2.y, inner_width, row2.h,)),
            "超长快捷键必须裁剪到行内内容区，不能向左侵入标题"
        );
        assert!(
            oversized_clip.origin.x < row2.x + item_pad,
            "超长快捷键原点可以位于裁剪区左侧，但可见内容只能来自内容区"
        );
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder.clip_stack.is_empty());
        assert!(!recorder.clip_mismatch);
    }

    #[test]
    fn focus_ring_uses_theme_tokens_and_focus_visibility() {
        let mut palette = sample();
        palette.open();
        arrange(&mut palette);

        let mut focus_ctx = ctx();
        focus_ctx.focus_visible = true;
        assert_eq!(
            palette.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        palette.render(&mut recorder);
        let query = palette.query_rect();
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘聚焦必须绘制主题焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                query.x + tokens.focus_ring.offset,
                query.y + tokens.focus_ring.offset,
                query.w - tokens.focus_ring.offset * 2.0,
                query.h - tokens.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(
            ring.radius,
            (tokens.radius.md - tokens.focus_ring.offset).max(0.0),
            "焦点环圆角应为控件圆角扣除内缩量"
        );

        // 指针来源聚焦（focus_visible=false）复用了同一个 Focus 事件路径，
        // 不得出现焦点环；原有面板/查询框描边保持存在。
        let mut pointer_ctx = ctx();
        pointer_ctx.focus_visible = false;
        palette.event(&mut pointer_ctx, &UiEvent::Focus(true));
        let mut pointer_recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        palette.render(&mut pointer_recorder);
        assert!(pointer_recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
        assert!(pointer_recorder
            .strokes
            .iter()
            .any(|stroke| stroke.rect == query));

        // 默认主题沿用默认焦点环令牌。
        let mut focus_ctx = ctx();
        focus_ctx.focus_visible = true;
        palette.event(&mut focus_ctx, &UiEvent::Focus(true));
        let mut default_recorder = TokenRecorder::new(Theme::DARK, 1.0);
        palette.render(&mut default_recorder);
        let query = palette.query_rect();
        let ring = default_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == ThemeTokens::DEFAULT.focus_ring.color)
            .expect("默认主题焦点环");
        assert_eq!(ring.width, ThemeTokens::DEFAULT.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                query.x + ThemeTokens::DEFAULT.focus_ring.offset,
                query.y + ThemeTokens::DEFAULT.focus_ring.offset,
                query.w - ThemeTokens::DEFAULT.focus_ring.offset * 2.0,
                query.h - ThemeTokens::DEFAULT.focus_ring.offset * 2.0,
            )
        );
    }

    #[test]
    fn render_scales_radius_border_and_padding_tokens_by_dpi() {
        let mut palette = sample();
        palette.open();
        let mut cache = LayoutCache::new();
        let metrics = ScaledMetrics(2.0);
        let constraints = Constraints::tight(Size::new(W, H));
        palette.measure(&metrics, constraints, &mut cache);
        palette.arrange(Rect::new(0.0, 0.0, W, H), &metrics, &mut cache);
        let mut focus_ctx = ctx();
        focus_ctx.focus_visible = true;
        palette.event(&mut focus_ctx, &UiEvent::Focus(true));

        let tokens = custom_tokens();
        let mut recorder = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 2.0);
        palette.render(&mut recorder);

        let panel = palette.panel_rect();
        let panel_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == panel)
            .expect("面板背景");
        assert_eq!(panel_fill.radius, tokens.radius.lg * 2.0);
        let panel_stroke = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == panel)
            .expect("面板描边");
        assert_eq!(panel_stroke.width, tokens.border.width * 2.0);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width * 2.0);

        let row = palette.item_rect(0);
        let title = recorder
            .texts
            .iter()
            .find(|text| text.text == "提交变更")
            .expect("首条命令标题");
        assert_eq!(title.origin.x, row.x + tokens.control.padding_x * 2.0);
        let shortcut = recorder
            .texts
            .iter()
            .find(|text| text.text == "Ctrl+Enter")
            .expect("首条命令快捷键");
        let inner_left = row.x + tokens.control.padding_x * 2.0;
        let inner_right = row.right() - tokens.control.padding_x * 2.0;
        let shortcut_width = "Ctrl+Enter".chars().count() as f32 * 8.0 * 2.0;
        let shortcut_left = inner_right - shortcut_width;
        assert_eq!(
            title.clip,
            Some(Rect::new(
                inner_left,
                row.y,
                (shortcut_left - tokens.control.gap * 2.0 - inner_left).max(0.0),
                row.h,
            )),
            "DPI 缩放后的标题裁剪区必须使用缩放后的内距与间距"
        );
        assert_eq!(
            shortcut.clip,
            Some(Rect::new(shortcut_left, row.y, shortcut_width, row.h,)),
            "DPI 缩放后的快捷键裁剪区必须按缩放后的度量计算"
        );
        let query = palette.query_rect();
        let placeholder = recorder
            .texts
            .iter()
            .find(|text| text.text == "搜索命令…")
            .expect("默认占位文字");
        assert_eq!(
            placeholder.clip,
            Some(Rect::new(
                query.x + tokens.control.padding_x * 2.0,
                query.y,
                (query.w - tokens.control.padding_x * 4.0).max(0.0),
                query.h,
            )),
            "DPI 缩放后的查询内容裁剪区必须扣除缩放后的左右内距"
        );
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder.clip_stack.is_empty());
        assert!(!recorder.clip_mismatch);
    }

    #[test]
    fn layout_geometry_tracks_control_spacing_and_typography_tokens() {
        let tokens = ThemeTokens {
            spacing: y901_ui::theme::SpacingTokens {
                xs: 5.0,
                sm: 9.0,
                md: 13.0,
                lg: 18.0,
                xl: 26.0,
            },
            control: y901_ui::theme::ControlMetrics {
                height: 30.0,
                padding_x: 14.0,
                padding_y: 7.0,
                gap: 9.0,
                icon_size: 20.0,
            },
            ..ThemeTokens::DEFAULT
        };
        let mut palette = sample();
        palette.open();
        let metrics = TokenRecorder::new(Theme::DARK.with_tokens(tokens), 1.0);
        let mut cache = LayoutCache::new();
        palette.measure(&metrics, Constraints::tight(Size::new(W, H)), &mut cache);
        palette.arrange(Rect::new(0.0, 0.0, W, H), &metrics, &mut cache);

        let panel = palette.panel_rect();
        assert_eq!(
            panel.h, 200.0,
            "面板高度应为 pad×2 + 标题 + 查询框 + 间距 + 3 行"
        );
        assert_eq!(palette.label_rect().h, 20.0, "标题高度来自 typography");
        assert_eq!(palette.query_rect().h, 30.0, "查询框高度来自控件令牌");
        assert_eq!(
            palette.list_rect().y - palette.query_rect().bottom(),
            9.0,
            "列表间距来自 ControlMetrics::gap"
        );
        assert_eq!(palette.item_rect(1).h, 35.0, "行高来自控件高度 + xs");
        assert_eq!(
            palette.item_rect(1).y - palette.item_rect(0).y,
            35.0,
            "命中区和绘制必须共用同一行高"
        );
        let hit = Pos::new(palette.item_rect(1).x + 2.0, palette.item_rect(1).y + 34.0);
        assert_eq!(
            palette.hit_test(hit),
            Some(1),
            "命中测试不得继续使用旧常量行高"
        );
    }

    #[test]
    fn typography_command_palette_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{
            expected_popup_shadow_overflow, probe_typography, StyledProbe,
        };

        let typography = probe_typography();
        let mut palette = CommandPalette::new("styled.palette")
            .label("Commands")
            .placeholder("Find")
            .commands(vec![
                PaletteCommand::new("a", "Alpha").shortcut("Ctrl+K"),
                PaletteCommand::new("b", "Beta"),
            ])
            .typography(typography.clone());
        let mut probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        palette.measure(&probe, Constraints::tight(Size::new(W, H)), &mut cache);
        palette.arrange(Rect::new(0.0, 0.0, W, H), &probe, &mut cache);
        palette.open();

        assert_eq!(
            palette.panel_rect(),
            Rect::new(80.0, 218.0, 640.0, 164.0),
            "styled 行高不超过主题基线时保持既有面板几何"
        );
        assert_eq!(palette.label_rect(), Rect::new(96.0, 234.0, 608.0, 20.0));
        assert_eq!(palette.query_rect(), Rect::new(96.0, 254.0, 608.0, 32.0));
        assert_eq!(palette.list_rect(), Rect::new(96.0, 294.0, 608.0, 72.0));
        assert_eq!(palette.item_rect(0), Rect::new(96.0, 294.0, 608.0, 36.0));
        assert_eq!(palette.item_rect(1), Rect::new(96.0, 330.0, 608.0, 36.0));
        let shadow_overflow = expected_popup_shadow_overflow(&probe);
        assert!(
            shadow_overflow >= 6.0,
            "默认主题投影应覆盖 Typography 墨迹外扩"
        );
        assert_eq!(palette.ink_overflow(&probe), Some(shadow_overflow));

        palette.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        assert!(probe.measure_styled_calls.get() >= 1);
        let calls = probe.styled_calls.borrow();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Commands", "Find", "Alpha", "Ctrl+K", "Beta"]
        );
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        assert!((calls[0].origin.x - 96.0).abs() < 1e-4);
        assert!((calls[0].origin.y - 234.0).abs() < 1e-4);
        assert!((calls[1].origin.x - 108.0).abs() < 1e-4);
        assert!((calls[1].origin.y - 260.0).abs() < 1e-4);
        assert!((calls[2].origin.x - 108.0).abs() < 1e-4);
        assert!((calls[2].origin.y - 302.0).abs() < 1e-4);
        assert!((calls[3].origin.x - 650.0).abs() < 1e-4);
        assert!((calls[3].origin.y - 302.0).abs() < 1e-4);
        assert!((calls[4].origin.x - 108.0).abs() < 1e-4);
        assert!((calls[4].origin.y - 338.0).abs() < 1e-4);
    }

    #[test]
    fn legacy_command_palette_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::{expected_popup_shadow_overflow, StyledProbe};

        let mut palette = CommandPalette::new("legacy.palette")
            .label("Commands")
            .placeholder("Find")
            .commands(vec![
                PaletteCommand::new("a", "Alpha").shortcut("Ctrl+K"),
                PaletteCommand::new("b", "Beta"),
            ]);
        let mut probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        palette.measure(&probe, Constraints::tight(Size::new(W, H)), &mut cache);
        palette.arrange(Rect::new(0.0, 0.0, W, H), &probe, &mut cache);
        palette.open();
        assert_eq!(
            palette.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe))
        );

        palette.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 5);
        assert!(probe.styled_calls.borrow().is_empty());
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(probe.ink_bounds_styled_calls.get(), 0);
    }

    #[test]
    fn render_only_metrics_changes_reflow_command_palette_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::FontGeneration;

        let tokens = ThemeTokens {
            spacing: SpacingTokens {
                lg: 14.0,
                ..SpacingTokens::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let mut palette = CommandPalette::new("reflow.palette")
            .label("Commands")
            .placeholder("Find")
            .commands(vec![
                PaletteCommand::new("a", "Alpha").shortcut("Ctrl+Enter"),
                PaletteCommand::new("b", "Beta"),
                PaletteCommand::new("c", "Gamma"),
            ])
            .typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        palette.measure(&base, Constraints::tight(Size::new(W, H)), &mut cache);
        palette.arrange(Rect::new(0.0, 0.0, W, H), &base, &mut cache);
        palette.open();
        let original_panel = palette.panel_rect();

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 48.0).with_tokens(tokens);
        palette.render(&mut scaled);

        assert_eq!(palette.scale, 2.0);
        assert_eq!(palette.layout_generation, Some(generation));
        assert_eq!(palette.tokens, tokens);
        assert_ne!(palette.panel_rect(), original_panel);
        assert_eq!(palette.panel_rect(), Rect::new(48.0, 96.0, 704.0, 408.0));
        assert_eq!(palette.label_rect(), Rect::new(76.0, 124.0, 648.0, 48.0));
        assert_eq!(palette.query_rect(), Rect::new(76.0, 172.0, 648.0, 72.0));
        assert_eq!(palette.list_rect(), Rect::new(76.0, 260.0, 648.0, 216.0));
        assert_eq!(palette.item_rect(1), Rect::new(76.0, 332.0, 648.0, 72.0));
        assert!(scaled.clips_balanced());
        assert!(scaled.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(48.0, 96.0, 704.0, 408.0) && (*radius - 16.0).abs() < 1e-4
        }));
        let draw_origin = |text: &str| {
            scaled
                .draws
                .iter()
                .find(|call| call.text == text)
                .unwrap_or_else(|| panic!("missing draw for {text}"))
                .origin
        };
        assert_eq!(draw_origin("Commands"), Pos::new(76.0, 124.0));
        assert_eq!(draw_origin("Find"), Pos::new(100.0, 184.0));
        assert_eq!(draw_origin("Alpha"), Pos::new(100.0, 272.0));
        assert_eq!(draw_origin("Ctrl+Enter"), Pos::new(540.0, 272.0));
        assert_eq!(draw_origin("Beta"), Pos::new(100.0, 344.0));

        let generation = FontGeneration::legacy(3);
        let mut taller = ReflowProbe::new(2.0, generation, 64.0).with_tokens(tokens);
        palette.render(&mut taller);

        assert_eq!(palette.layout_generation, Some(generation));
        assert_eq!(palette.scale, 2.0);
        assert_eq!(palette.panel_rect(), Rect::new(48.0, 80.0, 704.0, 440.0));
        assert_eq!(palette.label_rect(), Rect::new(76.0, 108.0, 648.0, 64.0));
        assert_eq!(palette.query_rect(), Rect::new(76.0, 172.0, 648.0, 88.0));
        assert_eq!(palette.list_rect(), Rect::new(76.0, 276.0, 648.0, 216.0));
        let draw_origin = |text: &str| {
            taller
                .draws
                .iter()
                .find(|call| call.text == text)
                .unwrap_or_else(|| panic!("missing draw for {text}"))
                .origin
        };
        assert_eq!(draw_origin("Commands"), Pos::new(76.0, 108.0));
        assert_eq!(draw_origin("Find"), Pos::new(100.0, 184.0));
        assert_eq!(draw_origin("Alpha"), Pos::new(100.0, 280.0));
    }

    #[test]
    fn typography_command_palette_grows_rows_and_query_to_fit_styled_line_height() {
        use crate::typography_test_support::probe_typography;

        struct TallPaletteMetrics;

        impl TextMetrics for TallPaletteMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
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
                Size::new(text.chars().count() as f32 * 9.0, 48.0)
            }

            fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
                48.0
            }
        }

        let mut palette = CommandPalette::new("styled.palette")
            .label("Commands")
            .commands(vec![
                PaletteCommand::new("a", "Alpha"),
                PaletteCommand::new("b", "Beta"),
                PaletteCommand::new("c", "Gamma"),
            ])
            .typography(probe_typography());
        let mut cache = LayoutCache::new();
        palette.measure(
            &TallPaletteMetrics,
            Constraints::tight(Size::new(W, H)),
            &mut cache,
        );
        palette.arrange(Rect::new(0.0, 0.0, W, H), &TallPaletteMetrics, &mut cache);
        palette.open();

        assert_eq!(palette.label_rect().h, 48.0);
        assert_eq!(
            palette.query_rect().h,
            60.0,
            "查询框至少容纳 styled 行高 48 + 上下内边距 12"
        );
        assert_eq!(
            palette.item_rect(0).h,
            52.0,
            "命令行高至少容纳 styled 行高 48 + xs 间距 4"
        );
        assert_eq!(palette.list_rect().h, 156.0);
        assert_eq!(palette.panel_rect(), Rect::new(80.0, 148.0, 640.0, 304.0));
        assert_eq!(
            palette.item_rect(1).y - palette.item_rect(0).y,
            52.0,
            "命中区和绘制必须共用同一 styled 行高"
        );
        let hit = Pos::new(palette.item_rect(1).x + 2.0, palette.item_rect(1).y + 51.0);
        assert_eq!(palette.hit_test(hit), Some(1));
    }
}
