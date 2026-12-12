//! 真实 shaped 混合 bidi 的控件级回归：TextInput / TextArea。
//!
//! 这里不使用 mock 度量。所有 caret X、点击命中、折行和绘制都经过
//! `SoftBackend + MyFontEngine + platform_fallback_paths()`，并用真实字形像素
//! 证明 shaped 绘制路径确实跑过。

#![cfg(feature = "shaping")]

use std::cell::{Cell, RefCell};

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    cluster_boundaries, shape_line_runs, shape_line_runs_with_caret_stops, BidiParagraph, Color,
    Constraints, EventCtx, Key, Modifiers, MouseButton, Pos, Rect, RenderCtx, ShapedLineLayout,
    ShapedLineMetrics, Size, TextDirection, TextMetrics, TextStyle, UiEvent, Widget,
};
use y901_widgets::{InlineStyle, Span, StyledText, TextArea, TextInput};

const PAD_X: f32 = 8.0;
const PAD_Y: f32 = 4.0;

fn bidi_text() -> &'static str {
    "abc e\u{0301} مرحبا שלום xyz"
}

fn text_area_bidi_text() -> &'static str {
    "abc مرحبا שלום xyz 123 مرحبا שלום tail مرحبا"
}

fn red_style() -> TextStyle {
    TextStyle::fg(Color::rgba(1.0, 0.12, 0.12, 1.0)).size(16.0)
}

#[derive(Clone, Debug)]
struct DrawRecord {
    text: String,
    origin: Pos,
    width: f32,
    direction: TextDirection,
}

struct ShapedSoft {
    backend: SoftBackend,
    fills: Vec<Rect>,
    draws: Vec<(String, f32)>,
    draw_records: Vec<DrawRecord>,
    shaped_queries: Cell<usize>,
    shaped_directions: RefCell<Vec<(String, TextDirection)>>,
    font_paths: Vec<String>,
    attempted_font_paths: Vec<String>,
}

impl ShapedSoft {
    fn new(width: u32, height: u32) -> Self {
        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let primary_path = y901_render::default_test_font_path();
        let primary = y901_render::load_font(&primary_path).unwrap_or_else(|err| {
            panic!("无法读取主测试字体 {primary_path}: {err}");
        });
        let mut engine = MyFontEngine::new(primary, 16.0, cell).expect("主测试字体解析失败");

        let mut attempted_font_paths = vec![primary_path.clone()];
        let mut font_paths = vec![primary_path];
        for path in y901_render::platform_fallback_paths() {
            attempted_font_paths.push(path.clone());
            let Ok(data) = y901_render::load_font(&path) else {
                continue;
            };
            if engine.push_fallback(data) {
                font_paths.push(path);
            }
        }

        Self {
            backend: SoftBackend::new_headless(width, height, Box::new(engine), cell)
                .expect("soft backend"),
            fills: Vec::new(),
            draws: Vec::new(),
            draw_records: Vec::new(),
            shaped_queries: Cell::new(0),
            shaped_directions: RefCell::new(Vec::new()),
            font_paths,
            attempted_font_paths,
        }
    }

    fn shaped_line_calls(&self) -> usize {
        self.shaped_queries.get()
    }

    fn clear_frame(&mut self) {
        self.backend.clear();
        self.fills.clear();
        self.draws.clear();
        self.draw_records.clear();
    }

    fn draw_recorded(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> f32 {
        let width = self
            .backend
            .draw_text_directional(origin, text, style, direction);
        self.draws.push((text.to_string(), width));
        self.draw_records.push(DrawRecord {
            text: text.to_string(),
            origin,
            width,
            direction,
        });
        width
    }

    fn red_pixels(&self) -> usize {
        let mut count = 0usize;
        for y in 0..self.backend.height() {
            for x in 0..self.backend.width() {
                let Some(px) = self.backend.pixel(x, y) else {
                    continue;
                };
                let r = (px >> 16) & 0xff;
                let g = (px >> 8) & 0xff;
                let b = px & 0xff;
                if r > 80 && r > g + 40 && r > b + 40 {
                    count += 1;
                }
            }
        }
        count
    }

    fn assert_no_missing(&self, label: &str) {
        let missing = self.backend.missing_glyph_occurrences();
        if missing.is_empty() {
            return;
        }
        let details: Vec<String> = missing
            .iter()
            .map(|(ch, count)| {
                let face = self.backend.font_engine().face_for(*ch);
                let path = face
                    .and_then(|index| self.font_paths.get(index as usize))
                    .cloned();
                format!(
                    "U+{:04X} {:?} x{count}（face={face:?}, path={path:?}）",
                    *ch as u32, ch
                )
            })
            .collect();
        panic!(
            "{label}: 真实 shaped 绘制后出现缺字。\n\
             缺失字符: {details:#?}\n\
             已加载字体链: {:#?}\n\
             尝试过的字体候选: {:#?}",
            self.font_paths, self.attempted_font_paths
        );
    }
}

impl TextMetrics for ShapedSoft {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.backend.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.shaped_queries.set(self.shaped_queries.get() + 1);
        self.shaped_directions
            .borrow_mut()
            .push((text.to_owned(), TextDirection::Auto));
        self.backend.shaped_line(text, style)
    }

