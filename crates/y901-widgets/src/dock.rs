//! DockLayout：IDE 风格的四区停靠容器（左 / 中 / 右 / 底）。
//!
//! 与 [`crate::SplitView`] 的差别：一个容器同时管理四块区域，适合编辑器、
//! 调试器和工具面板。侧栏/底栏使用逻辑像素尺寸（布局时按 DPI 换算为物理
//! 像素），中心区域吃剩余空间；1px 逻辑像素分隔条可拖拽，焦点在容器上时
//! 也可用方向键调整，`F6` / `Shift+F6` 在多个分隔条之间切换。尺寸可通过
//! [`DockLayout::state`] / [`DockLayout::apply_state`] 做应用级持久化，也可
//! 由外部动作或 [`DockLayout::reset_widths`] 重置。
//!
//! 底栏横跨整宽；这不是完整的可拖拽标签/浮层 Dock 管理器，只提供稳定的
//! 四区布局底座。
//!
//! 面板可在运行期用 [`DockLayout::hide_side`] / [`DockLayout::show_side`]
//! 或 [`DockLayout::set_side_visible`] 显隐；隐藏的面板仍由 DockLayout 持有，
//! 请求尺寸不变，但会离开 `children()`，因此不再参与布局、绘制、命中、焦点
//! 遍历和语义树。显示时按固定树序重新插入。显隐改变后调用方仍需请求重新布局。

