//! 通用滚动基座：`ScrollView` + `Scrollbar`。
//!
//! 坐标系契约：
//! - `ScrollView::arrange` 把子节点排在**内容坐标系**里（`x - offset_x, y - offset_y`）；
//! - `ScrollView::clip()` 返回视口，框架据此裁剪绘制、约束命中；
//! - 滚动条是独立 Widget，通过 `Command::Node` 把自己的拖拽换算成比例发给滚动视图，
//!   两者互不持有对方类型。

use std::ops::Range;

use y901_ui::{
    Axis, Command, Constraints, Edges, EventCtx, EventResult, FlexItem, InputKind, Json, NodeInfo,
    Pos, Rect, RenderCtx, Role, ScrollDelta, ScrollSource, Semantics, Size, State, TextMetrics,
    TextStyle, UiEvent, Widget,
};

/// 滚动条宽度（逻辑像素）。
pub const BAR_WIDTH: f32 = 10.0;

/// 虚拟化窗口：滚动容器可按该结果只构建/排布可见范围内的项目。
///
/// 契约：
/// * `start..end` 是含 overscan 的半开项目区间；
/// * `total_extent`、`leading_extent`、`window_extent` 是逻辑像素尺寸；
/// * 所有字段都是有限、非负值；非有限输入按 0 处理。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VirtualWindow {
    /// 窗口首项下标（含）。
    pub start: usize,
    /// 窗口末项下标（不含）。
    pub end: usize,
    /// 全部项目的总尺寸。
    pub total_extent: f32,
    /// `start` 之前被跳过的尺寸（用于顶部 spacer）。
    pub leading_extent: f32,
    /// 窗口内项目的尺寸（`end - start` 项之和）。
    pub window_extent: f32,
}

impl VirtualWindow {
    /// 窗口内项目数量。
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// 窗口是否为空。
    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// 半开区间 `start..end`。
    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }
}

fn sanitize_extent(value: f32) -> f64 {
    if value.is_finite() && value > 0.0 {
        value as f64
    } else {
        0.0
    }
}

/// 等尺寸项目的虚拟化窗口。
///
/// 输入：`item_count`、固定 `item_extent`、`viewport_extent`、当前 `offset`
/// 与 `overscan` 项数。返回含 overscan 的可见窗口。
///
/// 边界：`item_extent <= 0`、`viewport_extent <= 0` 或 `item_count == 0`
/// 时窗口为空，但仍报告 `total_extent`。
pub fn fixed_virtual_window(
    item_count: usize,
    item_extent: f32,
    viewport_extent: f32,
    offset: f32,
    overscan: usize,
) -> VirtualWindow {
    let extent = sanitize_extent(item_extent);
    let total_f64 = ((item_count as f64) * extent).min(f32::MAX as f64);
    let total_extent = total_f64 as f32;
    let viewport = sanitize_extent(viewport_extent);
    if item_count == 0 || extent <= 0.0 || viewport <= 0.0 {
        return VirtualWindow {
            total_extent,
            ..VirtualWindow::default()
        };
    }

    let max_offset = (total_f64 - viewport).max(0.0);
    let offset = if offset.is_finite() {
        (offset as f64).clamp(0.0, max_offset)
    } else {
        0.0
    };
    let first = ((offset / extent).floor() as usize).min(item_count);
    let last = (((offset + viewport) / extent).ceil() as usize)
        .min(item_count)
        .max(first);
    let start = first.saturating_sub(overscan);
    let end = last.saturating_add(overscan).min(item_count);
    VirtualWindow {
        start,
        end,
        total_extent,
        leading_extent: ((start as f64) * extent) as f32,
        window_extent: (((end - start) as f64) * extent) as f32,
    }
}

/// 变尺寸项目的虚拟化窗口。
///
/// 输入：每项逻辑像素尺寸切片、视口尺寸、当前 `offset` 与 `overscan` 项数。
/// 非有限/负尺寸按 0 处理，总尺寸钳制到 `f32::MAX` 以内。内部构建前缀和并
/// 二分查找窗口，时间复杂度 O(n)，单次布局避免重复扫描。
pub fn variable_virtual_window(
    item_extents: &[f32],
    viewport_extent: f32,
    offset: f32,
    overscan: usize,
) -> VirtualWindow {
    let count = item_extents.len();
    let mut prefix = Vec::with_capacity(count + 1);
    prefix.push(0.0f64);
    let mut sum = 0.0f64;
    for &extent in item_extents {
        sum += sanitize_extent(extent);
        prefix.push(sum.min(f32::MAX as f64));
    }
    let total_f64 = *prefix.last().unwrap_or(&0.0);
    let total_extent = total_f64 as f32;
    let viewport = sanitize_extent(viewport_extent);
    if count == 0 || total_f64 <= 0.0 || viewport <= 0.0 {
        return VirtualWindow {
            total_extent,
            ..VirtualWindow::default()
        };
    }

    let max_offset = (total_f64 - viewport).max(0.0);
    let offset = if offset.is_finite() {
        (offset as f64).clamp(0.0, max_offset)
    } else {
        0.0
    };
    let ends = &prefix[1..];
    let first = ends.partition_point(|&end| end <= offset).min(count);
    let visible_end = offset + viewport;
    let fully = ends.partition_point(|&end| end <= visible_end);
    let last = if fully < count { fully + 1 } else { count }.max(first);
    let start = first.saturating_sub(overscan).min(count);
    let end = last.saturating_add(overscan).min(count);
    VirtualWindow {
        start,
        end,
        total_extent,
        leading_extent: prefix[start] as f32,
        window_extent: (prefix[end] - prefix[start]) as f32,
    }
}

/// 滚动容器：默认按竖向滚动测量子节点，也可显式启用水平滚动。
pub struct ScrollView {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称。
    label: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    kids: Vec<Box<dyn Widget>>,
    bar: Scrollbar,
    hbar: Scrollbar,
    /// 当前垂直滚动偏移（像素，0 = 顶部）。
    offset: f32,
    /// 当前水平滚动偏移（像素，0 = 左缘）。
    offset_x: f32,
    /// 内容自然宽度（measure 时得到）。
    content_w: f32,
    /// 内容总高度（measure 时得到）。
    content_h: f32,
    viewport: Rect,
    /// 视口（去掉滚动条）。
    inner: Rect,
    item: FlexItem,
    /// 是否显示滚动条（内容不足时自动隐藏）。
    show_bar: bool,
    /// 是否显示水平滚动条。
    show_hbar: bool,
    /// 是否允许水平滚动并按内容自然宽度测量。
    horizontal_scroll: bool,
    /// 粘底：内容变高时自动跟到最底（聊天/日志场景）。
    stick_to_bottom: bool,
    /// 粘底是否处于激活状态：用户上滚后失效，回到底部自动重新激活。
    stick_armed: bool,
    /// 显式滚动锚点：该后代控件的屏幕位置在内容上方变化时保持不变。
    scroll_anchor_id: Option<String>,
    /// 上一次布局时锚点在内容坐标系中的 y（用于检测上方内容变化）。
    anchor_content_y: Option<f32>,
    /// 最近一次布局的 DPI 缩放；滚动条宽度、行步长使用同一口径。
    scale: f32,
    focused: bool,
    focus_visible: bool,
    /// 整个滚动容器是否禁用（含滚动条）。
    disabled: bool,
}

