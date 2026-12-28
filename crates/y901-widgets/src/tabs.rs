//! Tabs：标签栏 + 内容区，切换带 200ms 过渡。
//!
//! ## 设计取舍：**叶子控件 + 绘制回调**
//!
//! 本框架的容器（Flex/ScrollView）需要把子控件暴露给树做布局与命中测试。Tabs 若走容器路线，
//! 就得处理"非激活页不参与布局"——那是**树层语义**，不是控件能单方面决定的。
//!
//! 所以第一版做成叶子控件：调用方给一个 `painter` 回调，Tabs 在内容区矩形里调它。
//! 好处：
//! - 非激活页**天然不会被画**（回调只对激活页调用）；
//! - 布局完全在 Tabs 内部，无子节点、无缓存一致性问题；
//! - 过渡动画自己持有 `Animate`，用 `Instant` 算 dt（叶子控件不必等树发 dt）。
//!
//! 代价：内容不能是"任意 Widget 组合"，得由调用方在回调里画。
//! 这是**已知限制**，写在这里而不是藏着。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

use y901_ui::{
    animation::{Animate, Easing},
    Command, Constraints, EventCtx, EventResult, FlexItem, Key, Modifiers, Pos, Rect, RenderCtx,
    Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

/// 切换过渡时长。
const SWITCH_MS: u64 = 200;
/// 过渡时内容区的水平位移（像素）。
const SLIDE_PX: f32 = 4.0;

/// 内容区绘制回调：`(index, ctx, content_rect, progress)`。
///
/// `progress` 在过渡中从 0 走到 1，静止时为 1.0——调用方可据此做额外的淡入/位移。
pub type ContentPainter = Box<dyn FnMut(usize, &mut dyn RenderCtx, Rect, f32)>;

/// 标签页控件。
pub struct Tabs {
    id: String,
    /// 标签标题
    items: Vec<String>,
    /// 当前选中索引（共享可读：测试与宿主需要不 downcast 就能观察选中项）
    selected: Rc<Cell<usize>>,
    /// 选中页变化回调。
    on_change: Option<Box<dyn Fn(usize)>>,
    /// 选中页变化时发出的命令（args = {"index": usize}）。
    change_command: Option<Command>,
    /// 内容绘制回调
    painter: ContentPainter,
    /// 布局矩形
    rect: Rect,
    /// 切换过渡（`None` = 静止）
    anim: Option<Animate>,
    /// 上一次 Tick 的时间戳（用来算 dt）
    last_tick: Option<Instant>,
    /// 是否持有键盘焦点
    focused: bool,
    /// 当前焦点是否来自需要显示焦点环的来源（键盘/程序化）。
    focus_visible: bool,
    /// 外部布局偏好（默认 `FlexItem::default()`，**不自动 fill**）。
    flex: FlexItem,
    /// 内容区高度；`None` = 使用最小高度 `BAR_H + 1.0`。
    content_height: Option<f32>,
    /// 标签栏可访问名称；空字符串表示不设名字。
    label: String,
    /// 禁用后不响应切换输入；已有过渡仍由 `Tick` 推进。
    disabled: bool,
    /// 当前悬停的标签下标。
    hovered: Option<usize>,
    /// 当前按下的标签下标（指针捕获期间）。
    pressed: Option<usize>,
    /// 最近一次布局的 DPI 缩放；无障碍虚拟页签几何与真实布局同源。
    cached_scale: f32,
    /// 最近一次布局的主题令牌快照；栏高、指示条等几何与事件/无障碍命中同源。
    cached_tokens: y901_ui::theme::ThemeTokens,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl Tabs {
    /// 创建一个 Tabs。
    ///
    /// 输入：`id`、`items`（标题列表，至少 1 项）、`painter`（内容绘制）。
    /// 行为：初始选中第 0 页。`items` 为空时补一个占位标签，避免除零与空矩形。
    pub fn new(id: impl Into<String>, items: Vec<String>, painter: ContentPainter) -> Self {
        let items = if items.is_empty() {
            vec!["untitled".to_string()]
        } else {
            items
        };
        Self {
            id: id.into(),
            items,
            selected: Rc::new(Cell::new(0)),
            on_change: None,
            change_command: None,
            painter,
            rect: Rect::ZERO,
            anim: None,
            last_tick: None,
            focused: false,
            focus_visible: false,
            flex: FlexItem::default(),
            content_height: None,
            label: String::new(),
            disabled: false,
            hovered: None,
            pressed: None,
            cached_scale: 1.0,
            cached_tokens: y901_ui::theme::ThemeTokens::DEFAULT,
            typography: None,
        }
    }

    /// 当前选中索引。
    ///
    /// **会钳到有效范围内**：`selection()` 交出去的是 `Rc<Cell<usize>>`，
    /// 应用可以写进任意值（包括 `usize::MAX`）。若这里原样返回，画内容时
    /// 应用自己的 painter 就会按越界下标取数据 —— 那是应用侧 panic。
    pub fn selected(&self) -> usize {
        self.selected.get().min(self.items.len().saturating_sub(1))
    }

    /// 选中索引的共享句柄（**约定为只读观察**；写请走 `select` / 交互）。
    ///
    /// 之所以仍然交出 `Rc<Cell<usize>>`：这是既有 API，改成只读观察器会破坏调用方。
    /// 代价是应用可以直接写越界值，所以所有**读**路径（`selected()`、painter、
    /// 无障碍标签）都做了钳制 —— 越界写入只会表现成"停在最后一个标签"，不会 panic。
    ///
    /// 直接改写 `Rc<Cell>` 也不会触发 [`Tabs::on_change`] / [`Tabs::change_command`]，
    /// 因为控件无法拦截 `Cell::set`。需要事件通知时请走 [`Tabs::select`] 或真实交互。
    pub fn selection(&self) -> Rc<Cell<usize>> {
        self.selected.clone()
    }

    /// 标签数量。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否没有标签（构造时已兜底，恒为 false；保留以配合 clippy 的 `len` 约定）。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 程序化选中某一页（越界则忽略）。
    ///
    /// 返回：`true` = 选中项发生变化。
    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.items.len() || index == self.selected.get() {
            return false;
        }
        self.selected.set(index);
        if let Some(cb) = self.on_change.as_ref() {
            cb(index);
        }
        self.start_transition();
        true
    }

    /// 设置选中页变化回调（参数 = 新的索引）。
    ///
    /// 鼠标、方向键 / Home / End、无障碍 `select` 与程序侧 [`Tabs::select`]
    /// 都会经过同一出口；同值重选不回调。直接改写 [`Tabs::selection`]
    /// 返回的 `Rc<Cell>` 无法被观测。
    pub fn on_change(mut self, f: impl Fn(usize) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 设置选中页变化命令：`args = {"index": usize}`。
    ///
    /// 只在真实输入（鼠标、键盘、无障碍动作）改变选中页时发出；
    /// 构造器初始页不会发命令。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 输入路径共用的"选中 + 命令"出口；返回是否真的变化。
    fn select_from_input(&mut self, ctx: &mut EventCtx, index: usize) -> bool {
        if !self.select(index) {
            return false;
        }
        if let Some(cmd) = self.change_command.as_ref() {
            let args = y901_ui::json::Json::obj().set("index", index as i32);
            let cmd = crate::command_with_args(cmd, args);
            ctx.emit_command(cmd);
        }
        true
    }

    /// 标签栏矩形。
    ///
    /// `scale` 由调用方传入：`measure` / `arrange` 传 `m.scale()`，
    /// `event` / `render` 传 `ctx.scale()`。**不存缓存** ——
    /// `Tabs` 没有 `&self` 公开几何 API（`bar_rect` / `content_rect` 都是私有），
    /// 所以不存在"拿不到 ctx 的调用方"。
    fn bar_rect(&self, scale: f32) -> Rect {
        let bar_h = self.cached_tokens.control.height.max(0.0) * scale;
        Rect::new(
            self.rect.x,
            self.rect.y,
            self.rect.w,
            bar_h.min(self.rect.h),
        )
    }

    /// 内容区矩形（`scale` 与 `bar_rect` 必须同源，否则栏与内容会错位）。
    fn content_rect(&self, scale: f32) -> Rect {
        let bar = self.bar_rect(scale);
        Rect::new(
            self.rect.x,
            bar.bottom(),
            self.rect.w,
            (self.rect.h - bar.h).max(0.0),
        )
    }

    /// 第 `i` 个标签的矩形（等分宽度）。
    ///
    /// 为什么等分而不是自适应：自适应要量文字宽度，会在每次布局时改变标签位置，
    /// 用户肌肉记忆会失效。等分在 2~6 个标签时更稳。
    fn tab_rect(&self, i: usize, scale: f32) -> Rect {
        let bar = self.bar_rect(scale);
        let n = self.items.len().max(1) as f32;
        let w = bar.w / n;
        Rect::new(bar.x + w * i as f32, bar.y, w, bar.h)
    }

    /// 启动切换过渡。
    ///
    /// 若已有过渡在跑，用 `retarget` 从**当前进度**续——快速连点 Tab 时不会跳回 0。
    fn start_transition(&mut self) {
        let dur = Duration::from_millis(SWITCH_MS);
        let next = match self.anim.take() {
            Some(prev) if !prev.is_done() => prev.retarget(1.0, dur, Easing::EaseInOutCubic),
            _ => Animate::new(0.0, 1.0, dur, Easing::EaseInOutCubic),
        };
        self.anim = Some(next);
    }

    /// 推进过渡（按真实时间）。返回 `true` = 需要重绘。
    fn advance(&mut self) -> bool {
        let Some(anim) = self.anim.as_mut() else {
            return false;
        };
        let now = Instant::now();
        let dt = match self.last_tick {
            Some(prev) => now.saturating_duration_since(prev),
            // 首帧：给一个极小的 dt，避免"一帧就跳完"
            None => Duration::from_millis(1),
        };
        self.last_tick = Some(now);
        let running = anim.tick(dt);
        if !running {
            self.anim = None;
            self.last_tick = None;
        }
        true
    }

    /// 当前过渡进度（静止时为 1.0）。
    fn progress(&self) -> f32 {
        self.anim.as_ref().map(|a| a.progress()).unwrap_or(1.0)
    }

    /// 外部布局偏好（宽/高/填满等）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.flex = item;
        self
    }

    /// 指定**内容区**高度；Tabs 总高 = `BAR_H + height`。
    ///
    /// 不设置时 measure 返回 `BAR_H + 1.0` —— 那是**最小高度**，不是设计意图。
    /// 实际应用应用 `flex_item(FlexItem::fill())` 让父容器分配高度，
    /// 或用本方法显式指定。
    pub fn content_height(mut self, height: f32) -> Self {
        self.content_height = Some(height);
        self
    }

    /// 设置标签栏的可访问名称（例如“工作区视图”）。
    ///
    /// 默认仍为空，避免旧调用方把某个页签标题误当成整个标签栏的名字。
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// 禁用后不参与 Tab 遍历，也不响应鼠标、键盘与无障碍切换。
    ///
    /// 程序侧 [`Tabs::select`] 仍可更新选中页；已经启动的过渡不会被冻结，
    /// `Tick` 继续推进动画直到终态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，标签文字的度量、行高与绘制
    /// 都绑定到该样式；标签栏高度与等分布局保持主题/控件既有几何。文字颜色仍
    /// 来自每个页签的交互状态。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }
}

impl Widget for Tabs {
    fn id(&self) -> &str {
        &self.id
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        // 有显式 `content_height` 就用它；否则保留**最小高度** `bar_h + 1.0`（保证内容区≥ 1px）。
        self.cached_tokens = m.theme_tokens();
        let bar = self.cached_tokens.control.height.max(0.0) * m.scale();
        let h = match self.content_height {
            Some(ch) => bar + ch.max(0.0),
            None => bar + 1.0,
        };
        c.constrain(Size::new(c.max.w, h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.cached_scale = m.scale();
        self.cached_tokens = m.theme_tokens();
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn flex(&self) -> FlexItem {
        self.flex
    }

    /// 可获得键盘焦点：树的焦点序列只收录 `focusable() == true` 的节点，
    /// 不声明就永远拿不到焦点（实测：不声明时 ArrowLeft/Right 完全不生效）。
    /// 语义角色：标签栏（旧实现没有覆盖 `role()`，默认落到 `panel` —— 读屏器念"面板"）。
    fn role(&self) -> Role {
        Role::TAB_LIST
    }

    fn focusable(&self) -> bool {
        !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn wants_tick(&self) -> bool {
        // 只有过渡在跑时才收 Tick：静止时零开销（空闲 CPU 不受影响）
        self.anim.is_some()
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Tick) {
            return if self.advance() {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }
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
        match event {
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let bar = self.bar_rect(ctx.scale());
                if !bar.contains(*pos) {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                for i in 0..self.items.len() {
                    if self.tab_rect(i, ctx.scale()).contains(*pos) {
                        self.pressed = Some(i);
                        self.hovered = Some(i);
                        ctx.set_pointer_capture(self.id.clone());
                        return EventResult::Redraw;
                    }
                }
                EventResult::Ignored
            }
            UiEvent::MouseMove { pos } => {
                let hovered = if self.bar_rect(ctx.scale()).contains(*pos) {
                    (0..self.items.len()).find(|i| self.tab_rect(*i, ctx.scale()).contains(*pos))
                } else {
                    None
                };
                if hovered == self.hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                let was_hovered = self.hovered.take().is_some();
                let was_pressed = self.pressed.take().is_some();
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                if was_hovered || was_pressed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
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
                let scale = ctx.scale();
                let bar = self.bar_rect(scale);
                let released_on = if bar.contains(*pos) {
                    (0..self.items.len()).find(|i| self.tab_rect(*i, scale).contains(*pos))
                } else {
                    None
                };
                self.hovered = released_on;
                if released_on == Some(index) {
                    if self.select_from_input(ctx, index) {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                // 不靠 `self.focused` 判断：树只会把 Key 发给**焦点节点**，
                // 而 `request_focus` 是在事件里发生的，本控件的 `focused` 字段
                // 要等广播的 `Focus(true)` 才会更新 —— 两者时机不同。
                // 只处理"无修饰键"的方向键：Ctrl+← 之类交给上层（可能表示"上一个词/页"）
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                let current = self.selected();
                match key {
                    Key::Left => {
                        let next =
                            (current + self.items.len().max(1) - 1) % self.items.len().max(1);
                        if self.select_from_input(ctx, next) {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    }
                    Key::Right => {
                        let next = (current + 1) % self.items.len().max(1);
                        if self.select_from_input(ctx, next) {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    }
                    Key::Home => {
                        if self.select_from_input(ctx, 0) {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    }
                    Key::End => {
                        if self.select_from_input(ctx, self.items.len().saturating_sub(1)) {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    }
                    _ => EventResult::Ignored,
                }
            }
            UiEvent::Action { name, args } if name == "select" => {
                let Some(index) = crate::action_arg_index(args, self.items.len()) else {
                    return EventResult::Ignored;
                };
                // 虚拟页签与鼠标点击同路径：读屏器选中后焦点回到标签栏，
                // 焦点代理的活动后代才能稳定指向新页签。
                ctx.request_focus(self.id.clone());
                if self.select_from_input(ctx, index) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let bar = self.bar_rect(ctx.scale());
        let tokens = self.cached_tokens;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        let hover_style = ctx.theme().style(Role::BUTTON, State::Hovered);
        let press_style = ctx.theme().style(Role::BUTTON, State::Pressed);
        let (selected_style, normal_style) = if self.disabled {
            let normal = ctx.theme().style(y901_ui::Role::BUTTON, State::Disabled);
            let selected = normal.blend_toward(
                ctx.theme().style(y901_ui::Role::BUTTON, State::Selected),
                0.35,
            );
            (selected, normal)
        } else {
            (
                ctx.theme().style(y901_ui::Role::BUTTON, State::Selected),
                ctx.theme().style(y901_ui::Role::BUTTON, State::Normal),
            )
        };

        // 标签栏底色
        ctx.fill_rect(bar, normal_style.bg);

        let n = self.items.len().max(1);
        let mut labels: Vec<(String, Rect, TextStyle)> = Vec::with_capacity(n);
        for i in 0..n {
            let r = self.tab_rect(i, ctx.scale());
            let active = i == self.selected();
            let s = if active {
                selected_style
            } else if !self.disabled && self.pressed == Some(i) {
                press_style
            } else if !self.disabled && self.hovered == Some(i) {
                hover_style
            } else {
                normal_style
            };
            if active || (!self.disabled && (self.hovered == Some(i) || self.pressed == Some(i))) {
                ctx.fill_rect(r, s.bg);
            }
            let ts = match &self.typography {
                Some(typography) => crate::style::typography_text_style(typography, s.fg),
                None => TextStyle::fg(s.fg),
            };
            labels.push((self.items[i].clone(), r, ts));
        }

        // 选中标签的下划线（过渡时随进度从 0 长到满宽）
        let p = self.progress();
        let sel_rect = self.tab_rect(self.selected(), ctx.scale());
        let indicator_h = tokens.border.emphasis.max(0.0) * ctx.scale();
        let indicator_w = sel_rect.w * p.clamp(0.0, 1.0);
        if indicator_h > 0.0 && indicator_w > 0.0 {
            ctx.fill_rect(
                Rect::new(
                    sel_rect.x,
                    sel_rect.bottom() - indicator_h,
                    indicator_w,
                    indicator_h,
                ),
                selected_style.fg,
            );
        }

        // 标签文字最后画，保证盖在下划线上方
        for (text, r, ts) in labels {
            let (tw, line_h) = match &self.typography {
                Some(typography) => (
                    ctx.measure_text_styled(&text, typography).w,
                    ctx.line_height_styled(typography),
                ),
                None => (ctx.measure_text(&text, &ts).w, ctx.line_height(&ts)),
            };
            let x = r.x + (r.w - tw) * 0.5;
            let y = r.y + (r.h - line_h) * 0.5;
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(Pos::new(x, y), &text, &ts, typography);
                }
                None => {
                    ctx.draw_text(Pos::new(x, y), &text, &ts);
                }
            }
        }
        if self.focused && self.focus_visible && !self.disabled {
            let scale = ctx.scale();
            let radius = tokens.radius.sm.max(0.0) * scale;
            crate::style::paint_focus_ring(ctx, sel_rect, radius);
        }

        // 内容区：只在激活页上调用 painter，并施加过渡（淡入 + 右移）。
        let content = self.content_rect(ctx.scale());
        if content.w > 0.0 && content.h > 0.0 {
            ctx.push_clip(content);
            let eased = 1.0 - p; // p=0 → 完全透明
            let dx = SLIDE_PX * ctx.scale() * eased;
            ctx.push_transform(Pos::new(content.x - dx, content.y), 1.0);
            // 同上：painter 拿到的一定是有效下标（`selection()` 可能被应用写成越界值）
            let active = self.selected();
            (self.painter)(active, ctx, content, p);
            ctx.pop_transform();
            ctx.pop_clip();
            if eased > 0.0 {
                // 淡入遮罩：用背景色盖一层（与 Popup 同一手法，保持一致观感）
                let bg = ctx.background_color();
                ctx.fill_rect(
                    content,
                    y901_ui::Color::rgba(bg.r, bg.g, bg.b, eased.clamp(0.0, 1.0)),
                );
            }
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            // **名字不再借用第一个标签的标题**：旧实现把 `items[selected]` 当容器名，
            // 于是读屏器把"标签栏"念成某一个标签的名字（如"一"），
            // 用户听到的是一个标签而不是一组标签。
            .label(self.label.clone())
            .value(self.selected().to_string())
            // 处理器读取 `args.index`；声明必须与真实契约一致，否则 Web 调试入口会
            // 先放行一个无参 select，最后只得到 Ignored。
            .prop("count", self.items.len().to_string())
            .prop("selected", self.selected().to_string())
            .disabled(self.disabled)
            // 活动后代 = 当前选中的标签（键盘移动时读屏器跟着念）
            .active_descendant(format!("{}#tab{}", self.id, self.selected()));
        if !self.disabled && !self.items.is_empty() {
            sem = sem.action_spec_named("select", y901_ui::InputKind::Number, "index");
        }
        sem
    }

    /// 每个标签导出成一个 `tab` 节点（读屏器要能逐个数出来、并知道哪个选中）。
    ///
    /// 缺口：此前 `Tabs` **一个标签都不导出**，语义里只有一个容器 ——
    /// 读屏器无法列出"有几个页签、当前在第几个"，而这正是标签栏的全部意义。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        let scale = self.cached_scale;
        (0..self.items.len())
            .map(|i| {
                let r = self.tab_rect(i, scale);
                let sel = i == self.selected();
                let mut sem = y901_ui::Semantics::default()
                    .exposed(true)
                    .label(self.items[i].clone())
                    .selected(sel)
                    .prop("index", i.to_string())
                    .disabled(self.disabled);
                if !self.disabled {
                    sem = sem.action("select");
                }
                y901_ui::NodeInfo {
                    id: format!("{}#tab{i}", self.id),
                    rect: r,
                    role: y901_ui::Role::TAB,
                    focused: false,
                    // 标签本身不是 input：`Role::TAB` 已经由角色常量的主题别名管理配色。
                    children: Vec::new(),
                    active_descendant: None,
                    semantics: sem,
                }
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_tab(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if self.disabled {
            return None;
        }
        let index = self.virtual_tab(target)?;
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "select" => {
                Some(UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::obj().set("index", index as i32),
                })
            }
            _ => None,
        }
    }
}

impl Tabs {
    /// 解析合成标签 id（`<id>#tab<index>`）。
    fn virtual_tab(&self, target: &str) -> Option<usize> {
        let index: usize = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#tab")?
            .parse()
            .ok()?;
        (index < self.items.len()).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use crate::typography_test_support::{probe_typography, StyledProbe};

    type Selection = Rc<Cell<usize>>;
    type Changes = Rc<RefCell<Vec<usize>>>;

    struct StrokeRec {
        theme: y901_ui::Theme,
        scale: f32,
        strokes: Vec<(Rect, y901_ui::Color, f32, f32)>,
        fills: Vec<(Rect, y901_ui::Color)>,
        opacities: Vec<f32>,
        opacity_pops: usize,
    }

    impl StrokeRec {
        fn new(theme: y901_ui::Theme) -> Self {
            Self::new_scaled(theme, 1.0)
        }

        fn new_scaled(theme: y901_ui::Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                strokes: Vec::new(),
                fills: Vec::new(),
                opacities: Vec::new(),
                opacity_pops: 0,
            }
        }
    }

    impl TextMetrics for StrokeRec {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            self.scale
        }
    }

    impl RenderCtx for StrokeRec {
        fn size(&self) -> Size {
            Size::new(300.0, 100.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: y901_ui::Color) {
            self.fills.push((rect, color));
        }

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

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            text.chars().count() as f32 * 7.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &y901_ui::Theme {
            &self.theme
        }

        fn push_opacity(&mut self, opacity: f32) {
            self.opacities.push(opacity);
        }

        fn pop_opacity(&mut self) {
            self.opacity_pops += 1;
        }
    }

    fn build() -> (Tabs, Selection, Changes) {
        let changes = Rc::new(RefCell::new(Vec::new()));
        let sink = changes.clone();
        let mut tabs = Tabs::new(
            "tabs",
            vec!["one".into(), "two".into(), "three".into()],
            Box::new(|_, _, _, _| {}),
        )
        .on_change(move |index| sink.borrow_mut().push(index))
        .change_command(Command::app("tabs:changed", y901_ui::json::Json::Null));
        tabs.rect = Rect::new(0.0, 0.0, 300.0, 100.0);
        let handle = tabs.selection();
        (tabs, handle, changes)
    }

    fn assert_index_command(ctx: &EventCtx, expected: usize) {
        assert_eq!(ctx.commands.len(), 1, "应恰好发出一条变化命令");
        let Some(Command::App { name, args }) = ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(name, "tabs:changed");
        assert_eq!(
            args.get("index").and_then(|value| value.as_f64()),
            Some(expected as f64),
            "命令参数必须携带真实索引"
        );
    }

    #[test]
    fn non_left_release_does_not_cancel_active_tab_press() {
        let (mut tabs, selected, changes) = build();
        let pos = Pos::new(250.0, 10.0);

        let mut down_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tabs.pressed, Some(2));

        let mut right_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(tabs.pressed, Some(2), "非左键抬起不得取消左键按压");
        assert_eq!(selected.get(), 0, "非左键抬起不得提交切换");
        assert!(changes.borrow().is_empty());
        assert!(right_ctx.pointer_capture.is_none());
        assert!(right_ctx.commands.is_empty());

        let mut up_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tabs.pressed, None);
        assert_eq!(selected.get(), 2, "随后的左键抬起仍必须提交切换");
        assert_eq!(*changes.borrow(), vec![2]);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert_index_command(&up_ctx, 2);
    }

    #[test]
    fn change_event_covers_mouse_keyboard_and_a11y_once() {
        let (mut tabs, selected, changes) = build();
        assert!(changes.borrow().is_empty(), "构造器初始页必须静默");

        let mut mouse_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut mouse_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(250.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 0, "按下不得提前切换标签页");
        assert!(mouse_ctx.commands.is_empty());
        let mut mouse_up_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut mouse_up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(250.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 2);
        assert_eq!(*changes.borrow(), vec![2]);
        assert_index_command(&mouse_up_ctx, 2);

        let mut same_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut same_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(250.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        let mut same_up_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut same_up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(250.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored,
            "同值重选不改变状态"
        );
        assert!(same_up_ctx.commands.is_empty());
        assert_eq!(*changes.borrow(), vec![2]);

        let mut key_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: Key::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 1);
        assert_eq!(*changes.borrow(), vec![2, 1]);
        assert_index_command(&key_ctx, 1);

        let mut a11y_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut a11y_ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::json::Json::obj().set("index", 0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 0);
        assert_eq!(*changes.borrow(), vec![2, 1, 0]);
        assert_index_command(&a11y_ctx, 0);

        let mut invalid_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut invalid_ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::json::Json::obj().set("index", 9),
                }
            ),
            EventResult::Ignored
        );
        assert!(invalid_ctx.commands.is_empty());
        assert_eq!(*changes.borrow(), vec![2, 1, 0]);
    }

    #[test]
    fn programmatic_select_notifies_callback_without_input_command() {
        let (mut tabs, selected, changes) = build();
        assert!(tabs.select(1));
        assert_eq!(selected.get(), 1);
        assert_eq!(*changes.borrow(), vec![1]);
        assert!(!tabs.select(1), "同值程序化选择不重复通知");
        assert_eq!(*changes.borrow(), vec![1]);
        assert!(!tabs.select(99), "越界程序化选择被忽略");
    }

    #[test]
    fn virtual_actions_and_strict_indices_match_root_semantics() {
        let (mut tabs, selected, changes) = build();
        assert!(tabs
            .semantics()
            .actions
            .iter()
            .any(|action| action.name == "select"));
        assert!(tabs.a11y_virtual_children()[0]
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "select"));

        let click = tabs
            .a11y_virtual_event(
                "tabs#tab2",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::Null,
                },
            )
            .expect("click must map to select");
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(tabs.event(&mut ctx, &click), EventResult::Redraw);
        assert_eq!(selected.get(), 2);

        let select = tabs
            .a11y_virtual_event(
                "tabs#tab1",
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::Null,
                },
            )
            .expect("canonical select must map to parent index");
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(tabs.event(&mut ctx, &select), EventResult::Redraw);
        assert_eq!(selected.get(), 1);
        assert_eq!(*changes.borrow(), vec![2, 1]);

        assert_eq!(
            tabs.a11y_virtual_parent("tabs#tab2").as_deref(),
            Some("tabs")
        );
        for target in ["tabs#tab3", "tabs#tab99", "tabs2#tab0"] {
            assert_eq!(
                tabs.a11y_virtual_parent(target),
                None,
                "{target} 不在当前虚拟子节点集合中"
            );
            assert!(
                tabs.a11y_virtual_event(
                    target,
                    &UiEvent::Action {
                        name: "click".to_string(),
                        args: y901_ui::Json::Null,
                    },
                )
                .is_none(),
                "{target} 不得翻译为越界或无归属动作"
            );
        }

        for value in [
            y901_ui::Json::from(1.5),
            y901_ui::Json::from(f64::NAN),
            y901_ui::Json::from(f64::INFINITY),
            y901_ui::Json::from(-1.0),
            y901_ui::Json::from("1"),
            y901_ui::Json::from(3.0),
        ] {
            let mut invalid_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
            assert_eq!(
                tabs.event(
                    &mut invalid_ctx,
                    &UiEvent::Action {
                        name: "select".to_string(),
                        args: y901_ui::Json::obj().set("index", value),
                    }
                ),
                EventResult::Ignored
            );
            assert!(invalid_ctx.focus_request.is_none());
            assert!(invalid_ctx.commands.is_empty());
            assert_eq!(selected.get(), 1);
        }

        let disabled = tabs.disabled(true);
        assert!(disabled.semantics().actions.is_empty());
        assert!(disabled.a11y_virtual_children()[0]
            .semantics
            .actions
            .is_empty());
        assert!(disabled
            .a11y_virtual_event(
                "tabs#tab0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::Null,
                }
            )
            .is_none());
    }

    #[test]
    fn out_of_range_selection_handle_is_clamped_for_keys_and_a11y() {
        let (mut tabs, selected, changes) = build();
        selected.set(usize::MAX);
        assert_eq!(tabs.selected(), 2);
        let children = tabs.a11y_virtual_children();
        assert_eq!(
            children
                .iter()
                .map(|child| child.semantics.selected)
                .collect::<Vec<_>>(),
            vec![Some(false), Some(false), Some(true)],
            "越界共享句柄下只有最后一个虚拟页签可报告为选中"
        );

        let mut left_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut left_ctx,
                &UiEvent::Key {
                    key: Key::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 1);
        assert_eq!(*changes.borrow(), vec![1]);

        selected.set(usize::MAX);
        let mut right_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut right_ctx,
                &UiEvent::Key {
                    key: Key::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 0);
        assert_eq!(*changes.borrow(), vec![1, 0]);
    }

    #[test]
    fn tab_drag_out_and_capture_loss_cancel_selection() {
        let (mut tabs, selected, changes) = build();
        let mut down_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(250.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("tabs".to_string()))
        );
        let mut up_outside = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut up_outside,
                &UiEvent::MouseUp {
                    pos: Pos::new(250.0, 80.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 0, "拖出标签栏后松手不得切换");
        assert!(up_outside.commands.is_empty());
        assert_eq!(
            up_outside.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let mut down_again = EventCtx::new(None, Size::new(300.0, 100.0));
        tabs.event(
            &mut down_again,
            &UiEvent::MouseDown {
                pos: Pos::new(250.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        tabs.pointer_capture_lost();
        assert_eq!(tabs.pressed, None);
        let mut orphan_up = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(
                &mut orphan_up,
                &UiEvent::MouseUp {
                    pos: Pos::new(250.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(selected.get(), 0);
        assert!(changes.borrow().is_empty());
    }

    #[test]
    fn virtual_tabs_use_arranged_dpi_scale() {
        struct Metrics(f32);
        impl TextMetrics for Metrics {
            fn measure_text(&self, text: &str, _s: &y901_ui::TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0 * self.0, 14.0 * self.0)
            }
            fn line_height(&self, _s: &y901_ui::TextStyle) -> f32 {
                14.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        let (mut tabs, _, _) = build();
        let mut cache = y901_ui::layout::LayoutCache::new();
        let metrics = Metrics(2.0);
        tabs.arrange(Rect::new(0.0, 0.0, 600.0, 200.0), &metrics, &mut cache);
        let children = tabs.a11y_virtual_children();
        assert_eq!(children.len(), 3);
        let expected = tabs.tab_rect(2, 2.0);
        assert_eq!(children[2].rect, expected);
        assert!(children[1].rect.x > children[0].rect.x);
        assert!((children[1].rect.h - children[0].rect.h).abs() < 0.01);
    }

    #[test]
    fn tabs_geometry_indicator_and_disabled_opacity_consume_theme_tokens() {
        struct Metrics {
            scale: f32,
            tokens: y901_ui::theme::ThemeTokens,
        }
        impl TextMetrics for Metrics {
            fn measure_text(&self, text: &str, _s: &y901_ui::TextStyle) -> Size {
                Size::new(
                    text.chars().count() as f32 * 7.0 * self.scale,
                    14.0 * self.scale,
                )
            }
            fn line_height(&self, _s: &y901_ui::TextStyle) -> f32 {
                14.0 * self.scale
            }
            fn scale(&self) -> f32 {
                self.scale
            }
            fn theme_tokens(&self) -> y901_ui::theme::ThemeTokens {
                self.tokens
            }
        }

        let mut tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        tokens.control.height = 44.0;
        tokens.border.emphasis = 5.0;
        tokens.disabled_opacity = 0.25;
        tokens.radius.sm = 8.0;
        let theme = y901_ui::Theme::DARK.with_tokens(tokens);
        let metrics = Metrics { scale: 2.0, tokens };

        let (tabs, _, _) = build();
        let mut tabs = tabs.content_height(0.0);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = tabs.measure(
            &metrics,
            Constraints::loose(Size::new(300.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.h, 88.0, "栏高 = control.height * DPI");
        tabs.arrange(Rect::new(0.0, 0.0, 300.0, size.h), &metrics, &mut cache);
        assert_eq!(tabs.bar_rect(2.0), Rect::new(0.0, 0.0, 300.0, 88.0));
        assert_eq!(tabs.tab_rect(1, 2.0), Rect::new(100.0, 0.0, 100.0, 88.0));

        let mut ctx = EventCtx::new(None, Size::new(300.0, 88.0));
        ctx.scale = 2.0;
        assert_eq!(
            tabs.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(250.0, 50.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(tabs.pressed, Some(2), "命中区域必须使用令牌栏高");
        let mut ctx = EventCtx::new(None, Size::new(300.0, 88.0));
        ctx.scale = 2.0;
        assert_eq!(
            tabs.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(250.0, 90.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored,
            "超过令牌栏高的位置不得命中"
        );
        tabs.pointer_capture_lost();

        tabs.anim = None;
        let mut rec = StrokeRec::new_scaled(theme, 2.0);
        tabs.render(&mut rec);
        let normal = theme.style(Role::BUTTON, State::Normal);
        let selected_style = theme.style(Role::BUTTON, State::Selected);
        assert!(
            rec.fills
                .contains(&(Rect::new(0.0, 0.0, 300.0, 88.0), normal.bg)),
            "标签栏底色高度必须来自 control.height 令牌"
        );
        assert!(
            rec.fills
                .contains(&(Rect::new(0.0, 78.0, 100.0, 10.0), selected_style.fg)),
            "选中指示条高度必须来自 border.emphasis 令牌"
        );
        assert!(rec.opacities.is_empty(), "启用态不得压入禁用透明度");

        let (disabled, _, _) = build();
        let mut disabled = disabled.disabled(true).content_height(0.0);
        disabled.arrange(Rect::new(0.0, 0.0, 300.0, 88.0), &metrics, &mut cache);
        let mut rec = StrokeRec::new_scaled(theme, 2.0);
        disabled.render(&mut rec);
        assert_eq!(
            rec.opacities,
            vec![0.25],
            "禁用态必须使用 disabled_opacity 令牌"
        );
        assert_eq!(rec.opacity_pops, 1, "透明度栈必须配对弹出");
    }

    #[test]
    fn disabled_tabs_ignore_pointer_keyboard_and_selection_action() {
        let (tabs, selected, changes) = build();
        let mut tabs = tabs.disabled(true);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        for event in [
            UiEvent::MouseDown {
                pos: Pos::new(250.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseUp {
                pos: Pos::new(250.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseMove {
                pos: Pos::new(250.0, 10.0),
            },
            UiEvent::MouseLeave,
            UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers::default(),
            },
            UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", 2),
            },
        ] {
            assert_eq!(tabs.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert_eq!(selected.get(), 0);
        assert!(changes.borrow().is_empty());
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(tabs.is_disabled());
        assert!(tabs.semantics().disabled);
    }

    #[test]
    fn focus_ring_only_shows_for_focus_visible_sources() {
        let (mut tabs, _, _) = build();

        let mut pointer_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            tabs.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(tabs.focused && !tabs.focus_visible);
        let theme = y901_ui::Theme::DARK;
        let mut rec = StrokeRec::new(theme);
        tabs.render(&mut rec);
        assert!(rec.strokes.is_empty(), "指针聚焦不得绘制焦点环");

        let mut keyboard_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            tabs.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一焦点节点从指针来源切到键盘来源也必须更新焦点可见性"
        );
        assert!(tabs.focused && tabs.focus_visible);
        assert_eq!(
            tabs.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored
        );

        let ring = theme.tokens().focus_ring;
        let mut rec = StrokeRec::new(theme);
        tabs.render(&mut rec);
        assert_eq!(
            rec.strokes,
            vec![(
                Rect::new(2.0, 2.0, 96.0, 28.0),
                ring.color,
                ring.width,
                (theme.tokens().radius.sm.max(0.0) - ring.offset).max(0.0),
            )],
            "焦点环必须围绕当前活动页签并按主题令牌内缩"
        );

        let mut blur_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            tabs.event(&mut blur_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!tabs.focused && !tabs.focus_visible);
        let mut rec = StrokeRec::new(theme);
        tabs.render(&mut rec);
        assert!(rec.strokes.is_empty());
    }

    #[test]
    fn disabled_tabs_clear_focus_visibility() {
        let (mut tabs, _, _) = build();
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        ctx.focus_visible = true;
        assert_eq!(
            tabs.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(tabs.focus_visible);

        let mut disabled = tabs.disabled(true);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        ctx.focus_visible = true;
        assert_eq!(
            disabled.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(!disabled.focused && !disabled.focus_visible);
        let mut rec = StrokeRec::new(y901_ui::Theme::DARK);
        disabled.render(&mut rec);
        assert!(rec.strokes.is_empty());
    }

    #[test]
    fn typography_tabs_use_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut tabs = Tabs::new(
            "styled.tabs",
            vec!["One".into(), "Two".into()],
            Box::new(|_, _, _, _| {}),
        )
        .content_height(80.0)
        .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = tabs.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.h, 112.0, "标签栏高度保持既有 32px 几何");
        assert_eq!(tabs.ink_overflow(&probe), Some(6.0));

        tabs.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        tabs.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].text, "One");
        assert_eq!(calls[1].text, "Two");
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        assert!((calls[0].origin.x - 39.5).abs() < 1e-4);
        assert!((calls[0].origin.y - 6.0).abs() < 1e-4);
        assert!((calls[1].origin.x - 139.5).abs() < 1e-4);
    }

    #[test]
    fn legacy_tabs_without_typography_never_use_styled_hooks() {
        let mut tabs = Tabs::new(
            "legacy.tabs",
            vec!["One".into(), "Two".into()],
            Box::new(|_, _, _, _| {}),
        )
        .content_height(80.0);
        let probe = StyledProbe::default();
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = tabs.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(tabs.ink_overflow(&probe), None);
        tabs.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        tabs.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 2);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert!(probe.styled_calls.borrow().is_empty());
    }
}
