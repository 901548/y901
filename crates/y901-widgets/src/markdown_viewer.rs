//! Markdown 展示控件与轻量解析器。
//!
//! 当前支持一个刻意受限的 Markdown 子集：ATX 标题、段落、无序/有序列表、
//! 引用块、围栏代码块、行内粗体/斜体/行内代码文本。解析结果直接复用
//! [`Block`] / [`Span`]，渲染委托给 [`StyledText`]；不执行脚本、不抓取图片、
//! 不解析 HTML，也不提供链接导航动作。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, Cursor, Edges, EventCtx, EventResult, FlexItem, MountCtx, NodeInfo, Rect,
    RenderCtx, Role, Semantics, Size, TextMetrics, TextStoreCapabilities, TextStoreSnapshot,
    TypographyStyle, UiEvent, Widget,
};

use crate::rich_text::{Block, InlineStyle, Span, StyledText};

fn push_span(out: &mut Vec<Span>, text: &str, style: InlineStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    out.push(Span::styled(text, style));
}

fn marker_is_intraword(text: &str, index: usize, marker: &str) -> bool {
    if !marker.starts_with('_') {
        return false;
    }
    let before = text[..index].chars().next_back();
    let after = text[index + marker.len()..].chars().next();
    before.is_some_and(|ch| ch.is_alphanumeric()) && after.is_some_and(|ch| ch.is_alphanumeric())
}

fn push_inline_literal(out: &mut Vec<Span>, text: &str, style: InlineStyle) {
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let len = ch.len_utf8();
        push_span(out, &rest[..len], style);
        rest = &rest[len..];
    }
}

fn parse_inline_into(text: &str, base: InlineStyle, out: &mut Vec<Span>) {
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        let char_len = ch.len_utf8();

        if ch == '\\' {
            if rest.len() > 1 {
                let escaped = rest[1..].chars().next().expect("non-empty tail");
                let len = 1 + escaped.len_utf8();
                push_span(out, &text[index + 1..index + len], base);
                index += len;
            } else {
                push_span(out, "\\", base);
                index += 1;
            }
            continue;
        }

        if ch == '`' {
            if let Some(close) = rest[1..].find('`') {
                let content = &rest[1..1 + close];
                push_inline_literal(out, content, base);
                index += close + 2;
            } else {
                push_span(out, "`", base);
                index += 1;
            }
            continue;
        }

        if matches!(ch, '*' | '_') {
            let mut parsed = false;
            for (marker, make_style) in [
                (
                    format!("{ch}{ch}{ch}"),
                    (|mut style: InlineStyle| {
                        style.bold = true;
                        style.italic = true;
                        style
                    }) as fn(InlineStyle) -> InlineStyle,
                ),
                (
                    format!("{ch}{ch}"),
                    (|mut style: InlineStyle| {
                        style.bold = true;
                        style
                    }) as fn(InlineStyle) -> InlineStyle,
                ),
                (
                    ch.to_string(),
                    (|mut style: InlineStyle| {
                        style.italic = true;
                        style
                    }) as fn(InlineStyle) -> InlineStyle,
                ),
            ] {
                if !rest.starts_with(&marker) || marker_is_intraword(text, index, &marker) {
                    continue;
                }
                let search_start = marker.len();
                let Some(close_rel) = rest[search_start..].find(&marker) else {
                    continue;
                };
                let close = search_start + close_rel;
                if close == search_start {
                    continue;
                }
                let inner = &rest[search_start..close];
                let style = make_style(base);
                parse_inline_into(inner, style, out);
                index += close + marker.len();
                parsed = true;
                break;
            }
            if parsed {
                continue;
            }
        }

        push_span(out, &text[index..index + char_len], base);
        index += char_len;
    }
}

fn parse_inline(text: &str, base: InlineStyle) -> Vec<Span> {
    let mut out = Vec::new();
    parse_inline_into(text, base, &mut out);
    out
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.is_empty() {
        return Some((hashes, ""));
    }
    rest.strip_prefix(' ')
        .map(|content| (hashes, content.trim_start()))
}

fn fence(line: &str) -> Option<(char, usize, String)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let count = trimmed.chars().take_while(|ch| *ch == marker).count();
    if count < 3 {
        return None;
    }
    let rest = &trimmed[marker.len_utf8() * count..];
    if marker == '`' && rest.contains('`') {
        return None;
    }
    Some((marker, count, rest.trim().to_string()))
}

fn is_fence_close(line: &str, marker: char, count: usize) -> bool {
    let trimmed = line.trim();
    let run = trimmed.chars().take_while(|ch| *ch == marker).count();
    run >= count && trimmed.chars().all(|ch| ch == marker)
}

