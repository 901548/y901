//! 软后端文本绘制墙钟基准（`#[ignore]`，由 `scripts/perf-shaping.ps1` 门禁）。
//!
//! 覆盖 800×600、15px 比例字体、38 行 × 3 段：
//! - sized：浅色拉丁文本，走逐字符 `draw_text_sized` 路径；
//! - shaped：阿拉伯文 + 希伯来文 + 拉丁文 + 数字混合串，走 rustybuzz/Bidi 路径；
//! - repeated measure：同一 shaped 混合串的重复 `measure_text`（热布局缓存）。
//!
//! 每个场景输出一行稳定 JSON，供脚本做结构门禁与 p95 预算：
//!
//! ```text
//! SHAPED_TEXT_PERF_JSON={"schemaVersion":1,...}
//! ```
//!
//! 手工运行：
//!
//! ```text
//! cargo test -p y901-render --release --features shaping --test soft_text_perf -- --ignored --nocapture --test-threads=1
//! ```
//!
//! 轮次可通过 `Y901_SHAPED_ROUNDS`、`Y901_SHAPED_PER_ROUND`、
//! `Y901_SIZED_ROUNDS`、`Y901_SIZED_PER_ROUND` 与
//! `Y901_SHAPED_MEASURE_PER_ROUND` 覆盖；`perf-shaping.ps1 -Quick` 会设置小值。

use std::time::Instant;

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::{Color, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle};

const W: u32 = 800;
const H: u32 = 600;
const ROWS: usize = 38;
const CELLS_PER_ROW: usize = 3;
const TEXT_DRAWS_PER_FRAME: usize = ROWS * CELLS_PER_ROW;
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

fn env_positive_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(raw) => {
            let value: usize = raw
                .parse()
                .unwrap_or_else(|_| panic!("{name}={raw:?} 不是正整数"));
            assert!(value > 0, "{name}=0 会让基准空跑");
            value
        }
        Err(_) => default,
    }
}

fn draw_frame_with(soft: &mut SoftBackend, line: &str, clip: bool) -> f64 {
    soft.clear();
    let style = TextStyle::fg(Color::WHITE).size(15.0);
    if clip {
        soft.push_clip(Rect::new(4.0, 2.0, (W - 8) as f32, (H - 4) as f32));
    }
    let mut advance = 0.0f64;
    for row in 0..ROWS {
        let y = 4.0 + row as f32 * 15.5;
        for col in 0..CELLS_PER_ROW {
            advance +=
                f64::from(soft.draw_text(Pos::new(6.0 + col as f32 * 262.0, y), line, &style));
        }
    }
    if clip {
        soft.pop_clip();
    }
    advance
}

