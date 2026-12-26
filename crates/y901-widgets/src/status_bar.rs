//! StatusBar：只读状态栏，左侧与右侧项目由使用方提供。

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Constraints, EventCtx, EventResult, FlexItem, FontGeneration, LiveRegion, NodeInfo, Pos, Rect,
    RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent,
    Widget,
};

/// 状态栏项目所在的一侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusBarSide {
    /// 左侧（按添加顺序从左到右）。
    Left,
    /// 右侧（按添加顺序从左到右，整组靠右对齐）。
    Right,
}

impl StatusBarSide {
    /// 稳定的字符串名称。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// 一个状态栏项目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBarItem {
    /// 显示文本，同时也是无障碍名称。
    pub text: String,
    /// 是否禁用（只影响配色与语义，状态栏本身不接收输入）。
    pub disabled: bool,
}

impl StatusBarItem {
    /// 创建项目。
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            disabled: false,
        }
    }

    /// 设置禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl From<&str> for StatusBarItem {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for StatusBarItem {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&String> for StatusBarItem {
    fn from(value: &String) -> Self {
        Self::new(value.clone())
    }
}

const ITEM_GAP: f32 = 3.0;
const EPSILON: f32 = 0.01;

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn normalized_metric(metric: f32) -> f32 {
    if metric.is_finite() && metric >= 0.0 {
        metric
    } else {
        0.0
    }
}

/// 只读状态栏。
pub struct StatusBar {
    id: String,
    label: String,
    left: Vec<StatusBarItem>,
    right: Vec<StatusBarItem>,
    disabled: bool,
    separators: bool,
    rect: Rect,
    item: FlexItem,
    style: Option<crate::style::WidgetStyle>,
    left_layout: Vec<PlacedItem>,
    right_layout: Vec<PlacedItem>,
    left_separators: Vec<Rect>,
    right_separators: Vec<Rect>,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// 最近一次项目布局消费的度量身份；render-only 缩放/换字体/换令牌时据此重建。
    layout_scale: f32,
    layout_generation: Option<FontGeneration>,
    layout_tokens: ThemeTokens,
}

#[derive(Clone, Copy, Debug, Default)]
struct PlacedItem {
    cell: Rect,
    visible: bool,
}

