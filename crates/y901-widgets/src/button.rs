//! 官方组件：按钮。
//!
//! 它**不知道**点击之后会发生什么：
//! 只把一条 `Command::App` 交出去，由应用层决定语义。
//! 这样 Button 永远不会去认识 Terminal、FileTree 或任何别的组件。

use std::sync::Arc;

use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, FlexItem, Json, LaidOutText, Pos, Rect,
    RenderCtx, Role, Semantics, Size, State, TextLayoutCache, TextMetrics, TextStyle, UiEvent,
    Widget,
};

/// 可点击按钮。点击不直接改状态，而是发一条应用命令——组件互不认识。
pub struct Button {
    id: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    label: String,
    /// 点击时发给应用层的命令名；`args` 原样透传。
    command: String,
    args: Json,
    item: FlexItem,
    rect: Rect,
    disabled: bool,
    hovered: bool,
    pressed: bool,
    /// 持久选中态（按钮组单选用）。
    selected: bool,
    /// 是否拥有键盘焦点（Tab 切过来时为 true）。
    focused: bool,
    /// 焦点环是否可见（`:focus-visible`）：指针点击聚焦为 false，键盘/程序化聚焦为 true。
    focus_visible: bool,
    /// 外部注入的样式（`None` = 走主题）。按值持有，零分配。
    style: Option<crate::style::WidgetStyle>,
    /// 单条文本排版快照：measure / min-content / render 共用。
    layout_cache: TextLayoutCache,
}

impl Button {
    /// 新建按钮：`id` 树内唯一，`label` 是显示文字。
    ///
    /// 默认点击发送 `click` 命令（无参数），可用 `on_click` 覆盖。
    /// 副作用：无。
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            id,
            key,
            label: label.into(),
            command: "click".to_string(),
            args: Json::obj(),
            item: FlexItem::default(),
            rect: Rect::ZERO,
            disabled: false,
            hovered: false,
            pressed: false,
            selected: false,
            focused: false,
            focus_visible: false,
            style: None,
            layout_cache: TextLayoutCache::new(),
        }
    }

    /// 点击时发什么命令 —— 由使用方指定，按钮不解释。
    pub fn on_click(mut self, command: impl Into<String>, args: Json) -> Self {
        self.command = command.into();
        self.args = args;
        self
    }

    /// 选中态（构建器）：用于"按钮组单选"（主题切换、模式选择等）。
    ///
    /// 返回：自身。副作用：无（只改字段，渲染时映射到 `State::Selected`）。
    pub fn selected(mut self, on: bool) -> Self {
        self.selected = on;
        self
    }

    /// 运行时切换选中态。
    ///
    /// 副作用：只改字段——**不自动标脏**（组件碰不到 `UiTree`）。
    /// 调用方随后必须 `tree.invalidate(id)`。
    pub fn set_selected(&mut self, on: bool) {
        self.selected = on;
    }

    /// 禁用按钮：不参与 Tab 遍历，点击不再发命令。
    ///
    /// 返回：自身。副作用：语义里 `disabled=true`（外部工具可见）；
    /// 视觉上使用 `State::Disabled` 的配色。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置 flex 伸缩参数（宽/高策略）。
    ///
    /// 返回：自身。副作用：无（只在父容器测量时被读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    fn inside(&self, pos: Pos) -> bool {
        self.rect.contains(pos)
    }

    /// 注入样式（覆盖背景/圆角/描边/焦点圈）。
    ///
    /// 输入：样式值（`Copy`）。返回：`self`（链式）。
    /// 注意：不会自动标脏——调用方需 `tree.invalidate(id)`。
    pub fn style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// 运行时更换样式（`None` = 恢复主题）。
    pub fn set_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        if self.style == style {
            return false;
        }
        self.style = style;
        true
    }

    /// 按钮文字只做单行排版（不自动折行；显式 `\n` 仍保留）。
    fn layout(&mut self, metrics: &dyn TextMetrics) -> Arc<LaidOutText> {
        let style = TextStyle::fg(Color::WHITE);
        self.layout_cache
            .layout_shared(metrics, &self.label, &style, 0.0)
    }

    fn padded_size(layout: &LaidOutText, scale: f32) -> Size {
        // 左右各 12px、上下各 4px 内边距。
        Size::new(layout.size.w + 24.0 * scale, layout.size.h + 8.0 * scale)
    }
}