fn percentile_nearest_rank(sorted: &[f64], percent: usize) -> f64 {
    assert!(!sorted.is_empty(), "percentile 不能用于空样本");
    assert!((1..=100).contains(&percent), "percentile 必须在 1..=100");
    let rank = (percent * sorted.len()).div_ceil(100);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

struct PerfSample {
    scenario: &'static str,
    unit: &'static str,
    round_us: Vec<f64>,
    draw_ops: usize,
    measure_ops: usize,
    glyphs_per_frame: usize,
    glyphs_per_measure: usize,
    glyph_scope: &'static str,
}

impl PerfSample {
    fn emit(self) {
        assert!(!self.round_us.is_empty(), "{} 没有样本", self.scenario);
        assert!(
            self.round_us
                .iter()
                .all(|value| value.is_finite() && *value > 0.0),
            "{} 含非有限或非正样本: {:?}",
            self.scenario,
            self.round_us
        );
        let mut sorted = self.round_us;
        sorted.sort_by(|a, b| a.total_cmp(b));
        let min = sorted[0];
        let median = percentile_nearest_rank(&sorted, 50);
        let p95 = percentile_nearest_rank(&sorted, 95);
        let max = sorted[sorted.len() - 1];
        assert!(
            min <= median && median <= p95 && p95 <= max,
            "{} 百分位不单调",
            self.scenario
        );
        assert!(
            self.draw_ops > 0 || self.measure_ops > 0,
            "{} 没有 draw/measure 操作",
            self.scenario
        );
        if self.draw_ops > 0 {
            assert!(self.glyphs_per_frame > 0, "{} 没有字形成本", self.scenario);
        }
        if self.measure_ops > 0 {
            assert!(
                self.glyphs_per_measure > 0,
                "{} 没有 shaped 字形",
                self.scenario
            );
        }
        eprintln!(
            "[soft-text-perf] {scenario}: p50={median:.3}{unit} p95={p95:.3}{unit} min={min:.3}{unit} max={max:.3}{unit} samples={samples} drawOps={draw_ops} glyphs/frame={glyphs_per_frame}",
            scenario = self.scenario,
            unit = if self.unit == "us_per_frame" { "us/frame" } else { "us/measure" },
            median = median,
            p95 = p95,
            min = min,
            max = max,
            samples = sorted.len(),
            draw_ops = self.draw_ops,
            glyphs_per_frame = self.glyphs_per_frame,
        );
        eprintln!(
            "SHAPED_TEXT_PERF_JSON={{\"schemaVersion\":1,\"backend\":\"soft\",\"scenario\":\"{scenario}\",\"unit\":\"{unit}\",\"samples\":{samples},\"min\":{min:.6},\"median\":{median:.6},\"p95\":{p95:.6},\"max\":{max:.6},\"drawOps\":{draw_ops},\"measureOps\":{measure_ops},\"glyphsPerFrame\":{glyphs_per_frame},\"glyphsPerMeasure\":{glyphs_per_measure},\"glyphScope\":\"{glyph_scope}\",\"status\":\"pass\"}}",
            scenario = self.scenario,
            unit = self.unit,
            samples = sorted.len(),
            min = min,
            median = median,
            p95 = p95,
            max = max,
            draw_ops = self.draw_ops,
            measure_ops = self.measure_ops,
            glyphs_per_frame = self.glyphs_per_frame,
            glyphs_per_measure = self.glyphs_per_measure,
            glyph_scope = self.glyph_scope,
        );
    }
}

fn bench_draw(
    scenario: &'static str,
    line: &str,
    clip: bool,
    rounds: usize,
    per_round: usize,
    glyphs_per_frame: usize,
    glyph_scope: &'static str,
) {
    assert!(rounds > 0 && per_round > 0, "基准轮次不能为 0");
    let mut soft = backend();
    for _ in 0..2 {
        let advance = draw_frame_with(&mut soft, line, clip);
        assert!(advance > 0.0, "{scenario}: 预热没有产生文本推进");
    }

    if y901_render::text::needs_shaping(line) {
        let style = TextStyle::fg(Color::WHITE).size(15.0);
        let shaped = soft
            .shaped_line(line, &style)
            .expect("shaped 场景预热后必须命中 shaped 布局缓存");
        assert!(shaped.width > 0.0, "{scenario}: shaped 宽度必须 > 0");
        assert!(
            !shaped.carets.is_empty(),
            "{scenario}: shaped 光标表不能为空"
        );
    }

    let mut round_us = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let started = Instant::now();
        for _ in 0..per_round {
            std::hint::black_box(draw_frame_with(&mut soft, line, clip));
        }
        round_us.push(started.elapsed().as_secs_f64() * 1e6 / per_round as f64);
    }

    PerfSample {
        scenario,
        unit: "us_per_frame",
        round_us,
        draw_ops: TEXT_DRAWS_PER_FRAME,
        measure_ops: 0,
        glyphs_per_frame,
        glyphs_per_measure: 0,
        glyph_scope,
    }
    .emit();
}

#[cfg(feature = "shaping")]
fn shaped_glyph_count(soft: &SoftBackend, text: &str, px: f32) -> usize {
    assert!(
        y901_render::text::needs_shaping(text),
        "Bidi 混合串必须被判定为需要 shaping"
    );
    let engine = soft.font_engine();
    let layout = y901_render::text::shape_text_by_cluster(
        text,
        px,
        |cluster| engine.face_for_cluster(cluster),
        |face| engine.font_data_for(face),
    )
    .expect("Bidi 混合串必须产生 shaped layout");
    assert!(layout.width > 0.0, "shaped layout 宽度必须 > 0");
    assert!(!layout.glyphs.is_empty(), "shaped layout 字形不能为空");
    layout.glyphs.len()
}

