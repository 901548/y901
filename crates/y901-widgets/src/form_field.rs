//! FormField：表单字段包装。
//!
//! 它把“标签 + 输入控件 + 帮助文字 + 错误文字”组合成一个组件，并负责：
//!
//! - 按 DPI 与文本折行测量高度；
//! - 点击标签时把焦点交给第一个可聚焦后代；
//! - 把字段名、必填、无效状态、帮助/错误描述写进语义树；
//! - 通过 [`y901_ui::Widget::decorate_child_semantics`] 把同一份信息补到
//!   第一个可聚焦后代（可穿过 `Flex` 等容器），读屏器聚焦输入框时也能拿到
//!   字段名与校验状态。
//!
//! 设计边界：
//!
//! - **不实现具体校验**：应用决定什么时候需要 `.invalid(true)` 与 `.error(..)`；
//! - **不认识具体输入控件**：子控件是任意 `Widget`，FormField 只依赖通用接口；
//! - **不提供背景/边框**：输入控件自己的外观由它负责，FormField 只画文字。
//!
//! 典型用法：
//!
//! ```
//! use y901_widgets::{FormField, TextInput};
//!
//! let field = FormField::new("form.email")
//!     .label("邮箱")
//!     .required(true)
//!     .help_text("用于接收登录通知")
//!     .child(TextInput::new("form.email.input"));
//! # let _ = field;
//! ```

use y901_ui::layout::{flex_arrange_with, flex_measure_into, LayoutCache};
use y901_ui::widget::FlexItem;
use y901_ui::{
    Axis, Constraints, Edges, EventCtx, EventResult, Pos, Rect, RenderCtx, Role, Semantics, Size,
    State, TextMetrics, TextStyle, UiEvent, Widget,
};

/// 标签与输入控件之间的间距（DIP）。
const LABEL_GAP: f32 = 6.0;
/// 输入控件与帮助/错误文字之间的间距（DIP）。
const FOOTER_GAP: f32 = 4.0;
/// 帮助文字与错误文字之间的间距（DIP）。
const FOOTER_ITEM_GAP: f32 = 2.0;
/// 多个子控件依次排列时的间距（DIP）。
const CHILD_GAP: f32 = 4.0;
/// 必填星号与标签之间的间距（DIP）。
const STAR_GAP: f32 = 3.0;

/// 表单字段包装。
///
/// 子控件通过 [`FormField::child`] 注入；正常表单应只放一个输入控件。
/// 若通过框架的 `UiTree::add_node` 追加了多个子控件，它们会按纵向依次排列，
/// 但标签/错误状态只描述第一个子控件分支里的首个可聚焦后代；没有可聚焦
/// 后代时退回第一个直接子控件。
pub struct FormField {
    id: String,
    /// 预算好的布局缓存键，避免每帧对 id 做字符串哈希。
    key: u64,
    label: String,
    help_text: Option<String>,
    error: Option<String>,
    required: bool,
    invalid: bool,
    children: Vec<Box<dyn Widget>>,
    item: FlexItem,
    rect: Rect,
    header_rect: Rect,
    label_rect: Rect,
    content_rect: Rect,
    help_rect: Rect,
    error_rect: Rect,
    /// 最近一次 `measure` 的子控件结果，供 `arrange` 复用。
    measured: Vec<(Size, FlexItem)>,
    /// 最近一次 `measure` 的子控件总高。
    measured_content_h: f32,
    /// DPI 缩放；`measure` 写入，未测量时按 1.0 兜底。
    scale: f32,
    /// 内容/语义版本：文本或校验状态变化时 +1。
    version: u64,
}

