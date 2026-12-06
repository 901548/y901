//! Manual release text performance audit.
//!
//! This is intentionally ignored: wall-clock numbers are evidence, not a
//! default gate. Run it with:
//!
//! ```text
//! cargo test -p y901-widgets --features shaping --release \
//!   --test text_perf_audit -- --ignored --nocapture
//! ```
//!
//! Each case runs three times on a fresh backend and reports the fastest
//! observation, plus allocation counters. The minimum keeps single-run host
//! noise from becoming the headline number; allocation counts are
//! intentionally reported for that same observation.

#![cfg(feature = "shaping")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    cluster_boundaries, Color, Constraints, Rect, ShapedLineMetrics, Size, TextMetrics, TextStyle,
    Widget,
};
use y901_widgets::{Span, StyledText, TextArea, TextInput};

struct CountingAllocator;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            bump_allocation(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            bump_allocation(layout.size());
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !pointer.is_null() {
            bump_allocation(new_size);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }
}

fn bump_allocation(size: usize) {
    ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    ALLOC_BYTES.fetch_add(size, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default)]
struct AllocSnapshot {
    count: usize,
    bytes: usize,
}

fn reset_alloc_counters() {
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
}

fn alloc_snapshot() -> AllocSnapshot {
    AllocSnapshot {
        count: ALLOC_COUNT.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
    }
}

const AUDIT_REPETITIONS: usize = 3;

fn style() -> TextStyle {
    TextStyle::fg(Color::WHITE).size(16.0)
}

struct AuditMetrics<'a> {
    backend: &'a SoftBackend,
    shaped_line_calls: Cell<usize>,
    measure_text_calls: Cell<usize>,
    caret_x_calls: Cell<usize>,
    caret_offset_calls: Cell<usize>,
}

impl<'a> AuditMetrics<'a> {
    fn new(backend: &'a SoftBackend) -> Self {
        Self {
            backend,
            shaped_line_calls: Cell::new(0),
            measure_text_calls: Cell::new(0),
            caret_x_calls: Cell::new(0),
            caret_offset_calls: Cell::new(0),
        }
    }
}

impl TextMetrics for AuditMetrics<'_> {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.measure_text_calls
            .set(self.measure_text_calls.get() + 1);
        self.backend.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.shaped_line_calls.set(self.shaped_line_calls.get() + 1);
        self.backend.shaped_line(text, style)
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        self.caret_x_calls.set(self.caret_x_calls.get() + 1);
        self.backend.caret_x(text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        self.caret_offset_calls
            .set(self.caret_offset_calls.get() + 1);
        self.backend.caret_offset(text, x, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        self.backend.line_height(style)
    }

    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        self.backend.ink_bounds(style)
    }

    fn scale(&self) -> f32 {
        self.backend.scale()
    }
}

fn backend() -> SoftBackend {
    let (cw, ch) = y901_render::cell_metrics_for(16.0);
    let cell = Size::new(cw, ch);
    let mut engine = MyFontEngine::new(
        y901_render::load_font(&y901_render::default_test_font_path()).expect("test font"),
        16.0,
        cell,
    )
    .expect("font engine");
    for path in y901_render::platform_fallback_paths() {
        if let Ok(data) = y901_render::load_font(&path) {
            engine.push_fallback(data);
        }
    }
    SoftBackend::new_headless(4096, 4096, Box::new(engine), cell).expect("soft backend")
}

fn arabic_text(chars: usize) -> String {
    "مرحبا ".chars().cycle().take(chars).collect()
}

fn mixed_bidi_text(chars: usize) -> String {
    const ATOMS: &[&str] = &[
        "abc ",
        "مرحبا",
        "שלום",
        "👨‍👩‍👧‍👦",
        "👍🏽",
        " xyz ",
        "中文",
        "，",
        "。",
        "1️⃣",
    ];
    let mut text = String::new();
    let mut index = 0usize;
    while text.chars().count() < chars {
        text.push_str(ATOMS[index % ATOMS.len()]);
        index += 1;
    }
    let boundaries = cluster_boundaries(&text);
    let end = boundaries
        .into_iter()
        .take_while(|offset| text[..*offset].chars().count() <= chars)
        .last()
        .unwrap_or(0);
    text.truncate(end);
    while text.chars().count() < chars {
        text.push('x');
    }
    text
}