impl Widget for Button {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::BUTTON
    }

    fn focusable(&self) -> bool {
        true
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor(&self) -> y901_ui::Cursor {
        if self.disabled {
            y901_ui::Cursor::Default
        } else {
            y901_ui::Cursor::Pointer
        }
    }

    /// 向下转型：`Host` 运行时调 `set_selected` 的唯一路径
    /// （`UiTree` 不暴露具体类型，只能 `find_mut(id).as_any_mut()`）。
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let layout = self.layout(metrics);
        c.constrain(Self::padded_size(&layout, metrics.scale()))
    }

    fn min_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        Self::padded_size(&self.layout(metrics), metrics.scale())
    }

    fn max_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        Self::padded_size(&self.layout(metrics), metrics.scale())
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

    fn pointer_capture_lost(&mut self) {
        self.pressed = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if self.disabled {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseMove { pos } => {
                let was = self.hovered;
                self.hovered = self.inside(*pos);
                if was != self.hovered {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseLeave => {
                let was_hovered = self.hovered;
                let was_pressed = self.pressed;
                self.hovered = false;
                self.pressed = false;
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                if was_hovered || was_pressed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            // **键盘激活**：`Enter` / `Space`。
            //
            // 缺口是"能力只挂在一条输入路径上"的又一例：按钮有 `focusable()`、有
            // `role=button`、有 `action("click")`，但**键盘按不动** —— 只用键盘的用户
            // 能 Tab 到按钮上，然后什么都做不了。事件循环只把 `Key` 发给焦点节点，
            // 所以这里不需要再判断焦点。
            UiEvent::Key {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } => {
                // 与鼠标路径同一条副作用：发应用命令
                ctx.emit_app(self.command.clone(), self.args.clone());
                EventResult::Redraw
            }
            // 长按不能重复发命令：自动重复只对导航键有意义。
            UiEvent::KeyRepeat {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } => EventResult::Handled,
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.inside(*pos) => {
                self.pressed = true;
                self.hovered = true;
                ctx.request_focus(self.id.clone());
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseUp { pos, button, .. } => {
                let was_pressed = self.pressed;
                self.pressed = false;
                if !was_pressed {
                    return EventResult::Ignored;
                }
                ctx.release_pointer_capture();
                let inside = self.inside(*pos);
                self.hovered = inside;
                if *button == y901_ui::MouseButton::Left && inside {
                    // 只发意图，不关心谁处理、处理什么
                    ctx.emit_app(self.command.clone(), self.args.clone());
                    EventResult::Redraw
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::Action { name, .. } if name == "click" => {
                ctx.emit_app(self.command.clone(), self.args.clone());
                EventResult::Redraw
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
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        // 颜色全部来自主题：组件不持有任何业务色
        // 优先级：Disabled > Selected > Pressed > Hovered > Normal。
        // Selected 是**持久**状态（"当前选中的主题"），必须始终可见；
        // Pressed/Hovered 是瞬时反馈，不覆盖它。
        let state = if self.disabled {
            State::Disabled
        } else if self.selected {
            State::Selected
        } else if self.pressed {
            State::Pressed
        } else if self.hovered {
            State::Hovered
        } else if self.focused {
            // 键盘焦点：比 Normal 明显，但不盖按下/选中的语义
            State::Focused
        } else {
            State::Normal
        };
        let s = ctx.theme().style(Role::BUTTON, state);
        // 外部样式优先：有注入就用注入的，否则回到主题。
        match self.style {
            Some(style) if style.has_bg() => {
                style.paint_bg(ctx, self.rect);
                style.paint_border(ctx, self.rect);
                style.paint_focus(ctx, self.rect, self.focused && self.focus_visible);
            }
            _ => {
                ctx.fill_rect(self.rect, s.bg);
                // 主题路径下的键盘焦点：宽度/颜色来自主题焦点环令牌。
                if self.focused && self.focus_visible && state == State::Focused {
                    crate::style::paint_focus_ring(ctx, self.rect, 0.0);
                }
            }
        }

        let style = TextStyle::fg(s.fg);
        let layout = self.layout(ctx);
        let y = self.rect.y + (self.rect.h - layout.size.h) * 0.5;
        for line in &layout.lines {
            if line.start >= line.end {
                continue;
            }
            let line_text = self.label.get(line.start..line.end).unwrap_or("");
            if line_text.is_empty() {
                continue;
            }
            let x = self.rect.x + (self.rect.w - line.width) * 0.5;
            ctx.draw_text_runs(Pos::new(x, y + line.top), line_text, &style, &line.runs);
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            // **不要把命令名放进 `value`**：UIA 的 Value 是被读屏器念出来的内容，
            // 放进去就成了"保存（Ctrl+S），a11y.save"——把实现细节念给用户听。
            // 外部工具要走命令名请读 `prop("command")`。
            .prop("command", self.command.clone())
            .action("click")
            // disabled 是**顶层语义字段**，不进 state：
            // 两处重复会让外部工具困惑"哪个是真的"，也会让哈希范围含糊。
            .disabled(self.disabled)
            .prop("hovered", self.hovered.to_string())
            .prop("pressed", self.pressed.to_string())
            // 选中态是**持久状态**：放 state（结构化），供外部工具判断
            // "当前是哪个主题/模式"。hovered/pressed 是瞬时的，留在 prop。
            .state("selected", self.selected)
    }
}

/// 方便构造 App 命令的辅助函数。
pub fn app_command(name: &str) -> Command {
    Command::app(name, Json::obj())
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{ShapedLineLayout, TextCaret, TextDirection};

    /// `measure_text` 故意给出错误的单元格宽度，只有 shaped advance 才对。
    struct ShapedMetrics;

    impl TextMetrics for ShapedMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 90.0, 16.0)
        }

        fn shaped_line_full_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            Some(ShapedLineLayout {
                width: text.chars().count() as f32 * 7.0,
                carets: vec![
                    TextCaret { offset: 0, x: 0.0 },
                    TextCaret {
                        offset: text.len(),
                        x: text.chars().count() as f32 * 7.0,
                    },
                ],
                glyphs: Vec::new(),
            })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct ScaledShapedMetrics(f32);

    impl TextMetrics for ScaledShapedMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 90.0, 16.0 * self.0)
        }

        fn shaped_line_full_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            Some(ShapedLineLayout {
                width: text.chars().count() as f32 * 7.0 * self.0,
                carets: vec![
                    TextCaret { offset: 0, x: 0.0 },
                    TextCaret {
                        offset: text.len(),
                        x: text.chars().count() as f32 * 7.0 * self.0,
                    },
                ],
                glyphs: Vec::new(),
            })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.0
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    fn measure(button: &mut Button) -> Size {
        let mut cache = y901_ui::layout::LayoutCache::new();
        button.measure(
            &ShapedMetrics,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        )
    }

    #[test]
    fn button_measure_uses_shaped_advance() {
        let mut button = Button::new("save", "Save");
        let size = measure(&mut button);
        assert_eq!(size.w, 4.0 * 7.0 + 24.0, "必须用 shaped 宽度，不是单元格宽");
        assert_eq!(size.h, 16.0 + 8.0);
    }

    #[test]
    fn button_padding_scales_with_dpi() {
        let mut button = Button::new("save", "Save");
        let metrics = ScaledShapedMetrics(2.0);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = button.measure(
            &metrics,
            Constraints::loose(Size::new(2000.0, 2000.0)),
            &mut cache,
        );
        assert_eq!(size.w, 4.0 * 14.0 + 48.0);
        assert_eq!(size.h, 32.0 + 16.0);
        assert_eq!(button.min_content_size(&metrics, &mut cache), size);
        assert_eq!(button.max_content_size(&metrics, &mut cache), size);
    }

    #[test]
    fn button_min_and_max_content_match_single_line_geometry() {
        let mut button = Button::new("save", "Save");
        let measured = measure(&mut button);
        let mut cache = y901_ui::layout::LayoutCache::new();
        assert_eq!(
            button.min_content_size(&ShapedMetrics, &mut cache),
            measured
        );
        assert_eq!(
            button.max_content_size(&ShapedMetrics, &mut cache),
            measured
        );
        assert!(!button.is_width_dependent_height(), "按钮不自动折行");
        assert_eq!(
            button.height_for_width(&ShapedMetrics, 10.0, &mut cache),
            None
        );
    }

    #[test]
    fn focus_ring_only_shows_for_focus_visible_sources() {
        #[derive(Default)]
        struct RingRecorder {
            strokes: usize,
        }

        impl TextMetrics for RingRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0, 16.0)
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
                Size::new(200.0, 80.0)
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

        let mut button = Button::new("save", "Save");
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = button.measure(
            &RingRecorder::default(),
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        button.arrange(
            Rect::new(0.0, 0.0, size.w, size.h),
            &RingRecorder::default(),
            &mut cache,
        );

        let mut ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        ctx.focus_visible = false;
        assert_eq!(
            button.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = RingRecorder::default();
        button.render(&mut rec);
        assert_eq!(rec.strokes, 0, "指针点击聚焦不得画焦点环");

        let mut ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        ctx.focus_visible = true;
        assert_eq!(
            button.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一按钮再次聚焦、仅可见性变化也必须重绘"
        );
        let mut rec = RingRecorder::default();
        button.render(&mut rec);
        assert_eq!(rec.strokes, 1, "键盘/程序化聚焦必须画焦点环");

        let mut ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            button.event(&mut ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut rec = RingRecorder::default();
        button.render(&mut rec);
        assert_eq!(rec.strokes, 0, "失焦后焦点环必须消失");
    }

    #[test]
    fn button_uses_pointer_capture_and_commits_on_release_inside() {
        let mut button = Button::new("save", "Save");
        button.rect = Rect::new(10.0, 20.0, 80.0, 30.0);
        let inside = Pos::new(30.0, 30.0);
        let outside = Pos::new(200.0, 200.0);

        let mut down_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert!(button.pressed);
        assert_eq!(down_ctx.focus_request.as_deref(), Some("save"));
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("save".to_string()))
        );
        assert!(down_ctx.commands.is_empty(), "按下不得提前发命令");

        let mut move_out_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(&mut move_out_ctx, &UiEvent::MouseMove { pos: outside },),
            EventResult::Redraw
        );
        assert!(!button.hovered);
        assert!(button.pressed, "按住拖出仍保持按下直到松手或离开事件");
        let mut up_out_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(
                &mut up_out_ctx,
                &UiEvent::MouseUp {
                    pos: outside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert!(!button.pressed);
        assert!(up_out_ctx.commands.is_empty(), "拖出后松手不得发命令");
        assert_eq!(
            up_out_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let mut down_again = EventCtx::new(None, Size::new(300.0, 300.0));
        button.event(
            &mut down_again,
            &UiEvent::MouseDown {
                pos: inside,
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let mut up_inside_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(
                &mut up_inside_ctx,
                &UiEvent::MouseUp {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(up_inside_ctx.commands.len(), 1);
        assert_eq!(
            up_inside_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn button_mouse_leave_and_capture_loss_cancel_press() {
        let mut button = Button::new("save", "Save");
        button.rect = Rect::new(0.0, 0.0, 80.0, 30.0);
        let mut down_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        button.event(
            &mut down_ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(10.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let mut leave_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!button.pressed);
        assert!(!button.hovered);
        assert_eq!(
            leave_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let mut down_again = EventCtx::new(None, Size::new(300.0, 300.0));
        button.event(
            &mut down_again,
            &UiEvent::MouseDown {
                pos: Pos::new(10.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        button.pointer_capture_lost();
        assert!(!button.pressed, "捕获丢失后不得继续处于按下态");
        let mut up_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(10.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(up_ctx.commands.is_empty());
    }

    #[test]
    fn disabled_button_ignores_pointer_keyboard_and_action() {
        let mut button = Button::new("save", "Save").disabled(true);
        button.rect = Rect::new(0.0, 0.0, 80.0, 30.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(10.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            button.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            button.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(ctx.pointer_capture, None);
        assert!(ctx.commands.is_empty());
    }
}
