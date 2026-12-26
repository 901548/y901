//! Golden contract tests for layout, text, glyph rasterization, clipping,
//! selection and compositing.
//!
//! Golden files live in `testdata/golden/` and are reviewed like source code.
//! Nothing here rewrites them automatically.

use std::fmt::Write as _;

use y901_render::soft::SoftBackend;
use y901_render::{rasterize_glyph, GpuCanvas, GpuScene, MyFontEngine};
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

fn opaque_black_oracle(width: u32, height: u32) -> SoftBackend {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    let mut backend =
        SoftBackend::new_headless(width, height, Box::new(engine), cell).expect("soft backend");
    backend.clear();
    backend.fill_rect(
        Rect::new(0.0, 0.0, width as f32, height as f32),
        Color::BLACK,
    );
    backend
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

#[test]
fn overlapping_primitives_in_opacity_scope_double_blend_without_group_isolation() {
    let mut backend = opaque_black_oracle(10, 4);

    backend.push_opacity(0.5);
    backend.fill_rect(Rect::new(0.0, 0.0, 6.0, 4.0), Color::rgb(1.0, 0.0, 0.0));
    backend.fill_rect(Rect::new(4.0, 0.0, 6.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
    backend.pop_opacity();

    // Current contract limitation: opacity is applied per primitive, not to an
    // isolated offscreen group. Both primitives blend at 50% over the framebuffer,
    // so the overlap double-blends instead of compositing the group once.
    assert_eq!(
        backend.pixel(0, 0),
        Some(0xFF80_0000),
        "single 50%-opacity red primitive over opaque black"
    );
    assert_eq!(
        backend.pixel(9, 0),
        Some(0xFF00_0080),
        "single 50%-opacity blue primitive over opaque black"
    );
    assert_eq!(
        backend.pixel(4, 0),
        Some(0xFF40_0080),
        "overlap must record sequential 50% red then 50% blue blending"
    );
    assert_ne!(
        backend.pixel(4, 0),
        Some(0xFF00_0080),
        "group isolation would composite opaque blue once at 50% over black instead"
    );
}

#[test]
fn clip_transform_and_gradient_keep_device_clip_and_transformed_basis() {
    let mut backend = opaque_black_oracle(32, 12);

    backend.push_transform(Pos::new(2.0, 2.0), 2.0);
    backend.push_clip(Rect::new(3.0, 1.0, 22.0, 6.0));
    backend.fill_gradient_rect_dir(
        Rect::new(0.0, 0.0, 10.0, 4.0),
        Color::BLACK,
        Color::WHITE,
        (1.0, 0.0),
    );
    backend.pop_clip();
    backend.pop_transform();

    // Logical [0, 10) x [0, 4) maps to device [-2, 18) x [-2, 6); the device-space
    // clip [3, 25) x [1, 7) limits visibility to [3, 18) x [1, 6) without re-basing
    // the gradient. A pixel center x therefore uses t = (x + 0.5 - (-2)) / 20.
    assert_eq!(
        backend.pixel(2, 2),
        Some(0xFF00_0000),
        "left of device clip"
    );
    assert_eq!(
        backend.pixel(3, 1),
        Some(0xFF46_4646),
        "first visible pixel"
    );
    assert_eq!(
        backend.pixel(10, 3),
        Some(0xFF9F_9F9F),
        "interior gradient pixel"
    );
    assert_eq!(
        backend.pixel(17, 5),
        Some(0xFFF9_F9F9),
        "last transformed pixel"
    );
    assert_eq!(
        backend.pixel(18, 3),
        Some(0xFF00_0000),
        "past transformed right edge"
    );
    assert_eq!(backend.pixel(3, 0), Some(0xFF00_0000), "above device clip");
    assert_eq!(
        backend.pixel(3, 6),
        Some(0xFF00_0000),
        "past transformed bottom edge"
    );
    assert_eq!(
        backend.pixel(3, 5),
        Some(0xFF46_4646),
        "gradient phase must stay constant down a column"
    );
}

#[test]
fn dirty_rect_clear_and_rerender_matches_full_oracle_with_opacity_and_transform() {
    const WIDTH: u32 = 32;
    const HEIGHT: u32 = 24;
    let dirty = Rect::new(8.0, 6.0, 16.0, 12.0);
    let mut backend = opaque_black_oracle(WIDTH, HEIGHT);

    backend.fill_rect(Rect::new(1.0, 1.0, 4.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
    let old_pixels: Vec<Vec<u32>> = (0..HEIGHT)
        .map(|y| {
            (0..WIDTH)
                .map(|x| backend.pixel(x, y).expect("old pixel in bounds"))
                .collect()
        })
        .collect();

    // Leave stale frame state open to prove clear_rects starts a fresh frame before
    // the dirty region is rebuilt under the new opacity/transform stack.
    backend.push_clip(Rect::new(12.0, 12.0, 8.0, 8.0));
    backend.push_transform(Pos::new(0.0, 0.0), 0.5);
    backend.push_opacity(0.25);
    backend.clear_rects(&[dirty]);

    assert_eq!(
        backend.pixel(8, 6),
        Some(0xFF05_0508),
        "dirty corner is cleared"
    );
    assert_eq!(
        backend.pixel(23, 17),
        Some(0xFF05_0508),
        "dirty far corner is cleared"
    );
    assert_eq!(
        backend.pixel(24, 17),
        Some(0xFF00_0000),
        "outside dirty rect is preserved"
    );

    backend.push_clip(dirty);
    backend.fill_rect(
        Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32),
        Color::BLACK,
    );
    backend.pop_clip();

    backend.push_clip(dirty);
    backend.push_transform(Pos::new(16.0, 12.0), 1.5);
    backend.push_opacity(0.5);
    backend.fill_rect(Rect::new(12.0, 8.0, 12.0, 8.0), Color::rgb(1.0, 0.0, 0.0));
    backend.fill_rect(Rect::new(16.0, 10.0, 8.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
    backend.pop_opacity();
    backend.pop_transform();
    backend.pop_clip();

    let mut full_reference = opaque_black_oracle(WIDTH, HEIGHT);
    full_reference.push_transform(Pos::new(16.0, 12.0), 1.5);
    full_reference.push_opacity(0.5);
    full_reference.fill_rect(Rect::new(12.0, 8.0, 12.0, 8.0), Color::rgb(1.0, 0.0, 0.0));
    full_reference.fill_rect(Rect::new(16.0, 10.0, 8.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
    full_reference.pop_opacity();
    full_reference.pop_transform();

    assert_eq!(
        backend.pixel(9, 10),
        Some(0xFF00_0000),
        "dirty region black base"
    );
    assert_eq!(
        backend.pixel(11, 7),
        Some(0xFF80_0000),
        "transformed 50% red"
    );
    assert_eq!(
        backend.pixel(17, 10),
        Some(0xFF40_0080),
        "overlapping 50% red/blue"
    );
    assert_eq!(
        backend.pixel(23, 17),
        Some(0xFF80_0000),
        "lower-right red-only"
    );
    assert_eq!(
        backend.pixel(25, 7),
        Some(0xFF00_0000),
        "outside dirty keeps old black"
    );
    assert_eq!(
        backend.pixel(2, 2),
        Some(0xFF00_00FF),
        "outside dirty keeps old marker"
    );
    assert_eq!(
        full_reference.pixel(25, 7),
        Some(0xFF80_0000),
        "full render would paint outside the dirty rect"
    );

    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let actual = backend.pixel(x, y).expect("actual pixel in bounds");
            if (8..24).contains(&x) && (6..18).contains(&y) {
                assert_eq!(
                    actual,
                    full_reference
                        .pixel(x, y)
                        .expect("reference pixel in bounds"),
                    "dirty pixel ({x},{y}) must match a clean full re-render"
                );
            } else {
                assert_eq!(
                    actual, old_pixels[y as usize][x as usize],
                    "outside-dirty pixel ({x},{y}) must stay untouched"
                );
            }
        }
    }
}

#[test]
fn gpu_scene_recording_carries_opacity_clip_and_transform_into_instance() {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    let mut soft = SoftBackend::new_headless(32, 24, Box::new(engine), cell).expect("soft backend");
    let mut scene = GpuScene::new(None);

    {
        let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
        canvas.begin_frame();
        canvas.push_transform(Pos::new(4.0, 4.0), 2.0);
        canvas.push_clip(Rect::new(6.0, 5.0, 20.0, 20.0));
        canvas.push_opacity(0.5);
        canvas.push_opacity(0.25);
        canvas.fill_rect(
            Rect::new(2.0, 2.0, 8.0, 8.0),
            Color::rgba(1.0, 0.0, 0.0, 1.0),
        );
        canvas.pop_opacity();
        canvas.pop_opacity();
        canvas.pop_clip();
        canvas.pop_transform();
    }

    assert_eq!(scene.instances().len(), 1);
    let instance = scene.instances()[0];
    assert_eq!(
        instance.pos,
        [6.0, 5.0],
        "device clip must bake the visible left/top edges into the instance"
    );
    assert_eq!(
        instance.size,
        [10.0, 11.0],
        "transform scales the rect to [0,16)x[0,16), then clip cuts it to [6,16)x[5,16)"
    );
    assert_eq!(
        instance.params[3], 0.125,
        "nested opacity stack must bake current opacity into the instance"
    );
}
