//! 门面 shaping 能力接入 `TextInput` 的端到端回归。
//!
//! `shape_text` 单独正确还不够：输入框必须真正消费 `TextMetrics::caret_x`
//! 生成的 shaped 光标表，点击才能落到正确的逻辑字节偏移。

#![cfg(feature = "shaping")]

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::layout::LayoutCache;
use y901_ui::{Constraints, EventCtx, MouseButton, Pos, Rect, Size, TextMetrics, UiEvent, Widget};
use y901_widgets::TextInput;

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

fn mount(input: &mut TextInput, metrics: &dyn TextMetrics) {
    let mut cache = LayoutCache::new();
    input.measure(
        metrics,
        Constraints::loose(Size::new(360.0, 24.0)),
        &mut cache,
    );
    input.arrange(Rect::new(0.0, 0.0, 360.0, 24.0), metrics, &mut cache);
    let mut ctx = EventCtx::new(None, Size::new(360.0, 24.0));
    let _ = input.event(&mut ctx, &UiEvent::Focus(true));
}

fn click(input: &mut TextInput, x: f32) {
    let mut ctx = EventCtx::new(None, Size::new(360.0, 24.0));
    let _ = input.event(
        &mut ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(x, 12.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        },
    );
}

#[test]
fn rtl_text_input_click_uses_shaped_caret_positions() {
    let metrics = backend();
    let text = "مرحبا";
    let width = metrics
        .measure_text(
            text,
            &y901_ui::TextStyle::fg(y901_ui::Color::WHITE).size(16.0),
        )
        .w;
    assert!(width > 1.0);

    let mut input = TextInput::new("shaped.rtl");
    input.set_text(text);
    mount(&mut input, &metrics);
    assert_eq!(input.cursor(), text.len(), "set_text 后光标在末尾");

    // padding.left = 8：行内 x=0 是 RTL 的末尾，x≈width 是逻辑起点。
    click(&mut input, 8.0);
    assert_eq!(
        input.cursor(),
        text.len(),
        "纯 RTL 行内最左端应映射到逻辑末尾"
    );
    click(&mut input, 8.0 + width - 1.0);
    assert_eq!(input.cursor(), 0, "纯 RTL 行内最右端应映射到逻辑起点");
}
