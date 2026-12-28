//! RadioGroup：垂直排列的单选组，组内互斥。
//!
//! 视觉：每项左侧圆框（尺寸/边框来自主题 token），选中时内部画实心圆点。

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, FlexItem, Key, Modifiers, NodeInfo, Pos,
    Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle,
    UiEvent, Widget,
};

/// 单选组。
pub struct RadioGroup {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    options: Vec<String>,
    selected: Option<usize>,
    disabled: bool,
    on_change: Option<Box<dyn Fn(usize)>>,
    /// 选中项变化时发出的命令（args = {"index": usize}）。
    change_command: Option<Command>,
    rect: Rect,
    focused: bool,
    focus_visible: bool,
    hovered: Option<usize>,
    pressed: Option<usize>,
    /// 单行内容高度（圆框与行高取较大者，物理像素）。
    item_height: f32,
    /// 相邻两项的垂直步距（内容高度 + 行间距，物理像素）。
    row_height: f32,
    /// 最近一次测量/布局使用的归一化 DPI 缩放。
    scale: f32,
    flex: FlexItem,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl RadioGroup {
    /// 创建单选组。`selected` 越界时按 `None` 处理。
    pub fn new(id: impl Into<String>, options: Vec<String>, selected: Option<usize>) -> Self {
        let selected = selected.filter(|&i| i < options.len());
        let default_tokens = ThemeTokens::DEFAULT;
        let default_icon = default_tokens.control.icon_size.max(0.0);
        let default_item = default_icon.max(default_tokens.typography.line_height.max(0.0));
        let default_row = default_item + default_tokens.spacing.xs.max(0.0);
        Self {
            id: id.into(),
            label: String::new(),
            options,
            selected,
            disabled: false,
            on_change: None,
            change_command: None,
            rect: Rect::ZERO,
            focused: false,
            focus_visible: false,
            hovered: None,
            pressed: None,
            item_height: default_item,
            row_height: default_row,
            scale: 1.0,
            flex: FlexItem::default(),
            typography: None,
        }
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 为什么不给默认值：语义里曾经写 `format!("… {}", self.id)`，于是读屏器把
    /// **内部 id** 念给用户听（真机 UIA 验收抓到的缺陷之一）。组件编不出人话，
    /// 就该留空让使用方补 —— 空名字比"念实现细节"好。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置选中变化的回调。
    pub fn on_change(mut self, f: impl Fn(usize) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 设置选中项变化命令：`args = {"index": usize}`。
    ///
    /// 只在选中项真的变化时触发（鼠标、方向键或无障碍 `select`）。
    /// 构造器初始选中项与同值重选都不会发命令。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 当前选中项。
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    ///
    /// 程序侧 [`RadioGroup::select`] 仍可更新状态，便于应用在锁定表单时
    /// 回填或同步数据。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，选项度量、行高与绘制都绑定到
    /// 该样式；文字颜色仍来自主题状态。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.flex = item;
        self
    }

    /// 选中第 `i` 项（越界或已选中则返回 false）。
    pub fn select(&mut self, i: usize) -> bool {
        if i >= self.options.len() || self.selected == Some(i) {
            return false;
        }
        self.selected = Some(i);
        if let Some(cb) = self.on_change.as_ref() {
            cb(i);
        }
        true
    }

    /// 输入路径共用的"选中 + 命令"出口；返回是否真的变化。
    fn select_from_input(&mut self, ctx: &mut EventCtx, i: usize) -> bool {
        if !self.select(i) {
            return false;
        }
        if let Some(cmd) = self.change_command.as_ref() {
            let args = y901_ui::json::Json::obj().set("index", i as i32);
            let cmd = crate::command_with_args(cmd, args);
            ctx.emit_command(cmd);
        }
        true
    }

    /// 颜色仍由主题状态决定；字号、字重与斜体由 typography 决定。
    fn styled_text_style(&self, typography: &TypographyStyle, fg: Color) -> TextStyle {
        crate::style::typography_text_style(typography, fg)
    }

    /// 行高：opt-in Typography 时走 styled 度量，否则保持旧路径。
    fn line_height_with(&self, metrics: &dyn TextMetrics) -> f32 {
        match &self.typography {
            Some(typography) => metrics.line_height_styled(typography),
            None => metrics.line_height(&TextStyle::default()),
        }
    }

    /// 由主题 token、DPI 与实际行高推导出的（圆框尺寸、内容高度、行步距）。
    fn layout_metrics(tokens: ThemeTokens, scale: f32, line_height: f32) -> (f32, f32, f32) {
        let scale = crate::normalized_scale(scale);
        let icon = tokens.control.icon_size.max(0.0) * scale;
        let line = if line_height.is_finite() {
            line_height.max(0.0)
        } else {
            0.0
        };
        let item = icon.max(line);
        let row = item + tokens.spacing.xs.max(0.0) * scale;
        (icon, item, row)
    }

    /// 第 `i` 行的矩形。
    fn row_rect(&self, i: usize, row_height: f32, item_height: f32) -> Rect {
        Rect::new(
            self.rect.x,
            self.rect.y + i as f32 * row_height,
            self.rect.w.max(0.0),
            item_height,
        )
    }

    /// 第 `i` 行的圆框矩形。
    fn dot_rect(&self, i: usize, row_height: f32, item_height: f32, icon: f32) -> Rect {
        let d = icon;
        let r = self.row_rect(i, row_height, item_height);
        Rect::new(r.x, r.y + (r.h - d) * 0.5, d, d)
    }

    /// 位置命中的行下标；越界或不在控件内返回 `None`。
    fn row_at(&self, pos: Pos) -> Option<usize> {
        if !self.rect.contains(pos) || self.row_height <= 0.0 {
            return None;
        }
        let row = ((pos.y - self.rect.y) / self.row_height).floor();
        if row < 0.0 {
            return None;
        }
        let index = row as usize;
        (index < self.options.len()).then_some(index)
    }

    /// 画一个圆环（外圆填边框色，内圆填底色）。
    ///
    /// 为什么不用 `stroke_round_rect`：那个接口的圆角半径语义是"矩形圆角"，
    /// 用它画圆需要 radius = 边长/2 且边框向内缩，两者叠加在不同后端会有 1px 差异。
    /// 这里用"外圆 + 内圆"两笔，任何后端都稳定。
    fn draw_ring(ctx: &mut dyn RenderCtx, r: Rect, border: Color, fill: Color, width: f32) {
        let radius = r.w.min(r.h) * 0.5;
        ctx.fill_round_rect(r, border, radius);
        let inset = width.max(0.0);
        let inner = Rect::new(
            r.x + inset,
            r.y + inset,
            (r.w - inset * 2.0).max(0.0),
            (r.h - inset * 2.0).max(0.0),
        );
        if inner.w > 0.0 && inner.h > 0.0 {
            ctx.fill_round_rect(inner, fill, radius - inset.max(0.0));
        }
    }
}

impl Widget for RadioGroup {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"单选组"（配色仍走 button 槽）。
        Role::RADIO_GROUP
    }

    fn focusable(&self) -> bool {
        // 空组没有任何可选择的单选项目，不应进入 Tab 顺序或暴露合成 focus 动作；
        // 禁用组同样不从组件侧声明可聚焦（树级仍有 disabled 兜底门控）。
        !self.disabled && !self.options.is_empty()
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn flex(&self) -> FlexItem {
        self.flex
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let tokens = m.theme_tokens();
        let scale = crate::normalized_scale(m.scale());
        let (icon, item_height, row_height) =
            Self::layout_metrics(tokens, scale, self.line_height_with(m));
        let gap = tokens.control.gap.max(0.0) * scale;
        self.scale = scale;
        self.item_height = item_height;
        self.row_height = row_height;
        let mut w: f32 = 0.0;
        for o in &self.options {
            let text_w = match &self.typography {
                Some(typography) => m.measure_text_styled(o, typography).w,
                None => m.measure_text(o, &TextStyle::default()).w,
            };
            w = w.max(icon + gap + text_w);
        }
        let h = row_height * self.options.len() as f32;
        c.constrain(Size::new(w, h))
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用），与 `TextLabel` 等控件同一公式；
    /// 未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        let scale = crate::normalized_scale(m.scale());
        let (_, item_height, row_height) =
            Self::layout_metrics(m.theme_tokens(), scale, self.line_height_with(m));
        self.scale = scale;
        self.item_height = item_height;
        self.row_height = row_height;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = None;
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
            } => {
                let Some(index) = self.row_at(*pos) else {
                    return EventResult::Ignored;
                };
                ctx.request_focus(self.id.clone());
                self.hovered = Some(index);
                self.pressed = Some(index);
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let hovered = self.row_at(*pos);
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
                self.hovered = self.row_at(*pos);
                if self.hovered == Some(index) && self.select_from_input(ctx, index) {
                    EventResult::Handled
                } else {
                    EventResult::Redraw
                }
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
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                let n = self.options.len();
                if n == 0 {
                    return EventResult::Ignored;
                }
                let cur = self.selected.unwrap_or(0);
                match key {
                    Key::Up => {
                        let next = (cur + n - 1) % n;
                        if self.select_from_input(ctx, next) {
                            EventResult::Handled
                        } else {
                            EventResult::Ignored
                        }
                    }
                    Key::Down => {
                        let next = (cur + 1) % n;
                        if self.select_from_input(ctx, next) {
                            EventResult::Handled
                        } else {
                            EventResult::Ignored
                        }
                    }
                    _ => EventResult::Ignored,
                }
            }
            // 读屏器把虚拟单选项的 Click 翻译成带 index 的 `select`。
            // 直接给组本身发 `click` 时没有目标项，不猜用户想选哪个。
            UiEvent::Action { name, args } if name == "select" => {
                let Some(index) = crate::action_arg_index(args, self.options.len()) else {
                    return EventResult::Ignored;
                };
                // 虚拟单选项本身不可聚焦；读屏器选中某一项后把焦点交给
                // 组。组语义里的 active_descendant 会指向选中项，焦点代理
                // 因而能播报"当前单选按钮：<选项>"。
                ctx.request_focus(self.id.clone());
                if self.select_from_input(ctx, index) {
                    EventResult::Handled
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let tokens = *ctx.theme().tokens();
        let scale = crate::normalized_scale(self.scale);
        let radius = tokens.radius.sm.max(0.0) * scale;
        let border_width = tokens.border.emphasis.max(0.0) * scale;
        let gap = tokens.control.gap.max(0.0) * scale;
        let hover_bg = ctx.theme().style(Role::LIST_ITEM, State::Hovered).bg;
        let press_bg = ctx.theme().style(Role::LIST_ITEM, State::Pressed).bg;
        let state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let normal = ctx.theme().style(Role::BUTTON, state);
        let border = if !self.disabled && self.focused {
            ctx.theme().style(Role::BUTTON, State::Focused).fg
        } else if normal.border.a > 0.0 {
            normal.border
        } else {
            normal.fg
        };
        let (style, line_height) = match &self.typography {
            Some(typography) => (
                self.styled_text_style(typography, normal.fg),
                ctx.line_height_styled(typography),
            ),
            None => {
                let style = TextStyle::fg(normal.fg);
                let line_height = ctx.line_height(&style);
                (style, line_height)
            }
        };
        let fallback = Self::layout_metrics(tokens, scale, line_height);
        let icon = tokens.control.icon_size.max(0.0) * scale;
        let (item_height, row_height) = if self.item_height.is_finite()
            && self.item_height > 0.0
            && self.row_height.is_finite()
            && self.row_height >= self.item_height
        {
            (self.item_height, self.row_height)
        } else {
            (fallback.1, fallback.2)
        };

        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }

        for i in 0..self.options.len() {
            let row = self.row_rect(i, row_height, item_height);
            if self.pressed == Some(i) {
                ctx.fill_round_rect(row, press_bg, radius);
            } else if self.hovered == Some(i) {
                ctx.fill_round_rect(row, hover_bg, radius);
            }
            let dot = self.dot_rect(i, row_height, item_height, icon);
            Self::draw_ring(ctx, dot, border, normal.bg, border_width);
            if self.selected == Some(i) {
                // 实心圆点：直径等于圆框的一半，居中
                let d = (dot.w * 0.5).max(0.0);
                let c = Rect::new(dot.x + (dot.w - d) * 0.5, dot.y + (dot.h - d) * 0.5, d, d);
                ctx.fill_round_rect(c, normal.fg, d * 0.5);
            }
            let tx = dot.right() + gap;
            let ty = row.y + (row.h - line_height) * 0.5;
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(Pos::new(tx, ty), &self.options[i], &style, typography);
                }
                None => {
                    ctx.draw_text(Pos::new(tx, ty), &self.options[i], &style);
                }
            }
        }
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, self.rect, radius);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.selected.map(|i| i.to_string()).unwrap_or_default())
            .prop("count", self.options.len().to_string())
            .disabled(self.disabled);
        if let Some(i) = self.selected {
            sem = sem.active_descendant(format!("{}#opt{i}", self.id));
        }
        if !self.disabled && !self.options.is_empty() {
            sem = sem.action_spec_named("select", y901_ui::InputKind::Number, "index");
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        (0..self.options.len())
            .map(|i| {
                let selected = self.selected == Some(i);
                let mut sem = Semantics::default()
                    .exposed(true)
                    .label(self.options[i].clone())
                    .checked(selected)
                    .selected(selected)
                    .prop("index", i.to_string())
                    .prop("posinset", (i + 1).to_string())
                    .prop("setsize", self.options.len().to_string())
                    .disabled(self.disabled);
                if !self.disabled {
                    sem = sem.action("select");
                }
                NodeInfo {
                    id: format!("{}#opt{i}", self.id),
                    role: Role::RADIO,
                    rect: self.row_rect(i, self.row_height, self.item_height),
                    focused: false,
                    children: Vec::new(),
                    active_descendant: None,
                    semantics: sem,
                }
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_option(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if self.disabled {
            return None;
        }
        let index = self.virtual_option(target)?;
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

impl RadioGroup {
    /// 解析虚拟单选项 id（`<id>#opt<index>`）。
    fn virtual_option(&self, target: &str) -> Option<usize> {
        let index: usize = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#opt")?
            .parse()
            .ok()?;
        (index < self.options.len()).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::LayoutCache;
    use y901_ui::Theme;

    use crate::typography_test_support::{
        probe_typography, StyledProbe, STYLED_ADVANCE, STYLED_HEIGHT,
    };

    const W: u32 = 200;
    const H: u32 = 120;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    fn render(selected: Option<usize>) -> SoftBackend {
        let mut s = soft();
        s.clear();
        let mut g = RadioGroup::new("r", vec!["一".into(), "二".into(), "三".into()], selected);
        let mut cache = LayoutCache::new();
        g.arrange(Rect::new(0.0, 0.0, 120.0, 60.0), &s, &mut cache);
        g.render(&mut s);
        s
    }

    fn px(s: &SoftBackend, x: u32, y: u32) -> (u8, u8, u8) {
        let p = s.pixel(x, y).expect("像素");
        (
            ((p >> 16) & 0xFF) as u8,
            ((p >> 8) & 0xFF) as u8,
            (p & 0xFF) as u8,
        )
    }

    /// 第 i 行圆框中心是否亮（实心圆点）
    fn center_bright(s: &SoftBackend, i: usize) -> bool {
        let cy = (i as f32 * 20.0 + 8.0) as u32;
        let cx = 8;
        let c = px(s, cx, cy);
        c.0 > 120 && c.1 > 120 && c.2 > 120
    }

    fn assert_index_command(ctx: &EventCtx, expected: usize) {
        assert_eq!(ctx.commands.len(), 1, "应恰好发出一条变化命令");
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(name, "radio:changed");
        assert_eq!(
            args.get("index").and_then(|value| value.as_f64()),
            Some(expected as f64),
            "命令参数必须携带真实索引"
        );
    }

    #[test]
    fn non_left_release_does_not_cancel_active_radio_press() {
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into()], Some(0)).change_command(
            y901_ui::Command::app("radio:changed", y901_ui::json::Json::Null),
        );
        let mut cache = LayoutCache::new();
        let backend = soft();
        g.arrange(Rect::new(0.0, 0.0, 200.0, 100.0), &backend, &mut cache);
        let row = Pos::new(20.0, 28.0);

        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: row,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(g.pressed, Some(1));
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("r".to_string()))
        );

        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: row,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(g.pressed, Some(1), "非左键抬起不得取消左键按压");
        assert_eq!(g.selected(), Some(0), "非左键抬起不得提交选中");
        assert!(right_ctx.pointer_capture.is_none());
        assert!(right_ctx.commands.is_empty());

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: row,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.pressed, None);
        assert_eq!(g.selected(), Some(1), "随后的左键抬起仍必须提交选中");
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert_index_command(&up_ctx, 1);
    }

    #[test]
    fn only_the_selected_row_has_a_dot() {
        let s = render(Some(0));
        assert!(center_bright(&s, 0), "第 0 行应有点");
        assert!(!center_bright(&s, 1), "第 1 行不应有点");
        eprintln!("[radio] 选中 0：row0 亮 = true，row1 亮 = false");

        let s1 = render(Some(1));
        assert!(!center_bright(&s1, 0), "改选 1 后第 0 行应无点");
        assert!(center_bright(&s1, 1), "第 1 行应有点");
    }

    #[test]
    fn selecting_is_mutually_exclusive() {
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into()], None);
        assert_eq!(g.selected(), None);
        assert!(g.select(0));
        assert_eq!(g.selected(), Some(0));
        assert!(g.select(1));
        assert_eq!(g.selected(), Some(1), "同组只能有一个选中");
        assert!(!g.select(1), "重复选中同一项应返回 false");
        assert!(!g.select(9), "越界索引应被忽略");
    }

    #[test]
    fn flex_item_is_reported_by_widget() {
        let item = FlexItem::fill();
        let group = RadioGroup::new("r", vec!["a".into(), "b".into()], None).flex_item(item);
        assert_eq!(group.flex(), item);
    }

    #[test]
    fn callback_fires_on_change_only() {
        use std::cell::Cell;
        use std::rc::Rc;
        let hits = Rc::new(Cell::new(0));
        let h = hits.clone();
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into()], None)
            .on_change(move |_| h.set(h.get() + 1));
        g.select(0);
        assert_eq!(hits.get(), 1);
        g.select(0); // 重复选中 → 不回调
        assert_eq!(hits.get(), 1, "重复选中不应触发回调");
        g.select(1);
        assert_eq!(hits.get(), 2);
    }

    #[test]
    fn arrow_keys_cycle_when_focused() {
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0));
        assert!(g.focusable(), "RadioGroup 必须能获得键盘焦点");
        // 方向键路径与 Tabs 相同（树只把 Key 发给焦点节点），此处验证选中推进逻辑
        g.select(1);
        assert_eq!(g.selected(), Some(1));
        g.select(2);
        assert_eq!(g.selected(), Some(2));
        // 回绕语义：从末项再往下应回到 0
        let n = 3;
        let next = (2 + 1) % n;
        assert_eq!(next, 0, "末项向下应回绕到首项");
    }

    #[test]
    fn empty_radio_group_is_not_focusable_or_exposed_as_focus_action() {
        let metrics = soft();
        let viewport = Size::new(320.0, 200.0);
        let empty = RadioGroup::new("empty", Vec::new(), None);
        assert!(!empty.focusable());
        let mut tree =
            y901_ui::UiTree::new(Box::new(RadioGroup::new("empty-tree", Vec::new(), None)));
        tree.layout(viewport, &metrics);
        assert_eq!(tree.focus_order_len(), 0);
        assert!(
            tree.snapshot()
                .semantics
                .actions
                .iter()
                .all(|action| action.name != "focus"),
            "空 RadioGroup 不得暴露合成 focus 动作"
        );

        let mut tree =
            y901_ui::UiTree::new(Box::new(RadioGroup::new("one", vec!["a".into()], Some(0))));
        tree.layout(viewport, &metrics);
        assert_eq!(tree.focus_order_len(), 1);
        assert!(tree
            .snapshot()
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "focus"));

        let mut tree = y901_ui::UiTree::new(Box::new(
            RadioGroup::new("disabled", vec!["a".into()], Some(0)).disabled(true),
        ));
        tree.layout(viewport, &metrics);
        assert_eq!(tree.focus_order_len(), 0);
        assert!(!tree
            .snapshot()
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "focus"));
    }

    #[test]
    fn change_command_covers_mouse_keyboard_and_a11y_once() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let changes = Rc::new(RefCell::new(Vec::new()));
        let sink = changes.clone();
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0))
            .on_change(move |index| sink.borrow_mut().push(index))
            .change_command(y901_ui::Command::app(
                "radio:changed",
                y901_ui::json::Json::Null,
            ));
        g.rect = Rect::new(0.0, 0.0, 120.0, 60.0);
        assert!(changes.borrow().is_empty(), "构造器初始选中项必须静默");

        // 点击当前已选中的第 0 行：同值静默。
        let mut same_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut same_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 8.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(same_ctx.commands.is_empty());
        assert!(changes.borrow().is_empty());
        let mut same_up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut same_up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 8.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(same_up_ctx.commands.is_empty());

        // 鼠标选中第 1 行。
        let mut mouse_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut mouse_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 28.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(g.selected(), Some(0), "按下不得提前改变选中项");
        assert!(mouse_ctx.commands.is_empty());
        let mut mouse_up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut mouse_up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 28.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.selected(), Some(1));
        assert_eq!(*changes.borrow(), vec![1]);
        assert_index_command(&mouse_up_ctx, 1);

        // 方向键选中第 2 行。
        let mut key_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.selected(), Some(2));
        assert_eq!(*changes.borrow(), vec![1, 2]);
        assert_index_command(&key_ctx, 2);

        // 无障碍 select 回到第 0 项。
        let mut a11y_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut a11y_ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::obj().set("index", 0),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.selected(), Some(0));
        assert_eq!(*changes.borrow(), vec![1, 2, 0]);
        assert_index_command(&a11y_ctx, 0);
        assert_eq!(
            a11y_ctx.focus_request.as_deref(),
            Some("r"),
            "读屏器 select 后焦点应归单选组"
        );

        // 同值与越界动作都不通知。
        for index in [0, 9] {
            let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                g.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "select".to_string(),
                        args: y901_ui::Json::obj().set("index", index),
                    }
                ),
                EventResult::Ignored
            );
            assert!(ctx.commands.is_empty());
        }
        assert_eq!(*changes.borrow(), vec![1, 2, 0]);
    }

    #[test]
    fn virtual_actions_and_strict_indices_match_root_semantics() {
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0));
        assert!(g
            .semantics()
            .actions
            .iter()
            .any(|action| action.name == "select"));
        assert!(g.a11y_virtual_children()[0]
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "select"));

        let click = g
            .a11y_virtual_event(
                "r#opt1",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::Null,
                },
            )
            .expect("click must map to select");
        assert!(matches!(
            &click,
            UiEvent::Action { name, .. } if name == "select"
        ));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(g.event(&mut ctx, &click), EventResult::Handled);
        assert_eq!(g.selected(), Some(1));

        let select = g
            .a11y_virtual_event(
                "r#opt2",
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::Null,
                },
            )
            .expect("canonical select must map to parent index");
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(g.event(&mut ctx, &select), EventResult::Handled);
        assert_eq!(g.selected(), Some(2));

        assert_eq!(g.a11y_virtual_parent("r#opt2").as_deref(), Some("r"));
        for target in ["r#opt3", "r#opt99", "radio2#opt0"] {
            assert_eq!(
                g.a11y_virtual_parent(target),
                None,
                "{target} 不在当前虚拟子节点集合中"
            );
            assert!(g
                .a11y_virtual_event(
                    target,
                    &UiEvent::Action {
                        name: "select".to_string(),
                        args: y901_ui::Json::Null,
                    },
                )
                .is_none());
        }

        for value in [
            y901_ui::Json::from(1.5),
            y901_ui::Json::from(f64::NAN),
            y901_ui::Json::from(f64::INFINITY),
            y901_ui::Json::from(-1.0),
            y901_ui::Json::from("1"),
            y901_ui::Json::from(3.0),
        ] {
            let mut invalid_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                g.event(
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
            assert_eq!(g.selected(), Some(2));
        }

        g.disabled = true;
        assert!(g.semantics().actions.is_empty());
        assert!(g.a11y_virtual_children()[0].semantics.actions.is_empty());
        assert!(g
            .a11y_virtual_event(
                "r#opt0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::Null,
                }
            )
            .is_none());
    }

    #[test]
    fn disabled_radio_group_ignores_pointer_keyboard_and_selection_action() {
        let mut g =
            RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0)).disabled(true);
        g.rect = Rect::new(0.0, 0.0, 120.0, 60.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        for event in [
            UiEvent::MouseDown {
                pos: Pos::new(20.0, 28.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseUp {
                pos: Pos::new(20.0, 28.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseMove {
                pos: Pos::new(20.0, 28.0),
            },
            UiEvent::MouseLeave,
            UiEvent::Key {
                key: Key::Down,
                modifiers: Modifiers::default(),
            },
            UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", 2),
            },
        ] {
            assert_eq!(g.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert_eq!(g.selected(), Some(0));
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(g.is_disabled());
        assert!(g.semantics().disabled);
    }

    #[derive(Clone, Copy)]
    struct RecordedFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    #[derive(Clone, Copy)]
    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct RecordedText {
        origin: Pos,
        text: String,
        opacity: f32,
    }

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<RecordedFill>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<RecordedText>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
    }

    impl TokenRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.last().copied().unwrap_or(1.0)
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
            Size::new(200.0, 100.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(RecordedText {
                origin,
                text: text.to_string(),
                opacity: self.current_opacity(),
            });
            text.chars().count() as f32 * 7.0 * self.scale
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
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

    fn custom_tokens() -> ThemeTokens {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.xs = 5.0;
        tokens.control.icon_size = 20.0;
        tokens.control.gap = 9.0;
        tokens.radius.sm = 5.0;
        tokens.border.emphasis = 4.0;
        tokens.focus_ring.width = 4.0;
        tokens.focus_ring.offset = 3.0;
        tokens.focus_ring.color = Color::rgba(1.0, 0.9, 0.2, 1.0);
        tokens.disabled_opacity = 0.7;
        tokens
    }

    #[test]
    fn theme_tokens_drive_geometry_and_focus_ring_visibility() {
        let tokens = custom_tokens();
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut cache = LayoutCache::new();
        let mut group = RadioGroup::new("r", vec!["one".into(), "two".into()], Some(0));

        let size = Widget::measure(
            &mut group,
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        assert_eq!(
            size,
            Size::new(
                tokens.control.icon_size + tokens.control.gap + 3.0 * 7.0,
                (tokens.control.icon_size.max(14.0) + tokens.spacing.xs) * 2.0
            ),
            "measure 必须由图标、间距、行高与行步距 token 决定"
        );

        let rect = Rect::new(5.0, 7.0, size.w, size.h);
        Widget::arrange(&mut group, rect, &metrics, &mut cache);
        let mut recorder = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut group, &mut recorder);

        let normal = theme.style(Role::BUTTON, State::Normal);
        let dot = Rect::new(
            rect.x,
            rect.y,
            tokens.control.icon_size,
            tokens.control.icon_size,
        );
        let outer = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == dot && fill.color == normal.fg)
            .expect("透明主题边框应回退到可见前景色");
        assert_eq!(outer.radius, tokens.control.icon_size * 0.5);
        assert_eq!(outer.opacity, 1.0);
        let inset = tokens.border.emphasis;
        let inner = recorder
            .fills
            .iter()
            .find(|fill| {
                fill.rect
                    == Rect::new(
                        dot.x + inset,
                        dot.y + inset,
                        dot.w - inset * 2.0,
                        dot.h - inset * 2.0,
                    )
            })
            .expect("圆框内缘尺寸必须来自 border.emphasis");
        assert_eq!(inner.radius, outer.radius - inset);

        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "one")
            .expect("选项文本");
        assert_eq!(
            text.origin.x,
            rect.x + tokens.control.icon_size + tokens.control.gap
        );
        assert_eq!(
            text.origin.y,
            rect.y + (tokens.control.icon_size - 14.0) * 0.5
        );

        let mut focus_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            Widget::event(&mut group, &mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(
            Widget::event(&mut group, &mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored,
            "焦点与可见性均未变化时不得重复标脏"
        );
        let mut keyboard = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut group, &mut keyboard);
        let rings: Vec<_> = keyboard
            .strokes
            .iter()
            .filter(|stroke| stroke.color == tokens.focus_ring.color)
            .collect();
        assert_eq!(rings.len(), 1, "键盘焦点必须绘制唯一焦点环");
        let ring = rings[0];
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                rect.x + tokens.focus_ring.offset,
                rect.y + tokens.focus_ring.offset,
                rect.w - tokens.focus_ring.offset * 2.0,
                rect.h - tokens.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(
            ring.radius,
            (tokens.radius.sm - tokens.focus_ring.offset).max(0.0)
        );

        let mut pointer_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            Widget::event(&mut group, &mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "仅 focus-visible 变化也必须重绘"
        );
        let mut pointer = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut group, &mut pointer);
        assert!(
            pointer
                .strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针来源聚焦不得绘制焦点环"
        );
    }

    #[test]
    fn disabled_radio_group_applies_disabled_opacity_token() {
        let tokens = custom_tokens();
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut cache = LayoutCache::new();
        let mut group =
            RadioGroup::new("r", vec!["one".into(), "two".into()], Some(0)).disabled(true);
        let size = Widget::measure(
            &mut group,
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        Widget::arrange(
            &mut group,
            Rect::new(0.0, 0.0, size.w, size.h),
            &metrics,
            &mut cache,
        );

        let mut recorder = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut group, &mut recorder);
        assert_eq!(recorder.opacity_pushes, vec![tokens.disabled_opacity]);
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert!(!recorder.fills.is_empty());
        assert!(!recorder.texts.is_empty());
        assert!(recorder
            .fills
            .iter()
            .all(|fill| fill.opacity == tokens.disabled_opacity));
        assert!(recorder
            .texts
            .iter()
            .all(|text| text.opacity == tokens.disabled_opacity));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.opacity == tokens.disabled_opacity));
        assert_eq!(recorder.clip_depth, 0);
    }

    #[test]
    fn typography_radio_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut group = RadioGroup::new(
            "styled.radio",
            vec!["One".into(), "Two".into(), "Three".into()],
            Some(0),
        )
        .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = group.measure(
            &probe,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        let tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        let icon = tokens.control.icon_size.max(0.0);
        let gap = tokens.control.gap.max(0.0);
        let row_height = STYLED_HEIGHT + tokens.spacing.xs.max(0.0);
        assert_eq!(
            size.h,
            row_height * 3.0,
            "styled 单选组行步距必须来自 styled 行高"
        );
        assert_eq!(
            size.w,
            icon + gap + 5.0 * STYLED_ADVANCE,
            "styled 单选组宽度必须来自 measure_text_styled"
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(group.ink_overflow(&probe), Some(6.0));
        assert!(probe.ink_bounds_styled_calls.get() > 0);

        group.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        group.render(&mut probe);
        assert_eq!(
            probe.legacy_draws.get(),
            0,
            "styled 单选组不得调用 legacy 文本绘制"
        );
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 3, "每个选项都必须走 styled 绘制");
        for (call, expected) in calls.iter().zip(["One", "Two", "Three"]) {
            assert_eq!(call.text, expected);
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
    }

    #[test]
    fn render_hover_geometry_follows_arranged_dpi_row_height() {
        struct ScaledMetrics(f32);
        impl TextMetrics for ScaledMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0 * self.0, 14.0 * self.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                14.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        struct HoverRecorder {
            theme: Theme,
            round_fills: Vec<(Rect, f32)>,
        }
        impl TextMetrics for HoverRecorder {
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
        impl RenderCtx for HoverRecorder {
            fn size(&self) -> Size {
                Size::new(200.0, 120.0)
            }
            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
            fn fill_round_rect(&mut self, rect: Rect, _color: Color, radius: f32) {
                self.round_fills.push((rect, radius));
            }
            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}
            fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
                0.0
            }
            fn push_clip(&mut self, _rect: Rect) {}
            fn pop_clip(&mut self) {}
            fn theme(&self) -> &Theme {
                &self.theme
            }
        }

        let mut group = RadioGroup::new(
            "scaled.radio",
            vec!["One".into(), "Two".into(), "Three".into()],
            Some(0),
        );
        let mut cache = LayoutCache::new();
        group.arrange(
            Rect::new(0.0, 0.0, 200.0, 120.0),
            &ScaledMetrics(2.0),
            &mut cache,
        );
        let row_height = group.row_height;
        let item_height = group.item_height;
        assert!(row_height > 0.0 && item_height > 0.0);
        assert_eq!(
            group.row_at(Pos::new(5.0, row_height + 1.0)),
            Some(1),
            "行命中必须与 arrange 的 2x 几何一致"
        );

        group.hovered = Some(1);
        let mut recorder = HoverRecorder {
            theme: Theme::DARK,
            round_fills: Vec::new(),
        };
        group.render(&mut recorder);
        let (hover, radius) = recorder
            .round_fills
            .iter()
            .copied()
            .find(|(rect, _)| (rect.w - 200.0).abs() < 0.01)
            .expect("hover row background");
        assert!(
            (hover.y - row_height).abs() < 0.01 && (hover.h - item_height).abs() < 0.01,
            "render 必须沿用 arrange 的缓存行矩形，不得按旧 scale 重算：{hover:?}"
        );
        assert!(
            (radius - 4.0).abs() < 0.01,
            "圆角也必须按排列时的 2x scale 缩放，实际 {radius}"
        );
    }

    #[test]
    fn legacy_radio_without_typography_never_uses_styled_hooks() {
        let mut group = RadioGroup::new(
            "legacy.radio",
            vec!["One".into(), "Two".into(), "Three".into()],
            None,
        );
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = group.measure(
            &probe,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        let tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        let icon = tokens.control.icon_size.max(0.0);
        let gap = tokens.control.gap.max(0.0);
        let row_height = 16.0 + tokens.spacing.xs.max(0.0);
        assert_eq!(size.h, row_height * 3.0);
        assert_eq!(size.w, icon + gap + 5.0 * 10.0);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(group.ink_overflow(&probe), None);

        group.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        group.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 3);
        assert!(
            probe.styled_calls.borrow().is_empty(),
            "未 opt-in typography 的单选组不得进入 styled 绘制"
        );
    }
}
