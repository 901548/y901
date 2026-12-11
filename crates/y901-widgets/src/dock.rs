//! DockLayout：IDE 风格的四区停靠容器（左 / 中 / 右 / 底）。
//!
//! 与 [`crate::SplitView`] 的差别：一个容器同时管理四块区域，适合编辑器、
//! 调试器和工具面板。侧栏/底栏使用像素尺寸，中心区域吃剩余空间；1px 分隔条
//! 可拖拽，焦点在容器上时也可用方向键调整，`F6` / `Shift+F6` 在多个分隔条
//! 之间切换。尺寸可通过 [`DockLayout::state`] / [`DockLayout::apply_state`]
//! 做应用级持久化，也可由外部动作或 [`DockLayout::reset_widths`] 重置。
//!
//! 底栏横跨整宽；这不是完整的可拖拽标签/浮层 Dock 管理器，只提供稳定的
//! 四区布局底座。

use y901_ui::{
    json::Json, Constraints, Cursor, Edges, EventCtx, EventResult, FlexItem, InputKind, Key,
    Modifiers, Pos, Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics, UiEvent, Widget,
};

const DIVIDER: f32 = 1.0;
const HIT_SLOP: f32 = 4.0;
const DEFAULT_LEFT_WIDTH: f32 = 240.0;
const DEFAULT_RIGHT_WIDTH: f32 = 280.0;
const DEFAULT_BOTTOM_HEIGHT: f32 = 160.0;
const DEFAULT_MIN_CENTER: f32 = 240.0;
const DEFAULT_MIN_PANEL: f32 = 80.0;
const KEY_STEP: f32 = 16.0;

const SLOT_LEFT: usize = 0;
const SLOT_CENTER: usize = 1;
const SLOT_RIGHT: usize = 2;
const SLOT_BOTTOM: usize = 3;
const SLOT_COUNT: usize = 4;

fn sanitize_size(px: f32) -> f32 {
    if px.is_finite() {
        px.max(0.0)
    } else {
        0.0
    }
}

/// 可调整尺寸的停靠区域。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DockSide {
    /// 左侧栏。
    Left,
    /// 右侧栏。
    Right,
    /// 底部横栏。
    Bottom,
}

impl DockSide {
    /// 稳定的语义名称（`"left"` / `"right"` / `"bottom"`）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }
}

/// [`DockLayout`] 的尺寸快照（逻辑像素）。
///
/// 只保存使用方请求的尺寸，不包含容器矩形；恢复时仍会按当前容器、中心区
/// 最小宽度和面板最小尺寸重新夹紧。应用可以把它映射到自己的配置/JSON，
/// 框架本身不强制序列化格式。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockState {
    left_width: f32,
    right_width: f32,
    bottom_height: f32,
}

impl Default for DockState {
    fn default() -> Self {
        Self {
            left_width: DEFAULT_LEFT_WIDTH,
            right_width: DEFAULT_RIGHT_WIDTH,
            bottom_height: DEFAULT_BOTTOM_HEIGHT,
        }
    }
}

impl DockState {
    /// 用三个区域的逻辑像素尺寸构造快照。
    pub const fn new(left_width: f32, right_width: f32, bottom_height: f32) -> Self {
        Self {
            left_width,
            right_width,
            bottom_height,
        }
    }

    /// 左栏请求宽度。
    pub const fn left_width(self) -> f32 {
        self.left_width
    }

    /// 右栏请求宽度。
    pub const fn right_width(self) -> f32 {
        self.right_width
    }

    /// 底栏请求高度。
    pub const fn bottom_height(self) -> f32 {
        self.bottom_height
    }

    /// 按区域读取请求尺寸。
    pub const fn width(self, side: DockSide) -> f32 {
        match side {
            DockSide::Left => self.left_width,
            DockSide::Right => self.right_width,
            DockSide::Bottom => self.bottom_height,
        }
    }

    /// 按区域写入请求尺寸；负值夹到 0，`NaN` / `Infinity` 会被拒绝。
    ///
    /// 返回 `true` 表示值已变化。
    pub fn set_width(&mut self, side: DockSide, width: f32) -> bool {
        if !width.is_finite() {
            return false;
        }
        let width = width.max(0.0);
        let slot = match side {
            DockSide::Left => &mut self.left_width,
            DockSide::Right => &mut self.right_width,
            DockSide::Bottom => &mut self.bottom_height,
        };
        if (*slot - width).abs() < 1e-6 {
            return false;
        }
        *slot = width;
        true
    }

