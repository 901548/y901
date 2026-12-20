//! 通用分栏：可拖拽的两栏容器（左右 / 上下）。
//!
//! 与现有机制的关系：
//! - 拖拽用**指针捕获**，鼠标移出分栏也能继续拖；
//! - 比例变化只影响 `arrange`，不触发 `measure` 失效（尺寸约束没变）；
//! - `cursor()` 让应用层在悬浮分隔条时把鼠标变成左右/上下箭头。

use y901_ui::{
    Axis, Constraints, Cursor, Edges, EventCtx, EventResult, FlexItem, Pos, Rect, RenderCtx, Role,
    Semantics, Size, State, TextMetrics, UiEvent, Widget,
};

/// 分隔条命中宽度（视觉 1px，热区 ±HIT_SLOP）。
const DIVIDER: f32 = 1.0;
const HIT_SLOP: f32 = 4.0;
const RATIO_STEP: f64 = 0.02;

/// 两栏分隔容器：可拖动分隔条，两侧各有最小尺寸。
pub struct SplitView {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称。
    label: String,
    /// 两栏，顺序固定：first 在左/上。
    kids: Vec<Box<dyn Widget>>,
    axis: Axis,
    /// 第一栏占比（0..1）。
    ratio: f32,
    /// 第一栏最小像素宽/高。
    min_first: f32,
    /// 第二栏最小像素宽/高。
    min_second: f32,
    rect: Rect,
    item: FlexItem,
    dragging: bool,
    hover_divider: bool,
    /// 最近一次布局的 DPI 缩放；命中热区与最小尺寸按同一口径缩放。
    scale: f32,
}

