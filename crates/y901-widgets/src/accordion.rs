//! Accordion：可折叠分组，支持单开/多开、键盘导航与 expanded 语义。

use y901_ui::{
    Command, Constraints, Cursor, EventCtx, EventResult, FlexItem, InputKind, Json, Key, Modifiers,
    NodeInfo, Pos, Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle,
    TypographyStyle, UiEvent, Widget,
};
const CHEVRON: f32 = 10.0;

fn token_metric(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Accordion 的展开模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccordionMode {
    /// 同时最多展开一个分组。
    #[default]
    Single,
    /// 允许同时展开多个分组。
    Multiple,
}

/// 一个 Accordion 分组。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccordionSection {
    /// 标题文本。
    pub title: String,
    /// 展开后的正文；支持 `\n` 与按宽度折行。
    pub content: String,
    /// 是否禁用该分组。
    pub disabled: bool,
}

impl AccordionSection {
    /// 创建标题为 `title`、正文为空的分组。
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            content: String::new(),
            disabled: false,
        }
    }

    /// 创建带正文的分组。
    pub fn with_content(title: impl Into<String>, content: impl Into<String>) -> Self {
        Self::new(title).content(content)
    }

    /// 设置正文。
    pub fn content(mut self, content: impl Into<String>) -> Self {
        self.content = content.into();
        self
    }

    /// 设置禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

#[derive(Clone, Debug)]
struct SectionLayout {
    header: Rect,
    body: Rect,
    lines: Vec<String>,
}

/// 可折叠分组容器。
pub struct Accordion {
    id: String,
    label: String,
    sections: Vec<AccordionSection>,
    expanded: Vec<bool>,
    mode: AccordionMode,
    active: usize,
    disabled: bool,
    focused: bool,
    /// 焦点环是否可见（`:focus-visible`）：指针点击聚焦为 false，键盘/程序化
    /// 聚焦为 true。
    focus_visible: bool,
    hovered: Option<usize>,
    pressed: Option<usize>,
    rect: Rect,
    scale: f32,
    layout: Vec<SectionLayout>,
    item: FlexItem,
    style: Option<crate::style::WidgetStyle>,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    on_change: Option<Box<dyn Fn(usize, bool)>>,
    change_command: Option<Command>,
    version: u64,
}

impl Accordion {
    /// 创建 Accordion；首个未禁用分组默认展开。全部分组都禁用时保持全部折叠。
    pub fn new(id: impl Into<String>, sections: Vec<AccordionSection>) -> Self {
        let mut expanded = vec![false; sections.len()];
        let first_enabled = sections.iter().position(|section| !section.disabled);
        if let Some(first) = first_enabled {
            expanded[first] = true;
        }
        let active = first_enabled.unwrap_or(0);
        Self {
            id: id.into(),
            label: "Accordion".to_string(),
            sections,
            expanded,
            mode: AccordionMode::Single,
            active,
            disabled: false,
            focused: false,
            focus_visible: false,
            hovered: None,
            pressed: None,
            rect: Rect::ZERO,
            scale: 1.0,
            layout: Vec::new(),
            item: FlexItem::default(),
            style: None,
            typography: None,
            on_change: None,
            change_command: None,
            version: 0,
        }
    }

    /// 设置无障碍名称。
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// 设置展开模式。
    pub fn mode(mut self, mode: AccordionMode) -> Self {
        self.set_mode(mode);
        self
    }

    /// 切换为单开模式。
    pub fn single(mut self) -> Self {
        self.set_mode(AccordionMode::Single);
        self
    }

    /// 切换为多开模式。
    pub fn multiple(mut self) -> Self {
        self.set_mode(AccordionMode::Multiple);
        self
    }

    /// 按布尔值选择多开/单开模式。
    pub fn allow_multiple(mut self, allow: bool) -> Self {
        self.set_mode(if allow {
            AccordionMode::Multiple
        } else {
            AccordionMode::Single
        });
        self
    }

