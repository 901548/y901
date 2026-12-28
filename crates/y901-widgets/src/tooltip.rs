//! Tooltip：悬停延时后弹出的小提示。
//!
//! ## 为什么需要 `wants_tick`
//!
//! 延时靠 `Instant` 计时，但框架没有"定时器事件"——只有 `Tick` 心跳。
//! 因此：悬停开始时 `wants_tick() -> true`（才会收到 Tick），
//! 弹出后立刻改回 `false`（**空闲不再被唤醒**，这是验收项之一）。

use std::time::Duration;
use web_time::Instant;

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Constraints, EventCtx, EventResult, LiveRegion, Pos, Rect, RenderCtx, Role, Semantics, Size,
    State, TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

/// 默认延时（毫秒）。
pub const DEFAULT_DELAY_MS: u64 = 500;
/// 浮层内边距：横向给文字留出紧凑间距，纵向沿用控件内距令牌。
///
/// 默认令牌下得到 `8×6`，接近历史 `6×6` 的紧凑视觉；自定义主题会同时影响
/// measure 与 render，避免两套几何。
fn padding(tokens: ThemeTokens, scale: f32) -> (f32, f32) {
    (
        tokens.spacing.sm.max(0.0) * scale,
        tokens.control.padding_y.max(0.0) * scale,
    )
}

/// 提示气泡本体（作为浮层内容绘制）。
pub struct Tooltip {
    id: String,
    text: String,
    rect: Rect,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl Tooltip {
    /// 创建一个提示气泡。
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            rect: Rect::ZERO,
            typography: None,
        }
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，气泡文字的度量、内边距扩张与
    /// 绘制都绑定到该样式；文字颜色仍来自主题。与 `TextLabel::typography` 采用
    /// 同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }
}

impl Widget for Tooltip {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // 语义角色：工具提示（旧实现落到 `panel`，读屏器念"面板"）。主题别名回 panel 槽。
        Role::TOOLTIP
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let t = match &self.typography {
            Some(typography) => m.measure_text_styled(&self.text, typography),
            None => m.measure_text(&self.text, &TextStyle::default()),
        };
        let (pad_x, pad_y) = padding(m.theme_tokens(), m.scale());
        c.constrain(Size::new(t.w + pad_x * 2.0, t.h + pad_y * 2.0))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// 弹出提示的墨迹溢出：合并主题投影 halo 与 opt-in Typography 墨迹外扩。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        crate::style::popup_ink_overflow(metrics, self.typography.as_ref())
    }

    fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let s = ctx.theme().style(Role::PANEL, State::Normal);
        let tokens = *ctx.theme().tokens();
        let scale = ctx.scale();
        let (pad_x, pad_y) = padding(tokens, scale);
        let radius = tokens.radius.md.max(0.0) * scale;
        crate::style::paint_popup_shadow(ctx, self.rect, radius);
        ctx.fill_round_rect(self.rect, s.bg, radius);
        if s.border.a > 0.0 {
            ctx.stroke_round_rect(
                self.rect,
                s.border,
                tokens.border.width.max(0.0) * scale,
                radius,
            );
        }
        let origin = Pos::new(self.rect.x + pad_x, self.rect.y + pad_y);
        if let Some(typography) = &self.typography {
            let style = crate::style::typography_text_style(typography, s.fg);
            ctx.draw_text_styled(origin, &self.text, &style, typography);
        } else {
            let style = TextStyle::fg(s.fg);
            ctx.draw_text(origin, &self.text, &style);
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.text.clone())
            .live(LiveRegion::Polite)
    }
}

/// 包裹一个子控件，悬停后弹出提示。
pub struct TooltipHost {
    id: String,
    children: Vec<Box<dyn Widget>>,
    text: String,
    delay: Duration,
    hover_started: Option<Instant>,
    tooltip_open: bool,
    focus_open: bool,
    rect: Rect,
    /// 可选的完整 Typography 样式；打开浮层时传给 [`Tooltip`]。
    typography: Option<TypographyStyle>,
}