impl SplitView {
    /// 新建分栏容器：两栏 + 中间可拖拽的分隔条。
    ///
    /// 输入：`id`、`axis`（水平=左右分栏，垂直=上下分栏）、两个子节点。
    /// 返回：默认 `ratio = 0.28`、最小宽 120 / 200 像素。
    /// 副作用：无。子节点顺序即"第一栏 / 第二栏"。
    pub fn new(
        id: impl Into<String>,
        axis: Axis,
        first: Box<dyn Widget>,
        second: Box<dyn Widget>,
    ) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            kids: vec![first, second],
            axis,
            ratio: 0.28,
            min_first: 120.0,
            min_second: 200.0,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            dragging: false,
            hover_divider: false,
            scale: 1.0,
        }
    }

    /// `new(id, Axis::Horizontal, …)` 的快捷方式：左右分栏。
    ///
    /// 返回：未挂载的分栏容器。副作用：无。
    pub fn horizontal(
        id: impl Into<String>,
        first: Box<dyn Widget>,
        second: Box<dyn Widget>,
    ) -> Self {
        Self::new(id, Axis::Horizontal, first, second)
    }

    /// `new(id, Axis::Vertical, …)` 的快捷方式：上下分栏。
    ///
    /// 返回：未挂载的分栏容器。副作用：无。
    pub fn vertical(
        id: impl Into<String>,
        first: Box<dyn Widget>,
        second: Box<dyn Widget>,
    ) -> Self {
        Self::new(id, Axis::Vertical, first, second)
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置第一栏占比（0..1）。
    ///
    /// 输入：`ratio`，**会被夹到 [0.05, 0.95]**（防止把某一栏拖没）。
    /// 返回：自身。副作用：无（下一次布局生效）。
    pub fn ratio(mut self, ratio: f32) -> Self {
        self.ratio = ratio.clamp(0.05, 0.95);
        self
    }

    /// 两栏的最小尺寸（逻辑像素，按 DPI 缩放；拖拽与键盘都不会低于它）。
    ///
    /// 输入：`first` / `second`，**负数会被夹到 0**。
    /// 返回：自身。副作用：无。
    pub fn min_sizes(mut self, first: f32, second: f32) -> Self {
        self.min_first = first.max(0.0);
        self.min_second = second.max(0.0);
        self
    }

    /// 设置 flex 伸缩参数。
    ///
    /// 返回：自身。副作用：无（父容器测量时读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 当前实际占比（拖拽后的真实值，可能因最小尺寸约束而与 `ratio()` 不同）。
    ///
    /// 返回：布局后为两栏实际占比（受最小尺寸约束）；未布局时返回配置值。
    /// 副作用：无。
    pub fn current_ratio(&self) -> f32 {
        let total = self.along();
        if total > 0.0 {
            (self.first_len() / total).clamp(0.0, 1.0)
        } else {
            self.ratio
        }
    }

    fn along(&self) -> f32 {
        match self.axis {
            Axis::Horizontal => self.rect.w,
            Axis::Vertical => self.rect.h,
        }
    }

    /// 分隔条自身沿哪个方向延伸：左右分栏是竖条，上下分栏是横条。
    fn divider_orientation(&self) -> Axis {
        match self.axis {
            Axis::Horizontal => Axis::Vertical,
            Axis::Vertical => Axis::Horizontal,
        }
    }

    /// 第一块的实际主轴长度。
    ///
    /// **必须只有这一份实现**：`arrange` 用它摆两块，`divider_pos` 用它画分隔条，
    /// 命中测试与拖拽起点也用它。旧版 `arrange` 把结果按 `min_first` 钳过，
    /// 而 `divider_pos` 直接用 `ratio * total` —— 一旦 `min_first` 生效
    /// （例如 400px 宽的默认 0.28 → 112 < 120），分隔条就被画到**第一块内部**，
    /// 而真正 1px 的间隙没人画（露出背景），鼠标也得点在错的位置才能拖动。
    ///
    /// `min_second` 也在这里落实：不能只顾第一块把第二块挤成 0。
    fn first_len(&self) -> f32 {
        let total = self.along();
        if total <= 0.0 {
            return 0.0;
        }
        let want = total * self.ratio;
        let min_first = (self.min_first * self.scale).min(total);
        let min_second = (self.min_second * self.scale).min(total);
        let upper = (total - DIVIDER - min_second).max(min_first).min(total);
        want.max(min_first).min(upper).max(0.0)
    }

    /// 分隔条中心（主轴方向的绝对坐标）。
    fn divider_pos(&self) -> f32 {
        let start = match self.axis {
            Axis::Horizontal => self.rect.x,
            Axis::Vertical => self.rect.y,
        };
        start + self.first_len()
    }

    fn on_divider(&self, pos: Pos) -> bool {
        let center = self.divider_pos();
        let along = match self.axis {
            Axis::Horizontal => pos.x,
            Axis::Vertical => pos.y,
        };
        let cross_ok = match self.axis {
            Axis::Horizontal => pos.y >= self.rect.y && pos.y <= self.rect.bottom(),
            Axis::Vertical => pos.x >= self.rect.x && pos.x <= self.rect.right(),
        };
        cross_ok && (along - center).abs() <= HIT_SLOP * self.scale
    }

    /// 依据拖拽位置更新比例（受最小尺寸约束）。
    /// 按**比例**设置（键盘路径用；夹紧规则与拖拽完全一致）。
    ///
    /// 为什么复用同一套夹紧：`Home/End` 要能到两端但不能低于 `min_sizes` ——
    /// 两套夹紧逻辑分叉，就会出现"键盘能拖到鼠标拖不到的位置"。
    fn set_ratio(&mut self, ratio: f32) {
        let total = self.along();
        if total <= 0.0 {
            self.ratio = ratio.clamp(0.05, 0.95);
            return;
        }
        let min = ((self.min_first * self.scale) / total).clamp(0.0, 0.95);
        let max = (1.0 - (self.min_second * self.scale) / total).clamp(0.05, 1.0);
        self.ratio = ratio.clamp(min.min(max), max.max(min));
    }

    fn update_ratio(&mut self, pos: Pos) {
        let total = self.along();
        if total <= 0.0 {
            return;
        }
        let along = match self.axis {
            Axis::Horizontal => pos.x - self.rect.x,
            Axis::Vertical => pos.y - self.rect.y,
        };
        let min = ((self.min_first * self.scale) / total).clamp(0.0, 0.95);
        let max = (1.0 - (self.min_second * self.scale) / total).clamp(0.05, 1.0);
        let next = (along / total).clamp(min.min(max), max.max(min));
        self.ratio = next;
    }
}

impl Widget for SplitView {
    fn id(&self) -> &str {
        &self.id
    }

    /// **可聚焦**：分隔条是交互控件（键盘要能调比例）。
    fn focusable(&self) -> bool {
        true
    }

