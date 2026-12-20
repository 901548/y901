//! Deterministic robustness tests for untrusted layout and text inputs.
//!
//! The corpus mirrors the fuzz targets named in the engineering plan:
//! layout constraints, UTF-8 text handling, grapheme boundaries and text edits.

use y901_ui::layout::LayoutCache;
use y901_ui::text::MAX_TEXT_LEN;
use y901_ui::{
    cluster_boundaries, layout_tree, Align, CellGridEngine, Constraints, Dimension, Edges,
    EventCtx, EventResult, Flex, FlexItem, Rect, RenderCtx, Semantics, Size, TextBuffer,
    TextLayoutEngine, TextMetrics, TextStyle, UiEvent, Widget,
};

struct FixedMetrics;

impl TextMetrics for FixedMetrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn baseline_offset(&self, _style: &TextStyle) -> f32 {
        12.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct FixedBox {
    id: &'static str,
    size: Size,
    item: FlexItem,
    rect: Rect,
}

impl FixedBox {
    fn new(id: &'static str, size: Size) -> Self {
        Self {
            id,
            size,
            item: FlexItem::default(),
            rect: Rect::ZERO,
        }
    }

    fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }
}

impl Widget for FixedBox {
    fn id(&self) -> &str {
        self.id
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(self.size)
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

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn collect_rects(node: &dyn Widget, out: &mut Vec<(&'static str, Rect)>) {
    let id: &'static str = match node.id() {
        "root" => "root",
        "a" => "a",
        "b" => "b",
        other => panic!("unexpected node id {other}"),
    };
    out.push((id, node.rect()));
    for child in node.children() {
        collect_rects(child.as_ref(), out);
    }
}

fn assert_rect_finite(id: &str, rect: Rect) {
    assert!(
        rect.x.is_finite() && rect.y.is_finite() && rect.w.is_finite() && rect.h.is_finite(),
        "{id} produced a non-finite rect: {rect:?}"
    );
}

fn layout_once(root: &mut Flex, viewport: Size) -> Vec<(&'static str, Rect)> {
    let metrics = FixedMetrics;
    let mut cache = LayoutCache::new();
    let _ = layout_tree(root, viewport, &metrics, &mut cache);
    let mut out = Vec::new();
    collect_rects(root, &mut out);
    out
}

#[test]
fn hostile_layout_inputs_do_not_panic_and_stay_finite() {
    for viewport in [
        Size::new(0.0, 0.0),
        Size::new(200.0, 100.0),
        Size::new(1e20, 1e20),
        Size::new(f32::NAN, f32::NAN),
        Size::new(f32::INFINITY, f32::INFINITY),
        Size::new(-100.0, -100.0),
    ] {
        let mut root = Flex::row("root")
            .gap(f32::NAN)
            .padding(Edges::all(f32::NAN))
            .push(Box::new(
                FixedBox::new("a", Size::new(50.0, 20.0)).flex_item(FlexItem {
                    width: Dimension::Flex(f32::NAN),
                    height: Dimension::Px(f32::NAN),
                    basis: Dimension::Px(f32::NAN),
                    shrink: f32::INFINITY,
                    margin: Edges {
                        top: f32::NAN,
                        right: f32::INFINITY,
                        bottom: f32::NEG_INFINITY,
                        left: f32::NAN,
                    },
                    ..FlexItem::NO_LIMITS
                }),
            ))
            .push(Box::new(
                FixedBox::new("b", Size::new(f32::INFINITY, f32::NAN))
                    .flex_item(FlexItem::grow(f32::NAN)),
            ));

        let rects = layout_once(&mut root, viewport);
        if viewport.w.is_finite()
            && viewport.h.is_finite()
            && viewport.w >= 0.0
            && viewport.h >= 0.0
        {
            for (id, rect) in rects {
                assert_rect_finite(id, rect);
            }
        }
    }

    // A sane finite viewport with hostile flex-item constraints must still
    // produce only finite geometry (and never panic).
    let mut hostile = Flex::column("root")
        .gap(f32::INFINITY)
        .padding(Edges {
            top: 12.0,
            right: -4.0,
            bottom: 12.0,
            left: 0.0,
        })
        .align(Align::Start)
        .push(Box::new(
            FixedBox::new("a", Size::new(20.0, 20.0)).flex_item(FlexItem {
                width: Dimension::Flex(f32::NAN),
                height: Dimension::Px(1e30),
                min_width: Dimension::Px(f32::NAN),
                max_width: Dimension::Px(f32::NEG_INFINITY),
                ..FlexItem::NO_LIMITS
            }),
        ))
        .push(Box::new(
            FixedBox::new("b", Size::new(f32::NAN, f32::NAN))
                .flex_item(FlexItem::fill().shrink(f32::INFINITY)),
        ));
    let rects = layout_once(&mut hostile, Size::new(320.0, 120.0));
    for (id, rect) in rects {
        assert_rect_finite(id, rect);
    }
}

#[test]
fn tricky_utf8_layout_and_buffer_edits_stay_on_grapheme_boundaries() {
    let texts = [
        "",
        "\0",
        "a\u{0301}\u{0302}\u{0303}",
        "👩🏽‍💻",
        "🇨🇳",
        "🇨🇳🇯🇵🇺🇸",
        "👨‍👩‍👧‍👦",
        "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
        "مرحبا بالعالم",
        "नमस्ते क्षि",
        "中文日本語한국어",
        "a\r\nb\nc\r",
        "\u{200D}\u{FE0F}\u{FFFD}",
        "e\u{0301}\u{0327}\u{0301}\u{0327}",
    ];

    let metrics = FixedMetrics;
    let engine = CellGridEngine::new(&metrics);
    let style = TextStyle::default();
    for text in texts {
        let boundaries = cluster_boundaries(text);
        assert_eq!(boundaries.first().copied(), Some(0));
        assert_eq!(boundaries.last().copied(), Some(text.len()));
        for boundary in &boundaries {
            assert!(text.is_char_boundary(*boundary));
        }

        for width in [0.0, -1.0, f32::NAN, f32::INFINITY, 1.0, 32.0, 4096.0] {
            let layout = engine.layout(text, &style, width);
            assert!(layout.size.w.is_finite() && layout.size.w >= 0.0);
            assert!(layout.size.h.is_finite() && layout.size.h >= 0.0);
            for line in &layout.lines {
                assert!(line.start <= line.end && line.end <= text.len());
                assert!(text.is_char_boundary(line.start));
                assert!(text.is_char_boundary(line.end));
                for caret in &line.carets {
                    assert!(text.is_char_boundary(line.start + caret.offset));
                }
            }
            for offset in [0, text.len(), text.len().saturating_add(7)] {
                let caret = engine.caret_position(&layout, offset);
                assert!(text.is_char_boundary(caret.offset));
            }
            let reversed_range = std::ops::Range { start: 5, end: 1 };
            for range in [
                0..text.len(),
                text.len()..text.len().saturating_add(4),
                reversed_range,
                text.len().saturating_sub(1)..text.len(),
            ] {
                for rect in engine.selection_rects(&layout, range.clone()) {
                    assert_rect_finite("selection", rect);
                }
            }
        }

        let mut buffer = TextBuffer::from_text(text);
        let _ = buffer.set_cursor(usize::MAX);
        let _ = buffer.set_cursor(0);
        buffer.set_selection(usize::MAX, 0);
        let _ = buffer.delete_selection();
        let _ = buffer.insert_str("مرحبا👩‍💻e\u{0301}\n");
        buffer.insert_char('\u{0000}');
        let _ = buffer.backspace();
        let _ = buffer.delete_forward();
        let _ = buffer.delete_word_left();
        let _ = buffer.delete_word_right();
        let _ = buffer.replace_text(text, usize::MAX, 0);
        assert!(buffer.text().is_char_boundary(buffer.cursor()));
        assert!(buffer.text().is_char_boundary(buffer.anchor()));
    }

    let mut huge = TextBuffer::from_text("a".repeat(100_000));
    huge.set_selection(0, huge.len_bytes());
    assert!(huge.replace_text("x".repeat(100_000), usize::MAX, usize::MAX));
    let mut long = String::new();
    long.push_str("ab");
    while long.len() < 100_000 {
        long.push_str("👩🏽‍💻e\u{0301}");
    }
    let buffer = TextBuffer::from_text(long);
    assert!(buffer.text().len() <= MAX_TEXT_LEN);
    assert!(buffer.text().is_char_boundary(buffer.text().len()));
}
