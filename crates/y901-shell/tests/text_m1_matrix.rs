//! 0.12 M1 跨控件真实 shaping 文本矩阵。
//!
//! 这里不使用“字符数 × 8px”的测试替身：所有布局、折行、光标和绘制都必须经过
//! `SoftBackend + MyFontEngine + platform_fallback_paths()`。矩阵覆盖 Thai、
//! emoji ZWJ/肤色/keycap、CJK 与阿拉伯混排，并在每次绘制后检查缺字诊断，
//! 避免“文字没显示”被测试静默放过。

#![cfg(feature = "shaping")]

use std::cell::Cell;
use std::collections::BTreeMap;

use y901_render::font::GlyphCoverage;
use y901_render::soft::SoftBackend;
use y901_render::{FontEngine, MyFontEngine};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    cluster_boundaries, Color, Constraints, EventCtx, Key, Modifiers, MouseButton, Pos, Rect,
    RenderCtx, ShapedLineMetrics, Size, TextMetrics, TextStyle, UiEvent, Widget,
};
use y901_widgets::{Span, StyledText, TextArea, TextInput, TextLabel};

#[derive(Debug)]
struct DrawCall {
    origin: Pos,
    text: String,
    style: TextStyle,
    width: f32,
}

/// 真实软后端；同时保留字体面诊断信息，缺字失败时能指出具体 Unicode 码点。
struct RecordingCtx {
    backend: SoftBackend,
    draws: Vec<DrawCall>,
    /// `TextMetrics::shaped_line` 的调用次数：控件若真的消费 shaped 结果，这个值必须增长。
    shaped_queries: Cell<usize>,
    /// `TextMetrics::measure_text` 的调用次数。`TextLabel` 的折行入口是
    /// `measure_with -> measure_text`，它同样由 SoftBackend 内部执行 shaping。
    measure_queries: Cell<usize>,
    /// face 0 是主字体，之后按 `push_fallback` 成功顺序排列。
    font_paths: Vec<String>,
    attempted_font_paths: Vec<String>,
    face_by_char: BTreeMap<char, Option<u16>>,
    coverage_by_char: BTreeMap<char, GlyphCoverage>,
}

impl RecordingCtx {
    fn new(width: u32, height: u32, probe_text: &str) -> Self {
        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let primary_path = y901_render::default_test_font_path();
        let primary = y901_render::load_font(&primary_path).unwrap_or_else(|err| {
            panic!("无法读取主测试字体 {primary_path}: {err}");
        });
        let mut engine = MyFontEngine::new(primary, 16.0, cell).expect("主测试字体必须可被解析");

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

        let mut face_by_char = BTreeMap::new();
        let mut coverage_by_char = BTreeMap::new();
        for ch in probe_text.chars() {
            if face_by_char.contains_key(&ch) {
                continue;
            }
            face_by_char.insert(ch, engine.face_for(ch));
            coverage_by_char.insert(ch, engine.glyph_coverage(ch));
        }

        Self {
            backend: SoftBackend::new_headless(width, height, Box::new(engine), cell)
                .expect("soft backend"),
            draws: Vec::new(),
            shaped_queries: Cell::new(0),
            measure_queries: Cell::new(0),
            font_paths,
            attempted_font_paths,
            face_by_char,
            coverage_by_char,
        }
    }

    fn missing_detail(&self, ch: char) -> String {
        let face = self.face_by_char.get(&ch).copied().flatten();
        let face_path = face.and_then(|index| self.font_paths.get(index as usize));
        let coverage = self
            .coverage_by_char
            .get(&ch)
            .copied()
            .unwrap_or(GlyphCoverage::Missing);
        format!(
            "U+{:04X} {:?}（face={:?}, path={:?}, coverage={:?}）",
            ch as u32, ch, face, face_path, coverage
        )
    }

    fn assert_no_unexpected_missing(&self, label: &str) {
        // SoftBackend 目前的覆盖统计按“原文字符”查询 cmap；emoji tag（U+E0020..E007F）、
        // VS、ZWJ 等 shaping 格式字符本来就不应有独立字形，却会被记成 Missing。
        // 这些字符不产生独立墨迹，测试只把真正需要 cmap 的可见字符算作缺字；
        // 可见字符缺失仍会带上 Unicode 码点、face 与字体路径失败。
        let raw = self.backend.missing_glyph_occurrences();
        let ignored: Vec<(char, u64)> = raw
            .iter()
            .filter(|(ch, _)| !shaping_coverage_required(*ch))
            .copied()
            .collect();
        if !ignored.is_empty() {
            eprintln!(
                "[matrix] {label}: SoftBackend 覆盖统计把 shaping 格式字符计为缺字（已知诊断噪声，\
                 不参与可见缺字断言）: {ignored:?}"
            );
        }
        let occurrences: Vec<(char, u64)> = raw
            .into_iter()
            .filter(|(ch, _)| shaping_coverage_required(*ch))
            .collect();
        if occurrences.is_empty() {
            return;
        }

        let details = occurrences
            .iter()
            .map(|(ch, _)| self.missing_detail(*ch))
            .collect::<Vec<_>>();
        panic!(
            "{label}: 真实 shaped 绘制后出现缺字。\n\
             缺失字符: {details:#?}\n\
             出现次数: {occurrences:?}\n\
             已加载字体链: {:#?}\n\
             尝试过的字体候选: {:#?}",
            self.font_paths, self.attempted_font_paths
        );
    }

    fn shaped_line_calls(&self) -> usize {
        self.shaped_queries.get()
    }

    #[allow(dead_code)]
    fn measure_text_calls(&self) -> usize {
        self.measure_queries.get()
    }

    fn clear_canvas(&mut self) {
        self.backend.clear();
    }

    /// 清屏后有多少像素不再是清屏色。只用于 TextLabel 这种没有背景装饰的控件。
    fn ink_pixel_count(&self) -> usize {
        let bg = self
            .backend
            .pixel(self.backend.width() - 1, self.backend.height() - 1)
            .unwrap_or(0);
        let mut count = 0usize;
        for y in 0..self.backend.height() {
            for x in 0..self.backend.width() {
                if self.backend.pixel(x, y) != Some(bg) {
                    count += 1;
                }
            }
        }
        count
    }
}

