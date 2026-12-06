//! shaping 的 Bidi/脚本上下文必须跨越 run、字体面与段落边界保持正确。

#![cfg(feature = "shaping")]

use y901_render::text::{
    reorder_visual, shape_text, shape_text_by_cluster_with_direction, visual_runs,
    visual_runs_with_base, ShapedLayout,
};
use y901_ui::TextDirection;

fn layout_with_faces(text: &str, face_of: impl Fn(char) -> Option<u16>) -> ShapedLayout {
    let font =
        y901_render::load_font(&y901_render::default_test_font_path()).expect("测试字体可读");
    shape_text(text, 16.0, face_of, |_| Some(font.as_slice())).expect("shaped 布局")
}

fn layout(text: &str) -> ShapedLayout {
    layout_with_faces(text, |_| Some(0))
}

fn layout_directional(text: &str, direction: TextDirection) -> ShapedLayout {
    let font =
        y901_render::load_font(&y901_render::default_test_font_path()).expect("测试字体可读");
    shape_text_by_cluster_with_direction(
        text,
        16.0,
        direction,
        |_| Some(0),
        |_| Some(font.as_slice()),
    )
    .expect("方向化 shaped 布局")
}

fn x_span(layout: &ShapedLayout, predicate: impl Fn(usize) -> bool) -> (f32, f32) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for glyph in layout
        .glyphs
        .iter()
        .filter(|glyph| predicate(glyph.cluster))
    {
        min_x = min_x.min(glyph.x);
        max_x = max_x.max(glyph.x);
    }
    assert!(
        min_x.is_finite() && max_x.is_finite(),
        "目标 cluster 范围内没有字形"
    );
    (min_x, max_x)
}

fn clusters(layout: &ShapedLayout) -> Vec<usize> {
    layout.glyphs.iter().map(|glyph| glyph.cluster).collect()
}

fn assert_bidi_glyph_order(text: &str, shaped: &ShapedLayout) {
    let expected = reorder_visual(text);
    let actual = clusters(shaped);
    assert_eq!(
        actual, expected,
        "字形视觉顺序必须与 Unicode Bidi 一致（{text:?}）：\
         实际 clusters={actual:?}，期望 {expected:?}；\
         RTL 子 run 只能反转一次"
    );
}

#[test]
fn paragraphs_keep_independent_directions() {
    let text = "hello\nשלום";
    let runs = visual_runs(text);
    assert!(
        runs.iter().any(|run| !run.paragraph_rtl),
        "第一段应保持 LTR：{runs:?}"
    );
    let rtl_start = text.find('ש').expect("希伯来字符");
    assert!(
        runs.iter()
            .any(|run| run.paragraph_rtl && run.range.start >= rtl_start),
        "第二段应独立保持 RTL：{runs:?}"
    );
}

#[test]
fn rtl_script_switch_places_logically_later_script_on_the_left() {
    let text = "שלום مرحبا";
    let arabic_start = text.find('م').expect("阿拉伯字符");
    let shaped = layout(text);
    assert_bidi_glyph_order(text, &shaped);

    let (hebrew_min, hebrew_max) = x_span(&shaped, |cluster| cluster < arabic_start);
    let (arabic_min, arabic_max) = x_span(&shaped, |cluster| cluster >= arabic_start);
    assert!(
        arabic_max < hebrew_min,
        "RTL 段落里逻辑在后的阿拉伯子 run 应排到希伯来子 run 左侧：\
         阿拉伯 x=[{arabic_min}, {arabic_max}]，希伯来 x=[{hebrew_min}, {hebrew_max}]"
    );
}

#[test]
fn rtl_face_switch_reverses_subruns_for_visual_order() {
    let text = "שלום مرحبا";
    let hebrew_end = text.find(' ').expect("希伯来与阿拉伯之间的空格");
    let arabic_start = text.find('م').expect("阿拉伯字符");
    let shaped = layout_with_faces(text, |ch| {
        if ('\u{0590}'..='\u{05ff}').contains(&ch) {
            Some(1)
        } else {
            Some(0)
        }
    });
    assert_bidi_glyph_order(text, &shaped);

    let (hebrew_min, hebrew_max) = x_span(&shaped, |cluster| cluster < hebrew_end);
    let (arabic_min, arabic_max) = x_span(&shaped, |cluster| cluster >= arabic_start);
    assert!(
        arabic_max < hebrew_min,
        "RTL 视觉 run 被字体面切开后，逻辑在后的子 run 仍必须排到左侧：\
         阿拉伯 x=[{arabic_min}, {arabic_max}]，希伯来 x=[{hebrew_min}, {hebrew_max}]"
    );
}