    /// 三个请求尺寸 `(left, right, bottom)`。
    pub const fn widths(self) -> (f32, f32, f32) {
        (self.left_width, self.right_width, self.bottom_height)
    }

    fn is_finite(self) -> bool {
        self.left_width.is_finite()
            && self.right_width.is_finite()
            && self.bottom_height.is_finite()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DockRects {
    left: Option<Rect>,
    center: Rect,
    right: Option<Rect>,
    bottom: Option<Rect>,
    left_divider: Option<Rect>,
    right_divider: Option<Rect>,
    bottom_divider: Option<Rect>,
}

/// 四区停靠容器：左栏、中心、右栏与底部横栏。
///
/// 用法：
///
/// ```no_run
/// use y901_widgets::{DockLayout, TextLabel};
///
/// let dock = DockLayout::new("dock", Box::new(TextLabel::new("center", "center")))
///     .left(Box::new(TextLabel::new("explorer", "explorer")), 240.0)
///     .right(Box::new(TextLabel::new("inspector", "inspector")), 300.0)
///     .bottom(Box::new(TextLabel::new("output", "output")), 160.0);
/// # let _ = dock;
/// ```
pub struct DockLayout {
    id: String,
    label: String,
    kids: Vec<Box<dyn Widget>>,
    slots: [Option<usize>; SLOT_COUNT],
    left_width: f32,
    right_width: f32,
    bottom_height: f32,
    defaults: DockState,
    min_center: f32,
    min_panel: f32,
    rect: Rect,
    layout: DockRects,
    item: FlexItem,
    drag: Option<DockSide>,
    hover: Option<DockSide>,
    active: Option<DockSide>,
    focused: bool,
}

impl DockLayout {
    /// 创建只有中心区的 DockLayout。
    ///
    /// 默认侧栏/底栏尺寸：左 240、右 280、底 160；`min_center = 240`，
    /// `min_panel = 80`。只有实际挂载的面板才参与布局。
    pub fn new(id: impl Into<String>, center: Box<dyn Widget>) -> Self {
        let mut slots = [None; SLOT_COUNT];
        slots[SLOT_CENTER] = Some(0);
        Self {
            id: id.into(),
            label: String::new(),
            kids: vec![center],
            slots,
            left_width: DEFAULT_LEFT_WIDTH,
            right_width: DEFAULT_RIGHT_WIDTH,
            bottom_height: DEFAULT_BOTTOM_HEIGHT,
            defaults: DockState::default(),
            min_center: DEFAULT_MIN_CENTER,
            min_panel: DEFAULT_MIN_PANEL,
            rect: Rect::ZERO,
            layout: DockRects::default(),
            item: FlexItem::default(),
            drag: None,
            hover: None,
            active: None,
            focused: false,
        }
    }

    /// 添加/替换左侧面板；`width` 是逻辑像素，实际会受中心区最小宽度约束。
    pub fn left(mut self, widget: Box<dyn Widget>, width: f32) -> Self {
        self.insert_slot(SLOT_LEFT, widget);
        self.left_width = sanitize_size(width);
        self.defaults.left_width = self.left_width;
        self
    }

    /// 添加/替换右侧面板；`width` 是逻辑像素。
    pub fn right(mut self, widget: Box<dyn Widget>, width: f32) -> Self {
        self.insert_slot(SLOT_RIGHT, widget);
        self.right_width = sanitize_size(width);
        self.defaults.right_width = self.right_width;
        self
    }

    /// 添加/替换底部横栏；`height` 是逻辑像素，横跨整宽。
    pub fn bottom(mut self, widget: Box<dyn Widget>, height: f32) -> Self {
        self.insert_slot(SLOT_BOTTOM, widget);
        self.bottom_height = sanitize_size(height);
        self.defaults.bottom_height = self.bottom_height;
        self
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 运行时更新无障碍名称；返回 `true` 表示文字已变化。
    pub fn set_label(&mut self, text: impl Into<String>) -> bool {
        let text = text.into();
        if self.label == text {
            return false;
        }
        self.label = text;
        true
    }

    /// 中心区最小宽度（逻辑像素；负数夹到 0）。
    pub fn min_center(mut self, px: f32) -> Self {
        self.min_center = sanitize_size(px);
        self
    }

    /// 运行时更新中心区最小宽度；返回 `true` 表示值已变化。
    pub fn set_min_center(&mut self, px: f32) -> bool {
        let px = sanitize_size(px);
        if (self.min_center - px).abs() < 1e-6 {
            return false;
        }
        self.min_center = px;
        true
    }

    /// 侧栏/底栏拖拽时的最小尺寸（逻辑像素；负数夹到 0）。
    pub fn min_panel(mut self, px: f32) -> Self {
        self.min_panel = sanitize_size(px);
        self
    }

    /// 运行时更新面板最小尺寸；返回 `true` 表示值已变化。
    pub fn set_min_panel(&mut self, px: f32) -> bool {
        let px = sanitize_size(px);
        if (self.min_panel - px).abs() < 1e-6 {
            return false;
        }
        self.min_panel = px;
        true
    }

    /// 设置 flex 伸缩参数。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 是否挂载了左栏。
    pub fn has_left(&self) -> bool {
        self.slots[SLOT_LEFT].is_some()
    }

    /// 是否挂载了右栏。
    pub fn has_right(&self) -> bool {
        self.slots[SLOT_RIGHT].is_some()
    }

    /// 是否挂载了底栏。
    pub fn has_bottom(&self) -> bool {
        self.slots[SLOT_BOTTOM].is_some()
    }

    /// 当前请求的左/右/底尺寸 `(left, right, bottom)`。
    pub fn widths(&self) -> (f32, f32, f32) {
        (self.left_width, self.right_width, self.bottom_height)
    }

    /// 当前请求尺寸快照，可用于持久化布局。
    pub fn state(&self) -> DockState {
        DockState::new(self.left_width, self.right_width, self.bottom_height)
    }

    /// 恢复一份尺寸快照；非法（`NaN` / `Infinity`）快照会被整体拒绝。
    ///
    /// 返回 `true` 表示至少一个请求尺寸已变化。运行时调用方仍需主动请求
    /// 重新布局，规则与 [`Self::set_left_width`] 相同。
    pub fn apply_state(&mut self, state: DockState) -> bool {
        if !state.is_finite() {
            return false;
        }
        let mut changed = false;
        for side in [DockSide::Left, DockSide::Right, DockSide::Bottom] {
            changed |= self.set_width(side, state.width(side));
        }
        changed
    }

    /// 恢复到构建时通过 `left` / `right` / `bottom` 设置的默认尺寸。
    ///
    /// 未显式设置的一侧使用框架默认值（左 240、右 280、底 160）。
    pub fn reset_widths(&mut self) -> bool {
        self.apply_state(self.defaults)
    }

    /// 读取某一区域的请求尺寸。
    pub const fn width(&self, side: DockSide) -> f32 {
        match side {
            DockSide::Left => self.left_width,
            DockSide::Right => self.right_width,
            DockSide::Bottom => self.bottom_height,
        }
    }

    /// 设置某一区域的请求尺寸。
    ///
    /// 返回 `true` 表示值已变化；运行时调用方必须主动请求重新布局。
    pub fn set_width(&mut self, side: DockSide, width: f32) -> bool {
        if !width.is_finite() {
            return false;
        }
        let next = self.clamp_side(side, width);
        self.apply_width(side, next)
    }

    /// 某一区域的矩形；未挂载或尚未布局时返回 `None`。
    pub const fn side_rect(&self, side: DockSide) -> Option<Rect> {
        match side {
            DockSide::Left => self.layout.left,
            DockSide::Right => self.layout.right,
            DockSide::Bottom => self.layout.bottom,
        }
    }

    /// 左栏矩形；未挂载或尚未布局时返回 `None`。
    pub fn left_rect(&self) -> Option<Rect> {
        self.layout.left
    }

    /// 中心区矩形；尚未布局时为零矩形。
    pub fn center_rect(&self) -> Rect {
        self.layout.center
    }

    /// 右栏矩形；未挂载或尚未布局时返回 `None`。
    pub fn right_rect(&self) -> Option<Rect> {
        self.layout.right
    }

    /// 底栏矩形；未挂载或尚未布局时返回 `None`。
    pub fn bottom_rect(&self) -> Option<Rect> {
        self.layout.bottom
    }

    /// 设置左栏宽度。
    ///
    /// 返回 `true` 表示值已变化。运行时调用方必须在借用结束后请求重新布局
    /// （`mark_layout_dirty` / `request_layout` / `invalidate`），否则下一帧
    /// 仍使用旧矩形。
    pub fn set_left_width(&mut self, width: f32) -> bool {
        self.set_width(DockSide::Left, width)
    }

    /// 设置右栏宽度；运行时调用方同样需要主动请求重新布局。
    pub fn set_right_width(&mut self, width: f32) -> bool {
        self.set_width(DockSide::Right, width)
    }

    /// 设置底栏高度；运行时调用方同样需要主动请求重新布局。
    pub fn set_bottom_height(&mut self, height: f32) -> bool {
        self.set_width(DockSide::Bottom, height)
    }

    fn insert_slot(&mut self, slot: usize, widget: Box<dyn Widget>) {
        if let Some(index) = self.slots[slot] {
            self.kids[index] = widget;
            return;
        }
        let insert_at = self.slots[..slot]
            .iter()
            .filter(|entry| entry.is_some())
            .count();
        self.kids.insert(insert_at, widget);
        for index in self.slots.iter_mut().flatten() {
            if *index >= insert_at {
                *index += 1;
            }
        }
        self.slots[slot] = Some(insert_at);
    }

    fn side_present(&self, side: DockSide) -> bool {
        match side {
            DockSide::Left => self.has_left(),
            DockSide::Right => self.has_right(),
            DockSide::Bottom => self.has_bottom(),
        }
    }

    fn first_divider(&self) -> Option<DockSide> {
        if self.has_left() {
            Some(DockSide::Left)
        } else if self.has_right() {
            Some(DockSide::Right)
        } else if self.has_bottom() {
            Some(DockSide::Bottom)
        } else {
            None
        }
    }

    fn cycle_divider(&mut self, backwards: bool) -> bool {
        let sides: Vec<DockSide> = [DockSide::Left, DockSide::Right, DockSide::Bottom]
            .into_iter()
            .filter(|side| self.side_present(*side))
            .collect();
        if sides.len() < 2 {
            return false;
        }
        let current = self
            .active
            .and_then(|active| sides.iter().position(|side| *side == active))
            .unwrap_or(0);
        let next = if backwards {
            (current + sides.len() - 1) % sides.len()
        } else {
            (current + 1) % sides.len()
        };
        if self.active == Some(sides[next]) {
            return false;
        }
        self.active = Some(sides[next]);
        true
    }

    fn stored_width(&self, side: DockSide) -> f32 {
        match side {
            DockSide::Left => self.left_width,
            DockSide::Right => self.right_width,
            DockSide::Bottom => self.bottom_height,
        }
    }

    fn apply_width(&mut self, side: DockSide, width: f32) -> bool {
        if (self.stored_width(side) - width).abs() < 1e-6 {
            return false;
        }
        match side {
            DockSide::Left => self.left_width = width,
            DockSide::Right => self.right_width = width,
            DockSide::Bottom => self.bottom_height = width,
        }
        true
    }

    /// 当前面板的实际宽度；布局前回退到请求值。
    fn arranged_width(&self, slot: usize) -> f32 {
        match slot {
            SLOT_LEFT => self
                .layout
                .left
                .map(|rect| rect.w)
                .unwrap_or(self.left_width),
            SLOT_RIGHT => self
                .layout
                .right
                .map(|rect| rect.w)
                .unwrap_or(self.right_width),
            SLOT_BOTTOM => self
                .layout
                .bottom
                .map(|rect| rect.h)
                .unwrap_or(self.bottom_height),
            _ => 0.0,
        }
    }

    /// 某一侧允许的 `(min, max)`；拖动和键盘共用同一套夹紧。
    fn side_limit(&self, side: DockSide, rect: Rect) -> (f32, f32) {
        let (other, dividers) = match side {
            DockSide::Left => {
                let other = if self.has_right() {
                    self.arranged_width(SLOT_RIGHT)
                } else {
                    0.0
                };
                let mut dividers = 0.0;
                if self.has_left() {
                    dividers += DIVIDER;
                }
                if self.has_right() {
                    dividers += DIVIDER;
                }
                (other, dividers)
            }
            DockSide::Right => {
                let other = if self.has_left() {
                    self.arranged_width(SLOT_LEFT)
                } else {
                    0.0
                };
                let mut dividers = 0.0;
                if self.has_left() {
                    dividers += DIVIDER;
                }
                if self.has_right() {
                    dividers += DIVIDER;
                }
                (other, dividers)
            }
            DockSide::Bottom => (0.0, 0.0),
        };
        let max = match side {
            DockSide::Left | DockSide::Right => {
                (rect.w - other - dividers - self.min_center).max(0.0)
            }
            DockSide::Bottom => (rect.h - DIVIDER).max(0.0),
        };
        (self.min_panel.min(max), max)
    }

    fn clamp_side(&self, side: DockSide, value: f32) -> f32 {
        if self.rect.is_empty() {
            return value.max(0.0);
        }
        let (min, max) = self.side_limit(side, self.rect);
        value.clamp(min, max)
    }

    fn update_drag(&mut self, pos: Pos) {
        let Some(side) = self.drag else {
            return;
        };
        let rect = self.rect;
        if rect.is_empty() {
            return;
        }
        let (min, max) = self.side_limit(side, rect);
        let desired = match side {
            DockSide::Left => pos.x - rect.x,
            DockSide::Right => rect.right() - pos.x - DIVIDER,
            DockSide::Bottom => rect.bottom() - pos.y - DIVIDER,
        };
        let _ = self.apply_width(side, desired.clamp(min, max));
    }

    fn divider_at(&self, pos: Pos) -> Option<DockSide> {
        let near = |bar: Rect| {
            !bar.is_empty()
                && pos.x >= bar.x - HIT_SLOP
                && pos.x <= bar.right() + HIT_SLOP
                && pos.y >= bar.y - HIT_SLOP
                && pos.y <= bar.bottom() + HIT_SLOP
        };
        if self.layout.left_divider.is_some_and(near) {
            return Some(DockSide::Left);
        }
        if self.layout.right_divider.is_some_and(near) {
            return Some(DockSide::Right);
        }
        if self.layout.bottom_divider.is_some_and(near) {
            return Some(DockSide::Bottom);
        }
        None
    }

    fn cursor_for(side: Option<DockSide>) -> Cursor {
        match side {
            Some(DockSide::Left | DockSide::Right) => Cursor::ResizeHorizontal,
            Some(DockSide::Bottom) => Cursor::ResizeVertical,
            None => Cursor::Default,
        }
    }

    fn compute_layout(&self, rect: Rect) -> DockRects {
        let has_left = self.has_left();
        let has_right = self.has_right();
        let has_bottom = self.has_bottom();
        let width = rect.w.max(0.0);
        let height = rect.h.max(0.0);

        let mut left_w = if has_left {
            self.left_width.clamp(0.0, width)
        } else {
            0.0
        };
        let mut right_w = if has_right {
            self.right_width.clamp(0.0, width)
        } else {
            0.0
        };
        let mut dividers = 0.0;
        if has_left {
            dividers += DIVIDER;
        }
        if has_right {
            dividers += DIVIDER;
        }

        let mut available_center = (width - left_w - right_w - dividers).max(0.0);
        if available_center < self.min_center {
            let mut deficit = self.min_center - available_center;
            let take = deficit.min(right_w);
            right_w -= take;
            deficit -= take;
            let take = deficit.min(left_w);
            left_w -= take;
            available_center = (width - left_w - right_w - dividers).max(0.0);
        }

        let mut bottom_h = if has_bottom {
            self.bottom_height.clamp(0.0, (height - DIVIDER).max(0.0))
        } else {
            0.0
        };
        let top_h = if has_bottom {
            (height - bottom_h - DIVIDER).max(0.0)
        } else {
            height
        };
        if has_bottom {
            bottom_h = (height - top_h - DIVIDER).max(0.0);
        }

        let mut x = rect.x;
        let left = has_left.then(|| {
            let out = Rect::new(x, rect.y, left_w, top_h);
            x += left_w;
            out
        });
        let left_divider = has_left.then(|| {
            let out = Rect::new(x, rect.y, DIVIDER, top_h);
            x += DIVIDER;
            out
        });
        let center = Rect::new(x, rect.y, available_center, top_h);
        x += available_center;
        let right_divider = has_right.then(|| {
            let out = Rect::new(x, rect.y, DIVIDER, top_h);
            x += DIVIDER;
            out
        });
        let right = has_right.then(|| Rect::new(x, rect.y, right_w, top_h));
        let bottom_divider = has_bottom.then(|| Rect::new(rect.x, rect.y + top_h, rect.w, DIVIDER));
        let bottom =
            has_bottom.then(|| Rect::new(rect.x, rect.y + top_h + DIVIDER, rect.w, bottom_h));

        DockRects {
            left,
            center,
            right,
            bottom,
            left_divider,
            right_divider,
            bottom_divider,
        }
    }
}

impl Widget for DockLayout {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::GROUP
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn focusable(&self) -> bool {
        self.first_divider().is_some()
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.kids
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        // 四区是结构性槽位；外部增删会让 slots 索引指向错误节点。
        None
    }

    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.kids)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        for kid in self.kids.iter_mut() {
            let _ = cache.measure(kid.as_mut(), metrics, constraints);
        }
        constraints.constrain(constraints.max)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.layout = self.compute_layout(rect);

        let left = self.layout.left;
        let center = self.layout.center;
        let right = self.layout.right;
        let bottom = self.layout.bottom;

        if let (Some(index), Some(area)) = (self.slots[SLOT_LEFT], left) {
            self.kids[index].arrange(area, metrics, cache);
        }
        if let (Some(index), Some(area)) = (self.slots[SLOT_RIGHT], right) {
            self.kids[index].arrange(area, metrics, cache);
        }
        if let (Some(index), Some(area)) = (self.slots[SLOT_BOTTOM], bottom) {
            self.kids[index].arrange(area, metrics, cache);
        }
        if let Some(index) = self.slots[SLOT_CENTER] {
            self.kids[index].arrange(center, metrics, cache);
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn cursor(&self) -> Cursor {
        Self::cursor_for(self.drag.or(self.hover))
    }

    fn cursor_at(&self, pos: Pos) -> Cursor {
        Self::cursor_for(self.drag.or_else(|| self.divider_at(pos)))
    }

    fn pointer_capture_lost(&mut self) {
        self.drag = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Focus(focused) => {
                let changed = self.focused != *focused;
                self.focused = *focused;
                if self.focused && self.active.is_none_or(|side| !self.side_present(side)) {
                    self.active = self.first_divider();
                }
                if changed {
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
                let Some(side) = self.divider_at(*pos) else {
                    return EventResult::Ignored;
                };
                ctx.set_pointer_capture(self.id.clone());
                self.drag = Some(side);
                self.active = Some(side);
                self.update_drag(*pos);
                ctx.request_relayout();
                EventResult::Relayout
            }
            UiEvent::MouseMove { pos } => {
                if self.drag.is_some() {
                    self.update_drag(*pos);
                    EventResult::Relayout
                } else {
                    let next = self.divider_at(*pos);
                    if next != self.hover {
                        self.hover = next;
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
            }
            UiEvent::MouseLeave => {
                if self.hover.is_some() {
                    self.hover = None;
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp { .. } if self.drag.is_some() => {
                self.drag = None;
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers }
                if self.focused =>
            {
                if *key == Key::Function(6) && !modifiers.ctrl && !modifiers.alt {
                    return if self.cycle_divider(modifiers.shift) {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    };
                }
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                let Some(side) = self.active.or_else(|| self.first_divider()) else {
                    return EventResult::Ignored;
                };
                let (min, max) = self.side_limit(side, self.rect);
                let current = self.stored_width(side);
                let target = match (side, key) {
                    (DockSide::Left, Key::Left) => Some(current - KEY_STEP),
                    (DockSide::Left, Key::Right) => Some(current + KEY_STEP),
                    (DockSide::Right, Key::Left) => Some(current + KEY_STEP),
                    (DockSide::Right, Key::Right) => Some(current - KEY_STEP),
                    (DockSide::Bottom, Key::Up) => Some(current + KEY_STEP),
                    (DockSide::Bottom, Key::Down) => Some(current - KEY_STEP),
                    (_, Key::Home) => Some(min),
                    (_, Key::End) => Some(max),
                    _ => None,
                };
                let Some(target) = target else {
                    return EventResult::Ignored;
                };
                if self.apply_width(side, target.clamp(min, max)) {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args }
                if matches!(
                    name.as_str(),
                    "set_left_width" | "set_right_width" | "set_bottom_height"
                ) =>
            {
                let side = match name.as_str() {
                    "set_left_width" => DockSide::Left,
                    "set_right_width" => DockSide::Right,
                    _ => DockSide::Bottom,
                };
                let Some(width) = args.get("value").and_then(Json::as_f64) else {
                    return EventResult::Ignored;
                };
                if !width.is_finite() {
                    return EventResult::Ignored;
                }
                let changed = self.set_width(side, width as f32);
                let active_changed = self.active != Some(side);
                self.active = Some(side);
                if changed {
                    EventResult::Relayout
                } else if active_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, .. } if name == "reset_widths" => {
                if self.reset_widths() {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let bars = [
            (DockSide::Left, self.layout.left_divider),
            (DockSide::Right, self.layout.right_divider),
            (DockSide::Bottom, self.layout.bottom_divider),
        ];
        for (side, bar) in bars {
            let Some(bar) = bar else {
                continue;
            };
            if bar.is_empty() {
                continue;
            }
            let state = if self.drag == Some(side) {
                State::Pressed
            } else if self.hover == Some(side) {
                State::Hovered
            } else if self.focused && self.active == Some(side) {
                State::Focused
            } else {
                State::Normal
            };
            let color = ctx.theme().style(Role("split_view"), state).bg;
            ctx.fill_rect(bar, color);
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .state("left_present", self.has_left())
            .state("right_present", self.has_right())
            .state("bottom_present", self.has_bottom())
            .state("left_width", self.left_width)
            .state("right_width", self.right_width)
            .state("bottom_height", self.bottom_height)
            .state("min_center", self.min_center)
            .state("min_panel", self.min_panel)
            .state("dragging", self.drag.is_some())
            .action_spec_named("set_left_width", InputKind::Number, "value")
            .action_spec_named("set_right_width", InputKind::Number, "value")
            .action_spec_named("set_bottom_height", InputKind::Number, "value")
            .action("reset_widths");
        if let Some(side) = self.active {
            sem = sem.state("active_side", side.label());
        }
        sem
    }

    fn padding(&self) -> Edges {
        Edges::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{MouseButton, TextStyle};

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

    struct Probe {
        id: &'static str,
        rect: Rc<Cell<Rect>>,
    }

    impl Probe {
        fn new(id: &'static str) -> (Self, Rc<Cell<Rect>>) {
            let rect = Rc::new(Cell::new(Rect::ZERO));
            (
                Self {
                    id,
                    rect: Rc::clone(&rect),
                },
                rect,
            )
        }
    }

    impl Widget for Probe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::ZERO)
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect.set(rect);
        }

        fn rect(&self) -> Rect {
            self.rect.get()
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn arrange_dock(dock: &mut DockLayout, width: f32, height: f32) {
        let metrics = Metrics;
        let mut cache = LayoutCache::new();
        let size = dock.measure(
            &metrics,
            Constraints::loose(Size::new(width, height)),
            &mut cache,
        );
        dock.arrange(Rect::from_size(size), &metrics, &mut cache);
    }

    #[test]
    fn arranges_left_center_right_and_bottom() {
        let (left, _left_rect) = Probe::new("left");
        let (center, _center_rect) = Probe::new("center");
        let (right, _right_rect) = Probe::new("right");
        let (bottom, _bottom_rect) = Probe::new("bottom");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 120.0);

        arrange_dock(&mut dock, 1000.0, 600.0);

        assert_eq!(dock.left_rect(), Some(Rect::new(0.0, 0.0, 200.0, 479.0)));
        assert_eq!(dock.center_rect(), Rect::new(201.0, 0.0, 558.0, 479.0));
        assert_eq!(dock.right_rect(), Some(Rect::new(760.0, 0.0, 240.0, 479.0)));
        assert_eq!(
            dock.bottom_rect(),
            Some(Rect::new(0.0, 480.0, 1000.0, 120.0))
        );
    }

    #[test]
    fn min_center_shrinks_side_panels() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 240.0)
            .right(Box::new(right), 240.0)
            .min_center(200.0);

        arrange_dock(&mut dock, 500.0, 400.0);

        assert_eq!(dock.center_rect().w, 200.0);
        assert_eq!(dock.right_rect().expect("right").w, 58.0);
    }

    #[test]
    fn drag_left_divider_updates_width() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        arrange_dock(&mut dock, 1000.0, 600.0);

        let mut ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        let down = UiEvent::MouseDown {
            pos: Pos::new(200.5, 100.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &down), EventResult::Relayout));
        dock.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(300.0, 100.0),
            },
        );
        dock.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(300.0, 100.0),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );

        arrange_dock(&mut dock, 1000.0, 600.0);
        assert_eq!(dock.left_rect().expect("left").w, 300.0);
    }

    #[test]
    fn keyboard_adjusts_active_divider() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);

        let mut ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        dock.event(&mut ctx, &UiEvent::Focus(true));
        let key = UiEvent::Key {
            key: Key::Right,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &key), EventResult::Relayout));
        assert_eq!(dock.widths().0, 216.0);
    }

