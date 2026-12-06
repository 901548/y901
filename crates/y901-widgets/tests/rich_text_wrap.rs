//! `StyledText` 段落折行回归。
//!
//! 这里用测试度量直接调用 `Widget::measure` / `render`，不依赖窗口或 GPU：
//! - `measure_text` 的宽度按字符变化，验证不是按字符数近似；
//! - `shaped_line` 返回不同宽度，验证优先使用 shaped 推进；
//! - 字形簇、显式换行、span 边界与长文本测量次数各有一条。

use std::cell::{Cell, RefCell};

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, Pos, Rect, RenderCtx, ShapedLineMetrics, Size, TextMetrics, TextStyle,
    Widget,
};
use y901_widgets::{InlineStyle, Span, StyledText};

#[derive(Clone, Copy, Debug)]
enum WidthModel {
    Variable,
    Fixed(f32),
    Shaped,
}

#[derive(Clone, Copy, Debug)]
struct TestMetrics {
    model: WidthModel,
}

impl TestMetrics {
    fn variable() -> Self {
        Self {
            model: WidthModel::Variable,
        }
    }

    fn fixed(width: f32) -> Self {
        Self {
            model: WidthModel::Fixed(width),
        }
    }

    fn shaped() -> Self {
        Self {
            model: WidthModel::Shaped,
        }
    }

    fn scale_for(style: &TextStyle) -> f32 {
        style
            .size
            .filter(|px| px.is_finite() && *px > 0.0)
            .map(|px| px / 16.0)
            .unwrap_or(1.0)
    }

    /// `measure_text` 的宽度。
    fn text_width(&self, text: &str, style: &TextStyle) -> f32 {
        let scale = Self::scale_for(style);
        match self.model {
            WidthModel::Variable => {
                text.chars()
                    .map(|ch| match ch {
                        'W' => 12.0,
                        'i' => 3.0,
                        ' ' => 4.0,
                        _ => 8.0,
                    })
                    .sum::<f32>()
                    * scale
            }
            WidthModel::Fixed(width) => text.chars().count() as f32 * width * scale,
            // 故意与 shaped_line 不同：只有优先消费 shaped 宽度才能一行放下。
            WidthModel::Shaped => text.chars().count() as f32 * 8.0 * scale,
        }
    }

    /// 实际绘制时的推进宽度。
    fn draw_width(&self, text: &str, style: &TextStyle) -> f32 {
        match self.model {
            WidthModel::Shaped => text.chars().count() as f32 * 3.0 * Self::scale_for(style),
            _ => self.text_width(text, style),
        }
    }
}

