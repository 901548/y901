//! 软后端**按字号文本绘制**的墙钟基准（`#[ignore]`，不进默认门禁计数）。
//!
//! Web 端用 `proportional_text(true)` + `TextStyle::size(..)`，因此实际走
//! `SoftBackend::draw_text_sized`，而不是默认字号的 cell 路径。这个用例把
//! "整屏文字重绘"的成本固定下来，供裁剪/字形贴图优化做 A/B：
//!
//! ```text
//! cargo test -p y901-render --release --test soft_text_perf -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::{Color, Pos, Rect, RenderCtx, Size, TextStyle};

const W: u32 = 800;
const H: u32 = 600;
const ROWS: usize = 38;
const LINE: &str = "Y901 zero-C GUI 0123456789 the quick brown fox jumps over the lazy dog";
#[cfg(feature = "shaping")]
const SHAPED_LINE: &str = "مرحبا بالعالم שלום עולם 0123456789 hello world مرحبا بالعالم שלום";

fn backend() -> SoftBackend {
    let px = 15.0;
    let (cw, ch) = y901_render::cell_metrics_for(px);
    let cell = Size::new(cw, ch);
    let engine = MyFontEngine::new(
        y901_render::load_font(&y901_render::default_test_font_path()).expect("font"),
        px,
        cell,
    )
    .expect("engine");
    let mut soft = SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft");
    soft.set_proportional_text(true);
    soft
}

fn draw_frame_with(soft: &mut SoftBackend, line: &str, clip: bool) {
    soft.clear();
    let style = TextStyle::fg(Color::WHITE).size(15.0);
    if clip {
        soft.push_clip(Rect::new(4.0, 2.0, (W - 8) as f32, (H - 4) as f32));
    }
    for row in 0..ROWS {
        let y = 4.0 + row as f32 * 15.5;
        for col in 0..3 {
            soft.draw_text(Pos::new(6.0 + col as f32 * 262.0, y), line, &style);
        }
    }
    if clip {
        soft.pop_clip();
    }
}

fn bench_line(name: &str, line: &str, clip: bool, rounds: usize, per_round: u32) {
    let mut soft = backend();
    // 预热：把用到的字形全部光栅化进图集。
    draw_frame_with(&mut soft, line, clip);
    draw_frame_with(&mut soft, line, clip);

    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t = Instant::now();
        for _ in 0..per_round {
            draw_frame_with(&mut soft, line, clip);
        }
        samples.push(t.elapsed() / per_round);
    }
    samples.sort();
    let best = samples[0];
    let median = samples[samples.len() / 2];
    eprintln!(
        "[soft-text-perf] {name}: 1 frame = {:.3}ms (best) / {:.3}ms (median), {} glyph draws",
        best.as_secs_f64() * 1e3,
        median.as_secs_f64() * 1e3,
        ROWS * 3,
    );
    assert!(best > Duration::ZERO, "{name} 应产生可测的绘制时间");
}

fn bench(name: &str, clip: bool) {
    bench_line(name, LINE, clip, 9, 20);
}

#[test]
#[ignore = "基准：--ignored --nocapture"]
fn sized_text_full_frame_without_clip() {
    bench("no clip", false);
}

#[test]
#[ignore = "基准：--ignored --nocapture"]
fn sized_text_full_frame_with_clip() {
    bench("clip", true);
}

#[cfg(feature = "shaping")]
#[test]
#[ignore = "基准：--features shaping --ignored --nocapture"]
fn shaped_text_full_frame_without_clip() {
    bench_line("shaped no clip", SHAPED_LINE, false, 7, 5);
}

#[cfg(feature = "shaping")]
#[test]
#[ignore = "基准：--features shaping --ignored --nocapture"]
fn shaped_text_full_frame_with_clip() {
    bench_line("shaped clip", SHAPED_LINE, true, 7, 5);
}

#[cfg(feature = "shaping")]
#[test]
#[ignore = "基准：--features shaping --ignored --nocapture"]
fn shaped_text_repeated_measure() {
    use y901_ui::TextMetrics;

    let soft = backend();
    let style = TextStyle::fg(Color::WHITE).size(15.0);
    let mut samples = Vec::with_capacity(7);
    for _ in 0..7 {
        let t = Instant::now();
        for _ in 0..500 {
            std::hint::black_box(soft.measure_text(SHAPED_LINE, &style));
        }
        samples.push(t.elapsed() / 500);
    }
    samples.sort();
    eprintln!(
        "[soft-text-perf] shaped measure: 1 call = {:.3}us (best) / {:.3}us (median)",
        samples[0].as_secs_f64() * 1e6,
        samples[samples.len() / 2].as_secs_f64() * 1e6,
    );
    assert!(samples[0] > Duration::ZERO);
}
