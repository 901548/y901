//! Deterministic, panic-free harnesses for the P12.5 fuzz surface.
//!
//! Every public function in this crate is a *pure entry point*: it takes an
//! arbitrary byte slice and drives one untrusted-input area of the framework.
//! Two consumers share them:
//!
//! - the `fuzz_targets/*.rs` wrappers, used by `cargo fuzz` (nightly + libFuzzer);
//! - `tests/smoke.rs`, which replays a fixed corpus so the same entry points are
//!   validated on stable toolchains (including Windows) without libFuzzer.
//!
//! The harnesses assert only documented invariants (finite geometry, UTF-8
//! boundary discipline, no duplicate widget ids, …). A panic therefore means a
//! real contract violation, not harness bookkeeping.

use std::time::Duration;

use y901_extras::grid::Grid as TerminalGrid;
use y901_extras::paste::{sanitize, wrap, BracketedPasteDetector, PASTE_END, PASTE_START};
use y901_extras::vt::{feed_bytes, VtFilter};
use y901_render::font_engine::{
    glyph_advance_px, glyph_geometry, glyph_id_of, is_supported_font_data, rasterize_glyph,
    MAX_GLYPH_DIM,
};
use y901_render::text::{shape_text_by_cluster_with_direction_and_faces, ShapingFace};
use y901_ui::grid::{Grid, GridTrack};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    cluster_boundaries, layout_tree, next_boundary, prev_boundary, snap, Align, Axis,
    CellGridEngine, Constraints, Dimension, Edges, EventCtx, EventResult, Flex, FlexItem, Json,
    Justify, Key, Modifiers, MouseButton, PointerId, PointerKind, Pos, Rect, RenderCtx,
    ScrollDelta, ScrollSource, Semantics, Size, TextBuffer, TextDirection, TextLayoutEngine,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};
use y901_widgets::image::{Image, MAX_IMAGE_BYTES, MAX_IMAGE_SIDE};

/// Bundled proportional fixture used by shaping and font-parsing harnesses.
pub const DEJAVU_SANS: &[u8] =
    include_bytes!("../../crates/y901-render/testdata/fonts/DejaVuSans.ttf");
/// Bundled collection fixture (non-zero face indices) for font parsing.
pub const DEJAVU_TTC: &[u8] =
    include_bytes!("../../crates/y901-render/testdata/fonts/DejaVu-test.ttc");

/// Whether the bundled fixtures are well-formed fonts (sanity check for CI).
pub fn fixtures_supported() -> bool {
    is_supported_font_data(DEJAVU_SANS) && is_supported_font_data(DEJAVU_TTC)
}

// ---------------------------------------------------------------------------
// Deterministic byte source
// ---------------------------------------------------------------------------

/// Small xorshift generator seeded from the input, so a corpus entry always
/// replays identically while still exploring parameter combinations.
struct Rng(u64);

impl Rng {
    fn new(data: &[u8]) -> Self {
        let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ data.len() as u64;
        for &byte in data.iter().take(64) {
            state = state.rotate_left(7) ^ u64::from(byte);
            state = state.wrapping_mul(0x0000_0100_0000_01B3);
        }
        Self(if state == 0 { 1 } else { state })
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 16) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        if n == 0 {
            0
        } else {
            self.next_u32() % n
        }
    }

    fn index(&mut self, len: usize) -> usize {
        if len == 0 {
            0
        } else {
            self.below(len as u32) as usize
        }
    }
}

fn pick_f32(rng: &mut Rng, values: &[f32]) -> f32 {
    values[rng.index(values.len())]
}

/// Decode the input as (lossy) UTF-8 and truncate on a grapheme boundary so the
/// text paths stay fast under large fuzz inputs.
fn text_of(data: &[u8], max_bytes: usize) -> String {
    let mut text = String::from_utf8_lossy(data).into_owned();
    if text.len() > max_bytes {
        let cut = snap(&text, max_bytes);
        text.truncate(cut.min(text.len()));
    }
    text
}

fn char_of(rng: &mut Rng) -> char {
    // Bias towards interesting planes, then fall back to a replacement char.
    let scalar = match rng.below(4) {
        0 => rng.below(0x80),
        1 => rng.next_u32() % 0x0800,
        2 => rng.next_u32() % 0x1_0000,
        _ => rng.next_u32() % 0x11_0000,
    };
    char::from_u32(scalar).unwrap_or('\u{FFFD}')
}

// ---------------------------------------------------------------------------
// Shared widget / metrics fixtures
// ---------------------------------------------------------------------------

