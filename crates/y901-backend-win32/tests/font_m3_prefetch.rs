#![cfg(windows)]

//! 3b-3（C 方案）：可见行才用 4 相位 + 滚动预取。
//!
//! C 方案的本质：**只有马上要画的字才需要 4 相位**。
//! 后台预取 / 不可见内容只要 phase 0（它们要么不画，要么已经被预取热好）。

use std::time::Instant;

use y901_backend_win32::backend::font::cell_metrics_for;
use y901_backend_win32::font_engine::{load_font, MyFontEngine};
use y901_ui::Size;

const SIZE: f32 = 15.0;
const SIMSUN: &str = "C:\\Windows\\Fonts\\simsun.ttc";

fn engine(atlas: u32) -> MyFontEngine {
    let data = load_font(SIMSUN).expect("simsun");
    let (cw, ch) = cell_metrics_for(SIZE);
    MyFontEngine::with_atlas_size(data, SIZE, Size::new(cw, ch), atlas).expect("engine")
}

fn cjk(n: usize) -> Vec<char> {
    (0x4E00u32..0x4E00 + n as u32)
        .map(|cp| char::from_u32(cp).unwrap())
        .collect()
}

/// 验收 1：**C 方案**下，1200 字首帧 < 60ms。
///
/// 场景：1200 字的文档，可见窗口 240 字（约 12 行 × 20 字）。
/// 可见的 240 字 × 4 相位 + 不可见的 960 字 × 1 相位。
#[test]
fn c_plan_1200_chars_first_frame_under_60ms() {
    let mut e = engine(2048);
    let chars = cjk(1200);
    let visible = 240usize;

    let t = Instant::now();
    // 可见区：4 相位全生成
    for ch in chars.iter().take(visible) {
        for phase in 0u8..4 {
            e.begin_frame();
            assert!(e.glyph_phased(*ch, phase).is_some(), "可见字失败 {ch:?}");
        }
    }
    // 不可见区：只预取 phase 0
    let added = e.prefetch(&chars[visible..]);
    let first_frame = t.elapsed().as_secs_f64() * 1e3;

    let slots = visible * 4 + added;
    eprintln!(
        "[3b3] C 方案 1200 字（可见 {visible}×4 + 不可见 {added}×1 = {slots} 槽）：首帧 {first_frame:.1}ms，占用 {:.1}%，驱逐 {}",
        e.occupancy() * 100.0,
        e.evicted_last_frame()
    );
    // 计时断言只在 release 下有意义：debug 构建慢 ~8 倍（实测 248ms）。
    // 用 `cfg!(debug_assertions)` 而不是 `#[ignore]`：这样 `cargo test` 仍能跑到这条路径。
    if cfg!(debug_assertions) {
        eprintln!("[3b3] debug 构建：首帧 {first_frame:.1}ms（不计入 60ms 断言）");
    } else {
        assert!(
            first_frame < 60.0,
            "C 方案首帧 {first_frame:.1}ms 超过 60ms"
        );
    }
}

/// 对照：如果**所有 1200 字都生成 4 相位**（不用 C 方案）会多久？
#[test]
#[ignore = "对照基准"]
fn all_phases_reference_cost() {
    let mut e = engine(2048);
    let chars = cjk(1200);
    let t = Instant::now();
    for ch in &chars {
        for phase in 0u8..4 {
            e.begin_frame();
            let _ = e.glyph_phased(*ch, phase);
        }
    }
    let ms = t.elapsed().as_secs_f64() * 1e3;
    eprintln!(
        "[3b3] 对照：1200 字 × 4 相位全生成 {ms:.1}ms，占用 {:.1}%",
        e.occupancy() * 100.0
    );
}

/// 验收 2：预取后，滚动进入视口的行**不需要现场光栅化**（帧耗时几乎为 0）。
///
/// 验证方式：测"首次进入视口的 240 字"在预取前/后的耗时差。
#[test]
fn prefetch_removes_on_demand_rasterization() {
    let chars = cjk(1200);
    let window: Vec<char> = chars[240..480].to_vec();

    // A) 不预取：直接请求 **phase 0**（这一步会现场光栅化）。
    //
    // 为什么只测 phase 0：`prefetch` 的契约就是「只热 phase 0」（见 `engine.rs`
    // 的 `prefetch` 文档：亚像素相位依赖真实 pen 位置，预取时不可知）。
    // 早先这里连 phase 1..3 一起请求，于是**两侧都在现场光栅化 3/4 的字形**，
    // 断言 `warm < cold` 实际在比较两次约 150ms 的抖动 —— 2026-11-30 的 gate
    // 就因此红过一次（149.43ms vs 150.57ms）。现在的判据不靠计时。
    let mut a = engine(2048);
    let t = Instant::now();
    for ch in &window {
        a.begin_frame();
        let _ = a.glyph_phased(*ch, 0);
    }
    let cold = t.elapsed().as_secs_f64() * 1e3;

    // B) 预取后再请求 phase 0（应全部命中）。
    let mut b = engine(2048);
    let t = Instant::now();
    let added = b.prefetch(&window);
    let prefetch_ms = t.elapsed().as_secs_f64() * 1e3;
    let t2 = Instant::now();
    for ch in &window {
        b.begin_frame();
        let _ = b.glyph_phased(*ch, 0);
    }
    let warm = t2.elapsed().as_secs_f64() * 1e3;

    // C) **确定性判据**：再预取一次不应有新增 —— 说明 window 的 phase 0 已全在缓存里。
    let again = b.prefetch(&window);

    eprintln!(
        "[3b3] 预取效果：不预取 {cold:.1}ms；预取 {added} 字 {prefetch_ms:.1}ms + 随后请求 {warm:.1}ms",
    );
    assert_eq!(added, window.len(), "预取应把 window 的全部字形放进缓存");
    assert_eq!(
        again, 0,
        "预取后再预取不应有新增：phase 0 已全命中（若不为 0，说明预取没有真正落缓存）"
    );
    // 计时只做**粗判**（命中路径是纯查表，应快一个量级以上），避免抖动导致假红。
    assert!(
        warm * 2.0 < cold,
        "预取后的 phase-0 请求应明显更快（纯命中）：{cold:.2}ms vs {warm:.2}ms"
    );
}

/// 验收 2b：预取不会因预取而驱逐现有字形（不制造抖动）。
#[test]
fn prefetch_does_not_evict_existing_glyphs() {
    let mut e = engine(2048);
    let chars = cjk(1200);
    e.prefetch(&chars[..200]);
    let before = e.glyph_count();
    let evict_before = e.evicted_last_frame();
    let added = e.prefetch(&chars[200..400]);
    eprintln!(
        "[3b3] 预取 200 字：之前 {before} 个字形，新增 {added}，驱逐 {evict_before} -> {}",
        e.evicted_last_frame()
    );
    assert_eq!(added, 200, "应新增 200 个字形");
    assert_eq!(e.glyph_count(), 400, "旧字形应保留");
    assert_eq!(e.evicted_last_frame(), evict_before, "预取不应驱逐");
}