use y901_ui::{
    json::Json, Axis, Constraints, Cursor, Edges, EventCtx, EventResult, FlexItem, InputKind, Key,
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

fn release_textures_recursive(node: &mut dyn Widget, out: &mut Vec<y901_ui::image::TextureId>) {
    if let Some(children) = node.children_mut() {
        for child in children.iter_mut() {
            release_textures_recursive(child.as_mut(), out);
        }
    }
    node.release_textures(out);
}

fn unmount_owned(mut node: Box<dyn Widget>) {
    if let Some(children) = node.children_mut() {
        for child in std::mem::take(children) {
            unmount_owned(child);
        }
    }
    node.on_unmount();
}

fn sanitize_size(px: f32) -> f32 {
    if px.is_finite() {
        px.max(0.0)
    } else {
        0.0
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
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

    /// 读屏器念出的中文名称。
    const fn a11y_label(self) -> &'static str {
        match self {
            Self::Left => "左侧分隔条",
            Self::Right => "右侧分隔条",
            Self::Bottom => "底部分隔条",
        }
    }

    /// 分隔条自身沿哪个方向延伸（左右栏是竖条，底栏是横条）。
    const fn orientation(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Vertical,
            Self::Bottom => Axis::Horizontal,
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        match label {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "bottom" => Some(Self::Bottom),
            _ => None,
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
/// use y901_widgets::prelude::{DockLayout, DockSide, TextLabel};
///
/// let mut dock = DockLayout::new("dock", Box::new(TextLabel::new("center", "center")))
///     .left(Box::new(TextLabel::new("explorer", "explorer")), 240.0)
///     .right(Box::new(TextLabel::new("inspector", "inspector")), 300.0)
///     .bottom(Box::new(TextLabel::new("output", "output")), 160.0);
/// assert!(dock.hide_side(DockSide::Left));
/// assert!(!dock.has_left() && dock.has_hidden_side(DockSide::Left));
/// assert!(dock.show_side(DockSide::Left));
/// # let _ = dock;
/// ```
pub struct DockLayout {
    id: String,
    label: String,
    kids: Vec<Box<dyn Widget>>,
    slots: [Option<usize>; SLOT_COUNT],
    hidden: [Option<Box<dyn Widget>>; SLOT_COUNT],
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
    focus_visible: bool,
    /// 整个 Dock 的分隔条是否禁用。
    disabled: bool,
    /// 最近一次布局的有效 DPI 缩放；布局、命中热区与绘制共用同一口径。
    scale: f32,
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
            hidden: [None, None, None, None],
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
            focus_visible: false,
            disabled: false,
            scale: 1.0,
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

    /// 禁用所有分隔条。
    ///
    /// 禁用后：不进入 Tab 顺序、不响应指针拖拽/键盘调整/无障碍动作，
    /// 语义 `disabled=true`，虚拟 splitter 子节点也不再暴露。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        if disabled {
            self.drag = None;
            self.hover = None;
            self.active = None;
            self.focused = false;
            self.focus_visible = false;
        }
        self
    }

    /// 运行时切换禁用状态；返回 `true` 表示状态发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        if disabled {
            self.drag = None;
            self.hover = None;
            self.active = None;
            self.focused = false;
            self.focus_visible = false;
        }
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

    /// 左栏当前是否可见。
    pub fn has_left(&self) -> bool {
        self.slots[SLOT_LEFT].is_some()
    }

    /// 右栏当前是否可见。
    pub fn has_right(&self) -> bool {
        self.slots[SLOT_RIGHT].is_some()
    }

    /// 底栏当前是否可见。
    pub fn has_bottom(&self) -> bool {
        self.slots[SLOT_BOTTOM].is_some()
    }

    /// 某一侧当前是否可见。
    pub fn is_side_visible(&self, side: DockSide) -> bool {
        self.slots[Self::side_slot(side)].is_some()
    }

    /// 某一侧是否有被隐藏、但对象仍由 DockLayout 持有的面板。
    ///
    /// 隐藏不会调用子控件的 `on_unmount`，也不会释放它的资源；它只是离开
    /// `children()`，因此不再参与测量、布局、绘制、命中、焦点遍历和语义树。
    pub fn has_hidden_side(&self, side: DockSide) -> bool {
        self.hidden[Self::side_slot(side)].is_some()
    }

    /// 显示被 [`Self::hide_side`] 隐藏的面板；已经可见或没有隐藏面板时返回
    /// `false`。
    ///
    /// 恢复位置按固定树序（左、中、右、底）重新插入，面板保留隐藏前的对象与
    /// 请求尺寸。返回 `true` 后，调用方仍须主动请求重新布局。
    pub fn show_side(&mut self, side: DockSide) -> bool {
        let slot = Self::side_slot(side);
        if self.slots[slot].is_some() {
            return false;
        }
        let Some(widget) = self.hidden[slot].take() else {
            return false;
        };
        self.attach_slot(slot, widget);
        if self.focused && self.active.is_none_or(|active| !self.side_present(active)) {
            self.active = self.first_divider();
        }
        true
    }

    /// 隐藏某一侧；已经隐藏、该侧没有面板，或正在拖拽该侧分隔条时返回
    /// `false`。
    ///
    /// 面板对象继续由 DockLayout 持有，可用 [`Self::show_side`] 原样恢复。
    /// 隐藏活动分隔条会立即把活动项切到下一个仍可见的分隔条。
    pub fn hide_side(&mut self, side: DockSide) -> bool {
        if !self.is_side_visible(side) || self.drag == Some(side) {
            return false;
        }
        let slot = Self::side_slot(side);
        let Some(widget) = self.detach_slot(slot) else {
            return false;
        };
        self.hidden[slot] = Some(widget);
        if self.hover == Some(side) {
            self.hover = None;
        }
        if self.active == Some(side) {
            self.active = self.first_divider();
        }
        true
    }

    /// 设置某一侧是否可见。
    ///
    /// 返回 `true` 表示活动子树已经变化；调用方必须请求重新布局。拖拽中的
    /// 隐藏请求会被拒绝，避免指针捕获指向一个已经离开树的分隔条。
    pub fn set_side_visible(&mut self, side: DockSide, visible: bool) -> bool {
        if visible {
            self.show_side(side)
        } else {
            self.hide_side(side)
        }
    }

    /// 当前请求的左/右/底逻辑像素尺寸 `(left, right, bottom)`。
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

    /// 读取某一区域的请求逻辑像素尺寸。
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
        if let Some(hidden) = self.hidden[slot].as_mut() {
            *hidden = widget;
            return;
        }
        self.attach_slot(slot, widget);
    }

    /// 把面板插入活动子节点列表，并按固定树序修正所有槽位下标。
    fn attach_slot(&mut self, slot: usize, widget: Box<dyn Widget>) {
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

    /// 把面板移出活动子节点列表，返回对象供调用方保存。
    fn detach_slot(&mut self, slot: usize) -> Option<Box<dyn Widget>> {
        let index = self.slots[slot]?;
        let widget = self.kids.remove(index);
        for other in self.slots.iter_mut().flatten() {
            if *other > index {
                *other -= 1;
            }
        }
        self.slots[slot] = None;
        Some(widget)
    }

    const fn side_slot(side: DockSide) -> usize {
        match side {
            DockSide::Left => SLOT_LEFT,
            DockSide::Right => SLOT_RIGHT,
            DockSide::Bottom => SLOT_BOTTOM,
        }
    }

    fn side_present(&self, side: DockSide) -> bool {
        self.slots[Self::side_slot(side)].is_some()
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

    fn divider_rect(&self, side: DockSide) -> Option<Rect> {
        match side {
            DockSide::Left => self.layout.left_divider,
            DockSide::Right => self.layout.right_divider,
            DockSide::Bottom => self.layout.bottom_divider,
        }
    }

    fn splitter_is_exported(&self, side: DockSide) -> bool {
        !self.disabled
            && self.is_side_visible(side)
            && self.divider_rect(side).is_some_and(|rect| !rect.is_empty())
    }

    fn splitter_id(&self, side: DockSide) -> String {
        format!("{}#split-{}", self.id, side.label())
    }

    /// 把虚拟分隔条的步进/设值翻译成既有的绝对宽度动作；夹紧仍由 Dock
    /// 的真实事件处理器完成，不在这里直接改宽度。
    fn width_action(side: DockSide, value: f32) -> UiEvent {
        let name = match side {
            DockSide::Left => "set_left_width",
            DockSide::Right => "set_right_width",
            DockSide::Bottom => "set_bottom_height",
        };
        UiEvent::Action {
            name: name.to_string(),
            args: Json::obj().set("value", value as f64),
        }
    }

    /// 为当前可见且已经布局的分隔条导出一个无障碍虚拟节点。
    fn splitter_node(&self, side: DockSide) -> Option<y901_ui::NodeInfo> {
        if !self.is_side_visible(side) {
            return None;
        }
        let bar = self.divider_rect(side).filter(|rect| !rect.is_empty())?;
        let (min, max) = self.side_limit(side, self.rect);
        let width = self.arranged_width(Self::side_slot(side));
        Some(y901_ui::NodeInfo {
            id: self.splitter_id(side),
            rect: bar,
            role: Role::SPLITTER,
            focused: false,
            children: Vec::new(),
            active_descendant: None,
            semantics: Semantics::default()
                .exposed(true)
                .label(side.a11y_label())
                .value(format!("{width}"))
                .value_range(min as f64, max as f64)
                .value_step(KEY_STEP as f64)
                .orientation(side.orientation())
                .state("side", side.label())
                .state("width", width)
                .action("click")
                .action_spec_named("step", InputKind::Number, "delta")
                .action_spec_named("set_value", InputKind::Number, "value"),
        })
    }

    fn virtual_splitter_side(&self, target: &str) -> Option<DockSide> {
        let label = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#split-")?;
        DockSide::from_label(label)
    }

    /// 当前面板的实际宽度；布局前回退到请求值。
    fn arranged_width(&self, slot: usize) -> f32 {
        let scale = self.scale;
        match slot {
            SLOT_LEFT => self
                .layout
                .left
                .map(|rect| rect.w / scale)
                .unwrap_or(self.left_width),
            SLOT_RIGHT => self
                .layout
                .right
                .map(|rect| rect.w / scale)
                .unwrap_or(self.right_width),
            SLOT_BOTTOM => self
                .layout
                .bottom
                .map(|rect| rect.h / scale)
                .unwrap_or(self.bottom_height),
            _ => 0.0,
        }
    }

    /// 某一侧允许的逻辑像素 `(min, max)`；拖动、键盘与无障碍动作共用同一套夹紧。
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
        let scale = self.scale;
        let max = match side {
            DockSide::Left | DockSide::Right => {
                (rect.w.max(0.0) / scale - other - dividers - self.min_center).max(0.0)
            }
            DockSide::Bottom => (rect.h.max(0.0) / scale - DIVIDER).max(0.0),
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
        let scale = self.scale;
        let divider = DIVIDER * scale;
        let desired = match side {
            DockSide::Left => (pos.x - rect.x) / scale,
            DockSide::Right => (rect.right() - pos.x - divider) / scale,
            DockSide::Bottom => (rect.bottom() - pos.y - divider) / scale,
        };
        let _ = self.apply_width(side, desired.clamp(min, max));
    }

    fn divider_at(&self, pos: Pos) -> Option<DockSide> {
        let slop = HIT_SLOP * self.scale;
        let near = |bar: Rect| {
            !bar.is_empty()
                && pos.x >= bar.x - slop
                && pos.x <= bar.right() + slop
                && pos.y >= bar.y - slop
                && pos.y <= bar.bottom() + slop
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
        let scale = self.scale;
        let divider = DIVIDER * scale;
        let width = rect.w.max(0.0);
        let height = rect.h.max(0.0);

        let mut left_w = if has_left {
            (self.left_width * scale).clamp(0.0, width)
        } else {
            0.0
        };
        let mut right_w = if has_right {
            (self.right_width * scale).clamp(0.0, width)
        } else {
            0.0
        };
        let mut dividers = 0.0;
        if has_left {
            dividers += divider;
        }
        if has_right {
            dividers += divider;
        }

        let min_center = self.min_center * scale;
        let mut available_center = width - left_w - right_w - dividers;
        if available_center < min_center {
            let mut deficit = min_center - available_center;
            let take = deficit.min(right_w);
            right_w -= take;
            deficit -= take;
            let take = deficit.min(left_w);
            left_w -= take;
            available_center = (width - left_w - right_w - dividers).max(0.0);
        }
        available_center = available_center.max(0.0);

        let mut bottom_h = if has_bottom {
            (self.bottom_height * scale).clamp(0.0, (height - divider).max(0.0))
        } else {
            0.0
        };
        let top_h = if has_bottom {
            (height - bottom_h - divider).max(0.0)
        } else {
            height
        };
        if has_bottom {
            bottom_h = (height - top_h - divider).max(0.0);
        }

        let mut x = rect.x;
        let left = has_left.then(|| {
            let out = Rect::new(x, rect.y, left_w, top_h);
            x += left_w;
            out
        });
        let left_divider = has_left.then(|| {
            let out = Rect::new(x, rect.y, divider, top_h);
            x += divider;
            out
        });
        let center = Rect::new(x, rect.y, available_center, top_h);
        x += available_center;
        let right_divider = has_right.then(|| {
            let out = Rect::new(x, rect.y, divider, top_h);
            x += divider;
            out
        });
        let right = has_right.then(|| Rect::new(x, rect.y, right_w, top_h));
        let bottom_divider = has_bottom.then(|| Rect::new(rect.x, rect.y + top_h, rect.w, divider));
        let bottom =
            has_bottom.then(|| Rect::new(rect.x, rect.y + top_h + divider, rect.w, bottom_h));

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
        !self.disabled && self.first_divider().is_some()
    }

    fn is_disabled(&self) -> bool {
        self.disabled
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

    fn for_each_state_child(&self, f: &mut dyn FnMut(&dyn Widget)) {
        for slot in 0..SLOT_COUNT {
            if let Some(index) = self.slots[slot] {
                if let Some(child) = self.kids.get(index) {
                    f(child.as_ref());
                }
            } else if let Some(child) = self.hidden[slot].as_ref() {
                f(child.as_ref());
            }
        }
    }

    fn for_each_state_child_mut(&mut self, f: &mut dyn FnMut(&mut dyn Widget)) {
        for slot in 0..SLOT_COUNT {
            if let Some(index) = self.slots[slot] {
                if let Some(child) = self.kids.get_mut(index) {
                    f(child.as_mut());
                }
            } else if let Some(child) = self.hidden[slot].as_mut() {
                f(child.as_mut());
            }
        }
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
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
        self.scale = sanitize_scale(metrics.scale());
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
        if self.disabled {
            return Cursor::Default;
        }
        Self::cursor_for(self.drag.or(self.hover))
    }

    fn cursor_at(&self, pos: Pos) -> Cursor {
        if self.disabled {
            return Cursor::Default;
        }
        Self::cursor_for(self.drag.or_else(|| self.divider_at(pos)))
    }

    fn pointer_capture_lost(&mut self) {
        self.drag = None;
        self.hover = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            if self.disabled && *focused {
                return EventResult::Ignored;
            }
            let visible = *focused && ctx.is_focus_visible();
            let changed = self.focused != *focused || self.focus_visible != visible;
            self.focused = *focused;
            self.focus_visible = visible;
            if self.focused && self.active.is_none_or(|side| !self.side_present(side)) {
                self.active = self.first_divider();
            }
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }
        if self.disabled {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some(side) = self.divider_at(*pos) else {
                    return EventResult::Ignored;
                };
                ctx.request_focus(self.id.clone());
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
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.drag.is_some() => {
                self.drag = None;
                let hover = self.divider_at(*pos);
                if self.hover != hover {
                    self.hover = hover;
                    ctx.request_redraw();
                }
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
                    "set_left_visible" | "set_right_visible" | "set_bottom_visible"
                ) =>
            {
                let side = match name.as_str() {
                    "set_left_visible" => DockSide::Left,
                    "set_right_visible" => DockSide::Right,
                    _ => DockSide::Bottom,
                };
                let Some(visible) = args.get("visible").and_then(Json::as_bool) else {
                    return EventResult::Ignored;
                };
                if self.set_side_visible(side, visible) {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args } if name == "activate_side" => {
                let Some(side) = args
                    .get("side")
                    .and_then(Json::as_str)
                    .and_then(DockSide::from_label)
                else {
                    return EventResult::Ignored;
                };
                if !self.is_side_visible(side) {
                    return EventResult::Ignored;
                }
                let changed = self.active != Some(side);
                self.active = Some(side);
                // 读屏器激活分隔条后，方向键必须落在 Dock 上；否则焦点仍在
                // 原来的控件，用户按 ↑↓←→ 不会有任何效果。
                ctx.request_focus(self.id.clone());
                if changed || !self.focused {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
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
                // 分隔条的 step / set_value 是读屏器对虚拟子节点的直接操作；
                // 必须像 click 一样把焦点交给 Dock，后续方向键才有落点。
                ctx.request_focus(self.id.clone());
                if changed {
                    EventResult::Relayout
                } else if active_changed || !self.focused {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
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
        let disabled = self.disabled;
        let disabled_alpha = ctx.theme().tokens().disabled_alpha();
        for (side, bar) in bars {
            let Some(bar) = bar else {
                continue;
            };
            if bar.is_empty() {
                continue;
            }
            let state = if disabled {
                State::Disabled
            } else if self.drag == Some(side) {
                State::Pressed
            } else if self.hover == Some(side) {
                State::Hovered
            } else if self.focused && self.active == Some(side) {
                State::Focused
            } else {
                State::Normal
            };
            let color = ctx.theme().style(Role("split_view"), state).bg;
            if disabled {
                ctx.push_opacity(disabled_alpha);
            }
            ctx.fill_rect(bar, color);
            if !disabled && self.focused && self.focus_visible && self.active == Some(side) {
                let scale = sanitize_scale(ctx.scale());
                let hit = HIT_SLOP * scale;
                let focus = match side {
                    DockSide::Left | DockSide::Right => {
                        Rect::new(bar.x - hit, bar.y, bar.w + hit * 2.0, bar.h)
                    }
                    DockSide::Bottom => Rect::new(bar.x, bar.y - hit, bar.w, bar.h + hit * 2.0),
                };
                let radius = ctx.theme().tokens().radius.sm.max(0.0) * scale;
                crate::style::paint_focus_ring(ctx, focus, radius);
            }
            if disabled {
                ctx.pop_opacity();
            }
        }
    }

    fn release_textures(&mut self, out: &mut Vec<y901_ui::image::TextureId>) {
        for widget in self.kids.iter_mut() {
            release_textures_recursive(widget.as_mut(), out);
        }
        for widget in self.hidden.iter_mut().flatten() {
            release_textures_recursive(widget.as_mut(), out);
        }
    }

    fn on_unmount(&mut self) {
        // unmount_recursive 已通过 children_mut_for_traversal 递归卸载活动
        // kids；这里仍需转发给不在 kids 里的隐藏面板，并保证两条路径都只
        // 卸载一次。
        for widget in std::mem::take(&mut self.kids) {
            unmount_owned(widget);
        }
        for widget in std::mem::take(&mut self.hidden).into_iter().flatten() {
            unmount_owned(widget);
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .disabled(self.disabled)
            .state("left_present", self.has_left())
            .state("right_present", self.has_right())
            .state("bottom_present", self.has_bottom())
            .state("left_hidden", self.has_hidden_side(DockSide::Left))
            .state("right_hidden", self.has_hidden_side(DockSide::Right))
            .state("bottom_hidden", self.has_hidden_side(DockSide::Bottom))
            .state("left_width", self.left_width)
            .state("right_width", self.right_width)
            .state("bottom_height", self.bottom_height)
            .state("min_center", self.min_center)
            .state("min_panel", self.min_panel)
            .state("dragging", self.drag.is_some());
        if !self.disabled {
            sem = sem
                .action_spec_named("set_left_width", InputKind::Number, "value")
                .action_spec_named("set_right_width", InputKind::Number, "value")
                .action_spec_named("set_bottom_height", InputKind::Number, "value")
                .action_spec_named("set_left_visible", InputKind::Bool, "visible")
                .action_spec_named("set_right_visible", InputKind::Bool, "visible")
                .action_spec_named("set_bottom_visible", InputKind::Bool, "visible")
                .action("reset_widths");
        }
        if let Some(side) = self.active {
            sem = sem.state("active_side", side.label());
        }
        if self.focused {
            if let Some(side) = self.active.filter(|side| self.side_present(*side)) {
                sem = sem.active_descendant(self.splitter_id(side));
            }
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        if self.disabled {
            return Vec::new();
        }
        [DockSide::Left, DockSide::Right, DockSide::Bottom]
            .into_iter()
            .filter_map(|side| self.splitter_node(side))
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        let side = self.virtual_splitter_side(target)?;
        self.splitter_is_exported(side).then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let side = self.virtual_splitter_side(target)?;
        if !self.splitter_is_exported(side) {
            return None;
        }
        let UiEvent::Action { name, args } = event else {
            return None;
        };
        match name.as_str() {
            "click" => Some(UiEvent::Action {
                name: "activate_side".to_string(),
                args: Json::obj().set("side", side.label()),
            }),
            "step" => {
                let delta = args.get("delta").and_then(Json::as_f64)?;
                if !delta.is_finite() {
                    return None;
                }
                let current = self.arranged_width(Self::side_slot(side));
                let (min, max) = self.side_limit(side, self.rect);
                let target = (current + delta as f32 * KEY_STEP).clamp(min, max);
                if (target - current).abs() < 1e-6 {
                    return None;
                }
                Some(Self::width_action(side, target))
            }
            "set_value" => {
                let value = args.get("value").and_then(Json::as_f64)?;
                if !value.is_finite() {
                    return None;
                }
                let current = self.arranged_width(Self::side_slot(side));
                let (min, max) = self.side_limit(side, self.rect);
                let target = (value as f32).clamp(min, max);
                if (target - current).abs() < 1e-6 {
                    return None;
                }
                Some(Self::width_action(side, target))
            }
            _ => None,
        }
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

    struct ScaledMetrics(f32);

    impl TextMetrics for ScaledMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            self.0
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

    /// 支持动态增删子节点的容器探针，用于验证 `add_node` / `insert_node` 的
    /// 重复 id 冲突检查；`DockLayout::children_mut` 固定为 `None`，不能充当宿主。
    struct ChildHost {
        id: &'static str,
        kids: Vec<Box<dyn Widget>>,
        rect: Rc<Cell<Rect>>,
    }

    impl ChildHost {
        fn new(id: &'static str) -> (Self, Rc<Cell<Rect>>) {
            let rect = Rc::new(Cell::new(Rect::ZERO));
            (
                Self {
                    id,
                    kids: Vec::new(),
                    rect: Rc::clone(&rect),
                },
                rect,
            )
        }
    }

    impl Widget for ChildHost {
        fn id(&self) -> &str {
            self.id
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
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

    struct StateProbe {
        id: &'static str,
        value: Rc<Cell<i32>>,
        rect: Rect,
    }

    impl StateProbe {
        fn new(id: &'static str, value: i32) -> (Self, Rc<Cell<i32>>) {
            let value = Rc::new(Cell::new(value));
            (
                Self {
                    id,
                    value: Rc::clone(&value),
                    rect: Rect::ZERO,
                },
                value,
            )
        }
    }

    impl Widget for StateProbe {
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
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
            Some(Box::new(self.value.get()))
        }

        fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
            if let Ok(value) = state.downcast::<i32>() {
                self.value.set(*value);
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    /// 可聚焦探针：把框架派发的 `Focus` 事件镜像到 `Cell`，用于验证隐藏面板
    /// 重新挂回后内部焦点状态是否被清理。
    struct FocusProbe {
        id: &'static str,
        rect: Rect,
        focused: Rc<Cell<bool>>,
        blurs: Rc<Cell<usize>>,
    }

    impl FocusProbe {
        fn new(id: &'static str) -> (Self, Rc<Cell<bool>>) {
            let (probe, focused, _) = Self::new_logged(id);
            (probe, focused)
        }

        fn new_logged(id: &'static str) -> (Self, Rc<Cell<bool>>, Rc<Cell<usize>>) {
            let focused = Rc::new(Cell::new(false));
            let blurs = Rc::new(Cell::new(0));
            (
                Self {
                    id,
                    rect: Rect::ZERO,
                    focused: Rc::clone(&focused),
                    blurs: Rc::clone(&blurs),
                },
                focused,
                blurs,
            )
        }
    }

    impl Widget for FocusProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn focusable(&self) -> bool {
            true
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
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if let UiEvent::Focus(focused) = event {
                if !*focused {
                    self.blurs.set(self.blurs.get() + 1);
                }
                self.focused.set(*focused);
                EventResult::Redraw
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct UnmountProbe {
        id: &'static str,
        rect: Rect,
        mounted: Rc<Cell<usize>>,
        unmounted: Rc<Cell<usize>>,
    }

    impl UnmountProbe {
        fn new(id: &'static str, mounted: Rc<Cell<usize>>, unmounted: Rc<Cell<usize>>) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
                mounted,
                unmounted,
            }
        }
    }

    impl Widget for UnmountProbe {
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
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn on_mount(&mut self, _ctx: &mut y901_ui::MountCtx) {
            self.mounted.set(self.mounted.get() + 1);
        }

        fn on_unmount(&mut self) {
            self.unmounted.set(self.unmounted.get() + 1);
        }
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

    fn arrange_dock_scaled(dock: &mut DockLayout, width: f32, height: f32, scale: f32) {
        let metrics = ScaledMetrics(scale);
        let mut cache = LayoutCache::new();
        let size = dock.measure(
            &metrics,
            Constraints::loose(Size::new(width, height)),
            &mut cache,
        );
        dock.arrange(Rect::from_size(size), &metrics, &mut cache);
    }

    fn layout_tree(tree: &mut y901_ui::UiTree) {
        tree.mark_layout_dirty("dock");
        tree.request_layout();
        tree.invalidate_all();
        tree.layout(Size::new(800.0, 600.0), &Metrics);
    }

    fn snapshot_has_focused(node: &y901_ui::NodeInfo) -> bool {
        node.focused || node.semantics.focused || node.children.iter().any(snapshot_has_focused)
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
    fn min_center_handles_negative_overflow_without_panel_spill() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 400.0)
            .right(Box::new(right), 400.0)
            .min_center(200.0);

        arrange_dock(&mut dock, 500.0, 400.0);
        assert_eq!(dock.left_rect().expect("left").w, 298.0);
        assert_eq!(dock.center_rect().w, 200.0);
        assert_eq!(dock.right_rect().expect("right").w, 0.0);
        for rect in [
            dock.left_rect().expect("left"),
            dock.divider_rect(DockSide::Left).expect("left divider"),
            dock.center_rect(),
            dock.divider_rect(DockSide::Right).expect("right divider"),
            dock.right_rect().expect("right"),
        ] {
            assert!(
                rect.x >= 0.0 && rect.right() <= 500.0 + 1e-4,
                "min_center 收缩后不得向容器外溢出: {rect:?}"
            );
        }

        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut narrow = DockLayout::new("narrow", Box::new(center))
            .left(Box::new(left), 240.0)
            .right(Box::new(right), 280.0)
            .min_center(240.0);
        arrange_dock(&mut narrow, 100.0, 80.0);
        assert_eq!(narrow.left_rect().expect("left").w, 0.0);
        assert_eq!(narrow.right_rect().expect("right").w, 0.0);
        assert_eq!(
            narrow.center_rect().w,
            98.0,
            "容器扣除两条分隔线后的全部宽度都应留给中心区"
        );
        for rect in [
            narrow.left_rect().expect("left"),
            narrow.divider_rect(DockSide::Left).expect("left divider"),
            narrow.center_rect(),
            narrow.divider_rect(DockSide::Right).expect("right divider"),
            narrow.right_rect().expect("right"),
        ] {
            assert!(
                rect.x >= 0.0 && rect.right() <= 100.0 + 1e-4,
                "极窄容器不得出现越界面板: {rect:?}"
            );
        }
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
    fn non_left_release_does_not_end_divider_drag() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);
        let divider = dock.divider_rect(DockSide::Left).expect("left divider");
        let start = Pos::new(divider.x + divider.w * 0.5, 100.0);

        let mut down_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert!(matches!(
            dock.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: start,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        ));
        assert!(dock.drag.is_some());
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("dock".to_string()))
        );

        let mut right_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(300.0, 100.0),
                    button: MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(dock.drag.is_some(), "非左键抬起不得结束分隔条拖拽");
        assert!(right_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(300.0, 100.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(dock.drag.is_none());
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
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
        assert_eq!(
            dock.semantics().active_descendant.as_deref(),
            Some("dock#split-left")
        );

        let next = UiEvent::Key {
            key: Key::Function(6),
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &next), EventResult::Redraw));
        assert_eq!(dock.active, Some(DockSide::Right));
        assert_eq!(
            dock.semantics().active_descendant.as_deref(),
            Some("dock#split-right")
        );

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
        assert_eq!(
            dock.semantics().active_descendant.as_deref(),
            Some("dock#split-left")
        );
    }

    #[test]
    fn splitter_virtual_nodes_export_state_and_disappear_when_hidden() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let (bottom, _) = Probe::new("bottom");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 120.0);
        arrange_dock(&mut dock, 800.0, 600.0);

        let children = dock.a11y_virtual_children();
        assert_eq!(children.len(), 3);
        for (side, width) in [
            (DockSide::Left, 200.0),
            (DockSide::Right, 240.0),
            (DockSide::Bottom, 120.0),
        ] {
            let id = dock.splitter_id(side);
            let node = children
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("缺少分隔条虚拟节点 {id}"));
            assert_eq!(node.role, Role::SPLITTER);
            assert_eq!(node.rect, dock.divider_rect(side).expect("分隔条矩形"));
            assert_eq!(node.semantics.label, side.a11y_label());
            assert_eq!(node.semantics.value, format!("{width}"));
            let (min, max) = dock.side_limit(side, dock.rect);
            assert_eq!(node.semantics.value_range, Some((min as f64, max as f64)));
            assert_eq!(node.semantics.value_step, Some(KEY_STEP as f64));
            assert_eq!(node.semantics.orientation, Some(side.orientation()));
            let actions: Vec<_> = node
                .semantics
                .actions
                .iter()
                .map(|action| action.name.as_str())
                .collect();
            for expected in ["click", "step", "set_value"] {
                assert!(
                    actions.contains(&expected),
                    "{} 缺少动作 {expected}，实际：{actions:?}",
                    side.label()
                );
            }
            assert!(
                !actions.contains(&"focus"),
                "虚拟分隔条不能自己持焦点，焦点必须留在 Dock 上"
            );
            assert_eq!(dock.a11y_virtual_parent(&id).as_deref(), Some("dock"));
        }

        let left_id = dock.splitter_id(DockSide::Left);
        assert!(dock.hide_side(DockSide::Left));
        let visible = dock.a11y_virtual_children();
        assert_eq!(visible.len(), 2);
        assert!(visible.iter().all(|node| node.id != left_id));
        assert_eq!(dock.a11y_virtual_parent(&left_id), None);
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::Null,
        };
        assert_eq!(dock.a11y_virtual_event(&left_id, &click), None);

        assert!(dock.show_side(DockSide::Left));
        let restored = dock.a11y_virtual_children();
        assert!(restored.iter().any(|node| node.id == left_id));
        assert_eq!(dock.a11y_virtual_parent(&left_id).as_deref(), Some("dock"));
    }

    #[test]
    fn splitter_virtual_click_activates_side_and_focuses_dock() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        let target = "dock#split-right";
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::Null,
        };
        assert_eq!(tree.dispatch_to(target, &click), EventResult::Redraw);
        assert_eq!(tree.focus(), Some("dock"));
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock").expect("dock").active,
            Some(DockSide::Right)
        );

        let snapshot = tree.snapshot();
        let dock_node = snapshot.find("dock").expect("dock 快照");
        assert_eq!(dock_node.active_descendant.as_deref(), Some(target));
        assert_eq!(
            snapshot.find(target).map(|node| node.role),
            Some(Role::SPLITTER)
        );
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .semantics()
                .active_descendant
                .as_deref(),
            Some(target)
        );
    }

    #[test]
    fn splitter_virtual_step_and_set_value_clamp_widths() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let (bottom, _) = Probe::new("bottom");
        let dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 120.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        let step = |delta: f64| UiEvent::Action {
            name: "step".to_string(),
            args: Json::obj().set("delta", delta),
        };
        let set = |value: Json| UiEvent::Action {
            name: "set_value".to_string(),
            args: Json::obj().set("value", value),
        };

        assert_eq!(
            tree.dispatch_to("dock#split-left", &step(1.0)),
            EventResult::Relayout
        );
        assert_eq!(tree.focus(), Some("dock"));
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .semantics()
                .active_descendant
                .as_deref(),
            Some("dock#split-left")
        );
        layout_tree(&mut tree);
        assert_eq!(
            tree.dispatch_to("dock#split-right", &step(1.0)),
            EventResult::Relayout
        );
        layout_tree(&mut tree);
        assert_eq!(
            tree.dispatch_to("dock#split-bottom", &step(1.0)),
            EventResult::Relayout
        );
        layout_tree(&mut tree);
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .widths(),
            (216.0, 256.0, 136.0)
        );

        // 左栏最大宽度 = 800 - 右栏 256 - 两条分隔线 2 - 中心最小 240。
        assert_eq!(
            tree.dispatch_to("dock#split-left", &set(Json::Num(9999.0))),
            EventResult::Relayout
        );
        layout_tree(&mut tree);
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .widths(),
            (302.0, 256.0, 136.0)
        );

        // 已到边界：继续步进不能再产生动作，也不能持续触发重排。
        assert_eq!(
            tree.dispatch_to("dock#split-left", &step(1.0)),
            EventResult::Ignored
        );
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .widths(),
            (302.0, 256.0, 136.0)
        );

        // 非法输入一律拒绝，宽度保持不变。
        assert_eq!(
            tree.dispatch_to("dock#split-left", &step(f64::NAN)),
            EventResult::Ignored
        );
        assert_eq!(
            tree.dispatch_to("dock#split-left", &set(Json::Str("wide".to_string()))),
            EventResult::Ignored
        );
        assert_eq!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .widths(),
            (302.0, 256.0, 136.0)
        );
    }

    #[test]
    fn splitter_virtual_values_follow_arranged_width_when_constrained() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 240.0)
            .right(Box::new(right), 240.0)
            .min_center(200.0);
        arrange_dock(&mut dock, 300.0, 400.0);

        assert_eq!(dock.widths().0, 240.0);
        assert_eq!(dock.widths().1, 240.0);
        assert_eq!(dock.left_rect().expect("left").w, 98.0);
        assert_eq!(dock.right_rect().expect("right").w, 0.0);

        let children = dock.a11y_virtual_children();
        let left_node = children
            .iter()
            .find(|node| node.id == dock.splitter_id(DockSide::Left))
            .expect("left splitter");
        let right_node = children
            .iter()
            .find(|node| node.id == dock.splitter_id(DockSide::Right))
            .expect("right splitter");
        assert_eq!(left_node.semantics.value, "98");
        assert_eq!(
            left_node
                .semantics
                .state
                .get("width")
                .and_then(Json::as_f64),
            Some(98.0)
        );
        assert_eq!(left_node.semantics.value_range, Some((80.0, 98.0)));
        assert_eq!(right_node.semantics.value, "0");
        assert_eq!(right_node.semantics.value_range, Some((0.0, 0.0)));

        let step = |delta: f64| UiEvent::Action {
            name: "step".to_string(),
            args: Json::obj().set("delta", delta),
        };
        let right_id = dock.splitter_id(DockSide::Right);
        assert_eq!(
            dock.a11y_virtual_event(&right_id, &step(1.0)),
            None,
            "实际宽度已为 0 且没有增长空间时不得发出虚假重排动作"
        );

        let left_id = dock.splitter_id(DockSide::Left);
        match dock.a11y_virtual_event(&left_id, &step(-1.0)) {
            Some(UiEvent::Action { name, args }) => {
                assert_eq!(name, "set_left_width");
                assert_eq!(args.get("value").and_then(Json::as_f64), Some(82.0));
            }
            _ => panic!("step 必须从实际排布宽度 98 减到 82，而不是从请求宽度 240 计算"),
        }
    }

    #[test]
    fn hide_and_show_preserves_tree_order_and_widths() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let (bottom, _) = Probe::new("bottom");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 120.0);
        let ids = |dock: &DockLayout| {
            dock.children()
                .iter()
                .map(|child| child.id().to_string())
                .collect::<Vec<_>>()
        };

        assert_eq!(
            ids(&dock),
            [
                "left".to_string(),
                "center".to_string(),
                "right".to_string(),
                "bottom".to_string()
            ]
        );
        assert!(dock.hide_side(DockSide::Left));
        assert!(!dock.has_left());
        assert!(dock.has_hidden_side(DockSide::Left));
        assert_eq!(
            ids(&dock),
            [
                "center".to_string(),
                "right".to_string(),
                "bottom".to_string()
            ]
        );

        arrange_dock(&mut dock, 1000.0, 600.0);
        assert_eq!(dock.left_rect(), None);
        assert_eq!(dock.center_rect(), Rect::new(0.0, 0.0, 759.0, 479.0));
        assert_eq!(dock.right_rect(), Some(Rect::new(760.0, 0.0, 240.0, 479.0)));

        assert!(dock.show_side(DockSide::Left));
        assert!(!dock.has_hidden_side(DockSide::Left));
        assert_eq!(
            ids(&dock),
            [
                "left".to_string(),
                "center".to_string(),
                "right".to_string(),
                "bottom".to_string()
            ]
        );
        arrange_dock(&mut dock, 1000.0, 600.0);
        assert_eq!(dock.left_rect(), Some(Rect::new(0.0, 0.0, 200.0, 479.0)));
        assert_eq!(dock.center_rect(), Rect::new(201.0, 0.0, 558.0, 479.0));
        assert_eq!(dock.width(DockSide::Left), 200.0);
    }

    #[test]
    fn hiding_last_divider_clears_active_target_until_shown() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);

        let mut ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        dock.event(&mut ctx, &UiEvent::Focus(true));
        assert_eq!(dock.active, Some(DockSide::Left));
        assert!(dock.focusable());

        assert!(dock.hide_side(DockSide::Left));
        assert_eq!(dock.active, None);
        assert!(!dock.focusable());
        arrange_dock(&mut dock, 800.0, 600.0);
        assert_eq!(dock.left_rect(), None);

        assert!(dock.show_side(DockSide::Left));
        assert_eq!(dock.active, Some(DockSide::Left));
        assert!(dock.focusable());
        arrange_dock(&mut dock, 800.0, 600.0);
        assert_eq!(dock.left_rect(), Some(Rect::new(0.0, 0.0, 200.0, 600.0)));
    }

    #[test]
    fn hide_is_rejected_while_dragging_same_divider() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);

        let mut ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        let down = UiEvent::MouseDown {
            pos: Pos::new(200.5, 100.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &down), EventResult::Relayout));
        assert!(!dock.hide_side(DockSide::Left));
        assert!(dock.has_left());

        let up = UiEvent::MouseUp {
            pos: Pos::new(200.5, 100.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &up), EventResult::Handled));
        assert!(dock.hide_side(DockSide::Left));
    }

    #[test]
    fn visibility_actions_and_semantics_track_hidden_panels() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);

        let semantics = dock.semantics();
        let actions: Vec<_> = semantics.actions.iter().map(|a| a.name.as_str()).collect();
        assert!(actions.contains(&"set_left_visible"));
        assert_eq!(semantics.state.get("left_hidden"), Some(&Json::Bool(false)));

        let mut ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        let hide = UiEvent::Action {
            name: "set_left_visible".to_string(),
            args: Json::obj().set("visible", false),
        };
        assert!(matches!(dock.event(&mut ctx, &hide), EventResult::Relayout));
        assert!(dock.has_hidden_side(DockSide::Left));
        let hidden_semantics = dock.semantics();
        assert_eq!(
            hidden_semantics.state.get("left_hidden"),
            Some(&Json::Bool(true))
        );

        let show = UiEvent::Action {
            name: "set_left_visible".to_string(),
            args: Json::obj().set("visible", true),
        };
        assert!(matches!(dock.event(&mut ctx, &show), EventResult::Relayout));
        assert!(dock.has_left());
        assert!(!dock.has_hidden_side(DockSide::Left));

        let invalid = UiEvent::Action {
            name: "set_left_visible".to_string(),
            args: Json::obj().set("visible", "yes"),
        };
        assert!(matches!(
            dock.event(&mut ctx, &invalid),
            EventResult::Ignored
        ));
        assert!(dock.has_left());
    }

    #[test]
    fn hidden_panels_leave_the_live_tree() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));

        assert!(tree.find_path("left").is_some());
        assert!(tree.find_path("right").is_some());
        let hidden = tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Right);
        assert!(hidden);
        assert!(tree.find_path("left").is_some());
        assert!(tree.find_path("right").is_none());

        let shown = tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .show_side(DockSide::Right);
        assert!(shown);
        assert!(tree.find_path("right").is_some());
    }

    #[test]
    fn hidden_dock_panels_participate_in_duplicate_id_validation() {
        let (center, _) = Probe::new("shared");
        let (hidden, _) = Probe::new("shared");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(hidden), 160.0);
        assert!(dock.hide_side(DockSide::Left));
        assert_eq!(
            y901_ui::UiTree::duplicate_ids_in(&dock),
            vec!["shared".to_string()],
            "隐藏面板与可见树同 id 必须在挂载前被发现"
        );
        assert!(
            y901_ui::UiTree::try_new(Box::new(dock)).is_err(),
            "隐藏面板的重复 id 不能绕过 UiTree::try_new 校验"
        );

        let (center, _) = Probe::new("center");
        let (hidden, _) = Probe::new("conflict");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(hidden), 160.0);
        assert!(dock.hide_side(DockSide::Left));
        let (mut host, _) = ChildHost::new("host");
        host.kids.push(Box::new(dock));
        let mut tree = y901_ui::UiTree::new(Box::new(host));

        let (replacement_center, _) = Probe::new("dup-in-replacement");
        let (replacement_hidden, _) = Probe::new("dup-in-replacement");
        let mut replacement = DockLayout::new("replacement-dock", Box::new(replacement_center))
            .left(Box::new(replacement_hidden), 160.0);
        assert!(replacement.hide_side(DockSide::Left));
        let error = match tree.try_replace_root(Box::new(replacement)) {
            Ok(_) => panic!("root replacement must reject duplicates in hidden dock panels"),
            Err(error) => error,
        };
        assert_eq!(error.ids(), &["dup-in-replacement".to_string()]);

        let (replacement, _) = Probe::new("conflict");
        assert!(
            !tree.add_node("host", Box::new(replacement)),
            "add_node 必须拒绝与隐藏面板冲突的新子树"
        );
        assert!(tree.find_path("conflict").is_none());

        let (replacement, _) = Probe::new("conflict");
        assert!(
            !tree.insert_node("host", 0, Box::new(replacement)),
            "insert_node 必须拒绝与隐藏面板冲突的新子树"
        );
        assert!(tree.find_path("conflict").is_none());
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn add_and_insert_node_reject_hidden_duplicate_inside_candidate_dock() {
        let (host, _) = ChildHost::new("host");
        let mut tree = y901_ui::UiTree::new(Box::new(host));

        let (center, _) = Probe::new("duplicate");
        let (hidden, _) = Probe::new("duplicate");
        let mut candidate =
            DockLayout::new("candidate", Box::new(center)).left(Box::new(hidden), 120.0);
        assert!(candidate.hide_side(DockSide::Left));
        assert!(!tree.add_node("host", Box::new(candidate)));
        assert!(tree.find_path("candidate").is_none());

        let (center, _) = Probe::new("duplicate");
        let (hidden, _) = Probe::new("duplicate");
        let mut candidate =
            DockLayout::new("candidate", Box::new(center)).left(Box::new(hidden), 120.0);
        assert!(candidate.hide_side(DockSide::Left));
        assert!(!tree.insert_node("host", 0, Box::new(candidate)));
        assert!(tree.find_path("candidate").is_none());
        assert_eq!(tree.debug_verify_invariants(), Ok(()));
    }

    #[test]
    fn widget_state_migration_includes_hidden_dock_panels() {
        let (left_old, _) = StateProbe::new("left-state", 7);
        let (center_old, _) = StateProbe::new("center-state", 3);
        let dock = DockLayout::new("dock", Box::new(center_old)).left(Box::new(left_old), 160.0);
        let mut old_tree = y901_ui::UiTree::new(Box::new(dock));
        assert!(old_tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Left));

        let states = old_tree.save_widget_states();
        assert!(
            states.contains_key("left-state"),
            "隐藏面板仍属于 Dock 的逻辑子树，必须保存其状态"
        );
        assert!(states.contains_key("center-state"));

        let (left_new, left_value) = StateProbe::new("left-state", 0);
        let (center_new, center_value) = StateProbe::new("center-state", 0);
        let replacement =
            DockLayout::new("dock", Box::new(center_new)).left(Box::new(left_new), 160.0);
        let mut new_tree = y901_ui::UiTree::new(Box::new(replacement));
        assert!(new_tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Left));
        new_tree.restore_widget_states(states);

        assert_eq!(left_value.get(), 7);
        assert_eq!(center_value.get(), 3);
    }

    #[test]
    fn hiding_focused_panel_clears_framework_focus_and_semantics() {
        let (left, left_focused) = FocusProbe::new("left");
        let (center, _) = FocusProbe::new("center");
        let dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        assert!(tree.set_focus(Some("left".to_string())).is_ok());
        assert_eq!(tree.focus(), Some("left"));
        assert!(left_focused.get());

        let hidden = tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Left);
        assert!(hidden);
        layout_tree(&mut tree);

        assert_eq!(tree.focus(), None);
        assert!(!snapshot_has_focused(&tree.snapshot()));
        assert!(
            left_focused.get(),
            "面板对象仍由 Dock 持有，失焦只能等它重新挂回时补发"
        );
    }

    #[test]
    fn showing_hidden_focused_panel_clears_inner_focus_mirror() {
        let (left, left_focused) = FocusProbe::new("left");
        let (center, _) = FocusProbe::new("center");
        let dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        assert!(tree.set_focus(Some("left".to_string())).is_ok());
        assert!(left_focused.get());
        assert!(tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Left));
        layout_tree(&mut tree);

        assert!(tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .show_side(DockSide::Left));
        layout_tree(&mut tree);

        assert!(!left_focused.get(), "重新挂回后必须补发 Focus(false)");
        assert_eq!(tree.focus(), None);
        assert!(tree.set_focus(Some("left".to_string())).is_ok());
        assert!(left_focused.get(), "清理镜像后重新聚焦必须正常");
    }

    #[test]
    fn hiding_unfocused_panel_keeps_current_focus() {
        let (left, left_focused) = FocusProbe::new("left");
        let (center, _) = FocusProbe::new("center");
        let (right, _) = FocusProbe::new("right");
        let dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        assert!(tree.set_focus(Some("left".to_string())).is_ok());
        assert!(tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Right));
        layout_tree(&mut tree);

        assert_eq!(tree.focus(), Some("left"));
        assert!(left_focused.get());
        assert!(snapshot_has_focused(&tree.snapshot()));
    }

    #[test]
    fn hiding_last_divider_clears_dock_focus_even_when_layout_is_skipped() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        assert!(tree.set_focus(Some("dock".to_string())).is_ok());
        assert!(
            tree.node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .focused
        );
        assert!(tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Left));

        // 不改布局缓存，直接 layout：约束未变，本次应整体跳过。
        tree.layout(Size::new(800.0, 600.0), &Metrics);
        assert!(tree.layout_stats().skipped);
        assert_eq!(tree.focus(), None);
        assert!(
            !tree
                .node_as_mut::<DockLayout>("dock")
                .expect("dock")
                .focused
        );
        assert!(!snapshot_has_focused(&tree.snapshot()));
    }

    #[test]
    fn show_then_set_focus_before_layout_rebuilds_inner_mirror() {
        let (left, left_focused, left_blurs) = FocusProbe::new_logged("left");
        let (center, _) = FocusProbe::new("center");
        let dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        layout_tree(&mut tree);

        assert!(tree.set_focus(Some("left".to_string())).is_ok());
        assert!(tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .hide_side(DockSide::Left));
        layout_tree(&mut tree);
        assert_eq!(tree.focus(), None);
        assert_eq!(left_blurs.get(), 0);

        assert!(tree
            .node_as_mut::<DockLayout>("dock")
            .expect("dock")
            .show_side(DockSide::Left));
        // show 后先直接恢复焦点，再让下一次 layout 处理残留的待补失焦。
        assert!(tree.set_focus(Some("left".to_string())).is_ok());
        assert!(left_focused.get());
        assert_eq!(left_blurs.get(), 0);

        layout_tree(&mut tree);
        assert_eq!(left_blurs.get(), 1, "必须补发一次失焦");
        assert!(left_focused.get(), "随后必须重建 Focus(true) 镜像");
        assert_eq!(tree.focus(), Some("left"));
    }

    #[test]
    fn focus_visibility_ring_tracks_active_divider() {
        struct StrokeRec {
            theme: y901_ui::Theme,
            strokes: Vec<(Rect, y901_ui::Color, f32, f32)>,
            scale: f32,
        }
        impl TextMetrics for StrokeRec {
            fn measure_text(&self, _: &str, _: &TextStyle) -> Size {
                Size::ZERO
            }
            fn line_height(&self, _: &TextStyle) -> f32 {
                0.0
            }
            fn scale(&self) -> f32 {
                self.scale
            }
        }
        impl RenderCtx for StrokeRec {
            fn size(&self) -> Size {
                Size::new(1000.0, 600.0)
            }
            fn fill_rect(&mut self, _: Rect, _: y901_ui::Color) {}
            fn stroke_rect(&mut self, _: Rect, _: y901_ui::Color, _: f32) {}
            fn stroke_round_rect(
                &mut self,
                rect: Rect,
                color: y901_ui::Color,
                width: f32,
                radius: f32,
            ) {
                self.strokes.push((rect, color, width, radius));
            }
            fn draw_text(&mut self, _: Pos, _: &str, _: &TextStyle) -> f32 {
                0.0
            }
            fn push_clip(&mut self, _: Rect) {}
            fn pop_clip(&mut self) {}
            fn theme(&self) -> &y901_ui::Theme {
                &self.theme
            }
        }

        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0);
        arrange_dock(&mut dock, 1000.0, 600.0);
        let theme = y901_ui::Theme::DARK;
        let ring = theme.tokens().focus_ring;

        let mut pointer_ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            dock.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(dock.focused && !dock.focus_visible);
        assert_eq!(dock.active, Some(DockSide::Left));
        let mut rec = StrokeRec {
            theme,
            strokes: Vec::new(),
            scale: 1.0,
        };
        dock.render(&mut rec);
        assert!(rec.strokes.is_empty(), "指针聚焦不得绘制焦点环");

        let mut keyboard_ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            dock.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = StrokeRec {
            theme,
            strokes: Vec::new(),
            scale: 1.0,
        };
        dock.render(&mut rec);
        assert_eq!(
            rec.strokes,
            vec![(
                Rect::new(198.0, 2.0, 5.0, 596.0),
                ring.color,
                ring.width,
                (theme.tokens().radius.sm - ring.offset).max(0.0),
            )],
            "焦点环必须落在当前活动的左侧分隔条上"
        );

        let f6 = UiEvent::Key {
            key: Key::Function(6),
            modifiers: Modifiers::default(),
        };
        assert_eq!(dock.event(&mut keyboard_ctx, &f6), EventResult::Redraw);
        assert_eq!(dock.active, Some(DockSide::Right));
        let mut rec = StrokeRec {
            theme,
            strokes: Vec::new(),
            scale: 1.0,
        };
        dock.render(&mut rec);
        assert_eq!(
            rec.strokes,
            vec![(
                Rect::new(757.0, 2.0, 5.0, 596.0),
                ring.color,
                ring.width,
                (theme.tokens().radius.sm - ring.offset).max(0.0),
            )],
            "F6 切换活动分隔条后焦点环必须跟随"
        );

        let (scaled_center, _) = Probe::new("scaled-center");
        let (scaled_left, _) = Probe::new("scaled-left");
        let mut scaled = DockLayout::new("scaled-dock", Box::new(scaled_center))
            .left(Box::new(scaled_left), 200.0);
        arrange_dock_scaled(&mut scaled, 1000.0, 600.0, 2.0);
        let mut scaled_ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        scaled_ctx.focus_visible = true;
        assert_eq!(
            scaled.event(&mut scaled_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = StrokeRec {
            theme,
            strokes: Vec::new(),
            scale: 2.0,
        };
        scaled.render(&mut rec);
        assert_eq!(
            rec.strokes,
            vec![(
                Rect::new(396.0, 4.0, 10.0, 592.0),
                ring.color,
                ring.width * 2.0,
                (theme.tokens().radius.sm * 2.0 - ring.offset * 2.0).max(0.0),
            )],
            "2x DPI 下焦点环必须围绕 2px 物理分隔条并同步缩放"
        );
    }

    #[test]
    fn right_press_and_leave_preserve_dock_capture_contract() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);
        let on_divider = Pos::new(200.5, 100.0);

        let mut hover_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(&mut hover_ctx, &UiEvent::MouseMove { pos: on_divider }),
            EventResult::Redraw
        );
        assert_eq!(dock.hover, Some(DockSide::Left));

        let mut right_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(
                &mut right_ctx,
                &UiEvent::MouseDown {
                    pos: on_divider,
                    button: MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(dock.drag, None);
        assert!(right_ctx.pointer_capture.is_none());
        assert!(right_ctx.focus_request.is_none());

        let mut down_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: on_divider,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(dock.drag, Some(DockSide::Left));
        assert_eq!(down_ctx.focus_request.as_deref(), Some("dock"));
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("dock".to_string()))
        );

        let mut leave_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(dock.hover, None);
        assert_eq!(dock.drag, Some(DockSide::Left), "离开不得取消已捕获拖拽");
        assert!(leave_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(500.0, 100.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(dock.drag, None);
        assert_eq!(dock.hover, None);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let _ = dock.event(
            &mut down_ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(200.5, 100.0),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        dock.hover = Some(DockSide::Left);
        dock.pointer_capture_lost();
        assert_eq!(dock.drag, None);
        assert_eq!(dock.hover, None);
    }

    #[test]
    fn unmount_reaches_visible_and_hidden_panels_once() {
        let mounted = Rc::new(Cell::new(0));
        let unmounted = Rc::new(Cell::new(0));
        let left = UnmountProbe::new("left", Rc::clone(&mounted), Rc::clone(&unmounted));
        let center = UnmountProbe::new("center", Rc::clone(&mounted), Rc::clone(&unmounted));
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock(&mut dock, 800.0, 600.0);
        assert!(dock.hide_side(DockSide::Left));

        dock.on_unmount();
        assert_eq!(unmounted.get(), 2);
    }

    #[test]
    fn hidden_panel_mounts_once_and_survives_tree_mutation() {
        let mounted = Rc::new(Cell::new(0));
        let unmounted = Rc::new(Cell::new(0));
        let left = UnmountProbe::new("left", Rc::clone(&mounted), Rc::clone(&unmounted));
        let center = UnmountProbe::new("center", Rc::clone(&mounted), Rc::clone(&unmounted));
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        assert!(dock.hide_side(DockSide::Left));
        let mut tree = y901_ui::UiTree::new(Box::new(dock));
        assert_eq!(mounted.get(), 2, "初始隐藏面板也属于逻辑控件树");

        assert!(tree.with_node_mut("dock", &mut |widget| {
            let dock = widget
                .as_any_mut()
                .expect("DockLayout as_any_mut")
                .downcast_mut::<DockLayout>()
                .expect("DockLayout type");
            assert!(dock.show_side(DockSide::Left));
        }));
        assert_eq!(mounted.get(), 2, "显示隐藏面板不得重复挂载");
        assert!(tree.with_node_mut("dock", &mut |widget| {
            let dock = widget
                .as_any_mut()
                .expect("DockLayout as_any_mut")
                .downcast_mut::<DockLayout>()
                .expect("DockLayout type");
            assert!(dock.hide_side(DockSide::Left));
        }));
        assert_eq!(mounted.get(), 2);
        assert_eq!(unmounted.get(), 0);
    }

    #[test]
    fn divider_hit_slop_scales_with_dpi() {
        let (center, _) = Probe::new("center");
        let (left, _) = Probe::new("left");
        let mut dock = DockLayout::new("dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock_scaled(&mut dock, 1000.0, 600.0, 2.0);

        assert_eq!(dock.left_rect(), Some(Rect::new(0.0, 0.0, 400.0, 600.0)));
        assert_eq!(
            dock.divider_rect(DockSide::Left),
            Some(Rect::new(400.0, 0.0, 2.0, 600.0))
        );
        let center_y = 100.0;
        assert_eq!(
            dock.cursor_at(Pos::new(408.0, center_y)),
            Cursor::ResizeHorizontal,
            "2x DPI 下 2px 物理分隔条外仍有 8px 物理热区"
        );
        assert_eq!(
            dock.cursor_at(Pos::new(411.0, center_y)),
            Cursor::Default,
            "超出 2x 缩放热区后不得命中"
        );
    }

    #[test]
    fn scaled_layout_uses_physical_pixels_and_scales_minimums() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let (bottom, _) = Probe::new("bottom");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 120.0)
            .min_center(240.0)
            .min_panel(80.0);

        arrange_dock_scaled(&mut dock, 1000.0, 600.0, 2.0);

        assert_eq!(dock.widths(), (200.0, 240.0, 120.0));
        assert_eq!(dock.left_rect(), Some(Rect::new(0.0, 0.0, 400.0, 358.0)));
        assert_eq!(dock.center_rect(), Rect::new(402.0, 0.0, 480.0, 358.0));
        assert_eq!(dock.right_rect(), Some(Rect::new(884.0, 0.0, 116.0, 358.0)));
        assert_eq!(
            dock.bottom_rect(),
            Some(Rect::new(0.0, 360.0, 1000.0, 240.0))
        );
        assert_eq!(
            dock.divider_rect(DockSide::Left),
            Some(Rect::new(400.0, 0.0, 2.0, 358.0))
        );
        assert_eq!(
            dock.divider_rect(DockSide::Right),
            Some(Rect::new(882.0, 0.0, 2.0, 358.0))
        );
        assert_eq!(
            dock.divider_rect(DockSide::Bottom),
            Some(Rect::new(0.0, 358.0, 1000.0, 2.0))
        );

        assert_eq!(dock.side_limit(DockSide::Left, dock.rect), (80.0, 200.0));
        assert_eq!(dock.side_limit(DockSide::Right, dock.rect), (58.0, 58.0));
        assert_eq!(dock.side_limit(DockSide::Bottom, dock.rect), (80.0, 299.0));
    }

    #[test]
    fn scaled_keyboard_step_and_limits_use_logical_pixels() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .min_center(240.0)
            .min_panel(80.0);
        arrange_dock_scaled(&mut dock, 1000.0, 600.0, 2.0);
        assert_eq!(dock.left_rect().expect("left").w, 400.0);

        let mut ctx = EventCtx::new(None, Size::new(1000.0, 600.0));
        dock.event(&mut ctx, &UiEvent::Focus(true));
        let right = UiEvent::Key {
            key: Key::Right,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(
            dock.event(&mut ctx, &right),
            EventResult::Relayout
        ));
        assert_eq!(dock.widths().0, 216.0);
        arrange_dock_scaled(&mut dock, 1000.0, 600.0, 2.0);
        assert_eq!(
            dock.left_rect().expect("left").w,
            432.0,
            "方向键步进 16 逻辑像素，在 2x DPI 下应改变 32 物理像素"
        );

        let home = UiEvent::Key {
            key: Key::Home,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &home), EventResult::Relayout));
        assert_eq!(dock.widths().0, 80.0);
        arrange_dock_scaled(&mut dock, 1000.0, 600.0, 2.0);
        assert_eq!(dock.left_rect().expect("left").w, 160.0);

        let end = UiEvent::Key {
            key: Key::End,
            modifiers: Modifiers::default(),
        };
        assert!(matches!(dock.event(&mut ctx, &end), EventResult::Relayout));
        assert_eq!(dock.widths().0, 259.0);
        arrange_dock_scaled(&mut dock, 1000.0, 600.0, 2.0);
        assert_eq!(dock.left_rect().expect("left").w, 518.0);
    }

    #[test]
    fn scaled_drag_converts_physical_pointer_to_logical_width() {
        let drag = |dock: &mut DockLayout, from: Pos, to: Pos| {
            let mut ctx = EventCtx::new(None, Size::new(1600.0, 600.0));
            assert!(matches!(
                dock.event(
                    &mut ctx,
                    &UiEvent::MouseDown {
                        pos: from,
                        button: MouseButton::Left,
                        modifiers: Modifiers::default(),
                    }
                ),
                EventResult::Relayout
            ));
            dock.event(&mut ctx, &UiEvent::MouseMove { pos: to });
            dock.event(
                &mut ctx,
                &UiEvent::MouseUp {
                    pos: to,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                },
            );
        };

        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let mut left_dock =
            DockLayout::new("left-dock", Box::new(center)).left(Box::new(left), 200.0);
        arrange_dock_scaled(&mut left_dock, 1600.0, 600.0, 2.0);
        drag(
            &mut left_dock,
            Pos::new(400.0, 100.0),
            Pos::new(600.0, 100.0),
        );
        assert_eq!(left_dock.widths().0, 300.0);
        arrange_dock_scaled(&mut left_dock, 1600.0, 600.0, 2.0);
        assert_eq!(
            left_dock.left_rect().expect("left"),
            Rect::new(0.0, 0.0, 600.0, 600.0)
        );

        let (right, _) = Probe::new("right");
        let (center, _) = Probe::new("center");
        let mut right_dock =
            DockLayout::new("right-dock", Box::new(center)).right(Box::new(right), 240.0);
        arrange_dock_scaled(&mut right_dock, 1600.0, 600.0, 2.0);
        drag(
            &mut right_dock,
            Pos::new(1118.0, 100.0),
            Pos::new(900.0, 100.0),
        );
        assert_eq!(right_dock.widths().1, 349.0);
        arrange_dock_scaled(&mut right_dock, 1600.0, 600.0, 2.0);
        assert_eq!(
            right_dock.right_rect().expect("right"),
            Rect::new(902.0, 0.0, 698.0, 600.0)
        );

        let (bottom, _) = Probe::new("bottom");
        let (center, _) = Probe::new("center");
        let mut bottom_dock =
            DockLayout::new("bottom-dock", Box::new(center)).bottom(Box::new(bottom), 120.0);
        arrange_dock_scaled(&mut bottom_dock, 1600.0, 600.0, 2.0);
        drag(
            &mut bottom_dock,
            Pos::new(100.0, 358.0),
            Pos::new(100.0, 300.0),
        );
        assert_eq!(bottom_dock.widths().2, 149.0);
        arrange_dock_scaled(&mut bottom_dock, 1600.0, 600.0, 2.0);
        assert_eq!(
            bottom_dock.bottom_rect().expect("bottom"),
            Rect::new(0.0, 302.0, 1600.0, 298.0)
        );
    }

    #[test]
    fn scaled_splitter_semantics_keep_logical_values_and_physical_rects() {
        let (left, _) = Probe::new("left");
        let (center, _) = Probe::new("center");
        let (right, _) = Probe::new("right");
        let (bottom, _) = Probe::new("bottom");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .right(Box::new(right), 240.0)
            .bottom(Box::new(bottom), 120.0)
            .min_center(240.0)
            .min_panel(80.0);
        arrange_dock_scaled(&mut dock, 1600.0, 1000.0, 2.0);

        let children = dock.a11y_virtual_children();
        for (side, value, range) in [
            (DockSide::Left, "200", (80.0, 318.0)),
            (DockSide::Right, "240", (80.0, 358.0)),
            (DockSide::Bottom, "120", (80.0, 499.0)),
        ] {
            let node = children
                .iter()
                .find(|node| node.id == dock.splitter_id(side))
                .unwrap_or_else(|| panic!("缺少分隔条虚拟节点 {}", side.label()));
            assert_eq!(node.rect, dock.divider_rect(side).expect("物理分隔条矩形"));
            if side == DockSide::Bottom {
                assert_eq!(node.rect, Rect::new(0.0, 758.0, 1600.0, 2.0));
            } else {
                assert_eq!(node.rect.w, 2.0);
            }
            assert_eq!(node.semantics.value, value);
            assert_eq!(node.semantics.value_range, Some(range));
            assert_eq!(node.semantics.value_step, Some(KEY_STEP as f64));
        }

        let left_id = dock.splitter_id(DockSide::Left);
        let step = UiEvent::Action {
            name: "step".to_string(),
            args: Json::obj().set("delta", 1.0),
        };
        match dock.a11y_virtual_event(&left_id, &step) {
            Some(UiEvent::Action { name, args }) => {
                assert_eq!(name, "set_left_width");
                assert_eq!(args.get("value").and_then(Json::as_f64), Some(216.0));
            }
            _ => panic!("step 必须转换为逻辑像素宽度动作"),
        }
    }

    #[test]
    fn disabled_dock_rejects_focus_pointer_keyboard_actions_and_virtual_children() {
        let (center, _) = Probe::new("center");
        let (left, _) = Probe::new("left");
        let mut dock = DockLayout::new("dock", Box::new(center))
            .left(Box::new(left), 200.0)
            .disabled(true);
        arrange_dock(&mut dock, 800.0, 600.0);

        assert!(dock.is_disabled());
        assert!(!dock.focusable());
        assert_eq!(dock.cursor_at(Pos::new(200.0, 100.0)), Cursor::Default);
        let semantics = dock.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());
        assert!(
            dock.a11y_virtual_children().is_empty(),
            "禁用 Dock 不得暴露 splitter 虚拟子节点"
        );
        assert_eq!(dock.a11y_virtual_parent("dock#split-left"), None);
        assert!(dock
            .a11y_virtual_event(
                "dock#split-left",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                },
            )
            .is_none());

        let mut focus_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            dock.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored,
            "禁用 Dock 不得接受直接 Focus(true)"
        );
        assert!(!dock.focused && !dock.focus_visible);
        assert_eq!(dock.active, None, "禁用期间不得重建活动分隔条");
        assert_eq!(dock.semantics().active_descendant, None);

        let before = dock.widths().0;
        let mut ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dock.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(200.5, 100.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert_eq!(dock.drag, None);
        assert_eq!(
            dock.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Right,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            dock.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_left_width".to_string(),
                    args: Json::obj().set("value", 300.0),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(dock.widths().0, before);

        assert!(dock.set_disabled(false));
        assert!(dock.focusable());
        assert_eq!(dock.a11y_virtual_children().len(), 1);
        assert!(!dock.semantics().actions.is_empty());
    }
}