/// Monospace 8px-per-char metrics; enough for layout contracts, no system fonts.
struct HarnessMetrics;

impl TextMetrics for HarnessMetrics {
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

    fn with_item(mut self, item: FlexItem) -> Self {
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

/// Minimal interactive widget used by the event and reconciliation harnesses.
struct Sink {
    id: &'static str,
    focusable: bool,
    rect: Rect,
    event_count: u32,
    state: u64,
}

impl Sink {
    fn new(id: &'static str, focusable: bool) -> Self {
        Self {
            id,
            focusable,
            rect: Rect::ZERO,
            event_count: 0,
            state: 0,
        }
    }
}

impl Widget for Sink {
    fn id(&self) -> &str {
        self.id
    }

    fn focusable(&self) -> bool {
        self.focusable
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(32.0, 18.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.event_count = self.event_count.saturating_add(1);
        match event {
            UiEvent::Text(_) | UiEvent::Compose(_) => EventResult::Redraw,
            UiEvent::Key { .. } | UiEvent::KeyRepeat { .. } => EventResult::Handled,
            _ => EventResult::Ignored,
        }
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(self.state))
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        if let Ok(value) = state.downcast::<u64>() {
            self.state = *value;
        }
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

fn assert_rect_finite(what: &str, rect: Rect) {
    assert!(
        rect.x.is_finite() && rect.y.is_finite() && rect.w.is_finite() && rect.h.is_finite(),
        "{what} produced a non-finite rect: {rect:?}"
    );
}

fn collect_rects(node: &dyn Widget, out: &mut Vec<Rect>) {
    out.push(node.rect());
    for child in node.children() {
        collect_rects(child.as_ref(), out);
    }
}

// ---------------------------------------------------------------------------
// 1. UTF-8 text handling and grapheme boundaries
// ---------------------------------------------------------------------------

/// Drive grapheme segmentation, cell layout and `TextBuffer` editing over
/// arbitrary bytes decoded as lossy UTF-8.
pub fn utf8_text(data: &[u8]) {
    let text = text_of(data, 2048);
    let boundaries = cluster_boundaries(&text);
    assert_eq!(
        boundaries.first().copied(),
        Some(0),
        "cluster list must start at 0"
    );
    assert_eq!(
        boundaries.last().copied(),
        Some(text.len()),
        "cluster list must end at text length"
    );
    let mut previous = 0;
    for &boundary in &boundaries {
        assert!(boundary >= previous, "cluster boundaries must be sorted");
        assert!(boundary <= text.len(), "cluster boundary out of range");
        assert!(
            text.is_char_boundary(boundary),
            "cluster boundary splits a char"
        );
        previous = boundary;
    }

    // Snapping must always land on a char boundary, even for mid-cluster probes.
    for &boundary in &boundaries {
        for probe in [boundary, boundary.saturating_add(1).min(text.len())] {
            let snapped = snap(&text, probe);
            assert!(
                text.is_char_boundary(snapped),
                "snap returned a non-boundary"
            );
            if let Some(next) = next_boundary(&text, probe) {
                assert!(next <= text.len());
                assert!(text.is_char_boundary(next));
            }
            if let Some(prev) = prev_boundary(&text, probe) {
                assert!(prev <= text.len());
                assert!(text.is_char_boundary(prev));
            }
        }
    }

    let metrics = HarnessMetrics;
    let engine = CellGridEngine::new(&metrics);
    let style = TextStyle::default();
    let mut rng = Rng::new(data);
    let widths = [
        0.0f32,
        -1.0,
        1.0,
        8.0,
        32.0,
        128.0,
        4096.0,
        f32::INFINITY,
        f32::NAN,
    ];
    for _ in 0..4 {
        let width = pick_f32(&mut rng, &widths);
        let layout = engine.layout(&text, &style, width);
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
        let random_caret = boundaries
            .get(rng.index(boundaries.len()))
            .copied()
            .unwrap_or(0);
        let offset = random_caret;
        let caret = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.caret_position(&layout, offset)
        }))
        .unwrap_or_else(|_| {
            panic!(
                "caret_position panicked: text={text:?}, offset={offset}, lines={:?}",
                layout
                    .lines
                    .iter()
                    .map(|line| (line.start, line.end))
                    .collect::<Vec<_>>()
            )
        });
        assert!(text.is_char_boundary(caret.offset));
        let first = rng.index(text.len() + 1);
        let second = rng.index(text.len() + 1);
        let range = first.min(second)..first.max(second);
        for rect in engine.selection_rects(&layout, range) {
            assert_rect_finite("selection", rect);
        }
    }

    // Editing must never leave the cursor or anchor inside a cluster.
    let mut buffer = TextBuffer::from_text(&text);
    for _ in 0..16 {
        match rng.below(14) {
            0 => {
                let _ = buffer.insert_str(&text_of(data, 32));
            }
            1 => buffer.insert_char(char_of(&mut rng)),
            2 => {
                let _ = buffer.backspace();
            }
            3 => {
                let _ = buffer.delete_forward();
            }
            4 => {
                let _ = buffer.delete_word_left();
            }
            5 => {
                let _ = buffer.delete_word_right();
            }
            6 => {
                let _ = buffer.move_left(rng.next_u32() & 1 == 0);
            }
            7 => {
                let _ = buffer.move_right(rng.next_u32() & 1 == 0);
            }
            8 => {
                let _ = buffer.move_word_left(rng.next_u32() & 1 == 0);
            }
            9 => {
                let _ = buffer.move_word_right(rng.next_u32() & 1 == 0);
            }
            10 => {
                let _ = buffer.undo();
            }
            11 => {
                let _ = buffer.redo();
            }
            12 => buffer.set_selection(rng.next_u32() as usize, rng.next_u32() as usize),
            _ => {
                let replacement = text_of(data, 16);
                let anchor = rng.next_u32() as usize;
                let cursor = rng.next_u32() as usize;
                let _ = buffer.replace_text(replacement, anchor, cursor);
            }
        }
        assert!(
            buffer.text().is_char_boundary(buffer.cursor()),
            "cursor left a char boundary"
        );
        assert!(
            buffer.text().is_char_boundary(buffer.anchor()),
            "anchor left a char boundary"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Shaping cluster mapping
// ---------------------------------------------------------------------------

/// Shape arbitrary text through the real rustybuzz cluster pipeline using a
/// bundled fixture font, asserting the mapping/caret contract.
pub fn shaping_cluster(data: &[u8]) {
    let text = text_of(data, 256);
    let mut rng = Rng::new(data);
    let px = pick_f32(&mut rng, &[8.0, 12.0, 16.0, 24.0, 32.0, 64.0]);
    let directions = [TextDirection::Auto, TextDirection::Ltr, TextDirection::Rtl];
    let direction = directions[rng.index(directions.len())];

    let layout = shape_text_by_cluster_with_direction_and_faces(
        &text,
        px,
        direction,
        |_cluster| Some(0u16),
        |_face| Some(ShapingFace::face_zero(DEJAVU_SANS)),
    )
    .expect("a valid fixture font and valid UTF-8 must always shape");

    assert!(layout.width.is_finite() && layout.width >= 0.0);
    for glyph in &layout.glyphs {
        assert!(glyph.x.is_finite() && glyph.y.is_finite());
        assert!(glyph.cluster <= text.len(), "glyph cluster past end");
        assert!(
            text.is_char_boundary(glyph.cluster),
            "glyph cluster is not a UTF-8 boundary"
        );
    }

    let mut previous = 0;
    for caret in &layout.carets {
        assert!(caret.byte <= text.len(), "caret past end");
        assert!(text.is_char_boundary(caret.byte), "caret is not a boundary");
        assert!(caret.byte >= previous, "carets must be ordered by byte");
        assert!(caret.x.is_finite());
        previous = caret.byte;
    }
    assert_eq!(layout.carets.first().map(|c| c.byte), Some(0));
    assert_eq!(layout.carets.last().map(|c| c.byte), Some(text.len()));

    // A face provider that reports "invalid face" must fail closed instead of
    // silently producing a partial mapping.
    // An empty line never requests a face (there is no run), so probe the
    // invalid-face path with a guaranteed non-empty line.
    let fail_closed_text = if text.is_empty() {
        "A".to_string()
    } else {
        text.clone()
    };
    let fail_closed = shape_text_by_cluster_with_direction_and_faces(
        &fail_closed_text,
        px,
        direction,
        |_cluster| Some(0u16),
        |_face| None,
    );
    assert!(fail_closed.is_none(), "missing face must fail closed");
}

// ---------------------------------------------------------------------------
// 3. Font parsing boundary
// ---------------------------------------------------------------------------

/// Feed arbitrary bytes and truncated halves of real fixtures to the parser,
/// rasterizer and geometry pass. All entry points must stay panic-free.
pub fn font_parse(data: &[u8]) {
    let mut rng = Rng::new(data);
    let mut raw = data.to_vec();
    if raw.len() > 4096 {
        raw.truncate(4096);
    }
    probe_font_bytes(&raw, &mut rng);

    let fixture = if rng.next_u32() & 1 == 0 {
        DEJAVU_SANS
    } else {
        DEJAVU_TTC
    };
    if !fixture.is_empty() {
        let cut = rng.index(fixture.len());
        probe_font_bytes(&fixture[..cut], &mut rng);
    }
}

fn probe_font_bytes(bytes: &[u8], rng: &mut Rng) {
    let supported = is_supported_font_data(bytes);
    let chars = ['A', 'g', '0', 'é', '中', '\u{1F600}', '\u{0301}', '\0'];
    for _ in 0..4 {
        let ch = chars[rng.index(chars.len())];
        let px = pick_f32(rng, &[2.0, 4.0, 8.0, 12.0, 24.0, 48.0]);
        let _ = glyph_id_of(bytes, ch);
        if let Some(advance) = glyph_advance_px(bytes, ch, px) {
            assert!(advance.is_finite() && advance >= 0.0);
        }
        if let Some(geometry) = glyph_geometry(bytes, ch, px) {
            assert!(geometry.advance.is_finite() && geometry.advance >= 0.0);
            assert!(geometry.lines.len() <= 1_000_000);
        }
        if let Some(bitmap) = rasterize_glyph(bytes, ch, px) {
            assert!(
                bitmap.width <= MAX_GLYPH_DIM && bitmap.height <= MAX_GLYPH_DIM,
                "rasterizer exceeded the documented glyph dimension cap"
            );
        }
    }
    if !supported {
        // Unsupported data must simply yield no glyph, never panic.
        let _ = rasterize_glyph(bytes, 'A', 16.0);
        let _ = glyph_geometry(bytes, 'A', 16.0);
    }
}

// ---------------------------------------------------------------------------
// 4. Layout constraints (flex / grid)
// ---------------------------------------------------------------------------

const CHILD_IDS: [&str; 8] = ["c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7"];

fn scalar(rng: &mut Rng, hostile: bool) -> f32 {
    if hostile {
        match rng.below(6) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            _ => pick_f32(rng, &[0.0, 1.0, -3.0, 8.0, 64.0]),
        }
    } else {
        pick_f32(rng, &[0.0, 2.0, 4.0, 8.0, 16.0, 32.0, 100.0])
    }
}

fn dimension(rng: &mut Rng, hostile: bool) -> Dimension {
    match rng.below(4) {
        0 => Dimension::Auto,
        1 => Dimension::Px(scalar(rng, hostile)),
        2 => Dimension::Flex(scalar(rng, hostile)),
        _ => Dimension::Percent(scalar(rng, hostile)),
    }
}

fn flex_item(rng: &mut Rng, hostile: bool) -> FlexItem {
    FlexItem {
        width: dimension(rng, hostile),
        height: dimension(rng, hostile),
        basis: dimension(rng, hostile),
        shrink: scalar(rng, hostile),
        margin: Edges {
            top: scalar(rng, hostile),
            right: scalar(rng, hostile),
            bottom: scalar(rng, hostile),
            left: scalar(rng, hostile),
        },
        aspect_ratio: if rng.next_u32() & 1 == 0 {
            Some(scalar(rng, hostile))
        } else {
            None
        },
        min_width: dimension(rng, hostile),
        max_width: dimension(rng, hostile),
        min_height: dimension(rng, hostile),
        max_height: dimension(rng, hostile),
        ..FlexItem::NO_LIMITS
    }
}

fn edges(rng: &mut Rng, hostile: bool) -> Edges {
    Edges {
        top: scalar(rng, hostile),
        right: scalar(rng, hostile),
        bottom: scalar(rng, hostile),
        left: scalar(rng, hostile),
    }
}

fn finite_track(rng: &mut Rng) -> GridTrack {
    match rng.below(4) {
        0 => GridTrack::Auto,
        1 => GridTrack::Fixed(pick_f32(rng, &[1.0, 8.0, 16.0, 40.0, 120.0])),
        2 => GridTrack::Fraction(pick_f32(rng, &[0.5, 1.0, 2.0])),
        _ => {
            let min = pick_f32(rng, &[0.0, 4.0, 12.0]);
            let max = min + pick_f32(rng, &[0.0, 8.0, 64.0]);
            GridTrack::MinMax { min, max }
        }
    }
}

/// Stress flex and grid measurement with hostile (and occasionally finite)
/// constraint combinations. Finite inputs must yield finite geometry.
pub fn layout_constraints(data: &[u8]) {
    let mut rng = Rng::new(data);
    let hostile = rng.next_u32() & 1 == 0;
    let metrics = HarnessMetrics;
    let mut cache = LayoutCache::new();

    let viewport = if hostile && rng.next_u32() & 1 == 0 {
        Size::new(scalar(&mut rng, true), scalar(&mut rng, true))
    } else {
        Size::new(
            pick_f32(&mut rng, &[0.0, 1.0, 200.0, 320.0, 1024.0]),
            pick_f32(&mut rng, &[0.0, 1.0, 100.0, 200.0, 768.0]),
        )
    };

    let axis = if rng.next_u32() & 1 == 0 {
        Axis::Horizontal
    } else {
        Axis::Vertical
    };
    let mut root = Flex::new("root", axis)
        .gap(scalar(&mut rng, hostile))
        .padding(edges(&mut rng, hostile))
        .align(Align::Start)
        .justify(Justify::Start);
    if rng.next_u32() & 1 == 0 {
        root = root.wrap(true);
    }
    let child_count = rng.index(6);
    for id in CHILD_IDS.iter().take(child_count) {
        let size = Size::new(scalar(&mut rng, hostile), scalar(&mut rng, hostile));
        let item = flex_item(&mut rng, hostile);
        root = root.push(Box::new(FixedBox::new(id, size).with_item(item)));
    }
    let _ = layout_tree(&mut root, viewport, &metrics, &mut cache);
    if !hostile && viewport.w.is_finite() && viewport.h.is_finite() {
        let mut rects = Vec::new();
        collect_rects(&root, &mut rects);
        for rect in rects {
            assert_rect_finite("flex", rect);
        }
    }

    // Grid: tracks are kept finite even in "hostile" mode because the point is
    // constraint interaction, not NaN propagation (covered by the flex branch).
    let cols = (0..(1 + rng.index(4)))
        .map(|_| finite_track(&mut rng))
        .collect::<Vec<_>>();
    let rows = (0..(1 + rng.index(4)))
        .map(|_| finite_track(&mut rng))
        .collect::<Vec<_>>();
    let mut grid = Grid::new("grid", cols, rows)
        .gap(scalar(&mut rng, hostile), scalar(&mut rng, hostile))
        .padding(edges(&mut rng, hostile));
    let grid_children = rng.index(5);
    for id in CHILD_IDS.iter().take(grid_children) {
        let size = Size::new(scalar(&mut rng, hostile), scalar(&mut rng, hostile));
        if let Some(children) = grid.children_mut() {
            children.push(Box::new(FixedBox::new(id, size)));
        }
    }
    if grid_children > 0 {
        let _ = grid.place(CHILD_IDS[0], 0..1, 0..1);
    }
    if grid_children > 1 {
        // Empty range: must be rejected, not panic.
        let empty = rng.below(4);
        let _ = grid.place(CHILD_IDS[1], empty..empty, 0..1);
    }
    let _ = layout_tree(&mut grid, viewport, &metrics, &mut cache);
    if !hostile && viewport.w.is_finite() && viewport.h.is_finite() {
        let mut rects = Vec::new();
        collect_rects(&grid, &mut rects);
        for rect in rects {
            assert_rect_finite("grid", rect);
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Event sequences
// ---------------------------------------------------------------------------

fn key_of(rng: &mut Rng) -> Key {
    match rng.below(19) {
        0 => Key::Char('a'),
        1 => Key::Char(' '),
        2 => Key::Enter,
        3 => Key::Escape,
        4 => Key::Backspace,
        5 => Key::Tab,
        6 => Key::Delete,
        7 => Key::Up,
        8 => Key::Down,
        9 => Key::Left,
        10 => Key::Right,
        11 => Key::Home,
        12 => Key::End,
        13 => Key::PageUp,
        14 => Key::PageDown,
        15 => Key::Function(1 + rng.below(24) as u8),
        _ => Key::Unknown,
    }
}

fn button_of(rng: &mut Rng) -> MouseButton {
    match rng.below(3) {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        _ => MouseButton::Middle,
    }
}

fn pos_of(rng: &mut Rng) -> Pos {
    Pos::new(rng.below(400) as f32 - 20.0, rng.below(300) as f32 - 20.0)
}

fn next_event(rng: &mut Rng, data: &[u8]) -> UiEvent {
    let modifiers = Modifiers {
        shift: rng.next_u32() & 1 == 0,
        ctrl: rng.next_u32() & 1 == 0,
        alt: rng.next_u32() & 1 == 0,
    };
    match rng.below(18) {
        0 => UiEvent::Key {
            key: key_of(rng),
            modifiers,
        },
        1 => UiEvent::KeyRepeat {
            key: key_of(rng),
            modifiers,
        },
        2 => UiEvent::KeyUp {
            key: key_of(rng),
            modifiers,
        },
        3 => UiEvent::Text(text_of(data, 16)),
        4 => UiEvent::MouseDown {
            pos: pos_of(rng),
            button: button_of(rng),
            modifiers,
        },
        5 => UiEvent::MouseUp {
            pos: pos_of(rng),
            button: button_of(rng),
            modifiers,
        },
        6 => UiEvent::MouseMove { pos: pos_of(rng) },
        7 => UiEvent::Wheel {
            delta: rng.below(10) as f32 - 5.0,
            pos: pos_of(rng),
            mods: modifiers,
        },
        8 => UiEvent::Scroll {
            delta: ScrollDelta::new(rng.below(40) as f32 - 20.0, rng.below(40) as f32 - 20.0),
            pos: pos_of(rng),
            source: match rng.below(3) {
                0 => ScrollSource::Wheel,
                1 => ScrollSource::Trackpad,
                _ => ScrollSource::Touch,
            },
        },
        9 => UiEvent::Focus(rng.next_u32() & 1 == 0),
        10 => UiEvent::Action {
            name: "fuzz".to_string(),
            args: Json::Num(f64::from(rng.below(100))),
        },
        11 => UiEvent::SetTextSelection {
            anchor: rng.next_u32() as usize,
            focus: rng.next_u32() as usize,
        },
        12 => UiEvent::Compose(text_of(data, 8)),
        13 => UiEvent::PointerDown {
            pointer: PointerId::new(u64::from(rng.next_u32())),
            kind: PointerKind::Touch,
            pos: pos_of(rng),
            button: MouseButton::Left,
            modifiers,
        },
        14 => UiEvent::PointerMove {
            pointer: PointerId::new(1),
            kind: PointerKind::Pen,
            pos: pos_of(rng),
        },
        15 => UiEvent::PointerUp {
            pointer: PointerId::new(1),
            kind: PointerKind::Touch,
            pos: pos_of(rng),
            button: MouseButton::Left,
            modifiers,
        },
        16 => UiEvent::PointerCancel {
            pointer: PointerId::new(1),
            kind: PointerKind::Touch,
            pos: pos_of(rng),
        },
        _ => UiEvent::Tick,
    }
}

/// Replay a decoded event stream into a small `UiTree` and keep dispatching it
/// across relayouts and frame ticks.
pub fn event_sequences(data: &[u8]) {
    let metrics = HarnessMetrics;
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(Sink::new("a", true)))
            .push(Box::new(Sink::new("b", false))),
    ));
    let viewport = Size::new(320.0, 240.0);
    tree.layout(viewport, &metrics);

    let mut rng = Rng::new(data);
    let steps = 1 + rng.index(48);
    for _ in 0..steps {
        let event = next_event(&mut rng, data);
        let _ = tree.dispatch(&event);
    }

    tree.begin_frame();
    let _ = tree.tick_animations(Duration::from_millis(16));
    tree.layout(viewport, &metrics);

    assert!(tree.node_count() >= 3, "event dispatch must not drop nodes");
    for id in ["a", "b"] {
        if let Some(rect) = tree.rect_of(id) {
            assert_rect_finite(id, rect);
        }
    }
    assert!(tree.duplicate_ids().is_empty());
}

// ---------------------------------------------------------------------------
// 6. Widget reconciliation / tree updates
// ---------------------------------------------------------------------------

const SINK_IDS: [&str; 5] = ["a", "b", "x", "y", "z"];

/// Exercise incremental tree mutation (`insert_node` / `remove_node` / root
/// replacement / state migration) and assert id uniqueness and geometry.
pub fn reconcile_widget(data: &[u8]) {
    let metrics = HarnessMetrics;
    let viewport = Size::new(320.0, 200.0);
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(Sink::new("a", true)))
            .push(Box::new(Sink::new("b", false))),
    ));
    tree.layout(viewport, &metrics);