impl FormField {
    /// 创建空字段。之后用 [`FormField::child`] 注入输入控件。
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            id,
            key,
            label: String::new(),
            help_text: None,
            error: None,
            required: false,
            invalid: false,
            children: Vec::new(),
            item: FlexItem::default(),
            rect: Rect::ZERO,
            header_rect: Rect::ZERO,
            label_rect: Rect::ZERO,
            content_rect: Rect::ZERO,
            help_rect: Rect::ZERO,
            error_rect: Rect::ZERO,
            measured: Vec::new(),
            measured_content_h: 0.0,
            scale: 1.0,
            version: 0,
        }
    }

    /// 注入字段的输入控件（替换之前注入的子控件）。
    pub fn child(mut self, child: impl Widget + 'static) -> Self {
        self.children = vec![Box::new(child)];
        self
    }

    /// 以 `Box<dyn Widget>` 注入子控件；适合上游已经装箱的场景。
    pub fn child_boxed(mut self, child: Box<dyn Widget>) -> Self {
        self.children = vec![child];
        self
    }

    /// 当前是否必填。
    pub fn is_required(&self) -> bool {
        self.required
    }

    /// 当前是否处于无效态。
    ///
    /// 返回值包含 `error(..)` 隐式打开的无效态，以及调用方通过
    /// [`FormField::set_invalid`] 单独设置的状态；与错误文案是否存在无关。
    pub fn is_invalid(&self) -> bool {
        self.invalid
    }

    /// 当前保存的错误文案（即使因 `invalid(false)` 暂时隐藏也仍返回）。
    pub fn error_text(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 字段的焦点目标：第一个子控件分支里的首个**可用**可聚焦后代。
    ///
    /// 被禁用或处于关闭子树的节点会被跳过；该分支没有可用目标时返回 `None`。
    /// 语义投影仍使用该分支的首个**可见**可聚焦节点（即使它当前被禁用），
    /// 因此读屏器仍能读到字段名与校验状态。
    ///
    /// 表单控制器用它把焦点交给首个无效字段。返回的 id 在字段结构未变化时稳定；
    /// 目标存在但 `set_focus` 被拒（焦点守卫、模态作用域等）时，控制器应立即
    /// 停止，避免对同一旧焦点重复派发焦点事务；只有本方法返回 `None` 时才继续
    /// 尝试下一个字段。
    pub fn focus_target(&self) -> Option<&str> {
        self.children
            .first()
            .and_then(|child| Self::first_focusable_enabled(child.as_ref()))
    }

    /// 字段名（同时也是视觉标签）。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.set_label(text);
        self
    }

    /// 帮助文字：常驻的输入说明；传空串等同于清除。
    pub fn help_text(mut self, text: impl Into<String>) -> Self {
        self.set_help_text(text);
        self
    }

    /// 错误文字：设置后自动进入无效状态，并显示在字段下方；空串或仅空白等同于清除。
    ///
    /// 只改文案时用 [`FormField::set_error`]；只想隐藏错误而不清除文案时用
    /// [`FormField::invalid`] / [`FormField::set_invalid`]`(false)`。
    pub fn error(mut self, text: impl Into<String>) -> Self {
        self.set_error(text);
        self
    }

    /// 是否必填；视觉上在标签后画 `*`，语义上映射为 `aria-required`。
    pub fn required(mut self, required: bool) -> Self {
        self.set_required(required);
        self
    }

    /// 当前值是否无效；无效时标签转错误色、显示错误文字并映射为 `aria-invalid`。
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.set_invalid(invalid);
        self
    }

    /// 设置 flex 伸缩参数。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 挂载后更新字段名。
    ///
    /// 副作用：递增版本，但**不会**自动重排/重绘；调用方改完需要
    /// `tree.mark_layout_dirty(id)` 与 `tree.invalidate(id)`。
    pub fn set_label(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.label != text {
            self.label = text;
            self.bump();
        }
    }

    /// 挂载后更新帮助文字。副作用同 [`FormField::set_label`]。
    pub fn set_help_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            self.clear_help_text();
            return;
        }
        if self.help_text.as_deref() != Some(text.as_str()) {
            self.help_text = Some(text);
            self.bump();
        }
    }

    /// 清除帮助文字。副作用同 [`FormField::set_label`]。
    pub fn clear_help_text(&mut self) {
        if self.help_text.take().is_some() {
            self.bump();
        }
    }

    /// 挂载后更新错误文字，并进入无效状态。副作用同 [`FormField::set_label`]。
    pub fn set_error(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            self.clear_error();
            return;
        }
        let changed = self.error.as_deref() != Some(text.as_str()) || !self.invalid;
        self.error = Some(text);
        self.invalid = true;
        if changed {
            self.bump();
        }
    }

    /// 清除错误文字；同时退出无效状态。副作用同 [`FormField::set_label`]。
    pub fn clear_error(&mut self) {
        let changed = self.error.take().is_some() || self.invalid;
        self.invalid = false;
        if changed {
            self.bump();
        }
    }

    /// 切换必填状态。副作用同 [`FormField::set_label`]。
    pub fn set_required(&mut self, required: bool) {
        if self.required != required {
            self.required = required;
            self.bump();
        }
    }

    /// 切换无效状态；错误文案保留，重新设为无效时会再次显示。
    ///
    /// 副作用同 [`FormField::set_label`]。
    pub fn set_invalid(&mut self, invalid: bool) {
        if self.invalid != invalid {
            self.invalid = invalid;
            self.bump();
        }
    }

    /// 递增内容版本（文本或语义变化）。
    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    /// 当前是否显示错误文字。
    fn shows_error(&self) -> bool {
        self.invalid && self.error.as_deref().is_some_and(|text| !text.is_empty())
    }

    /// 文字行高（所有字段文字共用一个字号）。
    fn line_height(metrics: &dyn TextMetrics) -> f32 {
        metrics.line_height(&TextStyle::default())
    }

    /// 标签样式（加粗；颜色在 render 里按主题填充）。
    fn label_style() -> TextStyle {
        TextStyle::default().bold()
    }

    /// 必填星号占用的宽度（含与标签的间距）。
    fn star_reserve(&self, metrics: &dyn TextMetrics, scale: f32) -> f32 {
        if self.required && !self.label.is_empty() {
            metrics.measure_text("*", &Self::label_style()).w + STAR_GAP * scale
        } else {
            0.0
        }
    }

    /// 头部高度（标签行或仅星号）。
    fn header_height(&self, metrics: &dyn TextMetrics, width: f32, scale: f32) -> f32 {
        if !self.label.is_empty() {
            let avail = (width - self.star_reserve(metrics, scale)).max(0.0);
            metrics
                .measure_with(&self.label, &Self::label_style(), avail)
                .h
        } else if self.required {
            Self::line_height(metrics)
        } else {
            0.0
        }
    }

    /// 帮助文字高度（按实际宽度折行）。
    fn help_height(&self, metrics: &dyn TextMetrics, width: f32) -> f32 {
        self.help_text
            .as_deref()
            .map(|text| metrics.measure_with(text, &TextStyle::default(), width).h)
            .unwrap_or(0.0)
    }

    /// 错误文字高度（只在无效且文案非空时占位）。
    fn error_height(&self, metrics: &dyn TextMetrics, width: f32) -> f32 {
        if self.shows_error() {
            metrics
                .measure_with(
                    self.error.as_deref().unwrap_or(""),
                    &TextStyle::default(),
                    width,
                )
                .h
        } else {
            0.0
        }
    }

    /// 计算字段高度分区；`measure` / `arrange` 共用同一套公式。
    fn parts(&self, metrics: &dyn TextMetrics, width: f32, available_h: f32) -> FieldParts {
        let scale = metrics.scale();
        let header = self.header_height(metrics, width, scale);
        let help = self.help_height(metrics, width);
        let error = self.error_height(metrics, width);
        let header_gap = if header > 0.0 { LABEL_GAP * scale } else { 0.0 };
        let footer_items = (if help > 0.0 { 1 } else { 0 }) + (if error > 0.0 { 1 } else { 0 });
        let footer_gap = if footer_items > 0 {
            FOOTER_GAP * scale
        } else {
            0.0
        };
        let footer_item_gap = if footer_items > 1 {
            FOOTER_ITEM_GAP * scale
        } else {
            0.0
        };
        let fixed = header + header_gap + footer_gap + help + error + footer_item_gap;
        let content = if available_h.is_finite() {
            (available_h - fixed).max(0.0)
        } else {
            f32::INFINITY
        };
        FieldParts {
            scale,
            header,
            header_gap,
            footer_gap,
            footer_item_gap,
            help,
            error,
            content_avail: content,
        }
    }

    /// 第一个可见的可聚焦后代；容器（例如 `Flex`）也会继续向下找。
    ///
    /// 关闭子树整支跳过；禁用控件仍保留为语义目标，这样读屏器仍能读到字段名
    /// 与校验状态。焦点目标另见 [`FormField::first_focusable_enabled`]。
    fn first_focusable_visible(node: &dyn Widget) -> Option<&str> {
        if !node.is_open() {
            return None;
        }
        if node.focusable() {
            return Some(node.id());
        }
        node.children()
            .iter()
            .find_map(|child| Self::first_focusable_visible(child.as_ref()))
    }

    /// 第一个真正可用的焦点目标：跳过关闭子树与禁用控件。
    fn first_focusable_enabled(node: &dyn Widget) -> Option<&str> {
        if !node.is_open() {
            return None;
        }
        if node.focusable() && !node.is_disabled() {
            return Some(node.id());
        }
        node.children()
            .iter()
            .find_map(|child| Self::first_focusable_enabled(child.as_ref()))
    }

    /// 字段语义实际挂载的节点：第一个可见的可聚焦后代；没有可聚焦后代时退回
    /// 第一个直接子控件（仅当它本身处于打开状态）。
    fn semantic_target(&self) -> Option<&str> {
        let child = self.children.first()?;
        Self::first_focusable_visible(child.as_ref()).or_else(|| {
            if child.is_open() {
                Some(child.id())
            } else {
                None
            }
        })
    }

    /// 字段语义目标的当前语义。用于让 group 继承敏感脱敏，而不把错误/帮助
    /// 文案从外层容器泄漏出去。
    fn semantic_target_semantics(&self) -> Option<Semantics> {
        fn find(node: &dyn Widget, target: &str) -> Option<Semantics> {
            if node.id() == target {
                return Some(node.semantics());
            }
            node.children()
                .iter()
                .find_map(|child| find(child.as_ref(), target))
        }

        let target = self.semantic_target()?;
        self.children
            .first()
            .and_then(|child| find(child.as_ref(), target))
    }

    /// 把字段元数据补进尚未显式提供的语义字段。
    fn apply_field_semantics(&self, mut semantics: Semantics) -> Semantics {
        if semantics.label.is_empty() && !self.label.is_empty() {
            semantics.label = self.label.clone();
        }
        if semantics.required.is_none() && self.required {
            semantics.required = Some(true);
        }
        if semantics.invalid.is_none() && self.invalid {
            semantics.invalid = Some(true);
        }
        if semantics.description.is_empty() {
            let mut description = String::new();
            if let Some(help) = self.help_text.as_deref() {
                description.push_str(help);
            }
            if self.shows_error() {
                if !description.is_empty() {
                    description.push('\n');
                }
                description.push_str(self.error.as_deref().unwrap_or(""));
            }
            if !description.is_empty() {
                semantics.description = description;
            }
        }
        semantics
    }

    /// 绘制折行文本，最多画到 `rect.bottom()` 为止。
    fn draw_wrapped(
        ctx: &mut dyn RenderCtx,
        rect: Rect,
        text: &str,
        style: &TextStyle,
        line_h: f32,
    ) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let lines = y901_ui::wrap(text, rect.w, |line| ctx.measure_text(line, style).w);
        let mut y = rect.y;
        for line in lines {
            if y + line_h > rect.bottom() + 0.01 {
                break;
            }
            ctx.draw_text(Pos::new(rect.x, y), &line.text, style);
            y += line_h;
        }
    }
}