    fn shaped_line_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        self.shaped_queries.set(self.shaped_queries.get() + 1);
        self.shaped_directions
            .borrow_mut()
            .push((text.to_owned(), direction));
        self.backend.shaped_line_directional(text, style, direction)
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        self.backend.caret_x(text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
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

impl RenderCtx for ShapedSoft {
    fn begin_frame(&mut self) {
        self.backend.begin_frame();
    }

    fn size(&self) -> Size {
        self.backend.size()
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.fills.push(rect);
        self.backend.fill_rect(rect, color);
    }

    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
        self.backend.stroke_rect(rect, color, width);
    }

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.draw_recorded(origin, text, style, TextDirection::Auto)
    }

    fn draw_text_directional(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> f32 {
        self.draw_recorded(origin, text, style, direction)
    }

    fn push_clip(&mut self, rect: Rect) {
        self.backend.push_clip(rect);
    }

    fn pop_clip(&mut self) {
        self.backend.pop_clip();
    }
}

fn mount_input(input: &mut TextInput, metrics: &ShapedSoft, rect: Rect) {
    let mut cache = LayoutCache::new();
    input.measure(
        metrics,
        Constraints::loose(Size::new(rect.w, rect.h)),
        &mut cache,
    );
    input.arrange(rect, metrics, &mut cache);
    let mut ctx = EventCtx::new(None, metrics.size());
    let _ = input.event(&mut ctx, &UiEvent::Focus(true));
}

fn mount_area(area: &mut TextArea, metrics: &ShapedSoft, rect: Rect) {
    let mut cache = LayoutCache::new();
    area.measure(
        metrics,
        Constraints::loose(Size::new(rect.w, rect.h)),
        &mut cache,
    );
    area.arrange(rect, metrics, &mut cache);
    let mut ctx = EventCtx::new(None, metrics.size());
    let _ = area.event(&mut ctx, &UiEvent::Focus(true));
}

fn layout_styled(widget: &mut StyledText, metrics: &ShapedSoft, width: f32) -> Size {
    let mut cache = LayoutCache::new();
    let size = widget.measure(
        metrics,
        Constraints::loose(Size::new(width, 2_000.0)),
        &mut cache,
    );
    widget.arrange(Rect::new(0.0, 0.0, width, size.h), metrics, &mut cache);
    size
}

fn inline_text_style(style: InlineStyle) -> TextStyle {
    let mut out = red_style();
    out.bold = style.bold;
    out.italic = style.italic;
    out.size = style.size.or(Some(16.0));
    out
}

fn click_input(input: &mut TextInput, metrics: &ShapedSoft, x: f32, y: f32) {
    let mut ctx = EventCtx::new(None, metrics.size());
    let _ = input.event(
        &mut ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(x, y),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        },
    );
}

fn click_area(area: &mut TextArea, metrics: &ShapedSoft, x: f32, y: f32) {
    let mut ctx = EventCtx::new(None, metrics.size());
    let _ = area.event(
        &mut ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(x, y),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        },
    );
}

fn key_input(input: &mut TextInput, metrics: &ShapedSoft, key: Key, shift: bool) {
    let mut ctx = EventCtx::new(None, metrics.size());
    let _ = input.event(
        &mut ctx,
        &UiEvent::Key {
            key,
            modifiers: Modifiers {
                shift,
                ..Default::default()
            },
        },
    );
}

fn key_area(area: &mut TextArea, metrics: &ShapedSoft, key: Key, shift: bool) {
    let mut ctx = EventCtx::new(None, metrics.size());
    let _ = area.event(
        &mut ctx,
        &UiEvent::Key {
            key,
            modifiers: Modifiers {
                shift,
                ..Default::default()
            },
        },
    );
}

fn assert_cluster_boundary(text: &str, offset: usize, label: &str) {
    assert!(
        text.is_char_boundary(offset),
        "{label}: 光标 {offset} 落在 UTF-8 字符中间（len={}）",
        text.len()
    );
    let boundaries = cluster_boundaries(text);
    assert!(
        boundaries.contains(&offset),
        "{label}: 光标 {offset} 不是 grapheme cluster 边界，boundaries={boundaries:?}"
    );
}

fn shaped_line_in_paragraph(
    metrics: &ShapedSoft,
    paragraph: &str,
    range: std::ops::Range<usize>,
    style: &TextStyle,
) -> Option<ShapedLineLayout> {
    let line = paragraph.get(range.clone())?;
    let bidi = BidiParagraph::new(paragraph, TextDirection::Auto);
    let runs = bidi.runs_for_line(range);
    shape_line_runs(metrics, line, style, &runs).or_else(|| {
        metrics
            .shaped_line(line, style)
            .map(|shape| ShapedLineLayout {
                width: shape.width,
                carets: shape.carets,
                glyphs: Vec::new(),
            })
    })
}

fn visual_edges(
    metrics: &ShapedSoft,
    paragraph: &str,
    range: std::ops::Range<usize>,
    style: &TextStyle,
) -> (usize, usize) {
    let line_len = range.end.saturating_sub(range.start);
    let Some(line) = paragraph.get(range.clone()) else {
        return (0, line_len);
    };
    let bidi = BidiParagraph::new(paragraph, TextDirection::Auto);
    let runs = bidi.runs_for_line(range);
    if let Some((_, stops)) = shape_line_runs_with_caret_stops(metrics, line, style, &runs) {
        let left = stops
            .iter()
            .min_by(|a, b| a.x.total_cmp(&b.x).then(a.offset.cmp(&b.offset)))
            .expect("shaped 行必须含 caret")
            .offset;
        let right = stops
            .iter()
            .max_by(|a, b| a.x.total_cmp(&b.x).then(a.offset.cmp(&b.offset)))
            .expect("shaped 行必须含 caret")
            .offset;
        (left, right)
    } else {
        (0, line_len)
    }
}