    let mut rng = Rng::new(data);
    let steps = 1 + rng.index(40);
    for _ in 0..steps {
        match rng.below(8) {
            0 => {
                let available = ["x", "y", "z"]
                    .into_iter()
                    .filter(|id| tree.find(id).is_none())
                    .collect::<Vec<_>>();
                if !available.is_empty() {
                    let id = available[rng.index(available.len())];
                    let index = rng.index(10);
                    assert!(
                        tree.insert_node("root", index, Box::new(Sink::new(id, false))),
                        "unique insert must succeed"
                    );
                }
            }
            1 => {
                let present = ["x", "y", "z"]
                    .into_iter()
                    .filter(|id| tree.find(id).is_some())
                    .collect::<Vec<_>>();
                if !present.is_empty() {
                    let id = present[rng.index(present.len())];
                    assert!(tree.remove_node(id), "removing a mounted node must succeed");
                }
            }
            2 => {
                let value = u64::from(rng.next_u32());
                if let Some(sink) = tree.node_as_mut::<Sink>("a") {
                    sink.state = value;
                }
                let states = tree.save_widget_states();
                let mut root = Flex::column("root");
                for id in ["a", "b"] {
                    root = root.push(Box::new(Sink::new(id, id == "a")));
                }
                // Return value reports whether focus was restored, not success.
                let _ = tree.replace_root_with_widget_states(Box::new(root), states);
                if let Some(sink) = tree.node_as_mut::<Sink>("a") {
                    assert_eq!(sink.state, value, "state must migrate across rebuild by id");
                }
            }
            3 => {
                let mut root = Flex::column("root");
                root = root.push(Box::new(Sink::new("a", true)));
                root = root.push(Box::new(Sink::new("b", false)));
                let _ = tree.replace_root(Box::new(root));
            }
            4 => {
                let _ = tree.find("root");
            }
            5 => {
                assert!(tree.duplicate_ids().is_empty(), "tree grew duplicate ids");
            }
            6 => {
                let id = SINK_IDS[rng.index(SINK_IDS.len())];
                tree.invalidate(id);
            }
            _ => {
                let _ = tree.node_count();
            }
        }

        tree.layout(viewport, &metrics);
        assert!(tree.find("root").is_some(), "root disappeared");
        assert!(
            tree.duplicate_ids().is_empty(),
            "insert/replace must reject duplicate ids"
        );
        for id in SINK_IDS {
            if let Some(rect) = tree.rect_of(id) {
                assert_rect_finite(id, rect);
            }
        }
    }