#[derive(Clone, Copy, Debug)]
struct Observation {
    elapsed_us: f64,
    shaped_line_calls: usize,
    measure_text_calls: usize,
    caret_x_calls: usize,
    caret_offset_calls: usize,
    allocs: AllocSnapshot,
}

impl Observation {
    fn new(elapsed_us: f64, metrics: &AuditMetrics<'_>, allocs: AllocSnapshot) -> Self {
        Self {
            elapsed_us,
            shaped_line_calls: metrics.shaped_line_calls.get(),
            measure_text_calls: metrics.measure_text_calls.get(),
            caret_x_calls: metrics.caret_x_calls.get(),
            caret_offset_calls: metrics.caret_offset_calls.get(),
            allocs,
        }
    }
}

fn report(case: &str, chars: usize, samples: &[Observation]) {
    let fastest = samples
        .iter()
        .min_by(|left, right| left.elapsed_us.total_cmp(&right.elapsed_us))
        .copied()
        .expect("audit must run at least once");
    let mut sorted = samples.to_vec();
    sorted.sort_by(|left, right| left.elapsed_us.total_cmp(&right.elapsed_us));
    let p50 = sorted[sorted.len() / 2];
    println!(
        concat!(
            "{{\"case\":\"{}\",\"chars\":{},\"elapsed_us\":{:.3},",
            "\"ns_per_char\":{:.3},\"shaped_line_calls\":{},",
            "\"measure_text_calls\":{},\"caret_x_calls\":{},",
            "\"caret_offset_calls\":{},\"alloc_count\":{},",
            "\"alloc_bytes\":{},\"alloc_bytes_per_char\":{:.3},",
            "\"layout_passes\":{},\"repetitions\":{},",
            "\"aggregation\":\"min\",\"p50_us\":{:.3},",
            "\"p50_ns_per_char\":{:.3}}}"
        ),
        case,
        chars,
        fastest.elapsed_us,
        fastest.elapsed_us * 1000.0 / chars as f64,
        fastest.shaped_line_calls,
        fastest.measure_text_calls,
        fastest.caret_x_calls,
        fastest.caret_offset_calls,
        fastest.allocs.count,
        fastest.allocs.bytes,
        fastest.allocs.bytes as f64 / chars as f64,
        1,
        samples.len(),
        p50.elapsed_us,
        p50.elapsed_us * 1000.0 / chars as f64,
    );
}

fn measure_widget(backend: &SoftBackend, width: f32, widget: &mut dyn Widget) -> Observation {
    let metrics = AuditMetrics::new(backend);
    let mut cache = LayoutCache::new();
    reset_alloc_counters();
    let started = Instant::now();
    widget.measure(
        &metrics,
        Constraints::loose(Size::new(width, 1_000_000.0)),
        &mut cache,
    );
    widget.arrange(
        Rect::new(0.0, 0.0, width, 1_000_000.0),
        &metrics,
        &mut cache,
    );
    let elapsed_us = started.elapsed().as_secs_f64() * 1_000_000.0;
    let allocs = alloc_snapshot();
    Observation::new(elapsed_us, &metrics, allocs)
}

#[test]
#[ignore = "manual release performance audit"]
fn text_perf_audit_sizes() {
    for chars in [1_000usize, 4_000, 16_000] {
        let style = style();
        let mut shaped_samples = Vec::new();
        let mut input_samples = Vec::new();
        let mut area_samples = Vec::new();
        let mut rich_samples = Vec::new();

        for _ in 0..AUDIT_REPETITIONS {
            let text = arabic_text(chars);

            let backend_direct = backend();
            let metrics = AuditMetrics::new(&backend_direct);
            reset_alloc_counters();
            let started = Instant::now();
            let line = metrics
                .shaped_line(&text, &style)
                .expect("Arabic text must use shaping");
            let elapsed_us = started.elapsed().as_secs_f64() * 1_000_000.0;
            let allocs = alloc_snapshot();
            assert!(line.width > 0.0);
            shaped_samples.push(Observation::new(elapsed_us, &metrics, allocs));

            // A fresh backend per case prevents the previous case from
            // warming the full-line shaped-layout cache.
            let backend_input = backend();
            let mut input = TextInput::new(format!("audit.input.{chars}")).with_text(&text);
            input_samples.push(measure_widget(&backend_input, 4096.0, &mut input));

            let backend_area = backend();
            let mut area = TextArea::new(format!("audit.area.{chars}"))
                .with_text(&text)
                .wrap(true);
            area_samples.push(measure_widget(&backend_area, 320.0, &mut area));

            let backend_rich = backend();
            let mut rich = StyledText::new(format!("audit.rich.{chars}"));
            rich.push_paragraph(vec![Span::new(&text)]);
            rich_samples.push(measure_widget(&backend_rich, 320.0, &mut rich));
        }

        report(&format!("shaped_line_{chars}"), chars, &shaped_samples);
        report(&format!("text_input_{chars}"), chars, &input_samples);
        report(&format!("text_area_{chars}"), chars, &area_samples);
        report(&format!("rich_text_{chars}"), chars, &rich_samples);
    }
}