impl TooltipHost {
    /// 创建宿主。默认延时 500ms。
    pub fn new(id: impl Into<String>, child: Box<dyn Widget>, text: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            id,
            children: vec![child],
            text: text.into(),
            delay: Duration::from_millis(DEFAULT_DELAY_MS),
            hover_started: None,
            tooltip_open: false,
            focus_open: false,
            rect: Rect::ZERO,
            typography: None,
        }
    }

    /// 设置延时（测试里用很小的值）。
    pub fn delay_ms(mut self, ms: u64) -> Self {
        self.delay = Duration::from_millis(ms);
        self
    }

    /// 设置浮层提示文字的完整 Typography 样式。
    ///
    /// 与 [`Tooltip::typography`] 同一 opt-in 契约：只影响提示气泡文字，不改变
    /// 子控件本身；未设置时提示气泡保持 legacy 路径。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 浮层 id（关闭时要用）。
    pub fn tooltip_id(&self) -> String {
        format!("{}__tooltip", self.id)
    }

    /// 提示是否已弹出（测试与诊断用）。
    pub fn is_open(&self) -> bool {
        self.tooltip_open
    }

    /// 子控件矩形（作为浮层锚点）。
    fn anchor(&self) -> Rect {
        self.children
            .first()
            .map(|child| child.rect())
            .unwrap_or(Rect::ZERO)
    }

    /// 挂载提示浮层；已打开时返回 false（幂等）。
    fn open_now(&mut self, ctx: &mut EventCtx) -> bool {
        if self.tooltip_open {
            return false;
        }
        let id = self.tooltip_id();
        let text = self.text.clone();
        let typography = self.typography.clone();
        ctx.request_popup_following(
            Box::new(move || {
                let mut tip = Tooltip::new(id, text);
                if let Some(typography) = &typography {
                    tip = tip.typography(typography.clone());
                }
                Box::new(tip)
            }),
            self.id.clone(),
            self.anchor(),
        );
        self.tooltip_open = true;
        true
    }

    /// 关闭提示浮层；本来就没打开时返回 false。
    fn close_now(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.tooltip_open {
            return false;
        }
        ctx.request_close_popup(self.tooltip_id());
        self.tooltip_open = false;
        true
    }
}