    // A duplicate subtree insert must be rejected rather than corrupt the index.
    // Keep this probe rare so libFuzzer still explores it while smoke output
    // stays quiet (the production path logs rejected duplicates to stderr).
    if data.is_empty() {
        assert!(
            !tree.insert_node("root", 0, Box::new(Sink::new("a", false))),
            "duplicate id insert must be rejected"
        );
    }
}

// ---------------------------------------------------------------------------
// 7. PNG decoding
// ---------------------------------------------------------------------------

/// Decode arbitrary bytes through [`Image::from_png`].
///
/// Successful decodes must stay inside the documented image limits and produce
/// finite geometry. Invalid or truncated inputs must return `Err`, never panic.
pub fn png_decode(data: &[u8]) {
    // Caps fuzz throughput without weakening the production decoder limits;
    // the largest valid PNG generated by the smoke corpus is well below this.
    let input = &data[..data.len().min(16 * 1024)];
    match Image::from_png("fuzz.image", input) {
        Ok(mut image) => {
            let (width, height) = image.image_size();
            assert!(width > 0 && height > 0, "decoded PNG has a zero dimension");
            assert!(
                width <= MAX_IMAGE_SIDE && height <= MAX_IMAGE_SIDE,
                "decoded PNG exceeds the side limit: {width}x{height}"
            );
            let byte_len = (width as usize)
                .checked_mul(height as usize)
                .and_then(|pixels| pixels.checked_mul(4));
            assert!(
                byte_len.is_some_and(|bytes| bytes <= MAX_IMAGE_BYTES),
                "decoded PNG exceeds the byte limit: {width}x{height}"
            );

            let measured = image.measure(
                &HarnessMetrics,
                Constraints::loose(Size::new(256.0, 256.0)),
                &mut LayoutCache::new(),
            );
            assert!(
                measured.w.is_finite() && measured.h.is_finite(),
                "Image::measure produced non-finite geometry: {measured:?}"
            );
            assert!(
                measured.w >= 0.0 && measured.h >= 0.0,
                "Image::measure produced negative geometry: {measured:?}"
            );

            let semantics = image.semantics();
            assert!(semantics.exposed_to_ai, "decoded images must be exposed");
            let expected_width = width.to_string();
            let expected_height = height.to_string();
            assert!(
                semantics
                    .props
                    .iter()
                    .any(|(key, value)| key == "width" && value == &expected_width),
                "Image semantics lost its decoded width"
            );
            assert!(
                semantics
                    .props
                    .iter()
                    .any(|(key, value)| key == "height" && value == &expected_height),
                "Image semantics lost its decoded height"
            );
        }
        Err(message) => {
            assert!(!message.is_empty(), "PNG decode returned an empty error");
        }
    }
}

