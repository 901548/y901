//! 官方组件：按钮。
//!
//! 它**不知道**点击之后会发生什么：
//! 只把一条 `Command::App` 交出去，由应用层决定语义。
//! 这样 Button 永远不会去认识 Terminal、FileTree 或任何别的组件。

use std::sync::Arc;

use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, FlexItem, Json, LaidOutText, Pos, Rect,
    RenderCtx, Role, Semantics, Size, State, TextLayoutCache, TextMetrics, TextStyle,
    TypographyStyle, UiEvent, Widget,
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
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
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
            typography: None,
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
    /// 仅改变视觉/语义状态且不改变几何时，应经
    /// `y901_ui::UiTree::with_node_state_mut` 事务调用；若可能改变布局或结构，
    /// 改用 `y901_ui::UiTree::with_node_mut`，或随后显式 `invalidate(id)`。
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

    /// 设置完整 Typography 样式（font family / weight / style / fallback /
    /// language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，度量、shaping 与绘制都绑定
    /// 到该样式；文字颜色仍来自按钮主题状态。与 `TextLabel::typography` 采用
    /// 同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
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

    /// 颜色、背景与装饰仍由主题状态决定；字号、字重与斜体由 typography 决定，
    /// 与 `TextLabel` 的 styled 路径保持同一口径。
    fn styled_text_style(&self, typography: &TypographyStyle, fg: Color) -> TextStyle {
        crate::style::typography_text_style(typography, fg)
    }

    /// 按钮文字只做单行排版（不自动折行；显式 `\n` 仍保留）。
    fn layout(&mut self, metrics: &dyn TextMetrics) -> Arc<LaidOutText> {
        match self.typography.clone() {
            Some(typography) => {
                self.layout_cache
                    .layout_shared_typography(metrics, &self.label, &typography, 0.0)
            }
            None => {
                let style = TextStyle::fg(Color::WHITE);
                self.layout_cache
                    .layout_shared(metrics, &self.label, &style, 0.0)
            }
        }
    }

    fn padded_size(layout: &LaidOutText, scale: f32, tokens: y901_ui::theme::ThemeTokens) -> Size {
        let pad_x = tokens.control.padding_x.max(0.0);
        let pad_y = tokens.spacing.xs.max(0.0);
        Size::new(
            layout.size.w + pad_x * 2.0 * scale,
            layout.size.h + pad_y * 2.0 * scale,
        )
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
        !self.disabled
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

    /// opt-in Typography 下的墨迹溢出（脏区外扩用），与 `TextLabel`/`TextInput`
    /// 使用同一公式；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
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
        c.constrain(Self::padded_size(
            &layout,
            metrics.scale(),
            metrics.theme_tokens(),
        ))
    }

    fn min_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        Self::padded_size(
            &self.layout(metrics),
            metrics.scale(),
            metrics.theme_tokens(),
        )
    }

    fn max_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        Self::padded_size(
            &self.layout(metrics),
            metrics.scale(),
            metrics.theme_tokens(),
        )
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
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let was_pressed = self.pressed;
                self.pressed = false;
                if !was_pressed {
                    return EventResult::Ignored;
                }
                ctx.release_pointer_capture();
                let inside = self.inside(*pos);
                self.hovered = inside;
                if inside {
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
        let tokens = *ctx.theme().tokens();
        let scale = ctx.scale().max(0.0);
        let radius = tokens.radius.md.max(0.0) * scale;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        let focus_visible = self.focused && self.focus_visible && !self.disabled;
        // 外部样式优先：背景/圆角/描边由注入样式接管，缺失的焦点环仍回退主题。
        if let Some(style) = self.style {
            let style_radius = if style.radius.is_finite() {
                style.radius.max(0.0)
            } else {
                radius
            };
            if style.has_bg() {
                style.paint_bg(ctx, self.rect);
            } else if style_radius > 0.0 {
                ctx.fill_round_rect(self.rect, s.bg, style_radius);
            } else {
                ctx.fill_rect(self.rect, s.bg);
            }
            style.paint_border(ctx, self.rect);
            if focus_visible {
                if style.focus_border.is_some() {
                    style.paint_focus(ctx, self.rect, true);
                } else {
                    crate::style::paint_focus_ring(ctx, self.rect, style_radius);
                }
            }
        } else {
            ctx.fill_round_rect(self.rect, s.bg, radius);
            if s.border.a > 0.0 {
                ctx.stroke_round_rect(
                    self.rect,
                    s.border,
                    tokens.border.width.max(0.0) * scale,
                    radius,
                );
            }
            // 主题路径下的键盘焦点：宽度/颜色来自主题焦点环令牌。
            if self.focused && self.focus_visible {
                crate::style::paint_focus_ring(ctx, self.rect, radius);
            }
        }

        let typography = self.typography.clone();
        let style = match &typography {
            Some(typography) => self.styled_text_style(typography, s.fg),
            None => TextStyle::fg(s.fg),
        };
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
            match &typography {
                Some(typography) => {
                    let offset = line.baseline - line.top;
                    let baseline_offset = if offset.is_finite() {
                        offset.max(0.0)
                    } else {
                        0.0
                    };
                    ctx.draw_text_line_styled(
                        Pos::new(x, y + line.top),
                        baseline_offset,
                        line_text,
                        &style,
                        typography,
                        &line.runs,
                        line.direction,
                    );
                }
                None => {
                    ctx.draw_text_runs(Pos::new(x, y + line.top), line_text, &style, &line.runs);
                }
            }
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            // **不要把命令名放进 `value`**：UIA 的 Value 是被读屏器念出来的内容，
            // 放进去就成了"保存（Ctrl+S），a11y.save"——把实现细节念给用户听。
            // 外部工具要走命令名请读 `prop("command")`。
            .prop("command", self.command.clone())
            // disabled 是**顶层语义字段**，不进 state：
            // 两处重复会让外部工具困惑"哪个是真的"，也会让哈希范围含糊。
            .disabled(self.disabled)
            .prop("hovered", self.hovered.to_string())
            .prop("pressed", self.pressed.to_string())
            // 选中态是**持久状态**：放 state（结构化），供外部工具判断
            // "当前是哪个主题/模式"。hovered/pressed 是瞬时的，留在 prop。
            .state("selected", self.selected);
        if !self.disabled {
            semantics = semantics.action("click");
        }
        semantics
    }
}