fn sized_glyph_count(line: &str) -> usize {
    line.chars().filter(|ch| !ch.is_whitespace()).count() * TEXT_DRAWS_PER_FRAME
}

#[test]
#[ignore = "基准：--ignored --nocapture"]
fn sized_text_full_frame_without_clip() {
    let rounds = env_positive_usize("Y901_SIZED_ROUNDS", 21);
    let per_round = env_positive_usize("Y901_SIZED_PER_ROUND", 20);
    bench_draw(
        "sized_no_clip",
        LINE,
        false,
        rounds,
        per_round,
        sized_glyph_count(LINE),
        "cell_non_space_chars",
    );
}

#[test]
#[ignore = "基准：--ignored --nocapture"]
fn sized_text_full_frame_with_clip() {
    let rounds = env_positive_usize("Y901_SIZED_ROUNDS", 21);
    let per_round = env_positive_usize("Y901_SIZED_PER_ROUND", 20);
    bench_draw(
        "sized_clip",
        LINE,
        true,
        rounds,
        per_round,
        sized_glyph_count(LINE),
        "cell_non_space_chars",
    );
}

#[cfg(feature = "shaping")]
#[test]
#[ignore = "基准：--features shaping --ignored --nocapture"]
fn shaped_text_full_frame_without_clip() {
    let soft = backend();
    let glyphs = shaped_glyph_count(&soft, SHAPED_LINE, 15.0) * TEXT_DRAWS_PER_FRAME;
    let rounds = env_positive_usize("Y901_SHAPED_ROUNDS", 21);
    let per_round = env_positive_usize("Y901_SHAPED_PER_ROUND", 5);
    bench_draw(
        "shaped_no_clip",
        SHAPED_LINE,
        false,
        rounds,
        per_round,
        glyphs,
        "shaped_layout_glyphs",
    );
}

#[cfg(feature = "shaping")]
#[test]
#[ignore = "基准：--features shaping --ignored --nocapture"]
fn shaped_text_full_frame_with_clip() {
    let soft = backend();
    let glyphs = shaped_glyph_count(&soft, SHAPED_LINE, 15.0) * TEXT_DRAWS_PER_FRAME;
    let rounds = env_positive_usize("Y901_SHAPED_ROUNDS", 21);
    let per_round = env_positive_usize("Y901_SHAPED_PER_ROUND", 5);
    bench_draw(
        "shaped_clip",
        SHAPED_LINE,
        true,
        rounds,
        per_round,
        glyphs,
        "shaped_layout_glyphs",
    );
}

#[cfg(feature = "shaping")]
#[test]
#[ignore = "基准：--features shaping --ignored --nocapture"]
fn shaped_text_repeated_measure() {
    let soft = backend();
    let style = TextStyle::fg(Color::WHITE).size(15.0);
    let glyphs_per_measure = shaped_glyph_count(&soft, SHAPED_LINE, 15.0);
    for _ in 0..8 {
        let measured = soft.measure_text(SHAPED_LINE, &style);
        assert!(measured.w > 0.0, "shaped 预热测量宽度必须 > 0");
    }
    assert!(
        soft.shaped_line(SHAPED_LINE, &style).is_some(),
        "shaped 预热测量后必须命中布局缓存"
    );

    let rounds = env_positive_usize("Y901_SHAPED_ROUNDS", 21);
    let per_round = env_positive_usize("Y901_SHAPED_MEASURE_PER_ROUND", 500);
    let mut round_us = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let started = Instant::now();
        for _ in 0..per_round {
            std::hint::black_box(soft.measure_text(SHAPED_LINE, &style));
        }
        round_us.push(started.elapsed().as_secs_f64() * 1e6 / per_round as f64);
    }

    PerfSample {
        scenario: "shaped_repeated_measure",
        unit: "us_per_measure",
        round_us,
        draw_ops: 0,
        measure_ops: 1,
        glyphs_per_frame: 0,
        glyphs_per_measure,
        glyph_scope: "shaped_layout_glyphs",
    }
    .emit();
}
