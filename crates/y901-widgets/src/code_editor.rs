//! 代码编辑器预设控件。
//!
//! [`CodeEditor`] 是 [`TextArea`] 的轻量外观包装：默认关闭软换行、显示行号、
//! 启用制表符缩进与回车自动缩进，并保留 `Ctrl+Tab` 作为焦点离开通道。
//! 它不实现语法高亮、语言服务或代码补全；需要这些能力时通过
//! [`CodeEditor::inner`] / [`CodeEditor::inner_mut`] 访问底层 [`TextArea`] 并
//! 结合应用层命令扩展。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Clipboard, Constraints, Cursor, Edges, EventCtx, EventResult, FlexItem, MountCtx, NodeInfo,
    Rect, RenderCtx, Role, Semantics, Size, TextMetrics, TextStoreCapabilities, TextStoreSnapshot,
    TextStyle, TypographyStyle, UiEvent, Widget,
};

use crate::text_area::TextArea;

/// 面向源代码/结构化文本的多行编辑器预设。
pub struct CodeEditor {
    inner: TextArea,
}

impl CodeEditor {
    /// 新建代码编辑器：默认行号开启、Tab 插入缩进、自动继承缩进、关闭软换行。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            inner: TextArea::new(id)
                .line_numbers(true)
                .tab_indents(true)
                .auto_indent(true)
                .wrap(false),
        }
    }

    /// 用已配置的 [`TextArea`] 构造预设外壳。
    pub fn from_text_area(inner: TextArea) -> Self {
        Self { inner }
    }

    /// 设置无障碍名称。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.inner = self.inner.label(text);
        self
    }

    /// 设置初始文本，光标落在末尾。
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.inner = self.inner.with_text(text);
        self
    }

    /// 设置 Tab 宽度（空格数）。
    pub fn tab_width(mut self, width: usize) -> Self {
        self.inner = self.inner.tab_width(width);
        self
    }

    /// 覆盖 Tab 缩进行为。
    pub fn tab_indents(mut self, on: bool) -> Self {
        self.inner = self.inner.tab_indents(on);
        self
    }

    /// 覆盖行号槽行为。
    pub fn line_numbers(mut self, on: bool) -> Self {
        self.inner = self.inner.line_numbers(on);
        self
    }

    /// 覆盖回车自动缩进行为。
    pub fn auto_indent(mut self, on: bool) -> Self {
        self.inner = self.inner.auto_indent(on);
        self
    }

    /// 覆盖软换行开关；默认关闭。
    pub fn wrap(mut self, on: bool) -> Self {
        self.inner = self.inner.wrap(on);
        self
    }

    /// 设置软换行策略。
    pub fn wrap_mode(mut self, mode: y901_ui::WrapMode) -> Self {
        self.inner = self.inner.wrap_mode(mode);
        self
    }

    /// 设置占位提示。
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.inner = self.inner.placeholder(text);
        self
    }

    /// 设置默认可视行数。
    pub fn rows(mut self, rows: usize) -> Self {
        self.inner = self.inner.rows(rows);
        self
    }

    /// 设置完整 Typography 样式。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.inner = self.inner.typography(style);
        self
    }

    /// 覆盖文本前景/字号样式。
    pub fn style(mut self, style: TextStyle) -> Self {
        self.inner = self.inner.style(style);
        self
    }

    /// 设置内边距（DIP）。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.inner = self.inner.padding(padding);
        self
    }

    /// 设置 Flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.inner = self.inner.flex_item(item);
        self
    }

    /// 设置禁用状态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.inner = self.inner.disabled(disabled);
        self
    }

    /// 注入剪贴板实现。
    pub fn with_clipboard(mut self, clipboard: Box<dyn Clipboard>) -> Self {
        self.inner = self.inner.with_clipboard(clipboard);
        self
    }

    /// 文本变化回调。
    pub fn on_change(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.inner = self.inner.on_change(f);
        self
    }

    /// 文本变化命令。
    pub fn change_command(mut self, cmd: y901_ui::Command) -> Self {
        self.inner = self.inner.change_command(cmd);
        self
    }

    /// 提交回调（默认 `Ctrl+Enter`）。
    pub fn on_submit(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.inner = self.inner.on_submit(f);
        self
    }

    /// 提交命令（默认 `Ctrl+Enter`）。
    pub fn submit_command(mut self, cmd: y901_ui::Command) -> Self {
        self.inner = self.inner.submit_command(cmd);
        self
    }

    /// 设置双击选词时间窗。
    pub fn double_click_window(mut self, window: web_time::Duration) -> Self {
        self.inner = self.inner.double_click_window(window);
        self
    }

    /// 当前文本。
    pub fn text(&self) -> &str {
        self.inner.text()
    }

    /// 替换文本，光标移到末尾。
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.inner.set_text(text);
    }

    /// 清空文本。
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// 当前光标 UTF-8 字节偏移。
    pub fn cursor(&self) -> usize {
        self.inner.cursor()
    }

    /// 当前规范化选区。
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.inner.selection()
    }

    /// 只读访问底层 [`TextArea`]。
    pub fn inner(&self) -> &TextArea {
        &self.inner
    }

    /// 可变访问底层 [`TextArea`]；结构性或文本修改后由宿主负责失效。
    pub fn inner_mut(&mut self) -> &mut TextArea {
        &mut self.inner
    }

    /// 取出底层 [`TextArea`]。
    pub fn into_inner(self) -> TextArea {
        self.inner
    }
}