#[test]
fn shaped_text_input_mixed_bidi_caret_roundtrip_and_clicks() {
    let text = bidi_text();
    let style = red_style();
    let mut view = ShapedSoft::new(640, 64);
    let shaped = view
        .shaped_line(text, &style)
        .expect("Arabic/Hebrew + Latin 必须进入真实 shaping 路径");
    assert!(shaped.width > 1.0);

    let boundaries = cluster_boundaries(text);
    assert!(
        boundaries.windows(2).any(|pair| pair[1] - pair[0] > 1),
        "测试串必须包含多码点字素，否则 cluster 边界断言会退化成 char 边界"
    );
    for caret in &shaped.carets {
        assert!(
            boundaries.contains(&caret.offset),
            "shaped caret 必须落在 grapheme 边界：{caret:?}, boundaries={boundaries:?}"
        );
    }

    let mut saw_visual_inversion = false;
    for pair in shaped.carets.windows(2) {
        if pair[1].x + 0.5 < pair[0].x {
            saw_visual_inversion = true;
            break;
        }
    }
    assert!(
        saw_visual_inversion,
        "混合 bidi 的逻辑 caret X 不可能单调；carets={:?}",
        shaped.carets
    );

    let x_at_start = shaped
        .carets
        .iter()
        .find(|caret| caret.offset == 0)
        .expect("起点 caret")
        .x;
    let x_at_end = shaped
        .carets
        .iter()
        .find(|caret| caret.offset == text.len())
        .expect("末尾 caret")
        .x;
    let min_x = shaped
        .carets
        .iter()
        .map(|caret| caret.x)
        .fold(f32::INFINITY, f32::min);
    let max_x = shaped
        .carets
        .iter()
        .map(|caret| caret.x)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (x_at_start - min_x).abs() <= 0.01,
        "LTR 段落起点必须在最左：start={x_at_start}, min={min_x}"
    );
    assert!(
        (x_at_end - max_x).abs() <= 0.01,
        "LTR 段落末尾必须在最右：end={x_at_end}, max={max_x}"
    );

    for caret in &shaped.carets {
        let hit = view.caret_offset(text, caret.x, &style);
        assert_cluster_boundary(text, hit, "caret_offset");
        let back = view.caret_x(text, hit, &style);
        assert!(
            (back - caret.x).abs() <= 0.01,
            "caret X 往返不稳定：x={} -> offset={hit} -> x={back}",
            caret.x
        );
    }

    let mut input = TextInput::new("bidi.input").with_text(text).style(style);
    let rect = Rect::new(0.0, 0.0, 600.0, 32.0);
    let before = view.shaped_line_calls();
    mount_input(&mut input, &view, rect);
    assert!(
        view.shaped_line_calls() > before,
        "TextInput 的排版必须消费 TextMetrics::shaped_line"
    );

    for (index, caret) in shaped.carets.iter().enumerate() {
        let y = if index % 2 == 0 { 12.0 } else { 22.0 };
        click_input(&mut input, &view, PAD_X + caret.x, y);
        let cursor = input.cursor();
        assert_cluster_boundary(text, cursor, "TextInput click");
        assert_eq!(input.anchor(), cursor, "单击后不应留下选区");
        let back = view.caret_x(text, cursor, &style);
        assert!(
            (back - caret.x).abs() <= 0.01,
            "点击视觉 X={} 后落到 offset={cursor}，其视觉 X={back}，分区跳错",
            caret.x
        );
    }

    view.clear_frame();
    input.render(&mut view);
    assert!(
        view.draws
            .iter()
            .any(|(drawn, width)| drawn == text && *width > 1.0),
        "TextInput 必须真的把整串 shaped 文本交给后端绘制：{:?}",
        view.draws
    );
    assert!(
        view.red_pixels() > 0,
        "真实 SoftBackend 渲染后必须出现文本墨迹像素"
    );
    view.assert_no_missing("TextInput mixed bidi");
}