// ---------------------------------------------------------------------------
// 8. Terminal VT parsing, grid invariants and paste sanitization
// ---------------------------------------------------------------------------

fn assert_terminal_grid_invariants(grid: &TerminalGrid, pending: &[u8]) {
    assert!(grid.cols > 0 && grid.rows > 0, "grid must be non-empty");
    assert_eq!(
        grid.screen.len(),
        grid.rows as usize,
        "visible screen length drifted from rows"
    );
    assert!(
        grid.cursor_row < grid.rows as usize,
        "cursor row out of bounds"
    );
    assert!(
        grid.cursor_col < grid.cols as usize,
        "cursor column out of bounds"
    );
    assert!(
        grid.scroll_offset <= grid.history.len(),
        "scroll offset exceeds history length"
    );
    assert!(
        pending.len() <= 3,
        "incomplete UTF-8 tail should never exceed three bytes"
    );

    let style_count = grid.styles.len();
    assert!(
        style_count > 0,
        "style table must contain the default style"
    );
    for row in grid.screen.iter().chain(grid.history.iter()) {
        assert!(
            row.len as usize <= row.cells.len(),
            "row logical length exceeds its backing cells"
        );
        for cell in &row.cells {
            assert!(
                (cell.style as usize) < style_count,
                "cell references a style outside the table"
            );
        }
    }
    for row in &grid.screen {
        assert_eq!(
            row.cells.len(),
            grid.cols as usize,
            "visible row width drifted from grid columns"
        );
    }
}

