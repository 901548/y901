//! Text 2.0 deterministic property/fuzz audit on the real shaping backend.
//!
//! The generated cases are stable (fixed seeds), but cover mixed bidi,
//! non-monotonic caret tables, multi-codepoint emoji, combining clusters and
//! CJK line-breaking punctuation. Every measurement and draw below goes through
//! `SoftBackend + MyFontEngine + platform_fallback_paths()`.

#![cfg(feature = "shaping")]

use std::cell::Cell;

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    cluster_boundaries, Color, Constraints, EventCtx, Modifiers, MouseButton, Pos, Rect, RenderCtx,
    ShapedLineMetrics, Size, TextCaret, TextMetrics, TextStyle, UiEvent, Widget,
};
use y901_widgets::{InlineStyle, Span, StyledText, TextArea, TextInput};

const PAD_X: f32 = 8.0;
const PAD_Y: f32 = 4.0;

fn text_style() -> TextStyle {
    TextStyle::fg(Color::rgba(1.0, 0.12, 0.12, 1.0)).size(16.0)
}

#[derive(Clone, Debug)]
struct DrawRun {
    origin: Pos,
    text: String,
    width: f32,
}

struct ShapedProbe {
    backend: SoftBackend,
    draws: Vec<DrawRun>,
    shaped_calls: Cell<usize>,
    font_paths: Vec<String>,
    attempted_font_paths: Vec<String>,
}

