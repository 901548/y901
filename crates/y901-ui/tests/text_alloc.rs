//! Text-path allocation guard.
//!
//! This is a separate test binary because installing a counting
//! `#[global_allocator]` would distort timing measurements in benchmark
//! binaries. Counters are thread-local, so the tests remain safe under the
//! default parallel test runner.
//!
//! The two contracts are:
//! - `RenderCtx::draw_char` must not allocate (terminals draw one char per
//!   cell and would otherwise allocate thousands of `String`s per frame);
//! - wrapped text layout allocation growth must stay linear in input size.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            bump(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            bump(layout.size());
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !pointer.is_null() {
            bump(new_size);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn bump(size: usize) {
    let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
    let _ = BYTES.try_with(|bytes| bytes.set(bytes.get() + size));
}

#[derive(Clone, Copy, Debug, Default)]
struct AllocSnapshot {
    count: usize,
    bytes: usize,
}

fn take_allocs() -> AllocSnapshot {
    AllocSnapshot {
        count: ALLOCS.with(|count| count.replace(0)),
        bytes: BYTES.with(|bytes| bytes.replace(0)),
    }
}

use y901_ui::{Color, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle};

#[derive(Default)]
struct NoAllocSink {
    draws: usize,
}

impl TextMetrics for NoAllocSink {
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

impl RenderCtx for NoAllocSink {
    fn size(&self) -> Size {
        Size::new(640.0, 384.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.draws += 1;
        self.measure_text(text, style).w
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

/// `draw_char` default implementation: 80x24 cells, mixed scalar widths.
#[test]
fn draw_char_does_not_allocate() {
    let style = TextStyle::default();
    let pos = Pos::new(0.0, 0.0);
    let chars = ['M', '中', '😀', ' '];
    let mut sink = NoAllocSink::default();

    // Exercise the path once before measurement so the thread-local counters
    // and any lazy test-harness state are initialized.
    for ch in chars {
        sink.draw_char(pos, ch, &style);
    }
    let _ = take_allocs();

    const ROWS: usize = 24;
    const COLS: usize = 80;
    for _ in 0..ROWS {
        for ch in chars {
            for _ in 0..(COLS / chars.len()) {
                let _ = sink.draw_char(pos, ch, &style);
            }
        }
    }

    let allocs = take_allocs();
    assert!(
        sink.draws >= ROWS * COLS,
        "the measured path must draw at least one full 80x24 screen"
    );
    assert_eq!(
        allocs.count, 0,
        "RenderCtx::draw_char must be allocation-free; observed {} allocations / {} bytes",
        allocs.count, allocs.bytes
    );
    println!(
        "{{\"case\":\"draw_char_80x24\",\"draws\":{},\"alloc_count\":{},\"alloc_bytes\":{}}}",
        sink.draws, allocs.count, allocs.bytes
    );
}

struct LayoutMetrics {
    measure_calls: Cell<usize>,
}

impl LayoutMetrics {
    fn new() -> Self {
        Self {
            measure_calls: Cell::new(0),
        }
    }
}

impl TextMetrics for LayoutMetrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        self.measure_calls
            .set(self.measure_calls.get().saturating_add(1));
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

fn wrapped_text(chars: usize) -> String {
    const ATOM: &str = "alpha bravo charlie delta ";
    let mut text = String::with_capacity(chars);
    while text.len() < chars {
        text.push_str(ATOM);
    }
    text.truncate(chars);
    text
}

#[derive(Clone, Copy, Debug)]
struct LayoutObservation {
    allocs: AllocSnapshot,
    measure_calls: usize,
    line_count: usize,
}

fn measure_wrapped(
    metrics: &LayoutMetrics,
    text: &str,
    style: &TextStyle,
    width: f32,
) -> LayoutObservation {
    let size = metrics.measure_with(text, style, width);
    let allocs = take_allocs();
    LayoutObservation {
        allocs,
        measure_calls: metrics.measure_calls.replace(0),
        line_count: (size.h / metrics.line_height(style)).round() as usize,
    }
}

/// Wrapped layout may allocate line storage, but allocation and measure-call
/// growth must remain linear with input size.
#[test]
fn wrapped_text_layout_allocation_growth_is_linear() {
    const SHORT_CHARS: usize = 2_000;
    const LONG_CHARS: usize = 8_000;
    const WIDTH: f32 = 320.0;

    let style = TextStyle::default();
    let short_text = wrapped_text(SHORT_CHARS);
    let long_text = wrapped_text(LONG_CHARS);
    let metrics = LayoutMetrics::new();

    // Warm up the code path, then reset before the measured run.
    let _ = metrics.measure_with(&short_text, &style, WIDTH);
    let _ = take_allocs();
    metrics.measure_calls.set(0);

    let short = measure_wrapped(&metrics, &short_text, &style, WIDTH);
    let long = measure_wrapped(&metrics, &long_text, &style, WIDTH);

    assert!(
        short.allocs.count > 0,
        "the allocation counter must observe wrapped line storage"
    );
    assert!(
        long.line_count >= short.line_count * 3,
        "test fixture must grow across many wrapped lines"
    );
    assert!(
        long.allocs.count <= short.allocs.count * 5 + 16,
        "wrapped layout allocations grew super-linearly: short={} long={}",
        short.allocs.count,
        long.allocs.count
    );
    assert!(
        long.allocs.bytes <= short.allocs.bytes * 5 + 65_536,
        "wrapped layout allocation bytes grew super-linearly: short={} long={}",
        short.allocs.bytes,
        long.allocs.bytes
    );
    assert!(
        long.measure_calls <= short.measure_calls * 5 + 16,
        "wrapped layout measurement calls grew super-linearly: short={} long={}",
        short.measure_calls,
        long.measure_calls
    );

    println!(
        concat!(
            "{{\"case\":\"wrapped_text_layout\",\"short_chars\":{},\"long_chars\":{},",
            "\"short_lines\":{},\"long_lines\":{},",
            "\"short_alloc_count\":{},\"long_alloc_count\":{},",
            "\"short_alloc_bytes\":{},\"long_alloc_bytes\":{},",
            "\"short_measure_calls\":{},\"long_measure_calls\":{}}}"
        ),
        SHORT_CHARS,
        LONG_CHARS,
        short.line_count,
        long.line_count,
        short.allocs.count,
        long.allocs.count,
        short.allocs.bytes,
        long.allocs.bytes,
        short.measure_calls,
        long.measure_calls
    );
}