#[test]
fn mixed_bidi_fallback_scaling_guard() {
    let style = style();
    const SHORT_CHARS: usize = 2_000;
    const LONG_CHARS: usize = 8_000;

    let short_text = mixed_bidi_text(SHORT_CHARS);
    let long_text = mixed_bidi_text(LONG_CHARS);
    assert_eq!(short_text.chars().count(), SHORT_CHARS);
    assert_eq!(long_text.chars().count(), LONG_CHARS);

    let short_backend = backend();
    let short_shape = short_backend
        .shaped_line(&short_text, &style)
        .expect("mixed bidi must use shaping");
    assert!(
        short_shape
            .carets
            .windows(2)
            .any(|pair| pair[1].x + 0.01 < pair[0].x),
        "short case must be non-monotonic and therefore use exact fallback"
    );
    let mut short_area = TextArea::new("scale.mixed.short")
        .with_text(&short_text)
        .wrap(true);
    let short = measure_widget(&short_backend, 320.0, &mut short_area);

    let long_backend = backend();
    let long_shape = long_backend
        .shaped_line(&long_text, &style)
        .expect("mixed bidi must use shaping");
    assert!(
        long_shape
            .carets
            .windows(2)
            .any(|pair| pair[1].x + 0.01 < pair[0].x),
        "long case must be non-monotonic and therefore use exact fallback"
    );
    let mut long_area = TextArea::new("scale.mixed.long")
        .with_text(&long_text)
        .wrap(true);
    let long = measure_widget(&long_backend, 320.0, &mut long_area);

    assert!(
        long.shaped_line_calls > short.shaped_line_calls,
        "守卫必须实际覆盖 shaping 调用"
    );
    assert!(
        long.shaped_line_calls <= short.shaped_line_calls * 5 + 8,
        "mixed-bidi 精确回退 shaped_line 调用超线性：2k={} 8k={}",
        short.shaped_line_calls,
        long.shaped_line_calls
    );
    assert!(
        long.allocs.count <= short.allocs.count * 5 + 64,
        "mixed-bidi 精确回退分配次数超线性：2k={} 8k={}",
        short.allocs.count,
        long.allocs.count
    );
    assert!(
        long.allocs.bytes <= short.allocs.bytes * 5 + 65_536,
        "mixed-bidi 精确回退分配字节超线性：2k={} 8k={}",
        short.allocs.bytes,
        long.allocs.bytes
    );

    println!(
        concat!(
            "{{\"case\":\"mixed_bidi_fallback_scaling\",",
            "\"short_chars\":{},\"long_chars\":{},",
            "\"short_shaped_line_calls\":{},\"long_shaped_line_calls\":{},",
            "\"short_alloc_count\":{},\"long_alloc_count\":{},",
            "\"short_alloc_bytes\":{},\"long_alloc_bytes\":{},",
            "\"short_visual_lines\":{},\"long_visual_lines\":{}}}"
        ),
        SHORT_CHARS,
        LONG_CHARS,
        short.shaped_line_calls,
        long.shaped_line_calls,
        short.allocs.count,
        long.allocs.count,
        short.allocs.bytes,
        long.allocs.bytes,
        short_area.visual_line_count(),
        long_area.visual_line_count(),
    );
}