impl TextMetrics for RecordingCtx {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.measure_queries.set(self.measure_queries.get() + 1);
        self.backend.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.shaped_queries.set(self.shaped_queries.get() + 1);
        self.backend.shaped_line(text, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        self.backend.line_height(style)
    }

    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        self.backend.ink_bounds(style)
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        self.backend.caret_x(text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        self.backend.caret_offset(text, x, style)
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

fn text_style() -> TextStyle {
    TextStyle::fg(Color::WHITE).size(16.0)
}

fn strip_whitespace(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

/// 与 shaping 选面内部的“必须由 cmap 提供字形”口径保持一致。
///
/// 这组字符由 shaper 解释（ZWJ/VS/tag/bidi controls），本身不产生独立墨迹；
/// 它们不应该出现在缺字诊断里。可见字符仍然逐个参与断言。
fn shaping_coverage_required(ch: char) -> bool {
    if ch.is_control() || ch.is_whitespace() {
        return false;
    }
    !matches!(
        ch as u32,
        0x00AD
            | 0x061C
            | 0x180B..=0x180D
            | 0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

fn rendered_lines(draws: &[DrawCall]) -> Vec<String> {
    rendered_lines_with_width(draws)
        .into_iter()
        .map(|(text, _)| text)
        .collect()
}

fn rendered_lines_with_width(draws: &[DrawCall]) -> Vec<(String, f32)> {
    let mut lines: Vec<(f32, String, f32)> = Vec::new();
    for draw in draws {
        if let Some((last_y, last_text, last_width)) = lines.last_mut() {
            if (*last_y - draw.origin.y).abs() <= 0.01 {
                last_text.push_str(&draw.text);
                *last_width += draw.width;
                continue;
            }
        }
        lines.push((draw.origin.y, draw.text.clone(), draw.width));
    }
    lines
        .into_iter()
        .map(|(_, text, width)| (text, width))
        .collect()
}

#[test]
fn thai_label_wraps_on_real_shaped_widths() {
    let text = "ภาษาไทยกำลังทดสอบการตัดบรรทัด";
    let mut ctx = RecordingCtx::new(640, 480, text);
    let style = text_style();
    let line_h = ctx.line_height(&style);
    assert!(line_h > 0.0);

    let shaped = ctx
        .shaped_line(text, &style)
        .expect("Thai 文本必须进入真实 shaping 路径");
    assert!(shaped.width > 1.0, "Thai shaped 宽度必须为正");

    let avail_w = 96.0;
    let mut label = TextLabel::new("matrix.thai.wrap", text)
        .wrap(true)
        .size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(
        &ctx,
        Constraints::loose(Size::new(avail_w, 4096.0)),
        &mut cache,
    );
    let expected_lines = (measured.h / line_h).round() as usize;
    assert!(expected_lines >= 2, "Thai 长句必须折成多行");
    assert!(
        (measured.h - line_h * expected_lines as f32).abs() <= 0.01,
        "测量高度必须是整数行高：h={}, line_h={line_h}",
        measured.h
    );

    label.arrange(Rect::new(0.0, 0.0, avail_w, measured.h), &ctx, &mut cache);
    ctx.draws.clear();
    label.render(&mut ctx);

    assert_eq!(
        ctx.draws.len(),
        expected_lines,
        "绘制行数必须与测量行数一致"
    );
    let mut rendered = String::new();
    for draw in &ctx.draws {
        assert_eq!(draw.style.size, Some(16.0), "量画字号必须同源");
        let width = ctx.measure_text(&draw.text, &style).w;
        let cluster_count = cluster_boundaries(&draw.text).len().saturating_sub(1);
        assert!(
            width <= avail_w + 0.01 || cluster_count <= 1,
            "行 {:?} 宽 {width} 超过可用宽度 {avail_w}；只有单簇超宽可例外",
            draw.text
        );
        rendered.push_str(&draw.text);
    }
    assert_eq!(
        strip_whitespace(&rendered),
        strip_whitespace(text),
        "Thai 折行绘制不得丢失非空白字符"
    );
    assert_no_unexpected_missing(&ctx, "Thai Label");
}

#[test]
fn emoji_input_backspace_and_clicks_stay_on_cluster_boundaries() {
    let text = "A👨‍👩‍👧‍👦👍🏽1️⃣";
    let mut ctx = RecordingCtx::new(420, 80, text);
    let style = text_style();
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("含 ZWJ/VS16 的 emoji 必须进入 shaped 路径");
    assert!(shaped.width > 1.0);
    assert!(!shaped.carets.is_empty(), "shaped emoji 必须提供光标停靠点");

    let boundaries = cluster_boundaries(text);
    assert!(
        boundaries.len() >= 4,
        "测试文本应包含多个 emoji cluster，实得 {boundaries:?}"
    );
    for caret in &shaped.carets {
        assert!(
            boundaries.contains(&caret.offset),
            "shaped caret 必须落在 cluster 边界：{caret:?}, boundaries={boundaries:?}"
        );
    }

    let mut input = TextInput::new("matrix.emoji.input").with_text(text);
    mount_input(&mut input, &ctx);

    // 点击每个 shaped 光标停靠点，验证 TextInput 消费的是同一份 shaped 光标表。
    for caret in &shaped.carets {
        click_input(&mut input, 8.0 + caret.x);
        assert_eq!(
            input.cursor(),
            caret.offset,
            "点击 shaped caret x={} 后落点错误",
            caret.x
        );
    }

    // 回到文本末尾，Backspace 必须删掉整个最后一个 cluster。
    click_input(&mut input, 8.0 + shaped.carets.last().unwrap().x);
    assert_eq!(input.cursor(), text.len());
    let last_cluster_start = boundaries[boundaries.len() - 2];
    send_backspace(&mut input);
    assert_eq!(
        input.text(),
        &text[..last_cluster_start],
        "Backspace 必须删除整个 keycap cluster，而不是只删组合符"
    );
    assert_eq!(input.cursor(), last_cluster_start);

    // 再删一次肤色 cluster，验证删除边界不是字符边界。
    let after_keycap = input.text().to_string();
    let after_keycap_boundaries = cluster_boundaries(&after_keycap);
    let skin_cluster_start = after_keycap_boundaries[after_keycap_boundaries.len() - 2];
    send_backspace(&mut input);
    assert_eq!(input.text(), &after_keycap[..skin_cluster_start]);
    assert_eq!(input.cursor(), skin_cluster_start);

    ctx.draws.clear();
    input.render(&mut ctx);
    assert_no_unexpected_missing(&ctx, "emoji TextInput");
}

#[test]
fn zwj_emoji_label_and_area_wrap_without_splitting_clusters() {
    let cluster = "👨‍👩‍👧‍👦";
    let text = cluster.repeat(3);
    let mut ctx = RecordingCtx::new(640, 480, &text);
    let style = text_style();
    let line_h = ctx.line_height(&style);
    assert!(
        y901_render::text::needs_shaping(&text),
        "ZWJ 家族 emoji 必须启用 shaped 路径"
    );
    let cluster_shape = ctx
        .shaped_line(cluster, &style)
        .expect("ZWJ 家族 emoji 必须产生 shaped 行");
    assert!(cluster_shape.width > 1.0);

    let boundaries = cluster_boundaries(&text);
    assert_eq!(
        boundaries.len(),
        4,
        "三个家族 emoji 应形成三个 cluster（含末尾边界），实得 {boundaries:?}"
    );

    // 两簇加一点余量：每行最多两个完整 cluster，第三簇必须到下一行。
    let avail_w = cluster_shape.width * 2.0 + 1.0;
    let mut label = TextLabel::new("matrix.zwj.label", &text)
        .wrap(true)
        .size(16.0);
    let mut cache = LayoutCache::new();
    let before = ctx.shaped_line_calls();
    let measured = label.measure(
        &ctx,
        Constraints::loose(Size::new(avail_w, 4096.0)),
        &mut cache,
    );
    assert!(
        ctx.shaped_line_calls() > before,
        "ZWJ TextLabel 折行必须消费 SoftBackend 的 shaping 度量"
    );
    let measured_lines = (measured.h / line_h).round() as usize;
    assert!(measured_lines >= 2, "窄宽下三个家族 emoji 必须折行");

    label.arrange(Rect::new(0.0, 0.0, avail_w, measured.h), &ctx, &mut cache);
    ctx.draws.clear();
    label.render(&mut ctx);
    let label_lines = rendered_lines_with_width(&ctx.draws);
    assert_eq!(
        measured_lines,
        label_lines.len(),
        "ZWJ TextLabel 测量行数与绘制行数必须一致：{label_lines:?}"
    );
    let mut line_start = 0usize;
    for (line, width) in &label_lines {
        let line_end = line_start + line.len();
        assert!(
            boundaries.contains(&line_start) && boundaries.contains(&line_end),
            "ZWJ TextLabel 折行拆开了 cluster：line={line:?}, range={line_start}..{line_end}"
        );
        assert!(
            *width <= avail_w + 0.01,
            "ZWJ TextLabel 行宽 {width} 超过可用宽度 {avail_w}: {line:?}"
        );
        line_start = line_end;
    }
    assert_eq!(
        label_lines
            .iter()
            .map(|(line, _)| line.as_str())
            .collect::<String>(),
        text,
        "ZWJ TextLabel 折行不得丢失或重复字符"
    );
    assert_no_unexpected_missing(&ctx, "ZWJ TextLabel");

    // TextArea 的真实内宽是 rect.w - 16（左右各 8px）。用同一个两簇宽度
    // 验证软换行也只在 cluster 边界断开，并且 measure/render 共用结果。
    let mut area = TextArea::new("matrix.zwj.area").with_text(&text).wrap(true);
    let area_rect = Rect::new(0.0, 0.0, avail_w + 16.0, 400.0);
    let area_inner_w = avail_w;
    let before = ctx.shaped_line_calls();
    mount_area(&mut area, &ctx, area_rect);
    assert!(
        ctx.shaped_line_calls() > before,
        "ZWJ TextArea 软换行必须消费 shaped_line"
    );
    let visual_lines = area.visual_line_count();
    assert!(visual_lines >= 2, "窄宽下 ZWJ TextArea 必须折行");

    ctx.draws.clear();
    area.render(&mut ctx);
    assert_eq!(
        visual_lines,
        ctx.draws.len(),
        "ZWJ TextArea 测量行数与绘制行数必须一致"
    );
    let mut line_start = 0usize;
    for draw in &ctx.draws {
        let line_end = line_start + draw.text.len();
        assert!(
            boundaries.contains(&line_start) && boundaries.contains(&line_end),
            "ZWJ TextArea 软换行拆开了 cluster：line={:?}, range={line_start}..{line_end}",
            draw.text
        );
        assert!(
            draw.width <= area_inner_w + 0.01,
            "ZWJ TextArea 行 {:?} 宽 {} 超过内宽 {area_inner_w}",
            draw.text,
            draw.width
        );
        line_start = line_end;
    }
    assert_eq!(
        ctx.draws
            .iter()
            .map(|draw| draw.text.as_str())
            .collect::<String>(),
        text,
        "ZWJ TextArea 软换行不得丢失或重复字符"
    );
    assert_no_unexpected_missing(&ctx, "ZWJ TextArea");
}

#[test]
fn emoji_without_zwj_or_variation_selector_still_enters_shaped_path() {
    // 这三种序列都靠“修饰符/区域指示符/tag”成簇，不含 ZWJ 或 VS16。
    // 触发条件若只看复杂脚本和组合记号，它们会退回 cell 路径并绕过整簇选面。
    let text = "A👍🏽🇨🇳\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
    let ctx = RecordingCtx::new(420, 80, text);
    let style = text_style();
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("无 ZWJ/VS 的多码点 emoji 也必须进入 shaped 路径");
    assert!(shaped.width > 1.0);

    let boundaries = cluster_boundaries(text);
    assert_eq!(
        boundaries.len(),
        5,
        "A + 肤色 + 区域旗 + tag 旗应形成 4 个 cluster（含末尾边界），实得 {boundaries:?}"
    );
    for caret in &shaped.carets {
        assert!(
            boundaries.contains(&caret.offset),
            "shaped caret 必须落在 cluster 边界：{caret:?}, boundaries={boundaries:?}"
        );
    }
}

fn assert_text_input_shaped_case(id: &str, text: &str) {
    let mut ctx = RecordingCtx::new(420, 80, text);
    let style = text_style();
    assert!(
        y901_render::text::needs_shaping(text),
        "{id}: 测试文本必须启用 shaped 路径"
    );

    let mut input = TextInput::new(id).with_text(text);
    let before = ctx.shaped_line_calls();
    mount_input(&mut input, &ctx);
    assert!(
        ctx.shaped_line_calls() > before,
        "{id}: TextInput::arrange 必须消费 shaped_line"
    );

    let shaped = ctx
        .shaped_line(text, &style)
        .unwrap_or_else(|| panic!("{id}: 必须产生 shaped_line"));
    assert!(shaped.width > 1.0);
    let boundaries = cluster_boundaries(text);
    let max_visual_cluster_step = boundaries
        .windows(2)
        .map(|pair| (ctx.caret_x(text, pair[0], &style) - ctx.caret_x(text, pair[1], &style)).abs())
        .fold(0.0f32, f32::max)
        .max(1.0);
    let mut previous_x = None;
    for caret in &shaped.carets {
        assert!(
            boundaries.contains(&caret.offset),
            "{id}: shaped caret 必须落在 grapheme 边界：{caret:?}, boundaries={boundaries:?}"
        );
        // Thai combining marks can produce two logical caret offsets at the
        // same visual x. One click at that x is enough; the hit test may
        // legitimately choose either adjacent offset because the pixels are
        // identical. Assert the round-trip visual x instead of pinning the
        // ambiguous logical tie.
        if previous_x.is_some_and(|x: f32| (x - caret.x).abs() <= 0.01) {
            continue;
        }
        previous_x = Some(caret.x);
        click_input(&mut input, 8.0 + caret.x);
        let cursor = input.cursor();
        assert!(
            boundaries.contains(&cursor),
            "{id}: 点击 shaped caret x={} 后落到非 grapheme 边界 {cursor}，carets={:?}",
            caret.x,
            shaped.carets
        );
        let caret_index = boundaries
            .iter()
            .position(|offset| *offset == caret.offset)
            .expect("shaped caret 必须是 cluster 边界");
        let cursor_index = boundaries
            .iter()
            .position(|offset| *offset == cursor)
            .expect("控件光标必须是 cluster 边界");
        assert!(
            caret_index.abs_diff(cursor_index) <= 1,
            "{id}: 点击 shaped caret x={} 跨过了多个 cluster：caret={}, cursor={cursor}, \
             carets={:?}",
            caret.x,
            caret.offset,
            shaped.carets
        );
        let landed_x = ctx.caret_x(text, cursor, &style);
        assert!(
            (landed_x - caret.x).abs() <= max_visual_cluster_step + 0.01,
            "{id}: 点击 shaped caret x={} 后落到 offset={cursor}，视觉 x={landed_x} \
             跳过了超过一个 cluster（最大步长 {max_visual_cluster_step}），carets={:?}",
            caret.x,
            shaped.carets
        );
    }

    ctx.draws.clear();
    input.render(&mut ctx);
    let draw = ctx
        .draws
        .iter()
        .find(|draw| draw.text == text)
        .unwrap_or_else(|| {
            panic!(
                "{id}: TextInput 必须真实绘制完整文本，draws={:?}",
                ctx.draws
            )
        });
    let metric_width = ctx.measure_text(text, &style).w;
    assert!(
        (draw.width - shaped.width).abs() <= 0.01,
        "{id}: draw_text 与 shaped_line 宽度不一致：draw={}, shaped={}",
        draw.width,
        shaped.width
    );
    assert!(
        (draw.width - metric_width).abs() <= 0.01,
        "{id}: draw_text 与 measure_text 宽度不一致：draw={}, measure={metric_width}",
        draw.width
    );
    assert_no_unexpected_missing(&ctx, id);
}

#[test]
fn thai_and_cjk_mixed_text_inputs_use_shaped_carets_and_draw_width() {
    assert_text_input_shaped_case("matrix.input.thai", "ภาษาไทยกำลังทดสอบ");
    assert_text_input_shaped_case("matrix.input.cjk-mixed", "中文，abc👨‍👩‍👧‍👦《混排》Latin。");
}

fn mount_input(input: &mut TextInput, metrics: &RecordingCtx) {
    let mut cache = LayoutCache::new();
    input.measure(
        metrics,
        Constraints::loose(Size::new(360.0, 24.0)),
        &mut cache,
    );
    input.arrange(Rect::new(0.0, 0.0, 360.0, 24.0), metrics, &mut cache);
    let mut event_ctx = EventCtx::new(None, Size::new(360.0, 24.0));
    let _ = input.event(&mut event_ctx, &UiEvent::Focus(true));
}

fn click_input(input: &mut TextInput, x: f32) {
    let mut event_ctx = EventCtx::new(None, Size::new(360.0, 24.0));
    let _ = input.event(
        &mut event_ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(x, 12.0),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        },
    );
}

fn send_backspace(input: &mut TextInput) {
    let mut event_ctx = EventCtx::new(None, Size::new(360.0, 24.0));
    let _ = input.event(
        &mut event_ctx,
        &UiEvent::Key {
            key: Key::Backspace,
            modifiers: Modifiers::default(),
        },
    );
}

fn mount_area(area: &mut TextArea, metrics: &RecordingCtx, rect: Rect) {
    let mut cache = LayoutCache::new();
    area.measure(
        metrics,
        Constraints::loose(Size::new(rect.w, rect.h)),
        &mut cache,
    );
    area.arrange(rect, metrics, &mut cache);
    let mut event_ctx = EventCtx::new(None, Size::new(rect.w, rect.h));
    let _ = area.event(&mut event_ctx, &UiEvent::Focus(true));
}

fn click_area(area: &mut TextArea, x: f32, y: f32, size: Size) {
    let mut event_ctx = EventCtx::new(None, size);
    let _ = area.event(
        &mut event_ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(x, y),
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
        },
    );
}

fn backspace_area(area: &mut TextArea, size: Size) {
    let mut event_ctx = EventCtx::new(None, size);
    let _ = area.event(
        &mut event_ctx,
        &UiEvent::Key {
            key: Key::Backspace,
            modifiers: Modifiers::default(),
        },
    );
}

#[test]
fn rich_text_mixed_cjk_emoji_latin_wraps_without_kinsoku_loss() {
    let text = "中文，abc👨‍👩‍👧‍👦《混排》Latin，再次混排。";
    let mut ctx = RecordingCtx::new(640, 640, text);
    let style = text_style();
    let line_h = ctx.line_height(&style);
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("含 emoji ZWJ 的混排必须进入 shaped 路径");
    assert!(shaped.width > 1.0, "混排 shaped 宽度必须为正");

    let mut widget = StyledText::new("matrix.rich.mixed");
    widget.push_paragraph(vec![
        Span::new("中文，abc"),
        Span::new("👨‍👩‍👧‍👦"),
        Span::new("《混排》Latin，再次混排。"),
    ]);
    let width = 110.0;
    let mut cache = LayoutCache::new();
    let before = ctx.shaped_line_calls();
    let measured = widget.measure(
        &ctx,
        Constraints::loose(Size::new(width, 2048.0)),
        &mut cache,
    );
    assert!(
        ctx.shaped_line_calls() > before,
        "RichText 混合段落的测量必须消费 shaped_line，不能退回字符宽度近似"
    );
    assert_eq!(measured.w, width);
    widget.arrange(Rect::new(0.0, 0.0, width, measured.h), &ctx, &mut cache);

    ctx.draws.clear();
    widget.render(&mut ctx);
    let lines = rendered_lines(&ctx.draws);
    assert!(lines.len() >= 2, "混排文本必须实际折成多行：{lines:?}");
    let measured_lines = ((widget.content_height() - 12.0) / line_h).round() as usize;
    assert_eq!(
        measured_lines,
        lines.len(),
        "RichText 测量行数与绘制行数必须一致"
    );
    assert_eq!(
        strip_whitespace(&lines.concat()),
        strip_whitespace(text),
        "RichText 折行不得丢失任何非空白字符：{lines:?}"
    );
    for line in &lines {
        assert!(
            !y901_ui::wrap::line_starts_forbidden(line),
            "行首出现 CJK 收尾标点：{lines:?}"
        );
        assert!(
            !y901_ui::wrap::line_ends_forbidden(line),
            "行尾出现 CJK 开启标点：{lines:?}"
        );
    }
    assert_no_unexpected_missing(&ctx, "RichText mixed");
}

#[test]
fn thai_rich_text_measure_and_draw_agree_per_line() {
    let text = "ภาษาไทยกำลังทดสอบการตัดบรรทัด";
    let mut ctx = RecordingCtx::new(640, 480, text);
    let style = text_style();
    let line_h = ctx.line_height(&style);
    assert!(y901_render::text::needs_shaping(text));
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("Thai RichText 必须进入 shaped 路径");
    assert!(shaped.width > 1.0);

    let width = 96.0;
    let mut widget = StyledText::new("matrix.rich.thai");
    widget.push_paragraph(vec![Span::new(text)]);
    let mut cache = LayoutCache::new();
    let before = ctx.shaped_line_calls();
    let measured = widget.measure(
        &ctx,
        Constraints::loose(Size::new(width, 2048.0)),
        &mut cache,
    );
    assert!(
        ctx.shaped_line_calls() > before,
        "RichText::measure 必须消费真实 shaped_line"
    );
    assert_eq!(measured.w, width);
    widget.arrange(Rect::new(0.0, 0.0, width, measured.h), &ctx, &mut cache);

    ctx.draws.clear();
    widget.render(&mut ctx);
    let lines = rendered_lines_with_width(&ctx.draws);
    let measured_lines = ((widget.content_height() - 12.0) / line_h).round() as usize;
    assert!(measured_lines >= 2, "Thai RichText 必须折成多行");
    assert_eq!(
        measured_lines,
        lines.len(),
        "Thai RichText 测量行数与绘制行数必须一致：{lines:?}"
    );

    let boundaries = cluster_boundaries(text);
    let mut line_start = 0usize;
    let mut rendered = String::new();
    for (line, drawn_width) in &lines {
        let line_end = line_start + line.len();
        assert!(
            boundaries.contains(&line_start) && boundaries.contains(&line_end),
            "Thai RichText 行边界必须落在 grapheme cluster 上：\
             line={line:?}, range={line_start}..{line_end}, boundaries={boundaries:?}"
        );
        let metric_width = ctx.measure_text(line, &style).w;
        assert!(
            (*drawn_width - metric_width).abs() <= 0.01,
            "Thai RichText 量画宽度必须同源：draw={drawn_width}, measure={metric_width}, line={line:?}"
        );
        assert!(
            *drawn_width <= width + 0.01,
            "Thai RichText 行 {line:?} 宽 {drawn_width} 超过可用宽度 {width}"
        );
        rendered.push_str(line);
        line_start = line_end;
    }
    assert_eq!(line_start, text.len());
    assert_eq!(
        rendered, text,
        "Thai RichText 折行不得丢失或重复任何非空白字符"
    );
    assert_no_unexpected_missing(&ctx, "Thai RichText");
}

#[test]
fn rtl_arabic_with_cjk_label_measure_and_draw_agree() {
    let text = "مرحبا 中文 123";
    let mut ctx = RecordingCtx::new(640, 240, text);
    let style = text_style();
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("阿拉伯语 + CJK 必须进入 shaped 路径");
    assert!(shaped.width > 1.0);

    let mut label = TextLabel::new("matrix.rtl.cjk", text).wrap(true).size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(
        &ctx,
        Constraints::loose(Size::new(480.0, 200.0)),
        &mut cache,
    );
    let line_h = ctx.line_height(&style);
    assert!(
        (measured.h - line_h).abs() <= 0.01,
        "宽容器中的短混排应测量为单行：h={}, line_h={line_h}",
        measured.h
    );
    label.arrange(Rect::new(0.0, 0.0, 480.0, measured.h), &ctx, &mut cache);
    ctx.draws.clear();
    label.render(&mut ctx);

    assert_eq!(ctx.draws.len(), 1, "单行混排只能绘制一次");
    let draw = &ctx.draws[0];
    assert_eq!(draw.text, text);
    assert_eq!(draw.style.size, Some(16.0));
    let metric_width = ctx.measure_text(text, &style).w;
    assert!(
        (draw.width - shaped.width).abs() <= 0.01,
        "draw_text 返回宽度必须等于 shaped_line：draw={}, shaped={}",
        draw.width,
        shaped.width
    );
    assert!(
        (draw.width - metric_width).abs() <= 0.01,
        "draw_text 返回宽度必须等于 measure_text：draw={}, measured={metric_width}",
        draw.width
    );
    assert_no_unexpected_missing(&ctx, "Arabic+CJK Label");
}

#[test]
fn mixed_bidi_cjk_label_wraps_without_kinsoku_or_cluster_loss() {
    // 同一段文本里同时出现 RTL、CJK、拉丁与 CJK 收尾标点；宽度故意卡在
    // 多行边界，验证 bidi shaped 宽度、避头尾和字形簇断点在真实后端上同源。
    let text = "مرحبا中文123。שלום，混排。abc";
    let mut ctx = RecordingCtx::new(640, 480, text);
    let style = text_style();
    let line_h = ctx.line_height(&style);
    assert!(y901_render::text::needs_shaping(text));
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("Arabic/CJK 混合必须进入 shaped 路径");
    assert!(shaped.width > 1.0);

    let avail_w = 96.0;
    let mut label = TextLabel::new("matrix.bidi.cjk.wrap", text)
        .wrap(true)
        .size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(
        &ctx,
        Constraints::loose(Size::new(avail_w, 2048.0)),
        &mut cache,
    );
    let measured_lines = (measured.h / line_h).round() as usize;
    assert!(measured_lines >= 2, "窄宽 bidi+CJK 文本必须折行");
    label.arrange(Rect::new(0.0, 0.0, avail_w, measured.h), &ctx, &mut cache);

    ctx.draws.clear();
    label.render(&mut ctx);
    let lines = rendered_lines_with_width(&ctx.draws);
    assert_eq!(
        measured_lines,
        lines.len(),
        "bidi+CJK 的测量行数与绘制行数必须一致：{lines:?}"
    );

    let boundaries = cluster_boundaries(text);
    let mut line_start = 0usize;
    let mut rendered = String::new();
    for (line, width) in &lines {
        let line_end = line_start + line.len();
        assert!(
            boundaries.contains(&line_start) && boundaries.contains(&line_end),
            "bidi+CJK 折行必须落在 grapheme 边界：line={line:?}, range={line_start}..{line_end}"
        );
        assert!(
            !y901_ui::wrap::line_starts_forbidden(line),
            "bidi+CJK 行首出现 CJK 禁则标点：{lines:?}"
        );
        assert!(
            !y901_ui::wrap::line_ends_forbidden(line),
            "bidi+CJK 行尾出现 CJK 禁则标点：{lines:?}"
        );
        let metric_width = ctx.measure_text(line, &style).w;
        assert!(
            (*width - metric_width).abs() <= 0.01,
            "bidi+CJK 量画宽度必须同源：draw={width}, measure={metric_width}, line={line:?}"
        );
        let cluster_count = cluster_boundaries(line).len().saturating_sub(1);
        assert!(
            *width <= avail_w + 0.01 || cluster_count <= 1,
            "bidi+CJK 行 {line:?} 宽 {width} 超过可用宽度 {avail_w}"
        );
        rendered.push_str(line);
        line_start = line_end;
    }
    assert_eq!(line_start, text.len());
    assert_eq!(rendered, text, "bidi+CJK 折行不得丢失或重复字符");
    assert_no_unexpected_missing(&ctx, "bidi+CJK Label");
}

#[test]
fn text_area_thai_wraps_with_real_shaped_layout() {
    let text = "ภาษาไทยกำลังทดสอบการตัดบรรทัด";
    let mut ctx = RecordingCtx::new(320, 420, text);
    let style = text_style();
    assert!(
        y901_render::text::needs_shaping(text),
        "Thai 必须被判定为 shaped 文本"
    );
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("Thai 整句必须进入真实 shaping 路径");
    assert!(shaped.width > 1.0, "Thai shaped 宽度必须为正");

    let mut area = TextArea::new("matrix.textarea.thai");
    area.set_text(text);
    let rect = Rect::new(0.0, 0.0, 112.0, 400.0);
    let before = ctx.shaped_line_calls();
    mount_area(&mut area, &ctx, rect);
    assert!(
        ctx.shaped_line_calls() > before,
        "TextArea::arrange 必须消费 TextMetrics::shaped_line"
    );

    let visual_lines = area.visual_line_count();
    assert!(
        visual_lines >= 2,
        "窄宽 TextArea 的 Thai 长句必须软换行，实得 {visual_lines} 行"
    );

    ctx.draws.clear();
    area.render(&mut ctx);
    assert_eq!(
        ctx.draws.len(),
        visual_lines,
        "TextArea 绘制行数必须与排版测量的可视行数一致"
    );

    let inner_w = rect.w - 16.0;
    let mut rendered = String::new();
    for draw in &ctx.draws {
        assert!(
            (draw.origin.x - 8.0).abs() <= 0.01,
            "正文行起点必须等于左内边距：{}",
            draw.origin.x
        );
        let cluster_count = cluster_boundaries(&draw.text).len().saturating_sub(1);
        assert!(
            draw.width <= inner_w + 0.01 || cluster_count <= 1,
            "Thai 行 {:?} 宽 {} 超过 TextArea 内宽 {inner_w}；只有单簇超宽可例外",
            draw.text,
            draw.width
        );
        let metric_w = ctx.measure_text(&draw.text, &style).w;
        assert!(
            (draw.width - metric_w).abs() <= 0.01,
            "TextArea 量画宽度必须同源：draw={}, measure={metric_w}, line={:?}",
            draw.width,
            draw.text
        );
        rendered.push_str(&draw.text);
    }
    assert_eq!(
        strip_whitespace(&rendered),
        strip_whitespace(text),
        "Thai 软换行不得丢失非空白字符"
    );
    assert_no_unexpected_missing(&ctx, "Thai TextArea");
}

#[test]
fn text_area_pure_emoji_click_and_backspace_stay_on_shaped_clusters() {
    // 肤色、区域旗与 tag 旗都不含 ZWJ/VS：这组序列最容易绕过 shaping 判定。
    let text = "👍🏽🇨🇳🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
    let mut ctx = RecordingCtx::new(420, 120, text);
    let style = text_style();
    assert!(
        y901_render::text::needs_shaping(text),
        "纯 emoji 修饰符/区域指示符/tag 必须触发 shaped 路径"
    );
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("纯 emoji 多码点簇必须进入 shaped 路径");
    assert!(shaped.width > 1.0);

    let boundaries = cluster_boundaries(text);
    assert_eq!(
        boundaries.len(),
        4,
        "肤色 + 区域旗 + tag 旗应形成 3 个 cluster（含末尾边界），实得 {boundaries:?}"
    );
    for caret in &shaped.carets {
        assert!(
            boundaries.contains(&caret.offset),
            "shaped caret 必须落在 cluster 边界：{caret:?}, boundaries={boundaries:?}"
        );
    }

    let mut area = TextArea::new("matrix.textarea.emoji");
    area.set_text(text);
    let rect = Rect::new(0.0, 0.0, 360.0, 40.0);
    let before = ctx.shaped_line_calls();
    mount_area(&mut area, &ctx, rect);
    assert!(
        ctx.shaped_line_calls() > before,
        "TextArea::arrange 必须消费 shaped 行结果，而不是只按字符宽度排版"
    );
    assert_eq!(area.visual_line_count(), 1, "测试文本应保持单行");

    // 完整 pure-emoji TextArea 先真实绘制一次，证明它会走 shaped 绘制路径。
    ctx.draws.clear();
    area.render(&mut ctx);
    assert_eq!(ctx.draws.len(), 1, "完整 pure-emoji 应单行绘制");
    assert!(ctx.draws[0].width > 1.0);
    assert_no_unexpected_missing(&ctx, "纯 emoji TextArea（完整）");

    // 点击每个 shaped caret：逐点精确落在同一份 shaped 光标表上。
    // 若 TextArea 退回 cell 路径，tag 字符会被当成独立宽字符，落点不会等于 offset。
    let size = Size::new(rect.w, rect.h);
    for (index, caret) in shaped.carets.iter().enumerate() {
        // 交替 y 避免连续点击被控件判成双击选词；两个 y 都仍在第一行内。
        let y = if index % 2 == 0 { 8.0 } else { 14.0 };
        click_area(&mut area, 8.0 + caret.x, y, size);
        assert_eq!(
            area.cursor(),
            caret.offset,
            "点击 shaped caret x={} 后落点错误，carets={:?}",
            caret.x,
            shaped.carets
        );
    }

    // 从末尾连续 Backspace：tag 旗、区域旗、肤色 emoji 都必须整簇删除。
    // 上面的循环已经点过末尾 caret；不要再点一次，否则会触发双击选词。
    assert_eq!(area.cursor(), text.len());

    let tag_start = boundaries[boundaries.len() - 2];
    backspace_area(&mut area, size);
    assert_eq!(
        area.text(),
        &text[..tag_start],
        "第一次 Backspace 必须删除整个 tag 旗 cluster"
    );
    assert_eq!(area.cursor(), tag_start);

    // 先渲染剩余肤色 + 区域旗，确认纯 emoji 绘制路径真的落图且无可见缺字。
    ctx.draws.clear();
    area.render(&mut ctx);
    assert_eq!(ctx.draws.len(), 1, "剩余 emoji 应单行绘制");
    assert!(ctx.draws[0].width > 1.0);
    assert_no_unexpected_missing(&ctx, "纯 emoji TextArea（tag 已删）");

    let after_tag = area.text().to_string();
    let after_tag_boundaries = cluster_boundaries(&after_tag);
    let flag_start = after_tag_boundaries[after_tag_boundaries.len() - 2];
    backspace_area(&mut area, size);
    assert_eq!(
        area.text(),
        &after_tag[..flag_start],
        "第二次 Backspace 必须删除整个区域旗 cluster"
    );
    assert_eq!(area.cursor(), flag_start);

    let after_flag = area.text().to_string();
    let after_flag_boundaries = cluster_boundaries(&after_flag);
    let skin_start = after_flag_boundaries[after_flag_boundaries.len() - 2];
    backspace_area(&mut area, size);
    assert_eq!(
        area.text(),
        &after_flag[..skin_start],
        "第三次 Backspace 必须删除整个肤色 emoji cluster"
    );
    assert_eq!(area.cursor(), skin_start);
    assert!(area.text().is_empty(), "三次整簇删除后必须清空");

    ctx.draws.clear();
    area.render(&mut ctx);
    assert!(ctx.draws.is_empty(), "空文本不应再绘制正文行");
    assert_no_unexpected_missing(&ctx, "纯 emoji TextArea（已清空）");
}

#[test]
fn text_area_and_label_cjk_kinsoku_use_consistent_shaped_layout() {
    // 收尾禁则（，。）与开启禁则（（“）同时出现；家族 emoji 强制整段走 shaped。
    let text = "中文，测试。开始（括号）“引号”结束，再次。👨‍👩‍👧‍👦";
    let mut ctx = RecordingCtx::new(480, 480, text);
    let style = text_style();
    let line_h = ctx.line_height(&style);
    assert!(y901_render::text::needs_shaping(text));
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("CJK + emoji 混排必须进入 shaped 路径");
    assert!(shaped.width > 1.0);

    // 1) TextArea：内部宽度 96px，测量/绘制必须使用同一套 shaped 折行结果。
    let mut area = TextArea::new("matrix.textarea.kinsoku");
    area.set_text(text);
    let area_rect = Rect::new(0.0, 0.0, 112.0, 400.0);
    let before = ctx.shaped_line_calls();
    mount_area(&mut area, &ctx, area_rect);
    assert!(
        ctx.shaped_line_calls() > before,
        "TextArea 的避头尾折行必须消费 shaped_line"
    );
    let area_lines = area.visual_line_count();
    assert!(area_lines >= 2, "窄宽 TextArea 应折成多行");

    ctx.draws.clear();
    area.render(&mut ctx);
    assert_eq!(
        ctx.draws.len(),
        area_lines,
        "TextArea 测量行数与绘制行数必须一致"
    );
    let area_inner_w = area_rect.w - 16.0;
    let area_text: Vec<String> = ctx.draws.iter().map(|draw| draw.text.clone()).collect();
    for (line, draw) in area_text.iter().zip(ctx.draws.iter()) {
        assert!(
            !y901_ui::wrap::line_starts_forbidden(line),
            "TextArea 行首出现 CJK 禁则标点：{area_text:?}"
        );
        assert!(
            !y901_ui::wrap::line_ends_forbidden(line),
            "TextArea 行尾出现 CJK 禁则标点：{area_text:?}"
        );
        let cluster_count = cluster_boundaries(line).len().saturating_sub(1);
        assert!(
            draw.width <= area_inner_w + 0.01 || cluster_count <= 1,
            "TextArea 行 {line:?} 宽 {} 超过内宽 {area_inner_w}；只有单簇超宽可例外",
            draw.width
        );
        let metric_w = ctx.measure_text(line, &style).w;
        assert!(
            (draw.width - metric_w).abs() <= 0.01,
            "TextArea 量画宽度必须同源：draw={}, measure={metric_w}, line={line:?}",
            draw.width
        );
    }
    assert_eq!(
        strip_whitespace(&area_text.concat()),
        strip_whitespace(text),
        "TextArea 避头尾折行不得丢失非空白字符"
    );
    assert_no_unexpected_missing(&ctx, "CJK TextArea");

    // 2) TextLabel：同一宽度下的 measure 高度必须等于实际 draw 行数。
    let label_w = 96.0;
    let mut label = TextLabel::new("matrix.label.kinsoku", text)
        .wrap(true)
        .size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(
        &ctx,
        Constraints::loose(Size::new(label_w, 2048.0)),
        &mut cache,
    );
    let measured_lines = (measured.h / line_h).round() as usize;
    assert!(measured_lines >= 2, "TextLabel 应折成多行");
    label.arrange(Rect::new(0.0, 0.0, label_w, measured.h), &ctx, &mut cache);

    ctx.draws.clear();
    label.render(&mut ctx);
    assert_eq!(
        ctx.draws.len(),
        measured_lines,
        "TextLabel 测量高度行数与绘制行数必须一致"
    );
    let label_text: Vec<String> = ctx.draws.iter().map(|draw| draw.text.clone()).collect();
    for (line, draw) in label_text.iter().zip(ctx.draws.iter()) {
        assert!(
            !y901_ui::wrap::line_starts_forbidden(line),
            "TextLabel 行首出现 CJK 禁则标点：{label_text:?}"
        );
        assert!(
            !y901_ui::wrap::line_ends_forbidden(line),
            "TextLabel 行尾出现 CJK 禁则标点：{label_text:?}"
        );
        let metric_w = ctx.measure_text(line, &style).w;
        assert!(
            (draw.width - metric_w).abs() <= 0.01,
            "TextLabel 量画宽度必须同源：draw={}, measure={metric_w}, line={line:?}",
            draw.width
        );
    }
    assert_eq!(
        strip_whitespace(&label_text.concat()),
        strip_whitespace(text),
        "TextLabel 避头尾折行不得丢失非空白字符"
    );
    assert_no_unexpected_missing(&ctx, "CJK TextLabel");
}

#[test]
fn pure_emoji_label_render_produces_ink_without_visible_missing_glyphs() {
    let text = "👍🏽🇨🇳🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
    let mut ctx = RecordingCtx::new(360, 96, text);
    let style = text_style();
    assert!(y901_render::text::needs_shaping(text));
    let shaped = ctx
        .shaped_line(text, &style)
        .expect("纯 emoji 必须进入 shaped 路径");
    assert!(shaped.width > 1.0);
    for caret in &shaped.carets {
        assert!(cluster_boundaries(text).contains(&caret.offset));
    }

    let mut label = TextLabel::new("matrix.label.pure_emoji", text).size(16.0);
    let mut cache = LayoutCache::new();
    let measured = label.measure(&ctx, Constraints::loose(Size::new(320.0, 80.0)), &mut cache);
    assert!(measured.w > 1.0 && measured.h > 1.0);
    label.arrange(
        Rect::new(0.0, 0.0, measured.w.max(1.0), measured.h),
        &ctx,
        &mut cache,
    );

    ctx.clear_canvas();
    ctx.draws.clear();
    label.render(&mut ctx);
    assert_eq!(ctx.draws.len(), 1, "单行纯 emoji 应只绘制一次");
    let draw = &ctx.draws[0];
    assert_eq!(draw.text, text);
    assert!(draw.width > 1.0, "真实 draw_text 推进宽度必须为正");
    assert!(
        (draw.width - shaped.width).abs() <= 0.01,
        "draw_text 宽度必须等于 shaped_line 宽度：draw={}, shaped={}",
        draw.width,
        shaped.width
    );
    assert!(
        ctx.ink_pixel_count() > 0,
        "纯 emoji TextLabel render 后必须真的留下墨迹像素"
    );
    assert_no_unexpected_missing(&ctx, "纯 emoji TextLabel");
}

fn assert_no_unexpected_missing(ctx: &RecordingCtx, label: &str) {
    ctx.assert_no_unexpected_missing(label);
}