impl ScrollView {
    /// 新建滚动容器：单个子节点 + 右侧自动出现的滚动条。
    ///
    /// 输入：`id`（树内唯一，滚动条 id 为 `{id}.bar`）、`child`（内容）。
    /// 返回：未挂载的容器，`offset = 0`。
    /// 副作用：无（滚动条是子组件，随容器一起挂载/卸载）。
    pub fn new(id: impl Into<String>, child: Box<dyn Widget>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            bar: Scrollbar::new(format!("{id}.bar"), id.clone()),
            hbar: Scrollbar::new_horizontal(format!("{id}.hbar"), id.clone()),
            label: String::new(),
            id,
            key,
            kids: vec![child],
            offset: 0.0,
            offset_x: 0.0,
            content_w: 0.0,
            content_h: 0.0,
            viewport: Rect::ZERO,
            inner: Rect::ZERO,
            item: FlexItem::default(),
            show_bar: true,
            show_hbar: false,
            horizontal_scroll: false,
            stick_to_bottom: false,
            stick_armed: false,
            scroll_anchor_id: None,
            anchor_content_y: None,
            scale: 1.0,
            focused: false,
            focus_visible: false,
            disabled: false,
        }
    }

    /// 启用/关闭水平滚动。
    ///
    /// 关闭时保持原有竖向滚动契约：内容按视口宽度约束测量，文字可正常换行。
    /// 启用后内容按自然宽度测量，超出视口的部分通过水平滚动查看。
    pub fn horizontal_scroll(mut self, enabled: bool) -> Self {
        self.horizontal_scroll = enabled;
        if !enabled {
            self.offset_x = 0.0;
        }
        self
    }

    /// 运行时启用/关闭水平滚动。返回配置是否发生变化。
    pub fn set_horizontal_scroll(&mut self, enabled: bool) -> bool {
        if self.horizontal_scroll == enabled {
            return false;
        }
        self.horizontal_scroll = enabled;
        if !enabled {
            self.offset_x = 0.0;
        }
        true
    }

    /// 是否启用了水平滚动。
    pub fn is_horizontal_scroll(&self) -> bool {
        self.horizontal_scroll
    }

    /// 开启/关闭粘底；开启时立即滚到最底并激活粘底。
    pub fn set_stick_to_bottom(&mut self, on: bool) -> bool {
        if self.stick_to_bottom == on {
            return false;
        }
        self.stick_to_bottom = on;
        self.stick_armed = on;
        if on {
            // 开启时直接贴到底（不管之前在哪）
            self.offset = self.max_offset();
        }
        true
    }

    /// 构造期开启粘底。
    pub fn stick_to_bottom(mut self, on: bool) -> Self {
        self.stick_to_bottom = on;
        self.stick_armed = on;
        self
    }

    /// 是否已经在最底部（容差 0.5px）。
    pub fn is_at_bottom(&self) -> bool {
        self.offset >= self.max_offset() - 0.5
    }

    /// 滚到最底部（并重新激活粘底）。返回是否真的改变了偏移。
    pub fn scroll_to_end(&mut self) -> bool {
        self.stick_armed = true;
        let end = self.max_offset();
        self.set_offset(end)
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置 flex 伸缩参数（滚动容器常用 `FlexItem::fill()`）。
    ///
    /// 返回：自身。副作用：无。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 禁用整个滚动容器（含内部滚动条）。
    ///
    /// 禁用后：不进入 Tab 顺序、不响应滚轮/精确滚动/键盘/无障碍动作，
    /// 内部滚动条也不能拖拽；语义 `disabled=true`。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.bar.set_disabled(disabled);
        self.hbar.set_disabled(disabled);
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.bar.dragging = false;
            self.hbar.dragging = false;
            self.bar.hovered = false;
            self.hbar.hovered = false;
        }
        self
    }

    /// 运行时切换禁用状态；返回 `true` 表示状态发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        self.bar.set_disabled(disabled);
        self.hbar.set_disabled(disabled);
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.bar.dragging = false;
            self.hbar.dragging = false;
            self.bar.hovered = false;
            self.hbar.hovered = false;
        }
        true
    }

    /// 当前滚动偏移（像素，往下的距离）。
    ///
    /// 返回：`0..=max_offset()`；内容不足一屏时恒为 0。副作用：无。
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// 当前水平滚动偏移（像素，向右的距离）。
    pub fn offset_x(&self) -> f32 {
        self.offset_x
    }

    /// 最近一次测量得到的内容自然宽度。
    pub fn content_width(&self) -> f32 {
        self.content_w
    }

    /// 以统一滚动增量滚动；`delta.y > 0` 向顶部滚动（与 `UiEvent::Wheel` 同向）。
    ///
    /// 返回是否真的改变了偏移；到达边界或增量无效时返回 `false`，
    /// 调用方/事件路由据此放行给外层滚动容器（scroll chaining）。
    pub fn scroll_by(&mut self, delta: ScrollDelta, _source: ScrollSource) -> bool {
        let scale = crate::normalized_scale(self.scale);
        let dx = if delta.x.is_finite() {
            delta.x * scale
        } else {
            0.0
        };
        let dy = if delta.y.is_finite() {
            delta.y * scale
        } else {
            0.0
        };
        if dx == 0.0 && dy == 0.0 {
            return false;
        }
        let moved_x = if dx == 0.0 {
            false
        } else {
            self.set_offset_x(self.offset_x - dx)
        };
        let moved_y = if dy == 0.0 {
            false
        } else {
            self.set_offset(self.offset - dy)
        };
        moved_x || moved_y
    }

    /// 以指定来源滚动到绝对偏移（自动钳制到 `0..=max_offset()`）。
    pub fn scroll_to_offset(&mut self, offset: f32, _source: ScrollSource) -> bool {
        if !offset.is_finite() {
            return false;
        }
        self.set_offset(offset)
    }

    /// 以指定来源横向滚动到绝对偏移（自动钳制到 `0..=max_offset_x()`）。
    pub fn scroll_to_offset_x(&mut self, offset: f32, _source: ScrollSource) -> bool {
        if !offset.is_finite() {
            return false;
        }
        self.set_offset_x(offset)
    }

    /// 设置显式滚动锚点（后代控件 id）。
    ///
    /// 后续布局中若锚点上方内容高度变化，`ScrollView` 会自动调整 `offset`
    /// 以保持锚点在视口中的位置稳定。`None` 清除锚点。
    pub fn set_scroll_anchor(&mut self, widget_id: Option<String>) -> bool {
        if self.scroll_anchor_id == widget_id {
            return false;
        }
        self.scroll_anchor_id = widget_id;
        self.anchor_content_y = None;
        true
    }

    /// 构造期设置滚动锚点。
    pub fn anchor_to(mut self, widget_id: impl Into<String>) -> Self {
        let id = widget_id.into();
        if self.scroll_anchor_id.as_deref() != Some(id.as_str()) {
            self.scroll_anchor_id = Some(id);
            self.anchor_content_y = None;
        }
        self
    }

    /// 当前滚动锚点的控件 id。
    pub fn scroll_anchor_id(&self) -> Option<&str> {
        self.scroll_anchor_id.as_deref()
    }

    /// 按当前偏移/视口计算等尺寸项目的虚拟化窗口。
    pub fn virtual_window(
        &self,
        item_count: usize,
        item_extent: f32,
        overscan: usize,
    ) -> VirtualWindow {
        let scale = crate::normalized_scale(self.scale);
        fixed_virtual_window(
            item_count,
            item_extent,
            self.inner.h / scale,
            self.offset / scale,
            overscan,
        )
    }

    /// 按当前偏移/视口返回等尺寸项目的可见下标区间（含 `overscan`）。
    pub fn visible_item_range(
        &self,
        item_count: usize,
        item_extent: f32,
        overscan: usize,
    ) -> Range<usize> {
        self.virtual_window(item_count, item_extent, overscan)
            .range()
    }

    /// 伴随滚动条的 id（`{容器 id}.bar`）。
    ///
    /// 内容实际溢出、竖向滚动条可见时，该 id 会作为 `ScrollView` 的无障碍
    /// 虚拟子节点出现，支持 `step(delta)` 与 `set_value(value)` 动作，外部工具
    /// 可通过快照 `query` 并 `dispatch_to` 该 id 驱动滚动；不可见时不导出。
    ///
    /// 返回：借用字符串。副作用：无。
    pub fn bar_id(&self) -> &str {
        &self.bar.id
    }

    /// 伴随水平滚动条的 id（`{容器 id}.hbar`）。
    ///
    /// 仅当启用水平滚动且内容实际溢出时，作为虚拟无障碍节点导出；动作契约
    /// 与 [`Self::bar_id`] 相同。
    pub fn horizontal_bar_id(&self) -> &str {
        &self.hbar.id
    }

    /// 虚拟无障碍节点 id 对应的滚动条方向。
    fn virtual_bar_orientation(&self, target: &str) -> Option<BarOrientation> {
        if target == self.bar.id {
            Some(BarOrientation::Vertical)
        } else if target == self.hbar.id {
            Some(BarOrientation::Horizontal)
        } else {
            None
        }
    }

    fn bar_for(&self, orientation: BarOrientation) -> &Scrollbar {
        match orientation {
            BarOrientation::Vertical => &self.bar,
            BarOrientation::Horizontal => &self.hbar,
        }
    }

    /// 滚动条当前偏移与最大偏移（像素）。
    fn bar_axis_metrics(&self, orientation: BarOrientation) -> (f32, f32) {
        match orientation {
            BarOrientation::Vertical => (self.offset, self.max_offset()),
            BarOrientation::Horizontal => (self.offset_x, self.max_offset_x()),
        }
    }

    /// 把可见滚动条导出为无障碍虚拟节点；隐藏或尚未布局时返回 None。
    fn virtual_bar_node(&self, orientation: BarOrientation) -> Option<NodeInfo> {
        let bar = self.bar_for(orientation);
        if !bar.visible || bar.rect.is_empty() {
            return None;
        }
        let (offset, max) = self.bar_axis_metrics(orientation);
        let step = 48.0 * crate::normalized_scale(self.scale);
        let mut semantics = Semantics::default()
            .exposed(true)
            .label("scrollbar")
            .disabled(self.disabled)
            .value(format!("{offset}"))
            .value_range(0.0, max.max(0.0) as f64)
            .value_step(step as f64)
            .orientation(match orientation {
                BarOrientation::Vertical => Axis::Vertical,
                BarOrientation::Horizontal => Axis::Horizontal,
            })
            .state(
                "orientation",
                match orientation {
                    BarOrientation::Vertical => "vertical",
                    BarOrientation::Horizontal => "horizontal",
                },
            )
            .state("offset", offset)
            .state("max_offset", max.max(0.0));
        if !self.disabled {
            semantics = semantics
                .action_spec_named("step", InputKind::Number, "delta")
                .action_spec_named("set_value", InputKind::Number, "value");
        }
        Some(NodeInfo {
            id: bar.id.clone(),
            rect: bar.rect,
            role: Role::SCROLLBAR,
            focused: false,
            children: Vec::new(),
            active_descendant: None,
            semantics,
        })
    }

    /// 校验虚拟滚动条目标并返回其方向；禁用或隐藏时失败闭合。
    fn exported_bar_orientation(&self, target: &str) -> Option<BarOrientation> {
        let orientation = self.virtual_bar_orientation(target)?;
        let bar = self.bar_for(orientation);
        (!self.disabled && bar.visible && !bar.rect.is_empty()).then_some(orientation)
    }

    fn max_offset(&self) -> f32 {
        (self.content_h - self.inner.h).max(0.0)
    }

    fn max_offset_x(&self) -> f32 {
        if self.horizontal_scroll {
            (self.content_w - self.inner.w).max(0.0)
        } else {
            0.0
        }
    }

    fn set_offset(&mut self, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let clamped = value.clamp(0.0, self.max_offset());
        if (clamped - self.offset).abs() < 0.01 {
            return false;
        }
        self.offset = clamped;
        // 用户（或代码）改了偏移：只有停在底部时才继续粘底。
        self.stick_armed = self.is_at_bottom();
        true
    }

    fn set_offset_x(&mut self, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let clamped = value.clamp(0.0, self.max_offset_x());
        if (clamped - self.offset_x).abs() < 0.01 {
            return false;
        }
        self.offset_x = clamped;
        true
    }

    fn content_constraints(&self, c: Constraints) -> Constraints {
        if self.horizontal_scroll {
            Constraints {
                min: Size::new(0.0, 0.0),
                max: Size::new(f32::INFINITY, f32::INFINITY),
                unbounded: y901_ui::Axis2::BOTH,
            }
        } else {
            Constraints::unbounded_main(y901_ui::Axis::Vertical, c.max)
        }
    }

    fn content_layout_width(&self) -> f32 {
        if self.horizontal_scroll {
            self.content_w.max(self.inner.w)
        } else {
            self.inner.w
        }
    }

    fn content_rect(&self) -> Rect {
        Rect::new(
            self.inner.x - self.offset_x,
            self.inner.y - self.offset,
            self.content_layout_width(),
            self.content_h,
        )
    }

    /// 转发到内部滚动条（轨道/滑块颜色、宽度、圆角）。
    pub fn set_bar_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        let vertical = self.bar.set_style(style);
        let horizontal = self.hbar.set_style(style);
        vertical || horizontal
    }
}

/// 滚动容器跨整树重建时保留的内部状态。
///
/// `stick_armed` 与 `stick_to_bottom` 一起保存：用户上滚后粘底会暂时失效，
/// 只恢复配置而不恢复激活态会让重建后的视图错误地跳回底部。
/// 两个滚动条的活动拖拽也随状态迁移，以便活动指针捕获下的手势继续消费移动与松手。
struct ScrollViewState {
    offset: f32,
    offset_x: f32,
    horizontal_scroll: bool,
    stick_to_bottom: bool,
    stick_armed: bool,
    scroll_anchor_id: Option<String>,
    vertical_dragging: bool,
    horizontal_dragging: bool,
}

