//! Golden contract tests for layout, text, glyph rasterization, clipping,
//! selection and compositing.
//!
//! Golden files live in `testdata/golden/` and are reviewed like source code.
//! Nothing here rewrites them automatically.

use std::fmt::Write as _;

use y901_render::soft::SoftBackend;
use y901_render::{rasterize_glyph, MyFontEngine};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    layout_tree, Align, CellGridEngine, Color, Constraints, Dimension, Edges, EventCtx,
    EventResult, Flex, FlexItem, Pos, Rect, RenderCtx, Semantics, Size, TextLayoutEngine,
    TextMetrics, TextStyle, UiEvent, Widget,
};

const LATIN: &[u8] = include_bytes!("../testdata/fonts/DejaVuSans.ttf");

fn golden(name: &str, actual: String) {
    let expected = match name {
        "layout_geometry" => include_str!("../testdata/golden/layout_geometry.golden"),
        "text_geometry" => include_str!("../testdata/golden/text_geometry.golden"),
        "glyph_raster" => include_str!("../testdata/golden/glyph_raster.golden"),
        "clipping" => include_str!("../testdata/golden/clipping.golden"),
        "selection" => include_str!("../testdata/golden/selection.golden"),
        "compositing" => include_str!("../testdata/golden/compositing.golden"),
        other => panic!("unknown golden contract: {other}"),
    };
    let expected = expected.replace("\r\n", "\n");
    let actual = actual.replace("\r\n", "\n");
    if actual != expected {
        eprintln!("--- actual {name} golden ---\n{actual}");
    }
    assert_eq!(
        actual, expected,
        "{name} changed; verify the contract, then update testdata/golden/{name}.golden manually"
    );
}