#[test]
fn shaped_text_input_same_frame_edit_then_click_render_uses_authoritative_layout() {
    let style = red_style();
    let mut view = ShapedSoft::new(640, 64);
    let mut input = TextInput::new("bidi.same-frame")
        .with_text("iiii")
        .style(style);
    let rect = Rect::new(0.0, 0.0, 600.0, 32.0);
    mount_input(&mut input, &view, rect);

    // 先走一次真实 render，建立权威 shaped 布局与 cached cell 宽度。
    view.clear_frame();
    input.render(&mut view);
    let shaped_before = view.shaped_line_calls();

    // 同帧编辑：追加需要 shaping 的 RTL 文本；事件阶段不重新 measure。
    let mut ctx = EventCtx::new(None, view.size());
    let _ = input.event(&mut ctx, &UiEvent::Text("مرحبا".to_string()));
    assert_eq!(input.text(), "iiiiمرحبا");

    // 编辑后立刻点击，再收到框架的 Focus(true)。两者都会触发事件阶段近似重排。
    click_input(&mut input, &view, PAD_X + 20.0, 16.0);
    let cursor = input.cursor();
    assert_cluster_boundary(input.text(), cursor, "same-frame click");
    assert!(
        (1..input.text().len()).contains(&cursor),
        "近似命中应落在正文中间而不是端点：cursor={cursor}, text={:?}",
        input.text()
    );
    assert_eq!(input.selection(), None);

    // 同一帧里扩选一个簇；选区高亮也必须在 render 时回到权威 shaped 坐标。
    key_input(&mut input, &view, Key::Right, true);
    let (selection_start, selection_end) = input
        .selection()
        .expect("same-frame Shift+Right 必须产生选区");
    assert_cluster_boundary(input.text(), selection_start, "same-frame selection start");
    assert_cluster_boundary(input.text(), selection_end, "same-frame selection end");
    let cursor = input.cursor();

    let mut ctx = EventCtx::new(None, view.size());
    let _ = input.event(&mut ctx, &UiEvent::Focus(true));

    // render 必须重新走 TextMetrics/shaped_line，不能被近似表清掉脏标记。
    view.clear_frame();
    input.render(&mut view);
    assert!(
        view.shaped_line_calls() > shaped_before,
        "同帧近似布局后 render 仍必须执行权威 TextMetrics 重排"
    );

    let inner_h = rect.h - 2.0 * PAD_Y;
    let caret = view
        .fills
        .iter()
        .find(|fill| (fill.w - 1.5).abs() <= 0.01 && (fill.h - inner_h).abs() <= 0.1)
        .unwrap_or_else(|| panic!("找不到 TextInput caret 绘制矩形：fills={:?}", view.fills));
    let expected_x = PAD_X + view.caret_x(input.text(), cursor, &style);
    assert!(
        (caret.x - expected_x).abs() <= 0.5,
        "caret 必须使用权威 shaped X：caret={caret:?}, expected_x={expected_x}, \
         offset={cursor}, carets={:?}",
        view.shaped_line(input.text(), &style)
            .map(|shape| shape.carets)
    );
    let start_x = view.caret_x(input.text(), selection_start, &style);
    let end_x = view.caret_x(input.text(), selection_end, &style);
    let expected_selection_x = PAD_X + start_x.min(end_x);
    let expected_selection_w = (start_x - end_x).abs();
    let selection = view
        .fills
        .iter()
        .find(|fill| {
            (fill.h - inner_h).abs() <= 0.1
                && (fill.w - expected_selection_w).abs() <= 0.5
                && fill.w > 1.5
        })
        .unwrap_or_else(|| {
            panic!(
                "找不到权威 shaped 选区矩形：expected x={expected_selection_x}, \
                 w={expected_selection_w}, fills={:?}",
                view.fills
            )
        });
    assert!(
        (selection.x - expected_selection_x).abs() <= 0.5,
        "选区必须使用权威 shaped min/max：selection={selection:?}, \
         expected_x={expected_selection_x}, start_x={start_x}, end_x={end_x}"
    );
    assert!(
        view.draw_records
            .iter()
            .any(|draw| draw.text == input.text() && draw.width > 1.0),
        "文本仍必须整串 shaped 绘制：{:?}",
        view.draw_records
    );
    view.assert_no_missing("TextInput same-frame edit/click");
}

#[test]
fn shaped_text_input_home_end_follow_visual_edges_in_rtl() {
    let text = "مرحبا שלום";
    let style = red_style();
    let mut view = ShapedSoft::new(640, 64);
    let shaped = view
        .shaped_line(text, &style)
        .expect("纯 RTL 必须进入真实 shaping 路径");
    let left = shaped
        .carets
        .iter()
        .min_by(|a, b| a.x.total_cmp(&b.x).then(a.offset.cmp(&b.offset)))
        .expect("纯 RTL shaped 行必须含 caret");
    let right = shaped
        .carets
        .iter()
        .max_by(|a, b| a.x.total_cmp(&b.x).then(a.offset.cmp(&b.offset)))
        .expect("纯 RTL shaped 行必须含 caret");
    assert!(
        left.offset > right.offset,
        "纯 RTL 的逻辑顺序必须与视觉左右相反：left={left:?}, right={right:?}"
    );

    let mut input = TextInput::new("bidi.home-end").with_text(text).style(style);
    mount_input(&mut input, &view, Rect::new(0.0, 0.0, 600.0, 32.0));

    key_input(&mut input, &view, Key::Home, false);
    assert_eq!(
        input.cursor(),
        left.offset,
        "Home 必须到视觉左端，而不是逻辑起点"
    );
    assert_cluster_boundary(text, input.cursor(), "TextInput RTL Home");

    key_input(&mut input, &view, Key::End, false);
    assert_eq!(
        input.cursor(),
        right.offset,
        "End 必须到视觉右端，而不是逻辑末尾"
    );
    assert_cluster_boundary(text, input.cursor(), "TextInput RTL End");

    view.clear_frame();
    input.render(&mut view);
    assert!(view.red_pixels() > 0, "纯 RTL TextInput 必须真的绘制出字形");
    view.assert_no_missing("TextInput pure RTL Home/End");
}

