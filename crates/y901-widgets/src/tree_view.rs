//! TreeView：层级列表 + 虚拟化。
//!
//! ## 语义约定（先写清楚，避免"文档与实现不一致"）
//!
//! - **只渲染可见行**：`flatten()` 产出"展开且可见"的行 `(路径, 深度)`，渲染只走
//!   `visible_range()` 覆盖的那一段，1000 行也只画视口内的几行。
//! - **选中用路径**（`Vec<usize>`，从根开始的子索引），不是扁平索引——折叠父节点后
//!   扁平索引会整体错位，路径不会。
//! - **折叠父节点时**：若选中项在折叠子树里，选中**保留**（路径仍有效），但该行不可见；
//!   本版不自动跳到父节点，避免"我明明选中了却被改掉"的意外。
//! - **键盘**：Up/Down 在可见行间移动；Right 展开当前项或进入首个子项；Left 折叠当前项
//!   或回到父项。到头/到尾不循环（树里循环会让人失去方向感）。

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Constraints, EventCtx, EventPhase, EventResult, FontGeneration, Key, Modifiers, Pos, Rect,
    RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent,
    Widget,
};

/// 每层缩进。
/// 每层缩进的**基准值**（scale = 1.0）。
///
/// **运行时值在 `TreeView::indent` 字段里**（`measure()` 按 DPI 写入）。
/// 保留这个 `pub const` 是为了**不破坏公开 API**（应用层与测试已引用它）。
pub const INDENT: f32 = 16.0;
/// 行高。
/// 行高的**基准值**（scale = 1.0）。
///
/// **运行时值在 `TreeView::row_h` 字段里**（`measure()` 按 DPI 写入）。
/// 保留 `pub const` 为不破坏公开 API。
pub const ROW_H: f32 = 24.0;
/// 展开图标所占宽度。
const CHEVRON: f32 = 16.0;
/// 滚动条宽度（逻辑像素）。
const BAR_W: f32 = 6.0;

fn normalize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn token_metric(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// 树节点。
#[derive(Clone, Debug)]
pub struct TreeItem {
    /// 显示文本
    pub label: String,
    /// 子节点
    pub children: Vec<TreeItem>,
    /// 是否展开
    pub expanded: bool,
}

impl TreeItem {
    /// 叶子节点（无子项）。
    pub fn leaf(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            children: Vec::new(),
            expanded: false,
        }
    }

    /// 可展开节点（默认展开）。
    pub fn branch(label: impl Into<String>, children: Vec<TreeItem>) -> Self {
        Self {
            label: label.into(),
            children,
            expanded: true,
        }
    }
}

/// 层级列表控件。
pub struct TreeView {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    /// 禁用后拒绝交互并退出 Tab 顺序与可执行无障碍动作。
    disabled: bool,
    /// 是否持有键盘焦点（由 `UiEvent::Focus` 镜像）。
    focused: bool,
    /// 焦点环是否可见：键盘/程序化聚焦为 true，指针聚焦为 false。
    focus_visible: bool,
    roots: Vec<TreeItem>,
    /// 选中路径
    selected: Option<Vec<usize>>,
    /// 指针悬停路径（只影响绘制；折叠/删除后自动清除）。
    hovered: Option<Vec<usize>>,
    /// 用户输入改变选中路径时发出的命令（args = {"path": [usize...]}）。
    select_command: Option<y901_ui::Command>,
    /// 垂直滚动偏移（像素）
    scroll_offset: f32,
    /// **行高**（运行时值 = `ROW_H × scale`）。
    row_h: f32,
    /// **每层缩进**（运行时值 = `INDENT × scale`）。
    indent: f32,
    /// **展开箭头尺寸**（运行时值 = `CHEVRON × scale`）。
    chevron: f32,
    /// 归一化后的布局缩放。
    scale: f32,
    /// 最近一次布局使用的设计令牌，供 `&self` 查询读取。
    tokens: ThemeTokens,
    /// 最近一次布局消费的字体 generation；render-only 换字体时据此重建行几何。
    layout_generation: Option<FontGeneration>,
    /// 是否正在拖动滚动条滑块。
    bar_dragging: bool,
    /// 拖动开始时指针相对滑块顶部的距离。
    bar_grab: f32,
    rect: Rect,
    /// 扁平化结果：`(路径, 深度)`
    visible: Vec<(Vec<usize>, usize)>,
    /// 在 Flex 中的尺寸约束
    item: y901_ui::FlexItem,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl TreeView {
    /// 设置在 Flex 中的尺寸约束（链式）。
    pub fn flex_item(mut self, item: y901_ui::FlexItem) -> Self {
        self.item = item;
        self
    }
    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 语义里曾经写 `format!("tree {}", self.id)`，读屏器会把内部 id 念出来。
    /// 语义里曾经写 `format!("tree {}", self.id)`，读屏器会把内部 id 念出来。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 行标签文字走 styled 度量/绘制 hook；行高取 `ROW_H * scale` 与 styled 行高
    /// 加 4px 余量的较大值，文字颜色仍来自控件主题状态。与 `TextLabel::typography`
    /// 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置用户交互改变选中路径后的命令：`args = {"path": [usize...]}`。
    ///
    /// 鼠标点击、键盘导航与无障碍选择都会触发；同值不重复发。
    /// 程序侧 [`TreeView::select_path`] 与构造初始状态不会发命令。
    pub fn select_command(mut self, cmd: y901_ui::Command) -> Self {
        self.select_command = Some(cmd);
        self
    }

    /// 创建树视图。
    pub fn new(id: impl Into<String>, roots: Vec<TreeItem>) -> Self {
        let mut t = Self {
            id: id.into(),
            label: String::new(),
            disabled: false,
            focused: false,
            focus_visible: false,
            roots,
            selected: None,
            hovered: None,
            select_command: None,
            scroll_offset: 0.0,
            // 初始值 = `scale = 1.0` 下的几何；真实值在 `measure()` 里按 DPI 写入。
            row_h: ROW_H,
            indent: INDENT,
            chevron: CHEVRON,
            scale: 1.0,
            tokens: ThemeTokens::DEFAULT,
            layout_generation: None,
            bar_dragging: false,
            bar_grab: 0.0,
            rect: Rect::ZERO,
            visible: Vec::new(),
            item: y901_ui::FlexItem::default(),
            typography: None,
        };
        t.rebuild();
        t
    }

    /// 禁用树（构建器版）。
    ///
    /// 禁用后保留树结构、选中路径与滚动位置用于展示，但拒绝指针、键盘、滚轮
    /// 与无障碍动作，不再进入 Tab 顺序，并以主题 `disabled_opacity` 统一弱化绘制。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.apply_disabled(disabled);
        self
    }