fn unordered_list_item(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    for marker in ["- ", "* ", "+ "] {
        if let Some(content) = trimmed.strip_prefix(marker) {
            return Some(content);
        }
    }
    None
}

fn ordered_list_item(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let digits = trimmed
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let rest = trimmed[digits..].strip_prefix(". ")?;
    trimmed[..digits].parse().ok().map(|number| (number, rest))
}

fn is_horizontal_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.len() >= 3
        && matches!(compact.as_bytes().first(), Some(b'-' | b'*' | b'_'))
        && compact
            .chars()
            .all(|ch| ch == compact.chars().next().unwrap())
}

/// 把受限 Markdown 子集解析为 [`StyledText`] 使用的块列表。
///
/// 解析是纯函数、确定性且不会 panic；未闭合的强调标记与围栏按字面文本处理。
/// 行内代码会移除反引号并按普通正文样式显示，因为 [`InlineStyle`] 不携带
/// 字体族覆盖。
pub fn parse_markdown(source: &str) -> Vec<Block> {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut paragraph = String::new();
    let mut pending_hard_break = false;
    let mut index = 0;

    let flush_paragraph =
        |paragraph: &mut String, pending_hard_break: &mut bool, blocks: &mut Vec<Block>| {
            if !paragraph.trim().is_empty() {
                blocks.push(Block::Paragraph(parse_inline(
                    paragraph.trim(),
                    InlineStyle::default(),
                )));
            }
            paragraph.clear();
            *pending_hard_break = false;
        };

    while index < lines.len() {
        let line = lines[index];
        if let Some((marker, count, lang)) = fence(line) {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            index += 1;
            let mut code_lines = Vec::new();
            while index < lines.len() && !is_fence_close(lines[index], marker, count) {
                code_lines.push(lines[index].to_string());
                index += 1;
            }
            if index < lines.len() {
                index += 1;
            }
            blocks.push(Block::Code {
                lang,
                lines: code_lines,
            });
            continue;
        }

        if line.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            index += 1;
            continue;
        }

        if let Some((level, content)) = heading(line) {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            let size = match level {
                1 => 28.0,
                2 => 24.0,
                3 => 20.0,
                4 => 18.0,
                5 => 16.0,
                _ => 14.0,
            };
            blocks.push(Block::Paragraph(parse_inline(
                content,
                InlineStyle {
                    bold: true,
                    size: Some(size),
                    ..InlineStyle::default()
                },
            )));
            index += 1;
            continue;
        }

        if let Some(content) = unordered_list_item(line) {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            let mut spans = vec![Span::styled("• ", InlineStyle::default())];
            spans.extend(parse_inline(content.trim(), InlineStyle::default()));
            blocks.push(Block::Paragraph(spans));
            index += 1;
            continue;
        }

        if let Some((number, content)) = ordered_list_item(line) {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            let mut spans = vec![Span::styled(format!("{number}. "), InlineStyle::default())];
            spans.extend(parse_inline(content.trim(), InlineStyle::default()));
            blocks.push(Block::Paragraph(spans));
            index += 1;
            continue;
        }

        let trimmed = line.trim_start();
        if let Some(quote) = trimmed.strip_prefix('>') {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            let content = quote.strip_prefix(' ').unwrap_or(quote);
            let mut spans = vec![Span::styled("│ ", InlineStyle::default())];
            spans.extend(parse_inline(content.trim(), InlineStyle::default()));
            blocks.push(Block::Paragraph(spans));
            index += 1;
            continue;
        }

        if is_horizontal_rule(line) {
            flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
            blocks.push(Block::Paragraph(vec![Span::new("────────")]));
            index += 1;
            continue;
        }

        let hard_break = line.ends_with("  ");
        let content = line.trim();
        if !paragraph.is_empty() {
            paragraph.push(if pending_hard_break { '\n' } else { ' ' });
        }
        paragraph.push_str(content);
        pending_hard_break = hard_break;
        index += 1;
    }
    flush_paragraph(&mut paragraph, &mut pending_hard_break, &mut blocks);
    blocks
}

/// Markdown 展示控件：解析受限 Markdown 子集并委托 [`StyledText`] 排版绘制。
pub struct MarkdownViewer {
    source: String,
    inner: StyledText,
}