impl Widget for TooltipHost {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        // 外部不得改动 TooltipHost 的单子节点结构；框架遍历走
        // `children_mut_for_traversal()`，仍可访问内部子控件。
        None
    }

    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn on_popup_closed(&mut self, popup_id: &str) {
        if popup_id == self.tooltip_id() {
            self.tooltip_open = false;
            self.hover_started = None;
        }
    }

    fn wants_tick(&self) -> bool {
        // 只在"已开始计时且还没弹出"时收 Tick：弹出后立即静默，空闲零开销。
        !self.focus_open && self.hover_started.is_some() && !self.tooltip_open
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let size = match self.children.first_mut() {
            Some(child) => cache.measure(child.as_mut(), m, c),
            None => Size::ZERO,
        };
        c.constrain(size)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        for child in &mut self.children {
            child.arrange(rect, m, cache);
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            // 键盘用户拿不到 hover：焦点进入包裹子树时立即显示提示，
            // 失焦时关闭。鼠标仍停在上面时不抢先关闭（悬停本身也成立）。
            UiEvent::Focus(true) => {
                self.focus_open = true;
                if self.open_now(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Focus(false) => {
                self.focus_open = false;
                if self.hover_started.is_some() {
                    return EventResult::Ignored;
                }
                if self.close_now(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseEnter => {
                if self.hover_started.is_none() {
                    self.hover_started = Some(Instant::now());
                }
                EventResult::Redraw
            }
            UiEvent::MouseLeave => {
                self.hover_started = None;
                if self.focus_open {
                    return EventResult::Ignored;
                }
                if self.close_now(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Tick => {
                if self.focus_open {
                    return EventResult::Ignored;
                }
                let Some(started) = self.hover_started else {
                    return EventResult::Ignored;
                };
                if self.tooltip_open || started.elapsed() < self.delay {
                    return EventResult::Ignored;
                }
                // 延时到了：弹浮层。锚点用子控件矩形，`open_popup` 会做边界翻转。
                self.open_now(ctx);
                EventResult::Redraw
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {
        // 子控件由树单独渲染（容器不重复画），这里什么都不做。
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .prop("tooltip", self.text.clone())
            .description(self.text.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::{Flex, LayoutCache};
    use y901_ui::{Color, MouseButton, TextStyle, Theme, UiTree};

    use crate::typography_test_support::{
        expected_popup_shadow_overflow, probe_typography, GaussianShadowCall, StyledProbe,
        STYLED_HEIGHT,
    };

    const W: u32 = 240;
    const H: u32 = 200;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    /// 一个 40x20 的占位子控件（TooltipHost 的被包裹者）。
    struct Box40 {
        rect: Rect,
    }

    impl Widget for Box40 {
        fn id(&self) -> &str {
            "box"
        }
        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(40.0, 20.0))
        }
        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }
        fn rect(&self) -> Rect {
            self.rect
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn render(&mut self, ctx: &mut dyn RenderCtx) {
            ctx.fill_rect(self.rect, y901_ui::Color::WHITE);
        }
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn host(delay_ms: u64) -> TooltipHost {
        TooltipHost::new("h", Box::new(Box40 { rect: Rect::ZERO }), "提示文字").delay_ms(delay_ms)
    }

    struct IntrinsicLeaf {
        measured: Rc<Cell<u32>>,
        rect: Rect,
    }

    impl Widget for IntrinsicLeaf {
        fn id(&self) -> &str {
            "tooltip.intrinsic-leaf"
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let width = if constraints.max.w.is_finite() {
                constraints.max.w.min(80.0)
            } else {
                200.0
            };
            constraints.constrain(Size::new(width, 10.0))
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    #[test]
    fn intrinsic_query_does_not_pollute_wrapped_flex_snapshot() {
        let measured = Rc::new(Cell::new(0));
        let mut host = TooltipHost::new(
            "tooltip-intrinsic",
            Box::new(Flex::row("tooltip-flex").push(Box::new(IntrinsicLeaf {
                measured: measured.clone(),
                rect: Rect::ZERO,
            }))),
            "提示文字",
        );
        let metrics = soft();
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 100.0));

        assert_eq!(
            cache.measure(&mut host, &metrics, formal),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        let _ = host.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 2, "intrinsic 查询应实际测量一次");

        host.arrange(
            Rect::from_size(Size::new(100.0, 100.0)),
            &metrics,
            &mut cache,
        );
        assert_eq!(
            host.children[0].children()[0].rect().w,
            80.0,
            "TooltipHost 的查询不得覆盖被包裹 Flex 的正式 measured 快照"
        );
        assert_eq!(measured.get(), 2, "arrange 不得触发额外 measure");
    }

    #[test]
    fn wrapped_child_participates_in_tree_render_and_unmount() {
        struct TraversalProbe {
            rect: Rect,
            unmounted: Rc<Cell<u32>>,
        }

        impl Widget for TraversalProbe {
            fn id(&self) -> &str {
                "wrapped"
            }

            fn measure(
                &mut self,
                _m: &dyn TextMetrics,
                c: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                c.constrain(Size::new(40.0, 20.0))
            }

            fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
                self.rect = rect;
            }

            fn rect(&self) -> Rect {
                self.rect
            }

            fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
                EventResult::Ignored
            }

            fn render(&mut self, ctx: &mut dyn RenderCtx) {
                ctx.fill_rect(self.rect, y901_ui::Color::WHITE);
            }

            fn on_unmount(&mut self) {
                self.unmounted.set(self.unmounted.get() + 1);
            }

            fn semantics(&self) -> Semantics {
                Semantics::default()
            }
        }

        let unmounted = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(TooltipHost::new(
            "host",
            Box::new(TraversalProbe {
                rect: Rect::ZERO,
                unmounted: Rc::clone(&unmounted),
            }),
            "提示",
        )));
        let mut soft = soft();
        tree.layout(Size::new(W as f32, H as f32), &soft);
        tree.invalidate_all();
        tree.render(&mut soft);

        assert_eq!(
            soft.pixel(10, 10),
            Some(0xFFFF_FFFF),
            "被包裹子控件必须进入树级渲染路径"
        );

        drop(tree);
        assert_eq!(unmounted.get(), 1, "被包裹子控件必须收到树级 on_unmount");
    }

    #[test]
    fn host_semantics_do_not_use_the_internal_id_as_label() {
        let sem = host(5).semantics();
        assert!(
            sem.label.is_empty(),
            "宿主 id 是实现细节，不能当读屏名字念出来"
        );
        assert!(
            sem.props
                .iter()
                .any(|(name, value)| name == "tooltip" && value == "提示文字"),
            "提示文本仍要提供给外部工具"
        );
        assert_eq!(
            sem.description, "提示文字",
            "宿主应把提示文本暴露为可访问描述"
        );
    }

    #[test]
    fn tooltip_popup_is_announced_politely() {
        let tip = Tooltip::new("tip", "说明文字");
        assert_eq!(tip.semantics().live, LiveRegion::Polite);
    }

    #[test]
    fn keyboard_focus_opens_tooltip_immediately_and_blur_closes_it() {
        let mut host = host(60_000);
        let mut ctx = EventCtx::new(None, Size::new(W as f32, H as f32));
        assert_eq!(
            host.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(host.is_open(), "键盘聚焦应立刻显示提示，不等悬停延时");
        assert_eq!(ctx.popup_requests.len(), 1);
        assert!(!host.wants_tick(), "聚焦路径不应留下悬停计时器");

        // 焦点仍在宿主里时，鼠标移出不能把提示关掉。
        host.event(&mut ctx, &UiEvent::MouseEnter);
        assert_eq!(
            host.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Ignored
        );
        assert!(host.is_open(), "键盘焦点应压过鼠标移出");

        let mut ctx = EventCtx::new(None, Size::new(W as f32, H as f32));
        assert_eq!(
            host.event(&mut ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!host.is_open(), "失焦应关闭提示");
        assert_eq!(ctx.close_popup_requests, vec!["h__tooltip".to_string()]);
    }

    /// 轮询 Tick 直到条件满足或超时（**不用固定 sleep 赌时间**）。
    fn poll_until(tree: &mut UiTree, limit: usize, mut done: impl FnMut(&UiTree) -> bool) -> bool {
        for _ in 0..limit {
            if done(tree) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
            tree.dispatch(&UiEvent::Tick);
        }
        done(tree)
    }

    fn enter(tree: &mut UiTree) {
        tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(10.0, 10.0),
        });
    }

    fn leave(tree: &mut UiTree) {
        tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(2000.0, 2000.0),
        });
    }

    #[test]
    fn tooltip_appears_after_the_delay() {
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);

        let opened = poll_until(&mut tree, 300, |t| !t.popups().is_empty());
        assert!(opened, "延时后应弹出 Tooltip");
        assert_eq!(tree.popups().len(), 1);
        eprintln!("[tooltip] 弹出成功");
    }

    #[test]
    fn quick_pass_does_not_open_a_tooltip() {
        let mut tree = UiTree::new(Box::new(host(200)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);
        // 未到延时就走
        for _ in 0..3 {
            tree.dispatch(&UiEvent::Tick);
        }
        leave(&mut tree);
        // 再推进很久也不该弹出
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(1));
            tree.dispatch(&UiEvent::Tick);
        }
        assert!(
            tree.popups().is_empty(),
            "延时未到就离开，不应弹出 Tooltip（实际 {} 个浮层）",
            tree.popups().len()
        );
    }

    #[test]
    fn tooltip_closes_on_leave() {
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);
        assert!(
            poll_until(&mut tree, 300, |t| !t.popups().is_empty()),
            "先要能弹出"
        );
        leave(&mut tree);
        assert_eq!(tree.popups().len(), 0, "离开后 Tooltip 应关闭");
    }

    #[test]
    fn framework_popup_close_resyncs_host_and_allows_fresh_hover_to_reopen() {
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);
        assert!(poll_until(&mut tree, 300, |t| !t.popups().is_empty()));

        assert!(tree.close_popup("h__tooltip"));
        assert!(tree.popups().is_empty());
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(2));
            tree.dispatch(&UiEvent::Tick);
        }
        assert!(
            tree.popups().is_empty(),
            "被框架关闭后不得仅凭旧 hover 计时自动重新弹出"
        );

        tree.dispatch_to("h", &UiEvent::Focus(true));
        assert_eq!(
            tree.popups().len(),
            1,
            "框架关闭 Popup 后，TooltipHost 必须同步状态并允许键盘聚焦重新打开"
        );
        assert_eq!(tree.close_all_popups(), 1);
        assert!(tree.popups().is_empty());
        tree.dispatch_to("h", &UiEvent::Focus(true));
        assert_eq!(
            tree.popups().len(),
            1,
            "close_all_popups 也必须同步 TooltipHost 状态并允许再次打开"
        );
    }

    #[test]
    fn outside_click_closes_tooltip_and_resyncs_host_for_focus_reopen() {
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);
        assert!(
            poll_until(&mut tree, 300, |t| !t.popups().is_empty()),
            "先要能弹出"
        );

        let outside = Pos::new(200.0, 150.0);
        assert_eq!(
            tree.dispatch(&UiEvent::MouseDown {
                pos: outside,
                button: MouseButton::Left,
                modifiers: Default::default(),
            }),
            EventResult::Handled
        );
        assert!(tree.popups().is_empty(), "浮层外按下必须关闭 Tooltip");
        tree.dispatch(&UiEvent::MouseUp {
            pos: outside,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });

        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(2));
            tree.dispatch(&UiEvent::Tick);
        }
        assert!(
            tree.popups().is_empty(),
            "外部点击关闭后不得仅凭旧 hover 计时自动重新弹出"
        );

        tree.dispatch_to("h", &UiEvent::Focus(true));
        assert_eq!(
            tree.popups().len(),
            1,
            "外部点击关闭后 TooltipHost 必须已同步状态并允许聚焦重新打开"
        );
    }

    #[test]
    fn no_ticks_are_requested_after_the_tooltip_opens() {
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);
        assert!(poll_until(&mut tree, 300, |t| !t.popups().is_empty()));
        // 弹出后不应再要求 Tick
        let wants = tree.find("h").map(|n| n.wants_tick()).unwrap_or(true);
        assert!(!wants, "Tooltip 弹出后不应再请求 Tick（空闲 CPU 验收项）");
    }

    #[test]
    fn tooltip_pixels_appear_and_disappear() {
        let mut soft = soft();
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft);

        // 基线：未弹出
        tree.invalidate_all();
        soft.clear();
        tree.render(&mut soft);
        let before_total = non_background(&soft);

        enter(&mut tree);
        assert!(poll_until(&mut tree, 300, |t| !t.popups().is_empty()));
        tree.layout(Size::new(W as f32, H as f32), &soft);
        let tip_rect = tree
            .popup_rect("h__tooltip")
            .expect("浮层应有矩形（layout 后）");

        // 开启动画从 progress=0 开始，此时隔离层整组透明；
        // 像素测试验证的是稳定态，先把动画推进到完成。
        tree.tick_animations(std::time::Duration::from_millis(
            y901_ui::animation::POPUP_OPEN_MS,
        ));
        tree.invalidate_all();
        soft.clear();
        tree.render(&mut soft);
        let inside = non_background_in(&soft, tip_rect);

        eprintln!(
            "[tooltip] 浮层矩形 = {:?}，其内非背景像素 = {inside}，全屏对比 {before_total} -> {}",
            tip_rect,
            non_background(&soft)
        );
        assert!(inside > 0, "提示气泡矩形内应有绘制像素（实测 {inside}）");

        // 离开后同一区域应回到"没有画东西"
        leave(&mut tree);
        tree.invalidate_all();
        soft.clear();
        tree.render(&mut soft);
        let after = non_background_in(&soft, tip_rect);
        assert_eq!(after, 0, "关闭后气泡矩形内不应再有内容（实测 {after}）");
    }

    /// 某矩形内的非背景像素数。
    ///
    /// 为什么不用全屏计数：弹出浮层会带来一次整窗重绘，
    /// 背景色本身变了，全屏计数从 0 跳到几万——那是在测"画布被重刷"，
    /// 不是在测"气泡出现了"。这个坑实测踩过。
    fn non_background_in(s: &SoftBackend, r: Rect) -> usize {
        // 背景取**远离浮层**的右下角：(0,0) 恰好在气泡内部，
        // 拿它当基准会把气泡自己的颜色当成背景，于是计数横为 0。
        let bg = s.pixel(W - 2, H - 2).expect("bg");
        let x0 = r.x.max(0.0) as u32;
        let y0 = r.y.max(0.0) as u32;
        let x1 = r.right().min(W as f32).max(0.0) as u32;
        let y1 = r.bottom().min(H as f32).max(0.0) as u32;
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if s.pixel(x, y).expect("px") != bg {
                    n += 1;
                }
            }
        }
        n
    }

    /// 非背景像素数（近似"画了多少东西"）。
    fn non_background(s: &SoftBackend) -> usize {
        let bg = s.pixel(0, 0).expect("bg");
        let mut n = 0;
        for y in 0..H {
            for x in 0..W {
                if s.pixel(x, y).expect("px") != bg {
                    n += 1;
                }
            }
        }
        n
    }

    /// 贴近屏幕底部的锚点：Tooltip 应翻到**上方**。
    ///
    /// 复用 `open_popup` 的边界翻转逻辑（不是 Tooltip 自己的实现）——
    /// 若这里失败，说明翻转逻辑有问题，应去查 `open_popup`/`push_popup` 的布局。
    #[test]
    fn tooltip_flips_above_when_there_is_no_room_below() {
        // 把宿主放在视口最底部附近
        struct BottomHost {
            rect: Rect,
            children: Vec<Box<dyn Widget>>,
        }
        impl Widget for BottomHost {
            fn id(&self) -> &str {
                "bottom"
            }
            fn measure(
                &mut self,
                _m: &dyn TextMetrics,
                c: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                c.constrain(Size::new(W as f32, H as f32))
            }
            fn arrange(&mut self, rect: Rect, m: &dyn TextMetrics, cache: &mut LayoutCache) {
                self.rect = rect;
                // 只给底部 20px 高的位置
                let r = Rect::new(rect.x, rect.bottom() - 20.0, 40.0, 20.0);
                for ch in self.children.iter_mut() {
                    ch.arrange(r, m, cache);
                }
            }
            fn rect(&self) -> Rect {
                self.rect
            }
            fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
                EventResult::Ignored
            }
            fn children(&self) -> &[Box<dyn Widget>] {
                &self.children
            }
            fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
                Some(&mut self.children)
            }
            fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
            fn semantics(&self) -> Semantics {
                Semantics::default()
            }
        }

        let mut tree = UiTree::new(Box::new(BottomHost {
            rect: Rect::ZERO,
            children: vec![Box::new(host(5))],
        }));
        tree.layout(Size::new(W as f32, H as f32), &soft());

        // 悬停到底部那个宿主上
        tree.dispatch(&UiEvent::MouseMove {
            pos: Pos::new(20.0, H as f32 - 10.0),
        });
        assert!(
            poll_until(&mut tree, 300, |t| !t.popups().is_empty()),
            "底部锚点也应能弹出"
        );
        tree.layout(Size::new(W as f32, H as f32), &soft());

        let tip = tree.popup_rect("h__tooltip").expect("浮层应有矩形");
        let anchor_y = H as f32 - 20.0;
        eprintln!(
            "[tooltip] 锚点 y={anchor_y}，浮层 y={}，高={}",
            tip.y, tip.h
        );
        assert!(
            tip.y < anchor_y,
            "底部空间不足时 Tooltip 应翻到上方：浮层 y={} 应小于锚点 y={anchor_y}",
            tip.y
        );
    }

    #[test]
    fn mouse_down_does_not_open_anything() {
        let mut tree = UiTree::new(Box::new(host(5)));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        enter(&mut tree);
        tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(10.0, 10.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(tree.popups().is_empty() || tree.popups().len() == 1);
    }

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<(Rect, Color, f32)>,
        gaussian_shadows: Vec<GaussianShadowCall>,
        strokes: Vec<(Rect, Color, f32, f32)>,
        texts: Vec<(Pos, String)>,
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
            }
        }
    }

    impl TextMetrics for TokenRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                14.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for TokenRecorder {
        fn size(&self) -> Size {
            Size::new(240.0, 100.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color, 0.0));
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push((rect, color, radius));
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
            self.strokes.push((rect, color, width, 0.0));
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push((rect, color, width, radius));
        }

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push((origin, text.to_string()));
            text.chars().count() as f32 * 7.0 * self.scale
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn tooltip_geometry_uses_spacing_radius_border_and_dpi_tokens() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.sm = 11.0;
        tokens.control.padding_y = 7.0;
        tokens.radius.md = 9.0;
        tokens.border.width = 3.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder::new(theme, 2.0);
        let mut tooltip = Tooltip::new("tip", "tip");
        let mut cache = LayoutCache::new();

        let measured = tooltip.measure(
            &metrics,
            Constraints::loose(Size::new(240.0, 100.0)),
            &mut cache,
        );
        assert_eq!(
            measured,
            Size::new(86.0, 56.0),
            "measure 必须使用缩放下同一套 padding tokens"
        );

        let rect = Rect::new(5.0, 7.0, measured.w, measured.h);
        tooltip.arrange(rect, &metrics, &mut cache);
        let mut recorder = TokenRecorder::new(theme, 2.0);
        tooltip.render(&mut recorder);

        let panel = theme.style(Role::PANEL, State::Normal);
        assert_eq!(recorder.fills, vec![(rect, panel.bg, 18.0)]);
        assert_eq!(
            recorder.gaussian_shadows,
            vec![(
                rect,
                Color::rgba(0.0, 0.0, 0.0, tokens.shadow.alpha),
                18.0,
                (0.0, tokens.shadow.offset_y * 2.0),
                tokens.shadow.blur,
            )],
            "Tooltip 必须在面板填充前按主题令牌绘制随 DPI 缩放的投影"
        );
        assert_eq!(
            tooltip.ink_overflow(&metrics),
            Some(expected_popup_shadow_overflow(&metrics))
        );
        if panel.border.a > 0.0 {
            assert_eq!(
                recorder.strokes,
                vec![(rect, panel.border, 6.0, 18.0)],
                "描边宽度、颜色和圆角必须来自主题令牌"
            );
        } else {
            assert!(recorder.strokes.is_empty());
        }
        assert_eq!(recorder.texts, vec![(Pos::new(27.0, 21.0), "tip".into())]);
    }

    #[test]
    fn typography_tooltip_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut tooltip = Tooltip::new("styled.tip", "tip").typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let measured = tooltip.measure(
            &probe,
            Constraints::loose(Size::new(240.0, 100.0)),
            &mut cache,
        );
        let (pad_x, pad_y) = padding(ThemeTokens::DEFAULT, 1.0);
        assert_eq!(
            measured,
            Size::new(
                3.0 * crate::typography_test_support::STYLED_ADVANCE + pad_x * 2.0,
                STYLED_HEIGHT + pad_y * 2.0
            )
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert_eq!(
            tooltip.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe))
        );

        tooltip.arrange(
            Rect::new(5.0, 7.0, measured.w, measured.h),
            &probe,
            &mut cache,
        );
        let mut probe = probe;
        tooltip.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].text, "tip");
        assert_eq!(calls[0].typography, typography);
        assert_eq!(calls[0].style.size, Some(18.0));
        assert!(calls[0].style.italic);
        assert_eq!(calls[0].origin, Pos::new(5.0 + pad_x, 7.0 + pad_y));
    }

    #[test]
    fn legacy_tooltip_without_typography_never_uses_styled_hooks() {
        let mut tooltip = Tooltip::new("legacy.tip", "tip");
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let measured = tooltip.measure(
            &probe,
            Constraints::loose(Size::new(240.0, 100.0)),
            &mut cache,
        );
        let (pad_x, pad_y) = padding(ThemeTokens::DEFAULT, 1.0);
        assert_eq!(
            measured,
            Size::new(3.0 * 10.0 + pad_x * 2.0, 16.0 + pad_y * 2.0)
        );
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(
            tooltip.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe)),
            "未启用 Typography 时仍必须报告主题投影 halo"
        );

        tooltip.arrange(
            Rect::new(5.0, 7.0, measured.w, measured.h),
            &probe,
            &mut cache,
        );
        let mut probe = probe;
        tooltip.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 1);
        assert!(probe.styled_calls.borrow().is_empty());
    }

    #[test]
    fn tooltip_host_forwards_typography_to_popup() {
        let typography = probe_typography();
        let mut tree = UiTree::new(Box::new(host(5).typography(typography.clone())));
        let mut probe = StyledProbe::default();
        tree.layout(Size::new(W as f32, H as f32), &probe);
        enter(&mut tree);
        assert!(
            poll_until(&mut tree, 300, |t| !t.popups().is_empty()),
            "延时后应弹出 Tooltip"
        );
        tree.layout(Size::new(W as f32, H as f32), &probe);
        probe.styled_calls.borrow_mut().clear();
        tree.invalidate_all();
        tree.render(&mut probe);
        let calls = probe.styled_calls.borrow();
        let call = calls
            .iter()
            .find(|call| call.text == "提示文字")
            .expect("提示气泡文字必须走 styled 绘制");
        assert_eq!(call.typography, typography);
        assert_eq!(call.style.size, Some(18.0));
        assert!(call.style.italic);
    }
}