    #[test]
    fn state_round_trips_and_reset_uses_builder_defaults() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let (bottom, _) = Probe::new("bottom");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 100.0);
        arrange_dock(&mut dock, 1000.0, 600.0);

        let saved = dock.state();
        assert_eq!(saved.widths(), (200.0, 240.0, 100.0));
        assert!(dock.set_width(DockSide::Left, 320.0));
        assert!(dock.set_width(DockSide::Right, 300.0));
        assert!(dock.set_width(DockSide::Bottom, 140.0));
        assert!(dock.apply_state(saved));
        assert_eq!(dock.widths(), (200.0, 240.0, 100.0));

        assert!(dock.set_width(DockSide::Left, 360.0));
        assert!(dock.reset_widths());
        assert_eq!(dock.widths(), (200.0, 240.0, 100.0));
        assert!(!dock.reset_widths());
    }

    #[test]
    fn state_rejects_non_finite_values() {
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center));
        let before = dock.state();

        let mut state = DockState::new(f32::NAN, 240.0, 120.0);
        assert!(!state.set_width(DockSide::Left, f32::INFINITY));
        assert!(state.set_width(DockSide::Left, -10.0));
        assert_eq!(state.left_width(), 0.0);
        assert!(!dock.apply_state(DockState::new(f32::NAN, 240.0, 120.0)));
        assert_eq!(dock.state(), before);
        assert!(!dock.set_width(DockSide::Right, f32::INFINITY));
    }

    #[test]
    fn actions_set_widths_and_reset() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        arrange_dock(&mut dock, 1000.0, 600.0);

        let semantics = dock.semantics();
        let actions: Vec<_> = semantics.actions.iter().map(|a| a.name.as_str()).collect();
        assert!(actions.contains(&"set_left_width"));
        assert!(actions.contains(&"set_right_width"));
        assert!(actions.contains(&"set_bottom_height"));
        assert!(actions.contains(&"reset_widths"));

        let mut ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        let set = UiEvent::Action {
            name: "set_right_width".to_string(),
            args: Json::obj().set("value", 320.0),
        };
        assert!(matches!(dock.event(&mut ctx, &set), EventResult::Relayout));
        assert_eq!(dock.width(DockSide::Right), 320.0);
        assert_eq!(dock.active, Some(DockSide::Right));

        let invalid = UiEvent::Action {
            name: "set_left_width".to_string(),
            args: Json::obj().set("value", f64::NAN),
        };
        assert!(matches!(
            dock.event(&mut ctx, &invalid),
            EventResult::Ignored
        ));
        assert_eq!(dock.width(DockSide::Left), 200.0);

        let reset = UiEvent::Action {
            name: "reset_widths".to_string(),
            args: Json::Null,
        };
        assert!(matches!(
            dock.event(&mut ctx, &reset),
            EventResult::Relayout
        ));
        assert_eq!(dock.widths(), (200.0, 240.0, 160.0));
    }

    #[test]
    fn f6_cycles_between_present_dividers() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        arrange_dock(&mut dock, 1000.0, 600.0);

        let mut ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        dock.event(&mut ctx, &UiEvent::Focus(true));
        assert_eq!(dock.active, Some(DockSide::Left));

        let next = UiEvent::Key {
            key: Key::Function(6),
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &next), EventResult::Redraw));
        assert_eq!(dock.active, Some(DockSide::Right));

        let previous = UiEvent::Key {
            key: Key::Function(6),
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        };
        assert!(matches!(
            dock.event(&mut ctx, &previous),
            EventResult::Redraw
        ));
        assert_eq!(dock.active, Some(DockSide::Left));
    }
}
