//! 门面 shaping 能力接入 `TextArea` 的端到端回归。
//!
//! 多行控件必须真正消费 `TextMetrics::shaped_line`：纯 RTL 文本的最左端
//! 是逻辑末尾、最右端是逻辑起点。若退回逐字符 cell 命中，左右端点会反过来。

#![cfg(feature = "shaping")]

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::layout::LayoutCache;
use y901_ui::{Constraints, EventCtx, MouseButton, Pos, Rect, Size, TextMetrics, UiEvent, Widget};
use y901_widgets::TextArea;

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
    SoftBackend::new_headless(420, 96, Box::new(engine), cell).expect("soft")
}

fn mount(area: &mut TextArea, metrics: &dyn TextMetrics) {
    let mut cache = LayoutCache::new();
    area.measure(
        metrics,
        Constraints::loose(Size::new(360.0, 96.0)),
        &mut cache,
    );
    area.arrange(Rect::new(0.0, 0.0, 360.0, 96.0), metrics, &mut cache);
    let mut ctx = EventCtx::new(None, Size::new(360.0, 96.0));
    let _ = area.event(&mut ctx, &UiEvent::Focus(true));
}

fn click(area: &mut TextArea, x: f32) {
    let mut ctx = EventCtx::new(None, Size::new(360.0, 96.0));
    let _ = area.event(
        &mut ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(x, 12.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        },
    );
}

#[test]
fn rtl_text_area_click_uses_shaped_caret_positions() {
    let metrics = backend();
    let text = "مرحبا";
    let style = y901_ui::TextStyle::fg(y901_ui::Color::WHITE).size(16.0);
    let width = metrics.measure_text(text, &style).w;
    assert!(width > 1.0);

    let mut area = TextArea::new("shaped.rtl.area");
    area.set_text(text);
    mount(&mut area, &metrics);
    assert_eq!(area.cursor(), text.len(), "set_text 后光标在末尾");

    // padding.left = 8：行内 x=0 是 RTL 的末尾，x≈width 是逻辑起点。
    click(&mut area, 8.0);
    assert_eq!(
        area.cursor(),
        text.len(),
        "纯 RTL 行内最左端应映射到逻辑末尾"
    );
    click(&mut area, 8.0 + width - 1.0);
    assert_eq!(area.cursor(), 0, "纯 RTL 行内最右端应映射到逻辑起点");
}