impl Widget for ScrollView {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role("scroll_view")
    }

    /// **内容溢出时才可聚焦**（浏览器同款规则）。
    ///
    /// 为什么需要：纯静态内容的滚动容器里没有任何可聚焦子控件 —— 不把自己放进 Tab 序，
    /// 键盘用户连"把焦点给这个滚动区"都做不到，进而用不了刚加的键盘滚动。
    /// 内容装得下时**不占** Tab 停靠点，免得 Tab 序列里多出一堆没用的落点。
    fn focusable(&self) -> bool {
        !self.disabled && (self.show_bar || self.show_hbar)
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.kids
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        // **结构性容器：子节点槽位固定（恰好 1 个内容节点）**。
        //
        // 为什么返回 `None`：`UiTree::add_node` / `remove_node` 会走这条路径。
        // 允许外部增删会破坏不变量 —— 删掉唯一子节点后 `measure`/`arrange` 里的
        // `kids[0]` 直接越界 panic；加第二个子节点则永远不会被布局（静默无效）。
        // 返回 `None` 让这些接口**干净地失败**（返回 false），而不是留下坏状态。
        //
        // 换内容请整棵替换 Scroll，或改内容控件自身的状态。
        None
    }

    /// 框架内部只读遍历仍可下钻（`node_at_mut` / `render_pass` 需要）。
    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.kids)
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        [BarOrientation::Vertical, BarOrientation::Horizontal]
            .into_iter()
            .filter_map(|orientation| self.virtual_bar_node(orientation))
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        let orientation = self.virtual_bar_orientation(target)?;
        let bar = self.bar_for(orientation);
        (bar.visible && !bar.rect.is_empty()).then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let orientation = self.exported_bar_orientation(target)?;
        let UiEvent::Action { name, args } = event else {
            return None;
        };
        let (offset, max) = self.bar_axis_metrics(orientation);
        let step = 48.0 * crate::normalized_scale(self.scale);
        let target_offset = match name.as_str() {
            "step" => {
                let delta = args.get("delta")?.as_f64()?;
                if !delta.is_finite() {
                    return None;
                }
                let delta = delta.clamp(f32::MIN as f64, f32::MAX as f64) as f32;
                (offset + delta * step).clamp(0.0, max)
            }
            "set_value" => {
                let value = args.get("value")?.as_f64()?;
                if !value.is_finite() {
                    return None;
                }
                let value = value.clamp(f32::MIN as f64, f32::MAX as f64) as f32;
                value.clamp(0.0, max)
            }
            _ => return None,
        };
        if (target_offset - offset).abs() < 0.01 {
            return None;
        }
        Some(match orientation {
            BarOrientation::Vertical => UiEvent::Action {
                name: "scroll_to".to_string(),
                args: Json::obj().set("y", target_offset as f64),
            },
            BarOrientation::Horizontal => UiEvent::Action {
                name: "scroll_to_x".to_string(),
                args: Json::obj().set("x", target_offset as f64),
            },
        })
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        c: Constraints,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = crate::normalized_scale(metrics.scale());
        // 默认只放开竖向主轴，保留视口宽度约束供文字正常换行；
        // 显式启用水平滚动后改为自然宽高测量。
        // （`kids` 正常恰好 1 个；这里用 `first_mut` 而不是 `[0]`，
        //   把"不变量被破坏"从 panic 降级成"内容高度为 0"。）
        let content_constraints = self.content_constraints(c);
        let content = match self.kids.first_mut() {
            Some(kid) => cache.measure(kid.as_mut(), metrics, content_constraints),
            None => Size::ZERO,
        };
        self.content_w = content.w;
        self.content_h = content.h;
        // 视口自身取父容器给的尺寸
        let preferred_w = if c.max.w.is_finite() {
            content.w.min(c.max.w)
        } else {
            content.w
        };
        let preferred_h = if c.max.h.is_finite() {
            c.max.h
        } else {
            content.h
        };
        c.constrain(Size::new(preferred_w, preferred_h))
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        c: Constraints,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let content_w = self.content_w;
        let content_h = self.content_h;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.measure(metrics, c, cache)
        }));
        self.content_w = content_w;
        self.content_h = content_h;
        match result {
            Ok(size) => size,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.scale = crate::normalized_scale(metrics.scale());
        self.viewport = rect;
        let bar_w = BAR_WIDTH * self.scale;
        let mut show_bar = self.content_h > rect.h + 0.5;
        let mut inner_w = (rect.w - if show_bar { bar_w } else { 0.0 }).max(0.0);
        let mut show_hbar = self.horizontal_scroll && self.content_w > inner_w + 0.5;
        let inner_h = (rect.h - if show_hbar { bar_w } else { 0.0 }).max(0.0);
        if !show_bar && self.content_h > inner_h + 0.5 {
            show_bar = true;
            inner_w = (rect.w - bar_w).max(0.0);
        }
        show_hbar = self.horizontal_scroll && self.content_w > inner_w + 0.5;
        let inner_h = (rect.h - if show_hbar { bar_w } else { 0.0 }).max(0.0);
        self.show_bar = show_bar;
        self.show_hbar = show_hbar;
        self.inner = Rect::new(rect.x, rect.y, inner_w, inner_h);

        // **滚动条出现后要按更窄的宽度重新量一次内容**。
        //
        // 为什么：`measure` 是按"没有滚动条"的宽度量的，而 `arrange` 让内容少 10px。
        // 依赖宽度的内容（`TextLabel::wrap` 按可用宽度重新折行）会因此**变高**，
        // 但 `max_offset` 用的是旧的 `content_h` —— 最后一段永远滚不到。
        // 代价可接受：约束不变时 `cache.measure` 直接命中，只有宽度真的变了才重测。
        if self.show_bar && !self.horizontal_scroll {
            if let Some(kid) = self.kids.first_mut() {
                let again = cache.measure(
                    kid.as_mut(),
                    metrics,
                    Constraints::unbounded_main(y901_ui::Axis::Vertical, self.inner.size()),
                );
                self.content_w = again.w;
                self.content_h = again.h;
            }
        }

        // **先把偏移算成"本帧最终值"，再摆内容**。
        //
        // 旧实现分两步：先钳制 → 摆内容 → 再处理粘底。粘底那一步会**在摆完内容之后**
        // 改 `offset`，于是同一帧里"子节点位置"和"offset()"各说各话：
        //
        // ```text
        // 流式追加一行（粘底开着）：
        //   摆内容用 offset=300 → 再把 offset 推到 360
        //   子节点按 300 摆好 → 最后 60px 落到视口外 → 下一帧才跳上来
        // ```
        //
        // 表现就是"流式输出时画面一顿一顿地跳"。这是 `arrange` 的同一类错误：
        // 凡是会影响子节点位置的状态，都必须在 `kid.arrange(...)` **之前**定稿。
        self.offset = self.offset.clamp(0.0, self.max_offset());
        self.offset_x = self.offset_x.clamp(0.0, self.max_offset_x());
        if self.stick_to_bottom {
            if self.stick_armed {
                // 内容变高后跟到最底。
                self.offset = self.max_offset();
            } else if self.is_at_bottom() {
                // 用户上滚过 → `stick_armed = false`；回到底部后自动重新激活。
                self.stick_armed = true;
            }
        }

        // 内容坐标系：子节点按未滚动的绝对高度排，屏幕位置靠平移得到
        let content_rect = self.content_rect();
        if let Some(kid) = self.kids.first_mut() {
            kid.arrange(content_rect, metrics, cache);
        }

        // 滚动锚定：锚点在内容坐标系里的 y 只会在其上方内容变化时改变。
        // 保持它在视口中的位置不变，需要把该变化量补偿进 offset，并用新
        // offset 再摆一次内容（这次重排不影响内容坐标，只改变屏幕平移）。
        let anchor_y = self.scroll_anchor_id.as_deref().and_then(|id| {
            self.kids
                .first()
                .and_then(|kid| find_widget_rect(kid.as_ref(), id))
                .map(|anchor| anchor.y - (self.inner.y - self.offset))
        });
        match anchor_y {
            Some(content_y) => {
                let previous = self.anchor_content_y.replace(content_y);
                if let Some(previous) = previous {
                    let delta = content_y - previous;
                    if !(self.stick_to_bottom && self.stick_armed) && delta.abs() > 0.01 {
                        let adjusted = (self.offset + delta).clamp(0.0, self.max_offset());
                        if (adjusted - self.offset).abs() > 0.01 {
                            self.offset = adjusted;
                            if self.stick_to_bottom {
                                self.stick_armed = self.is_at_bottom();
                            }
                            let content_rect = self.content_rect();
                            if let Some(kid) = self.kids.first_mut() {
                                kid.arrange(content_rect, metrics, cache);
                            }
                        }
                    }
                }
            }
            None => self.anchor_content_y = None,
        }

        // 同步滚动条几何
        self.bar.scale = self.scale;
        self.bar.arrange_at(
            Rect::new(rect.right() - bar_w, rect.y, bar_w, self.inner.h),
            if self.content_h > 0.0 {
                (self.inner.h / self.content_h).min(1.0)
            } else {
                1.0
            },
            if self.max_offset() > 0.0 {
                self.offset / self.max_offset()
            } else {
                0.0
            },
            self.show_bar,
        );
        self.hbar.scale = self.scale;
        self.hbar.arrange_at(
            Rect::new(rect.x, rect.bottom() - bar_w, self.inner.w, bar_w),
            if self.content_w > 0.0 {
                (self.inner.w / self.content_w).min(1.0)
            } else {
                1.0
            },
            if self.max_offset_x() > 0.0 {
                self.offset_x / self.max_offset_x()
            } else {
                0.0
            },
            self.show_hbar,
        );
    }

    fn rect(&self) -> Rect {
        self.viewport
    }

    /// 向下转型：运行时调 `scroll_to_end` / `set_stick_to_bottom` 的唯一路径。
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(ScrollViewState {
            offset: self.offset,
            offset_x: self.offset_x,
            horizontal_scroll: self.horizontal_scroll,
            stick_to_bottom: self.stick_to_bottom,
            stick_armed: self.stick_armed,
            scroll_anchor_id: self.scroll_anchor_id.clone(),
            vertical_dragging: self.bar.dragging,
            horizontal_dragging: self.hbar.dragging,
        }))
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<ScrollViewState>() else {
            return;
        };
        let ScrollViewState {
            offset,
            offset_x,
            horizontal_scroll,
            stick_to_bottom,
            stick_armed,
            scroll_anchor_id,
            vertical_dragging,
            horizontal_dragging,
        } = *state;
        // 新树尚未 measurement/arrange，此时没有 content_h/inner.h 可用于
        // `set_offset` 的钳制；直接恢复，下一次 arrange 会按新内容高度收敛。
        self.offset = if offset.is_finite() {
            offset.max(0.0)
        } else {
            0.0
        };
        self.offset_x = if offset_x.is_finite() {
            offset_x.max(0.0)
        } else {
            0.0
        };
        self.horizontal_scroll = horizontal_scroll;
        self.stick_to_bottom = stick_to_bottom;
        self.stick_armed = stick_armed;
        self.scroll_anchor_id = scroll_anchor_id;
        self.bar.dragging = vertical_dragging;
        self.hbar.dragging = horizontal_dragging;
        self.anchor_content_y = None;
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    /// 只裁剪内容子节点，不裁剪容器自身。
    ///
    /// 竖向/横向滚动条画在 `viewport` 内、内容视口之外；若用 `clip()` 把整个
    /// 容器裁到 `inner`，树级命中测试会连同滚动条一起排除，真实窗口里滚动条
    /// 永远点不到。这里把裁剪下放给子节点，既保住内容裁剪，也保留滚动条命中区。
    fn children_clip(&self, _cell_rect: Rect) -> Option<Rect> {
        Some(self.inner)
    }

    fn pointer_capture_lost(&mut self) {
        self.bar.dragging = false;
        self.hbar.dragging = false;
        self.bar.hovered = false;
        self.hbar.hovered = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            if self.disabled && *focused {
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
        // 三阶段意味着祖先会被调用两次（Capture + Bubble）。
        // 滚动是"响应"而非"拦截"，只在非捕获阶段处理，否则会滚两倍。
        if ctx.phase == y901_ui::EventPhase::Capture {
            return EventResult::Ignored;
        }
        match event {
            // 滚动条：按下即捕获，拖拽换算比例
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.show_bar && self.bar.rect.contains(*pos) => {
                ctx.set_pointer_capture(self.id.clone());
                self.bar.dragging = true;
                let ratio = self.bar.start_ratio_at(pos.y);
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.show_hbar && self.hbar.rect.contains(*pos) => {
                ctx.set_pointer_capture(self.id.clone());
                self.hbar.dragging = true;
                let ratio = self.hbar.start_ratio_at_x(pos.x);
                if self.set_offset_x(ratio * self.max_offset_x()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseMove { pos } if self.bar.dragging => {
                let ratio = self.bar.start_ratio_at(pos.y);
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseMove { pos } if self.hbar.dragging => {
                let ratio = self.hbar.start_ratio_at_x(pos.x);
                if self.set_offset_x(ratio * self.max_offset_x()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.bar.dragging || self.hbar.dragging => {
                self.bar.dragging = false;
                self.hbar.dragging = false;
                self.bar.hovered = self.show_bar && self.bar.rect.contains(*pos);
                self.hbar.hovered = self.show_hbar && self.hbar.rect.contains(*pos);
                ctx.release_pointer_capture();
                EventResult::Redraw
            }
            UiEvent::MouseLeave => {
                let was_hovered = self.bar.hovered || self.hbar.hovered;
                self.bar.hovered = false;
                self.hbar.hovered = false;
                if was_hovered {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseMove { pos } if self.show_bar || self.show_hbar => {
                let was_bar = self.bar.hovered;
                let was_hbar = self.hbar.hovered;
                self.bar.hovered = self.show_bar && self.bar.rect.contains(*pos);
                self.hbar.hovered = self.show_hbar && self.hbar.rect.contains(*pos);
                let changed = was_bar != self.bar.hovered || was_hbar != self.hbar.hovered;
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Wheel { pos, delta, mods } => {
                if !self.inner.contains(*pos) {
                    return EventResult::Ignored;
                }
                let step = *delta / 120.0 * 48.0;
                let delta = if mods.shift {
                    if !self.horizontal_scroll {
                        return EventResult::Ignored;
                    }
                    ScrollDelta::new(step, 0.0)
                } else {
                    ScrollDelta::vertical(step)
                };
                if self.scroll_by(delta, ScrollSource::Wheel) {
                    EventResult::Relayout
                } else {
                    // 已经到顶/到底：不消费滚轮，让父级滚动容器继续滚动（scroll chaining）。
                    EventResult::Ignored
                }
            }
            UiEvent::Scroll { pos, delta, source } => {
                if !self.inner.contains(*pos) {
                    return EventResult::Ignored;
                }
                if self.scroll_by(*delta, *source) {
                    EventResult::Relayout
                } else {
                    // 精确输入（触摸/触控板）在边界同样放行，支持嵌套滚动链。
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args } if name == "scroll_to_ratio" => {
                let Some(ratio) = crate::action_arg_finite_f32(args, "ratio") else {
                    return EventResult::Ignored;
                };
                let ratio = ratio.clamp(0.0, 1.0);
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "scroll_to_x" => {
                let Some(x) = crate::action_arg_finite_f32(args, "x") else {
                    return EventResult::Ignored;
                };
                if self.set_offset_x(x) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "scroll_to_ratio_x" => {
                let Some(ratio) = crate::action_arg_finite_f32(args, "ratio") else {
                    return EventResult::Ignored;
                };
                let ratio = ratio.clamp(0.0, 1.0);
                if self.set_offset_x(ratio * self.max_offset_x()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "scroll_to" => {
                let Some(y) = crate::action_arg_finite_f32(args, "y") else {
                    return EventResult::Ignored;
                };
                if self.set_offset(y) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            // **键盘滚动**：`PageUp/PageDown`（一屏）、`Home/End`（到顶/到底）、`↑/↓`（一行）。
            //
            // 为什么必须有：这是一个"内容比视口高"的容器，而在此之前它**完全不响应键盘** ——
            // 纯静态内容的页面（只有 TextLabel/Image）没有任何可聚焦子控件，
            // 键盘用户**根本滚不动**，等于用不了这块界面。
            //
            // 与滚轮同一套放行规则：滚不动就 `Ignored`（滚动链），让外层容器接管。
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers }
                if *modifiers == y901_ui::Modifiers::default() =>
            {
                use y901_ui::Key;
                let line = 48.0 * self.scale;
                let page = (self.inner.h * 0.9).max(line);
                let changed = match key {
                    Key::PageDown => self.set_offset(self.offset + page),
                    Key::PageUp => self.set_offset(self.offset - page),
                    Key::Home => self.set_offset(0.0),
                    Key::End => self.set_offset(self.max_offset()),
                    Key::Down => self.set_offset(self.offset + line),
                    Key::Up => self.set_offset(self.offset - line),
                    Key::Right if self.horizontal_scroll => self.set_offset_x(self.offset_x + line),
                    Key::Left if self.horizontal_scroll => self.set_offset_x(self.offset_x - line),
                    _ => false,
                };
                if changed {
                    EventResult::Relayout
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let style = ctx.theme().style(Role::PANEL, State::Normal);
        let disabled_alpha = ctx.theme().tokens().disabled_alpha();
        if self.disabled {
            ctx.push_opacity(disabled_alpha);
        }
        ctx.fill_rect(self.viewport, style.bg);
        self.bar.render_bar(ctx);
        self.hbar.render_bar(ctx);
        if self.focused && self.focus_visible && self.focusable() {
            crate::style::paint_focus_ring(ctx, self.inner, 0.0);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            // 名字不再硬编码英文 "scroll"：没设名字就留空（与其它组件同一规矩）。
            .label(self.label.clone())
            .disabled(self.disabled)
            .state("offset", self.offset)
            .state("offset_x", self.offset_x)
            .state("content_height", self.content_h)
            .state("content_width", self.content_w)
            .state("viewport_height", self.inner.h)
            .state("viewport_width", self.inner.w);
        if !self.disabled {
            sem = sem
                .action_spec_named("scroll_to", y901_ui::InputKind::Number, "y")
                .action_spec_named("scroll_to_x", y901_ui::InputKind::Number, "x")
                .action_spec_named("scroll_to_ratio", y901_ui::InputKind::Number, "ratio")
                .action_spec_named("scroll_to_ratio_x", y901_ui::InputKind::Number, "ratio");
        }
        sem
    }
}

fn find_widget_rect(widget: &dyn Widget, id: &str) -> Option<Rect> {
    if widget.id() == id {
        return Some(widget.rect());
    }
    widget
        .children()
        .iter()
        .find_map(|child| find_widget_rect(child.as_ref(), id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarOrientation {
    Vertical,
    Horizontal,
}

/// 滚动条。拖拽时把自己换算成比例交给目标滚动视图。
pub struct Scrollbar {
    pub(crate) id: String,
    // 诊断 API：`target`：ScrollCommand 的目标容器名，仅记录（拆成独立组件前保留）
    // 归类：内部字段 —— `target` 参与滚动目标计算，无直接读取点
    #[allow(dead_code)]
    // 预留 API：当前未接线，留作未来拆分/扩展使用 // 留作把滚动条拆成独立组件时用
    target: String,
    pub(crate) rect: Rect,
    pub(crate) visible: bool,
    /// 滑块占轨道的比例（viewport / content）
    pub(crate) thumb_ratio: f32,
    /// 滑块起点在轨道中的比例
    start_ratio: f32,
    pub(crate) dragging: bool,
    hovered: bool,
    /// 独立使用时的三个量：内容总高 / 视口高 / 当前偏移。
    total: f32,
    viewport: f32,
    offset: f32,
    /// 拖拽回调：参数是换算后的新 offset。
    on_change: Option<Box<dyn FnMut(f32)>>,
    /// 外部注入的滚动条样式（`None` = 走主题）。
    style: Option<crate::style::WidgetStyle>,
    /// 最近一次布局的 DPI 缩放。
    scale: f32,
    orientation: BarOrientation,
    disabled: bool,
}

impl Scrollbar {
    /// 新建独立竖向滚动条（也可以被 `ScrollView` 内部创建）。
    ///
    /// 输入：`id`、`target`（它控制哪个容器的 offset；仅记录，供拆分为独立
    /// 组件时使用）。
    /// 返回：不可见（`visible = false`，等 `arrange_at` 决定）。
    /// 副作用：无。
    pub fn new(id: impl Into<String>, target: impl Into<String>) -> Self {
        Self::with_orientation(id, target, BarOrientation::Vertical)
    }

    pub(crate) fn new_horizontal(id: impl Into<String>, target: impl Into<String>) -> Self {
        Self::with_orientation(id, target, BarOrientation::Horizontal)
    }

    fn with_orientation(
        id: impl Into<String>,
        target: impl Into<String>,
        orientation: BarOrientation,
    ) -> Self {
        Self {
            id: id.into(),
            target: target.into(),
            rect: Rect::ZERO,
            visible: false,
            thumb_ratio: 1.0,
            start_ratio: 0.0,
            dragging: false,
            hovered: false,
            total: 0.0,
            viewport: 0.0,
            offset: 0.0,
            on_change: None,
            style: None,
            scale: 1.0,
            orientation,
            disabled: false,
        }
    }

    /// 禁用滚动条：不响应指针拖拽/悬停，语义 `disabled=true`。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.set_disabled(disabled);
        self
    }

    /// 运行时切换禁用状态；返回 `true` 表示状态发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        if disabled {
            self.dragging = false;
            self.hovered = false;
        }
        true
    }

    /// 是否已禁用。
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    pub(crate) fn set_scale(&mut self, scale: f32) {
        self.scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
    }

    pub(crate) fn arrange_at(
        &mut self,
        rect: Rect,
        thumb_ratio: f32,
        start_ratio: f32,
        visible: bool,
    ) {
        self.rect = rect;
        self.visible = visible;
        self.thumb_ratio = thumb_ratio.clamp(0.05, 1.0);
        // **`start_ratio` 的语义是"滚动进度"（0 = 顶、1 = 底），不是"剩余行程比例"**。
        // 旧实现把它夹到 `1 - thumb_ratio`，于是滚到底也只到 0.9 —— 滑块永远差一截
        // 到不了轨道末端（轨道 100、内容 10 屏时差 7.6px），拖拽也拖不到真正的底部。
        self.start_ratio = start_ratio.clamp(0.0, 1.0);
    }

    pub(crate) fn thumb(&self) -> Rect {
        if self.orientation == BarOrientation::Horizontal {
            let w = (self.rect.w * self.thumb_ratio)
                .max(24.0 * self.scale)
                .min(self.rect.w.max(0.0));
            let travel = (self.rect.w - w).max(0.0);
            let ratio = self.start_ratio.clamp(0.0, 1.0);
            let x = self.rect.x + (travel * ratio).clamp(0.0, travel);
            let inset = 2.0 * self.scale;
            let h = (self.rect.h - inset * 2.0)
                .max(2.0 * self.scale)
                .min(self.rect.h.max(0.0));
            return Rect::new(x, self.rect.y + inset, w, h);
        }
        // **下限与位置夹紧必须用同一个高度**。
        // 旧实现：滑块高取 `max(比例高, 24)`，但位置用 `start_ratio`（按**比例**夹到
        // `1 - thumb_ratio`）算 —— 轨道 100、内容 10 屏时 `start_ratio` 最大 0.9，
        // 滑块实际高 24 → 底边 = 0.9 × (100-24) + 24 = 92.4，**差 7.6px 到不了底**；
        // 轨道比 24 还矮时滑块会直接画出轨道外。
        let h = (self.rect.h * self.thumb_ratio)
            .max(24.0 * self.scale)
            .min(self.rect.h.max(0.0));
        let travel = (self.rect.h - h).max(0.0);
        // 把"比例位置"换算成"该比例下恰好贴底的像素位置"，再用像素夹紧保证不越界。
        let ratio = self.start_ratio.clamp(0.0, 1.0);
        let y = self.rect.y + (travel * ratio).clamp(0.0, travel);
        let inset = 2.0 * self.scale;
        Rect::new(
            self.rect.x + inset,
            y,
            (self.rect.w - inset * 2.0)
                .max(2.0 * self.scale)
                .min(self.rect.w.max(0.0)),
            h,
        )
    }

    pub(crate) fn ratio_at(&self, y: f32) -> f32 {
        if self.rect.h <= 0.0 {
            return 0.0;
        }
        ((y - self.rect.y) / self.rect.h).clamp(0.0, 1.0)
    }

    pub(crate) fn ratio_at_x(&self, x: f32) -> f32 {
        if self.rect.w <= 0.0 {
            return 0.0;
        }
        ((x - self.rect.x) / self.rect.w).clamp(0.0, 1.0)
    }

    pub(crate) fn start_ratio_at(&self, y: f32) -> f32 {
        if self.rect.h <= 0.0 {
            return 0.0;
        }
        let visual_ratio = (self.thumb().h / self.rect.h).clamp(0.0, 1.0);
        let travel_ratio = 1.0 - visual_ratio;
        if travel_ratio <= 0.0 {
            0.0
        } else {
            ((self.ratio_at(y) - visual_ratio * 0.5) / travel_ratio).clamp(0.0, 1.0)
        }
    }

    pub(crate) fn start_ratio_at_x(&self, x: f32) -> f32 {
        if self.rect.w <= 0.0 {
            return 0.0;
        }
        let visual_ratio = (self.thumb().w / self.rect.w).clamp(0.0, 1.0);
        let travel_ratio = 1.0 - visual_ratio;
        if travel_ratio <= 0.0 {
            0.0
        } else {
            ((self.ratio_at_x(x) - visual_ratio * 0.5) / travel_ratio).clamp(0.0, 1.0)
        }
    }
}

impl Scrollbar {
    /// 注入滚动条样式（轨道色/滑块色/宽度/圆角）。
    pub fn set_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        if self.style == style {
            return false;
        }
        self.style = style;
        true
    }

    pub(crate) fn render_bar(&self, ctx: &mut dyn RenderCtx) {
        if !self.visible {
            return;
        }
        let state = if self.disabled {
            State::Disabled
        } else if self.dragging {
            State::Pressed
        } else if self.hovered {
            State::Hovered
        } else {
            State::Normal
        };
        let track = ctx.theme().style(Role("scrollbar"), State::Disabled).bg;
        let thumb = ctx.theme().style(Role("scrollbar"), state).bg;
        match self.style {
            Some(s) => {
                let track_color = s.bar_track.unwrap_or(track);
                let thumb_full = self.thumb();
                let thumb_color = s.bar_thumb.unwrap_or(thumb);
                match self.orientation {
                    BarOrientation::Vertical => {
                        // 宽度：有注入就紧贴右侧画指定宽度（不改布局）
                        let w = if s.bar_width > 0.0 {
                            s.bar_width.min(self.rect.w)
                        } else {
                            self.rect.w
                        };
                        let x = self.rect.right() - w;
                        let track_rect = Rect::new(x, self.rect.y, w, self.rect.h);
                        ctx.fill_round_rect(track_rect, track_color, s.bar_radius);
                        let thumb_rect = Rect::new(x, thumb_full.y, w, thumb_full.h);
                        ctx.fill_round_rect(thumb_rect, thumb_color, s.bar_radius);
                    }
                    BarOrientation::Horizontal => {
                        let h = if s.bar_width > 0.0 {
                            s.bar_width.min(self.rect.h)
                        } else {
                            self.rect.h
                        };
                        let y = self.rect.bottom() - h;
                        let track_rect = Rect::new(self.rect.x, y, self.rect.w, h);
                        ctx.fill_round_rect(track_rect, track_color, s.bar_radius);
                        let thumb_rect = Rect::new(thumb_full.x, y, thumb_full.w, h);
                        ctx.fill_round_rect(thumb_rect, thumb_color, s.bar_radius);
                    }
                }
            }
            None => {
                ctx.fill_rect(self.rect, track);
                ctx.fill_rect(self.thumb(), thumb);
            }
        }
    }
}
/// 便捷：命令行式滚动（组件外部调用）。
pub fn scroll_command(target: &str, y: f32) -> Command {
    Command::node(target, "scroll_to", Json::obj().set("y", y))
}

/// 供测试/调试：按行高构造内容。
pub fn rows(metrics: &dyn TextMetrics, count: usize) -> f32 {
    metrics.line_height(&TextStyle::default()) * count as f32
}

/// 边距常量（无滚动条时用）。
pub const NO_PADDING: Edges = Edges::ZERO;

/// 兼容 `Pos` 的显式导入（某些平台构建需要）。
// 测试 API：`_pos`：类型见证，保证 `Pos` 仍被引用
// 归类：编译见证 —— `_pos` 保持 Pos 进入本模块的引用
#[allow(dead_code)] // 预留 API：当前未接线，留作未来拆分/扩展使用
fn _pos(_: Pos) {}

impl Scrollbar {
    /// 独立使用：设置内容总高、视口高、当前偏移。
    pub fn tracker(mut self, total: f32, viewport: f32, offset: f32) -> Self {
        self.total = total.max(0.0);
        self.viewport = viewport.max(0.0);
        self.offset = offset.max(0.0);
        self.refresh_ratios();
        self
    }

    /// 拖拽回调：拖动时把新 offset 交给业务代码。
    pub fn on_change(mut self, f: impl FnMut(f32) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 独立使用时记录的滚动偏移（由 `tracker()` 的初始值或拖拽更新）。
    ///
    /// 返回：像素偏移。副作用：无。
    /// 注意：作为 `ScrollView` 的子组件时，真实偏移在父容器里，
    /// 这里的值可能未被同步（两者通过 `scroll_to` 命令协作）。
    pub fn offset(&self) -> f32 {
        self.offset
    }

    fn refresh_ratios(&mut self) {
        let max = (self.total - self.viewport).max(0.0);
        self.thumb_ratio = if self.total > 0.0 {
            (self.viewport / self.total).clamp(0.05, 1.0)
        } else {
            1.0
        };
        self.start_ratio = if max > 0.0 {
            // 进度就是 offset / max，夹到 [0,1]；不是 `1 - thumb_ratio`
            //（那会让"滚到底"永远差一截，见 `arrange_at` 的说明）。
            (self.offset / max).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// 根据拖拽位置更新 offset 并触发回调。
    fn drag_to(&mut self, y: f32) -> bool {
        let max = (self.total - self.viewport).max(0.0);
        if max <= 0.0 {
            return false;
        }
        let ratio = self.start_ratio_at(y);
        let next = (ratio * max).clamp(0.0, max);
        if (next - self.offset).abs() < 0.01 {
            return false;
        }
        self.offset = next;
        self.refresh_ratios();
        if let Some(cb) = self.on_change.as_mut() {
            cb(self.offset);
        }
        true
    }

    fn drag_to_x(&mut self, x: f32) -> bool {
        let max = (self.total - self.viewport).max(0.0);
        if max <= 0.0 {
            return false;
        }
        let ratio = self.start_ratio_at_x(x);
        let next = (ratio * max).clamp(0.0, max);
        if (next - self.offset).abs() < 0.01 {
            return false;
        }
        self.offset = next;
        self.refresh_ratios();
        if let Some(cb) = self.on_change.as_mut() {
            cb(self.offset);
        }
        true
    }
}

struct ScrollbarState {
    dragging: bool,
}

impl Widget for Scrollbar {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    /// 内容不超出视口时滚动条不参与绘制、命中、无障碍与索引。
    fn is_open(&self) -> bool {
        self.visible
    }

    fn role(&self) -> Role {
        Role("scrollbar")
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
        self.set_scale(m.scale());
        match self.orientation {
            BarOrientation::Vertical => c.constrain(Size::new(BAR_WIDTH * self.scale, c.max.h)),
            BarOrientation::Horizontal => {
                let width = if c.max.w.is_finite() {
                    c.max.w
                } else {
                    BAR_WIDTH * self.scale
                };
                c.constrain(Size::new(width, BAR_WIDTH * self.scale))
            }
        }
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.set_scale(m.scale());
        self.visible = self.total > self.viewport;
        self.refresh_ratios();
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.hovered = false;
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(ScrollbarState {
            dragging: self.dragging,
        }))
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<ScrollbarState>() else {
            return;
        };
        self.dragging = state.dragging;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if self.disabled {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.visible && self.rect.contains(*pos) => {
                ctx.set_pointer_capture(self.id.clone());
                self.dragging = true;
                match self.orientation {
                    BarOrientation::Vertical => {
                        self.drag_to(pos.y);
                    }
                    BarOrientation::Horizontal => {
                        self.drag_to_x(pos.x);
                    }
                }
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                if self.dragging {
                    let changed = match self.orientation {
                        BarOrientation::Vertical => self.drag_to(pos.y),
                        BarOrientation::Horizontal => self.drag_to_x(pos.x),
                    };
                    if changed {
                        EventResult::Relayout
                    } else {
                        EventResult::Handled
                    }
                } else {
                    let hovered = self.visible && self.rect.contains(*pos);
                    if self.hovered == hovered {
                        EventResult::Ignored
                    } else {
                        self.hovered = hovered;
                        EventResult::Redraw
                    }
                }
            }
            UiEvent::MouseLeave => {
                if self.hovered {
                    self.hovered = false;
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.dragging => {
                self.dragging = false;
                self.hovered = self.visible && self.rect.contains(*pos);
                ctx.release_pointer_capture();
                EventResult::Redraw
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        self.render_bar(ctx);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(self.visible)
            .label("scrollbar")
            .disabled(self.disabled)
            .state("offset", self.offset)
            .state("total", self.total)
            .state("viewport", self.viewport)
    }
}

#[cfg(test)]
mod thumb_geometry_tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn bar(track_h: f32, thumb_ratio: f32, start_ratio: f32) -> Scrollbar {
        let mut b = Scrollbar::new("x.bar", "x");
        b.arrange_at(
            Rect::new(0.0, 0.0, 10.0, track_h),
            thumb_ratio,
            start_ratio,
            true,
        );
        b
    }

    /// 滚到底时滑块**必须贴住轨道底边**（旧实现差 7.6px）。
    #[test]
    fn thumb_reaches_the_track_bottom_when_fully_scrolled() {
        // 轨道 100、内容 10 屏 → 比例高 0.1，但画出来的最小高度是 24
        let b = bar(100.0, 0.1, 1.0);
        let t = b.thumb();
        assert!(
            (t.bottom() - 100.0).abs() < 0.01,
            "滚到底时滑块底边应贴住轨道底边（100），实际 {}",
            t.bottom()
        );
        assert!(
            (t.y - (100.0 - 24.0)).abs() < 0.01,
            "滑块顶部应为 76，实际 {}",
            t.y
        );
    }

    /// 顶部时贴顶。
    #[test]
    fn thumb_reaches_the_track_top_at_zero_scroll() {
        let b = bar(100.0, 0.1, 0.0);
        assert!((b.thumb().y - 0.0).abs() < 0.01);
    }

    /// 轨道比 24px 下限还矮时，滑块不能画到轨道外面。
    #[test]
    fn thumb_never_exceeds_a_short_track() {
        for track in [10.0f32, 20.0, 24.0, 30.0] {
            let b = bar(track, 1.0, 1.0);
            let t = b.thumb();
            assert!(
                t.y >= -0.01 && t.bottom() <= track + 0.01,
                "轨道高 {track}：滑块 {t:?} 超出了轨道"
            );
        }
    }

    /// 中间比例：位置与比例成正比，且始终落在 [0, travel] 内。
    #[test]
    fn thumb_position_is_monotonic_and_bounded() {
        let mut last = -1.0;
        for step in 0..=10 {
            let r = step as f32 / 10.0;
            let t = bar(100.0, 0.3, r).thumb();
            assert!(t.y >= -0.01 && t.bottom() <= 100.01, "r={r}: {t:?} 越界");
            assert!(t.y >= last, "r={r}: 位置应单调不减");
            last = t.y;
        }
    }

    struct ScrollChild;

    impl Widget for ScrollChild {
        fn id(&self) -> &str {
            "scroll.child"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(100.0, 400.0))
        }

        fn arrange(
            &mut self,
            _rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> Rect {
            Rect::ZERO
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct SizedScrollChild {
        natural: Size,
        rect: Rect,
    }

    impl Widget for SizedScrollChild {
        fn id(&self) -> &str {
            "scroll.sized-child"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(self.natural)
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct FixedMetrics;

    impl TextMetrics for FixedMetrics {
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

    struct IntrinsicScrollChild {
        measured: Rc<Cell<u32>>,
        rect: Rect,
    }

    impl Widget for IntrinsicScrollChild {
        fn id(&self) -> &str {
            "scroll.intrinsic-child"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let height = if constraints.max.w.is_finite() {
                400.0
            } else {
                900.0
            };
            constraints.constrain(Size::new(constraints.max.w.min(100.0), height))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    #[test]
    fn state_roundtrip_restores_offset_and_sticky_state() {
        let mut source = ScrollView::new("scroll", Box::new(ScrollChild));
        source.offset = 42.5;
        source.offset_x = 17.25;
        source.horizontal_scroll = true;
        source.stick_to_bottom = true;
        source.stick_armed = false;
        source.bar.dragging = true;
        source.hbar.dragging = true;

        let state = source.save_state().expect("scroll state");
        let mut restored = ScrollView::new("scroll", Box::new(ScrollChild));
        restored.restore_state(state);

        assert_eq!(restored.offset(), 42.5);
        assert_eq!(restored.offset_x(), 17.25);
        assert!(restored.is_horizontal_scroll());
        assert!(restored.stick_to_bottom);
        assert!(!restored.stick_armed, "用户上滚后的粘底失活态也必须保留");
        assert!(restored.bar.dragging, "竖向滚动条拖拽必须随快照迁移");
        assert!(restored.hbar.dragging, "横向滚动条拖拽必须随快照迁移");

        restored.restore_state(Box::new(7u32));
        assert_eq!(restored.offset(), 42.5, "类型不匹配时必须安全忽略");
        assert_eq!(restored.offset_x(), 17.25);
    }

    #[test]
    fn standalone_scrollbar_state_roundtrip_continues_drag() {
        let mut source = Scrollbar::new("bar", "target").tracker(400.0, 100.0, 0.0);
        source.arrange_at(Rect::new(0.0, 0.0, BAR_WIDTH, 100.0), 0.25, 0.0, true);
        let mut down_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(4.0, 20.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(source.dragging);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("bar".to_string()))
        );
        let state = source.save_state().expect("scrollbar state");

        let mut restored = Scrollbar::new("bar", "target").tracker(400.0, 100.0, 0.0);
        restored.arrange_at(Rect::new(0.0, 0.0, BAR_WIDTH, 100.0), 0.25, 0.0, true);
        restored.restore_state(state);
        assert!(restored.dragging, "独立滚动条的拖拽必须随快照迁移");
        let before = restored.offset();

        let mut move_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(4.0, 90.0),
                }
            ),
            EventResult::Relayout
        );
        assert!(restored.offset() > before);

        let mut up_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(4.0, 90.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!restored.dragging);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn scroll_view_tree_rebuild_migrates_active_bar_drag() {
        use y901_ui::{Modifiers, MouseButton, UiTree};

        let mut tree = UiTree::new(Box::new(ScrollView::new(
            "scroll-e2e",
            Box::new(ScrollChild),
        )));
        tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
        tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(95.0, 30.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        {
            let scroll = tree
                .node_as_mut::<ScrollView>("scroll-e2e")
                .expect("ScrollView");
            assert!(scroll.bar.dragging);
            assert!(scroll.offset() > 0.0);
        }
        let states = tree.save_widget_states();
        assert!(!tree.replace_root_with_widget_states(
            Box::new(ScrollView::new("scroll-e2e", Box::new(ScrollChild))),
            states,
        ));
        tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
        let before = {
            let scroll = tree
                .node_as_mut::<ScrollView>("scroll-e2e")
                .expect("ScrollView");
            assert!(scroll.bar.dragging, "新树必须恢复活动滚动条拖拽");
            scroll.offset()
        };

        tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(500.0, 500.0),
        });
        let after = tree
            .node_as_mut::<ScrollView>("scroll-e2e")
            .expect("ScrollView")
            .offset();
        assert!(
            after > before,
            "迁移后的指针捕获必须把树外移动继续送达滚动条"
        );

        tree.dispatch(&UiEvent::MouseUp {
            pos: Pos::new(500.0, 500.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        let after_up = {
            let scroll = tree
                .node_as_mut::<ScrollView>("scroll-e2e")
                .expect("ScrollView");
            assert!(!scroll.bar.dragging);
            scroll.offset()
        };
        tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(500.0, 500.0),
        });
        assert_eq!(
            tree.node_as_mut::<ScrollView>("scroll-e2e")
                .expect("ScrollView")
                .offset(),
            after_up,
            "松手后捕获必须释放，树外移动不得继续滚动"
        );
    }

    #[test]
    fn intrinsic_query_does_not_change_scroll_content_or_arrange() {
        let measured = Rc::new(Cell::new(0));
        let mut scroll = ScrollView::new(
            "scroll-intrinsic",
            Box::new(IntrinsicScrollChild {
                measured: measured.clone(),
                rect: Rect::ZERO,
            }),
        );
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 50.0));

        let size = scroll.measure(&metrics, formal, &mut cache);
        assert_eq!(size, Size::new(100.0, 50.0));
        assert_eq!(scroll.content_h, 400.0);
        assert_eq!(measured.get(), 1);

        let _ = scroll.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 2, "intrinsic 查询应实际测量子项");
        assert_eq!(
            scroll.content_h, 400.0,
            "intrinsic 查询不得提交 query 的 content_h"
        );

        scroll.arrange(
            Rect::from_size(Size::new(100.0, 50.0)),
            &metrics,
            &mut cache,
        );
        assert_eq!(
            scroll.content_h, 400.0,
            "arrange 必须使用正式布局的 content_h"
        );
        assert_eq!(
            scroll.rect(),
            Rect::from_size(Size::new(100.0, 50.0)),
            "ScrollView 视口 rect 必须保持正式大小"
        );
    }

    #[test]
    fn wheel_at_scroll_edge_is_ignored_for_outer_scroll_chaining() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-chain", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(100.0, 50.0));
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        let mut ctx = EventCtx::new(None, size);
        let up_at_top = UiEvent::Wheel {
            delta: 120.0,
            pos: Pos::new(10.0, 10.0),
            mods: y901_ui::Modifiers::default(),
        };
        assert_eq!(
            scroll.event(&mut ctx, &up_at_top),
            EventResult::Ignored,
            "顶部继续上滚必须放行给外层容器"
        );

        let mut ctx = EventCtx::new(None, size);
        let down = UiEvent::Wheel {
            delta: -120.0,
            pos: Pos::new(10.0, 10.0),
            mods: y901_ui::Modifiers::default(),
        };
        assert_eq!(
            scroll.event(&mut ctx, &down),
            EventResult::Relayout,
            "容器自身可滚时必须消费滚轮"
        );
        scroll.scroll_to_end();
        let mut ctx = EventCtx::new(None, size);
        let down_at_bottom = UiEvent::Wheel {
            delta: -120.0,
            pos: Pos::new(10.0, 10.0),
            mods: y901_ui::Modifiers::default(),
        };
        assert_eq!(
            scroll.event(&mut ctx, &down_at_bottom),
            EventResult::Ignored,
            "底部继续下滚必须放行给外层容器"
        );
    }

    #[test]
    fn touch_and_trackpad_scroll_deltas_reach_the_same_offset_contract() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-precise", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        let mut ctx = EventCtx::new(None, size);
        let touch = UiEvent::Scroll {
            delta: ScrollDelta::vertical(-80.0),
            pos: Pos::new(10.0, 10.0),
            source: ScrollSource::Touch,
        };
        assert_eq!(scroll.event(&mut ctx, &touch), EventResult::Relayout);
        assert_eq!(scroll.offset(), 80.0);

        let mut ctx = EventCtx::new(None, size);
        let trackpad = UiEvent::Scroll {
            delta: ScrollDelta::vertical(-30.0),
            pos: Pos::new(10.0, 10.0),
            source: ScrollSource::Trackpad,
        };
        assert_eq!(scroll.event(&mut ctx, &trackpad), EventResult::Relayout);
        assert_eq!(scroll.offset(), 110.0);

        let mut ctx = EventCtx::new(None, size);
        let at_edge = UiEvent::Scroll {
            delta: ScrollDelta::vertical(200.0),
            pos: Pos::new(10.0, 10.0),
            source: ScrollSource::Touch,
        };
        assert_eq!(
            scroll.event(&mut ctx, &at_edge),
            EventResult::Relayout,
            "向上滚动 110 到达顶端仍应消费事件"
        );
        assert_eq!(scroll.offset(), 0.0);
        assert_eq!(
            scroll.event(&mut ctx, &at_edge),
            EventResult::Ignored,
            "顶端继续向前必须放行给外层滚动容器"
        );
        assert!(scroll.scroll_by(ScrollDelta::vertical(-50.0), ScrollSource::Programmatic));
        assert_eq!(scroll.offset(), 50.0);
    }

    #[test]
    fn horizontal_scroll_moves_content_and_exposes_a_bottom_bar() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new(
            "scroll-horizontal",
            Box::new(SizedScrollChild {
                natural: Size::new(300.0, 40.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(100.0, 50.0));
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        assert_eq!(scroll.content_width(), 300.0);
        assert_eq!(scroll.content_h, 40.0);
        assert!(!scroll.show_bar, "40px 内容不需竖向滚动条");
        assert!(scroll.show_hbar);
        assert_eq!(scroll.inner, Rect::new(0.0, 0.0, 100.0, 40.0));
        assert_eq!(scroll.hbar.rect, Rect::new(0.0, 40.0, 100.0, 10.0));
        assert_eq!(scroll.bar_id(), "scroll-horizontal.bar");
        assert_eq!(scroll.horizontal_bar_id(), "scroll-horizontal.hbar");
        assert_eq!(scroll.kids[0].rect(), Rect::new(0.0, 0.0, 300.0, 40.0));

        assert!(scroll.scroll_by(ScrollDelta::new(-80.0, 0.0), ScrollSource::Programmatic));
        assert_eq!(scroll.offset_x(), 80.0);
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert_eq!(scroll.kids[0].rect(), Rect::new(-80.0, 0.0, 300.0, 40.0));

        assert!(scroll.scroll_by(ScrollDelta::new(-1000.0, 0.0), ScrollSource::Programmatic));
        assert_eq!(scroll.offset_x(), 200.0, "右边界偏移 = 内容宽 - 视口宽");
        assert!(
            !scroll.scroll_by(ScrollDelta::new(-1.0, 0.0), ScrollSource::Programmatic),
            "右边界继续向右滚动必须报告未移动"
        );
        let mut ctx = EventCtx::new(None, size);
        let action = UiEvent::Action {
            name: "scroll_to_x".into(),
            args: Json::obj().set("x", 75.0),
        };
        assert_eq!(scroll.event(&mut ctx, &action), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 75.0);
        assert!(scroll.scroll_to_offset_x(1000.0, ScrollSource::Programmatic));
        assert_eq!(scroll.offset_x(), 200.0);
        assert!(scroll.set_horizontal_scroll(false));
        assert_eq!(scroll.offset_x(), 0.0, "关闭水平滚动时回到左缘");
        assert!(!scroll.set_horizontal_scroll(false));
    }

    #[test]
    fn bidirectional_scroll_delta_updates_both_axes_and_chains_at_joint_edge() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new(
            "scroll-bidirectional",
            Box::new(SizedScrollChild {
                natural: Size::new(300.0, 200.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 80.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        assert!(scroll.show_bar && scroll.show_hbar);
        assert_eq!(scroll.inner, Rect::new(0.0, 0.0, 90.0, 70.0));
        assert_eq!(scroll.bar.rect, Rect::new(90.0, 0.0, 10.0, 70.0));
        assert_eq!(scroll.hbar.rect, Rect::new(0.0, 70.0, 90.0, 10.0));

        let mut ctx = EventCtx::new(None, size);
        let diagonal = UiEvent::Scroll {
            delta: ScrollDelta::new(-50.0, -60.0),
            pos: Pos::new(10.0, 10.0),
            source: ScrollSource::Trackpad,
        };
        assert_eq!(scroll.event(&mut ctx, &diagonal), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 50.0);
        assert_eq!(scroll.offset(), 60.0);

        let mut ctx = EventCtx::new(None, size);
        let to_origin = UiEvent::Scroll {
            delta: ScrollDelta::new(100.0, 100.0),
            pos: Pos::new(10.0, 10.0),
            source: ScrollSource::Trackpad,
        };
        assert_eq!(scroll.event(&mut ctx, &to_origin), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 0.0);
        assert_eq!(scroll.offset(), 0.0);
        assert_eq!(
            scroll.event(&mut ctx, &to_origin),
            EventResult::Ignored,
            "两轴同时到边界时才放行给外层滚动链"
        );

        let right_only = UiEvent::Scroll {
            delta: ScrollDelta::new(-25.0, 100.0),
            pos: Pos::new(10.0, 10.0),
            source: ScrollSource::Touch,
        };
        assert_eq!(scroll.event(&mut ctx, &right_only), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 25.0);
        assert_eq!(scroll.offset(), 0.0);
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert_eq!(scroll.kids[0].rect(), Rect::new(-25.0, 0.0, 300.0, 200.0));

        assert!(
            scroll.scroll_by(
                ScrollDelta::new(f32::NAN, -10.0),
                ScrollSource::Programmatic
            ),
            "单轴非有限值只忽略该轴，保留另一轴"
        );
        assert_eq!(scroll.offset(), 10.0);
        assert_eq!(scroll.offset_x(), 25.0);
        assert!(!scroll.scroll_by(
            ScrollDelta::new(f32::NAN, f32::INFINITY),
            ScrollSource::Programmatic
        ));
    }

    #[test]
    fn scroll_actions_validate_arguments_before_changing_offsets() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new(
            "scroll-action-arguments",
            Box::new(SizedScrollChild {
                natural: Size::new(300.0, 200.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 80.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert!(scroll.max_offset() > 0.0);
        assert!(scroll.max_offset_x() > 0.0);
        assert!(scroll.set_offset(30.0));
        assert!(scroll.set_offset_x(20.0));
        let before = (scroll.offset(), scroll.offset_x());

        for (name, key) in [
            ("scroll_to_ratio", "ratio"),
            ("scroll_to_x", "x"),
            ("scroll_to_ratio_x", "ratio"),
            ("scroll_to", "y"),
        ] {
            for args in [
                Json::obj(),
                Json::obj().set(key, Json::Str("0.5".into())),
                Json::obj().set(key, Json::from(f64::NAN)),
                Json::obj().set(key, Json::from(f64::INFINITY)),
                Json::obj().set(key, Json::from(f64::NEG_INFINITY)),
            ] {
                let mut ctx = EventCtx::new(None, size);
                assert_eq!(
                    scroll.event(
                        &mut ctx,
                        &UiEvent::Action {
                            name: name.into(),
                            args
                        }
                    ),
                    EventResult::Ignored,
                    "{name} 对缺失、非数值或非有限参数必须忽略"
                );
                assert_eq!((scroll.offset(), scroll.offset_x()), before);
            }
        }

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to_ratio".into(),
                    args: Json::obj().set("ratio", 2.0),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(scroll.offset(), scroll.max_offset());
        assert_eq!(scroll.offset_x(), 20.0);

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to_ratio_x".into(),
                    args: Json::obj().set("ratio", -3.0),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(scroll.offset_x(), 0.0);
        assert_eq!(scroll.offset(), scroll.max_offset());

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to_x".into(),
                    args: Json::obj().set("x", 25.0),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(scroll.offset_x(), 25.0);

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to".into(),
                    args: Json::obj().set("y", 15.0),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(scroll.offset(), 15.0);

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to".into(),
                    args: Json::obj().set("y", 15.0),
                }
            ),
            EventResult::Handled,
            "合法但未改变偏移的动作仍然是 Handled"
        );
    }

    #[test]
    fn scroll_view_exports_visible_bars_as_virtual_a11y_nodes() {
        use y901_ui::UiTree;

        let scroll = ScrollView::new(
            "scroll",
            Box::new(SizedScrollChild {
                natural: Size::new(120.0, 300.0),
                rect: Rect::ZERO,
            }),
        );
        let mut tree = UiTree::new(Box::new(scroll));
        tree.layout(Size::new(100.0, 80.0), &FixedMetrics);

        let snapshot = tree.snapshot();
        let bar = snapshot
            .find("scroll.bar")
            .expect("内容溢出时必须导出竖向滚动条虚拟节点");
        assert_eq!(bar.role, Role::SCROLLBAR);
        assert!(bar.semantics.exposed_to_ai);
        let actions: Vec<&str> = bar
            .semantics
            .actions
            .iter()
            .map(|action| action.name.as_str())
            .collect();
        assert!(actions.contains(&"step"));
        assert!(actions.contains(&"set_value"));
        assert_eq!(
            tree.a11y_focus_target("scroll.bar").as_deref(),
            Some("scroll")
        );

        let set = UiEvent::Action {
            name: "set_value".into(),
            args: Json::obj().set("value", 50.0),
        };
        assert_eq!(tree.dispatch_to("scroll.bar", &set), EventResult::Relayout);
        assert_eq!(
            tree.node_as_mut::<ScrollView>("scroll")
                .expect("根 ScrollView")
                .offset(),
            50.0
        );

        let step = UiEvent::Action {
            name: "step".into(),
            args: Json::obj().set("delta", 1.0),
        };
        assert_eq!(tree.dispatch_to("scroll.bar", &step), EventResult::Relayout);
        assert_eq!(
            tree.node_as_mut::<ScrollView>("scroll")
                .expect("根 ScrollView")
                .offset(),
            98.0,
            "Increment 应让滚动偏移前进一个行步长"
        );
    }

    #[test]
    fn scroll_view_virtual_bars_fail_closed_when_hidden_or_given_bad_actions() {
        use y901_ui::UiTree;

        let hidden = ScrollView::new(
            "scroll",
            Box::new(SizedScrollChild {
                natural: Size::new(80.0, 40.0),
                rect: Rect::ZERO,
            }),
        );
        let mut tree = UiTree::new(Box::new(hidden));
        tree.layout(Size::new(100.0, 80.0), &FixedMetrics);
        assert!(tree.snapshot().find("scroll.bar").is_none());
        assert!(tree.snapshot().find("scroll.hbar").is_none());
        assert_eq!(tree.a11y_focus_target("scroll.bar"), None);
        assert_eq!(
            tree.dispatch_to(
                "scroll.bar",
                &UiEvent::Action {
                    name: "set_value".into(),
                    args: Json::obj().set("value", 20.0),
                }
            ),
            EventResult::Ignored
        );

        let horizontal = ScrollView::new(
            "scroll",
            Box::new(SizedScrollChild {
                natural: Size::new(300.0, 40.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let mut tree = UiTree::new(Box::new(horizontal));
        tree.layout(Size::new(100.0, 80.0), &FixedMetrics);
        let snapshot = tree.snapshot();
        assert!(snapshot.find("scroll.hbar").is_some());
        assert!(snapshot.find("scroll.bar").is_none());

        let set = UiEvent::Action {
            name: "set_value".into(),
            args: Json::obj().set("value", 80.0),
        };
        assert_eq!(tree.dispatch_to("scroll.hbar", &set), EventResult::Relayout);
        assert_eq!(
            tree.node_as_mut::<ScrollView>("scroll")
                .expect("根 ScrollView")
                .offset_x(),
            80.0
        );

        for event in [
            UiEvent::Action {
                name: "set_value".into(),
                args: Json::obj(),
            },
            UiEvent::Action {
                name: "set_value".into(),
                args: Json::obj().set("value", Json::Str("80".into())),
            },
            UiEvent::Action {
                name: "set_value".into(),
                args: Json::obj().set("value", f64::NAN),
            },
            UiEvent::Action {
                name: "step".into(),
                args: Json::obj().set("delta", f64::INFINITY),
            },
            UiEvent::Action {
                name: "click".into(),
                args: Json::obj(),
            },
        ] {
            assert_eq!(
                tree.dispatch_to("scroll.hbar", &event),
                EventResult::Ignored,
                "非法/不支持的动作必须失败闭合"
            );
            assert_eq!(
                tree.node_as_mut::<ScrollView>("scroll")
                    .expect("根 ScrollView")
                    .offset_x(),
                80.0
            );
        }
    }

    #[test]
    fn shift_wheel_and_horizontal_arrows_scroll_the_horizontal_axis() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new(
            "scroll-horizontal-input",
            Box::new(SizedScrollChild {
                natural: Size::new(300.0, 40.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        let mut ctx = EventCtx::new(None, size);
        let vertical_without_overflow = UiEvent::Wheel {
            delta: -120.0,
            pos: Pos::new(10.0, 10.0),
            mods: y901_ui::Modifiers::default(),
        };
        assert_eq!(
            scroll.event(&mut ctx, &vertical_without_overflow),
            EventResult::Ignored
        );

        let shift_down = UiEvent::Wheel {
            delta: -120.0,
            pos: Pos::new(10.0, 10.0),
            mods: y901_ui::Modifiers {
                shift: true,
                ..Default::default()
            },
        };
        assert_eq!(scroll.event(&mut ctx, &shift_down), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 48.0);

        let shift_up = UiEvent::Wheel {
            delta: 120.0,
            pos: Pos::new(10.0, 10.0),
            mods: y901_ui::Modifiers {
                shift: true,
                ..Default::default()
            },
        };
        assert_eq!(scroll.event(&mut ctx, &shift_up), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 0.0);
        assert_eq!(
            scroll.event(&mut ctx, &shift_up),
            EventResult::Ignored,
            "左缘继续向左滚动应交给外层"
        );

        let right = UiEvent::Key {
            key: y901_ui::Key::Right,
            modifiers: y901_ui::Modifiers::default(),
        };
        assert_eq!(scroll.event(&mut ctx, &right), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 48.0);
        let left = UiEvent::Key {
            key: y901_ui::Key::Left,
            modifiers: y901_ui::Modifiers::default(),
        };
        assert_eq!(scroll.event(&mut ctx, &left), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 0.0);
    }

    #[test]
    fn horizontal_bar_drag_updates_offset_and_releases_capture() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new(
            "scroll-horizontal-drag",
            Box::new(SizedScrollChild {
                natural: Size::new(300.0, 40.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        let mut ctx = EventCtx::new(None, size);
        let down = UiEvent::MouseDown {
            pos: Pos::new(80.0, 45.0),
            button: y901_ui::MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        };
        assert_eq!(scroll.event(&mut ctx, &down), EventResult::Relayout);
        assert!(scroll.hbar.dragging);
        assert!(scroll.offset_x() > 100.0);

        let moved = UiEvent::MouseMove {
            pos: Pos::new(95.0, 45.0),
        };
        assert_eq!(scroll.event(&mut ctx, &moved), EventResult::Relayout);
        assert_eq!(scroll.offset_x(), 200.0);

        let up = UiEvent::MouseUp {
            pos: Pos::new(95.0, 45.0),
            button: y901_ui::MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        };
        assert_eq!(scroll.event(&mut ctx, &up), EventResult::Redraw);
        assert!(!scroll.hbar.dragging);
    }

    #[test]
    fn fixed_virtual_window_covers_visible_items_plus_overscan() {
        let w = fixed_virtual_window(100, 20.0, 50.0, 45.0, 1);
        assert_eq!(w.range(), 1..6);
        assert_eq!(w.len(), 5);
        assert_eq!(w.total_extent, 2000.0);
        assert_eq!(w.leading_extent, 20.0);
        assert_eq!(w.window_extent, 100.0);

        let bottom = fixed_virtual_window(100, 20.0, 50.0, 1950.0, 1);
        assert_eq!(bottom.range(), 96..100);
        assert_eq!(bottom.leading_extent, 1920.0);
        assert_eq!(bottom.window_extent, 80.0);

        assert!(fixed_virtual_window(0, 20.0, 50.0, 0.0, 2).is_empty());
        assert!(fixed_virtual_window(10, f32::NAN, 50.0, 0.0, 2).is_empty());
        assert_eq!(
            fixed_virtual_window(10, f32::INFINITY, 50.0, 0.0, 2).total_extent,
            0.0
        );
    }

    #[test]
    fn variable_virtual_window_handles_mixed_extents_and_invalid_values() {
        let extents = [30.0, 10.0, 20.0, 40.0, 50.0, 30.0];
        let w = variable_virtual_window(&extents, 40.0, 70.0, 1);
        assert_eq!(w.range(), 2..6);
        assert_eq!(w.total_extent, 180.0);
        assert_eq!(w.leading_extent, 40.0);
        assert_eq!(w.window_extent, 140.0);

        let mixed = variable_virtual_window(&[f32::NAN, 20.0, -5.0, f32::INFINITY], 10.0, 0.0, 0);
        assert_eq!(mixed.total_extent, 20.0);
        assert!(mixed.total_extent.is_finite());
        assert_eq!(mixed.range(), 1..2);
    }

    struct DynamicBox {
        id: &'static str,
        height: Rc<Cell<f32>>,
        version: Rc<Cell<u64>>,
        rect: Rect,
    }

    impl Widget for DynamicBox {
        fn id(&self) -> &str {
            self.id
        }

        fn layout_version(&self) -> u64 {
            self.version.get()
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(100.0, self.height.get()))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct AnchorLeaf {
        rect: Rect,
    }

    impl Widget for AnchorLeaf {
        fn id(&self) -> &str {
            "anchor"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(20.0, 20.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn scroll_anchor_compensates_for_content_growth_above() {
        let head_h = Rc::new(Cell::new(50.0f32));
        let version = Rc::new(Cell::new(0u64));
        let content = y901_ui::Flex::column("content")
            .push(Box::new(DynamicBox {
                id: "header",
                height: head_h.clone(),
                version: version.clone(),
                rect: Rect::ZERO,
            }))
            .push(Box::new(AnchorLeaf { rect: Rect::ZERO }))
            .push(Box::new(DynamicBox {
                id: "tail",
                height: Rc::new(Cell::new(200.0)),
                version: Rc::new(Cell::new(0)),
                rect: Rect::ZERO,
            }));
        let mut scroll = ScrollView::new("scroll-anchor", Box::new(content)).anchor_to("anchor");
        assert_eq!(scroll.scroll_anchor_id(), Some("anchor"));
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let constraints = Constraints::loose(Size::new(100.0, 100.0));

        let size = scroll.measure(&metrics, constraints, &mut cache);
        scroll.offset = 100.0;
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        let before = find_widget_rect(scroll.kids[0].as_ref(), "anchor").expect("anchor exists");
        assert_eq!(before.y, -50.0, "anchor 初始视口位置 = 50 - offset(100)");
        assert_eq!(scroll.anchor_content_y, Some(50.0));

        head_h.set(80.0);
        version.set(1);
        cache.mark_dirty("header");
        let size = scroll.measure(&metrics, constraints, &mut cache);
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        let after = find_widget_rect(scroll.kids[0].as_ref(), "anchor").expect("anchor exists");
        assert_eq!(scroll.content_h, 300.0);
        assert_eq!(scroll.offset(), 130.0, "上方增高 30 必须补偿进 offset");
        assert_eq!(after.y, before.y, "锚点在视口中的位置必须稳定");
        assert_eq!(scroll.anchor_content_y, Some(80.0));
    }

    #[test]
    fn scroll_view_exposes_virtual_window_from_current_viewport() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-virtual", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        scroll.offset = 100.0;
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert_eq!(scroll.visible_item_range(100, 20.0, 1), 4..9);
        let window = scroll.virtual_window(100, 20.0, 1);
        assert_eq!(window.range(), 4..9);
        assert_eq!(window.total_extent, 2000.0);
    }

    #[test]
    fn scrollbar_and_keyboard_steps_scale_with_dpi() {
        struct ScaledMetrics(f32);
        impl TextMetrics for ScaledMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0 * self.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        let metrics = ScaledMetrics(2.0);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-scaled", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::tight(Size::new(400.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(400.0, 200.0));
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert!((scroll.bar.rect.w - 20.0).abs() < 0.01);
        assert!((scroll.inner.w - 380.0).abs() < 0.01);

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Down,
                    modifiers: y901_ui::Modifiers::default(),
                },
            ),
            EventResult::Relayout
        );
        assert!(
            (scroll.offset() - 96.0).abs() < 0.01,
            "2x DPI 下一行步长应为 96px"
        );

        let mut bar = Scrollbar::new("bar", "target");
        bar.scale = 2.0;
        bar.arrange_at(Rect::new(0.0, 0.0, 20.0, 200.0), 0.01, 0.0, true);
        let thumb = bar.thumb();
        assert!((thumb.h - 48.0).abs() < 0.01, "滑块最小高度必须随 DPI 缩放");
        assert!((thumb.x - 4.0).abs() < 0.01);
        assert!((thumb.w - 12.0).abs() < 0.01);

        let mut horizontal = ScrollView::new(
            "scroll-scaled-horizontal",
            Box::new(SizedScrollChild {
                natural: Size::new(20000.0, 80.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let horizontal_size = horizontal.measure(
            &metrics,
            Constraints::tight(Size::new(400.0, 200.0)),
            &mut cache,
        );
        horizontal.arrange(Rect::from_size(horizontal_size), &metrics, &mut cache);
        assert_eq!(horizontal.inner, Rect::new(0.0, 0.0, 400.0, 180.0));
        assert_eq!(horizontal.hbar.rect, Rect::new(0.0, 180.0, 400.0, 20.0));
        let horizontal_thumb = horizontal.hbar.thumb();
        assert!(
            (horizontal_thumb.w - 48.0).abs() < 0.01,
            "水平滑块最小宽度必须随 DPI 缩放"
        );
        assert!((horizontal_thumb.h - 12.0).abs() < 0.01);
        assert!((horizontal_thumb.y - 184.0).abs() < 0.01);
        let mut ctx = EventCtx::new(None, horizontal_size);
        assert_eq!(
            horizontal.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Right,
                    modifiers: y901_ui::Modifiers::default(),
                },
            ),
            EventResult::Relayout
        );
        assert!((horizontal.offset_x() - 96.0).abs() < 0.01);
    }

    #[test]
    fn wheel_step_applies_dpi_scale_once() {
        struct ScaledMetrics(f32);
        impl TextMetrics for ScaledMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0 * self.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        let metrics = ScaledMetrics(2.0);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-wheel-scaled", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::tight(Size::new(400.0, 200.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert!(scroll.max_offset() >= 96.0);

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Wheel {
                    pos: Pos::new(10.0, 10.0),
                    // 后端给出的是框架滚轮单位，不含 DPI 缩放。
                    delta: -120.0,
                    mods: y901_ui::Modifiers::default(),
                },
            ),
            EventResult::Relayout
        );
        assert!(
            (scroll.offset() - 96.0).abs() < 0.01,
            "2x DPI 下 120 单位滚轮应只移动 48×2=96px，实际 {}",
            scroll.offset()
        );
    }

    #[test]
    fn precise_scroll_and_virtual_window_convert_logical_units_at_dpi_scale() {
        struct ScaledMetrics(f32);
        impl TextMetrics for ScaledMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0 * self.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        let metrics = ScaledMetrics(2.0);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-precise-scaled", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::tight(Size::new(400.0, 200.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        let mut ctx = EventCtx::new(None, size);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Scroll {
                    pos: Pos::new(10.0, 10.0),
                    delta: ScrollDelta::vertical(-24.0),
                    source: ScrollSource::Touch,
                },
            ),
            EventResult::Relayout
        );
        assert!(
            (scroll.offset() - 48.0).abs() < 0.01,
            "2x DPI 下 24 逻辑像素增量必须移动 48 物理像素，实际 {}",
            scroll.offset()
        );

        scroll.offset = 80.0;
        let window = scroll.virtual_window(100, 20.0, 1);
        assert_eq!(
            window.range(),
            1..8,
            "虚拟窗口必须把物理视口/偏移换算回逻辑像素后再计算"
        );
        assert_eq!(window.total_extent, 2000.0);
    }

    #[test]
    fn dual_scrollbars_use_inner_viewport_for_thumb_ratios() {
        let mut scroll = ScrollView::new(
            "scroll-dual-thumbs",
            Box::new(SizedScrollChild {
                natural: Size::new(400.0, 400.0),
                rect: Rect::ZERO,
            }),
        )
        .horizontal_scroll(true);
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = scroll.measure(
            &metrics,
            Constraints::tight(Size::new(200.0, 200.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        assert_eq!(scroll.inner, Rect::new(0.0, 0.0, 190.0, 190.0));
        assert!(scroll.bar.visible);
        assert!(scroll.hbar.visible);
        let expected_ratio = 190.0 / 400.0;
        assert!(
            (scroll.bar.thumb_ratio - expected_ratio).abs() < 1e-6,
            "vertical thumb ratio must use inner.h, got {}",
            scroll.bar.thumb_ratio
        );
        assert!(
            (scroll.hbar.thumb_ratio - expected_ratio).abs() < 1e-6,
            "horizontal thumb ratio must use inner.w, got {}",
            scroll.hbar.thumb_ratio
        );
        assert!((scroll.bar.thumb().h - 90.25).abs() < 0.01);
        assert!((scroll.hbar.thumb().w - 90.25).abs() < 0.01);
    }

    struct StrokeRec {
        theme: y901_ui::Theme,
        strokes: Vec<(Rect, y901_ui::Color, f32, f32)>,
    }

    impl StrokeRec {
        fn new(theme: y901_ui::Theme) -> Self {
            Self {
                theme,
                strokes: Vec::new(),
            }
        }
    }

    impl TextMetrics for StrokeRec {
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

    impl RenderCtx for StrokeRec {
        fn size(&self) -> Size {
            Size::new(100.0, 50.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: y901_ui::Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: y901_ui::Color, _width: f32) {}

        fn stroke_round_rect(
            &mut self,
            rect: Rect,
            color: y901_ui::Color,
            width: f32,
            radius: f32,
        ) {
            self.strokes.push((rect, color, width, radius));
        }

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &y901_ui::Theme {
            &self.theme
        }
    }

    fn arrange_overflow_scroll() -> ScrollView {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll", Box::new(ScrollChild));
        let size = scroll.measure(
            &metrics,
            Constraints::tight(Size::new(100.0, 50.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);
        scroll
    }

    #[test]
    fn scroll_focus_ring_requires_focus_visible_and_overflow() {
        let mut scroll = arrange_overflow_scroll();
        assert_eq!(scroll.inner, Rect::new(0.0, 0.0, 90.0, 50.0));
        assert!(scroll.focusable());
        let theme = y901_ui::Theme::DARK;
        let ring = theme.tokens().focus_ring;

        let mut pointer_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            scroll.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = StrokeRec::new(theme);
        scroll.render(&mut rec);
        assert!(rec.strokes.is_empty(), "指针聚焦不得绘制焦点环");

        let mut keyboard_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            scroll.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = StrokeRec::new(theme);
        scroll.render(&mut rec);
        assert_eq!(
            rec.strokes,
            vec![(Rect::new(2.0, 2.0, 86.0, 46.0), ring.color, ring.width, 0.0,)],
            "键盘焦点环必须围绕内容视口"
        );

        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut fits = ScrollView::new(
            "fits",
            Box::new(SizedScrollChild {
                natural: Size::new(50.0, 10.0),
                rect: Rect::ZERO,
            }),
        );
        let size = fits.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        fits.arrange(Rect::from_size(size), &metrics, &mut cache);
        assert!(!fits.focusable());
        fits.event(&mut keyboard_ctx, &UiEvent::Focus(true));
        let mut rec = StrokeRec::new(theme);
        fits.render(&mut rec);
        assert!(
            rec.strokes.is_empty(),
            "内容未溢出的滚动容器即使残留焦点状态也不绘制焦点环"
        );
    }

    #[test]
    fn scroll_view_left_drag_survives_leave_and_clears_on_release_or_capture_loss() {
        let mut scroll = arrange_overflow_scroll();
        let on_bar = Pos::new(95.0, 25.0);
        let mut move_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        assert_eq!(
            scroll.event(&mut move_ctx, &UiEvent::MouseMove { pos: on_bar }),
            EventResult::Redraw
        );
        assert!(scroll.bar.hovered);

        let mut right_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        assert_eq!(
            scroll.event(
                &mut right_ctx,
                &UiEvent::MouseDown {
                    pos: on_bar,
                    button: y901_ui::MouseButton::Right,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(!scroll.bar.dragging);
        assert!(right_ctx.pointer_capture.is_none());
        assert!(right_ctx.focus_request.is_none());

        let mut down_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        assert_eq!(
            scroll.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: on_bar,
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert!(scroll.bar.dragging);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("scroll".to_string()))
        );
        assert!(scroll.offset() > 0.0);

        let mut leave_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        assert_eq!(
            scroll.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!scroll.bar.hovered);
        assert!(scroll.bar.dragging, "离开不得取消已捕获的滚动条拖拽");
        assert!(leave_ctx.pointer_capture.is_none());

        let mut wrong_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        assert_eq!(
            scroll.event(
                &mut wrong_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(500.0, 500.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(scroll.bar.dragging, "非左键抬起不得结束滚动条拖拽");
        assert!(wrong_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(100.0, 50.0));
        assert_eq!(
            scroll.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(500.0, 500.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!scroll.bar.dragging && !scroll.hbar.dragging);
        assert!(!scroll.bar.hovered && !scroll.hbar.hovered);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let mut again = EventCtx::new(None, Size::new(100.0, 50.0));
        scroll.event(&mut again, &UiEvent::MouseMove { pos: on_bar });
        scroll.event(
            &mut again,
            &UiEvent::MouseDown {
                pos: on_bar,
                button: y901_ui::MouseButton::Left,
                modifiers: y901_ui::Modifiers::default(),
            },
        );
        assert!(scroll.bar.dragging);
        scroll.pointer_capture_lost();
        assert!(!scroll.bar.dragging && !scroll.hbar.dragging);
        assert!(!scroll.bar.hovered && !scroll.hbar.hovered);
    }

    #[test]
    fn child_wheel_updates_scroll_view_revision_and_subscription() {
        use std::time::Duration;
        use web_time::Instant;
        use y901_ui::{Modifiers, UiTree};

        let mut tree = UiTree::new(Box::new(ScrollView::new(
            "scroll-semantic",
            Box::new(SizedScrollChild {
                natural: Size::new(100.0, 400.0),
                rect: Rect::ZERO,
            }),
        )));
        tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
        assert_eq!(
            tree.hit_test(Pos::new(10.0, 10.0)).as_deref(),
            Some("scroll.sized-child"),
            "滚轮命中的必须是 ScrollView 的子区域"
        );
        assert!(tree.subscribe("scroll-semantic", Duration::ZERO));
        let before_rev = tree.effective_revision("scroll-semantic");
        let before_offset = tree
            .node_as_mut::<ScrollView>("scroll-semantic")
            .expect("ScrollView")
            .offset();

        let wheel = UiEvent::Wheel {
            pos: Pos::new(10.0, 10.0),
            delta: -120.0,
            mods: Modifiers::default(),
        };
        assert_eq!(tree.dispatch(&wheel), EventResult::Relayout);
        let after_offset = tree
            .node_as_mut::<ScrollView>("scroll-semantic")
            .expect("ScrollView")
            .offset();
        assert!(
            after_offset > before_offset,
            "子区域滚轮必须滚动其所属 ScrollView"
        );

        tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
        assert_eq!(
            tree.effective_revision("scroll-semantic"),
            before_rev + 1,
            "子区域滚轮冒泡到 ScrollView 后，其语义 revision 必须推进"
        );

        let events = tree.poll_subscriptions(Instant::now());
        assert_eq!(events.len(), 1, "ScrollView 订阅应收到一次状态变化");
        let event = &events[0];
        assert_eq!(
            event.get("event").and_then(Json::as_str),
            Some("state_changed")
        );
        assert_eq!(
            event.get("id").and_then(Json::as_str),
            Some("scroll-semantic")
        );
        let patch = event.get("patch").expect("state_changed patch");
        let patch_offset = patch
            .get("offset")
            .and_then(Json::as_f64)
            .expect("scroll offset patch");
        assert!(
            (patch_offset as f32 - after_offset).abs() < 0.01,
            "订阅补丁里的 offset 必须与真实滚动位置一致"
        );

        let has_more_scroll = {
            let scroll = tree
                .node_as_mut::<ScrollView>("scroll-semantic")
                .expect("ScrollView");
            let max = scroll.max_offset();
            scroll.offset() - 48.0 < max
        };
        assert!(has_more_scroll, "测试夹具应还有可滚动空间");

        let mut reached_bottom = false;
        for _ in 0..16 {
            let before_final = tree.effective_revision("scroll-semantic");
            let before_final_offset = tree
                .node_as_mut::<ScrollView>("scroll-semantic")
                .expect("ScrollView")
                .offset();
            let result = tree.dispatch(&wheel);
            if result == EventResult::Ignored {
                reached_bottom = true;
                tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
                let final_offset = tree
                    .node_as_mut::<ScrollView>("scroll-semantic")
                    .expect("ScrollView")
                    .offset();
                assert!(
                    (final_offset - 350.0).abs() < 0.01,
                    "Ignored 必须发生在真实滚动边界，实际 offset={}",
                    final_offset
                );
                assert!(
                    (final_offset - before_final_offset).abs() < 0.01,
                    "边界滚轮不得移动滚动位置"
                );
                assert_eq!(
                    tree.effective_revision("scroll-semantic"),
                    before_final,
                    "边界未移动不得推进会话语义 revision"
                );
                assert!(
                    tree.poll_subscriptions(Instant::now()).is_empty(),
                    "边界继续同向滚轮不得再次推送 state_changed"
                );
                break;
            }
            assert_eq!(result, EventResult::Relayout);
            tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
            let _ = tree.poll_subscriptions(Instant::now());
        }
        assert!(reached_bottom, "持续向下滚动必须到达底部并返回 Ignored");
    }

    #[test]
    fn standalone_scrollbar_hover_leave_and_left_capture_contract() {
        let mut scrollbar = Scrollbar::new("x.bar", "x").tracker(400.0, 100.0, 0.0);
        scrollbar.arrange_at(Rect::new(0.0, 0.0, 10.0, 100.0), 0.25, 0.0, true);
        let inside = Pos::new(4.0, 20.0);

        let mut hover_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(&mut hover_ctx, &UiEvent::MouseMove { pos: inside }),
            EventResult::Redraw
        );
        assert!(scrollbar.hovered);

        let mut right_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(
                &mut right_ctx,
                &UiEvent::MouseDown {
                    pos: inside,
                    button: y901_ui::MouseButton::Right,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(!scrollbar.dragging);
        assert!(right_ctx.pointer_capture.is_none());

        let mut down_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(scrollbar.dragging && scrollbar.hovered);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("x.bar".to_string()))
        );

        let mut leave_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!scrollbar.hovered);
        assert!(scrollbar.dragging, "离开不得取消已捕获的滚动条拖拽");
        assert!(leave_ctx.pointer_capture.is_none());

        let mut move_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(4.0, 90.0),
                }
            ),
            EventResult::Relayout
        );

        let mut wrong_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(
                &mut wrong_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(4.0, 90.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(scrollbar.dragging, "非左键抬起不得结束滚动条拖拽");
        assert!(wrong_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(10.0, 100.0));
        assert_eq!(
            scrollbar.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(4.0, 90.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!scrollbar.dragging && scrollbar.hovered);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        scrollbar.pointer_capture_lost();
        assert!(!scrollbar.dragging && !scrollbar.hovered);
    }

    #[test]
    fn disabled_scroll_view_rejects_wheel_key_bar_drag_and_actions() {
        let metrics = FixedMetrics;
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut scroll = ScrollView::new("scroll-disabled", Box::new(ScrollChild)).disabled(true);
        let size = scroll.measure(
            &metrics,
            Constraints::loose(Size::new(100.0, 50.0)),
            &mut cache,
        );
        scroll.arrange(Rect::from_size(size), &metrics, &mut cache);

        assert!(scroll.is_disabled());
        assert!(scroll.bar.is_disabled());
        assert!(!scroll.focusable(), "禁用滚动容器不得进入 Tab 顺序");
        let semantics = scroll.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());

        let mut focus_ctx = EventCtx::new(None, size);
        focus_ctx.focus_visible = true;
        assert_eq!(
            scroll.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored,
            "禁用滚动容器不得接受直接 Focus(true)"
        );
        assert!(!scroll.focused && !scroll.focus_visible);

        let mut ctx = EventCtx::new(None, size);
        let before = scroll.offset();
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: -120.0,
                    pos: Pos::new(10.0, 10.0),
                    mods: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Scroll {
                    pos: Pos::new(10.0, 10.0),
                    delta: ScrollDelta::vertical(-20.0),
                    source: ScrollSource::Touch,
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::PageDown,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to".to_string(),
                    args: Json::obj().set("y", 100.0),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(scroll.offset(), before);

        let bar_center = Pos::new(scroll.bar.rect.x + 2.0, scroll.bar.rect.y + 10.0);
        assert_eq!(
            scroll.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: bar_center,
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert!(!scroll.bar.dragging);

        assert!(scroll.set_disabled(false));
        assert!(scroll.focusable());
        assert!(!scroll.bar.is_disabled());
        assert!(!scroll.semantics().actions.is_empty());
    }

    #[test]
    fn disabled_standalone_scrollbar_ignores_pointer_and_reports_disabled() {
        use y901_ui::UiTree;

        let mut bar = Scrollbar::new("bar", "target")
            .tracker(400.0, 100.0, 0.0)
            .disabled(true);
        bar.arrange_at(Rect::new(0.0, 0.0, BAR_WIDTH, 100.0), 0.25, 0.0, true);
        assert!(bar.is_disabled());
        assert!(
            <Scrollbar as Widget>::is_disabled(&bar),
            "Widget::is_disabled 必须与语义 disabled 一致"
        );
        assert!(bar.semantics().disabled);

        let mut ctx = EventCtx::new(None, Size::new(BAR_WIDTH, 100.0));
        assert_eq!(
            bar.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(4.0, 20.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: y901_ui::Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert!(!bar.dragging);

        assert!(bar.set_disabled(false));
        assert!(!bar.is_disabled());

        let mut tree = UiTree::new(Box::new(
            Scrollbar::new("sb", "target").tracker(400.0, 100.0, 0.0),
        ));
        tree.layout(Size::new(BAR_WIDTH, 100.0), &FixedMetrics);
        assert!(tree.with_node_mut("sb", &mut |widget| {
            let scrollbar = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Scrollbar>())
                .expect("Scrollbar downcast");
            assert!(scrollbar.set_disabled(true));
        }));
        assert!(tree.node_semantics("sb").expect("滚动条节点存在").disabled);
    }

    struct NestedScrollContent {
        kids: Vec<Box<dyn Widget>>,
        natural: Size,
        inner_height: f32,
        rect: Rect,
    }

    impl NestedScrollContent {
        fn new(inner: Box<dyn Widget>, natural: Size, inner_height: f32) -> Self {
            Self {
                kids: vec![inner],
                natural,
                inner_height,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for NestedScrollContent {
        fn id(&self) -> &str {
            "scroll.nested.content"
        }

        fn measure(
            &mut self,
            metrics: &dyn TextMetrics,
            constraints: Constraints,
            cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            if let Some(kid) = self.kids.first_mut() {
                cache.measure(
                    kid.as_mut(),
                    metrics,
                    Constraints::loose(Size::new(self.natural.w, self.inner_height)),
                );
            }
            constraints.constrain(self.natural)
        }

        fn arrange(
            &mut self,
            rect: Rect,
            metrics: &dyn TextMetrics,
            cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
            if let Some(kid) = self.kids.first_mut() {
                kid.arrange(
                    Rect::new(rect.x, rect.y, self.natural.w, self.inner_height),
                    metrics,
                    cache,
                );
            }
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.kids
        }

        fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.kids)
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn nested_scroll_views_chain_wheel_only_after_inner_reaches_boundary() {
        use y901_ui::{Modifiers, UiTree};

        let inner = ScrollView::new(
            "scroll.inner",
            Box::new(SizedScrollChild {
                natural: Size::new(100.0, 300.0),
                rect: Rect::ZERO,
            }),
        );
        let outer = ScrollView::new(
            "scroll.outer",
            Box::new(NestedScrollContent::new(
                Box::new(inner),
                Size::new(100.0, 500.0),
                80.0,
            )),
        );
        let mut tree = UiTree::new(Box::new(outer));
        tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
        assert_eq!(
            tree.hit_test(Pos::new(10.0, 10.0)).as_deref(),
            Some("scroll.sized-child"),
            "测试点必须命中内层滚动区域"
        );

        let wheel = UiEvent::Wheel {
            pos: Pos::new(10.0, 10.0),
            delta: -120.0,
            mods: Modifiers::default(),
        };

        assert_eq!(tree.dispatch(&wheel), EventResult::Relayout);
        tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
        let inner_offset = tree
            .node_as_mut::<ScrollView>("scroll.inner")
            .expect("inner ScrollView")
            .offset();
        let outer_offset = tree
            .node_as_mut::<ScrollView>("scroll.outer")
            .expect("outer ScrollView")
            .offset();
        assert!(inner_offset > 0.0, "内层应消费滚轮并滚动");
        assert_eq!(outer_offset, 0.0, "内层能滚动时不得同时拉动外层");

        let mut chained = false;
        for _ in 0..16 {
            let before_inner = tree
                .node_as_mut::<ScrollView>("scroll.inner")
                .expect("inner ScrollView")
                .offset();
            let result = tree.dispatch(&wheel);
            tree.layout(Size::new(100.0, 50.0), &FixedMetrics);
            let after_inner = tree
                .node_as_mut::<ScrollView>("scroll.inner")
                .expect("inner ScrollView")
                .offset();
            let after_outer = tree
                .node_as_mut::<ScrollView>("scroll.outer")
                .expect("outer ScrollView")
                .offset();
            if (after_inner - before_inner).abs() < 0.001 && after_outer > 0.0 {
                assert_eq!(
                    result,
                    EventResult::Relayout,
                    "链式滚动必须由外层返回 Relayout"
                );
                chained = true;
                break;
            }
            assert!(
                after_outer <= 0.001,
                "内层还有滚动空间时外层不得移动：inner={after_inner}, outer={after_outer}"
            );
        }
        assert!(chained, "内层到达底部后，同向滚轮必须继续滚动外层");
        let inner_max = tree
            .node_as_mut::<ScrollView>("scroll.inner")
            .expect("inner ScrollView")
            .max_offset();
        let final_inner = tree
            .node_as_mut::<ScrollView>("scroll.inner")
            .expect("inner ScrollView")
            .offset();
        assert!(
            (final_inner - inner_max).abs() < 0.01,
            "链式滚动必须发生在内层真实边界：{final_inner}/{inner_max}"
        );
    }

    #[test]
    fn hidden_scrollbar_is_closed_for_snapshot_and_hit_testing() {
        use y901_ui::{Align, Flex, UiTree};

        fn tree_for(total: f32) -> UiTree {
            let bar = Scrollbar::new("bar", "viewer").tracker(total, 100.0, 0.0);
            UiTree::new(Box::new(
                Flex::column("root").align(Align::Start).push(Box::new(bar)),
            ))
        }

        let mut hidden = tree_for(40.0);
        hidden.layout(Size::new(200.0, 120.0), &FixedMetrics);
        assert!(
            hidden.snapshot().find("bar").is_none(),
            "内容未溢出的滚动条不得进入无障碍快照"
        );
        assert_ne!(
            hidden.hit_test(Pos::new(2.0, 10.0)).as_deref(),
            Some("bar"),
            "不可见滚动条不得被命中"
        );

        let mut shown = tree_for(400.0);
        shown.layout(Size::new(200.0, 120.0), &FixedMetrics);
        let snapshot = shown.snapshot();
        let node = snapshot.find("bar").expect("可见滚动条必须进入快照");
        assert!(node.semantics.exposed_to_ai);
        assert_eq!(node.semantics.label, "scrollbar");
        assert_eq!(
            shown.hit_test(Pos::new(2.0, 10.0)).as_deref(),
            Some("bar"),
            "可见滚动条必须参与命中"
        );
    }
}