/// 方便构造 App 命令的辅助函数。
pub fn app_command(name: &str) -> Command {
    Command::app(name, Json::obj())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use y901_ui::{
        FontLanguage, FontMetrics, FontStyle, FontWeight, ShapedLineLayout, TextCaret,
        TextDirection, TextRun, Theme,
    };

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

            fn stroke_round_rect(&mut self, _rect: Rect, _color: Color, _width: f32, _radius: f32) {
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

    type RecordedGradient = (Rect, Color, Color, (f32, f32), f32);

    struct StyleRecorder {
        theme: Theme,
        fills: Vec<(Rect, Color, f32)>,
        strokes: Vec<(Rect, Color, f32, f32)>,
        gradients: Vec<RecordedGradient>,
    }

    impl StyleRecorder {
        fn new() -> Self {
            Self {
                theme: Theme::DARK,
                fills: Vec::new(),
                strokes: Vec::new(),
                gradients: Vec::new(),
            }
        }
    }

    impl TextMetrics for StyleRecorder {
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

    impl RenderCtx for StyleRecorder {
        fn size(&self) -> Size {
            Size::new(200.0, 80.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color, 0.0));
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push((rect, color, radius));
        }

        fn fill_gradient_round_rect(
            &mut self,
            rect: Rect,
            from: Color,
            to: Color,
            dir: (f32, f32),
            radius: f32,
        ) {
            self.gradients.push((rect, from, to, dir, radius));
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push((rect, color, width, 0.0));
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push((rect, color, width, radius));
        }

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            text.chars().count() as f32 * 7.0
        }

        fn push_clip(&mut self, _rect: Rect) {}
        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn widget_style_radius_and_border_apply_without_background_override() {
        let mut button = Button::new("save", "Save").style(
            crate::style::WidgetStyle::default()
                .radius(9.0)
                .border(Color::WHITE, 2.0),
        );
        button.rect = Rect::new(4.0, 6.0, 96.0, 32.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        event_ctx.focus_visible = true;
        assert_eq!(
            button.event(&mut event_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );

        let mut recorder = StyleRecorder::new();
        button.render(&mut recorder);
        let themed = recorder.theme.style(Role::BUTTON, State::Focused).bg;
        assert!(recorder.fills.iter().any(|(rect, color, radius)| {
            *rect == button.rect && *color == themed && *radius == 9.0
        }));
        assert!(recorder
            .strokes
            .contains(&(button.rect, Color::WHITE, 2.0, 9.0)));
        let ring = recorder.theme.tokens().focus_ring;
        let ring_rect = Rect::new(
            button.rect.x + ring.offset,
            button.rect.y + ring.offset,
            button.rect.w - ring.offset * 2.0,
            button.rect.h - ring.offset * 2.0,
        );
        assert!(recorder.strokes.iter().any(|(rect, color, width, radius)| {
            *rect == ring_rect
                && *color == ring.color
                && *width == ring.width
                && (*radius - (9.0 - ring.offset)).abs() < 0.001
        }));
    }

    #[test]
    fn widget_style_gradient_and_custom_focus_border_render_directly() {
        let from = Color::rgba(0.1, 0.3, 0.7, 1.0);
        let to = Color::rgba(0.7, 0.2, 0.4, 1.0);
        let focus = Color::rgba(1.0, 0.9, 0.2, 1.0);
        let mut button = Button::new("save", "Save").style(
            crate::style::WidgetStyle::default()
                .gradient(from, to, (1.0, 0.0))
                .radius(5.0)
                .focus_border(focus, 3.0),
        );
        button.rect = Rect::new(0.0, 0.0, 80.0, 28.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        event_ctx.focus_visible = true;
        button.event(&mut event_ctx, &UiEvent::Focus(true));

        let mut recorder = StyleRecorder::new();
        button.render(&mut recorder);
        assert_eq!(
            recorder.gradients,
            vec![(button.rect, from, to, (1.0, 0.0), 5.0)]
        );
        assert!(recorder.strokes.contains(&(button.rect, focus, 3.0, 5.0)));
        let ring = recorder.theme.tokens().focus_ring;
        assert!(
            recorder
                .strokes
                .iter()
                .all(|(_, color, _, _)| *color != ring.color),
            "自定义焦点描边必须替代主题焦点环，而不是叠加两层"
        );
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

        let mut wrong_ctx = EventCtx::new(None, Size::new(300.0, 300.0));
        assert_eq!(
            button.event(
                &mut wrong_ctx,
                &UiEvent::MouseUp {
                    pos: inside,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(button.pressed, "非左键抬起不得取消左键按下状态");
        assert!(wrong_ctx.commands.is_empty(), "非左键抬起不得提交按钮命令");
        assert!(wrong_ctx.pointer_capture.is_none());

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
        let enabled = Button::new("save-enabled", "Save").semantics();
        assert!(enabled.actions.iter().any(|action| action.name == "click"));
        let semantics = button.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());
    }

    const STYLED_PROBE_ADVANCE: f32 = 7.0;
    const STYLED_PROBE_HEIGHT: f32 = 20.0;
    const STYLED_PROBE_BASELINE: f32 = 12.0;

    #[derive(Clone, Debug)]
    struct StyledDrawCall {
        text: String,
        style: TextStyle,
        typography: TypographyStyle,
        baseline_offset: f32,
        via_line: bool,
    }

    #[derive(Default)]
    struct StyledProbe {
        measure_styled_calls: Cell<usize>,
        line_height_styled_calls: Cell<usize>,
        ink_bounds_styled_calls: Cell<usize>,
        legacy_draws: Cell<usize>,
        styled_calls: RefCell<Vec<StyledDrawCall>>,
    }

    impl TextMetrics for StyledProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn font_metrics(&self, _style: &TextStyle) -> FontMetrics {
            FontMetrics::new(8.0, 4.0, 0.0, 16.0, 0)
        }

        fn styled_metrics_supported(&self) -> bool {
            true
        }

        fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
            self.measure_styled_calls
                .set(self.measure_styled_calls.get() + 1);
            Size::new(
                text.chars().count() as f32 * STYLED_PROBE_ADVANCE,
                STYLED_PROBE_HEIGHT,
            )
        }

        fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
            self.line_height_styled_calls
                .set(self.line_height_styled_calls.get() + 1);
            STYLED_PROBE_HEIGHT
        }

        fn baseline_offset_styled(&self, _style: &TypographyStyle) -> f32 {
            STYLED_PROBE_BASELINE
        }

        fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
            self.ink_bounds_styled_calls
                .set(self.ink_bounds_styled_calls.get() + 1);
            (0.0, 26.0)
        }

        fn font_metrics_styled(&self, _style: &TypographyStyle) -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 20.0, 1000)
        }

        fn line_font_metrics_directional_styled(
            &self,
            _text: &str,
            _style: &TypographyStyle,
            _direction: TextDirection,
        ) -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 20.0, 1000)
        }

        fn line_font_metrics_with_runs_styled(
            &self,
            _text: &str,
            _style: &TypographyStyle,
            _runs: &[TextRun],
        ) -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 20.0, 1000)
        }
    }

    impl RenderCtx for StyledProbe {
        fn size(&self) -> Size {
            Size::new(300.0, 120.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _pos: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.legacy_draws.set(self.legacy_draws.get() + 1);
            text.chars().count() as f32 * 10.0
        }

        fn draw_text_styled(
            &mut self,
            _origin: Pos,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
        ) -> f32 {
            self.styled_calls.borrow_mut().push(StyledDrawCall {
                text: text.to_owned(),
                style: *style,
                typography: typography.clone(),
                baseline_offset: 0.0,
                via_line: false,
            });
            text.chars().count() as f32 * STYLED_PROBE_ADVANCE
        }

        fn draw_text_directional_styled(
            &mut self,
            _origin: Pos,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.draw_text_styled(_origin, text, style, typography)
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_text_line_styled(
            &mut self,
            _origin: Pos,
            baseline_offset: f32,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
            _runs: &[TextRun],
            _direction: TextDirection,
        ) -> f32 {
            self.styled_calls.borrow_mut().push(StyledDrawCall {
                text: text.to_owned(),
                style: *style,
                typography: typography.clone(),
                baseline_offset,
                via_line: true,
            });
            text.chars().count() as f32 * STYLED_PROBE_ADVANCE
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn styled_probe_typography() -> TypographyStyle {
        TypographyStyle::new("DejaVu Sans")
            .with_weight(FontWeight::NORMAL)
            .with_style(FontStyle::Italic)
            .with_size(18.0)
            .with_language(FontLanguage::parse("tr").expect("Turkish language tag"))
    }

    #[test]
    fn typography_button_uses_styled_measure_and_render_hooks() {
        let typography = styled_probe_typography();
        let mut button = Button::new("styled.button", "Save").typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = button.measure(
            &probe,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        let tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        assert_eq!(
            size.h,
            STYLED_PROBE_HEIGHT + tokens.spacing.xs * 2.0,
            "styled 按钮高度必须来自 line_height_styled"
        );
        assert_eq!(
            size.w,
            4.0 * STYLED_PROBE_ADVANCE + tokens.control.padding_x * 2.0,
            "styled 按钮宽度必须来自 measure_text_styled"
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(button.ink_overflow(&probe), Some(6.0));
        assert!(probe.ink_bounds_styled_calls.get() > 0);

        button.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        button.render(&mut probe);
        assert_eq!(
            probe.legacy_draws.get(),
            0,
            "styled 按钮不得调用 legacy 文本绘制"
        );
        let calls = probe.styled_calls.borrow();
        let call = calls
            .iter()
            .find(|call| call.text == "Save" && call.typography == typography)
            .expect("按钮文字必须带完整 TypographyStyle 走 styled 绘制");
        assert_eq!(call.style.size, Some(18.0));
        assert!(call.style.italic);
        assert!(!call.style.bold);
        assert!(call.via_line);
        assert_eq!(call.baseline_offset, STYLED_PROBE_BASELINE);
    }

    #[test]
    fn legacy_button_without_typography_never_uses_styled_hooks() {
        let mut button = Button::new("legacy.button", "Save");
        let probe = StyledProbe::default();
        let mut cache = y901_ui::layout::LayoutCache::new();
        let size = button.measure(
            &probe,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        assert_eq!(size.h, 16.0 + 8.0);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(button.ink_overflow(&probe), None);

        button.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        button.render(&mut probe);
        assert!(probe.legacy_draws.get() > 0);
        assert!(
            probe.styled_calls.borrow().is_empty(),
            "未 opt-in typography 的按钮不得进入 styled 绘制"
        );
    }
}