impl ShapedProbe {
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
            draws: Vec::new(),
            shaped_calls: Cell::new(0),
            font_paths,
            attempted_font_paths,
        }
    }

    fn clear_frame(&mut self) {
        self.backend.clear();
        self.draws.clear();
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
                    "U+{:04X} {:?} x{count} (face={face:?}, path={path:?})",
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

impl TextMetrics for ShapedProbe {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.backend.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.shaped_calls.set(self.shaped_calls.get() + 1);
        self.backend.shaped_line(text, style)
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

impl RenderCtx for ShapedProbe {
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
        self.draws.push(DrawRun {
            origin,
            text: text.to_string(),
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

fn mount_input(input: &mut TextInput, metrics: &ShapedProbe, rect: Rect) {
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

fn mount_area(area: &mut TextArea, metrics: &ShapedProbe, rect: Rect) {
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

fn layout_styled(widget: &mut StyledText, metrics: &ShapedProbe, width: f32) -> Size {
    let mut cache = LayoutCache::new();
    let size = widget.measure(
        metrics,
        Constraints::loose(Size::new(width, 20_000.0)),
        &mut cache,
    );
    widget.arrange(Rect::new(0.0, 0.0, width, size.h), metrics, &mut cache);
    size
}

fn click_input(input: &mut TextInput, metrics: &ShapedProbe, x: f32, y: f32) {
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

fn click_area(area: &mut TextArea, metrics: &ShapedProbe, x: f32, y: f32) {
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

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn index(&mut self, len: usize) -> usize {
        (self.next() as usize) % len
    }
}

const MIXED_ATOMS: &[&str] = &[
    "a",
    "ii",
    "WW",
    " ",
    "abc",
    "مرحبا",
    "שלום",
    "中文",
    "，",
    "。",
    "（",
    "）",
    "「",
    "」",
    "e\u{301}",
    "👍🏽",
    "👨‍👩‍👧‍👦",
    "🇨🇳",
    "1️⃣",
];

fn mixed_case(seed: u64) -> String {
    let mut rng = XorShift64::new(0x9E37_79B9_7F4A_7C15 ^ seed);
    let count = 12 + (seed as usize % 7);
    let mut text = String::from("abc ");
    for index in 0..count {
        let atom = MIXED_ATOMS[rng.index(MIXED_ATOMS.len())];
        text.push_str(atom);
        if index + 1 < count && rng.next().is_multiple_of(5) {
            text.push(' ');
        }
    }
    text
}

fn has_visual_inversion(shape: &ShapedLineMetrics) -> bool {
    shape
        .carets
        .windows(2)
        .any(|pair| pair[1].x + 0.01 < pair[0].x)
}

fn caret_x_group(shape: &ShapedLineMetrics, x: f32) -> Vec<usize> {
    shape
        .carets
        .iter()
        .filter(|caret| (caret.x - x).abs() <= 0.01)
        .map(|caret| caret.offset)
        .collect()
}

/// Keep click samples farther apart than the controls' double-click tolerance.
///
/// Metric round-trips above still cover every cluster boundary; clicks are a
/// separate widget-level property, so selecting a deterministic subset avoids
/// turning two nearby carets into a word-selection gesture.
fn spaced_click_carets(shape: &ShapedLineMetrics) -> Vec<TextCaret> {
    let mut carets: Vec<TextCaret> = shape.carets.clone();
    carets.sort_by(|left, right| {
        left.x
            .total_cmp(&right.x)
            .then(left.offset.cmp(&right.offset))
    });
    let mut out: Vec<TextCaret> = Vec::new();
    for caret in carets {
        if out
            .last()
            .is_none_or(|previous| (caret.x - previous.x).abs() > 8.0)
        {
            out.push(caret);
        }
    }
    out
}

fn assert_cluster_boundary(text: &str, offset: usize, label: &str) {
    assert!(
        text.is_char_boundary(offset),
        "{label}: offset {offset} 落在 UTF-8 字符中间 (len={})",
        text.len()
    );
    assert!(
        cluster_boundaries(text).contains(&offset),
        "{label}: offset {offset} 不是 grapheme cluster 边界"
    );
}

fn assert_caret_roundtrip(
    metrics: &ShapedProbe,
    text: &str,
    style: &TextStyle,
    label: &str,
) -> ShapedLineMetrics {
    let shape = metrics
        .shaped_line(text, style)
        .unwrap_or_else(|| panic!("{label}: 测试串必须进入真实 shaping 路径"));
    let boundaries = cluster_boundaries(text);
    assert_eq!(
        shape.carets.first().map(|caret| caret.offset),
        Some(0),
        "{label}: shaped caret 表必须包含起点 0: {:?}",
        shape.carets
    );
    assert_eq!(
        shape.carets.last().map(|caret| caret.offset),
        Some(text.len()),
        "{label}: shaped caret 表必须包含文本末尾 {}: {:?}",
        text.len(),
        shape.carets
    );
    assert!(
        shape.carets.iter().all(|caret| caret.x.is_finite()),
        "{label}: shaped caret X 必须有限: {:?}",
        shape.carets
    );
    assert!(
        shape
            .carets
            .windows(2)
            .all(|pair| pair[0].offset < pair[1].offset),
        "{label}: shaped caret offset 必须严格递增: {:?}",
        shape.carets
    );
    assert!(
        boundaries
            .iter()
            .all(|boundary| shape.carets.iter().any(|caret| caret.offset == *boundary)),
        "{label}: 每个 grapheme 边界都必须有 caret 停靠点: \
         boundaries={boundaries:?}, carets={:?}",
        shape.carets
    );
    assert!(
        shape
            .carets
            .iter()
            .all(|caret| boundaries.contains(&caret.offset)),
        "{label}: shaped caret 不在 cluster 边界: {:?}",
        shape.carets
    );

    for caret in &shape.carets {
        let group = caret_x_group(&shape, caret.x);
        let hit = metrics.caret_offset(text, caret.x, style);
        assert_cluster_boundary(text, hit, label);
        assert!(
            group.contains(&hit),
            "{label}: x={} 反查 offset={hit} 不在同 x 组 {:?}，carets={:?}",
            caret.x,
            group,
            shape.carets
        );
        let back = metrics.caret_x(text, hit, style);
        assert!(
            (back - caret.x).abs() <= 0.01,
            "{label}: x={} -> offset={hit} -> x={back} 不稳定",
            caret.x
        );
        if group.len() == 1 {
            assert_eq!(
                hit, caret.offset,
                "{label}: 唯一 visual x 必须往返到原 cluster 边界"
            );
        }
    }
    shape
}

fn sorted_non_whitespace(text: &str) -> Vec<char> {
    let mut chars: Vec<char> = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    chars.sort_unstable();
    chars
}

fn draw_lines(runs: &[DrawRun]) -> Vec<Vec<&DrawRun>> {
    let mut lines: Vec<Vec<&DrawRun>> = Vec::new();
    for run in runs {
        match lines.last_mut() {
            Some(line)
                if line
                    .first()
                    .is_some_and(|first| (first.origin.y - run.origin.y).abs() <= 0.01) =>
            {
                line.push(run);
            }
            _ => lines.push(vec![run]),
        }
    }
    lines
}

fn assert_runs_are_contiguous(lines: &[Vec<&DrawRun>], label: &str) {
    for (line_index, line) in lines.iter().enumerate() {
        let mut pen_x = 6.0;
        for (run_index, run) in line.iter().enumerate() {
            assert!(
                (run.origin.x - pen_x).abs() <= 0.1,
                "{label}: line {line_index} run {run_index} 起点 {} 与前一 run 终点 {pen_x} 不连续",
                run.origin.x
            );
            assert!(run.width >= 0.0, "{label}: run 宽度为负: {}", run.width);
            pen_x = run.origin.x + run.width;
        }
    }
}

#[test]
fn shaped_text_input_caret_property_at_cluster_boundaries() {
    let style = text_style();
    let mut probe = ShapedProbe::new(1_000, 80);
    let mut shaped_cases = 0usize;

    for seed in 0..24u64 {
        let text = mixed_case(seed);
        let label = format!("TextInput seed={seed} text={text:?}");
        let shape = assert_caret_roundtrip(&probe, &text, &style, &label);
        assert!(
            shape.width < 900.0,
            "{label}: 属性用例必须完整落在输入框视口内，width={}",
            shape.width
        );
        shaped_cases += 1;

        let mut input = TextInput::new(format!("property.input.{seed}"))
            .with_text(&text)
            .style(style);
        probe.clear_frame();
        mount_input(&mut input, &probe, Rect::new(0.0, 0.0, 960.0, 32.0));

        for caret in spaced_click_carets(&shape) {
            let group = caret_x_group(&shape, caret.x);
            click_input(&mut input, &probe, PAD_X + caret.x, 16.0);
            let cursor = input.cursor();
            assert_cluster_boundary(&text, cursor, &label);
            assert!(
                group.contains(&cursor),
                "{label}: 点击 x={} 落到 offset={cursor}，同 x 组={group:?}",
                caret.x
            );
            if group.len() == 1 {
                assert_eq!(
                    cursor, caret.offset,
                    "{label}: 唯一 visual x 点击必须落到对应 cluster 边界"
                );
            }
        }

        probe.clear_frame();
        input.render(&mut probe);
        assert_eq!(probe.draws.len(), 1, "{label}: TextInput 应整串绘制一次");
        assert_eq!(probe.draws[0].text, text);
        assert!(probe.red_pixels() > 0, "{label}: 必须出现真实墨迹");
        probe.assert_no_missing(&label);
    }

    assert_eq!(shaped_cases, 24);
}

#[test]
fn shaped_text_area_wrap_and_caret_property() {
    let style = text_style();
    let mut probe = ShapedProbe::new(600, 2_000);
    let line_h = probe.line_height(&style);
    let mut inverted_lines = 0usize;
    let mut shaped_lines = 0usize;

    for seed in 0..16u64 {
        let text = mixed_case(seed);
        let label = format!("TextArea seed={seed} text={text:?}");
        let mut area = TextArea::new(format!("property.area.{seed}"))
            .with_text(&text)
            .style(style)
            .wrap(true);
        probe.clear_frame();
        mount_area(&mut area, &probe, Rect::new(0.0, 0.0, 240.0, 1_800.0));
        assert_eq!(area.scroll_y(), 0.0, "{label}: 测试高度必须容纳全部行");

        probe.clear_frame();
        area.render(&mut probe);
        let lines: Vec<String> = probe.draws.iter().map(|run| run.text.clone()).collect();
        assert!(!lines.is_empty(), "{label}: 至少应绘制一行");
        assert_eq!(
            lines.concat(),
            text,
            "{label}: TextArea 折行绘制不得丢失或重复文本，lines={lines:?}"
        );
        assert_eq!(
            area.visual_line_count(),
            lines.len(),
            "{label}: measure 行数与 render 行数不一致"
        );

        let mut line_start = 0usize;
        for (line_index, line) in lines.iter().enumerate() {
            let line_end = line_start + line.len();
            assert_cluster_boundary(&text, line_start, &label);
            assert_cluster_boundary(&text, line_end, &label);
            assert_eq!(&text[line_start..line_end], line);

            let Some(_) = probe.shaped_line(line, &style) else {
                line_start = line_end;
                continue;
            };
            shaped_lines += 1;
            let shape =
                assert_caret_roundtrip(&probe, line, &style, &format!("{label} line={line_index}"));
            if has_visual_inversion(&shape) {
                inverted_lines += 1;
            }

            let y = PAD_Y + line_index as f32 * line_h + line_h * 0.5;
            for caret in spaced_click_carets(&shape) {
                if caret.x > 224.0 {
                    continue;
                }
                let group = caret_x_group(&shape, caret.x);
                click_area(&mut area, &probe, PAD_X + caret.x, y);
                let cursor = area.cursor();
                assert_cluster_boundary(&text, cursor, &label);
                assert!(
                    (line_start..=line_end).contains(&cursor),
                    "{label}: 点击 line={line_index} x={} 落到行外 offset={cursor}",
                    caret.x
                );
                if group.len() == 1 {
                    assert_eq!(
                        cursor,
                        line_start + caret.offset,
                        "{label}: line={line_index} 唯一 visual x 未落到对应 boundary"
                    );
                }
            }
            line_start = line_end;
        }
        assert_eq!(line_start, text.len(), "{label}: 行区间必须完整覆盖原文");
        probe.assert_no_missing(&label);
    }

    assert!(
        shaped_lines > 0,
        "TextArea 属性样本必须实际覆盖 shaped 可视行"
    );
    assert!(
        inverted_lines > 0,
        "混合 bidi 属性集必须实际产生非单调 caret 表"
    );
}

#[test]
fn shaped_rich_text_wrap_runs_and_caret_property() {
    let style = text_style();
    let mut probe = ShapedProbe::new(600, 2_000);
    let mut measured_nonmonotonic = false;

    for seed in 0..16u64 {
        let text = mixed_case(seed);
        let boundaries = cluster_boundaries(&text);
        let split = boundaries[(boundaries.len() / 2).max(1).min(boundaries.len() - 1)];
        let first = &text[..split];
        let second = &text[split..];
        let mut widget = StyledText::new(format!("property.rich.{seed}"));
        widget.push_paragraph(vec![
            Span::styled(first, InlineStyle::bold()),
            Span::styled(second, InlineStyle::italic()),
        ]);

        let size = layout_styled(&mut widget, &probe, 180.0);
        assert!(size.h > 0.0);
        probe.clear_frame();
        widget.render(&mut probe);
        let lines = draw_lines(&probe.draws);
        assert!(lines.len() >= 2, "seed={seed}: 窄宽混合文本必须折行");
        assert_runs_are_contiguous(&lines, &format!("RichText seed={seed}"));

        let rendered: String = lines
            .iter()
            .flat_map(|line| line.iter().map(|run| run.text.as_str()))
            .collect();
        assert_eq!(
            sorted_non_whitespace(&rendered),
            sorted_non_whitespace(&text),
            "seed={seed}: RichText 折行不得丢失或重复非空白字符（bidi 绘制顺序可重排），\
             lines={lines:?}"
        );

        if let Some(shape) = probe.shaped_line(&text, &style) {
            measured_nonmonotonic |= has_visual_inversion(&shape);
        }
        for (line_index, line) in lines.iter().enumerate() {
            for (run_index, run) in line.iter().enumerate() {
                let run_text = &run.text;
                let Some(shape) = probe.shaped_line(run_text, &style) else {
                    continue;
                };
                assert!(
                    shape
                        .carets
                        .iter()
                        .all(|caret| cluster_boundaries(run_text).contains(&caret.offset)),
                    "seed={seed} line={line_index} run={run_index}: caret 不在 cluster 边界"
                );
                for caret in &shape.carets {
                    let hit = probe.caret_offset(run_text, caret.x, &style);
                    assert_cluster_boundary(
                        run_text,
                        hit,
                        &format!("RichText seed={seed} line={line_index} run={run_index}"),
                    );
                    let back = probe.caret_x(run_text, hit, &style);
                    assert!(
                        (back - caret.x).abs() <= 0.01,
                        "seed={seed} line={line_index} run={run_index}: \
                         x={} -> {hit} -> {back}",
                        caret.x
                    );
                }
            }
        }
        probe.assert_no_missing(&format!("RichText seed={seed}"));
    }

    assert!(
        measured_nonmonotonic,
        "RichText 属性样本必须覆盖非单调 shaped caret 表"
    );
}

fn cjk_shaped_text() -> &'static str {
    "中文，👨‍👩‍👧‍👦测试。括号（内容）引号「文本」书名《测试》一二三，四五。"
}

#[test]
fn shaped_cjk_kinsoku_property_area_and_rich_text() {
    let style = text_style();
    let text = cjk_shaped_text();
    let mut probe = ShapedProbe::new(600, 2_000);

    for width in [64.0f32, 80.0, 96.0, 112.0] {
        let mut area = TextArea::new(format!("property.kinsoku.area.{width}"))
            .with_text(text)
            .style(style)
            .wrap(true);
        probe.clear_frame();
        mount_area(&mut area, &probe, Rect::new(0.0, 0.0, width, 1_800.0));
        probe.clear_frame();
        area.render(&mut probe);
        let lines: Vec<String> = probe.draws.iter().map(|run| run.text.clone()).collect();
        assert_eq!(
            lines.concat(),
            text,
            "TextArea width={width}: 禁则折行不得丢字"
        );
        assert!(
            lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line)
                    && !y901_ui::wrap::line_ends_forbidden(line)),
            "TextArea width={width}: shaped CJK 行首/行尾违反禁则: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| probe.shaped_line(line, &style).is_some()),
            "TextArea width={width}: 至少一条行必须走真实 shaped 布局"
        );
        probe.assert_no_missing(&format!("TextArea kinsoku width={width}"));

        let mut rich = StyledText::new(format!("property.kinsoku.rich.{width}"));
        rich.push_paragraph(vec![
            Span::new("中文，👨‍👩‍👧‍👦"),
            Span::styled(
                "测试。括号（内容）引号「文本」书名《测试》一二三，四五。",
                InlineStyle::italic(),
            ),
        ]);
        let _ = layout_styled(&mut rich, &probe, width);
        probe.clear_frame();
        rich.render(&mut probe);
        let grouped = draw_lines(&probe.draws);
        assert_runs_are_contiguous(&grouped, &format!("RichText kinsoku width={width}"));
        let rich_lines: Vec<String> = grouped
            .iter()
            .map(|line| line.iter().map(|run| run.text.as_str()).collect())
            .collect();
        assert_eq!(
            rich_lines.concat(),
            text,
            "RichText width={width}: 禁则折行不得丢字"
        );
        assert!(
            rich_lines.iter().all(|line| {
                !y901_ui::wrap::line_starts_forbidden(line)
                    && !y901_ui::wrap::line_ends_forbidden(line)
            }),
            "RichText width={width}: shaped CJK 行首/行尾违反禁则: {rich_lines:?}"
        );
        probe.assert_no_missing(&format!("RichText kinsoku width={width}"));
    }
}

#[test]
fn shaped_nonmonotonic_bidi_emoji_falls_back_without_losing_ranges() {
    let style = text_style();
    let text = "abc مرحبا 👨‍👩‍👧‍👦 שלום 👍🏽 xyz 1️⃣ 中文，مرحبا";
    let mut probe = ShapedProbe::new(600, 1_200);
    let full = probe
        .shaped_line(text, &style)
        .expect("mixed bidi + emoji must shape");
    assert!(
        has_visual_inversion(&full),
        "测试串必须产生非单调 caret 表: {:?}",
        full.carets
    );

    let mut area = TextArea::new("property.nonmonotonic.area")
        .with_text(text)
        .style(style)
        .wrap(true);
    mount_area(&mut area, &probe, Rect::new(0.0, 0.0, 220.0, 1_100.0));
    probe.clear_frame();
    area.render(&mut probe);
    let lines: Vec<String> = probe.draws.iter().map(|run| run.text.clone()).collect();
    assert_eq!(
        lines.concat(),
        text,
        "非单调回退折行不得丢字/重叠: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .filter_map(|line| probe.shaped_line(line, &style))
            .any(|shape| has_visual_inversion(&shape)),
        "至少一条回退可视行仍必须是非单调 bidi"
    );
    assert!(probe.red_pixels() > 0);
    probe.assert_no_missing("non-monotonic bidi + emoji");
}
