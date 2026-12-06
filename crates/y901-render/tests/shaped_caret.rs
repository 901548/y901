//! shaped 光标映射回归（feature `shaping`）。
//!
//! 复杂脚本的实际推进来自 rustybuzz，而不是“字符数 × 格宽”。
//! 这里钉住三件事：
//! 1. 纯 RTL 文本的逻辑起点在最右、末尾在 x=0；
//! 2. 每个 grapheme cluster 边界都能经 X 往返回到同一字节偏移；
//! 3. 混合 bidi 文本的光标始终落在行宽范围内，方向切换处使用视觉边界。

#![cfg(feature = "shaping")]

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::{cluster_boundaries, Color, Size, TextMetrics, TextStyle};

fn backend() -> SoftBackend {
    let (cw, ch) = y901_render::cell_metrics_for(16.0);
    let cell = Size::new(cw, ch);
    let mut engine = MyFontEngine::new(
        y901_render::load_font(&y901_render::default_test_font_path()).expect("font"),
        16.0,
        cell,
    )
    .expect("engine");
    for path in y901_render::platform_fallback_paths() {
        if let Ok(data) = y901_render::load_font(&path) {
            engine.push_fallback(data);
        }
    }
    SoftBackend::new_headless(420, 80, Box::new(engine), cell).expect("soft")
}

fn style() -> TextStyle {
    TextStyle::fg(Color::WHITE).size(16.0)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.5
}

#[test]
fn pure_rtl_carets_run_from_right_edge_to_zero() {
    let metrics = backend();
    let style = style();
    let text = "مرحبا";
    let width = metrics.measure_text(text, &style).w;
    assert!(width > 0.0);
    assert!(
        close(metrics.caret_x(text, 0, &style), width),
        "RTL 起点的光标应在行右边缘"
    );
    assert!(
        close(metrics.caret_x(text, text.len(), &style), 0.0),
        "RTL 末尾的光标应在行左边缘"
    );

    let mut previous = width + 1.0;
    for byte in cluster_boundaries(text) {
        let x = metrics.caret_x(text, byte, &style);
        assert!(
            x <= previous + 0.01,
            "纯 RTL 中逻辑偏移增大时 X 不应反向：byte={byte}, x={x}, prev={previous}"
        );
        let back = metrics.caret_offset(text, x, &style);
        assert_eq!(back, byte, "byte={byte} 经 shaped X 往返后变成 {back}");
        previous = x;
    }
}

#[test]
fn mixed_bidi_uses_the_visual_edge_at_direction_changes() {
    let metrics = backend();
    let style = style();
    let text = "abc مرحبا xyz";
    let width = metrics.measure_text(text, &style).w;
    let arabic = text.find('م').expect("Arabic start");

    let before = metrics.caret_x(text, arabic - 1, &style);
    let at_rtl_start = metrics.caret_x(text, arabic, &style);
    assert!(
        at_rtl_start > before,
        "RTL run 的起点应落在该 run 的视觉右边缘：before={before}, start={at_rtl_start}"
    );

    for byte in cluster_boundaries(text) {
        let x = metrics.caret_x(text, byte, &style);
        assert!(
            (-0.5..=width + 0.5).contains(&x),
            "byte={byte} 的 shaped 光标越出行宽：x={x}, width={width}"
        );
    }
}

#[test]
fn rtl_paragraph_keeps_its_start_on_the_right() {
    let metrics = backend();
    let style = style();
    let text = "שלום abc";
    let width = metrics.measure_text(text, &style).w;

    assert!(
        close(metrics.caret_x(text, 0, &style), width),
        "RTL 段落起点应贴在行右边缘"
    );
    let end_x = metrics.caret_x(text, text.len(), &style);
    assert!(
        end_x >= 0.0 && end_x < width,
        "末尾在嵌入式 LTR run 内，不应跳到整行最右：end={end_x}, width={width}"
    );
    assert_eq!(metrics.caret_offset(text, end_x, &style), text.len());
}

#[test]
fn devanagari_cluster_is_one_caret_span() {
    let metrics = backend();
    let style = style();
    let text = "कि";
    let boundaries = cluster_boundaries(text);
    assert_eq!(boundaries, vec![0, text.len()]);
    let width = metrics.measure_text(text, &style).w;
    assert!(width > 0.0);
    assert!(close(metrics.caret_x(text, 0, &style), 0.0));
    assert!(close(metrics.caret_x(text, text.len(), &style), width));
}

#[test]
fn shaped_line_exposes_the_same_width_and_caret_table() {
    let metrics = backend();
    let style = style();
    let text = "abc مرحبا xyz";
    let line = metrics
        .shaped_line(text, &style)
        .expect("复杂文本应有 shaped 行");
    assert!(close(line.width, metrics.measure_text(text, &style).w));
    assert_eq!(
        line.carets
            .iter()
            .map(|caret| caret.offset)
            .collect::<Vec<_>>(),
        cluster_boundaries(text)
    );
    for caret in line.carets {
        assert!(close(caret.x, metrics.caret_x(text, caret.offset, &style)));
    }
}