impl Widget for CodeEditor {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn role(&self) -> Role {
        self.inner.role()
    }

    fn flex(&self) -> FlexItem {
        self.inner.flex()
    }

    fn visibility(&self) -> y901_ui::Visibility {
        self.inner.visibility()
    }

    fn focusable(&self) -> bool {
        self.inner.focusable()
    }

    fn ime_anchor(&self) -> Option<y901_ui::Pos> {
        self.inner.ime_anchor()
    }

    fn ime_caret_rect(&self) -> Option<Rect> {
        self.inner.ime_caret_rect()
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        self.inner.ime_text_store_snapshot(capabilities)
    }

    fn revision(&self) -> u64 {
        self.inner.revision()
    }

    fn on_mount(&mut self, ctx: &mut MountCtx) {
        self.inner.on_mount(ctx);
    }

    fn on_unmount(&mut self) {
        self.inner.on_unmount();
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        self.inner.save_state()
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        self.inner.restore_state(state);
    }

    fn pointer_capture_lost(&mut self) {
        self.inner.pointer_capture_lost();
    }

    fn release_textures(&mut self, out: &mut Vec<y901_ui::image::TextureId>) {
        self.inner.release_textures(out);
    }

    fn is_open(&self) -> bool {
        self.inner.is_open()
    }

    fn wants_tab(&self) -> bool {
        self.inner.wants_tab()
    }

    fn wants_tick(&self) -> bool {
        Widget::wants_tick(&self.inner)
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        self.inner.a11y_virtual_children()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.inner.a11y_virtual_parent(target)
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        self.inner.a11y_virtual_event(target, event)
    }

    fn cache_key(&self) -> Option<u64> {
        self.inner.cache_key()
    }

    fn is_disabled(&self) -> bool {
        self.inner.is_disabled()
    }

    fn clip(&self) -> Option<Rect> {
        self.inner.clip()
    }

    fn cursor(&self) -> Cursor {
        Widget::cursor(&self.inner)
    }

    fn cursor_at(&self, pos: y901_ui::Pos) -> Cursor {
        self.inner.cursor_at(pos)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn layout_version(&self) -> u64 {
        self.inner.layout_version()
    }

    fn is_width_dependent_height(&self) -> bool {
        self.inner.is_width_dependent_height()
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        cache: &mut LayoutCache,
    ) -> Option<f32> {
        self.inner.height_for_width(metrics, width, cache)
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.inner.measure_intrinsic(metrics, constraints, cache)
    }

    fn min_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.inner.min_content_size(metrics, cache)
    }

    fn max_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.inner.max_content_size(metrics, cache)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.inner.measure(metrics, constraints, cache)
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.inner.arrange(rect, metrics, cache);
    }

    fn rect(&self) -> Rect {
        self.inner.rect()
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.inner.event(ctx, event)
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        self.inner.render(ctx);
    }

    fn semantics(&self) -> Semantics {
        self.inner.semantics()
    }

    fn padding(&self) -> Edges {
        Widget::padding(&self.inner)
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        self.inner.ink_overflow(metrics)
    }

    fn always_paints(&self) -> bool {
        self.inner.always_paints()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{Key, Modifiers, TextStyle};

    struct Metrics;

    impl TextMetrics for Metrics {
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

    #[test]
    fn defaults_enable_code_editing_preset() {
        let editor = CodeEditor::new("editor");
        assert_eq!(editor.id(), "editor");
        assert!(editor.wants_tab(), "代码编辑器必须自行消费 Tab 缩进");
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn tab_uses_spaces_and_typing_updates_text() {
        let mut editor = CodeEditor::new("editor").tab_width(4);
        let mut cache = LayoutCache::new();
        let metrics = Metrics;
        let size = editor.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 300.0)),
            &mut cache,
        );
        editor.arrange(Rect::new(0.0, 0.0, size.w, size.h), &metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        editor.event(&mut ctx, &UiEvent::Focus(true));
        editor.event(
            &mut ctx,
            &UiEvent::Key {
                key: Key::Tab,
                modifiers: Modifiers::default(),
            },
        );
        editor.event(&mut ctx, &UiEvent::Text("let x = 1;".into()));
        assert_eq!(editor.text(), "    let x = 1;");
    }

    #[test]
    fn wrapper_can_access_and_replace_inner_text_area() {
        let mut editor = CodeEditor::new("editor").with_text("alpha");
        editor.set_text("beta");
        assert_eq!(editor.text(), "beta");
        assert_eq!(editor.inner().id(), "editor");
        editor.inner_mut().clear();
        assert_eq!(editor.into_inner().text(), "");
    }

    #[test]
    fn widget_cursor_and_focus_tick_subscription_are_forwarded() {
        let mut tree = y901_ui::UiTree::new(Box::new(CodeEditor::new("editor").with_text("alpha")));
        let metrics = Metrics;
        tree.layout(Size::new(400.0, 300.0), &metrics);

        {
            let editor = tree
                .node_as_mut::<CodeEditor>("editor")
                .expect("code editor");
            assert_eq!(Widget::cursor(editor), y901_ui::Cursor::Text);
            assert!(!Widget::wants_tick(editor));
        }
        tree.dispatch(&UiEvent::Tick);
        assert_eq!(tree.tick_subscribers(), 0);

        assert!(tree.set_focus(Some("editor".to_string())).is_ok());
        tree.dispatch(&UiEvent::Tick);
        assert_eq!(
            tree.tick_subscribers(),
            1,
            "focused code editor must keep the caret-blink tick subscription alive"
        );
    }
}
