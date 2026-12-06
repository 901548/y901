//! `TextLabel` 在真实 shaping 后端上的量画一致性回归。
//!
//! 这里必须用 `SoftBackend` + `MyFontEngine`，而不是纯逻辑 mock：
//! 折行、测量和绘制只有在读取同一份 shaped 推进宽度时才可能一致。

#![cfg(feature = "shaping")]

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, Pos, Rect, RenderCtx, ShapedLineMetrics, Size, TextMetrics, TextStyle,
    Widget,
};
use y901_widgets::TextLabel;

struct DrawCall {
    origin: Pos,
    text: String,
    style: TextStyle,
    width: f32,
}

struct RecordingCtx {
    backend: SoftBackend,
    draws: Vec<DrawCall>,
}

impl RecordingCtx {
    fn new(width: u32, height: u32) -> Self {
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
        Self {
            backend: SoftBackend::new_headless(width, height, Box::new(engine), cell)
                .expect("soft backend"),
            draws: Vec::new(),
        }
    }
}

impl TextMetrics for RecordingCtx {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.backend.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.backend.shaped_line(text, style)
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

impl RenderCtx for RecordingCtx {
    fn begin_frame(&mut self) {
        self.backend.begin_frame();
    }

    fn size(&self) -> Size {
        self.backend.size()
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.backend.fill_rect(rect, color);
    }

    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
        self.backend.stroke_rect(rect, color, width);
    }

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        let width = self.backend.draw_text(origin, text, style);
        self.draws.push(DrawCall {
            origin,
            text: text.to_string(),
            style: *style,
            width,
        });
        width
    }

    fn push_clip(&mut self, rect: Rect) {
        self.backend.push_clip(rect);
    }

    fn pop_clip(&mut self) {
        self.backend.pop_clip();
    }
}

fn label_style() -> TextStyle {
    TextStyle::fg(Color::WHITE).size(16.0)
}

fn strip_whitespace(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn assert_close(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= 0.01,
        "{label}: actual={actual}, expected={expected}"
    );
}

fn assert_wrapped_case(ctx: &mut RecordingCtx, id: &str, text: &str, avail_w: f32) {
    let style = label_style();
    let line_h = ctx.line_height(&style);
    assert!(line_h > 0.0, "{id}: line_height 必须为正");

    let shaped = ctx
        .shaped_line(text, &style)
        .unwrap_or_else(|| panic!("{id}: 该脚本必须走 shaping 路径"));
    assert!(shaped.width > 1.0, "{id}: shaped 宽度必须为正");

    let mut label = TextLabel::new(id, text).wrap(true).size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(
        &*ctx,
        Constraints::loose(Size::new(avail_w, 2048.0)),
        &mut cache,
    );
    assert!(measured.h >= line_h, "{id}: 至少占一行");
    let expected_lines = (measured.h / line_h).round() as usize;
    assert!(
        (measured.h - line_h * expected_lines as f32).abs() <= 0.01,
        "{id}: 测量高度必须是整数行高（h={}, line_h={line_h}）",
        measured.h
    );

    label.arrange(Rect::new(0.0, 0.0, avail_w, measured.h), &*ctx, &mut cache);
    ctx.draws.clear();
    label.render(&mut *ctx);

    assert_eq!(
        ctx.draws.len(),
        expected_lines,
        "{id}: 绘制行数必须等于测量高度 / line_height"
    );

    let mut rendered = String::new();
    for draw in &ctx.draws {
        assert_eq!(draw.style.size, Some(16.0), "{id}: 量画样式必须同源");
        let line_w = ctx.measure_text(&draw.text, &style).w;
        let non_ws = draw.text.chars().filter(|ch| !ch.is_whitespace()).count();
        // 折行只允许一种超宽例外：单个字符本身比整行还宽。
        assert!(
            line_w <= avail_w + 0.01 || non_ws == 1,
            "{id}: 行 {:?} 宽 {line_w} 超过可用宽度 {avail_w}；只有单字符超宽可例外",
            draw.text
        );
        rendered.push_str(&draw.text);
    }
    assert!(
        ctx.draws
            .windows(2)
            .all(|pair| pair[1].origin.y > pair[0].origin.y),
        "{id}: 多行绘制必须按行高向下推进"
    );
    assert_eq!(
        strip_whitespace(&rendered),
        strip_whitespace(text),
        "{id}: 折行绘制不得丢失任何非空白字符"
    );
}

#[test]
fn shaped_wrapped_labels_match_measure_and_draw() {
    let mut ctx = RecordingCtx::new(640, 480);
    let cases = [
        (
            "shaped.arabic.wrap",
            "مرحبا بالعالم هذا نص عربي طويل لاختبار التفاف السطور",
            96.0,
        ),
        (
            "shaped.hebrew.wrap",
            "שלום עולם זה טקסט עברי ארוך לבדיקת שבירת שורות",
            96.0,
        ),
        (
            "shaped.mixed-bidi.wrap",
            "Y901 mixed bidi: مرحبا hello שלום 12345",
            112.0,
        ),
    ];
    for (id, text, avail_w) in cases {
        assert_wrapped_case(&mut ctx, id, text, avail_w);
    }
}

#[test]
fn pure_rtl_single_line_draws_once_with_shaped_width() {
    let mut ctx = RecordingCtx::new(640, 480);
    let text = "مرحبا";
    let style = label_style();
    let mut label = TextLabel::new("shaped.rtl.single", text)
        .wrap(true)
        .size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(
        &ctx,
        Constraints::loose(Size::new(480.0, 200.0)),
        &mut cache,
    );
    assert_close(
        measured.h,
        ctx.line_height(&style),
        "纯 RTL 短文本必须测量为单行",
    );
    label.arrange(Rect::new(0.0, 0.0, 480.0, measured.h), &ctx, &mut cache);
    ctx.draws.clear();
    label.render(&mut ctx);

    assert_eq!(ctx.draws.len(), 1, "单行纯 RTL 文本只能调用一次 draw_text");
    let draw = &ctx.draws[0];
    assert_eq!(draw.text, text);
    assert_eq!(draw.style.size, Some(16.0));

    let shaped = ctx
        .shaped_line(text, &style)
        .expect("纯 RTL 文本必须产生 shaped 行");
    let measured_w = ctx.measure_text(text, &style).w;
    assert!(shaped.width > 0.0 && measured_w > 0.0);
    assert_close(draw.width, shaped.width, "draw_text 返回宽度与 shaped_line");
    assert_close(draw.width, measured_w, "draw_text 返回宽度与 measure_text");
}