/// Drive incremental VT parsing, UTF-8 chunking, grid reflow and paste helpers
/// over arbitrary bytes.
pub fn vt_paste(data: &[u8]) {
    let input = &data[..data.len().min(4096)];
    let mut rng = Rng::new(data);

    let cols = 1 + rng.below(80) as u16;
    let rows = 1 + rng.below(32) as u16;
    let mut grid = TerminalGrid::new(cols, rows);
    let mut vt = VtFilter::new();
    let mut pending = Vec::new();

    let mut offset = 0;
    while offset < input.len() {
        let chunk_len = (1 + rng.index(17)).min(input.len() - offset);
        feed_bytes(
            &mut vt,
            &mut pending,
            &mut grid,
            &input[offset..offset + chunk_len],
        );
        offset += chunk_len;
        assert!(
            pending.len() <= 3,
            "incomplete UTF-8 tail should never exceed three bytes"
        );
        assert_eq!(grid.screen.len(), grid.rows as usize);
        assert!(grid.cursor_row < grid.rows as usize);
        assert!(grid.cursor_col < grid.cols as usize);
        assert!(grid.scroll_offset <= grid.history.len());
    }
    if input.is_empty() {
        assert_terminal_grid_invariants(&grid, &pending);
    } else {
        grid.reflow(1 + rng.below(80) as u16);
        assert_terminal_grid_invariants(&grid, &pending);
        grid.set_rows(1 + rng.below(32) as u16);
        assert_terminal_grid_invariants(&grid, &pending);
    }

    let text = text_of(input, 4096);
    let cleaned = sanitize(&text);
    assert!(cleaned
        .chars()
        .all(|ch| { ch == '\r' || ch == '\t' || ((ch as u32) >= 0x20 && ch != '\u{007f}') }));
    assert!(!cleaned.contains('\n'), "sanitize must not leave LF");
    assert_eq!(sanitize(&cleaned), cleaned, "sanitize must be idempotent");

    let bracketed = rng.next_u32() & 1 == 0;
    let wrapped = wrap(&text, bracketed);
    if bracketed {
        assert!(wrapped.starts_with(PASTE_START));
        assert!(wrapped.ends_with(PASTE_END));
        let body = &wrapped[PASTE_START.len()..wrapped.len() - PASTE_END.len()];
        assert_eq!(body, cleaned.as_bytes());
    } else {
        assert_eq!(wrapped, cleaned.as_bytes());
    }

    let mut whole = BracketedPasteDetector::default();
    whole.feed(input);
    let mut split = BracketedPasteDetector::default();
    let mut detector_offset = 0;
    while detector_offset < input.len() {
        let chunk_len = (1 + rng.index(13)).min(input.len() - detector_offset);
        split.feed(&input[detector_offset..detector_offset + chunk_len]);
        detector_offset += chunk_len;
    }
    assert_eq!(
        split.enabled(),
        whole.enabled(),
        "chunked bracketed-paste detection disagreed with whole-buffer detection"
    );
}