impl StatusBar {
    /// 创建状态栏。默认无障碍名称为 `Status bar`。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: "Status bar".to_string(),
            left: Vec::new(),
            right: Vec::new(),
            disabled: false,
            separators: true,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            left_layout: Vec::new(),
            right_layout: Vec::new(),
            left_separators: Vec::new(),
            right_separators: Vec::new(),
            typography: None,
            layout_scale: 1.0,
            layout_generation: None,
            layout_tokens: ThemeTokens::DEFAULT,
        }
    }

    /// 设置无障碍名称。
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// 追加一个左侧项目。
    pub fn left(mut self, item: impl Into<StatusBarItem>) -> Self {
        self.push_left(item);
        self
    }

    /// 追加一个右侧项目。
    pub fn right(mut self, item: impl Into<StatusBarItem>) -> Self {
        self.push_right(item);
        self
    }

    /// 追加一组左侧项目。
    pub fn with_left_items<I, T>(mut self, items: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<StatusBarItem>,
    {
        for item in items {
            self.push_left(item);
        }
        self
    }

    /// 追加一组右侧项目。
    pub fn with_right_items<I, T>(mut self, items: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<StatusBarItem>,
    {
        for item in items {
            self.push_right(item);
        }
        self
    }

    /// 直接追加一个左侧项目。
    pub fn push_left(&mut self, item: impl Into<StatusBarItem>) -> &mut Self {
        self.left.push(item.into());
        self.layout_generation = None;
        self
    }

    /// 直接追加一个右侧项目。
    pub fn push_right(&mut self, item: impl Into<StatusBarItem>) -> &mut Self {
        self.right.push(item.into());
        self.layout_generation = None;
        self
    }

    /// 左侧项目只读视图。
    pub fn left_items(&self) -> &[StatusBarItem] {
        &self.left
    }

    /// 右侧项目只读视图。
    pub fn right_items(&self) -> &[StatusBarItem] {
        &self.right
    }

    /// 设置整条状态栏的禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 运行时设置整条状态栏的禁用态。
    ///
    /// 返回 `true` 后必须执行 `mark_layout_dirty(id)`、`request_layout()` 和
    /// `invalidate(id)`，让禁用配色与语义状态在下一帧同时更新。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        true
    }

    /// 是否绘制项目之间的分隔符。
    pub fn separators(mut self, enabled: bool) -> Self {
        self.separators = enabled;
        self.layout_generation = None;
        self
    }

    /// 设置 Flex 布局偏好。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 注入背景/描边样式；文字颜色仍由主题提供。
    pub fn style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，项目宽度、状态栏高度与文字
    /// 绘制都绑定到该样式；文字颜色仍来自主题状态。与 `TextLabel::typography`
    /// 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self.layout_generation = None;
        self
    }

    /// 运行时更换样式。
    ///
    /// 返回 `true` 后必须执行 `mark_layout_dirty(id)`、`request_layout()` 和
    /// `invalidate(id)`；样式可能改变背景/描边的绘制范围。
    pub fn set_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        if self.style == style {
            return false;
        }
        self.style = style;
        true
    }

    /// 某一侧的项目数量。
    pub fn item_count(&self, side: StatusBarSide) -> usize {
        match side {
            StatusBarSide::Left => self.left.len(),
            StatusBarSide::Right => self.right.len(),
        }
    }

    /// 某个项目的布局矩形；未布局或窄到完全不可见时返回 `None`。
    pub fn item_rect(&self, side: StatusBarSide, index: usize) -> Option<Rect> {
        let layout = match side {
            StatusBarSide::Left => &self.left_layout,
            StatusBarSide::Right => &self.right_layout,
        };
        layout
            .get(index)
            .filter(|item| item.visible)
            .map(|item| item.cell)
    }

    /// 运行时替换某个项目的文本；返回是否真的发生变化。
    ///
    /// 组件自身不持有 `UiTree`，调用方在返回 `true` 后必须同时执行
    /// `mark_layout_dirty(id)`、`request_layout()` 和 `invalidate(id)`。
    /// 只标脏或只请求布局都不会让文本宽度变化反映到下一帧几何中。
    pub fn set_item_text(
        &mut self,
        side: StatusBarSide,
        index: usize,
        text: impl Into<String>,
    ) -> bool {
        let items = match side {
            StatusBarSide::Left => &mut self.left,
            StatusBarSide::Right => &mut self.right,
        };
        let Some(item) = items.get_mut(index) else {
            return false;
        };
        let text = text.into();
        if item.text == text {
            return false;
        }
        item.text = text;
        self.layout_generation = None;
        true
    }

    /// 运行时切换某个项目的禁用态；返回是否真的发生变化。
    ///
    /// 返回 `true` 后按 [`Self::set_item_text`] 的同一契约请求重排与重绘。
    pub fn set_item_disabled(&mut self, side: StatusBarSide, index: usize, disabled: bool) -> bool {
        let items = match side {
            StatusBarSide::Left => &mut self.left,
            StatusBarSide::Right => &mut self.right,
        };
        let Some(item) = items.get_mut(index) else {
            return false;
        };
        if item.disabled == disabled {
            return false;
        }
        item.disabled = disabled;
        true
    }

    fn display_label(&self) -> &str {
        if self.label.is_empty() {
            "Status bar"
        } else {
            &self.label
        }
    }

    fn item_widths(
        items: &[StatusBarItem],
        metrics: &dyn TextMetrics,
        style: &TextStyle,
        typography: Option<&TypographyStyle>,
        scale: f32,
        tokens: ThemeTokens,
    ) -> Vec<f32> {
        let pad_x = normalized_metric(tokens.spacing.sm);
        items
            .iter()
            .map(|item| {
                let text_w = match typography {
                    Some(typography) => metrics.measure_text_styled(&item.text, typography).w,
                    None => metrics.measure_text(&item.text, style).w,
                };
                text_w + 2.0 * pad_x * scale
            })
            .collect()
    }

    /// 行高：opt-in Typography 时走 styled 度量，否则保持旧路径。
    fn line_height_with(&self, metrics: &dyn TextMetrics) -> f32 {
        match &self.typography {
            Some(typography) => metrics.line_height_styled(typography),
            None => metrics.line_height(&TextStyle::default()),
        }
    }

    fn side_width(widths: &[f32], scale: f32, separators: bool, separator_width: f32) -> f32 {
        let content: f32 = widths.iter().sum();
        if separators && widths.len() > 1 {
            content
                + (widths.len() - 1) as f32
                    * (2.0 * ITEM_GAP + normalized_metric(separator_width))
                    * scale
        } else {
            content + widths.len().saturating_sub(1) as f32 * ITEM_GAP * scale
        }
    }

    fn place_side(
        widths: &[f32],
        start: f32,
        rect: Rect,
        scale: f32,
        separators: bool,
        separator_width: f32,
    ) -> Vec<PlacedItem> {
        let mut x = start;
        let mut placed = Vec::with_capacity(widths.len());
        let separator_width = normalized_metric(separator_width);
        for (index, width) in widths.iter().copied().enumerate() {
            if index > 0 {
                x += ITEM_GAP * scale;
                if separators {
                    x += (separator_width + ITEM_GAP) * scale;
                }
            }
            let cell = Rect::new(x, rect.y, width, rect.h);
            placed.push(PlacedItem {
                cell,
                visible: cell.x >= rect.x - EPSILON
                    && cell.right() <= rect.right() + EPSILON
                    && rect.contains(Pos::new(cell.x, cell.y)),
            });
            x += width;
        }
        placed
    }

    fn visible_separators(
        placed: &[PlacedItem],
        rect: Rect,
        limit_right: f32,
        scale: f32,
        vertical_inset: f32,
        separator_width: f32,
        separators: bool,
    ) -> Vec<Rect> {
        if !separators {
            return Vec::new();
        }
        let separator_width = normalized_metric(separator_width) * scale;
        let vertical_inset = normalized_metric(vertical_inset) * scale;
        placed
            .windows(2)
            .filter_map(|pair| {
                let first = pair[0];
                let second = pair[1];
                if !first.visible || !second.visible {
                    return None;
                }
                let separator = Rect::new(
                    first.cell.right() + ITEM_GAP * scale,
                    rect.y + vertical_inset,
                    separator_width,
                    (rect.h - 2.0 * vertical_inset).max(0.0),
                );
                (separator.x >= rect.x - EPSILON
                    && separator.right() <= limit_right + EPSILON
                    && separator.right() <= rect.right() + EPSILON)
                    .then_some(separator)
            })
            .collect()
    }

    fn layout(&mut self, metrics: &dyn TextMetrics) {
        let scale = normalized_scale(metrics.scale());
        let tokens = metrics.theme_tokens();
        let separator_width = normalized_metric(tokens.border.width);
        let vertical_inset = normalized_metric(tokens.spacing.xs);
        let style = TextStyle::default();
        let typography = self.typography.as_ref();
        let left_widths = Self::item_widths(&self.left, metrics, &style, typography, scale, tokens);
        let right_widths =
            Self::item_widths(&self.right, metrics, &style, typography, scale, tokens);
        let right_total = Self::side_width(&right_widths, scale, self.separators, separator_width);

        let mut left_layout = Self::place_side(
            &left_widths,
            self.rect.x,
            self.rect,
            scale,
            self.separators,
            separator_width,
        );
        let right_start = self.rect.right() - right_total;
        let right_layout = Self::place_side(
            &right_widths,
            right_start,
            self.rect,
            scale,
            self.separators,
            separator_width,
        );

        if !self.right.is_empty() {
            for item in &mut left_layout {
                if item.cell.right() > right_start - EPSILON {
                    item.visible = false;
                }
            }
        }

        self.left_layout = left_layout;
        self.right_layout = right_layout;
        self.left_separators = Self::visible_separators(
            &self.left_layout,
            self.rect,
            right_start,
            scale,
            vertical_inset,
            separator_width,
            self.separators,
        );
        self.right_separators = Self::visible_separators(
            &self.right_layout,
            self.rect,
            self.rect.right(),
            scale,
            vertical_inset,
            separator_width,
            self.separators,
        );
        self.layout_scale = scale;
        self.layout_generation = Some(metrics.font_generation());
        self.layout_tokens = tokens;
    }

    fn layout_for(&self, side: StatusBarSide) -> &[PlacedItem] {
        match side {
            StatusBarSide::Left => &self.left_layout,
            StatusBarSide::Right => &self.right_layout,
        }
    }

    fn item_is_visible(&self, side: StatusBarSide, index: usize) -> bool {
        if index >= self.item_count(side) {
            return false;
        }
        self.layout_for(side)
            .get(index)
            .is_none_or(|item| item.visible)
    }

    fn side_has_visible_items(&self, side: StatusBarSide) -> bool {
        (0..self.item_count(side)).any(|index| self.item_is_visible(side, index))
    }

    fn visible_texts(&self, side: StatusBarSide) -> Vec<String> {
        let items = match side {
            StatusBarSide::Left => &self.left,
            StatusBarSide::Right => &self.right,
        };
        items
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.layout_for(side)
                    .get(*index)
                    .is_none_or(|layout| layout.visible)
            })
            .map(|(_, item)| item.text.clone())
            .collect()
    }

    fn side_node(&self, side: StatusBarSide) -> Option<NodeInfo> {
        let items = match side {
            StatusBarSide::Left => &self.left,
            StatusBarSide::Right => &self.right,
        };
        let layout = self.layout_for(side);
        let visible: Vec<usize> = (0..items.len())
            .filter(|index| layout.get(*index).is_none_or(|item| item.visible))
            .collect();
        if visible.is_empty() {
            return None;
        }
        let mut group_rect = Rect::ZERO;
        for index in &visible {
            let cell = layout
                .get(*index)
                .map(|item| item.cell)
                .unwrap_or(Rect::ZERO);
            group_rect = group_rect.union(cell);
        }
        let group_label = format!("{} {}", self.display_label(), side.as_str());
        let children = visible
            .into_iter()
            .map(|index| {
                let item = &items[index];
                let rect = layout
                    .get(index)
                    .map(|placed| placed.cell)
                    .unwrap_or(Rect::ZERO);
                NodeInfo {
                    id: format!("{}#{}-{index}", self.id, side.as_str()),
                    rect,
                    role: Role::TEXT,
                    focused: false,
                    active_descendant: None,
                    children: Vec::new(),
                    semantics: Semantics::default()
                        .exposed(true)
                        .label(item.text.clone())
                        .disabled(self.disabled || item.disabled)
                        .prop("index", index.to_string())
                        .prop("side", side.as_str()),
                }
            })
            .collect();
        Some(NodeInfo {
            id: format!("{}#{}", self.id, side.as_str()),
            rect: group_rect,
            role: Role::GROUP,
            focused: false,
            active_descendant: None,
            children,
            semantics: Semantics::default()
                .exposed(true)
                .label(group_label)
                .disabled(self.disabled)
                .state("side", side.as_str()),
        })
    }

    fn value_text(&self) -> String {
        self.visible_texts(StatusBarSide::Left)
            .into_iter()
            .chain(self.visible_texts(StatusBarSide::Right))
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

impl Widget for StatusBar {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::STATUS
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let scale = normalized_scale(metrics.scale());
        let tokens = metrics.theme_tokens();
        let separator_width = normalized_metric(tokens.border.width);
        let style = TextStyle::default();
        let typography = self.typography.as_ref();
        let left_widths = Self::item_widths(&self.left, metrics, &style, typography, scale, tokens);
        let right_widths =
            Self::item_widths(&self.right, metrics, &style, typography, scale, tokens);
        let content_w = Self::side_width(&left_widths, scale, self.separators, separator_width)
            + Self::side_width(&right_widths, scale, self.separators, separator_width);
        let width = if constraints.max.w.is_finite() {
            constraints.max.w
        } else {
            content_w
        };
        let pad_y = normalized_metric(tokens.spacing.xs);
        let height = self.line_height_with(metrics) + 2.0 * pad_y * scale;
        constraints.constrain(Size::new(width.max(0.0), height.max(0.0)))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.layout(metrics);
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.is_empty() {
            return;
        }
        let scale = normalized_scale(ctx.scale());
        let tokens = ctx.theme_tokens();
        if self.layout_scale != scale
            || self.layout_tokens != tokens
            || self.layout_generation != Some(ctx.font_generation())
        {
            {
                let metrics: &dyn TextMetrics = &*ctx;
                self.layout(metrics);
            }
        }
        let state = if self.disabled {
            State::Disabled
        } else {
            State::Normal
        };
        let panel = ctx.theme().style(Role::PANEL, state);
        if let Some(style) = self.style {
            if style.has_bg() {
                style.paint_bg(ctx, self.rect);
            } else if style.radius.is_finite() && style.radius > 0.0 {
                ctx.fill_round_rect(self.rect, panel.bg, style.radius);
            } else {
                ctx.fill_rect(self.rect, panel.bg);
            }
            style.paint_border(ctx, self.rect);
        } else {
            ctx.fill_rect(self.rect, panel.bg);
        }

        let divider = ctx.theme().divider_color();
        let separator_width = normalized_metric(tokens.border.width);
        ctx.fill_rect(
            Rect::new(
                self.rect.x,
                self.rect.y,
                self.rect.w,
                (separator_width * scale).max(scale.max(1.0)),
            ),
            divider,
        );
        ctx.push_clip(self.rect);
        for separator in self.left_separators.iter().chain(&self.right_separators) {
            ctx.fill_rect(*separator, divider);
        }
        for (side, items) in [
            (StatusBarSide::Left, &self.left),
            (StatusBarSide::Right, &self.right),
        ] {
            let layout = self.layout_for(side);
            for (index, item) in items.iter().enumerate() {
                let Some(placed) = layout.get(index).filter(|placed| placed.visible) else {
                    continue;
                };
                let text_color = if self.disabled || item.disabled {
                    ctx.theme().style(Role::TEXT, State::Disabled).fg
                } else {
                    ctx.theme().style(Role::TEXT, State::Normal).fg
                };
                match &self.typography {
                    Some(typography) => {
                        let text_style =
                            crate::style::typography_text_style(typography, text_color);
                        let text_w = ctx.measure_text_styled(&item.text, typography).w;
                        let line_h = ctx.line_height_styled(typography);
                        let x = placed.cell.x + (placed.cell.w - text_w).max(0.0) * 0.5;
                        let y = placed.cell.y + (placed.cell.h - line_h).max(0.0) * 0.5;
                        ctx.draw_text_styled(Pos::new(x, y), &item.text, &text_style, typography);
                    }
                    None => {
                        let text_style = TextStyle::fg(text_color);
                        let text_w = ctx.measure_text(&item.text, &text_style).w;
                        let x = placed.cell.x + (placed.cell.w - text_w).max(0.0) * 0.5;
                        let y = placed.cell.y
                            + (placed.cell.h - ctx.line_height(&text_style)).max(0.0) * 0.5;
                        ctx.draw_text(Pos::new(x, y), &item.text, &text_style);
                    }
                }
            }
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.display_label().to_string())
            .value(self.value_text())
            .live(LiveRegion::Polite)
            .disabled(self.disabled)
            .prop("left_count", self.left.len().to_string())
            .prop("right_count", self.right.len().to_string())
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        [StatusBarSide::Left, StatusBarSide::Right]
            .into_iter()
            .filter_map(|side| self.side_node(side))
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        let suffix = target.strip_prefix(self.id.as_str())?.strip_prefix('#')?;
        let (side_name, item_index) = suffix
            .split_once('-')
            .map_or((suffix, None), |(side, index)| (side, Some(index)));
        let side = match side_name {
            "left" => StatusBarSide::Left,
            "right" => StatusBarSide::Right,
            _ => return None,
        };
        if !self.side_has_visible_items(side) {
            return None;
        }
        let Some(index) = item_index else {
            return Some(self.id.clone());
        };
        let index = index.parse().ok()?;
        self.item_is_visible(side, index)
            .then(|| format!("{}#{}", self.id, side.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{BorderTokens, SpacingTokens, ThemeTokens};
    use y901_ui::Color;

    use crate::typography_test_support::{
        probe_typography, StyledProbe, STYLED_ADVANCE, STYLED_HEIGHT,
    };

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

    struct TokenMetrics {
        scale: f32,
        tokens: ThemeTokens,
    }

    impl TextMetrics for TokenMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                14.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            self.tokens
        }
    }

    fn bar() -> StatusBar {
        StatusBar::new("status")
            .label("Workspace")
            .left("Ready")
            .left(StatusBarItem::new("main").disabled(true))
            .right("UTF-8")
            .right("Ln 12")
    }

    fn arrange(status: &mut StatusBar, width: f32, height: f32, scale: f32) {
        let mut cache = LayoutCache::new();
        status.arrange(
            Rect::new(0.0, 0.0, width, height),
            &Metrics(scale),
            &mut cache,
        );
    }

    #[test]
    fn left_and_right_items_keep_expected_alignment() {
        let mut status = bar();
        arrange(&mut status, 320.0, 24.0, 1.0);
        let first_left = status.item_rect(StatusBarSide::Left, 0).expect("left");
        let second_left = status.item_rect(StatusBarSide::Left, 1).expect("left");
        let last_right = status.item_rect(StatusBarSide::Right, 1).expect("right");
        assert_eq!(first_left.x, 0.0);
        assert!(second_left.x > first_left.right());
        assert!((last_right.right() - 320.0).abs() < 0.01);
        assert_eq!(status.left_items()[1].text, "main");
        assert_eq!(status.right_items()[1].text, "Ln 12");
    }

    #[test]
    fn separators_are_placed_between_items() {
        let mut status = bar();
        arrange(&mut status, 320.0, 24.0, 1.0);
        assert_eq!(status.left_separators.len(), 1);
        assert_eq!(status.right_separators.len(), 1);
        let first = status.item_rect(StatusBarSide::Left, 0).expect("left");
        let second = status.item_rect(StatusBarSide::Left, 1).expect("left");
        let separator = status.left_separators[0];
        assert!(separator.x >= first.right());
        assert!(separator.right() <= second.x);
    }

    #[test]
    fn partial_visibility_never_leaves_orphan_separators() {
        let mut right = StatusBar::new("status").with_right_items(["A", "B", "C"]);
        arrange(&mut right, 80.0, 24.0, 1.0);
        assert!(right.item_rect(StatusBarSide::Right, 0).is_none());
        let first_visible = right
            .item_rect(StatusBarSide::Right, 1)
            .expect("middle right item");
        let last_visible = right
            .item_rect(StatusBarSide::Right, 2)
            .expect("last right item");
        assert_eq!(right.right_separators.len(), 1);
        let separator = right.right_separators[0];
        assert!(separator.x >= first_visible.right());
        assert!(separator.right() <= last_visible.x);

        arrange(&mut right, 50.0, 24.0, 1.0);
        assert!(right.item_rect(StatusBarSide::Right, 0).is_none());
        assert!(right.item_rect(StatusBarSide::Right, 1).is_none());
        assert!(right.item_rect(StatusBarSide::Right, 2).is_some());
        assert!(
            right.right_separators.is_empty(),
            "只有一个可见项时不得保留指向隐藏项的孤立分隔符"
        );

        let mut left = StatusBar::new("status")
            .left("A")
            .left("B")
            .left("C")
            .right("R");
        arrange(&mut left, 80.0, 24.0, 1.0);
        let first = left
            .item_rect(StatusBarSide::Left, 0)
            .expect("first left item");
        let second = left
            .item_rect(StatusBarSide::Left, 1)
            .expect("second left item");
        assert!(left.item_rect(StatusBarSide::Left, 2).is_none());
        assert_eq!(left.left_separators.len(), 1);
        let separator = left.left_separators[0];
        assert!(separator.x >= first.right());
        assert!(separator.right() <= second.x);
    }

    #[test]
    fn layout_consumes_theme_spacing_and_border_tokens() {
        let tokens = ThemeTokens {
            spacing: SpacingTokens {
                xs: 6.0,
                sm: 10.0,
                ..SpacingTokens::DEFAULT
            },
            border: BorderTokens {
                width: 2.0,
                ..BorderTokens::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let metrics = TokenMetrics { scale: 1.5, tokens };
        let mut status = StatusBar::new("status").left("A").left("B").right("R");
        let mut cache = LayoutCache::new();
        let measured = status.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 200.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 16.0 * 1.5 + 2.0 * 6.0 * 1.5);
        status.arrange(Rect::new(0.0, 0.0, 180.0, measured.h), &metrics, &mut cache);
        let first = status
            .item_rect(StatusBarSide::Left, 0)
            .expect("first left item");
        assert_eq!(first.w, 7.0 * 1.5 + 2.0 * 10.0 * 1.5);
        let separator = status.left_separators[0];
        assert_eq!(separator.w, 2.0 * 1.5);
        assert_eq!(
            separator.y,
            6.0 * 1.5,
            "分隔符上下内缩应使用 spacing.xs 令牌"
        );
    }

    #[test]
    fn scale_changes_height_and_item_widths() {
        let mut one = bar();
        let mut two = bar();
        let mut cache = LayoutCache::new();
        let one_size = one.measure(
            &Metrics(1.0),
            Constraints::loose(Size::new(640.0, 200.0)),
            &mut cache,
        );
        let two_size = two.measure(
            &Metrics(2.0),
            Constraints::loose(Size::new(640.0, 200.0)),
            &mut cache,
        );
        assert_eq!(one_size.h, 24.0);
        assert_eq!(two_size.h, 48.0);
        arrange(&mut one, 640.0, one_size.h, 1.0);
        arrange(&mut two, 640.0, two_size.h, 2.0);
        assert!(
            two.item_rect(StatusBarSide::Left, 0).expect("left").w
                > one.item_rect(StatusBarSide::Left, 0).expect("left").w
        );
    }

    #[test]
    fn semantics_report_status_groups_and_item_disabled_state() {
        let mut status = bar();
        arrange(&mut status, 320.0, 24.0, 1.0);
        assert_eq!(status.role().as_str(), "status");
        assert!(!status.focusable());
        let sem = status.semantics();
        assert_eq!(sem.label, "Workspace");
        assert_eq!(sem.live, LiveRegion::Polite);
        let groups = status.a11y_virtual_children();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].role.as_str(), "group");
        assert_eq!(groups[0].semantics.label, "Workspace left");
        assert_eq!(groups[1].semantics.label, "Workspace right");
        assert_eq!(groups[0].children[0].semantics.label, "Ready");
        assert!(groups[0].children[1].semantics.disabled);
        assert_eq!(groups[0].children[1].semantics.label, "main");
    }

    #[test]
    fn status_bar_ignores_keyboard_and_pointer_events() {
        let mut status = bar();
        arrange(&mut status, 320.0, 24.0, 1.0);
        let mut ctx = EventCtx::new(None, Size::new(320.0, 24.0));
        let events = [
            UiEvent::Key {
                key: y901_ui::Key::Enter,
                modifiers: Default::default(),
            },
            UiEvent::MouseDown {
                pos: Pos::new(4.0, 4.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::Action {
                name: "click".to_string(),
                args: y901_ui::Json::obj(),
            },
        ];
        for event in events {
            assert_eq!(status.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert!(ctx.focus_request.is_none());
    }

    #[test]
    fn whole_bar_disabled_marks_groups_and_items_disabled() {
        let mut status = bar().disabled(true);
        arrange(&mut status, 320.0, 24.0, 1.0);
        let groups = status.a11y_virtual_children();
        assert!(groups.iter().all(|group| group.semantics.disabled));
        assert!(groups
            .iter()
            .all(|group| group.children.iter().all(|item| item.semantics.disabled)));
    }

    #[test]
    fn runtime_item_updates_are_observable_and_idempotent() {
        let mut status = bar();
        assert!(status.set_item_text(StatusBarSide::Left, 0, "Running"));
        assert!(!status.set_item_text(StatusBarSide::Left, 0, "Running"));
        assert!(status.set_item_disabled(StatusBarSide::Right, 1, true));
        assert!(!status.set_item_disabled(StatusBarSide::Right, 1, true));
        assert_eq!(status.left_items()[0].text, "Running");
        assert!(status.right_items()[1].disabled);
    }

    #[test]
    fn runtime_updates_downcast_through_a_real_tree() {
        let mut tree = y901_ui::UiTree::new(Box::new(bar()));
        let status = tree
            .node_as_mut::<StatusBar>("status")
            .expect("status bar must be downcastable from a real tree");
        assert!(status.set_item_text(StatusBarSide::Left, 0, "Running"));
        assert!(status.set_item_disabled(StatusBarSide::Right, 0, true));

        let status = tree
            .node_as_mut::<StatusBar>("status")
            .expect("second lookup");
        assert_eq!(status.left_items()[0].text, "Running");
        assert!(status.right_items()[0].disabled);
    }

    #[test]
    fn text_update_requests_and_observes_real_tree_relayout() {
        let mut tree = y901_ui::UiTree::new(Box::new(bar()));
        let viewport = Size::new(320.0, 24.0);
        let metrics = Metrics(1.0);
        tree.layout(viewport, &metrics);

        let (before_first, before_second) = {
            let status = tree.node_as_mut::<StatusBar>("status").expect("status bar");
            (
                status
                    .item_rect(StatusBarSide::Left, 0)
                    .expect("first left item"),
                status
                    .item_rect(StatusBarSide::Left, 1)
                    .expect("second left item"),
            )
        };

        let changed = tree
            .node_as_mut::<StatusBar>("status")
            .expect("status bar")
            .set_item_text(StatusBarSide::Left, 0, "Ready now");
        assert!(changed);
        tree.mark_layout_dirty("status");
        tree.request_layout();
        tree.invalidate("status");
        assert!(tree.take_layout_request());

        tree.layout(viewport, &metrics);
        let status = tree.node_as_mut::<StatusBar>("status").expect("status bar");
        let after_first = status
            .item_rect(StatusBarSide::Left, 0)
            .expect("first left item");
        let after_second = status
            .item_rect(StatusBarSide::Left, 1)
            .expect("second left item");
        assert!(after_first.w > before_first.w);
        assert!(after_second.x > before_second.x);
    }

    #[test]
    fn virtual_children_report_the_real_parent_chain() {
        let status = bar();
        assert_eq!(
            status.a11y_virtual_parent("status#left-0").as_deref(),
            Some("status#left")
        );
        assert_eq!(
            status.a11y_virtual_parent("status#right-1").as_deref(),
            Some("status#right")
        );
        assert_eq!(
            status.a11y_virtual_parent("status#left").as_deref(),
            Some("status")
        );
        assert_eq!(status.a11y_virtual_parent("other#left-0"), None);
    }

    #[test]
    fn virtual_parent_skips_a_side_with_no_visible_items() {
        let mut status = StatusBar::new("status").left("left is wide").right("R");
        arrange(&mut status, 24.0, 24.0, 1.0);
        assert!(
            status.item_rect(StatusBarSide::Right, 0).is_some(),
            "前置条件：右侧仍应可见"
        );
        assert!(
            status.item_rect(StatusBarSide::Left, 0).is_none(),
            "前置条件：窄布局应完全隐藏左侧"
        );
        assert!(
            status
                .a11y_virtual_children()
                .iter()
                .all(|group| group.id != "status#left"),
            "未导出的侧组不能再出现在快照里"
        );
        assert_eq!(status.a11y_virtual_parent("status#left"), None);
        assert_eq!(status.a11y_virtual_parent("status#left-0"), None);
        assert_eq!(
            status.a11y_virtual_parent("status#right-0").as_deref(),
            Some("status#right")
        );
    }

    #[test]
    fn radius_only_style_keeps_rounded_background_consistent_with_border() {
        struct PaintRec {
            theme: y901_ui::Theme,
            round_fills: Vec<(Rect, Color, f32)>,
        }

        impl TextMetrics for PaintRec {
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

        impl RenderCtx for PaintRec {
            fn size(&self) -> Size {
                Size::new(320.0, 24.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
                self.round_fills.push((rect, color, radius));
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * 7.0
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}

            fn theme(&self) -> &y901_ui::Theme {
                &self.theme
            }
        }

        let style = crate::style::WidgetStyle::default().radius(6.0);
        let mut status = StatusBar::new("status").left("Ready").style(style);
        arrange(&mut status, 320.0, 24.0, 1.0);
        let mut recorder = PaintRec {
            theme: y901_ui::Theme::DARK,
            round_fills: Vec::new(),
        };
        status.render(&mut recorder);
        let panel = y901_ui::Theme::DARK.style(Role::PANEL, State::Normal).bg;
        assert!(recorder.round_fills.iter().any(|(rect, color, radius)| {
            *rect == status.rect && *color == panel && *radius == 6.0
        }));
    }

    #[test]
    fn typography_status_bar_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut status = StatusBar::new("styled.status")
            .left("Ready")
            .right("v1")
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = status.measure(
            &probe,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        let tokens = ThemeTokens::DEFAULT;
        let pad_x = tokens.spacing.sm;
        assert_eq!(size.w, 300.0);
        assert_eq!(
            size.h,
            STYLED_HEIGHT + 2.0 * tokens.spacing.xs,
            "状态栏高度必须来自 styled 行高"
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(status.ink_overflow(&probe), Some(6.0));

        status.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        status.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].text, "Ready");
        assert_eq!(calls[1].text, "v1");
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        let left_w = 5.0 * STYLED_ADVANCE + 2.0 * pad_x;
        let right_w = 2.0 * STYLED_ADVANCE + 2.0 * pad_x;
        assert_eq!(
            calls[0].origin,
            Pos::new(
                (left_w - 5.0 * STYLED_ADVANCE) * 0.5,
                (size.h - STYLED_HEIGHT) * 0.5
            )
        );
        assert_eq!(
            calls[1].origin,
            Pos::new(
                300.0 - right_w + (right_w - 2.0 * STYLED_ADVANCE) * 0.5,
                (size.h - STYLED_HEIGHT) * 0.5
            )
        );
    }

    #[test]
    fn render_only_metrics_changes_reflow_status_bar_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::FontGeneration;

        let tokens = ThemeTokens {
            spacing: SpacingTokens {
                xs: 6.0,
                sm: 10.0,
                ..SpacingTokens::DEFAULT
            },
            border: BorderTokens {
                width: 2.0,
                ..BorderTokens::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let mut status = StatusBar::new("reflow.status")
            .left("Ready")
            .left("Edit")
            .right("Ln 1")
            .typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        status.measure(
            &base,
            Constraints::loose(Size::new(400.0, 200.0)),
            &mut cache,
        );
        status.arrange(Rect::new(0.0, 0.0, 400.0, 48.0), &base, &mut cache);

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 48.0).with_tokens(tokens);
        status.render(&mut scaled);

        assert_eq!(status.layout_scale, 2.0);
        assert_eq!(status.layout_generation, Some(generation));
        assert_eq!(status.layout_tokens, tokens);
        assert_eq!(
            status.item_rect(StatusBarSide::Left, 0),
            Some(Rect::new(0.0, 0.0, 120.0, 48.0))
        );
        assert_eq!(
            status.item_rect(StatusBarSide::Left, 1),
            Some(Rect::new(136.0, 0.0, 104.0, 48.0))
        );
        assert_eq!(
            status.item_rect(StatusBarSide::Right, 0),
            Some(Rect::new(296.0, 0.0, 104.0, 48.0))
        );
        assert_eq!(
            status.left_separators,
            vec![Rect::new(126.0, 12.0, 4.0, 24.0)]
        );
        assert!(status.right_separators.is_empty());
        assert!(scaled.fills.contains(&Rect::new(126.0, 12.0, 4.0, 24.0)));
        assert!(scaled.clips_balanced());
        let origins: Vec<_> = scaled
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(
            origins,
            vec![
                ("Ready", Pos::new(20.0, 0.0)),
                ("Edit", Pos::new(156.0, 0.0)),
                ("Ln 1", Pos::new(316.0, 0.0)),
            ]
        );
        assert!(scaled.draws.iter().all(|call| call.typography.is_some()));

        let generation = FontGeneration::legacy(3);
        let mut reflowed = ReflowProbe::new(2.0, generation, 40.0)
            .with_tokens(tokens)
            .with_styled_char_width(12.0);
        status.render(&mut reflowed);

        assert_eq!(status.layout_generation, Some(generation));
        assert_eq!(status.layout_scale, 2.0);
        assert_eq!(
            status.item_rect(StatusBarSide::Left, 0),
            Some(Rect::new(0.0, 0.0, 100.0, 48.0))
        );
        assert_eq!(
            status.item_rect(StatusBarSide::Left, 1),
            Some(Rect::new(116.0, 0.0, 88.0, 48.0))
        );
        assert_eq!(
            status.item_rect(StatusBarSide::Right, 0),
            Some(Rect::new(312.0, 0.0, 88.0, 48.0))
        );
        assert_eq!(
            status.left_separators,
            vec![Rect::new(106.0, 12.0, 4.0, 24.0)]
        );
        assert!(reflowed.fills.contains(&Rect::new(106.0, 12.0, 4.0, 24.0)));
        let origins: Vec<_> = reflowed
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(
            origins,
            vec![
                ("Ready", Pos::new(20.0, 4.0)),
                ("Edit", Pos::new(136.0, 4.0)),
                ("Ln 1", Pos::new(332.0, 4.0)),
            ]
        );
    }

    #[test]
    fn legacy_status_bar_without_typography_never_uses_styled_hooks() {
        let mut status = StatusBar::new("legacy.status").left("Ready").right("v1");
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = status.measure(
            &probe,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        let tokens = ThemeTokens::DEFAULT;
        assert_eq!(size.h, 16.0 + 2.0 * tokens.spacing.xs);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(status.ink_overflow(&probe), None);

        status.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        status.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 2);
        assert!(probe.styled_calls.borrow().is_empty());
    }
}