    /// 运行时切换禁用状态；返回状态是否真的变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.apply_disabled(disabled);
        true
    }

    /// 当前是否被禁用。
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn apply_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.hovered = None;
            self.bar_dragging = false;
            self.bar_grab = 0.0;
        }
    }

    /// 可见行数。
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// 可见行的路径副本（测试与诊断用）。
    pub fn visible_rows(&self) -> Vec<(Vec<usize>, usize)> {
        self.visible.clone()
    }

    /// 当前选中路径。
    pub fn selected(&self) -> Option<&Vec<usize>> {
        self.selected.as_ref()
    }

    /// 解析合成树项 id（`<id>#i<visible-index>`）。
    fn virtual_index(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#i")?
            .parse()
            .ok()
    }

    /// 重新扁平化：只收集"所有祖先都展开"的节点。
    pub fn rebuild(&mut self) {
        self.visible.clear();
        fn walk(
            items: &[TreeItem],
            depth: usize,
            path: &mut Vec<usize>,
            out: &mut Vec<(Vec<usize>, usize)>,
        ) {
            for (i, item) in items.iter().enumerate() {
                path.push(i);
                out.push((path.clone(), depth));
                if item.expanded && !item.children.is_empty() {
                    walk(&item.children, depth + 1, path, out);
                }
                path.pop();
            }
        }
        let mut path = Vec::new();
        walk(&self.roots, 0, &mut path, &mut self.visible);
        let hovered_visible = self
            .hovered
            .as_ref()
            .is_some_and(|hovered| self.visible.iter().any(|(path, _)| path == hovered));
        if !hovered_visible {
            self.hovered = None;
        }
        // **折叠/删节点后必须把滚动偏移夹回来**：否则 `scroll_offset` 仍指向
        // 已经不存在的行，`visible_range()` 的 `first.min(len)..last` 变成空区间 ——
        // 整个控件只画出背景，而且 `row_at()` 对所有像素返回 None，点击全失效。
        self.clamp_scroll();
    }

    /// 把滚动偏移夹到 `[0, 内容高 - 视口高]`。
    ///
    /// 为什么单独抽出来：`rebuild()`（展开/折叠/增删）与 `arrange()`（窗口变高）
    /// 都会改变"内容高/视口高"，两处都必须夹，否则表现不一致。
    fn clamp_scroll(&mut self) {
        let max = self.max_offset();
        if !self.scroll_offset.is_finite() || self.scroll_offset < 0.0 {
            self.scroll_offset = 0.0;
        } else if self.scroll_offset > max {
            self.scroll_offset = max;
        }
    }

    fn content_height(&self) -> f32 {
        if self.row_h.is_finite() && self.row_h > 0.0 {
            self.visible.len() as f32 * self.row_h
        } else {
            0.0
        }
    }

    fn max_offset(&self) -> f32 {
        (self.content_height() - self.rect.h.max(0.0)).max(0.0)
    }

    /// 滚动条轨道；内容没有超出视口时不显示。
    fn scrollbar_rect(&self) -> Option<Rect> {
        let content = self.content_height();
        if content <= self.rect.h
            || self.rect.w <= 0.0
            || self.rect.h <= 0.0
            || !self.rect.w.is_finite()
        {
            return None;
        }
        let scale = normalize_scale(self.scale);
        let width = (BAR_W * scale).min(self.rect.w);
        (width > 0.0).then(|| Rect::new(self.rect.right() - width, self.rect.y, width, self.rect.h))
    }

    fn scrollbar_thumb(&self) -> Option<Rect> {
        let bar = self.scrollbar_rect()?;
        let content = self.content_height();
        if content <= 0.0 || bar.h <= 0.0 {
            return None;
        }
        let ratio = (bar.h / content).clamp(0.05, 1.0);
        let scale = normalize_scale(self.scale);
        let min_h = (token_metric(self.tokens.spacing.xl) * scale).min(bar.h);
        let h = (bar.h * ratio).clamp(min_h, bar.h);
        let travel = (bar.h - h).max(0.0);
        let max = self.max_offset();
        let start = if max > 0.0 {
            (self.scroll_offset / max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let inset = (2.0 * scale).min(bar.w * 0.5);
        Some(Rect::new(
            bar.x + inset,
            bar.y + travel * start,
            (bar.w - inset * 2.0).max(0.0),
            h,
        ))
    }

    fn scrollbar_offset_for_y(&self, y: f32, grab: f32) -> f32 {
        let Some(bar) = self.scrollbar_rect() else {
            return self.scroll_offset;
        };
        let Some(thumb) = self.scrollbar_thumb() else {
            return self.scroll_offset;
        };
        let travel = (bar.h - thumb.h).max(0.0);
        if travel <= 0.0 {
            return 0.0;
        }
        let top = (y - grab).clamp(bar.y, bar.y + travel);
        let ratio = (top - bar.y) / travel;
        ratio * self.max_offset()
    }

    fn set_scroll_offset(&mut self, offset: f32) -> bool {
        let next = if offset.is_finite() {
            offset.clamp(0.0, self.max_offset())
        } else {
            0.0
        };
        if (next - self.scroll_offset).abs() > 0.01 {
            self.scroll_offset = next;
            true
        } else {
            false
        }
    }

    fn apply_scale(&mut self, scale: f32, tokens: ThemeTokens) {
        let scale = normalize_scale(scale);
        self.scale = scale;
        self.tokens = tokens;
        self.row_h = ROW_H * scale;
        self.indent = token_metric(tokens.spacing.lg) * scale;
        self.chevron = token_metric(tokens.control.icon_size) * scale;
    }

    /// opt-in Typography 下行高至少容纳 styled 行高（外加 4px 上下余量）。
    fn apply_typography_row_height(&mut self, m: &dyn TextMetrics) {
        let Some(typography) = &self.typography else {
            return;
        };
        let line_h = m.line_height_styled(typography);
        let line_h = if line_h.is_finite() {
            line_h.max(0.0)
        } else {
            0.0
        };
        self.row_h = self.row_h.max(line_h + 4.0 * self.scale);
    }

    /// 让行高/缩进/箭头几何始终与当前度量身份一致。
    ///
    /// `measure` / `arrange` 之后可能只发生 DPI、主题令牌或字体 generation 变化，
    /// 而下一帧直接进入 `render`；若继续使用旧 `row_h` 与 `indent`，行矩形、
    /// 命中几何与文字会混用两套尺度。
    fn sync_layout_metrics(&mut self, metrics: &dyn TextMetrics) {
        let scale = normalize_scale(metrics.scale());
        let tokens = metrics.theme_tokens();
        let generation = metrics.font_generation();
        if self.scale != scale
            || self.tokens != tokens
            || self.layout_generation != Some(generation)
        {
            self.apply_scale(scale, tokens);
            self.apply_typography_row_height(metrics);
            self.layout_generation = Some(generation);
            self.clamp_scroll();
        }
    }

    /// 把**选中行**滚进视口。
    ///
    /// 为什么必须有：`↑/↓` 只改 `selected` 不动滚动偏移 —— 选中行一旦移出视口，
    /// 用户就**看不见自己选的是哪一行**（键盘操作完全失去反馈）。表格那边早就有
    /// 同名逻辑，树视图这边漏了。
    fn scroll_selected_into_view(&mut self) {
        let Some(i) = self.selected_index() else {
            return;
        };
        if self.row_h <= 0.0 {
            return;
        }
        let top = i as f32 * self.row_h;
        let bottom = top + self.row_h;
        let max = self.max_offset();
        if top < self.scroll_offset {
            self.scroll_offset = top.max(0.0);
        } else if bottom > self.scroll_offset + self.rect.h {
            self.scroll_offset = (bottom - self.rect.h).clamp(0.0, max);
        }
    }

    /// 视口内应绘制的行范围（虚拟化的核心）。
    pub fn visible_range(&self) -> std::ops::Range<usize> {
        if self.row_h <= 0.0 || self.visible.is_empty() || self.rect.h <= 0.0 {
            return 0..0;
        }
        let n = self.visible.len();
        let first = (self.scroll_offset / self.row_h)
            .floor()
            .max(0.0)
            .min(n as f32) as usize;
        let bottom = self.scroll_offset + self.rect.h;
        let last = (bottom / self.row_h).ceil().max(0.0).min(n as f32) as usize;
        first.min(last)..last
    }

    fn row_intersects_viewport(&self, i: usize) -> bool {
        let Some(row) = self.row_rect(i) else {
            return false;
        };
        row.w > 0.0 && row.h > 0.0 && row.bottom() > self.rect.y && row.y < self.rect.bottom()
    }

    /// 深度 `depth` 的行的文字起始 x（相对自身矩形）。
    ///
    /// 抽成公开函数的理由：缩进是外观契约，测试与使用方都需要能验证它，
    /// 而不应去重算 `depth * INDENT + CHEVRON` 这个公式。
    pub fn text_x(&self, depth: usize) -> f32 {
        // 读**实例字段**（已按 DPI 写入），不读常量。
        // 箭头与文字之间的逻辑间隙随 DPI 缩放。
        self.rect.x + depth as f32 * self.indent + self.chevron + 2.0 * self.scale
    }

    /// 第 `i` 行（扁平索引）的矩形。
    pub fn row_rect(&self, i: usize) -> Option<Rect> {
        if i >= self.visible.len() {
            return None;
        }
        Some(Rect::new(
            self.rect.x,
            self.rect.y + i as f32 * self.row_h - self.scroll_offset,
            self.rect.w.max(0.0),
            self.row_h,
        ))
    }

    /// 屏幕 y 坐标 → 扁平行索引（越界返回 None）。
    pub fn row_at(&self, pos: Pos) -> Option<usize> {
        if !self.rect.contains(pos) {
            return None;
        }
        let i = ((pos.y - self.rect.y + self.scroll_offset) / self.row_h).floor();
        if i < 0.0 {
            return None;
        }
        let i = i as usize;
        if i < self.visible.len() {
            Some(i)
        } else {
            None
        }
    }

    /// 按路径取节点。
    fn item_at(&self, path: &[usize]) -> Option<&TreeItem> {
        let mut items: &[TreeItem] = &self.roots;
        let mut node: &TreeItem = items.first()?;
        for (k, &i) in path.iter().enumerate() {
            node = items.get(i)?;
            if k + 1 < path.len() {
                items = &node.children;
            }
        }
        Some(node)
    }

    /// 按路径取节点的可变引用。
    fn item_at_mut(&mut self, path: &[usize]) -> Option<&mut TreeItem> {
        let mut items = &mut self.roots;
        let mut idx = 0usize;
        loop {
            let i = *path.get(idx)?;
            if idx + 1 == path.len() {
                return items.get_mut(i);
            }
            let item = items.get_mut(i)?;
            items = &mut item.children;
            idx += 1;
        }
    }

    /// 切换某路径的展开状态。
    pub fn toggle_expanded(&mut self, path: &[usize]) -> bool {
        let Some(item) = self.item_at_mut(path) else {
            return false;
        };
        if item.children.is_empty() {
            return false;
        }
        item.expanded = !item.expanded;
        self.rebuild();
        true
    }

    /// 程序侧选中某个路径（必须当前可见）。
    ///
    /// 返回 `true` = 路径命中并已设置（同值重选也返回 `true`）。本方法不经过
    /// 用户输入命令出口，因此不会发 [`TreeView::select_command`]；无效路径保持原选择。
    pub fn select_path(&mut self, path: &[usize]) -> bool {
        if !self.visible.iter().any(|(visible, _)| visible == path) {
            return false;
        }
        self.selected = Some(path.to_vec());
        true
    }

    /// 发送当前选中路径；没有配置命令时是空操作。
    fn emit_select_command(&self, ctx: &mut EventCtx) {
        let Some(cmd) = self.select_command.as_ref() else {
            return;
        };
        let Some(path) = self.selected.as_deref() else {
            return;
        };
        let path = y901_ui::json::Json::Arr(
            path.iter()
                .map(|index| y901_ui::json::Json::Num(*index as f64))
                .collect(),
        );
        let args = y901_ui::json::Json::obj().set("path", path);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    /// 选中项在扁平列表里的下标。
    fn selected_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.visible.iter().position(|(p, _)| p == sel)
    }

    fn handle_event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            if self.disabled {
                if self.focused || self.focus_visible {
                    self.focused = false;
                    self.focus_visible = false;
                    return EventResult::Redraw;
                }
                return EventResult::Ignored;
            }
            let visible = *focused && ctx.is_focus_visible();
            if self.focused == *focused && self.focus_visible == visible {
                return EventResult::Ignored;
            }
            self.focused = *focused;
            self.focus_visible = visible;
            return EventResult::Redraw;
        }
        if self.disabled {
            return EventResult::Ignored;
        }
        if ctx.phase == EventPhase::Capture {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseDown { pos, button, .. }
                if *button == y901_ui::MouseButton::Left
                    && self.scrollbar_rect().is_some_and(|bar| bar.contains(*pos)) =>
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
                ctx.set_pointer_capture(self.id.clone());
                let next = self.scrollbar_offset_for_y(pos.y, grab);
                if self.set_scroll_offset(next) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseDown { pos, button, .. } if *button == y901_ui::MouseButton::Left => {
                let Some(i) = self.row_at(*pos) else {
                    return EventResult::Ignored;
                };
                let (path, depth) = self.visible[i].clone();
                ctx.request_focus(self.id.clone());
                // 点展开图标区域（缩进之后、文字之前的 16px）→ 切换展开
                let x0 = self.rect.x + depth as f32 * self.indent;
                if pos.x >= x0 && pos.x < x0 + self.chevron && self.toggle_expanded(&path) {
                    return EventResult::Relayout;
                }
                self.selected = Some(path);
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } if self.bar_dragging => {
                let next = self.scrollbar_offset_for_y(pos.y, self.bar_grab);
                if self.set_scroll_offset(next) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseUp {
                button: y901_ui::MouseButton::Left,
                ..
            } if self.bar_dragging => {
                self.bar_dragging = false;
                self.bar_grab = 0.0;
                ctx.release_pointer_capture();
                EventResult::Redraw
            }
            UiEvent::MouseLeave if self.bar_dragging => EventResult::Handled,
            UiEvent::MouseMove { pos } => {
                let over_bar = self.scrollbar_rect().is_some_and(|bar| bar.contains(*pos));
                let next = if over_bar {
                    None
                } else {
                    self.row_at(*pos)
                        .and_then(|i| self.visible.get(i))
                        .map(|(path, _)| path.clone())
                };
                if self.hovered == next {
                    EventResult::Ignored
                } else {
                    self.hovered = next;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                if self.hovered.take().is_some() {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                match key {
                    Key::Down => {
                        let next = match self.selected_index() {
                            Some(i) if i + 1 < self.visible.len() => i + 1,
                            Some(_) => return EventResult::Ignored,
                            None if !self.visible.is_empty() => 0,
                            None => return EventResult::Ignored,
                        };
                        self.selected = Some(self.visible[next].0.clone());
                        self.scroll_selected_into_view();
                        EventResult::Redraw
                    }
                    Key::Up => {
                        let next = match self.selected_index() {
                            Some(i) if i > 0 => i - 1,
                            Some(_) => return EventResult::Ignored,
                            None if !self.visible.is_empty() => 0,
                            None => return EventResult::Ignored,
                        };
                        self.selected = Some(self.visible[next].0.clone());
                        self.scroll_selected_into_view();
                        EventResult::Redraw
                    }
                    Key::Right => {
                        let Some(i) = self.selected_index() else {
                            return EventResult::Ignored;
                        };
                        let (path, _) = self.visible[i].clone();
                        if let Some(item) = self.item_at(&path) {
                            if !item.children.is_empty() && !item.expanded {
                                self.toggle_expanded(&path);
                                return EventResult::Relayout;
                            }
                            if item.expanded && i + 1 < self.visible.len() {
                                // 进入首个子项
                                self.selected = Some(self.visible[i + 1].0.clone());
                                self.scroll_selected_into_view();
                                return EventResult::Redraw;
                            }
                        }
                        EventResult::Ignored
                    }
                    Key::Left => {
                        let Some(i) = self.selected_index() else {
                            return EventResult::Ignored;
                        };
                        let (path, _) = self.visible[i].clone();
                        if let Some(item) = self.item_at(&path) {
                            if item.expanded && !item.children.is_empty() {
                                self.toggle_expanded(&path);
                                return EventResult::Relayout;
                            }
                        }
                        if path.len() > 1 {
                            self.selected = Some(path[..path.len() - 1].to_vec());
                            self.scroll_selected_into_view();
                            return EventResult::Redraw;
                        }
                        EventResult::Ignored
                    }
                    // `Home` / `End`：跳到首/末行（并滚进视口）。
                    Key::Home | Key::End => {
                        if self.visible.is_empty() {
                            return EventResult::Ignored;
                        }
                        let idx = if *key == Key::Home {
                            0
                        } else {
                            self.visible.len() - 1
                        };
                        let path = self.visible[idx].0.clone();
                        if self.selected.as_deref() == Some(path.as_slice()) {
                            return EventResult::Handled;
                        }
                        self.selected = Some(path);
                        self.scroll_selected_into_view();
                        EventResult::Redraw
                    }
                    _ => EventResult::Ignored,
                }
            }
            UiEvent::Wheel { delta, .. } => {
                let step = *delta / 120.0 * self.row_h * 3.0;
                let next = self.scroll_offset - step;
                if self.set_scroll_offset(next) {
                    return EventResult::Redraw;
                }
                EventResult::Ignored
            }
            UiEvent::Action { name, args } if name == "select_index" => {
                let Some(index) = crate::action_arg_index(args, self.visible.len()) else {
                    return EventResult::Ignored;
                };
                // 虚拟树项与鼠标点击同路径：读屏器选择后焦点归树。
                ctx.request_focus(self.id.clone());
                let path = self.visible[index].0.clone();
                if self.selected.as_ref() == Some(&path) {
                    return EventResult::Handled;
                }
                self.selected = Some(path);
                self.scroll_selected_into_view();
                EventResult::Redraw
            }
            UiEvent::Action { name, args } if name == "set_expanded" => {
                let Some(index) = crate::action_arg_index(args, self.visible.len()) else {
                    return EventResult::Ignored;
                };
                let expanded = args
                    .get("expanded")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // 展开/折叠同样是用户激活；即使当前已是目标状态也要归焦。
                ctx.request_focus(self.id.clone());
                let path = self.visible[index].0.clone();
                let Some(item) = self.item_at(&path) else {
                    return EventResult::Ignored;
                };
                if item.children.is_empty() || item.expanded == expanded {
                    return EventResult::Handled;
                }
                if self.toggle_expanded(&path) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }
}

impl Widget for TreeView {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器按"树"播报（配色仍走 list 槽，见 `Theme::slot`）。
        Role::TREE
    }

    fn focusable(&self) -> bool {
        !self.disabled && !self.visible.is_empty()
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
        // **DPI 缩放写入**（这里是唯一写入点）。
        //
        // 为何用实例字段而不是给方法加 `scale` 参数：
        // `text_x` / `row_rect` / `row_at` / `visible_range` 是 **`pub` 且 `&self`**，
        // 调用方（应用层、测试）拿不到 `ctx`/`metrics`，
        // 加参数就是**破坏公开 API**。`row_h` 本来就是字段，把同类信息放在一起最一致。
        self.sync_layout_metrics(m);

        let h = (self.visible.len() as f32 * self.row_h).min(c.max.h);
        c.constrain(Size::new(c.max.w, h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.sync_layout_metrics(m);
        self.rect = rect;
        // 视口变高 → 可滚动距离变小：不夹的话滚到底后窗口拉高，内容会整体偏上留白。
        self.clamp_scroll();
    }

    fn flex(&self) -> y901_ui::FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn cursor_at(&self, pos: Pos) -> y901_ui::Cursor {
        if self.disabled {
            y901_ui::Cursor::Default
        } else if self.bar_dragging {
            y901_ui::Cursor::Grab
        } else if self.scrollbar_rect().is_some_and(|bar| bar.contains(pos))
            || self.row_at(pos).is_some()
        {
            y901_ui::Cursor::Pointer
        } else {
            y901_ui::Cursor::Default
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.bar_dragging = false;
        self.bar_grab = 0.0;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        let previous = self.selected.clone();
        let result = self.handle_event(ctx, event);
        if self.selected != previous {
            self.emit_select_command(ctx);
        }
        result
    }

    /// 树的**可见项**进无障碍树（扁平化后的行不是真实 widget）。
    ///
    /// 每项带 `level` 与 `expanded`，读屏器才知道层级与可展开性；
    /// 只导出可见范围，理由同表格。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        use y901_ui::{Role, Semantics};
        if self.visible.is_empty() || self.row_h <= 0.0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in self.visible_range() {
            if !self.row_intersects_viewport(i) {
                continue;
            }
            let Some((path, depth)) = self.visible.get(i) else {
                continue;
            };
            let Some(item) = self.item_at(path) else {
                continue;
            };
            let Some(r) = self.row_rect(i) else {
                continue;
            };
            let mut sem = Semantics::default()
                .exposed(true)
                .label(item.label.clone())
                .level(*depth as u32 + 1)
                .prop("level", depth.to_string())
                .disabled(self.disabled);
            if !self.disabled && !item.children.is_empty() {
                sem = sem
                    .prop("expandable", "true")
                    .expanded(item.expanded)
                    .action(if item.expanded { "collapse" } else { "expand" });
            }
            if !self.disabled {
                sem = sem.action("click");
            }
            if self.selected.as_deref() == Some(path.as_slice()) {
                // `state` 是框架的通用 JSON 状态；`selected` 才是 ARIA 的
                // `aria-selected` 来源。两者都保留：前者兼容既有 RPC 消费者，
                // 后者让读屏器知道当前树项已被选中。
                sem = sem.state("selected", true).selected(true);
            }
            out.push(y901_ui::NodeInfo {
                id: format!("{}#i{}", self.id, i),
                role: Role::TREE_ITEM,
                rect: r,
                focused: false,
                semantics: sem,
                active_descendant: None,
                children: Vec::new(),
            });
        }
        out
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        let index = self.virtual_index(target)?;
        self.row_intersects_viewport(index).then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if self.disabled {
            return None;
        }
        let index = self.virtual_index(target)?;
        if !self.row_intersects_viewport(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" => Some(UiEvent::Action {
                name: "select_index".to_string(),
                args: y901_ui::Json::obj().set("index", index as i32),
            }),
            UiEvent::Action { name, .. } if name == "expand" || name == "collapse" => {
                Some(UiEvent::Action {
                    name: "set_expanded".to_string(),
                    args: y901_ui::Json::obj()
                        .set("index", index as i32)
                        .set("expanded", name == "expand"),
                })
            }
            _ => None,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        // arrange 之后窗口可能只缩放/换字体而不重新分配 rect；先按当前度量重建
        // 行几何，再让裁剪、可见范围、命中与绘制共享同一组 row_h/indent/scale。
        {
            let metrics: &dyn TextMetrics = &*ctx;
            self.sync_layout_metrics(metrics);
        }
        if self.disabled {
            ctx.push_opacity(ctx.theme().tokens().disabled_alpha());
        }
        let normal = ctx.theme().style(
            Role::TREE,
            if self.disabled {
                State::Disabled
            } else {
                State::Normal
            },
        );
        let selected = ctx.theme().style(Role::TREE, State::Selected);
        let hovered = ctx.theme().style(Role::TREE, State::Hovered);
        let typography = self.typography.clone();
        let style = match typography.as_ref() {
            Some(typography) => crate::style::typography_text_style(typography, normal.fg),
            None => TextStyle::fg(normal.fg),
        };
        let line_h = match typography.as_ref() {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&style),
        };

        // 只画可见范围内的行（虚拟化）。
        ctx.push_clip(self.rect);
        for i in self.visible_range() {
            let Some(r) = self.row_rect(i) else {
                continue;
            };
            if !self.row_intersects_viewport(i) {
                continue;
            }
            let (path, depth) = self.visible[i].clone();
            let is_sel = self.selected.as_ref() == Some(&path);
            if is_sel {
                ctx.fill_rect(r, selected.bg);
            } else if !self.disabled && self.hovered.as_ref() == Some(&path) {
                ctx.fill_rect(r, hovered.bg);
            }

            let x0 = r.x + depth as f32 * self.indent;
            // 展开图标：用逐行短条拼一个三角形（没有旋转图元）。
            let expanded = self
                .item_at(&path)
                .map(|it| !it.children.is_empty() && it.expanded)
                .unwrap_or(false);
            let has_children = self
                .item_at(&path)
                .map(|it| !it.children.is_empty())
                .unwrap_or(false);
            if has_children {
                let cy = r.y + r.h * 0.5;
                let cx = x0 + self.chevron * 0.5;
                let color = normal.fg;
                let unit = normalize_scale(self.scale);
                let thickness = unit.max(1.0);
                for k in 0..5 {
                    let w = (6.0 - k as f32) * unit;
                    let y = if expanded {
                        cy - 3.0 * unit + k as f32 * unit
                    } else {
                        // 收起：向右的三角
                        continue;
                    };
                    ctx.fill_rect(Rect::new(cx - w * 0.5, y, w, thickness), color);
                }
                if !expanded {
                    for k in 0..5 {
                        let h = (6.0 - k as f32) * unit;
                        let x = cx - 3.0 * unit + k as f32 * unit;
                        ctx.fill_rect(Rect::new(x, cy - h * 0.5, thickness, h), color);
                    }
                }
            }

            let label = self
                .item_at(&path)
                .map(|it| it.label.clone())
                .unwrap_or_default();
            let tx = self.text_x(depth);
            let ty = r.y + (r.h - line_h) * 0.5;
            let direction = y901_ui::bidi_paragraph_direction(&label);
            match typography.as_ref() {
                Some(typography) => {
                    ctx.draw_text_directional_styled(
                        Pos::new(tx, ty),
                        &label,
                        &style,
                        typography,
                        direction,
                    );
                }
                None => {
                    ctx.draw_text_directional(Pos::new(tx, ty), &label, &style, direction);
                }
            }
        }
        if let (Some(bar), Some(thumb)) = (self.scrollbar_rect(), self.scrollbar_thumb()) {
            let (track, thumb_color) = {
                let theme = ctx.theme();
                let state = if self.disabled {
                    State::Disabled
                } else if self.bar_dragging {
                    State::Pressed
                } else {
                    State::Normal
                };
                (
                    theme.style(Role::SCROLLBAR, State::Disabled).bg,
                    theme.style(Role::SCROLLBAR, state).bg,
                )
            };
            ctx.fill_rect(bar, track);
            ctx.fill_rect(thumb, thumb_color);
        }
        ctx.pop_clip();
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, self.rect, 0.0);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(
                self.selected
                    .as_ref()
                    .map(|p| {
                        p.iter()
                            .map(|i| i.to_string())
                            .collect::<Vec<_>>()
                            .join(".")
                    })
                    .unwrap_or_default(),
            )
            .prop("visible_rows", self.visible.len().to_string())
            .disabled(self.disabled);
        // 活动后代 = 选中项（与 `a11y_virtual_children` 合成的树项 id 同构）。
        // 无选中时不要生成悬空引用。
        if let Some(i) = self
            .selected_index()
            .filter(|&index| self.row_intersects_viewport(index))
        {
            sem = sem.active_descendant(format!("{}#i{}", self.id, i));
        }
        sem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{FocusRing, ThemeTokens};
    use y901_ui::{Color, TextDirection, Theme, UiTree};

    const W: u32 = 240;
    const H: u32 = 200;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    /// 一棵 2 层树：root 展开，两个子项。
    fn two_level() -> Vec<TreeItem> {
        vec![TreeItem::branch(
            "父节点",
            vec![TreeItem::leaf("子项A"), TreeItem::leaf("子项B")],
        )]
    }

    fn many_rows(children: usize) -> TreeView {
        let rows = (0..children)
            .map(|index| TreeItem::leaf(format!("item-{index}")))
            .collect();
        TreeView::new("t", vec![TreeItem::branch("root", rows)])
    }

    struct RecordedFill {
        rect: Rect,
        color: Color,
        opacity: f32,
    }

    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        opacity: f32,
    }

    struct PaintRecorder {
        theme: Theme,
        fills: Vec<RecordedFill>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<(String, f32)>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
        clip_mismatch: bool,
    }

    impl PaintRecorder {
        fn new(theme: Theme) -> Self {
            Self {
                theme,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
                clip_mismatch: false,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.iter().copied().product()
        }
    }

    impl TextMetrics for PaintRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for PaintRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(RecordedFill {
                rect,
                color,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, _radius: f32) {
            self.fill_rect(rect, color);
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, _radius: f32) {
            self.stroke_rect(rect, color, width);
        }

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push((text.to_string(), self.current_opacity()));
            text.chars().count() as f32 * 8.0
        }

        fn draw_text_directional(
            &mut self,
            _origin: Pos,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.draw_text(Pos::new(0.0, 0.0), text, _style)
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
            if self.clip_depth < 0 {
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

    #[test]
    fn flatten_only_includes_expanded_branches() {
        let mut t = TreeView::new("t", two_level());
        assert_eq!(t.visible_len(), 3, "展开时应是 父 + 2 子");

        let collapsed = t.toggle_expanded(&[0]);
        assert!(collapsed);
        assert_eq!(t.visible_len(), 1, "折叠后只应剩父节点");
        let rows = t.visible_rows();
        assert_eq!(rows[0].1, 0, "父节点深度 0");
    }

    #[test]
    fn hover_tracks_rows_clears_on_leave_and_collapse() {
        use y901_ui::layout::LayoutCache;

        let mut t = TreeView::new("t", two_level());
        let mut cache = LayoutCache::new();
        let m = soft();
        t.measure(
            &m,
            Constraints::loose(Size::new(W as f32, H as f32)),
            &mut cache,
        );
        t.arrange(Rect::new(0.0, 0.0, W as f32, H as f32), &m, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(W as f32, H as f32));

        let parent = Pos::new(40.0, ROW_H * 0.5);
        let child = Pos::new(60.0, ROW_H * 1.5);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseMove { pos: parent }),
            EventResult::Redraw
        );
        assert_eq!(t.hovered.as_deref(), Some(&[0usize][..]));
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseMove { pos: parent }),
            EventResult::Ignored
        );
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseMove { pos: child }),
            EventResult::Redraw
        );
        assert_eq!(
            t.hovered.as_deref(),
            Some(&[0usize, 0usize][..]),
            "hover 必须按路径跟踪，而不是固定首行"
        );
        assert_eq!(t.event(&mut ctx, &UiEvent::MouseLeave), EventResult::Redraw);
        assert!(t.hovered.is_none());

        let _ = t.event(&mut ctx, &UiEvent::MouseMove { pos: child });
        assert_eq!(t.hovered.as_deref(), Some(&[0usize, 0usize][..]));
        assert!(t.toggle_expanded(&[0]));
        assert!(
            t.hovered.is_none(),
            "折叠后不可见行的 hover 必须清除，避免重建后悬停错误行"
        );
    }

    #[test]
    fn dpi_measure_scales_row_indent_and_chevron_together() {
        struct Scaled(f32);
        impl TextMetrics for Scaled {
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

        let mut t = TreeView::new("t", two_level());
        let mut cache = LayoutCache::new();
        let metrics = Scaled(2.0);
        let size = t.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 300.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(400.0, 3.0 * ROW_H * 2.0));
        t.arrange(Rect::new(10.0, 20.0, 400.0, 300.0), &metrics, &mut cache);
        assert_eq!(t.scale, 2.0);
        assert_eq!(t.row_h, ROW_H * 2.0);
        assert_eq!(t.indent, INDENT * 2.0);
        assert_eq!(t.chevron, CHEVRON * 2.0);
        assert_eq!(t.text_x(0), 10.0 + CHEVRON * 2.0 + 4.0);
        assert_eq!(t.text_x(1), 10.0 + INDENT * 2.0 + CHEVRON * 2.0 + 4.0);
        assert_eq!(t.text_x(1) - t.text_x(0), INDENT * 2.0);

        let row0 = t.row_rect(0).expect("row 0");
        let row1 = t.row_rect(1).expect("row 1");
        assert_eq!(row0, Rect::new(10.0, 20.0, 400.0, ROW_H * 2.0));
        assert_eq!(row1.y, 20.0 + ROW_H * 2.0);
        assert_eq!(t.row_at(Pos::new(100.0, row1.y + 1.0)), Some(1));
        assert_eq!(t.row_at(Pos::new(500.0, row1.y + 1.0)), None);
    }

    #[test]
    fn thousand_children_are_virtualized() {
        // 1000 个子项：展开后扁平 1001 行，但可见范围只覆盖视口
        let children: Vec<TreeItem> = (0..1000)
            .map(|i| TreeItem::leaf(format!("item {i}")))
            .collect();
        let mut t = TreeView::new("t", vec![TreeItem::branch("root", children)]);
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(t.visible_len(), 1001);

        let range = t.visible_range();
        let count = range.end - range.start;
        eprintln!("[tree] 1001 行中可见范围 = {range:?}（{count} 行）");
        assert!(
            count <= 6,
            "视口 100px / 行高 24px 应只覆盖约 5 行，实际 {count}"
        );
    }

    #[test]
    fn visible_range_follows_scroll() {
        let children: Vec<TreeItem> = (0..100).map(|i| TreeItem::leaf(format!("i{i}"))).collect();
        let mut t = TreeView::new("t", vec![TreeItem::branch("root", children)]);
        t.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        let r0 = t.visible_range();
        t.scroll_offset = ROW_H * 10.0;
        let r1 = t.visible_range();
        assert!(
            r1.start >= 10,
            "滚动 10 行后起始行应 >= 10，实际 {}",
            r1.start
        );
        assert!(r0.start < r1.start);
    }

    #[test]
    fn row_at_maps_y_to_index() {
        let mut t = TreeView::new("t", two_level());
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(t.row_at(Pos::new(10.0, 5.0)), Some(0));
        assert_eq!(t.row_at(Pos::new(10.0, ROW_H + 5.0)), Some(1));
        assert_eq!(t.row_at(Pos::new(500.0, 5.0)), None, "越界应 None");
    }

    #[test]
    fn programmatic_select_path_only_accepts_visible_paths() {
        let mut t = TreeView::new("t", two_level());
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(t.select_path(&[0, 1]), "子项应可选中");
        assert_eq!(t.selected(), Some(&vec![0, 1]));
        assert!(!t.select_path(&[9]), "不可见的路径不应被选中");
    }

    fn assert_path_command(ctx: &EventCtx, expected: &[usize]) {
        assert_eq!(ctx.commands.len(), 1, "一次用户事件最多发一条命令");
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.first() else {
            panic!("应发出应用级命令");
        };
        assert_eq!(name, "tree:selected");
        let Some(y901_ui::Json::Arr(items)) = args.get("path") else {
            panic!("命令参数 path 必须是数组");
        };
        let actual: Vec<usize> = items
            .iter()
            .map(|item| item.as_f64().expect("path 元素应为数值") as usize)
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn mouse_click_selects_and_emits_path_command() {
        let mut tree = TreeView::new("t", two_level())
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(100.0, 2.0 * ROW_H + 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert_path_command(&ctx, &[0, 1]);
    }

    #[test]
    fn keyboard_selection_change_emits_path_command_once() {
        let mut tree = TreeView::new("t", two_level())
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(tree.select_path(&[0, 0]));

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert_path_command(&ctx, &[0, 1]);
    }

    #[test]
    fn a11y_select_index_emits_path_command() {
        let mut tree = TreeView::new("t", two_level())
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "select_index".to_string(),
                    args: y901_ui::Json::obj().set("index", 2),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert_path_command(&ctx, &[0, 1]);
    }

    #[test]
    fn tree_actions_reject_non_integer_non_finite_and_out_of_range_indices() {
        let mut tree = TreeView::new("t", two_level());
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(tree.select_path(&[0, 0]));
        assert_eq!(tree.visible_len(), 3);

        let invalid = [
            y901_ui::Json::from(0.5_f64),
            y901_ui::Json::from(1.5_f64),
            y901_ui::Json::from(f64::NAN),
            y901_ui::Json::from(f64::INFINITY),
            y901_ui::Json::from(-1.0_f64),
            y901_ui::Json::from(3.0_f64),
            y901_ui::Json::from("0"),
        ];
        for value in invalid {
            let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                tree.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "select_index".to_string(),
                        args: y901_ui::Json::obj().set("index", value.clone()),
                    }
                ),
                EventResult::Ignored
            );
            assert!(ctx.focus_request.is_none(), "非法索引不得把焦点交给树");
            assert_eq!(tree.selected(), Some(&vec![0, 0]));

            let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                tree.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "set_expanded".to_string(),
                        args: y901_ui::Json::obj()
                            .set("index", value)
                            .set("expanded", false),
                    }
                ),
                EventResult::Ignored
            );
            assert!(ctx.focus_request.is_none());
            assert_eq!(tree.visible_len(), 3, "非法索引不得折叠树");
        }

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_expanded".to_string(),
                    args: y901_ui::Json::obj()
                        .set("index", 0_i32)
                        .set("expanded", false),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(tree.visible_len(), 1);
    }

    #[test]
    fn programmatic_select_path_is_silent_and_requires_a_visible_path() {
        let mut tree = UiTree::new(Box::new(
            TreeView::new("t", two_level())
                .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null)),
        ));
        assert!(tree.drain_commands().is_empty(), "构造初始状态不能发命令");

        {
            let node = tree.node_as_mut::<TreeView>("t").expect("能拿到 TreeView");
            assert!(node.select_path(&[0, 1]));
            assert_eq!(node.selected(), Some(&vec![0, 1]));

            assert!(!node.select_path(&[9]), "不存在的路径必须静默失败");
            assert_eq!(node.selected(), Some(&vec![0, 1]), "失败时保持原选择");
            assert!(node.select_path(&[0, 1]), "命中即可，同值重选也返回 true");
            assert!(node.toggle_expanded(&[0]));
            assert!(!node.select_path(&[0, 1]), "不可见的子路径不能被程序选中");
            assert_eq!(node.selected(), Some(&vec![0, 1]), "无效路径保持原选择");
            assert!(node.select_path(&[0]), "可见的父路径应可选中");
            assert_eq!(node.selected(), Some(&vec![0]));
        }
        assert!(tree.drain_commands().is_empty());
    }

    #[test]
    fn tree_without_select_command_keeps_event_behavior() {
        let mut tree = TreeView::new("t", two_level());
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(100.0, 2.0 * ROW_H + 5.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0, 1]));
        assert!(ctx.commands.is_empty());
    }

    #[test]
    fn selected_tree_item_reports_aria_selected_and_active_descendant() {
        let mut t = TreeView::new("t", two_level()).label("文件树");
        t.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(
            t.semantics().active_descendant.is_none(),
            "无选中时不应报悬空的活动树项"
        );

        assert!(t.select_path(&[0, 1]));
        let sem = t.semantics();
        assert_eq!(sem.label, "文件树");
        assert_eq!(
            sem.active_descendant.as_deref(),
            Some("t#i2"),
            "活动树项 id 必须与虚拟子节点一致"
        );
        let selected = t
            .a11y_virtual_children()
            .into_iter()
            .find(|node| node.semantics.selected == Some(true))
            .expect("应有一个选中的树项");
        assert_eq!(selected.semantics.label, "子项B");
        assert_eq!(selected.id, "t#i2");
    }

    #[test]
    fn aria_default_activation_selects_and_expands_exactly_once() {
        let roots = vec![TreeItem {
            label: "根".to_string(),
            children: vec![TreeItem::leaf("子项")],
            expanded: false,
        }];
        let mut tree = TreeView::new("t", roots);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);

        let click = tree
            .a11y_virtual_event(
                "t#i0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("treeitem click translation");
        let expand = tree
            .a11y_virtual_event(
                "t#i0",
                &UiEvent::Action {
                    name: "expand".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("treeitem expand translation");
        let click_name = match &click {
            UiEvent::Action { name, .. } => name.as_str(),
            _ => panic!("预期 click 动作，实际 {click:?}"),
        };
        let expand_name = match &expand {
            UiEvent::Action { name, .. } => name.as_str(),
            _ => panic!("预期 expand 动作，实际 {expand:?}"),
        };
        assert_eq!(
            (click_name, expand_name),
            ("select_index", "set_expanded"),
            "Web 默认激活先选择、再展开，不能把 click 当成第二次展开"
        );

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(tree.event(&mut ctx, &click), EventResult::Redraw);
        assert_eq!(tree.selected(), Some(&vec![0]));
        assert_eq!(tree.visible_len(), 1, "选择本身不能展开");

        assert_eq!(tree.event(&mut ctx, &expand), EventResult::Relayout);
        assert_eq!(tree.visible_len(), 2, "展开只发生一次");

        let collapse = tree
            .a11y_virtual_event(
                "t#i0",
                &UiEvent::Action {
                    name: "collapse".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("treeitem collapse translation");
        assert_eq!(
            match &collapse {
                UiEvent::Action { name, .. } => name.as_str(),
                _ => panic!("预期 collapse 动作，实际 {collapse:?}"),
            },
            "set_expanded"
        );
        assert_eq!(tree.event(&mut ctx, &collapse), EventResult::Relayout);
        assert_eq!(tree.visible_len(), 1, "下一次激活只折叠一次");
    }

    #[test]
    fn child_text_is_indented_one_level() {
        // 纯几何断言：子项的文字起始 x 必须比父项多 INDENT。
        //
        // 为什么不用像素：实测发现 **SoftBackend 在这个无头夹具下不产生字形像素**
        // （只有实心矩形的展开三角形有墨，文字区域全空；已在报告里记为发现，不在本轮调）。
        let mut t = TreeView::new("t", two_level());
        t.rect = Rect::new(0.0, 0.0, 200.0, 3.0 * ROW_H);
        let parent_x = t.text_x(0);
        let child_x = t.text_x(1);
        assert!(
            (child_x - parent_x - INDENT).abs() < 0.01,
            "子项文字应比父项多 {INDENT}px，实际 {child_x} - {parent_x} = {}",
            child_x - parent_x
        );
    }

    #[test]
    fn collapsing_hides_child_rows_in_pixels() {
        let mut s = soft();
        let mut tree = UiTree::new(Box::new(TreeView::new("t", two_level())));
        tree.layout(Size::new(W as f32, H as f32), &s);
        tree.invalidate_all();
        s.clear();
        tree.render(&mut s);
        let rows_expanded = ink_rows(&s);

        // 折叠根节点
        tree.node_as_mut::<TreeView>("t")
            .expect("能拿到 TreeView")
            .toggle_expanded(&[0]);
        tree.invalidate_all();
        s.clear();
        tree.render(&mut s);
        let rows_collapsed = ink_rows(&s);

        eprintln!("[tree] 展开时有墨迹的行数={rows_expanded}，折叠后={rows_collapsed}");
        assert!(
            rows_collapsed < rows_expanded,
            "折叠后行数应减少：{rows_expanded} -> {rows_collapsed}"
        );
    }

    /// 有墨迹（非背景）的行数。
    fn ink_rows(s: &SoftBackend) -> usize {
        let bg = s.pixel(W - 1, H - 1).expect("bg");
        let mut n = 0;
        for y in 0..H {
            let mut ink = false;
            for x in 0..W {
                if s.pixel(x, y).expect("px") != bg {
                    ink = true;
                    break;
                }
            }
            if ink {
                n += 1;
            }
        }
        n
    }

    #[test]
    fn disabled_tree_rejects_input_and_preserves_selection_scroll_and_reports_disabled() {
        let mut tree = many_rows(20)
            .label("文件树")
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        assert!(tree.select_path(&[0, 2]));
        tree.scroll_offset = ROW_H * 2.0;
        tree.clamp_scroll();
        let selected = tree.selected().cloned();
        let visible_len = tree.visible_len();
        let scroll = tree.scroll_offset;

        assert!(tree.set_disabled(true));
        assert!(!tree.set_disabled(true));
        assert!(tree.is_disabled());
        assert!(!tree.focusable());
        assert!(tree.semantics().disabled);
        assert_eq!(tree.semantics().label, "文件树");
        assert_eq!(tree.selected(), selected.as_ref());
        assert_eq!(tree.visible_len(), visible_len);
        assert_eq!(tree.scroll_offset, scroll);

        let row = tree
            .row_rect(tree.visible_range().start)
            .expect("visible row");
        let pos = Pos::new(row.x + 60.0, row.y + row.h * 0.5);
        assert_eq!(tree.cursor_at(pos), y901_ui::Cursor::Default);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -1.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(tree.selected(), selected.as_ref());
        assert_eq!(tree.scroll_offset, scroll);
        assert!(ctx.commands.is_empty());

        let nodes = tree.a11y_virtual_children();
        assert!(!nodes.is_empty());
        assert!(nodes.iter().all(|node| node.semantics.disabled));
        assert!(nodes.iter().all(|node| node.semantics.actions.is_empty()));
        let first_id = nodes[0].id.clone();
        assert!(tree
            .a11y_virtual_event(
                &first_id,
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                }
            )
            .is_none());

        assert!(tree.set_disabled(false));
        assert!(!tree.is_disabled());
        assert!(tree.focusable());
        assert_eq!(tree.cursor_at(pos), y901_ui::Cursor::Pointer);
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_ne!(tree.selected(), selected.as_ref());
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn disabled_tree_render_applies_opacity_and_suppresses_hover() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.disabled_opacity = 0.6;
        let theme = Theme::DARK.with_tokens(tokens);
        let mut tree = TreeView::new("t", two_level());
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert!(tree.select_path(&[0, 1]));
        assert!(tree.set_disabled(true));
        // Even a stale hover path must not paint while disabled.
        tree.hovered = Some(vec![0]);

        let mut recorder = PaintRecorder::new(theme);
        tree.render(&mut recorder);
        assert_eq!(recorder.opacity_pushes, vec![0.6]);
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert_eq!(recorder.clip_depth, 0);
        assert!(!recorder.clip_mismatch);
        assert!(!recorder.texts.is_empty());
        assert!(recorder
            .texts
            .iter()
            .all(|(_, opacity)| (*opacity - 0.6).abs() < 0.001));

        let selected_bg = theme.style(Role::TREE, State::Selected).bg;
        let hover_bg = theme.style(Role::TREE, State::Hovered).bg;
        assert_ne!(selected_bg, hover_bg);
        assert!(recorder
            .fills
            .iter()
            .any(|fill| fill.color == selected_bg && (fill.opacity - 0.6).abs() < 0.001));
        assert!(
            recorder.fills.iter().all(|fill| fill.color != hover_bg),
            "禁用态不得绘制悬停底色"
        );
    }

    #[test]
    fn tree_focus_ring_follows_focus_source_and_suppresses_pointer_focus() {
        let ring_color = Color::rgba(1.0, 0.25, 0.1, 1.0);
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.focus_ring = FocusRing {
            width: 4.0,
            offset: 3.0,
            color: ring_color,
        };
        let theme = Theme::DARK.with_tokens(tokens);
        let mut tree = TreeView::new("t", two_level());
        tree.rect = Rect::new(10.0, 20.0, 200.0, 100.0);

        let mut pointer_ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            tree.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(tree.focused);
        assert!(!tree.focus_visible);
        let mut pointer_recorder = PaintRecorder::new(theme);
        tree.render(&mut pointer_recorder);
        assert!(pointer_recorder.strokes.is_empty());

        let mut keyboard_ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            tree.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一控件仅焦点可见性变化时必须重绘"
        );
        assert!(tree.focused);
        assert!(tree.focus_visible);
        let mut keyboard_recorder = PaintRecorder::new(theme);
        tree.render(&mut keyboard_recorder);
        assert_eq!(keyboard_recorder.strokes.len(), 1);
        let stroke = &keyboard_recorder.strokes[0];
        assert_eq!(stroke.rect, Rect::new(13.0, 23.0, 194.0, 94.0));
        assert_eq!(stroke.color, ring_color);
        assert_eq!(stroke.width, 4.0);
        assert_eq!(stroke.opacity, 1.0);

        let mut blur_ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            tree.event(&mut blur_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!tree.focused);
        assert!(!tree.focus_visible);
        let mut blur_recorder = PaintRecorder::new(theme);
        tree.render(&mut blur_recorder);
        assert!(blur_recorder.strokes.is_empty());
    }

    #[test]
    fn non_finite_or_nonpositive_metric_scale_falls_back_to_one() {
        struct Scaled(f32);
        impl TextMetrics for Scaled {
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

        for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut tree = two_level_tree();
            let mut cache = LayoutCache::new();
            let metrics = Scaled(invalid);
            let size = tree.measure(
                &metrics,
                Constraints::loose(Size::new(400.0, 300.0)),
                &mut cache,
            );
            tree.arrange(Rect::from_size(size), &metrics, &mut cache);
            assert_eq!(tree.scale, 1.0, "非法 scale={invalid} 必须回退到 1.0");
            assert_eq!(tree.row_h, ROW_H);
            assert_eq!(tree.indent, INDENT);
            assert_eq!(tree.chevron, CHEVRON);
            assert_eq!(tree.text_x(1) - tree.text_x(0), INDENT);
            assert_eq!(tree.row_at(Pos::new(10.0, ROW_H + 1.0)), Some(1));
        }
    }

    #[test]
    fn tree_geometry_and_render_consume_theme_tokens() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.lg = 20.0;
        tokens.control.icon_size = 12.0;
        tokens.spacing.xl = 40.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = PaintRecorder::new(theme);
        let mut tree = many_rows(20);
        let mut cache = LayoutCache::new();
        let measured = tree.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 80.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(200.0, 80.0));
        tree.arrange(Rect::new(0.0, 0.0, 200.0, 80.0), &metrics, &mut cache);

        assert_eq!(tree.indent, tokens.spacing.lg);
        assert_eq!(tree.chevron, tokens.control.icon_size);
        assert_eq!(tree.text_x(1) - tree.text_x(0), tokens.spacing.lg);
        let thumb = tree.scrollbar_thumb().expect("overflowing tree thumb");
        assert_eq!(thumb.h, tokens.spacing.xl);

        let mut recorder = PaintRecorder::new(theme);
        tree.render(&mut recorder);
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| fill.rect == Rect::new(3.0, 9.0, 6.0, 1.0)),
            "chevron 图元必须按真实 scale 绘制，不能除以默认常量"
        );
    }

    fn two_level_tree() -> TreeView {
        TreeView::new("t", two_level())
    }

    #[test]
    fn right_and_middle_mouse_down_do_not_select_or_toggle_tree() {
        let mut tree = two_level_tree();
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        for button in [y901_ui::MouseButton::Right, y901_ui::MouseButton::Middle] {
            assert_eq!(
                tree.event(
                    &mut ctx,
                    &UiEvent::MouseDown {
                        pos: Pos::new(80.0, 2.0 * ROW_H + 4.0),
                        button,
                        modifiers: Modifiers::default(),
                    }
                ),
                EventResult::Ignored
            );
            assert!(tree.selected().is_none());
            assert_eq!(tree.visible_len(), 3);
            assert!(ctx.commands.is_empty());
        }
    }

    #[test]
    fn mouse_down_on_chevron_relayouts_once_without_select_command() {
        let mut tree = two_level_tree()
            .select_command(y901_ui::Command::app("tree:selected", y901_ui::Json::Null));
        tree.rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(4.0, ROW_H * 0.5),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(tree.visible_len(), 1);
        assert!(tree.selected().is_none());
        assert!(ctx.commands.is_empty());
        assert_eq!(ctx.focus_request.as_deref(), Some("t"));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(4.0, ROW_H * 0.5),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(tree.visible_len(), 3);
        assert!(tree.selected().is_none());
        assert!(ctx.commands.is_empty());

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(CHEVRON + 4.0, ROW_H * 0.5),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.selected(), Some(&vec![0]));
        assert_path_command(&ctx, &[0]);
    }

    #[test]
    fn ui_tree_mouse_leave_clears_tree_hover_and_redraws() {
        let mut soft = soft();
        let mut tree = UiTree::new(Box::new(TreeView::new("t", two_level())));
        tree.layout(Size::new(W as f32, H as f32), &soft);
        let (node_rect, pos) = {
            let node = tree.node_as_mut::<TreeView>("t").expect("tree view");
            let row = node.row_rect(0).expect("row 0");
            (node.rect(), Pos::new(row.x + 40.0, row.y + row.h * 0.5))
        };
        tree.render(&mut soft);
        assert!(tree.dirty().is_empty(), "首帧渲染后应清空脏区");

        let first = tree.dispatch(&UiEvent::MouseMove { pos });
        assert!(first.is_handled());
        assert_eq!(
            tree.node_as_mut::<TreeView>("t")
                .expect("tree view")
                .hovered
                .as_deref(),
            Some(&[0usize][..])
        );
        tree.render(&mut soft);
        assert!(tree.dirty().is_empty());

        // 指针移出命中区域时，UiTree 会沿 hover 路径向树派发 MouseLeave；
        // 树清除悬停并返回 Redraw，树级脏区必须重新覆盖原悬停控件。
        let exit = tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(W as f32 + 32.0, H as f32 + 32.0),
        });
        assert_eq!(exit, EventResult::Ignored);
        assert!(
            tree.dirty().intersects(node_rect),
            "MouseLeave 清除悬停后必须把树标脏以触发重绘"
        );
        assert!(tree
            .node_as_mut::<TreeView>("t")
            .expect("tree view")
            .hovered
            .is_none());
        tree.render(&mut soft);
        assert!(tree.dirty().is_empty());
        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(W as f32 + 32.0, H as f32 + 32.0),
            }),
            EventResult::Ignored
        );
        assert!(tree.dirty().is_empty(), "无悬停状态时重复移出不得重复标脏");
    }

    #[test]
    fn a11y_virtual_children_and_active_descendant_only_include_intersecting_rows() {
        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 3.0 * ROW_H);
        tree.scroll_offset = 2.0 * ROW_H;
        assert!(tree.select_path(&[0, 3]));
        assert_eq!(tree.visible_range(), 2..5);

        let children = tree.a11y_virtual_children();
        let ids: Vec<_> = children.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, vec!["t#i2", "t#i3", "t#i4"]);
        assert_eq!(tree.semantics().active_descendant.as_deref(), Some("t#i4"));
        assert_eq!(tree.a11y_virtual_parent("t#i4").as_deref(), Some("t"));
        assert!(tree.a11y_virtual_parent("t#i1").is_none());
        let action = tree
            .a11y_virtual_event(
                "t#i4",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("visible virtual item action");
        let UiEvent::Action { name, args } = action else {
            panic!("预期 select_index 动作");
        };
        assert_eq!(name, "select_index");
        assert_eq!(
            args.get("index").and_then(|value| value.as_f64()),
            Some(4.0)
        );

        tree.scroll_offset = 10.0 * ROW_H;
        assert_eq!(tree.visible_range(), 10..13);
        let children = tree.a11y_virtual_children();
        let ids: Vec<_> = children.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, vec!["t#i10", "t#i11", "t#i12"]);
        assert!(
            tree.semantics().active_descendant.is_none(),
            "选中行滚出视口后不得暴露悬空 active_descendant"
        );
        assert!(tree.a11y_virtual_parent("t#i4").is_none());
        assert!(tree
            .a11y_virtual_event(
                "t#i4",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .is_none());
        assert!(tree
            .a11y_virtual_event(
                "t#i10",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .is_some());
    }

    #[test]
    fn tree_scrollbar_renders_drags_with_capture_and_cancels_on_capture_loss() {
        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        tree.clamp_scroll();
        let bar = tree
            .scrollbar_rect()
            .expect("overflowing tree has scrollbar");
        assert_eq!(bar, Rect::new(194.0, 0.0, 6.0, 96.0));
        let thumb = tree.scrollbar_thumb().expect("scrollbar thumb");
        assert_eq!(thumb, Rect::new(196.0, 0.0, 2.0, 24.0));

        let mut ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        let bar_x = bar.x + bar.w * 0.5;
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(bar_x, bar.bottom() - 1.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(!tree.bar_dragging);
        assert!(ctx.pointer_capture.is_none());
        assert_eq!(tree.scroll_offset, 0.0);

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(bar_x, bar.bottom() - 1.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(tree.bar_dragging);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("t".to_string()))
        );
        assert!((tree.scroll_offset - tree.max_offset()).abs() < 0.01);
        let thumb_end = tree.scrollbar_thumb().expect("thumb at bottom");
        assert!((thumb_end.bottom() - bar.bottom()).abs() < 0.01);

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(bar_x, bar.y + bar.h * 0.5),
                }
            ),
            EventResult::Redraw
        );
        assert!((tree.scroll_offset - tree.max_offset() * 0.5).abs() < 0.01);
        assert_eq!(
            tree.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Handled,
            "拖拽捕获期间离开控件不能中断拖动"
        );
        assert!(tree.bar_dragging);

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(bar_x, 20.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!tree.bar_dragging);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(bar_x, bar.y + 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(tree.bar_dragging);
        tree.pointer_capture_lost();
        assert!(!tree.bar_dragging);
        assert_eq!(tree.bar_grab, 0.0);

        tree.scroll_offset = 0.0;
        let theme = Theme::DARK;
        let mut recorder = PaintRecorder::new(theme);
        tree.render(&mut recorder);
        let track_color = theme.style(Role::SCROLLBAR, State::Disabled).bg;
        let thumb_color = theme.style(Role::SCROLLBAR, State::Normal).bg;
        let track = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == bar)
            .expect("rendered scrollbar track");
        assert_eq!(track.color, track_color);
        let thumb_rect = tree.scrollbar_thumb().expect("thumb");
        let thumb_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == thumb_rect)
            .expect("rendered scrollbar thumb");
        assert_eq!(thumb_fill.color, thumb_color);
        assert_eq!(recorder.clip_depth, 0);
        assert!(!recorder.clip_mismatch);
    }

    #[test]
    fn tree_scrollbar_non_left_release_does_not_end_drag() {
        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        tree.clamp_scroll();
        let bar = tree
            .scrollbar_rect()
            .expect("overflowing tree has scrollbar");
        let bar_x = bar.x + bar.w * 0.5;

        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        assert_eq!(
            tree.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(bar_x, bar.bottom() - 1.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(tree.bar_dragging);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("t".to_string()))
        );

        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        assert_eq!(
            tree.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(bar_x, 20.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(tree.bar_dragging, "非左键抬起不得结束滚动条拖拽");
        assert!(right_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        assert_eq!(
            tree.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(bar_x, 20.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!tree.bar_dragging);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn tree_scrollbar_geometry_clamps_short_track_and_hover_does_not_bleed() {
        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 20.0);
        tree.apply_scale(2.0, ThemeTokens::DEFAULT);
        let bar = tree.scrollbar_rect().expect("short overflow track");
        assert_eq!(bar, Rect::new(188.0, 0.0, 12.0, 20.0));
        let thumb = tree.scrollbar_thumb().expect("clamped thumb");
        assert!(
            thumb.y >= bar.y - 0.01 && thumb.bottom() <= bar.bottom() + 0.01,
            "短轨道上的滑块不得越界：{thumb:?} / {bar:?}"
        );

        let mut tree = two_level_tree();
        tree.rect = Rect::new(0.0, 0.0, 200.0, 200.0);
        assert!(tree.scrollbar_rect().is_none(), "内容未溢出时不显示滚动条");
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(40.0, ROW_H * 0.5),
                }
            ),
            EventResult::Redraw
        );
        assert!(tree.hovered.is_some());

        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        let bar = tree.scrollbar_rect().expect("bar");
        let row_pos = Pos::new(40.0, ROW_H * 0.5);
        let bar_pos = Pos::new(bar.x + bar.w * 0.5, ROW_H * 0.5);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        assert_eq!(
            tree.event(&mut ctx, &UiEvent::MouseMove { pos: row_pos }),
            EventResult::Redraw
        );
        assert!(tree.hovered.is_some());
        assert_eq!(
            tree.event(&mut ctx, &UiEvent::MouseMove { pos: bar_pos }),
            EventResult::Redraw
        );
        assert!(
            tree.hovered.is_none(),
            "指针移到滚动条上时不得高亮其下方的行"
        );
        assert_eq!(tree.cursor_at(bar_pos), y901_ui::Cursor::Pointer);
        assert_eq!(
            tree.cursor_at(Pos::new(250.0, 4.0)),
            y901_ui::Cursor::Default
        );
    }

    #[test]
    fn wheel_scrolls_within_bounds_and_releases_at_edges() {
        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        let pos = Pos::new(20.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 96.0));
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -120.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            tree.scroll_offset,
            ROW_H * 3.0,
            "一格 120 单位滚轮应滚动 3 行"
        );
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: 120.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.scroll_offset, 0.0);
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: 120.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -1000.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.scroll_offset, tree.max_offset());
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -120.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
    }

    #[test]
    fn wheel_supports_fractional_deltas_without_overscrolling() {
        let mut tree = many_rows(20);
        tree.rect = Rect::new(0.0, 0.0, 200.0, 96.0);
        let pos = Pos::new(20.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 96.0));

        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -30.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.scroll_offset, 18.0);
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -40.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.scroll_offset, 42.0);
        assert_eq!(
            tree.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: 120.0,
                    pos,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tree.scroll_offset, 0.0);
    }

    #[test]
    fn typography_tree_view_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut tree = TreeView::new("styled.tree", two_level()).typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = tree.measure(
            &probe,
            Constraints::loose(Size::new(W as f32, H as f32)),
            &mut cache,
        );
        assert_eq!(
            tree.row_h, ROW_H,
            "styled 行高 20 + 4px 余量不超过既有 24px 行高"
        );
        assert_eq!(size.h, 3.0 * ROW_H);
        assert_eq!(tree.ink_overflow(&probe), Some(6.0));
        tree.arrange(Rect::new(0.0, 0.0, W as f32, size.h), &probe, &mut cache);

        let mut render_probe = StyledProbe::default();
        tree.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        let texts: Vec<&str> = calls.iter().map(|call| call.text.as_str()).collect();
        assert_eq!(texts, vec!["父节点", "子项A", "子项B"]);
        let expected_y = |row: usize| row as f32 * ROW_H + (ROW_H - STYLED_HEIGHT) * 0.5;
        let expected_x = [tree.text_x(0), tree.text_x(1), tree.text_x(1)];
        for (row, call) in calls.iter().enumerate() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
            assert!(
                (call.origin.x - expected_x[row]).abs() < 1e-4,
                "row {row} x"
            );
            assert!(
                (call.origin.y - expected_y(row)).abs() < 1e-4,
                "row {row} y"
            );
        }
    }

    #[test]
    fn render_only_metrics_changes_reflow_tree_rows_without_rearrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::theme::SpacingTokens;
        use y901_ui::FontGeneration;

        let tokens = ThemeTokens {
            spacing: SpacingTokens {
                lg: 24.0,
                ..SpacingTokens::DEFAULT
            },
            ..ThemeTokens::DEFAULT
        };
        let mut tree = TreeView::new("reflow.tree", two_level()).typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        let size = tree.measure(
            &base,
            Constraints::loose(Size::new(280.0, 180.0)),
            &mut cache,
        );
        assert_eq!(tree.row_h, ROW_H);
        assert_eq!(size.h, 3.0 * ROW_H);
        tree.arrange(Rect::new(10.0, 20.0, 280.0, 180.0), &base, &mut cache);

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 50.0).with_tokens(tokens);
        tree.render(&mut scaled);

        assert_eq!(tree.scale, 2.0);
        assert_eq!(tree.layout_generation, Some(generation));
        assert_eq!(tree.tokens, tokens);
        assert_eq!(tree.indent, 48.0);
        assert_eq!(tree.chevron, 32.0);
        assert_eq!(tree.row_h, 58.0);
        assert_eq!(tree.row_rect(1), Some(Rect::new(10.0, 78.0, 280.0, 58.0)));
        assert_eq!(tree.row_rect(2), Some(Rect::new(10.0, 136.0, 280.0, 58.0)));
        assert_eq!(tree.visible_range(), 0..3);
        assert!(scaled.clips_balanced());
        let texts: Vec<_> = scaled
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(
            texts,
            vec![
                ("父节点", Pos::new(46.0, 24.0)),
                ("子项A", Pos::new(94.0, 82.0)),
                ("子项B", Pos::new(94.0, 140.0)),
            ]
        );
        assert!(scaled.draws.iter().all(|call| call.typography.is_some()));

        let generation = FontGeneration::legacy(3);
        let mut taller = ReflowProbe::new(2.0, generation, 64.0).with_tokens(tokens);
        tree.render(&mut taller);

        assert_eq!(tree.layout_generation, Some(generation));
        assert_eq!(tree.scale, 2.0);
        assert_eq!(tree.row_h, 72.0);
        assert_eq!(tree.row_rect(1), Some(Rect::new(10.0, 92.0, 280.0, 72.0)));
        assert_eq!(tree.row_rect(2), Some(Rect::new(10.0, 164.0, 280.0, 72.0)));
        let texts: Vec<_> = taller
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(
            texts,
            vec![
                ("父节点", Pos::new(46.0, 24.0)),
                ("子项A", Pos::new(94.0, 96.0)),
                ("子项B", Pos::new(94.0, 168.0)),
            ]
        );
    }

    #[test]
    fn legacy_tree_view_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut tree = TreeView::new("legacy.tree", two_level());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = tree.measure(
            &probe,
            Constraints::loose(Size::new(W as f32, H as f32)),
            &mut cache,
        );
        assert_eq!(tree.row_h, ROW_H);
        assert_eq!(tree.ink_overflow(&probe), None);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        tree.arrange(Rect::new(0.0, 0.0, W as f32, size.h), &probe, &mut cache);
        let mut render_probe = StyledProbe::default();
        tree.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(render_probe.legacy_draws.get(), 3);
    }
}