#[test]
fn rtl_single_run_is_reversed_exactly_once() {
    let text = "שלום";
    let shaped = layout(text);
    let actual = clusters(&shaped);

    assert_eq!(
        actual,
        vec![6, 4, 2, 0],
        "单个 RTL run 必须直接处于视觉左→右顺序：{actual:?}"
    );
    let xs: Vec<f32> = shaped.glyphs.iter().map(|glyph| glyph.x).collect();
    assert!(
        xs.windows(2).all(|pair| pair[0] <= pair[1]),
        "RTL 字形 x 必须随视觉顺序递增：{xs:?}"
    );
}

#[test]
fn paragraph_boundary_resets_rtl_context_without_reordering_whole_paragraphs() {
    let text = "hello\nשלום";
    let shaped = layout(text);
    assert_bidi_glyph_order(text, &shaped);
    assert!(
        shaped
            .glyphs
            .iter()
            .any(|glyph| glyph.cluster >= "hello\n".len()),
        "第二段必须保留自己的绝对 cluster：{:?}",
        clusters(&shaped)
    );
}

#[test]
fn ltr_script_switch_preserves_logical_left_to_right_order() {
    let text = "abc中文";
    let han_start = text.find('中').expect("CJK 字符");
    let shaped = layout(text);

    let (latin_min, latin_max) = x_span(&shaped, |cluster| cluster < han_start);
    let (han_min, han_max) = x_span(&shaped, |cluster| cluster >= han_start);
    assert!(
        latin_max < han_min,
        "LTR 段落里脚本切换不能打乱逻辑顺序：\
         拉丁 x=[{latin_min}, {latin_max}]，CJK x=[{han_min}, {han_max}]"
    );
}

#[test]
fn glyph_clusters_are_absolute_offsets_in_the_original_string() {
    let text = "abcשלום";
    let shaped = layout(text);
    let hebrew_start = text.find('ש').expect("希伯来字符");
    assert!(
        shaped
            .glyphs
            .iter()
            .any(|glyph| glyph.cluster >= hebrew_start),
        "后续 run 的 cluster 必须加回原始字节偏移，实际 clusters={:?}",
        shaped
            .glyphs
            .iter()
            .map(|glyph| glyph.cluster)
            .collect::<Vec<_>>()
    );
    assert!(
        shaped.glyphs.iter().all(|glyph| glyph.cluster < text.len()),
        "cluster 不得超出原串范围"
    );
}

#[test]
fn neutral_punctuation_uses_explicit_base_direction() {
    let text = "()";
    let auto_runs = visual_runs_with_base(text, TextDirection::Auto);
    let rtl_runs = visual_runs_with_base(text, TextDirection::Rtl);
    assert_eq!(auto_runs.len(), 1);
    assert!(!auto_runs[0].rtl, "Auto 下纯标点保持 LTR：{auto_runs:?}");
    assert_eq!(rtl_runs.len(), 1);
    assert!(rtl_runs[0].rtl, "显式 RTL 下纯标点必须按 RTL 解析");
    assert!(rtl_runs[0].paragraph_rtl, "显式 RTL 必须成为段落基础方向");

    let auto = layout_directional(text, TextDirection::Auto);
    let ltr = layout_directional(text, TextDirection::Ltr);
    let rtl = layout_directional(text, TextDirection::Rtl);
    assert_eq!(clusters(&auto), vec![0, 1], "Auto 保持逻辑字形顺序");
    assert_eq!(clusters(&ltr), vec![0, 1], "LTR 保持逻辑字形顺序");
    assert_eq!(
        clusters(&rtl),
        vec![1, 0],
        "RTL 必须把中性标点按视觉右→左排布"
    );
    assert!(auto.width > 0.0 && ltr.width > 0.0 && rtl.width > 0.0);
    assert!(
        ltr.caret_x(0) <= ltr.caret_x(text.len()),
        "LTR 起点应在左侧"
    );
    assert!(
        rtl.caret_x(0) >= rtl.caret_x(text.len()),
        "RTL 起点应在右侧"
    );
    let xs: Vec<f32> = rtl.glyphs.iter().map(|glyph| glyph.x).collect();
    assert!(
        xs.windows(2).all(|pair| pair[0] <= pair[1]),
        "RTL shaped 字形 X 仍须按视觉左→右存储：{xs:?}"
    );
}