    fn role(&self) -> Role {
        // 语义角色：读屏器念“分隔条”；配色仍走 panel 槽（见 `Theme::slot`）。
        Role::SPLITTER
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.kids
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        // **结构性容器：恰好两个槽位（两侧面板）**。
        //
        // 返回 `None` 的理由同 `Scroll`：`add_node` / `remove_node` 走这条路径，
        // 允许外部增删会让 `arrange` 里的 `kids[0]` / `kids[1]` 越界 panic，
        // 或让第三个子节点永远不被布局（静默无效）。这里让它干净失败。
        None
    }

    /// 框架内部只读遍历仍可下钻。
    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.kids)
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        // 两栏都按"能占满"来测，实际尺寸在 arrange 里按比例分
        for k in self.kids.iter_mut() {
            let _ = cache.measure(k.as_mut(), m, c);
        }
        c.constrain(c.max)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = m.scale();
        let first_len = self.first_len();
        let total = self.along();
        let second_len = (total - first_len - DIVIDER).max(0.0);

        let (a, b) = match self.axis {
            Axis::Horizontal => (
                Rect::new(rect.x, rect.y, first_len, rect.h),
                Rect::new(rect.x + first_len + DIVIDER, rect.y, second_len, rect.h),
            ),
            Axis::Vertical => (
                Rect::new(rect.x, rect.y, rect.w, first_len),
                Rect::new(rect.x, rect.y + first_len + DIVIDER, rect.w, second_len),
            ),
        };

        // 正常恰好两个孩子；用 `get_mut` 把"不变量被破坏"降级为"少排一个"，
        // 不让库代码在公共路径上 panic。
        if let Some(kid) = self.kids.get_mut(0) {
            kid.arrange(a, m, cache);
        }
        if let Some(kid) = self.kids.get_mut(1) {
            kid.arrange(b, m, cache);
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn cursor(&self) -> Cursor {
        if self.hover_divider || self.dragging {
            match self.axis {
                Axis::Horizontal => Cursor::ResizeHorizontal,
                Axis::Vertical => Cursor::ResizeVertical,
            }
        } else {
            Cursor::Default
        }
    }

    fn cursor_at(&self, pos: y901_ui::Pos) -> Cursor {
        if self.dragging || self.on_divider(pos) {
            match self.axis {
                Axis::Horizontal => Cursor::ResizeHorizontal,
                Axis::Vertical => Cursor::ResizeVertical,
            }
        } else {
            Cursor::Default
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { pos, .. } if self.on_divider(*pos) || self.dragging => {
                ctx.set_pointer_capture(self.id.clone());
                self.dragging = true;
                self.update_ratio(*pos);
                ctx.request_relayout();
                EventResult::Relayout
            }
            UiEvent::MouseMove { pos } => {
                if self.dragging {
                    self.update_ratio(*pos);
                    EventResult::Relayout
                } else {
                    let was = self.hover_divider;
                    self.hover_divider = self.on_divider(*pos);
                    if was != self.hover_divider {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
            }
            UiEvent::MouseLeave => {
                if self.hover_divider {
                    self.hover_divider = false;
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            // **键盘调整**：焦点在分隔条上时，方向键改比例。
            //
            // 缺口：`SplitView` 之前**只能鼠标拖** —— 键盘用户完全无法调整两栏大小，
            // 而且 `focusable()` 是默认 `false`，连焦点都拿不到。
            // 按 `axis` 取对应方向：水平分栏（左右）用 `←/→`，垂直分栏（上下）用 `↑/↓`；
            // `Home/End` 跳到两端。夹到 `min_sizes` 之后若比例没变，返回 `Ignored` 让外层处理。
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers }
                if *modifiers == y901_ui::Modifiers::default() =>
            {
                use y901_ui::Key;
                let current = self.current_ratio();
                let target = match (self.axis, key) {
                    (Axis::Horizontal, Key::Right) => Some(current + RATIO_STEP as f32),
                    (Axis::Horizontal, Key::Left) => Some(current - RATIO_STEP as f32),
                    (Axis::Vertical, Key::Down) => Some(current + RATIO_STEP as f32),
                    (Axis::Vertical, Key::Up) => Some(current - RATIO_STEP as f32),
                    (_, Key::End) => Some(1.0),
                    (_, Key::Home) => Some(0.0),
                    _ => None,
                };
                let Some(target) = target else {
                    return EventResult::Ignored;
                };
                let before = self.current_ratio();
                self.set_ratio(target);
                if (self.current_ratio() - before).abs() < 1e-6 {
                    return EventResult::Ignored;
                }
                EventResult::Relayout
            }
            UiEvent::Action { name, .. } if name == "click" => {
                // 读屏器默认激活只负责把焦点移到分隔条；比例不变。
                ctx.request_focus(self.id.clone());
                EventResult::Handled
            }
            UiEvent::Action { name, args } if name == "set_ratio" => {
                let Some(ratio) = args.get("ratio").and_then(y901_ui::Json::as_f64) else {
                    return EventResult::Ignored;
                };
                if !ratio.is_finite() {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                let before = self.ratio;
                self.set_ratio(ratio as f32);
                if (self.ratio - before).abs() < 1e-6 {
                    EventResult::Ignored
                } else {
                    EventResult::Relayout
                }
            }
            UiEvent::Action { name, args } if name == "step" => {
                let Some(delta) = args.get("delta").and_then(y901_ui::Json::as_f64) else {
                    return EventResult::Ignored;
                };
                if !delta.is_finite() {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                let before = self.ratio;
                self.set_ratio(self.ratio + delta as f32 * RATIO_STEP as f32);
                if (self.ratio - before).abs() < 1e-6 {
                    EventResult::Ignored
                } else {
                    EventResult::Relayout
                }
            }
            UiEvent::MouseUp { .. } if self.dragging => {
                self.dragging = false;
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let theme = ctx.theme();
        let state = if self.dragging {
            State::Pressed
        } else if self.hover_divider {
            State::Hovered
        } else {
            State::Normal
        };
        let color = theme.style(Role("split_view"), state).bg;
        let bar = match self.axis {
            Axis::Horizontal => Rect::new(self.divider_pos(), self.rect.y, DIVIDER, self.rect.h),
            Axis::Vertical => Rect::new(self.rect.x, self.divider_pos(), self.rect.w, DIVIDER),
        };
        ctx.fill_rect(bar, color);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            // 名字不再硬编码英文 “split”：没设就留空（与其它组件同规矩）。
            .label(self.label.clone())
            .value(format!("{:.2}", self.ratio))
            .value_range(0.0, 1.0)
            .value_step(RATIO_STEP)
            .orientation(self.divider_orientation())
            .action("click")
            .action_spec_named("step", y901_ui::InputKind::Number, "delta")
            .action_spec_named("set_ratio", y901_ui::InputKind::Number, "ratio")
            .state("ratio", self.ratio)
            .state("dragging", self.dragging)
    }

    fn padding(&self) -> Edges {
        Edges::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Color, Modifiers, PointerCapture};

    struct Metrics(f32);

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &y901_ui::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &y901_ui::TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    struct Probe {
        id: &'static str,
        rect: Rect,
    }

    impl Probe {
        fn new(id: &'static str) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for Probe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(c.max)
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn split(axis: Axis) -> SplitView {
        SplitView::new(
            "split",
            axis,
            Box::new(Probe::new("first")),
            Box::new(Probe::new("second")),
        )
        .min_sizes(120.0, 200.0)
    }

    fn arrange(view: &mut SplitView, rect: Rect, scale: f32) {
        let mut cache = LayoutCache::new();
        view.arrange(rect, &Metrics(scale), &mut cache);
    }

    fn pos(x: f32, y: f32) -> Pos {
        Pos::new(x, y)
    }

    fn mouse_down(pos: Pos) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_up(pos: Pos) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn horizontal_layout_respects_ratio_and_minimums() {
        let mut view = split(Axis::Horizontal);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 400.0), 1.0);
        assert_eq!(view.kids[0].rect(), Rect::new(0.0, 0.0, 280.0, 400.0));
        assert_eq!(view.kids[1].rect(), Rect::new(281.0, 0.0, 719.0, 400.0));
        assert!((view.current_ratio() - 0.28).abs() < 1e-6);

        arrange(&mut view, Rect::new(0.0, 0.0, 400.0, 300.0), 1.0);
        assert_eq!(
            view.kids[0].rect().w,
            120.0,
            "愿望宽度 112 小于第一栏最小宽 120，必须夹到 120"
        );
        assert_eq!(view.kids[1].rect().w, 279.0);
        assert!((view.current_ratio() - 0.3).abs() < 1e-6);

        let mut tiny = SplitView::new(
            "tiny",
            Axis::Horizontal,
            Box::new(Probe::new("a")),
            Box::new(Probe::new("b")),
        )
        .min_sizes(120.0, 200.0);
        arrange(&mut tiny, Rect::new(0.0, 0.0, 300.0, 100.0), 1.0);
        assert!(tiny.kids[0].rect().w >= 120.0);
        assert!(tiny.kids[1].rect().w >= 0.0);
    }

    #[test]
    fn vertical_layout_and_scaled_minimums_use_physical_pixels() {
        let mut view = split(Axis::Vertical);
        arrange(&mut view, Rect::new(10.0, 20.0, 300.0, 600.0), 1.5);
        let first = view.kids[0].rect();
        let second = view.kids[1].rect();
        assert_eq!(first, Rect::new(10.0, 20.0, 300.0, 180.0));
        assert_eq!(second, Rect::new(10.0, 201.0, 300.0, 419.0));
        assert_eq!(view.divider_orientation(), Axis::Horizontal);
    }

    #[test]
    fn hover_clears_on_leave_without_cancelling_active_drag() {
        let mut view = split(Axis::Horizontal);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 400.0), 1.0);
        let on_divider = pos(view.divider_pos() + 0.5, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(1000.0, 400.0));

        assert_eq!(
            view.event(&mut ctx, &UiEvent::MouseMove { pos: on_divider }),
            EventResult::Redraw
        );
        assert!(view.hover_divider);
        assert_eq!(
            view.event(&mut ctx, &UiEvent::MouseMove { pos: on_divider }),
            EventResult::Ignored
        );
        assert_eq!(
            view.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!view.hover_divider);

        let _ = view.event(&mut ctx, &mouse_down(on_divider));
        assert!(view.dragging);
        assert_eq!(
            view.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Ignored
        );
        let mut drag_ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        assert_eq!(
            view.event(
                &mut drag_ctx,
                &UiEvent::MouseMove {
                    pos: pos(600.0, 100.0)
                }
            ),
            EventResult::Relayout
        );
        assert!((view.current_ratio() - 0.6).abs() < 1e-6);
    }

    #[test]
    fn drag_updates_ratio_with_capture_and_respects_minimums() {
        let mut view = split(Axis::Horizontal);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 400.0), 1.0);
        let mut ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        assert_eq!(
            view.event(&mut ctx, &mouse_down(pos(283.0, 100.0))),
            EventResult::Relayout
        );
        assert!(view.dragging);
        assert_eq!(
            ctx.pointer_capture,
            Some(PointerCapture::Capture("split".to_string()))
        );

        let mut move_ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        assert_eq!(
            view.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: pos(600.0, 100.0),
                },
            ),
            EventResult::Relayout
        );
        assert!((view.current_ratio() - 0.6).abs() < 1e-5);

        let mut far_left = EventCtx::new(None, Size::new(1000.0, 400.0));
        view.event(
            &mut far_left,
            &UiEvent::MouseMove {
                pos: pos(-100.0, 100.0),
            },
        );
        assert!((view.current_ratio() - 0.12).abs() < 1e-5);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 400.0), 1.0);
        assert_eq!(view.kids[0].rect().w, 120.0);

        let mut far_right = EventCtx::new(None, Size::new(1000.0, 400.0));
        view.event(
            &mut far_right,
            &UiEvent::MouseMove {
                pos: pos(2000.0, 100.0),
            },
        );
        assert!((view.current_ratio() - 0.799).abs() < 1e-5);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 400.0), 1.0);
        assert_eq!(view.kids[1].rect().w, 200.0);

        let mut up_ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        assert_eq!(
            view.event(&mut up_ctx, &mouse_up(pos(500.0, 100.0))),
            EventResult::Handled
        );
        assert!(!view.dragging);
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));
    }

    #[test]
    fn pointer_capture_loss_stops_drag_and_hover_uses_scaled_slop() {
        let mut view = split(Axis::Horizontal);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 400.0), 2.0);
        let center = view.divider_pos();
        assert!(view.on_divider(pos(center + 8.0, 100.0)));
        assert!(!view.on_divider(pos(center + 9.0, 100.0)));

        let mut hover_ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        assert_eq!(
            view.event(
                &mut hover_ctx,
                &UiEvent::MouseMove {
                    pos: pos(center, 50.0),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(view.cursor_at(pos(center, 50.0)), Cursor::ResizeHorizontal);

        let mut down_ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        view.event(&mut down_ctx, &mouse_down(pos(center, 50.0)));
        assert!(view.dragging);
        view.pointer_capture_lost();
        assert!(!view.dragging);
        let before = view.current_ratio();
        let mut move_ctx = EventCtx::new(None, Size::new(1000.0, 400.0));
        assert_eq!(
            view.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: pos(center + 100.0, 50.0),
                },
            ),
            EventResult::Redraw
        );
        assert!((view.current_ratio() - before).abs() < 1e-6);
    }

    #[test]
    fn keyboard_and_semantic_actions_adjust_ratio_and_clamp() {
        let mut view = split(Axis::Horizontal);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 300.0), 1.0);
        let key = |key| UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        };
        let mut ctx = EventCtx::new(None, Size::new(1000.0, 300.0));
        assert_eq!(
            view.event(&mut ctx, &key(y901_ui::Key::Right)),
            EventResult::Relayout
        );
        assert!((view.current_ratio() - 0.30).abs() < 1e-5);
        let mut ctx = EventCtx::new(None, Size::new(1000.0, 300.0));
        assert_eq!(
            view.event(&mut ctx, &key(y901_ui::Key::End)),
            EventResult::Relayout
        );
        assert!((view.current_ratio() - 0.799).abs() < 1e-5);
        let mut ctx = EventCtx::new(None, Size::new(1000.0, 300.0));
        assert_eq!(
            view.event(&mut ctx, &key(y901_ui::Key::Home)),
            EventResult::Relayout
        );
        assert!((view.current_ratio() - 0.12).abs() < 1e-5);

        let mut modified = EventCtx::new(None, Size::new(1000.0, 300.0));
        assert_eq!(
            view.event(
                &mut modified,
                &UiEvent::Key {
                    key: y901_ui::Key::Right,
                    modifiers: Modifiers {
                        ctrl: true,
                        ..Modifiers::default()
                    },
                },
            ),
            EventResult::Ignored
        );

        let mut action = EventCtx::new(None, Size::new(1000.0, 300.0));
        assert_eq!(
            view.event(
                &mut action,
                &UiEvent::Action {
                    name: "set_ratio".to_string(),
                    args: y901_ui::Json::obj().set("ratio", 0.5),
                },
            ),
            EventResult::Relayout
        );
        assert!((view.current_ratio() - 0.5).abs() < 1e-5);
        assert_eq!(action.focus_request.as_deref(), Some("split"));

        let mut invalid = EventCtx::new(None, Size::new(1000.0, 300.0));
        assert_eq!(
            view.event(
                &mut invalid,
                &UiEvent::Action {
                    name: "set_ratio".to_string(),
                    args: y901_ui::Json::obj().set("ratio", f64::NAN),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            view.role(),
            y901_ui::Role::SPLITTER,
            "分隔条必须暴露 splitter 语义角色"
        );
    }

    #[test]
    fn divider_is_drawn_with_theme_color() {
        struct Rec {
            fills: Vec<(Rect, Color)>,
        }
        impl TextMetrics for Rec {
            fn measure_text(&self, _: &str, _: &y901_ui::TextStyle) -> Size {
                Size::ZERO
            }
            fn line_height(&self, _: &y901_ui::TextStyle) -> f32 {
                0.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }
        impl RenderCtx for Rec {
            fn size(&self) -> Size {
                Size::new(1000.0, 300.0)
            }
            fn fill_rect(&mut self, rect: Rect, color: Color) {
                self.fills.push((rect, color));
            }
            fn stroke_rect(&mut self, _: Rect, _: Color, _: f32) {}
            fn draw_text(&mut self, _: Pos, _: &str, _: &y901_ui::TextStyle) -> f32 {
                0.0
            }
            fn push_clip(&mut self, _: Rect) {}
            fn pop_clip(&mut self) {}
        }

        let mut view = split(Axis::Horizontal);
        arrange(&mut view, Rect::new(0.0, 0.0, 1000.0, 300.0), 1.0);
        let mut rec = Rec { fills: Vec::new() };
        view.render(&mut rec);
        assert_eq!(rec.fills.len(), 1);
        let (rect, color) = rec.fills[0];
        assert_eq!(rect, Rect::new(280.0, 0.0, DIVIDER, 300.0));
        assert_eq!(
            color,
            y901_ui::Theme::DARK
                .style(y901_ui::Role("split_view"), State::Normal)
                .bg
        );
    }
}