#[test]
fn shaped_text_input_shift_selection_in_rtl_run_uses_visual_min_max() {
    let text = bidi_text();
    let style = red_style();
    let mut view = ShapedSoft::new(640, 64);
    let shaped = view
        .shaped_line(text, &style)
        .expect("混合 bidi 必须进入 shaped 路径");
    let arabic_start = text.find("مرحبا").expect("Arabic run");
    let arabic_end = arabic_start + "مرحبا".len();
    let x_start = view.caret_x(text, arabic_start, &style);
    let x_end = view.caret_x(text, arabic_end, &style);
    assert!(
        x_start > x_end + 1.0,
        "RTL run 内逻辑起点应在视觉右侧：start={x_start}, end={x_end}, carets={:?}",
        shaped.carets
    );

    let mut input = TextInput::new("bidi.selection")
        .with_text(text)
        .style(style);
    let rect = Rect::new(0.0, 0.0, 600.0, 32.0);
    mount_input(&mut input, &view, rect);

    key_input(&mut input, &view, Key::Home, false);
    assert_eq!(input.cursor(), 0);

    // 视觉导航是从左到右跨 run，而不是按逻辑字节顺序。直接点到 RTL run 的
    // 视觉右端（逻辑起点），再按视觉左方向扩选，才覆盖整段阿拉伯文。
    click_input(&mut input, &view, PAD_X + x_start, 16.0);
    assert_eq!(input.cursor(), arabic_start);
    let cluster_count = cluster_boundaries("مرحبا").len() - 1;
    for step in 0..cluster_count {
        key_input(&mut input, &view, Key::Left, true);
        assert_cluster_boundary(text, input.cursor(), &format!("Shift+Left step {step}"));
    }
    assert_eq!(input.anchor(), arabic_start);
    assert_eq!(input.cursor(), arabic_end);
    assert_eq!(input.selection(), Some((arabic_start, arabic_end)));
    assert_eq!(input.buffer().selected_text(), Some("مرحبا"));

    view.clear_frame();
    input.render(&mut view);
    let inner_h = rect.h - 2.0 * PAD_Y;
    let expected_width = x_start - x_end;
    let selection_rect = view
        .fills
        .iter()
        .find(|rect| {
            (rect.h - inner_h).abs() <= 0.1
                && (rect.w - expected_width).abs() <= 0.5
                && rect.w > 2.0
        })
        .unwrap_or_else(|| {
            panic!(
                "找不到按视觉 min/max 归一化的选区矩形：expected x={}, w={expected_width}, fills={:?}",
                PAD_X + x_end,
                view.fills
            )
        });
    assert!(
        (selection_rect.x - (PAD_X + x_end)).abs() <= 0.5,
        "选区左边界应为视觉最小值：rect={selection_rect:?}, expected_x={}",
        PAD_X + x_end
    );
    assert!(selection_rect.w > 0.0);
    assert!(
        view.draws
            .iter()
            .any(|(drawn, width)| drawn == text && *width > 1.0),
        "选中 RTL run 后整串 shaped 文本仍必须绘制"
    );
    assert!(view.red_pixels() > 0);
    view.assert_no_missing("TextInput bidi selection");
}