    /// 整组禁用。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置 Flex 布局偏好。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 注入容器背景/描边样式；头部与文字仍取主题色。
    pub fn style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 分组标题与展开正文都会走 styled 度量、折行与绘制 hook（含头部/正文高度
    /// 与 preferred width）；文字颜色仍来自控件主题状态。与 `TextLabel::typography`
    /// 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 运行时更换样式。
    pub fn set_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        if self.style == style {
            return false;
        }
        self.style = style;
        true
    }

    /// 展开状态变化回调：参数为分组索引和新状态。
    pub fn on_change(mut self, f: impl Fn(usize, bool) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 展开状态变化命令；输入路径的 `args` 含 `index`、`expanded`、`open`。
    pub fn change_command(mut self, command: Command) -> Self {
        self.change_command = Some(command);
        self
    }

    /// `change_command` 的别名。
    pub fn command(self, command: Command) -> Self {
        self.change_command(command)
    }

    /// 当前展开模式。
    pub fn open_mode(&self) -> AccordionMode {
        self.mode
    }

    /// 修改展开模式。
    ///
    /// 返回 `true` 表示模式已改变（切换到单开模式时还可能折叠其他分组）。
    /// 组件本身不持有 `UiTree`，运行时调用后必须由调用方执行
    /// `mark_layout_dirty(id)`、`request_layout()` 和 `invalidate(id)`；
    /// 仅依赖 `layout_version` 不会请求下一帧布局。
    pub fn set_mode(&mut self, mode: AccordionMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;
        if mode == AccordionMode::Single {
            if let Some(first) = self.expanded.iter().position(|open| *open) {
                let mut changed = false;
                for (index, open) in self.expanded.iter_mut().enumerate() {
                    if index != first && *open {
                        *open = false;
                        changed = true;
                    }
                }
                if changed {
                    self.version = self.version.wrapping_add(1);
                }
            }
        }
        true
    }

    /// 分组只读视图。
    pub fn sections(&self) -> &[AccordionSection] {
        &self.sections
    }

    /// 某个分组是否展开。
    pub fn is_expanded(&self, index: usize) -> bool {
        self.expanded.get(index).copied().unwrap_or(false)
    }

    /// 所有展开分组的索引。
    pub fn expanded_indices(&self) -> Vec<usize> {
        self.expanded
            .iter()
            .enumerate()
            .filter_map(|(index, open)| open.then_some(index))
            .collect()
    }

    /// 已展开分组数量。
    pub fn open_count(&self) -> usize {
        self.expanded.iter().filter(|open| **open).count()
    }

    /// 当前活动头部索引；没有可用分组时返回 `None`。
    pub fn active_index(&self) -> Option<usize> {
        self.sections
            .get(self.active)
            .filter(|section| !section.disabled)
            .map(|_| self.active)
    }

    /// 程序侧直接切换展开状态；不受禁用态限制。
    ///
    /// 返回 `true` 表示展开态已变化。运行时调用方必须在借用结束后执行
    /// `mark_layout_dirty(id)`、`request_layout()` 和 `invalidate(id)`，
    /// 否则下一帧不会重算头部与正文位置。
    pub fn toggle(&mut self, index: usize) -> bool {
        if index >= self.sections.len() {
            return false;
        }
        self.set_expanded(index, !self.expanded[index])
    }

    /// 程序侧直接设置展开状态；不受禁用态限制。
    ///
    /// 返回 `true` 表示展开态已变化。运行时调用方必须在借用结束后执行
    /// `mark_layout_dirty(id)`、`request_layout()` 和 `invalidate(id)`，
    /// 否则下一帧不会重算头部与正文位置。
    pub fn set_expanded(&mut self, index: usize, expanded: bool) -> bool {
        if index >= self.sections.len() {
            return false;
        }
        if !self.apply_state(index, expanded) {
            return false;
        }
        self.notify(index, expanded, None);
        true
    }

    /// 分组头部矩形。
    pub fn header_rect(&self, index: usize) -> Option<Rect> {
        self.layout.get(index).map(|layout| layout.header)
    }

    /// 分组展开正文矩形；折叠时高度为零。
    pub fn body_rect(&self, index: usize) -> Option<Rect> {
        self.layout.get(index).map(|layout| layout.body)
    }

    /// 分组头与正文的合并矩形。
    pub fn section_rect(&self, index: usize) -> Option<Rect> {
        let layout = self.layout.get(index)?;
        Some(layout.header.union(layout.body))
    }

    fn apply_state(&mut self, index: usize, expanded: bool) -> bool {
        let mut changed = false;
        if expanded {
            if !self.expanded[index] {
                self.expanded[index] = true;
                changed = true;
            }
            if self.mode == AccordionMode::Single {
                for (other, open) in self.expanded.iter_mut().enumerate() {
                    if other != index && *open {
                        *open = false;
                        changed = true;
                    }
                }
            }
        } else if self.expanded[index] {
            self.expanded[index] = false;
            changed = true;
        }
        if changed {
            self.version = self.version.wrapping_add(1);
        }
        changed
    }

    fn set_from_input(&mut self, ctx: &mut EventCtx, index: usize, desired: Option<bool>) -> bool {
        if self.disabled
            || index >= self.sections.len()
            || self.sections[index].disabled
            || !self.set_from_input_state(ctx, index, desired)
        {
            return false;
        }
        true
    }

    /// 无障碍激活把焦点交回手风琴，并把活动项移到被操作的头部。
    ///
    /// 即使目标状态已经满足，焦点与活动项也必须更新；否则读屏器操作后
    /// 焦点代理仍停在上一个分组，用户不知道刚刚操作的是哪一节。
    fn focus_section_from_input(&mut self, ctx: &mut EventCtx, index: usize) -> bool {
        if self.disabled || index >= self.sections.len() || self.sections[index].disabled {
            return false;
        }
        self.active = index;
        ctx.request_focus(self.id.clone());
        true
    }

    fn action_toggle_desired(args: &Json) -> Option<Option<bool>> {
        match args.get("expanded") {
            None => Some(None),
            Some(value) => value.as_bool().map(Some),
        }
    }

    fn set_from_input_state(
        &mut self,
        ctx: &mut EventCtx,
        index: usize,
        desired: Option<bool>,
    ) -> bool {
        let target = desired.unwrap_or(!self.expanded[index]);
        if !self.apply_state(index, target) {
            return false;
        }
        self.notify(index, target, Some(ctx));
        true
    }

    fn notify(&self, index: usize, expanded: bool, ctx: Option<&mut EventCtx>) {
        if let Some(callback) = self.on_change.as_ref() {
            callback(index, expanded);
        }
        let Some(cmd) = self.change_command.as_ref() else {
            return;
        };
        let Some(ctx) = ctx else {
            return;
        };
        let open = Json::Arr(
            self.expanded
                .iter()
                .enumerate()
                .filter_map(|(index, open)| open.then_some(Json::Num(index as f64)))
                .collect(),
        );
        let args = Json::obj()
            .set("index", index as i32)
            .set("expanded", expanded)
            .set("open", open);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    fn enabled_indices(&self) -> Vec<usize> {
        self.sections
            .iter()
            .enumerate()
            .filter_map(|(index, section)| (!section.disabled).then_some(index))
            .collect()
    }

    fn move_active(&mut self, key: Key) -> bool {
        let enabled = self.enabled_indices();
        if enabled.is_empty() {
            return false;
        }
        let position = enabled.iter().position(|index| *index == self.active);
        let next = match key {
            Key::Down => {
                let p = position.unwrap_or(enabled.len() - 1);
                enabled[(p + 1) % enabled.len()]
            }
            Key::Up => {
                let p = position.unwrap_or(0);
                enabled[(p + enabled.len() - 1) % enabled.len()]
            }
            Key::Home => enabled[0],
            Key::End => enabled[enabled.len() - 1],
            _ => return false,
        };
        if self.active == next {
            return false;
        }
        self.active = next;
        true
    }

    fn header_at(&self, pos: Pos) -> Option<usize> {
        self.layout
            .iter()
            .position(|layout| layout.header.contains(pos))
    }

    fn line_height_for(&self, metrics: &dyn TextMetrics, style: &TextStyle) -> f32 {
        match &self.typography {
            Some(typography) => metrics.line_height_styled(typography),
            None => metrics.line_height(style),
        }
    }

    fn text_width_for(&self, metrics: &dyn TextMetrics, text: &str, style: &TextStyle) -> f32 {
        match &self.typography {
            Some(typography) => metrics.measure_text_styled(text, typography).w,
            None => metrics.measure_text(text, style).w,
        }
    }

    fn header_height(&self, metrics: &dyn TextMetrics) -> f32 {
        let tokens = metrics.theme_tokens();
        self.line_height_for(metrics, &TextStyle::default())
            + 2.0 * token_metric(tokens.spacing.sm) * normalized_scale(metrics.scale())
    }

    fn wrap_text(
        &self,
        text: &str,
        max_width: f32,
        metrics: &dyn TextMetrics,
        style: &TextStyle,
    ) -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        for range in y901_ui::paragraph_ranges(text) {
            let paragraph = &text[range];
            if paragraph.is_empty() {
                lines.push(String::new());
                continue;
            }
            let mut line = String::new();
            for ch in paragraph.chars() {
                let mut candidate = line.clone();
                candidate.push(ch);
                if !line.is_empty() && self.text_width_for(metrics, &candidate, style) > max_width {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(ch);
            }
            lines.push(line);
        }
        lines
    }

    fn body_lines(&self, index: usize, width: f32, metrics: &dyn TextMetrics) -> Vec<String> {
        let section = &self.sections[index];
        if section.content.is_empty() {
            return Vec::new();
        }
        let body_pad_x = token_metric(metrics.theme_tokens().spacing.md);
        let max_width = (width - 2.0 * body_pad_x * normalized_scale(metrics.scale())).max(1.0);
        self.wrap_text(&section.content, max_width, metrics, &TextStyle::default())
    }

    fn body_height(&self, index: usize, width: f32, metrics: &dyn TextMetrics) -> f32 {
        let lines = self.body_lines(index, width, metrics);
        if lines.is_empty() {
            return 0.0;
        }
        let body_pad_y = token_metric(metrics.theme_tokens().spacing.sm);
        lines.len() as f32 * self.line_height_for(metrics, &TextStyle::default())
            + 2.0 * body_pad_y * normalized_scale(metrics.scale())
    }

    fn preferred_width(&self, metrics: &dyn TextMetrics) -> f32 {
        let scale = normalized_scale(metrics.scale());
        let style = TextStyle::default();
        let tokens = metrics.theme_tokens();
        let header_pad_x = token_metric(tokens.spacing.md);
        let body_pad_x = token_metric(tokens.spacing.md);
        let gap = token_metric(tokens.spacing.sm);
        let mut width: f32 = 0.0;
        for section in &self.sections {
            let header = self.text_width_for(metrics, &section.title, &style)
                + CHEVRON * scale
                + gap * scale
                + 2.0 * header_pad_x * scale;
            width = width.max(header);
            if !section.content.is_empty() {
                for range in y901_ui::paragraph_ranges(&section.content) {
                    let line = &section.content[range];
                    width = width
                        .max(self.text_width_for(metrics, line, &style) + 2.0 * body_pad_x * scale);
                }
            }
        }
        width.max(1.0)
    }

    fn total_height(&self, width: f32, metrics: &dyn TextMetrics) -> f32 {
        let header_h = self.header_height(metrics);
        self.sections
            .iter()
            .enumerate()
            .map(|(index, _)| {
                header_h
                    + if self.expanded[index] {
                        self.body_height(index, width, metrics)
                    } else {
                        0.0
                    }
            })
            .sum()
    }

    fn rebuild_layout(&mut self, metrics: &dyn TextMetrics) {
        let header_h = self.header_height(metrics);
        let body_pad_y = token_metric(metrics.theme_tokens().spacing.sm);
        let mut y = self.rect.y;
        let mut layout = Vec::with_capacity(self.sections.len());
        for index in 0..self.sections.len() {
            let header = Rect::new(self.rect.x, y, self.rect.w.max(0.0), header_h);
            y += header_h;
            if self.expanded[index] {
                let lines = self.body_lines(index, self.rect.w, metrics);
                let body_h = if lines.is_empty() {
                    0.0
                } else {
                    lines.len() as f32 * self.line_height_for(metrics, &TextStyle::default())
                        + 2.0 * body_pad_y * normalized_scale(metrics.scale())
                };
                let body = Rect::new(self.rect.x, y, self.rect.w.max(0.0), body_h);
                y += body_h;
                layout.push(SectionLayout {
                    header,
                    body,
                    lines,
                });
            } else {
                layout.push(SectionLayout {
                    header,
                    body: Rect::new(self.rect.x, y, self.rect.w.max(0.0), 0.0),
                    lines: Vec::new(),
                });
            }
        }
        self.layout = layout;
    }

    fn action_index(args: &Json) -> Option<usize> {
        let value = args.get("index")?.as_f64()?;
        if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value <= usize::MAX as f64 {
            Some(value as usize)
        } else {
            None
        }
    }

    fn header_id(&self, index: usize) -> String {
        format!("{}#header{index}", self.id)
    }

    fn virtual_header(&self, target: &str) -> Option<usize> {
        let index: usize = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#header")?
            .parse()
            .ok()?;
        (index < self.sections.len()).then_some(index)
    }
}

impl Widget for Accordion {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn focusable(&self) -> bool {
        !self.disabled && self.sections.iter().any(|section| !section.disabled)
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor_at(&self, pos: Pos) -> Cursor {
        match self.header_at(pos) {
            Some(index)
                if !self.disabled
                    && self
                        .sections
                        .get(index)
                        .is_some_and(|section| !section.disabled) =>
            {
                Cursor::Pointer
            }
            _ => Cursor::Default,
        }
    }

    fn flex(&self) -> FlexItem {
        self.item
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
        self.scale = normalized_scale(metrics.scale());
        let width = if constraints.max.w.is_finite() {
            constraints.max.w
        } else {
            self.preferred_width(metrics)
        };
        let height = self.total_height(width, metrics);
        constraints.constrain(Size::new(width.max(0.0), height.max(0.0)))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = normalized_scale(metrics.scale());
        self.rebuild_layout(metrics);
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Focus(false)) {
            let changed = self.focused
                || self.focus_visible
                || self.hovered.is_some()
                || self.pressed.is_some();
            self.focused = false;
            self.focus_visible = false;
            self.hovered = None;
            if self.pressed.take().is_some() {
                ctx.release_pointer_capture();
            }
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }

        if !self.focusable() {
            if matches!(event, UiEvent::Focus(true)) {
                self.focused = false;
                self.focus_visible = false;
                self.hovered = None;
                self.pressed = None;
                ctx.veto_focus();
                return EventResult::Handled;
            }
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseMove { pos } => {
                let hovered = self.header_at(*pos).filter(|index| {
                    self.sections
                        .get(*index)
                        .is_some_and(|section| !section.disabled)
                });
                if self.hovered == hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some(index) = self.header_at(*pos) else {
                    return EventResult::Ignored;
                };
                if self.sections[index].disabled {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                ctx.set_pointer_capture(self.id.clone());
                self.active = index;
                self.pressed = Some(index);
                EventResult::Redraw
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some(index) = self.pressed.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                if self.header_at(*pos) != Some(index) {
                    return EventResult::Redraw;
                }
                if self.set_from_input(ctx, index, None) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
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
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if matches!(key, Key::Up | Key::Down | Key::Home | Key::End) {
                    if *modifiers != Modifiers::default() {
                        return EventResult::Ignored;
                    }
                    return if self.move_active(*key) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                if matches!(key, Key::Enter | Key::Char(' ')) {
                    if *modifiers != Modifiers::default() {
                        return EventResult::Ignored;
                    }
                    if matches!(event, UiEvent::KeyRepeat { .. }) {
                        return EventResult::Handled;
                    }
                    return if self.set_from_input(ctx, self.active, None) {
                        EventResult::Relayout
                    } else {
                        EventResult::Handled
                    };
                }
                EventResult::Ignored
            }
            UiEvent::Focus(focused) => {
                let visible = *focused && ctx.is_focus_visible();
                if self.focused == *focused && self.focus_visible == visible {
                    EventResult::Ignored
                } else {
                    self.focused = *focused;
                    self.focus_visible = visible;
                    EventResult::Redraw
                }
            }
            UiEvent::Action { name, args } if name == "toggle" || name == "toggle_section" => {
                let Some(index) = Self::action_index(args) else {
                    return EventResult::Ignored;
                };
                let Some(desired) = Self::action_toggle_desired(args) else {
                    return EventResult::Ignored;
                };
                let active_changed = self.active != index;
                if !self.focus_section_from_input(ctx, index) {
                    return EventResult::Ignored;
                }
                if self.set_from_input(ctx, index, desired) {
                    EventResult::Relayout
                } else if active_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args }
                if name == "set_expanded" || name == "expand" || name == "collapse" =>
            {
                let Some(index) = Self::action_index(args) else {
                    return EventResult::Ignored;
                };
                let desired = if name == "expand" {
                    true
                } else if name == "collapse" {
                    false
                } else {
                    let Some(expanded) = args.get("expanded").and_then(Json::as_bool) else {
                        return EventResult::Ignored;
                    };
                    expanded
                };
                let active_changed = self.active != index;
                if !self.focus_section_from_input(ctx, index) {
                    return EventResult::Ignored;
                }
                if self.set_from_input(ctx, index, Some(desired)) {
                    EventResult::Relayout
                } else if active_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.is_empty() {
            return;
        }
        let tokens = *ctx.theme().tokens();
        let header_pad_x = token_metric(tokens.spacing.md);
        let body_pad_x = token_metric(tokens.spacing.md);
        let pad_y = token_metric(tokens.spacing.sm);
        let gap = token_metric(tokens.spacing.sm);
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        let container_state = if self.disabled {
            State::Disabled
        } else {
            State::Normal
        };
        let container = ctx.theme().style(Role::PANEL, container_state);
        let container_radius = self
            .style
            .map(|style| style.radius)
            .filter(|radius| radius.is_finite() && *radius > 0.0)
            .unwrap_or(0.0);
        if let Some(style) = self.style {
            if style.has_bg() {
                style.paint_bg(ctx, self.rect);
            } else if container_radius > 0.0 {
                ctx.fill_round_rect(self.rect, container.bg, container_radius);
            } else {
                ctx.fill_rect(self.rect, container.bg);
            }
        } else {
            ctx.fill_rect(self.rect, container.bg);
        }
        ctx.push_clip(self.rect);
        let divider = ctx.theme().divider_color();
        let scale = normalized_scale(ctx.scale());
        let divider_h = token_metric(tokens.border.width) * scale;
        let typography = self.typography.clone();
        for index in 0..self.sections.len() {
            let section = &self.sections[index];
            let layout = &self.layout[index];
            let disabled = self.disabled || section.disabled;
            let state = if disabled {
                State::Disabled
            } else if self.pressed == Some(index) {
                State::Pressed
            } else if self.focused && self.active == index {
                State::Focused
            } else if self.hovered == Some(index) {
                State::Hovered
            } else {
                State::Normal
            };
            let header_style = ctx.theme().style(Role::BUTTON, state);
            ctx.fill_rect(layout.header, header_style.bg);
            if self.focused && self.focus_visible && self.active == index && !disabled {
                crate::style::paint_focus_ring(ctx, layout.header, container_radius);
            }
            let cx = layout.header.x + header_pad_x * scale + CHEVRON * scale * 0.5;
            let cy = layout.header.y + (layout.header.h - CHEVRON * scale).max(0.0) * 0.5;
            crate::triangle::draw_triangle(
                ctx,
                cx,
                cy,
                CHEVRON * scale,
                self.expanded[index],
                header_style.fg,
            );
            let title_x = layout.header.x + header_pad_x * scale + CHEVRON * scale + gap * scale;
            let title_clip = Rect::new(
                title_x,
                layout.header.y,
                (layout.header.right() - header_pad_x * scale - title_x).max(0.0),
                layout.header.h,
            );
            let title_style = match typography.as_ref() {
                Some(typography) => {
                    crate::style::typography_text_style(typography, header_style.fg)
                }
                None => TextStyle::fg(header_style.fg),
            };
            let title_line_h = match typography.as_ref() {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&title_style),
            };
            ctx.push_clip(title_clip);
            let title_y = layout.header.y + (layout.header.h - title_line_h).max(0.0) * 0.5;
            match typography.as_ref() {
                Some(typography) => {
                    ctx.draw_text_styled(
                        Pos::new(title_x, title_y),
                        &section.title,
                        &title_style,
                        typography,
                    );
                }
                None => {
                    ctx.draw_text(Pos::new(title_x, title_y), &section.title, &title_style);
                }
            }
            ctx.pop_clip();
            ctx.fill_rect(
                Rect::new(
                    layout.header.x,
                    layout.header.bottom() - divider_h,
                    layout.header.w,
                    divider_h,
                ),
                divider,
            );

            if self.expanded[index] && !layout.lines.is_empty() {
                let body_bg = ctx
                    .theme()
                    .style(
                        Role::PANEL,
                        if disabled {
                            State::Disabled
                        } else {
                            State::Normal
                        },
                    )
                    .bg;
                ctx.fill_rect(layout.body, body_bg);
                let body_fg = ctx
                    .theme()
                    .style(
                        Role::TEXT,
                        if disabled {
                            State::Disabled
                        } else {
                            State::Normal
                        },
                    )
                    .fg;
                let body_style = match typography.as_ref() {
                    Some(typography) => crate::style::typography_text_style(typography, body_fg),
                    None => TextStyle::fg(body_fg),
                };
                let line_h = match typography.as_ref() {
                    Some(typography) => ctx.line_height_styled(typography),
                    None => ctx.line_height(&body_style),
                };
                ctx.push_clip(layout.body);
                let mut y = layout.body.y + pad_y * scale;
                for line in &layout.lines {
                    match typography.as_ref() {
                        Some(typography) => {
                            ctx.draw_text_styled(
                                Pos::new(layout.body.x + body_pad_x * scale, y),
                                line,
                                &body_style,
                                typography,
                            );
                        }
                        None => {
                            ctx.draw_text(
                                Pos::new(layout.body.x + body_pad_x * scale, y),
                                line,
                                &body_style,
                            );
                        }
                    }
                    y += line_h;
                }
                ctx.pop_clip();
            }
        }
        ctx.pop_clip();
        if let Some(style) = self.style {
            style.paint_border(ctx, self.rect);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.open_count().to_string())
            .disabled(self.disabled)
            .prop("count", self.sections.len().to_string())
            .prop(
                "open",
                self.expanded_indices()
                    .into_iter()
                    .map(|index| index.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
            );
        if self.focusable() {
            semantics = semantics.action_spec_named("toggle", InputKind::Number, "index");
        }
        if let Some(index) = self.active_index() {
            semantics = semantics.active_descendant(self.header_id(index));
        }
        semantics
    }

    fn pointer_capture_lost(&mut self) {
        self.hovered = None;
        self.pressed = None;
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        (0..self.sections.len())
            .map(|index| {
                let section = &self.sections[index];
                let open = self.expanded[index];
                let disabled = self.disabled || section.disabled;
                let rect = self
                    .layout
                    .get(index)
                    .map(|layout| layout.header)
                    .unwrap_or(Rect::ZERO);
                let mut semantics = Semantics::default()
                    .exposed(true)
                    .label(section.title.clone())
                    .expanded(open)
                    .prop("index", index.to_string())
                    .prop("posinset", (index + 1).to_string())
                    .prop("setsize", self.sections.len().to_string())
                    .disabled(disabled);
                if !disabled {
                    semantics = semantics.action("click").action("toggle").action(if open {
                        "collapse"
                    } else {
                        "expand"
                    });
                }
                NodeInfo {
                    id: self.header_id(index),
                    rect,
                    role: Role::BUTTON,
                    focused: false,
                    active_descendant: None,
                    children: Vec::new(),
                    semantics,
                }
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_header(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let index = self.virtual_header(target)?;
        if self.disabled
            || self
                .sections
                .get(index)
                .is_none_or(|section| section.disabled)
        {
            return None;
        }
        let UiEvent::Action { name, .. } = event else {
            return None;
        };
        let (name, expanded) = match name.as_str() {
            "click" | "toggle" => ("toggle", None),
            "expand" => ("set_expanded", Some(true)),
            "collapse" => ("set_expanded", Some(false)),
            _ => return None,
        };
        let mut args = Json::obj().set("index", index as i32);
        if let Some(expanded) = expanded {
            args = args.set("expanded", expanded);
        }
        Some(UiEvent::Action {
            name: name.to_string(),
            args,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::ThemeTokens;
    use y901_ui::Color;

    struct Metrics(f32);

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0 * self.0, 14.0 * self.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.0
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    struct BadScaleMetrics(f32);

    impl TextMetrics for BadScaleMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    fn sections() -> Vec<AccordionSection> {
        vec![
            AccordionSection::with_content("One", "first body"),
            AccordionSection::with_content("Two", "second body"),
            AccordionSection::with_content("Three", "third body"),
        ]
    }

    fn arrange(accordion: &mut Accordion, width: f32, scale: f32) {
        let metrics = Metrics(scale);
        let mut cache = LayoutCache::new();
        let height = accordion
            .measure(
                &metrics,
                Constraints::loose(Size::new(width, 10_000.0)),
                &mut cache,
            )
            .h;
        accordion.arrange(Rect::new(0.0, 0.0, width, height), &metrics, &mut cache);
    }

    fn key(key: Key) -> UiEvent {
        UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        }
    }

    fn header_pos(accordion: &Accordion, index: usize) -> Pos {
        let header = accordion.header_rect(index).expect("header");
        Pos::new(header.x + 4.0, header.y + header.h * 0.5)
    }

    fn mouse_down_button(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_up_button(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_down(pos: Pos) -> UiEvent {
        mouse_down_button(pos, y901_ui::MouseButton::Left)
    }

    fn mouse_up(pos: Pos) -> UiEvent {
        mouse_up_button(pos, y901_ui::MouseButton::Left)
    }

    fn mouse_leave() -> UiEvent {
        UiEvent::MouseLeave
    }

    fn click(accordion: &mut Accordion, ctx: &mut EventCtx, index: usize) -> EventResult {
        let pos = header_pos(accordion, index);
        assert!(accordion.event(ctx, &mouse_down(pos)).is_handled());
        accordion.event(ctx, &mouse_up(pos))
    }

    #[test]
    fn first_section_is_open_by_default() {
        let accordion = Accordion::new("a", sections());
        assert!(accordion.is_expanded(0));
        assert!(!accordion.is_expanded(1));
        assert!(!accordion.is_expanded(2));
        assert_eq!(accordion.expanded_indices(), vec![0]);
    }

    #[test]
    fn first_enabled_section_is_open_and_active() {
        let mut list = sections();
        list[0].disabled = true;
        let accordion = Accordion::new("a", list);
        assert!(!accordion.is_expanded(0));
        assert!(accordion.is_expanded(1));
        assert_eq!(accordion.active_index(), Some(1));
        assert_eq!(
            accordion.semantics().active_descendant.as_deref(),
            Some("a#header1")
        );
    }

    #[test]
    fn all_disabled_sections_have_no_open_item_or_active_descendant() {
        let list = sections()
            .into_iter()
            .map(|section| section.disabled(true))
            .collect();
        let accordion = Accordion::new("a", list);
        assert_eq!(accordion.open_count(), 0);
        assert_eq!(accordion.active_index(), None);
        assert!(!accordion.focusable());
        assert_eq!(accordion.semantics().active_descendant, None);
    }

    #[test]
    fn keyboard_moves_and_toggles_headers() {
        let mut accordion = Accordion::new("a", sections()).multiple();
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(accordion.active_index(), Some(0));

        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(accordion.active_index(), Some(1));
        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Enter)),
            EventResult::Relayout
        );
        assert!(accordion.is_expanded(1));

        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Char(' '))),
            EventResult::Relayout
        );
        assert!(!accordion.is_expanded(1));

        assert_eq!(
            accordion.event(&mut ctx, &key(Key::End)),
            EventResult::Redraw
        );
        assert_eq!(accordion.active_index(), Some(2));
        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Home)),
            EventResult::Redraw
        );
        assert_eq!(accordion.active_index(), Some(0));
        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(accordion.active_index(), Some(2));
    }

    #[test]
    fn modified_enter_and_space_are_ignored_and_repeats_do_not_toggle() {
        let mut accordion = Accordion::new("a", sections());
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        let baseline = accordion.expanded_indices();
        let modifiers = [
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        ];

        for key in [Key::Enter, Key::Char(' ')] {
            for modifiers in modifiers {
                assert_eq!(
                    accordion.event(&mut ctx, &UiEvent::Key { key, modifiers }),
                    EventResult::Ignored
                );
                assert_eq!(
                    accordion.event(&mut ctx, &UiEvent::KeyRepeat { key, modifiers }),
                    EventResult::Ignored
                );
                assert_eq!(accordion.expanded_indices(), baseline);
            }
        }
        assert!(ctx.commands.is_empty());

        assert_eq!(
            accordion.event(
                &mut ctx,
                &UiEvent::KeyRepeat {
                    key: Key::Enter,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled,
            "默认修饰键的长按仍消费事件，但不能重复切换"
        );
        assert_eq!(accordion.expanded_indices(), baseline);

        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Enter)),
            EventResult::Relayout
        );
        assert!(!accordion.is_expanded(0));
    }

    #[test]
    fn single_mode_closes_previous_section() {
        let mut accordion = Accordion::new("a", sections());
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(click(&mut accordion, &mut ctx, 1), EventResult::Relayout);
        assert!(!accordion.is_expanded(0));
        assert!(accordion.is_expanded(1));
        assert_eq!(accordion.expanded_indices(), vec![1]);

        arrange(&mut accordion, 300.0, 1.0);
        assert_eq!(click(&mut accordion, &mut ctx, 1), EventResult::Relayout);
        assert!(accordion.expanded_indices().is_empty());
    }

    #[test]
    fn multiple_mode_keeps_both_sections_open() {
        let mut accordion = Accordion::new("a", sections()).multiple();
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(click(&mut accordion, &mut ctx, 1), EventResult::Relayout);
        assert!(accordion.is_expanded(0));
        assert!(accordion.is_expanded(1));
        assert_eq!(accordion.expanded_indices(), vec![0, 1]);
    }

    #[test]
    fn disabled_section_ignores_mouse_keyboard_and_a11y() {
        let mut list = sections();
        list[1].disabled = true;
        let mut accordion = Accordion::new("a", list).multiple();
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        let pos = header_pos(&accordion, 1);
        assert_eq!(
            accordion.event(&mut ctx, &mouse_down(pos)),
            EventResult::Ignored
        );
        assert_eq!(
            accordion.event(&mut ctx, &mouse_up(pos)),
            EventResult::Ignored
        );
        assert_eq!(
            accordion.event(&mut ctx, &key(Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(accordion.active_index(), Some(2));
        assert_eq!(
            accordion.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "toggle".to_string(),
                    args: Json::obj().set("index", 1),
                }
            ),
            EventResult::Ignored
        );
        assert!(!accordion.is_expanded(1));
        let header = accordion
            .a11y_virtual_children()
            .into_iter()
            .find(|node| node.id == "a#header1")
            .expect("header");
        assert!(header.semantics.disabled);
        assert!(header.semantics.actions.is_empty());
        assert_eq!(header.semantics.expanded, Some(false));
        assert_eq!(
            accordion.a11y_virtual_parent("a#header1").as_deref(),
            Some("a"),
            "已导出的禁用标题仍需映射回父控件"
        );
        assert_eq!(accordion.a11y_virtual_parent("a#header99"), None);
        assert!(accordion
            .a11y_virtual_event(
                "a#header1",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                }
            )
            .is_none());
        assert!(accordion
            .a11y_virtual_event(
                "a#header99",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                }
            )
            .is_none());
        assert!(accordion
            .semantics()
            .actions
            .iter()
            .any(|action| action.name == "toggle"));
    }

    #[test]
    fn disabled_accordion_vetoes_focus_and_omits_activation() {
        let mut accordion = Accordion::new("a", sections()).disabled(true);
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        ctx.focus_visible = true;
        assert_eq!(
            accordion.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(ctx.focus_vetoed);
        assert!(!accordion.focused);

        let semantics = accordion.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());
        assert!(accordion
            .a11y_virtual_children()
            .iter()
            .all(|node| node.semantics.disabled && node.semantics.actions.is_empty()));
        assert!(accordion
            .a11y_virtual_event(
                "a#header0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                }
            )
            .is_none());

        accordion.focused = true;
        accordion.hovered = Some(0);
        accordion.pressed = Some(0);
        let mut blur = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(&mut blur, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!accordion.focused && !accordion.focus_visible);
        assert_eq!(accordion.hovered, None);
        assert_eq!(accordion.pressed, None);
        assert_eq!(blur.pointer_capture, Some(y901_ui::PointerCapture::Release));
    }

    #[test]
    fn malformed_programmatic_actions_do_not_change_state() {
        let mut accordion = Accordion::new("a", sections()).multiple();
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        let before = accordion.expanded_indices();

        assert_eq!(
            accordion.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "toggle".to_string(),
                    args: Json::obj().set("index", 1.5),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            accordion.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_expanded".to_string(),
                    args: Json::obj().set("index", 1),
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.focus_request.is_none());
        assert_eq!(accordion.active_index(), Some(0));
        assert_eq!(accordion.expanded_indices(), before);

        assert_eq!(
            accordion.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "toggle".to_string(),
                    args: Json::obj().set("index", 1).set("expanded", "yes"),
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.focus_request.is_none());
        assert_eq!(accordion.active_index(), Some(0));
        assert_eq!(accordion.expanded_indices(), before);

        assert!(accordion.set_expanded(1, true));
        let open = accordion.expanded_indices();
        let mut satisfied_ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(
                &mut satisfied_ctx,
                &UiEvent::Action {
                    name: "set_expanded".to_string(),
                    args: Json::obj().set("index", 1).set("expanded", true),
                },
            ),
            EventResult::Redraw,
            "目标展开态已满足但活动项变化时仍应重绘"
        );
        assert_eq!(satisfied_ctx.focus_request.as_deref(), Some("a"));
        assert_eq!(accordion.active_index(), Some(1));
        assert_eq!(accordion.expanded_indices(), open);
    }

    #[test]
    fn mouse_activation_requires_matching_left_press_and_capture() {
        let mut accordion = Accordion::new("a", sections()).multiple();
        arrange(&mut accordion, 300.0, 1.0);
        let first = header_pos(&accordion, 0);
        let second = header_pos(&accordion, 1);

        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(&mut ctx, &mouse_up(second)),
            EventResult::Ignored
        );
        assert_eq!(
            accordion.event(
                &mut ctx,
                &mouse_down_button(second, y901_ui::MouseButton::Right)
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());

        assert_eq!(
            accordion.event(&mut ctx, &mouse_down(second)),
            EventResult::Redraw
        );
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("a".to_string()))
        );
        assert_eq!(accordion.pressed, Some(1));

        let mut other_button = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(
                &mut other_button,
                &mouse_up_button(second, y901_ui::MouseButton::Right)
            ),
            EventResult::Ignored
        );
        assert_eq!(accordion.pressed, Some(1));
        assert!(!accordion.is_expanded(1));

        let mut outside = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(&mut outside, &mouse_up(first)),
            EventResult::Redraw
        );
        assert_eq!(
            outside.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert_eq!(accordion.pressed, None);
        assert!(!accordion.is_expanded(1));

        let mut down = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(&mut down, &mouse_down(second)),
            EventResult::Redraw
        );
        let mut up = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(&mut up, &mouse_up(second)),
            EventResult::Relayout
        );
        assert_eq!(up.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(accordion.is_expanded(1));
    }

    #[test]
    fn expanded_state_reaches_aria_and_accesskit() {
        let mut accordion = Accordion::new("a", sections()).multiple();
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(click(&mut accordion, &mut ctx, 1), EventResult::Relayout);

        let children = accordion.a11y_virtual_children();
        let first = &children[0];
        let second = &children[1];
        assert_eq!(first.semantics.expanded, Some(true));
        assert_eq!(second.semantics.expanded, Some(true));

        let semantics = accordion.semantics();
        let root = NodeInfo {
            id: accordion.id().to_string(),
            role: accordion.role(),
            rect: accordion.rect(),
            focused: false,
            active_descendant: semantics.active_descendant.clone(),
            semantics,
            children,
        };
        let aria = y901_a11y::aria::to_aria_tree(&root).expect("aria tree");
        let aria_header = aria
            .children
            .iter()
            .find(|node| node.attr("aria-label") == Some("Two"))
            .expect("aria header");
        assert_eq!(aria_header.attr("aria-expanded"), Some("true"));

        let (update, map) = y901_a11y::to_tree_update_with_map(root);
        let id = map.accesskit_of("a#header1").expect("accesskit id");
        let node = update
            .nodes
            .iter()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, node)| node)
            .expect("accesskit header");
        assert_eq!(node.is_expanded(), Some(true));
    }

    #[test]
    fn mouse_keyboard_and_a11y_share_one_change_path() {
        let changes = Rc::new(Cell::new(0));
        let sink = changes.clone();
        let mut accordion = Accordion::new("a", sections())
            .multiple()
            .on_change(move |_, _| sink.set(sink.get() + 1))
            .change_command(Command::app("accordion:changed", Json::Null));
        arrange(&mut accordion, 300.0, 1.0);

        let mut mouse_ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            click(&mut accordion, &mut mouse_ctx, 1),
            EventResult::Relayout
        );
        assert_eq!(changes.get(), 1);
        assert_eq!(mouse_ctx.commands.len(), 1);

        let mut key_ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(&mut key_ctx, &key(Key::Enter)),
            EventResult::Relayout
        );
        assert_eq!(changes.get(), 2);
        assert_eq!(key_ctx.commands.len(), 1);

        let mut a11y_ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(
                &mut a11y_ctx,
                &UiEvent::Action {
                    name: "toggle".to_string(),
                    args: Json::obj().set("index", 2),
                },
            ),
            EventResult::Relayout
        );
        assert_eq!(changes.get(), 3);
        assert_eq!(a11y_ctx.commands.len(), 1);
        assert_eq!(a11y_ctx.focus_request.as_deref(), Some("a"));
        assert_eq!(accordion.active_index(), Some(2));
        let Some(Command::App { args, .. }) = a11y_ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(args.get("index").and_then(Json::as_f64), Some(2.0));
        assert_eq!(args.get("expanded").and_then(Json::as_bool), Some(true));

        // 目标状态已经满足时仍然归焦并把活动项移到该节。
        let mut repeat_ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        assert_eq!(
            accordion.event(
                &mut repeat_ctx,
                &UiEvent::Action {
                    name: "set_expanded".to_string(),
                    args: Json::obj().set("index", 2).set("expanded", true),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(repeat_ctx.focus_request.as_deref(), Some("a"));
        assert_eq!(accordion.active_index(), Some(2));
    }

    #[test]
    fn narrow_layout_wraps_content_without_exceeding_width() {
        let mut accordion = Accordion::new(
            "a",
            vec![AccordionSection::with_content(
                "Long title that is clipped",
                "A long body that must wrap across several short lines.",
            )],
        );
        arrange(&mut accordion, 64.0, 1.0);
        let header = accordion.header_rect(0).expect("header");
        let body = accordion.body_rect(0).expect("body");
        assert!(header.right() <= 64.01);
        assert!(body.right() <= 64.01);
        assert!(accordion.layout[0].lines.len() > 1);
        let metrics = Metrics(1.0);
        let style = TextStyle::default();
        assert!(accordion.layout[0]
            .lines
            .iter()
            .all(|line| metrics.measure_text(line, &style).w <= 64.0));
    }

    #[test]
    fn body_content_honours_all_unicode_paragraph_separators() {
        let mut accordion = Accordion::new(
            "a",
            vec![AccordionSection::with_content(
                "title",
                "one\r\ntwo\u{2028}three\u{2029}four",
            )],
        );
        arrange(&mut accordion, 300.0, 1.0);
        assert_eq!(accordion.layout[0].lines, ["one", "two", "three", "four"]);
    }

    #[test]
    fn scale_increases_header_and_body_geometry() {
        let mut one = Accordion::new("a", sections());
        let mut two = Accordion::new("b", sections());
        arrange(&mut one, 300.0, 1.0);
        arrange(&mut two, 300.0, 2.0);
        assert!(two.header_rect(0).expect("header").h > one.header_rect(0).expect("header").h);
        assert!(two.body_rect(0).expect("body").h > one.body_rect(0).expect("body").h);
    }

    #[test]
    fn non_finite_scale_falls_back_to_unit_geometry() {
        let mut baseline = Accordion::new("base", sections());
        arrange(&mut baseline, 300.0, 1.0);
        let base_header = baseline.header_rect(0).expect("header");
        let base_body = baseline.body_rect(0).expect("body");

        for scale in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
            let metrics = BadScaleMetrics(scale);
            let mut accordion = Accordion::new("bad", sections());
            let mut cache = LayoutCache::new();
            let height = accordion
                .measure(
                    &metrics,
                    Constraints::loose(Size::new(300.0, 10_000.0)),
                    &mut cache,
                )
                .h;
            accordion.arrange(Rect::new(0.0, 0.0, 300.0, height), &metrics, &mut cache);
            assert_eq!(accordion.header_rect(0), Some(base_header));
            assert_eq!(accordion.body_rect(0), Some(base_body));
        }
    }

    #[test]
    fn programmatic_state_update_uses_same_path_without_ctx() {
        let changed = Rc::new(Cell::new((usize::MAX, false)));
        let sink = changed.clone();
        let mut accordion = Accordion::new("a", sections())
            .multiple()
            .on_change(move |index, open| sink.set((index, open)));
        assert!(accordion.set_expanded(2, true));
        assert_eq!(changed.get(), (2, true));
        assert!(accordion.is_expanded(0));
        assert!(accordion.is_expanded(2));
    }

    #[test]
    fn runtime_updates_downcast_through_a_real_tree() {
        let mut tree = y901_ui::UiTree::new(Box::new(Accordion::new(
            "help",
            vec![
                AccordionSection::with_content("one", "first"),
                AccordionSection::with_content("two", "second"),
            ],
        )));
        let changed = tree
            .node_as_mut::<Accordion>("help")
            .expect("accordion must be downcastable from a real tree")
            .toggle(1);
        assert!(changed);
        tree.mark_layout_dirty("help");
        tree.request_layout();
        tree.invalidate("help");
        assert!(tree.take_layout_request());

        let accordion = tree
            .node_as_mut::<Accordion>("help")
            .expect("second lookup");
        assert_eq!(accordion.expanded_indices(), vec![1]);
    }

    #[test]
    fn mouse_leave_cancels_pending_activation() {
        let mut accordion = Accordion::new("a", sections());
        arrange(&mut accordion, 300.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 500.0));
        let pos = header_pos(&accordion, 1);

        assert_eq!(
            accordion.event(&mut ctx, &UiEvent::MouseMove { pos }),
            EventResult::Redraw
        );
        assert_eq!(
            accordion.event(&mut ctx, &mouse_down(pos)),
            EventResult::Redraw
        );
        assert_eq!(accordion.pressed, Some(1));
        assert!(!accordion.is_expanded(1));

        assert_eq!(
            accordion.event(&mut ctx, &mouse_leave()),
            EventResult::Redraw
        );
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert_eq!(accordion.hovered, None);
        assert_eq!(accordion.pressed, None);
        assert_eq!(
            accordion.event(&mut ctx, &mouse_up(pos)),
            EventResult::Ignored
        );
        assert!(!accordion.is_expanded(1));
    }

    #[test]
    fn pointer_capture_lost_cancels_pending_activation() {
        let mut tree = y901_ui::UiTree::new(Box::new(Accordion::new("a", sections())));
        tree.layout(Size::new(300.0, 500.0), &Metrics(1.0));
        let pos = {
            let accordion = tree.node_as_mut::<Accordion>("a").expect("accordion");
            header_pos(accordion, 1)
        };

        assert!(tree.dispatch(&UiEvent::MouseMove { pos }).is_handled());
        assert_eq!(tree.dispatch(&mouse_down(pos)), EventResult::Redraw);
        assert!(tree.notify_pointer_capture_lost());
        let accordion = tree.node_as_mut::<Accordion>("a").expect("accordion");
        assert_eq!(accordion.hovered, None);
        assert_eq!(accordion.pressed, None);
        assert!(!accordion.is_expanded(1));

        assert_eq!(tree.dispatch(&mouse_up(pos)), EventResult::Ignored);
        let accordion = tree.node_as_mut::<Accordion>("a").expect("accordion");
        assert!(!accordion.is_expanded(1));
    }

    #[test]
    fn real_tree_click_relayouts_open_section_geometry() {
        let mut tree = y901_ui::UiTree::new(Box::new(Accordion::new(
            "a",
            vec![
                AccordionSection::with_content("One", "first"),
                AccordionSection::with_content("Two", "second\nwith\nthree lines"),
                AccordionSection::with_content("Three", "third"),
            ],
        )));
        let viewport = Size::new(300.0, 500.0);
        let metrics = Metrics(1.0);
        tree.layout(viewport, &metrics);

        let (first_body, second_body, second_header_y, pos) = {
            let accordion = tree.node_as_mut::<Accordion>("a").expect("accordion");
            (
                accordion.body_rect(0).expect("first body").h,
                accordion.body_rect(1).expect("second body").h,
                accordion.header_rect(2).expect("third header").y,
                header_pos(accordion, 1),
            )
        };
        assert!(first_body > 0.0);
        assert_eq!(second_body, 0.0);

        assert_eq!(tree.dispatch(&mouse_down(pos)), EventResult::Redraw);
        assert_eq!(tree.dispatch(&mouse_up(pos)), EventResult::Relayout);

        tree.layout(viewport, &metrics);
        let accordion = tree.node_as_mut::<Accordion>("a").expect("accordion");
        assert_eq!(accordion.body_rect(0).expect("first body").h, 0.0);
        assert!(accordion.body_rect(1).expect("second body").h > 0.0);
        assert!(
            accordion.header_rect(2).expect("third header").y > second_header_y,
            "opening the second section must move later headers"
        );
    }

    #[test]
    fn focus_ring_follows_focus_visibility() {
        #[derive(Default)]
        struct RingRecorder {
            strokes: usize,
        }

        impl TextMetrics for RingRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0, 14.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        impl RenderCtx for RingRecorder {
            fn size(&self) -> Size {
                Size::new(300.0, 400.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {
                self.strokes += 1;
            }

            fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * 7.0
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let mut accordion = Accordion::new("a", sections());
        arrange(&mut accordion, 300.0, 1.0);

        let mut ctx = EventCtx::new(None, Size::new(300.0, 400.0));
        ctx.focus_visible = false;
        assert_eq!(
            accordion.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = RingRecorder::default();
        accordion.render(&mut rec);
        assert_eq!(rec.strokes, 0, "指针点击聚焦不得画焦点环");

        let mut ctx = EventCtx::new(None, Size::new(300.0, 400.0));
        ctx.focus_visible = true;
        assert_eq!(
            accordion.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一控件再次聚焦、仅可见性变化也必须重绘"
        );
        let mut rec = RingRecorder::default();
        accordion.render(&mut rec);
        assert_eq!(rec.strokes, 1, "键盘/程序化聚焦必须画焦点环");

        let mut ctx = EventCtx::new(None, Size::new(300.0, 400.0));
        assert_eq!(
            accordion.event(&mut ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut rec = RingRecorder::default();
        accordion.render(&mut rec);
        assert_eq!(rec.strokes, 0, "失焦后焦点环必须消失");
    }

    #[test]
    fn pressed_header_and_radius_only_style_render_consistently() {
        use y901_ui::Theme;

        #[derive(Default)]
        struct VisualRecorder {
            fills: Vec<(Rect, Color)>,
            round_fills: Vec<(Rect, Color, f32)>,
            strokes: Vec<(Rect, Color, f32, f32)>,
            texts: Vec<(Pos, String)>,
            clip_pushes: usize,
            clip_pops: usize,
            opacity_pushes: Vec<f32>,
            opacity_pops: usize,
            theme: Option<Theme>,
        }

        impl TextMetrics for VisualRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0, 14.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }

            fn theme_tokens(&self) -> ThemeTokens {
                self.theme
                    .as_ref()
                    .map(|theme| *theme.tokens())
                    .unwrap_or(ThemeTokens::DEFAULT)
            }
        }

        impl RenderCtx for VisualRecorder {
            fn size(&self) -> Size {
                Size::new(300.0, 400.0)
            }

            fn fill_rect(&mut self, rect: Rect, color: Color) {
                self.fills.push((rect, color));
            }

            fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
                self.round_fills.push((rect, color, radius));
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
                self.strokes.push((rect, color, width, radius));
            }

            fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                self.texts.push((origin, text.to_string()));
                text.chars().count() as f32 * 7.0
            }

            fn push_clip(&mut self, _rect: Rect) {
                self.clip_pushes += 1;
            }

            fn pop_clip(&mut self) {
                self.clip_pops += 1;
            }

            fn push_opacity(&mut self, opacity: f32) {
                self.opacity_pushes.push(opacity);
            }

            fn pop_opacity(&mut self) {
                self.opacity_pops += 1;
            }

            fn theme(&self) -> &Theme {
                self.theme
                    .as_ref()
                    .expect("test recorder theme must be initialized")
            }
        }

        let style = crate::style::WidgetStyle::default().radius(6.0);
        let mut accordion = Accordion::new("a", sections()).style(style);
        arrange(&mut accordion, 300.0, 1.0);
        let pos = header_pos(&accordion, 0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 400.0));
        ctx.focus_visible = true;
        assert_eq!(
            accordion.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(
            accordion.event(
                &mut ctx,
                &mouse_down_button(pos, y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        assert_eq!(accordion.pressed, Some(0));

        let mut recorder = VisualRecorder {
            theme: Some(Theme::DARK),
            ..VisualRecorder::default()
        };
        accordion.render(&mut recorder);
        let theme = Theme::DARK;
        let panel = theme.style(Role::PANEL, State::Normal).bg;
        assert!(recorder.round_fills.iter().any(|(rect, color, radius)| {
            *rect == accordion.rect && *color == panel && *radius == 6.0
        }));
        let pressed_bg = theme.style(Role::BUTTON, State::Pressed).bg;
        let header = accordion.header_rect(0).expect("header");
        assert!(recorder
            .fills
            .iter()
            .any(|(rect, color)| *rect == header && *color == pressed_bg));
        let ring = theme.tokens().focus_ring;
        assert!(recorder.strokes.iter().any(|(_, color, width, radius)| {
            *color == ring.color
                && (*width - ring.width).abs() < 0.001
                && (*radius - (6.0 - ring.offset).max(0.0)).abs() < 0.001
        }));
        assert!(recorder.clip_pushes >= 2);
    }

    #[test]
    fn accordion_geometry_render_and_disabled_opacity_consume_theme_tokens() {
        use y901_ui::Theme;

        #[derive(Default)]
        struct TokenRecorder {
            fills: Vec<(Rect, Color)>,
            texts: Vec<(Pos, String)>,
            clip_pushes: usize,
            clip_pops: usize,
            opacity_pushes: Vec<f32>,
            opacity_pops: usize,
            theme: Option<Theme>,
        }

        impl TextMetrics for TokenRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0, 14.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }

            fn theme_tokens(&self) -> ThemeTokens {
                self.theme
                    .as_ref()
                    .map(|theme| *theme.tokens())
                    .unwrap_or(ThemeTokens::DEFAULT)
            }
        }

        impl RenderCtx for TokenRecorder {
            fn size(&self) -> Size {
                Size::new(300.0, 200.0)
            }

            fn fill_rect(&mut self, rect: Rect, color: Color) {
                self.fills.push((rect, color));
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                self.texts.push((origin, text.to_string()));
                text.chars().count() as f32 * 7.0
            }

            fn push_clip(&mut self, _rect: Rect) {
                self.clip_pushes += 1;
            }

            fn pop_clip(&mut self) {
                self.clip_pops += 1;
            }

            fn push_opacity(&mut self, opacity: f32) {
                self.opacity_pushes.push(opacity);
            }

            fn pop_opacity(&mut self) {
                self.opacity_pops += 1;
            }

            fn theme(&self) -> &Theme {
                self.theme
                    .as_ref()
                    .expect("test recorder theme must be initialized")
            }
        }

        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.md = 10.0;
        tokens.spacing.sm = 5.0;
        tokens.border.width = 3.0;
        tokens.disabled_opacity = 0.5;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder {
            theme: Some(theme),
            ..TokenRecorder::default()
        };
        let mut cache = LayoutCache::new();
        let mut accordion =
            Accordion::new("a", vec![AccordionSection::with_content("Title", "Body")])
                .disabled(true);
        let measured = accordion.measure(
            &metrics,
            Constraints::loose(Size::new(300.0, 500.0)),
            &mut cache,
        );
        assert_eq!(
            measured.h, 52.0,
            "标题 16+10、正文 16+10 必须消费 spacing 令牌"
        );
        accordion.arrange(Rect::new(0.0, 0.0, 300.0, 52.0), &metrics, &mut cache);

        let mut recorder = TokenRecorder {
            theme: Some(theme),
            ..TokenRecorder::default()
        };
        accordion.render(&mut recorder);
        assert_eq!(
            recorder
                .texts
                .iter()
                .find(|(_, text)| text == "Title")
                .map(|(origin, _)| *origin),
            Some(Pos::new(25.0, 5.0)),
            "标题内距与箭头间距必须消费 spacing.md/spacing.sm"
        );
        assert_eq!(
            recorder
                .texts
                .iter()
                .find(|(_, text)| text == "Body")
                .map(|(origin, _)| *origin),
            Some(Pos::new(10.0, 31.0))
        );
        assert!(recorder.fills.iter().any(|(rect, color)| {
            *color == theme.divider_color()
                && (rect.y - 23.0).abs() < 0.01
                && (rect.h - 3.0).abs() < 0.01
        }));
        assert_eq!(recorder.opacity_pushes, vec![0.5]);
        assert_eq!(recorder.opacity_pops, 1);
        assert_eq!(recorder.clip_pushes, recorder.clip_pops);
    }

    #[test]
    fn typography_accordion_uses_styled_measure_wrap_and_render_hooks() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut acc = Accordion::new(
            "styled.acc",
            vec![AccordionSection::with_content("Title", "Body")],
        )
        .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = acc.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        let tokens = ThemeTokens::DEFAULT;
        let header_h = STYLED_HEIGHT + 2.0 * tokens.spacing.sm;
        let body_h = STYLED_HEIGHT + 2.0 * tokens.spacing.sm;
        assert_eq!(size.w, 200.0);
        assert_eq!(
            size.h,
            header_h + body_h,
            "styled 行高必须同时驱动头部与正文高度"
        );
        assert_eq!(acc.ink_overflow(&probe), Some(6.0));
        assert!(probe.measure_styled_calls.get() > 0);
        acc.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &probe, &mut cache);

        let mut render_probe = StyledProbe::default();
        acc.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].text, "Title");
        assert_eq!(calls[1].text, "Body");
        let title_x = tokens.spacing.md + CHEVRON + tokens.spacing.sm;
        let expected_title_y = (header_h - STYLED_HEIGHT) * 0.5;
        let body_x = tokens.spacing.md;
        let body_y = header_h + tokens.spacing.sm;
        assert!((calls[0].origin.x - title_x).abs() < 1e-4);
        assert!((calls[0].origin.y - expected_title_y).abs() < 1e-4);
        assert!((calls[1].origin.x - body_x).abs() < 1e-4);
        assert!((calls[1].origin.y - body_y).abs() < 1e-4);
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
    }

    #[test]
    fn legacy_accordion_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut acc = Accordion::new(
            "legacy.acc",
            vec![AccordionSection::with_content("Title", "Body")],
        );
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = acc.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.h, 64.0, "legacy 16px 行高保持既有 64px 高度");
        assert_eq!(acc.ink_overflow(&probe), None);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        acc.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &probe, &mut cache);
        let mut render_probe = StyledProbe::default();
        acc.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(render_probe.legacy_draws.get(), 2);
    }
}