impl TextMetrics for TestMetrics {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        Size::new(self.text_width(text, style), self.line_height(style))
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        match self.model {
            WidthModel::Shaped => Some(ShapedLineMetrics {
                width: self.draw_width(text, style),
                carets: Vec::new(),
            }),
            _ => None,
        }
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        style.size.unwrap_or(16.0)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Recorder {
    metrics: TestMetrics,
    texts: Vec<(Pos, String, TextStyle)>,
}

impl TextMetrics for Recorder {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.metrics.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.metrics.shaped_line(text, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        self.metrics.line_height(style)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for Recorder {
    fn size(&self) -> Size {
        Size::new(2_000.0, 2_000.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.texts.push((origin, text.to_string(), *style));
        self.metrics.draw_width(text, style)
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn layout(widget: &mut StyledText, metrics: &dyn TextMetrics, width: f32) -> Size {
    let mut cache = LayoutCache::new();
    let size = widget.measure(
        metrics,
        Constraints::loose(Size::new(width, 1_000.0)),
        &mut cache,
    );
    widget.arrange(Rect::new(0.0, 0.0, width, size.h), metrics, &mut cache);
    size
}

fn render(widget: &mut StyledText, metrics: TestMetrics) -> Recorder {
    let mut recorder = Recorder {
        metrics,
        texts: Vec::new(),
    };
    widget.render(&mut recorder);
    recorder
}

fn line_count(widget: &StyledText) -> usize {
    ((widget.content_height() - 12.0) / 16.0).round() as usize
}

fn rendered_lines(recorder: &Recorder) -> Vec<String> {
    let mut lines: Vec<(f32, String)> = Vec::new();
    for (pos, text, _) in &recorder.texts {
        if let Some((last_y, last_text)) = lines.last_mut() {
            if (*last_y - pos.y).abs() < 0.01 {
                last_text.push_str(text);
                continue;
            }
        }
        lines.push((pos.y, text.clone()));
    }
    lines.into_iter().map(|(_, text)| text).collect()
}

#[test]
fn wraps_by_measured_width_not_char_count() {
    let mut widget = StyledText::new("rt-wrap-width");
    // 9 个字符；若按 8px 等宽，88px 内容宽能塞下 11 个字符。
    // 实际是 W=12px、space=4px：整句 100px，必须折成两行。
    widget.push_text("WWWW WWWW");
    let metrics = TestMetrics::variable();
    let size = layout(&mut widget, &metrics, 100.0);
    assert_eq!(size.w, 100.0);
    assert_eq!(
        line_count(&widget),
        2,
        "必须按真实宽度折成两行，content_h={}",
        widget.content_height()
    );

    let recorder = render(&mut widget, metrics);
    let joined: String = recorder
        .texts
        .iter()
        .map(|(_, text, _)| text.as_str())
        .collect();
    assert_eq!(joined, "WWWW WWWW", "折行不能吞字符：{joined:?}");
    let ys: Vec<f32> = recorder.texts.iter().map(|(pos, _, _)| pos.y).collect();
    assert_eq!(ys, vec![6.0, 22.0], "量出的两行必须画出两行：{ys:?}");
}

#[test]
fn short_unstyled_text_keeps_the_one_line_baseline() {
    let mut widget = StyledText::new("rt-wrap-short");
    widget.push_text("hello");
    let metrics = TestMetrics::fixed(8.0);
    layout(&mut widget, &metrics, 320.0);
    assert_eq!(line_count(&widget), 1);

    let recorder = render(&mut widget, metrics);
    assert_eq!(recorder.texts.len(), 1);
    assert_eq!(recorder.texts[0].0, Pos::new(6.0, 6.0));
    assert_eq!(recorder.texts[0].1, "hello");
    assert!(!recorder.texts[0].2.bold && !recorder.texts[0].2.italic);
}

#[test]
fn prefers_shaped_width_over_measure_text_width() {
    let mut widget = StyledText::new("rt-wrap-shaped");
    widget.push_text("iiiiiiii");
    let metrics = TestMetrics::shaped();
    // 内容宽 40：measure_text 是 8px/字（64px，放不下），
    // shaped 是 3px/字（24px，放得下）。
    layout(&mut widget, &metrics, 52.0);
    assert_eq!(
        line_count(&widget),
        1,
        "shaped 宽度足够时不得按 measure_text 的近似宽度折行"
    );

    let recorder = render(&mut widget, metrics);
    assert_eq!(recorder.texts.len(), 1);
    assert_eq!(recorder.texts[0].1, "iiiiiiii");
}

#[test]
fn never_splits_a_grapheme_cluster() {
    let mut widget = StyledText::new("rt-wrap-grapheme");
    widget.push_text("e\u{301}x");
    let metrics = TestMetrics::fixed(10.0);
    // 内容宽 10：e + combining accent 作为一个簇（20px）独占一行。
    layout(&mut widget, &metrics, 22.0);
    assert_eq!(line_count(&widget), 2, "组合记号不得被拆成单独一行");

    let recorder = render(&mut widget, metrics);
    let texts: Vec<&str> = recorder
        .texts
        .iter()
        .map(|(_, text, _)| text.as_str())
        .collect();
    assert_eq!(texts, vec!["e\u{301}", "x"], "实得 {texts:?}");
}

#[test]
fn cross_span_combining_cluster_is_not_a_wrap_point() {
    let mut widget = StyledText::new("rt-wrap-cross-span-combining");
    widget.push_paragraph(vec![
        Span::new("e"),
        Span::styled("\u{0301}", InlineStyle::bold()),
        Span::new("x"),
    ]);
    let metrics = TestMetrics::fixed(10.0);
    // The cluster "e" + U+0301 is wider than the line; it must move as one
    // wrapping unit even though its two code points use different styles.
    layout(&mut widget, &metrics, 22.0);
    assert_eq!(
        line_count(&widget),
        2,
        "a cross-span combining cluster must occupy one line, then x"
    );

    let recorder = render(&mut widget, metrics);
    let lines = rendered_lines(&recorder);
    assert_eq!(
        lines,
        vec!["e\u{301}".to_string(), "x".to_string()],
        "cross-span combining mark must not become a standalone grapheme: {lines:?}"
    );
    assert_eq!(
        recorder.texts.len(),
        2,
        "the whole cluster must be one draw call"
    );
    assert_eq!(recorder.texts[0].1, "e\u{301}");
    assert!(!recorder.texts[0].2.bold);
    assert_eq!(recorder.texts[1].1, "x");
}

#[test]
fn cross_span_zwj_emoji_is_not_a_wrap_point_or_seam() {
    let mut widget = StyledText::new("rt-wrap-cross-span-zwj");
    widget.push_paragraph(vec![
        Span::new("👩"),
        Span::styled("\u{200D}", InlineStyle::bold()),
        Span::new("👩"),
        Span::new("x"),
    ]);
    let metrics = TestMetrics::fixed(10.0);
    // The whole ZWJ sequence is one grapheme cluster. Its three styled runs
    // may be drawn separately, but the cluster cannot be a wrap boundary.
    layout(&mut widget, &metrics, 22.0);
    assert_eq!(
        line_count(&widget),
        2,
        "a cross-span ZWJ sequence must wrap as one cluster, then x"
    );

    let recorder = render(&mut widget, metrics);
    let lines = rendered_lines(&recorder);
    assert_eq!(
        lines,
        vec!["👩\u{200D}👩".to_string(), "x".to_string()],
        "cross-span ZWJ emoji must not break at a span seam: {lines:?}"
    );
    assert_eq!(
        recorder.texts.len(),
        2,
        "the whole cluster must be one draw call"
    );
    assert_eq!(recorder.texts[0].1, "👩\u{200D}👩");
    assert!(!recorder.texts[0].2.bold);
    assert_eq!(recorder.texts[1].1, "x");
}

struct ShapedClusterProbe {
    calls: RefCell<Vec<String>>,
}

impl ShapedClusterProbe {
    fn new() -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
        }
    }

    fn width(text: &str) -> f32 {
        let boundaries = y901_ui::cluster_boundaries(text);
        boundaries
            .windows(2)
            .map(|pair| match &text[pair[0]..pair[1]] {
                "e\u{301}" => 40.0,
                "👩\u{200D}👩" => 60.0,
                cluster => cluster.chars().count() as f32 * 10.0,
            })
            .sum()
    }
}

impl TextMetrics for ShapedClusterProbe {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        Size::new(Self::width(text), self.line_height(style))
    }

    fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.calls.borrow_mut().push(text.to_string());
        Some(ShapedLineMetrics {
            width: Self::width(text),
            carets: Vec::new(),
        })
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        style.size.unwrap_or(16.0)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

#[test]
fn cross_span_combining_cluster_is_measured_as_one_shaped_run() {
    let mut widget = StyledText::new("rt-wrap-cross-span-shaped-combining");
    widget.push_paragraph(vec![
        Span::new("e"),
        Span::styled("\u{0301}", InlineStyle::bold()),
        Span::new("x"),
    ]);
    let metrics = ShapedClusterProbe::new();
    layout(&mut widget, &metrics, 52.0);
    assert_eq!(line_count(&widget), 2);

    let calls = metrics.calls.borrow();
    assert_eq!(
        calls
            .iter()
            .filter(|text| text.as_str() == "e\u{301}")
            .count(),
        1,
        "the cross-span cluster must be shaped exactly once: {calls:?}"
    );
    assert!(
        !calls.iter().any(|text| text == "e" || text == "\u{0301}"),
        "the cross-span cluster must not be shaped as style fragments: {calls:?}"
    );
}

#[test]
fn cross_span_zwj_cluster_is_measured_and_drawn_as_one_run() {
    let mut widget = StyledText::new("rt-wrap-cross-span-shaped-zwj");
    widget.push_paragraph(vec![
        Span::new("👩"),
        Span::styled("\u{200D}", InlineStyle::bold()),
        Span::new("👩"),
        Span::new("x"),
    ]);
    let metrics = ShapedClusterProbe::new();
    layout(&mut widget, &metrics, 52.0);
    assert_eq!(line_count(&widget), 2);

    let calls = metrics.calls.borrow();
    assert_eq!(
        calls
            .iter()
            .filter(|text| text.as_str() == "👩\u{200D}👩")
            .count(),
        1,
        "the cross-span ZWJ cluster must be shaped exactly once: {calls:?}"
    );
    assert!(
        !calls.iter().any(|text| text == "👩" || text == "\u{200D}"),
        "the cross-span ZWJ cluster must not be shaped as style fragments: {calls:?}"
    );

    let recorder = render(&mut widget, TestMetrics::fixed(10.0));
    let texts: Vec<&str> = recorder
        .texts
        .iter()
        .map(|(_, text, _)| text.as_str())
        .collect();
    assert_eq!(texts, vec!["👩\u{200D}👩", "x"]);
}

#[test]
fn adjacent_spans_with_the_same_style_are_drawn_as_one_run() {
    let mut widget = StyledText::new("rt-wrap-merge-same-style");
    widget.push_paragraph(vec![
        Span::styled("ab", InlineStyle::bold()),
        Span::styled("cd", InlineStyle::bold()),
    ]);
    let metrics = TestMetrics::fixed(8.0);
    layout(&mut widget, &metrics, 200.0);

    let recorder = render(&mut widget, metrics);
    let calls: Vec<(&str, bool)> = recorder
        .texts
        .iter()
        .map(|(_, text, style)| (text.as_str(), style.bold))
        .collect();
    assert_eq!(calls, vec![("abcd", true)]);
}

#[test]
fn trailing_newline_adds_an_empty_line() {
    let mut widget = StyledText::new("rt-wrap-trailing-newline");
    widget.push_text("ab\n");
    let metrics = TestMetrics::fixed(8.0);
    layout(&mut widget, &metrics, 200.0);
    assert_eq!(
        line_count(&widget),
        2,
        "a trailing newline must produce a final empty WrappedLine"
    );
}

#[test]
fn preserves_explicit_newlines_and_blank_lines() {
    let mut widget = StyledText::new("rt-wrap-newline");
    widget.push_text("ab\ncd\n\nef");
    let metrics = TestMetrics::fixed(8.0);
    layout(&mut widget, &metrics, 200.0);
    assert_eq!(line_count(&widget), 4, "三个换行符应产生四行（含一个空行）");

    let recorder = render(&mut widget, metrics);
    let ys: Vec<f32> = recorder.texts.iter().map(|(pos, _, _)| pos.y).collect();
    assert_eq!(ys, vec![6.0, 22.0, 54.0], "空行也要占一行高度；实得 {ys:?}");
}

#[test]
fn keeps_span_boundaries_when_a_line_crosses_styles() {
    let mut widget = StyledText::new("rt-wrap-spans");
    widget.push_paragraph(vec![
        Span::styled("AA", InlineStyle::bold()),
        Span::new("BB"),
        Span::styled("CC", InlineStyle::italic()),
    ]);
    let metrics = TestMetrics::fixed(8.0);
    // 内容宽 24：三字符一行；第一行跨 bold -> regular，第二行跨 regular -> italic。
    layout(&mut widget, &metrics, 36.0);
    let recorder = render(&mut widget, metrics);
    let calls: Vec<(&str, bool, bool)> = recorder
        .texts
        .iter()
        .map(|(_, text, style)| (text.as_str(), style.bold, style.italic))
        .collect();
    assert_eq!(
        calls,
        vec![
            ("AA", true, false),
            ("B", false, false),
            ("B", false, false),
            ("CC", false, true),
        ],
        "每个绘制段必须只属于一个 span：{calls:?}"
    );
}

#[test]
fn measure_last_keeps_the_same_wrapped_height() {
    let mut widget = StyledText::new("rt-wrap-measure-last");
    widget.push_text("first paragraph");
    widget.push_text("second paragraph with a few more words");
    let metrics = TestMetrics::fixed(8.0);
    layout(&mut widget, &metrics, 120.0);
    let before = widget.content_height();
    assert!(
        widget.measure_last(&metrics, Constraints::loose(Size::new(120.0, 1_000.0)),),
        "layout 已建立时 measure_last 必须成功"
    );
    assert_eq!(
        widget.content_height(),
        before,
        "measure_last 必须复用同一折行纯函数"
    );
}

#[derive(Default)]
struct CountingMetrics {
    measured_bytes: Cell<usize>,
    calls: Cell<usize>,
}

impl TextMetrics for CountingMetrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        self.calls.set(self.calls.get() + 1);
        self.measured_bytes
            .set(self.measured_bytes.get() + text.len());
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

#[test]
fn long_text_does_not_rescan_the_whole_remaining_prefix() {
    let mut widget = StyledText::new("rt-wrap-long");
    let text = "word ".repeat(2_000);
    let text_len = text.len();
    widget.push_text(text);
    let metrics = CountingMetrics::default();
    layout_bytes(&mut widget, &metrics, 92.0);

    assert!(line_count(&widget) >= 900, "长文本必须实际折成多行");
    let measured = metrics.measured_bytes.get();
    assert!(
        measured < text_len * 60,
        "折行测量量应与行数线性相关，不能每行重扫剩余全文：{measured} bytes for {text_len} bytes, {} calls",
        metrics.calls.get()
    );
}

#[test]
fn one_long_line_is_measured_in_linear_bytes() {
    let mut widget = StyledText::new("rt-wrap-long-line");
    let text = "a".repeat(20_000);
    let text_len = text.len();
    widget.push_text(text);
    let metrics = CountingMetrics::default();
    // 一行能放下全部文本：若逐字符重测前缀，会量约 2 亿字节；
    // 指数探测只量约 2 倍文本长度。
    layout_bytes(&mut widget, &metrics, 1_000_000.0);

    assert_eq!(line_count(&widget), 1);
    let measured = metrics.measured_bytes.get();
    assert!(
        measured < text_len * 20,
        "单行长文本不得逐字符重扫前缀：{measured} bytes for {text_len} bytes, {} calls",
        metrics.calls.get()
    );
}

#[test]
fn real_soft_backend_wraps_wide_text() {
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;

    let (cw, ch) = y901_render::cell_metrics_for(16.0);
    let cell = Size::new(cw, ch);
    let engine = MyFontEngine::new(
        y901_render::load_font(&y901_render::default_test_font_path()).expect("test font"),
        16.0,
        cell,
    )
    .expect("font engine");
    let backend =
        SoftBackend::new_headless(400, 200, Box::new(engine), cell).expect("soft backend");

    let mut widget = StyledText::new("rt-wrap-soft");
    widget.push_text("The quick brown fox jumps over the lazy dog. ".repeat(4));
    let mut cache = LayoutCache::new();
    let size = widget.measure(
        &backend,
        Constraints::loose(Size::new(180.0, 2_000.0)),
        &mut cache,
    );
    let line_h = backend.line_height(&TextStyle::default());
    let lines = ((widget.content_height() - 12.0) / line_h).round() as usize;
    assert_eq!(size.w, 180.0);
    assert!(
        lines >= 4,
        "真实 SoftBackend 度量下宽文本应折成多行，实得 {lines} 行（line_h={line_h}）"
    );
}

#[test]
fn kinsoku_keeps_closing_punctuation_off_line_start_across_spans() {
    let mut widget = StyledText::new("rt-wrap-kinsoku-spans");
    widget.push_paragraph(vec![
        Span::new("中文"),
        Span::styled("，中文", InlineStyle::italic()),
    ]);
    let metrics = TestMetrics::fixed(8.0);
    // 内容宽 16 = 两格；逗号不能成为下一行首，必须跟“文”一起下移。
    layout(&mut widget, &metrics, 28.0);
    let recorder = render(&mut widget, metrics);
    let lines = rendered_lines(&recorder);
    assert!(
        lines
            .iter()
            .all(|line| !y901_ui::wrap::line_starts_forbidden(line)),
        "行首不得是收尾标点：{lines:?}"
    );
    assert_eq!(lines.concat(), "中文，中文");

    let punctuation_run = recorder
        .texts
        .iter()
        .find(|(_, text, style)| text.as_str() == "，" && style.italic)
        .expect("逗号仍应保留第二个 span 的斜体样式");
    assert_eq!(punctuation_run.1, "，");
}

#[test]
fn paired_cjk_punctuation_does_not_stick_to_line_edges() {
    for text in ["《中文》", "「你好」"] {
        let mut widget = StyledText::new(format!("rt-{text}"));
        widget.push_text(text);
        let metrics = TestMetrics::fixed(8.0);
        layout(&mut widget, &metrics, 28.0);
        let recorder = render(&mut widget, metrics);
        let lines = rendered_lines(&recorder);
        assert!(
            lines.iter().all(|line| {
                !y901_ui::wrap::line_starts_forbidden(line)
                    && !y901_ui::wrap::line_ends_forbidden(line)
            }),
            "{text:?} 出现禁则边界：{lines:?}"
        );
        assert_eq!(lines.concat(), text);
    }
}

#[test]
fn kinsoku_measure_and_render_agree_and_lose_no_text() {
    let text = "中文，abc《混排》";
    let mut widget = StyledText::new("rt-wrap-kinsoku-measure");
    widget.push_text(text);
    let metrics = TestMetrics::fixed(8.0);
    layout(&mut widget, &metrics, 36.0);
    let measured = line_count(&widget);
    let recorder = render(&mut widget, metrics);
    let lines = rendered_lines(&recorder);
    assert_eq!(measured, lines.len(), "measure 与 render 行数必须一致");

    let strip = |s: &str| {
        s.chars()
            .filter(|ch| !ch.is_whitespace())
            .collect::<String>()
    };
    assert_eq!(strip(&lines.concat()), strip(text));
    assert!(
        lines
            .iter()
            .all(|line| !y901_ui::wrap::line_starts_forbidden(line)),
        "混排行首不得是收尾标点：{lines:?}"
    );
}

fn layout_bytes(widget: &mut StyledText, metrics: &CountingMetrics, width: f32) {
    let mut cache = LayoutCache::new();
    let _ = widget.measure(
        metrics,
        Constraints::loose(Size::new(width, 20_000.0)),
        &mut cache,
    );
}