fn rect_str(rect: Rect) -> String {
    format!("{:.3},{:.3},{:.3},{:.3}", rect.x, rect.y, rect.w, rect.h)
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

struct FixedMetrics;

impl TextMetrics for FixedMetrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 10.0, 16.0)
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
    fn new(id: &'static str, width: f32, height: f32) -> Self {
        Self {
            id,
            size: Size::new(width, height),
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

fn collect_rects(node: &dyn Widget, out: &mut Vec<(String, Rect)>) {
    out.push((node.id().to_string(), node.rect()));
    for child in node.children() {
        collect_rects(child.as_ref(), out);
    }
}

fn layout_geometry_golden() -> String {
    let body = Flex::row("body")
        .gap(8.0)
        .align(Align::Start)
        .flex_item(FlexItem {
            height: Dimension::Flex(1.0),
            ..FlexItem::NO_LIMITS
        })
        .push(Box::new(
            FixedBox::new("a", 64.0, 32.0).flex_item(FlexItem::fixed(64.0, 32.0)),
        ))
        .push(Box::new(
            FixedBox::new("b", 50.0, 20.0).flex_item(FlexItem::grow(1.0)),
        ));
    let mut root = Flex::column("root")
        .padding(Edges::all(12.0))
        .gap(8.0)
        .push(Box::new(
            FixedBox::new("header", 100.0, 20.0).flex_item(FlexItem::fixed(100.0, 20.0)),
        ))
        .push(Box::new(body));

    let metrics = FixedMetrics;
    let mut cache = LayoutCache::new();
    let viewport = Size::new(320.0, 120.0);
    let stats = layout_tree(&mut root, viewport, &metrics, &mut cache);

    let mut rects = Vec::new();
    collect_rects(&root, &mut rects);
    let mut out = String::new();
    writeln!(out, "viewport={:.3}x{:.3}", viewport.w, viewport.h).unwrap();
    writeln!(
        out,
        "stats=measured:{} arranged:{} skipped:{}",
        stats.measured, stats.arranged, stats.skipped
    )
    .unwrap();
    for (id, rect) in rects {
        writeln!(out, "{id}={}", rect_str(rect)).unwrap();
    }
    out
}

fn text_layout() -> y901_ui::LaidOutText {
    let metrics = FixedMetrics;
    let engine = CellGridEngine::new(&metrics);
    engine.layout("abc\nde", &TextStyle::default(), 200.0)
}

fn text_geometry_golden() -> String {
    let metrics = FixedMetrics;
    let engine = CellGridEngine::new(&metrics);
    let text = "abc\nde";
    let layout = engine.layout(text, &TextStyle::default(), 200.0);

    let mut out = String::new();
    writeln!(out, "size={:.3}x{:.3}", layout.size.w, layout.size.h).unwrap();
    writeln!(out, "max_width={:.3}", layout.max_width).unwrap();
    writeln!(out, "text_len={}", layout.text_len).unwrap();
    writeln!(out, "line_count={}", layout.lines.len()).unwrap();
    for (index, line) in layout.lines.iter().enumerate() {
        writeln!(
            out,
            "line{index}=range:{}..{} top:{:.3} width:{:.3} height:{:.3} baseline:{:.3}",
            line.start, line.end, line.top, line.width, line.height, line.baseline
        )
        .unwrap();
        for (caret_index, caret) in line.carets.iter().enumerate() {
            writeln!(
                out,
                "line{index}.caret{caret_index}={}:{:.3}",
                caret.offset, caret.x
            )
            .unwrap();
        }
    }
    let caret5 = engine.caret_position(&layout, 5);
    writeln!(
        out,
        "caret5=line:{} offset:{} rect:{} baseline:{:.3}",
        caret5.line,
        caret5.offset,
        rect_str(caret5.rect),
        caret5.baseline
    )
    .unwrap();
    writeln!(
        out,
        "hit_at_19_20={}",
        engine.cluster_at(&layout, Pos::new(19.0, 20.0))
    )
    .unwrap();
    out
}

fn glyph_raster_golden() -> String {
    let mut out = String::new();
    for (label, ch, size_px) in [("H", 'H', 20.0), ("o", 'o', 20.0)] {
        let glyph = rasterize_glyph(LATIN, ch, size_px).expect("fixture glyph");
        writeln!(
            out,
            "glyph('{label}',{size_px:.1})={}x{} bearing:{},{} advance_bits:0x{:08x} ink_milli:{} coverage_hash:0x{:016x}",
            glyph.width,
            glyph.height,
            glyph.bearing_x,
            glyph.bearing_y,
            glyph.advance.to_bits(),
            (glyph.ink_area() * 1000.0).round() as i64,
            fnv1a64(&glyph.coverage)
        )
        .unwrap();
    }
    out
}

fn clipping_golden() -> String {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    let mut backend =
        SoftBackend::new_headless(48, 48, Box::new(engine), cell).expect("soft backend");
    backend.clear();
    backend.fill_rect(Rect::new(0.0, 0.0, 48.0, 48.0), Color::BLACK);

    backend.push_clip(Rect::new(8.0, 8.0, 16.0, 16.0));
    backend.fill_rect(Rect::new(0.0, 0.0, 48.0, 48.0), Color::rgb(1.0, 0.0, 0.0));
    backend.pop_clip();

    backend.push_clip(Rect::new(12.0, 12.0, 24.0, 24.0));
    backend.push_clip(Rect::new(4.0, 4.0, 16.0, 16.0));
    backend.fill_rect(Rect::new(0.0, 0.0, 48.0, 48.0), Color::rgb(0.0, 1.0, 0.0));
    backend.pop_clip();
    backend.pop_clip();

    let mut out = String::new();
    writeln!(out, "frame_hash=0x{:016x}", backend.frame_hash()).unwrap();
    for (x, y) in [
        (0, 0),
        (7, 7),
        (8, 8),
        (11, 11),
        (12, 12),
        (19, 19),
        (20, 20),
        (24, 24),
    ] {
        writeln!(
            out,
            "pixel({x},{y})=0x{:08x}",
            backend.pixel(x, y).expect("in bounds")
        )
        .unwrap();
    }
    out
}

fn selection_golden() -> String {
    let metrics = FixedMetrics;
    let engine = CellGridEngine::new(&metrics);
    let layout = text_layout();

    let mut out = String::new();
    for (label, start, end) in [
        ("multi_line", 1, 5),
        ("newline_only", 3, 4),
        ("empty", 2, 2),
    ] {
        let rects = engine.selection_rects(&layout, start..end);
        let paint = engine.selection_paint_rects(&layout, start..end);
        writeln!(out, "{label}.count={}", rects.len()).unwrap();
        for (index, rect) in rects.iter().enumerate() {
            writeln!(out, "{label}.rect{index}={}", rect_str(*rect)).unwrap();
        }
        writeln!(out, "{label}.paint_count={}", paint.len()).unwrap();
        for (index, rect) in paint.iter().enumerate() {
            writeln!(out, "{label}.paint{index}={}", rect_str(*rect)).unwrap();
        }
    }
    out
}

fn compositing_golden() -> String {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    let mut backend =
        SoftBackend::new_headless(32, 32, Box::new(engine), cell).expect("soft backend");
    backend.clear();
    backend.fill_rect(Rect::new(0.0, 0.0, 32.0, 32.0), Color::BLACK);
    backend.fill_rect(
        Rect::new(4.0, 4.0, 12.0, 12.0),
        Color::WHITE.with_alpha(0.5),
    );
    backend.fill_rect(
        Rect::new(10.0, 10.0, 12.0, 12.0),
        Color::rgb(0.0, 0.0, 1.0).with_alpha(0.5),
    );
    backend.fill_rect(Rect::new(24.0, 4.0, 4.0, 4.0), Color::rgb(0.0, 1.0, 0.0));
    backend.push_opacity(0.25);
    backend.fill_rect(Rect::new(4.0, 22.0, 12.0, 6.0), Color::rgb(1.0, 0.0, 0.0));
    backend.pop_opacity();

    let mut out = String::new();
    writeln!(out, "frame_hash=0x{:016x}", backend.frame_hash()).unwrap();
    for (x, y) in [
        (2, 2),
        (5, 5),
        (11, 11),
        (20, 20),
        (25, 5),
        (10, 22),
        (5, 23),
        (24, 24),
    ] {
        writeln!(
            out,
            "pixel({x},{y})=0x{:08x}",
            backend.pixel(x, y).expect("in bounds")
        )
        .unwrap();
    }
    out
}

#[test]
fn layout_geometry_matches_golden() {
    golden("layout_geometry", layout_geometry_golden());
}

#[test]
fn text_geometry_matches_golden() {
    golden("text_geometry", text_geometry_golden());
}

#[test]
fn glyph_rasterization_matches_golden() {
    golden("glyph_raster", glyph_raster_golden());
}

#[test]
fn clipping_matches_golden() {
    golden("clipping", clipping_golden());
}

#[test]
fn selection_matches_golden() {
    golden("selection", selection_golden());
}

#[test]
fn compositing_matches_golden() {
    golden("compositing", compositing_golden());
}