impl MarkdownViewer {
    /// 新建空白 Markdown 查看器。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            source: String::new(),
            inner: StyledText::new(id),
        }
    }

    /// 从 Markdown 源文本构造查看器。
    pub fn from_markdown(id: impl Into<String>, source: impl Into<String>) -> Self {
        let source = source.into();
        let mut viewer = Self::new(id);
        viewer.set_markdown(source);
        viewer
    }

    /// 替换 Markdown 源文本并重建块列表。
    pub fn set_markdown(&mut self, source: impl Into<String>) {
        self.source = source.into();
        self.inner.update(parse_markdown(&self.source));
    }

    /// 当前 Markdown 源文本。
    pub fn source(&self) -> &str {
        &self.source
    }

    /// 当前解析后的块列表。
    pub fn blocks(&self) -> &[Block] {
        self.inner.blocks()
    }

    /// 设置完整 Typography 样式。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.inner = self.inner.typography(style);
        self
    }

    /// 设置代码块背景色。
    pub fn code_background(mut self, color: Color) -> Self {
        self.inner = self.inner.code_background(color);
        self
    }

    /// 设置 Flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.inner = self.inner.flex_item(item);
        self
    }

    /// 只读访问内部 [`StyledText`]。
    pub fn inner(&self) -> &StyledText {
        &self.inner
    }

    /// 取出内部 [`StyledText`]。
    pub fn into_inner(self) -> StyledText {
        self.inner
    }
}

impl Widget for MarkdownViewer {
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

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        self.inner.ime_text_store_snapshot(capabilities)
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

    fn release_textures(&mut self, out: &mut Vec<y901_ui::image::TextureId>) {
        self.inner.release_textures(out);
    }

    fn is_open(&self) -> bool {
        self.inner.is_open()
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
        self.inner.padding()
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

    #[test]
    fn parser_handles_headings_lists_quotes_and_fences() {
        let blocks = parse_markdown(
            "# Title\n\nfirst **bold** and *italic* line\ncontinues\n\n- one\n2. two\n> quote\n\n```rust\nfn main() {}\n```",
        );
        assert!(
            matches!(&blocks[0], Block::Paragraph(spans) if spans[0].style.bold && spans[0].style.size == Some(28.0))
        );
        let paragraph_text = match &blocks[1] {
            Block::Paragraph(spans) => spans.iter().map(|s| s.text.as_str()).collect::<String>(),
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(paragraph_text, "first bold and italic line continues");
        assert!(
            matches!(&blocks[1], Block::Paragraph(spans) if spans.iter().any(|s| s.style.bold) && spans.iter().any(|s| s.style.italic))
        );
        assert!(matches!(&blocks[2], Block::Paragraph(spans) if spans[0].text == "• "));
        assert!(matches!(&blocks[3], Block::Paragraph(spans) if spans[0].text == "2. "));
        assert!(matches!(&blocks[4], Block::Paragraph(spans) if spans[0].text == "│ "));
        match &blocks[5] {
            Block::Code { lang, lines } => {
                assert_eq!(lang, "rust");
                assert_eq!(lines, &vec!["fn main() {}".to_string()]);
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn parser_is_robust_on_unclosed_and_escaped_markup() {
        let blocks = parse_markdown("a \\*literal\\* **unclosed `tick\n\n```\nunclosed code");
        match &blocks[0] {
            Block::Paragraph(spans) => {
                assert_eq!(
                    spans.iter().map(|s| s.text.as_str()).collect::<String>(),
                    "a *literal* **unclosed `tick"
                );
                assert!(spans
                    .iter()
                    .all(|span| !span.style.bold && !span.style.italic));
            }
            other => panic!("unexpected block: {other:?}"),
        }
        assert!(
            matches!(&blocks[1], Block::Code { lines, .. } if lines == &vec!["unclosed code".to_string()])
        );
    }

    #[test]
    fn viewer_replaces_source_and_blocks() {
        let mut viewer = MarkdownViewer::from_markdown("doc", "# Hello");
        assert_eq!(viewer.source(), "# Hello");
        assert_eq!(viewer.blocks().len(), 1);
        viewer.set_markdown("plain");
        assert_eq!(viewer.source(), "plain");
        assert_eq!(viewer.blocks().len(), 1);
        assert_eq!(viewer.id(), "doc");
    }

    #[test]
    fn crlf_and_underscore_intraword_are_stable() {
        let blocks = parse_markdown("alpha_beta\r\n__strong__");
        match &blocks[0] {
            Block::Paragraph(spans) => {
                assert_eq!(
                    spans.iter().map(|s| s.text.as_str()).collect::<String>(),
                    "alpha_beta strong"
                );
                assert!(spans.iter().any(|span| span.style.bold));
            }
            other => panic!("unexpected block: {other:?}"),
        }
    }
}