#[test]
fn shaped_text_area_home_end_and_vertical_use_visual_edges() {
    let text = text_area_bidi_text();
    let style = red_style();
    let mut view = ShapedSoft::new(220, 520);
    let mut area = TextArea::new("bidi.area")
        .with_text(text)
        .style(style)
        .wrap(true);
    let rect = Rect::new(0.0, 0.0, 136.0, 480.0);
    let before = view.shaped_line_calls();
    mount_area(&mut area, &view, rect);
    assert!(
        view.shaped_line_calls() > before,
        "TextArea 软换行必须消费 shaped_line"
    );
    assert_eq!(area.scroll_y(), 0.0, "测试高度必须容纳全部软换行");

    view.clear_frame();
    area.render(&mut view);
    let line_texts: Vec<String> = view.draws.iter().map(|(text, _)| text.clone()).collect();
    assert!(line_texts.len() >= 2, "窄宽混合 bidi 必须软换行");
    assert_eq!(
        line_texts.concat(),
        text,
        "软换行绘制不得丢/重复任何字符：{line_texts:?}"
    );
    let line_h = view.line_height(&style);

    let mut line_starts = Vec::with_capacity(line_texts.len());
    let mut start = 0usize;
    for line in &line_texts {
        line_starts.push(start);
        start += line.len();
    }
    assert_eq!(start, text.len());
    assert_eq!(area.visual_line_count(), line_texts.len());

    let mut inverted_edge_line = None;
    for (index, line) in line_texts.iter().enumerate() {
        let line_start = line_starts[index];
        let line_range = line_start..line_start + line.len();
        let (left_rel, right_rel) = visual_edges(&view, text, line_range, &style);
        if left_rel != 0 || right_rel != line.len() {
            inverted_edge_line = Some((index, left_rel, right_rel));
        }

        let y = PAD_Y + index as f32 * line_h + line_h * 0.5;
        click_area(&mut area, &view, PAD_X + 10.0, y);
        assert_eq!(
            area.visual_line_count(),
            line_texts.len(),
            "点击不应改变软换行行数"
        );

        // End 与 Home 分别从“行内点击”开始，避免把软换行边界的光标亲和
        // （同一字节同时是上一行 end / 下一行 start）混进视觉端点断言。
        key_area(&mut area, &view, Key::End, false);
        let end = area.cursor();
        assert_eq!(
            end,
            line_start + right_rel,
            "End 必须落到视觉右端：line={index}, line={line:?}, right_rel={right_rel}, lines={line_texts:?}"
        );
        assert_cluster_boundary(text, end, "TextArea End");

        click_area(&mut area, &view, PAD_X + 10.0, y);
        key_area(&mut area, &view, Key::Home, false);
        let home = area.cursor();
        assert_eq!(
            home,
            line_start + left_rel,
            "Home 必须落到视觉左端：line={index}, line={line:?}, left_rel={left_rel}, lines={line_texts:?}"
        );
        assert_cluster_boundary(text, home, "TextArea Home");
    }
    let (edge_line, _, _) = inverted_edge_line
        .expect("测试文本必须至少有一条 bidi 行的视觉端不等于逻辑端，否则 Home/End 回归无效");

    // 上下移动：选一个视觉 X 唯一的中间 caret，Down 后 Up 应回到同一逻辑位置。
    let line = &line_texts[0];
    let line_start = line_starts[0];
    let shape = shaped_line_in_paragraph(&view, text, line_start..line_start + line.len(), &style)
        .expect("首行必须含复杂脚本");
    let unique = shape
        .carets
        .iter()
        .filter(|caret| caret.offset > 0 && caret.offset < line.len())
        .find(|caret| {
            shape
                .carets
                .iter()
                .filter(|other| (other.x - caret.x).abs() <= 0.01)
                .count()
                == 1
        })
        .expect("首行必须存在视觉 X 唯一的中间 caret");
    let click_y = PAD_Y + line_h * 0.5;
    click_area(&mut area, &view, PAD_X + unique.x, click_y);
    assert_eq!(
        area.cursor(),
        line_start + unique.offset,
        "点击唯一视觉 caret 后必须精确落到该逻辑 offset"
    );
    let goal = unique.x;

    key_area(&mut area, &view, Key::Down, false);
    let down = area.cursor();
    assert_cluster_boundary(text, down, "TextArea Down");
    let next_line = &line_texts[1];
    let next_start = line_starts[1];
    assert!(
        down >= next_start && down <= next_start + next_line.len(),
        "Down 必须落到下一条可视行：down={down}, range={next_start}..{}",
        next_start + next_line.len()
    );
    let next_shape = shaped_line_in_paragraph(
        &view,
        text,
        next_start..next_start + next_line.len(),
        &style,
    )
    .expect("第二条可视行必须含复杂脚本");
    let down_x = next_shape
        .carets
        .iter()
        .find(|caret| caret.offset == down - next_start)
        .unwrap_or_else(|| {
            panic!(
                "Down 落点不在 shaped caret 表：offset={}, carets={:?}",
                down - next_start,
                next_shape.carets
            )
        })
        .x;
    let nearest = next_shape
        .carets
        .iter()
        .map(|caret| (caret.x - goal).abs())
        .fold(f32::INFINITY, f32::min);
    assert!(
        (down_x - goal).abs() <= nearest + 0.01,
        "Down 必须选最接近 goal X 的 caret：goal={goal}, chosen={down_x}, nearest={nearest}"
    );

    key_area(&mut area, &view, Key::Up, false);
    assert_eq!(
        area.cursor(),
        line_start + unique.offset,
        "Down→Up 必须回到原逻辑 caret（goal X 丢失会导致横向漂移）"
    );
    assert_cluster_boundary(text, area.cursor(), "TextArea Up");

    // 真实绘制一次：在包含 bidi 反转入点的软换行续行上选中整段 RTL run。
    let line_index = edge_line;
    let line = &line_texts[line_index];
    let line_start = line_starts[line_index];
    let line_range = line_start..line_start + line.len();
    let bidi = BidiParagraph::new(text, TextDirection::Auto);
    let runs = bidi.runs_for_line(line_range);
    let (_, stops) = shape_line_runs_with_caret_stops(&view, line, &style, &runs)
        .expect("含反转入点的行必须 shaped");
    let arabic_start = line.find("مرحبا").expect("续行必须含阿拉伯文 run");
    let arabic_end = arabic_start + "مرحبا".len();
    let x_start = stops
        .iter()
        .filter(|caret| caret.offset == arabic_start)
        .map(|caret| caret.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let x_end = stops
        .iter()
        .filter(|caret| caret.offset == arabic_end)
        .map(|caret| caret.x)
        .fold(f32::INFINITY, f32::min);
    let click_y = PAD_Y + line_index as f32 * line_h + line_h * 0.5;
    click_area(&mut area, &view, PAD_X + x_start, click_y);
    assert_eq!(area.cursor(), line_start + arabic_start);

    let cluster_count = cluster_boundaries("مرحبا").len() - 1;
    for step in 0..cluster_count {
        key_area(&mut area, &view, Key::Left, true);
        assert_cluster_boundary(
            text,
            area.cursor(),
            &format!("TextArea Shift+Left step {step}"),
        );
    }
    let selection = area.selection().expect("Shift+Left 必须产生选区");
    assert_cluster_boundary(text, selection.0, "TextArea selection start");
    assert_cluster_boundary(text, selection.1, "TextArea selection end");
    assert_eq!(
        area.cursor(),
        line_start + arabic_end,
        "Shift+Left 必须沿视觉方向覆盖整段 RTL run"
    );

    view.clear_frame();
    area.render(&mut view);
    let expected_width = (x_start - x_end).abs();
    let selection_rect = view
        .fills
        .iter()
        .find(|rect| {
            (rect.h - line_h).abs() <= 0.1
                && (rect.w - expected_width).abs() <= 0.5
                && rect.w > 2.0
                && (rect.y - (PAD_Y + line_index as f32 * line_h)).abs() <= 0.5
        })
        .unwrap_or_else(|| {
            panic!(
                "TextArea 选区未按视觉 min/max 绘制：line={line_index}, expected_w={expected_width}, fills={:?}",
                view.fills
            )
        });
    assert!(
        (selection_rect.x - (PAD_X + x_start.min(x_end))).abs() <= 0.5,
        "TextArea 选区左边界应为视觉最小值：rect={selection_rect:?}, x_start={x_start}, x_end={x_end}"
    );
    assert!(
        view.draws.iter().any(|(_, width)| *width > 1.0),
        "TextArea 真实 shaped 绘制必须产生正推进宽度"
    );
    assert!(
        view.red_pixels() > 0,
        "TextArea 真实 SoftBackend 渲染后必须出现文本墨迹像素"
    );
    view.assert_no_missing("TextArea mixed bidi");
}

fn assert_styled_bidi_draw_order(
    view: &ShapedSoft,
    spans: &[(&str, InlineStyle)],
    expected_order: &[&str],
    label: &str,
) {
    assert_eq!(
        view.draw_records.len(),
        expected_order.len(),
        "{label}: 绘制 run 数不符：{:?}",
        view.draw_records
    );
    for (index, expected) in expected_order.iter().enumerate() {
        assert_eq!(
            view.draw_records[index].text, *expected,
            "{label}: run {index} 视觉顺序错误：{:?}",
            view.draw_records
        );
    }

    let mut pen_x = 6.0f32;
    for (index, draw) in view.draw_records.iter().enumerate() {
        assert!(
            (draw.origin.x - pen_x).abs() <= 0.1,
            "{label}: run {index} 起点 {} 与前一 run 终点 {pen_x} 不连续",
            draw.origin.x
        );
        assert!(draw.width > 0.0, "{label}: run {index} 宽度非正");
        pen_x = draw.origin.x + draw.width;
    }

    let expected_width: f32 = spans
        .iter()
        .map(|(text, style)| {
            let text_style = inline_text_style(*style);
            view.shaped_line(text, &text_style)
                .map(|shape| shape.width)
                .unwrap_or_else(|| view.measure_text(text, &text_style).w)
        })
        .sum();
    let drawn_width: f32 = view.draw_records.iter().map(|draw| draw.width).sum();
    assert!(
        (drawn_width - expected_width).abs() <= 1.0,
        "{label}: 视觉重排后总宽度 {drawn_width} 与逻辑样式 run 宽度 {expected_width} 不一致"
    );
}

#[test]
fn shaped_rich_text_pure_rtl_style_spans_draw_right_to_left() {
    let spans = [
        ("مرحبا", InlineStyle::bold()),
        ("שלום", InlineStyle::italic()),
    ];
    let text: String = spans.iter().map(|(text, _)| *text).collect();
    let mut view = ShapedSoft::new(640, 96);
    let mut widget = StyledText::new("bidi.rich.pure-rtl");
    widget.push_paragraph(
        spans
            .iter()
            .map(|(text, style)| Span::styled(*text, *style))
            .collect(),
    );

    let _ = layout_styled(&mut widget, &view, 600.0);
    view.clear_frame();
    widget.render(&mut view);

    assert_styled_bidi_draw_order(&view, &spans, &["שלום", "مرحبا"], "pure RTL RichText");
    assert!(
        view.shaped_line(&text, &red_style())
            .is_some_and(|shape| shape.width > 1.0),
        "纯 RTL 多 span 必须走真实 shaping"
    );
    view.assert_no_missing("RichText pure RTL spans");
}

#[test]
fn shaped_rich_text_mixed_bidi_style_spans_follow_visual_order() {
    let spans = [
        ("abc ", InlineStyle::bold()),
        ("مرح", InlineStyle::italic()),
        ("با", InlineStyle::bold()),
        (" xyz", InlineStyle::italic()),
    ];
    let mut view = ShapedSoft::new(640, 96);
    let mut widget = StyledText::new("bidi.rich.mixed");
    widget.push_paragraph(
        spans
            .iter()
            .map(|(text, style)| Span::styled(*text, *style))
            .collect(),
    );

    let _ = layout_styled(&mut widget, &view, 600.0);
    view.clear_frame();
    widget.render(&mut view);

    assert_styled_bidi_draw_order(
        &view,
        &spans,
        &["abc ", "با", "مرح", " xyz"],
        "mixed bidi RichText",
    );
    view.assert_no_missing("RichText mixed bidi spans");
}

#[test]
fn neutral_punctuation_explicit_rtl_has_isolated_cache_and_pixels() {
    let mut view = ShapedSoft::new(160, 64);
    let style = red_style();
    let text = "()";

    assert!(
        view.shaped_line_directional(text, &style, TextDirection::Auto)
            .is_none(),
        "Auto 必须保持旧行为：纯中性标点不因新增 API 自动改走 shaping"
    );
    let ltr = view
        .shaped_line_directional(text, &style, TextDirection::Ltr)
        .expect("显式 LTR 必须绕过 needs_shaping");
    let rtl = view
        .shaped_line_directional(text, &style, TextDirection::Rtl)
        .expect("显式 RTL 必须绕过 needs_shaping");
    assert_eq!(ltr.carets.len(), 3, "两个字符应有三个光标停靠点");
    assert_eq!(rtl.carets.len(), 3, "两个字符应有三个光标停靠点");
    assert!(
        ltr.carets.windows(2).all(|pair| pair[0].x <= pair[1].x),
        "LTR 光标 X 应随逻辑偏移递增：{:?}",
        ltr.carets
    );
    assert!(
        rtl.carets.windows(2).all(|pair| pair[0].x >= pair[1].x),
        "RTL 光标 X 应随逻辑偏移递减：{:?}",
        rtl.carets
    );
    assert!(
        rtl.carets.first().unwrap().x > rtl.carets.last().unwrap().x,
        "纯标点在显式 RTL 下也必须从右向左排布：{:?}",
        rtl.carets
    );

    let rtl_again = view
        .shaped_line_directional(text, &style, TextDirection::Rtl)
        .expect("RTL 缓存命中");
    let ltr_again = view
        .shaped_line_directional(text, &style, TextDirection::Ltr)
        .expect("LTR 缓存命中");
    assert_eq!(rtl_again, rtl, "Ltr/Rtl 必须分槽，不能串缓存");
    assert_eq!(ltr_again, ltr, "Ltr/Rtl 必须分槽，不能串缓存");

    view.clear_frame();
    let auto_width = view.draw_text(Pos::new(4.0, 4.0), text, &style);
    let auto_pixels = view.backend.pixels().to_vec();
    view.clear_frame();
    let rtl_width =
        view.draw_text_directional(Pos::new(4.0, 4.0), text, &style, TextDirection::Rtl);
    let rtl_pixels = view.backend.pixels().to_vec();
    assert!(
        (rtl_width - rtl.width).abs() <= 0.1,
        "RTL 绘制推进 {rtl_width} 与度量 {} 必须同源",
        rtl.width
    );
    assert_ne!(
        auto_pixels, rtl_pixels,
        "纯标点的 RTL shaped 绘制不能与 Auto cell 绘制逐像素相同"
    );
    assert!(auto_width > 0.0 && rtl_width > 0.0);

    view.clear_frame();
    let direct_auto =
        view.draw_text_directional(Pos::new(4.0, 4.0), text, &style, TextDirection::Auto);
    let direct_auto_pixels = view.backend.pixels().to_vec();
    view.clear_frame();
    let legacy_auto = view.draw_text(Pos::new(4.0, 4.0), text, &style);
    assert!(
        (direct_auto - legacy_auto).abs() <= f32::EPSILON,
        "Auto 推进必须与旧 draw_text 完全一致"
    );
    assert_eq!(
        direct_auto_pixels,
        view.backend.pixels(),
        "Auto 必须逐像素委托旧 draw_text"
    );
}

#[test]
fn shaped_rich_text_rtl_punctuation_span_measures_and_draws_as_rtl() {
    let spans = [
        ("مرحبا", InlineStyle::bold()),
        ("()", InlineStyle::italic()),
        ("שלום", InlineStyle::bold()),
    ];
    let mut view = ShapedSoft::new(640, 96);
    let mut widget = StyledText::new("bidi.rich.rtl-punctuation");
    widget.push_paragraph(
        spans
            .iter()
            .map(|(text, style)| Span::styled(*text, *style))
            .collect(),
    );

    let _ = layout_styled(&mut widget, &view, 600.0);
    assert!(
        view.shaped_directions
            .borrow()
            .iter()
            .any(|(text, direction)| text == "()" && *direction == TextDirection::Rtl),
        "RichText 度量必须把 RTL 行内的纯标点 run 方向化：{:?}",
        view.shaped_directions.borrow()
    );
    assert!(
        !view
            .shaped_directions
            .borrow()
            .iter()
            .any(|(text, direction)| text == "()" && *direction == TextDirection::Auto),
        "RTL 纯标点不能在度量阶段退回 Auto/LTR：{:?}",
        view.shaped_directions.borrow()
    );
    view.clear_frame();
    widget.render(&mut view);

    let punctuation = view
        .draw_records
        .iter()
        .find(|record| record.text == "()")
        .unwrap_or_else(|| {
            panic!(
                "RTL 富文本必须保留独立标点样式 run，实际绘制：{:?}",
                view.draw_records
            )
        });
    assert_eq!(
        punctuation.direction,
        TextDirection::Rtl,
        "RTL 行内的纯中性标点样式 run 必须继承 RTL 方向：{:?}",
        view.draw_records
    );
    let expected = view
        .shaped_line_directional(
            "()",
            &inline_text_style(InlineStyle::italic()),
            TextDirection::Rtl,
        )
        .expect("真实后端必须支持方向化 shaping");
    assert!(
        (punctuation.width - expected.width).abs() <= 0.1,
        "标点 run 绘制宽度 {} 与 RTL 度量 {} 不一致",
        punctuation.width,
        expected.width
    );
    view.assert_no_missing("RichText RTL neutral punctuation");
}