/// 一次布局中的高度分区。
struct FieldParts {
    scale: f32,
    header: f32,
    header_gap: f32,
    footer_gap: f32,
    footer_item_gap: f32,
    help: f32,
    error: f32,
    content_avail: f32,
}

impl Widget for FormField {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::FORM_FIELD
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn revision(&self) -> u64 {
        self.version
    }

    fn layout_version(&self) -> u64 {
        self.version
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        Some(y901_ui::ink_margin_for(metrics, &TextStyle::default()))
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        let width = constraints.max.w;
        let parts = self.parts(metrics, width, constraints.max.h);
        self.scale = parts.scale;

        self.measured.clear();
        let content_size = flex_measure_into(
            Axis::Vertical,
            Edges::ZERO,
            CHILD_GAP * parts.scale,
            &mut self.children,
            metrics,
            Constraints::loose(Size::new(width, parts.content_avail)),
            cache,
            &mut self.measured,
        );
        self.measured_content_h = content_size.h;

        let label_width = if self.label.is_empty() {
            if self.required {
                metrics.measure_text("*", &Self::label_style()).w
            } else {
                0.0
            }
        } else {
            metrics
                .measure_with(
                    &self.label,
                    &Self::label_style(),
                    (width - self.star_reserve(metrics, parts.scale)).max(0.0),
                )
                .w
                + self.star_reserve(metrics, parts.scale)
        };
        let help_width = self
            .help_text
            .as_deref()
            .map(|text| metrics.measure_with(text, &TextStyle::default(), width).w)
            .unwrap_or(0.0);
        let error_width = if self.shows_error() {
            metrics
                .measure_with(
                    self.error.as_deref().unwrap_or(""),
                    &TextStyle::default(),
                    width,
                )
                .w
        } else {
            0.0
        };
        let desired_w = if width.is_finite() {
            width
        } else {
            content_size
                .w
                .max(label_width)
                .max(help_width)
                .max(error_width)
        };
        let desired_h = parts.header
            + parts.header_gap
            + parts.footer_gap
            + parts.help
            + parts.error
            + parts.footer_item_gap
            + content_size.h;
        constraints.constrain(Size::new(desired_w, desired_h))
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        let measured = std::mem::take(&mut self.measured);
        let measured_content_h = self.measured_content_h;
        let scale = self.scale;

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.measure(metrics, constraints, cache)
        }));

        self.measured = measured;
        self.measured_content_h = measured_content_h;
        self.scale = scale;
        match result {
            Ok(size) => size,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        self.scale = metrics.scale();
        let parts = self.parts(metrics, rect.w, f32::INFINITY);

        self.header_rect = Rect::new(rect.x, rect.y, rect.w, parts.header);
        self.label_rect = self.header_rect;
        let content_y = rect.y + parts.header + parts.header_gap;
        let footer_h = parts.footer_gap + parts.help + parts.error + parts.footer_item_gap;
        if self.measured.len() != self.children.len() {
            self.measured.clear();
            let available = (rect.bottom() - content_y - footer_h).max(0.0);
            let measured = flex_measure_into(
                Axis::Vertical,
                Edges::ZERO,
                CHILD_GAP * parts.scale,
                &mut self.children,
                metrics,
                Constraints::loose(Size::new(rect.w, available)),
                cache,
                &mut self.measured,
            );
            self.measured_content_h = measured.h;
        }
        let content_h = self
            .measured_content_h
            .min((rect.bottom() - content_y - footer_h).max(0.0));
        self.content_rect = Rect::new(rect.x, content_y, rect.w, content_h);
        flex_arrange_with(
            Axis::Vertical,
            Edges::ZERO,
            CHILD_GAP * parts.scale,
            y901_ui::Align::Stretch,
            y901_ui::Justify::Start,
            &mut self.children,
            self.content_rect,
            metrics,
            cache,
            &self.measured,
        );

        let help_y = self.content_rect.bottom() + parts.footer_gap;
        self.help_rect = Rect::new(rect.x, help_y, rect.w, parts.help);
        let error_y = help_y + parts.help + parts.footer_item_gap;
        self.error_rect = Rect::new(rect.x, error_y, rect.w, parts.error);
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.header_rect.contains(*pos) => {
                let Some(target) = self.focus_target().map(str::to_string) else {
                    return EventResult::Ignored;
                };
                ctx.request_focus(target);
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let (normal_fg, muted, error_fg) = {
            let theme = ctx.theme();
            (
                theme.style(Role::TEXT, State::Normal).fg,
                theme.muted_text_color(),
                theme.error_color(),
            )
        };
        let line_h = Self::line_height(ctx);
        let label_fg = if self.invalid { error_fg } else { normal_fg };
        let label_style = TextStyle::fg(label_fg).bold();
        let helper_style = TextStyle::fg(muted);
        let error_style = TextStyle::fg(error_fg);

        if !self.label.is_empty() {
            let reserve = self.star_reserve(ctx, self.scale);
            let label_w = (self.label_rect.w - reserve).max(0.0);
            let label_rect = Rect::new(
                self.label_rect.x,
                self.label_rect.y,
                label_w,
                self.label_rect.h,
            );
            Self::draw_wrapped(ctx, label_rect, &self.label, &label_style, line_h);
        }
        if self.required {
            let (star_x, star_y) = if self.label.is_empty() {
                (self.label_rect.x, self.label_rect.y)
            } else {
                let lines = y901_ui::wrap(
                    &self.label,
                    (self.label_rect.w - self.star_reserve(ctx, self.scale)).max(0.0),
                    |line| ctx.measure_text(line, &label_style).w,
                );
                let first_w = lines
                    .first()
                    .map(|line| ctx.measure_text(&line.text, &label_style).w)
                    .unwrap_or(0.0);
                (
                    self.label_rect.x + first_w + STAR_GAP * self.scale,
                    self.label_rect.y,
                )
            };
            ctx.draw_text(Pos::new(star_x, star_y), "*", &error_style);
        }

        if let Some(help) = self.help_text.as_deref() {
            Self::draw_wrapped(ctx, self.help_rect, help, &helper_style, line_h);
        }
        if self.shows_error() {
            Self::draw_wrapped(
                ctx,
                self.error_rect,
                self.error.as_deref().unwrap_or(""),
                &error_style,
                line_h,
            );
        }
    }

    fn semantics(&self) -> Semantics {
        let sensitive = self
            .semantic_target_semantics()
            .is_some_and(|semantics| semantics.sensitive);
        let mut semantics = Semantics::default()
            .exposed(true)
            .required(self.required)
            .invalid(self.invalid)
            .sensitive(sensitive);
        if !self.label.is_empty() {
            semantics = semantics.label(self.label.clone());
        }
        let mut description = String::new();
        if let Some(help) = self.help_text.as_deref() {
            description.push_str(help);
        }
        if self.shows_error() {
            if !description.is_empty() {
                description.push('\n');
            }
            description.push_str(self.error.as_deref().unwrap_or(""));
        }
        if !description.is_empty() {
            semantics = semantics.description(description);
        }
        if self.required {
            semantics = semantics.prop("required", "true");
        }
        if self.invalid {
            semantics = semantics.prop("invalid", "true");
        }
        if let Some(help) = self.help_text.as_deref() {
            semantics = semantics.prop("help", help);
        }
        if self.shows_error() {
            semantics = semantics.prop("error", self.error.as_deref().unwrap_or(""));
        }
        semantics
    }

    fn decorate_child_semantics(&self, child_id: &str, semantics: Semantics) -> Semantics {
        if self.semantic_target() != Some(child_id) {
            return semantics;
        }
        self.apply_field_semantics(semantics)
    }

    fn decorate_descendant_semantics(
        &self,
        descendant_id: &str,
        semantics: Semantics,
    ) -> Semantics {
        if self.semantic_target() != Some(descendant_id) {
            return semantics;
        }
        self.apply_field_semantics(semantics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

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

    struct CountingLeaf {
        measured: Rc<Cell<u32>>,
        rect: Rect,
    }

    impl Widget for CountingLeaf {
        fn id(&self) -> &str {
            "form.intrinsic-leaf"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let height = if constraints.max.w.is_finite() {
                10.0
            } else {
                40.0
            };
            constraints.constrain(Size::new(constraints.max.w.min(80.0), height))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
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
    fn intrinsic_query_preserves_child_snapshot_for_arrange() {
        let measured = Rc::new(Cell::new(0));
        let mut field = FormField::new("form.intrinsic").child(CountingLeaf {
            measured: measured.clone(),
            rect: Rect::ZERO,
        });
        let metrics = FixedMetrics;
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 100.0));
        let viewport = Rect::from_size(Size::new(100.0, 100.0));

        let _ = cache.measure(&mut field, &metrics, formal);
        field.arrange(viewport, &metrics, &mut cache);
        assert_eq!(field.children[0].rect().h, 10.0);
        assert_eq!(measured.get(), 1);

        let _ = field.max_content_size(&metrics, &mut cache);
        assert_eq!(measured.get(), 2, "intrinsic 查询应实际测量一次");

        field.arrange(viewport, &metrics, &mut cache);
        assert_eq!(
            field.children[0].rect().h,
            10.0,
            "FormField 的查询不得覆盖正式 measured_content_h"
        );
        assert_eq!(measured.get(), 2, "arrange 不得触发额外 measure");
    }
}
