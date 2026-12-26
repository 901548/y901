use std::collections::BTreeSet;

use super::*;
use y901_render::{MyFontEngine, SoftBackend};
use y901_ui::shape_line_runs_with_visual_stops;

const CLOSE_TOLERANCE: f32 = 1e-3;
type SelectionSpan = (usize, usize, &'static [(f32, f32)]);
type SelectionCase = (&'static str, &'static [SelectionSpan]);

fn fixture_engine() -> MyFontEngine {
    let mut engine =
        MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(8.0, 16.0)).expect("engine");
    for bytes in [
        crate::test_fonts::cjk(),
        crate::test_fonts::emoji(),
        crate::test_fonts::devanagari(),
        crate::test_fonts::japanese(),
        crate::test_fonts::korean(),
        crate::test_fonts::traditional_chinese(),
        crate::test_fonts::emoji_sequences(),
    ] {
        assert!(engine.push_fallback(bytes), "fallback fixture must fit");
    }
    engine
}

fn backend() -> SoftBackend {
    SoftBackend::new_headless(512, 64, Box::new(fixture_engine()), Size::new(8.0, 16.0))
        .expect("soft backend")
}

fn assert_close(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= CLOSE_TOLERANCE,
        "{label}: expected {expected}, got {actual}"
    );
}

fn laid_input(text: &str, backend: &SoftBackend) -> (TextInput, y901_ui::ShapedLineLayout) {
    let style = TextStyle::default();
    let mut input = TextInput::new("a5").with_text(text);
    input.layout_from_metrics(backend);
    let direct = backend
        .shaped_line_full_directional(text, &style, TextDirection::Auto)
        .expect("shaped backend line");
    (input, direct)
}

fn expected_visual_stops(
    backend: &SoftBackend,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
    direct: &y901_ui::ShapedLineLayout,
) -> Vec<VisualStop> {
    let visual_line = BidiParagraph::new(text, TextDirection::Auto).direction()
        == TextDirection::Rtl
        || runs.iter().any(|run| run.direction == TextDirection::Rtl)
        || direct
            .carets
            .windows(2)
            .any(|pair| pair[1].x + 0.01 < pair[0].x);
    let mut stops = if visual_line {
        let (_, stops) = shape_line_runs_with_visual_stops(backend, text, style, runs)
            .expect("visual stops for structured bidi line");
        stops
            .into_iter()
            .map(|stop| VisualStop {
                byte: stop.caret.offset,
                x: finite_non_negative(stop.caret.x),
                run_index: stop.run_index,
            })
            .collect::<Vec<_>>()
    } else {
        direct
            .carets
            .iter()
            .map(|caret| VisualStop {
                byte: caret.offset,
                x: finite_non_negative(caret.x),
                run_index: 0,
            })
            .collect::<Vec<_>>()
    };
    sort_visual_stops(&mut stops);
    stops
}

fn assert_stop_lists_match(actual: &[VisualStop], expected: &[VisualStop]) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "visual stop count mismatch: expected {expected:?}, got {actual:?}"
    );
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual.byte, expected.byte, "visual stop {index} byte");
        assert_eq!(
            actual.run_index, expected.run_index,
            "visual stop {index} run"
        );
        assert_close(actual.x, expected.x, "visual stop x");
    }
}

fn assert_hit_testing(input: &TextInput, text: &str, stops: &[VisualStop]) {
    assert!(!stops.is_empty());
    let boundaries = cluster_boundaries(text)
        .into_iter()
        .collect::<BTreeSet<_>>();
    for (index, stop) in stops.iter().enumerate() {
        let same_x = stops
            .iter()
            .filter(|other| (other.x - stop.x).abs() <= 0.01)
            .collect::<Vec<_>>();
        let exact = input.byte_at_x(stop.x);
        assert!(
            same_x.iter().any(|candidate| candidate.byte == exact),
            "exact hit at x={} returned byte {exact}, expected one of {:?}",
            stop.x,
            same_x
                .iter()
                .map(|candidate| candidate.byte)
                .collect::<Vec<_>>()
        );
        assert!(
            boundaries.contains(&exact),
            "hit testing must land on a global grapheme boundary, got byte {exact}"
        );

        let nearest_other = stops
            .iter()
            .enumerate()
            .filter(|(other_index, _)| *other_index != index)
            .map(|(_, other)| (other.x - stop.x).abs())
            .fold(f32::INFINITY, f32::min);
        if nearest_other > 0.51 {
            for delta in [-0.25f32, 0.25] {
                let hit = input.byte_at_x(stop.x + delta);
                assert_eq!(
                    hit, stop.byte,
                    "isolated stop at x={} must own x{}",
                    stop.x, delta
                );
                assert!(boundaries.contains(&hit));
            }
        }
    }

    let mut distinct_x = stops.iter().map(|stop| stop.x).collect::<Vec<_>>();
    distinct_x.sort_by(|left, right| left.total_cmp(right));
    distinct_x.dedup_by(|left, right| (*left - *right).abs() <= 0.01);
    for pair in distinct_x.windows(2) {
        let hit = input.byte_at_x((pair[0] + pair[1]) * 0.5);
        assert!(
            boundaries.contains(&hit),
            "midpoint hit must land on a grapheme boundary, got byte {hit}"
        );
    }
}

fn assert_selection(
    backend: &SoftBackend,
    text: &str,
    runs: &[TextRun],
    start: usize,
    end: usize,
    expected: &[(f32, f32)],
) {
    let style = TextStyle::default();
    let actual = selection_spans_with_metrics(backend, text, &style, runs, start, end)
        .expect("selection spans");
    assert_eq!(
        actual.len(),
        expected.len(),
        "selection {start}..{end} in {text:?}: expected {expected:?}, got {actual:?}"
    );
    for (actual, expected) in actual.iter().zip(expected) {
        assert_close(actual.0, expected.0, "selection start x");
        assert_close(actual.1, expected.1, "selection end x");
    }
}

#[test]
fn input_layout_matches_shaped_backend_and_hit_testing() {
    let backend = backend();
    let style = TextStyle::default();
    for text in [
        "Hello",
        "fi",
        "مرحبا",
        "ب\u{200C}ت",
        "कि",
        "中文世界",
        "❤️",
        "👨‍👩‍👧‍👦",
        "אבג 123",
        "abc مرحبا (123) def",
        "\u{0600}\u{0627}",
    ] {
        let (input, direct) = laid_input(text, &backend);
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        let runs = bidi.runs_for_line(0..text.len());

        assert_eq!(input.layout_direction, bidi.direction(), "{text:?}");
        assert_eq!(input.layout_runs, runs, "{text:?}");
        assert_close(input.layout_width, direct.width, "input layout width");
        assert_eq!(input.layout.len(), direct.carets.len(), "{text:?}");
        assert_eq!(
            input
                .layout
                .iter()
                .map(|glyph| glyph.byte)
                .collect::<Vec<_>>(),
            cluster_boundaries(text),
            "{text:?} layout must expose only global grapheme boundaries"
        );
        for (glyph, caret) in input.layout.iter().zip(&direct.carets) {
            assert_eq!(glyph.byte, caret.offset, "{text:?}");
            assert_close(glyph.x, caret.x, "input caret x");
            assert_close(
                input.x_of_byte(caret.offset),
                caret.x,
                "x_of_byte must use the shaped caret table",
            );
        }

        let expected_stops = expected_visual_stops(&backend, text, &style, &runs, &direct);
        assert_stop_lists_match(&input.visual_stops, &expected_stops);
        assert_hit_testing(&input, text, &expected_stops);
    }
}

#[test]
fn selection_spans_preserve_graphemes_and_disjoint_bidi_runs() {
    let backend = backend();
    let cases: &[SelectionCase] = &[
        (
            "Hello",
            &[
                (0, 5, &[(0.0, 40.554_688)]),
                (4, 5, &[(30.765625, 40.554_688)]),
            ],
        ),
        ("fi", &[(0, 2, &[(0.0, 10.078125)])]),
        (
            "مرحبا",
            &[
                (0, 10, &[(0.0, 36.992_188)]),
                (4, 8, &[(4.875, 19.59375)]),
                (0, 6, &[(9.703125, 36.992_188)]),
            ],
        ),
        (
            "ب\u{200C}ت",
            &[
                (0, 5, &[(15.0625, 30.125)]),
                (5, 7, &[(0.0, 15.0625)]),
                (2, 4, &[(15.0625, 30.125)]),
                (0, 7, &[(0.0, 30.125)]),
            ],
        ),
        ("कि", &[(0, 6, &[(0.0, 16.432)]), (4, 6, &[(0.0, 16.432)])]),
        (
            "中文世界",
            &[
                (0, 6, &[(0.0, 32.0)]),
                (4, 8, &[(16.0, 48.0)]),
                (0, 12, &[(0.0, 64.0)]),
            ],
        ),
        (
            "❤️",
            &[(0, 6, &[(0.0, 13.40625)]), (4, 6, &[(0.0, 13.40625)])],
        ),
        (
            "👨‍👩‍👧‍👦",
            &[(0, 25, &[(0.0, 20.3125)]), (4, 8, &[(0.0, 20.3125)])],
        ),
        (
            "אבג 123",
            &[
                (0, 10, &[(0.0, 62.164_063)]),
                (4, 8, &[(0.0, 10.179_687_5), (30.539_063, 42.21875)]),
                (0, 6, &[(35.625, 62.164_063)]),
            ],
        ),
        (
            "abc مرحبا (123) def",
            &[
                (0, 6, &[(0.0, 33.84375), (110.375, 118.945_31)]),
                (0, 16, &[(0.0, 33.84375), (70.625, 118.945_31)]),
                (4, 8, &[(101.546_875, 118.945_31)]),
                (16, 19, &[(40.085_938, 70.625)]),
                (0, 24, &[(0.0, 149.664_06)]),
            ],
        ),
    ];

    for (text, selections) in cases {
        let runs = BidiParagraph::new(text, TextDirection::Auto).runs_for_line(0..text.len());
        for (start, end, expected) in *selections {
            assert_selection(&backend, text, &runs, *start, *end, expected);
        }
    }
}

#[test]
fn ligature_inner_grapheme_selection_covers_full_ligature() {
    let backend = backend();
    let style = TextStyle::default();
    let text = "fi";
    let direct = backend
        .shaped_line_full_directional(text, &style, TextDirection::Auto)
        .expect("shaped backend line");
    assert_eq!(
        direct
            .glyphs
            .iter()
            .map(|glyph| glyph.offset)
            .collect::<Vec<_>>(),
        vec![0],
        "前置：真实 shaping 必须把 fi 合并成一个字形"
    );
    assert_eq!(
        direct
            .carets
            .iter()
            .map(|caret| (caret.offset, caret.x))
            .collect::<Vec<_>>(),
        vec![(0, 0.0), (1, 10.078125), (2, 10.078125)],
        "连字内的第二个字素没有独立视觉宽度"
    );

    let runs = BidiParagraph::new(text, TextDirection::Auto).runs_for_line(0..text.len());
    for (start, end) in [(0, 1), (1, 2), (0, 2)] {
        assert_selection(&backend, text, &runs, start, end, &[(0.0, 10.078125)]);
    }
}

#[test]
fn split_grapheme_keeps_visual_runs_without_inner_hit_stop() {
    let backend = backend();
    let text = "\u{0600}\u{0627}";
    let (input, direct) = laid_input(text, &backend);
    let bidi = BidiParagraph::new(text, TextDirection::Auto);
    let runs = bidi.runs_for_line(0..text.len());

    assert_eq!(bidi.direction(), TextDirection::Rtl);
    assert_eq!(
        runs,
        vec![
            TextRun {
                range: 2..4,
                direction: TextDirection::Rtl,
            },
            TextRun {
                range: 0..2,
                direction: TextDirection::Ltr,
            },
        ]
    );
    assert_eq!(input.layout_direction, TextDirection::Rtl);
    assert_eq!(input.layout_runs, runs);
    assert_eq!(
        input
            .layout
            .iter()
            .map(|glyph| (glyph.byte, glyph.x))
            .collect::<Vec<_>>(),
        vec![(0, 4.445_312_5), (4, 0.0)]
    );
    assert!(
        input.layout.iter().all(|glyph| glyph.byte != 2),
        "a global grapheme split across visual runs must not invent byte 2"
    );
    assert_close(input.layout_width, 14.046_875, "split grapheme width");
    assert_eq!(
        direct
            .glyphs
            .iter()
            .map(|glyph| (glyph.offset, glyph.face, glyph.glyph))
            .collect::<Vec<_>>(),
        vec![(2, 0, 1365), (0, 0, 0)]
    );
    assert_eq!(
        direct
            .carets
            .iter()
            .map(|caret| (caret.offset, caret.x))
            .collect::<Vec<_>>(),
        vec![(0, 4.445_312_5), (4, 0.0)]
    );
    assert_eq!(
        input
            .visual_stops
            .iter()
            .map(|stop| (stop.byte, stop.x, stop.run_index))
            .collect::<Vec<_>>(),
        vec![(4, 0.0, 0), (0, 4.445_312_5, 1)]
    );

    for x in [
        -10.0f32,
        -0.25,
        0.0,
        0.5,
        1.5,
        2.22,
        3.5,
        4.0,
        4.445_312_5,
        5.0,
        20.0,
    ] {
        let hit = input.byte_at_x(x);
        assert_ne!(hit, 2, "hit testing must never stop inside the grapheme");
        assert!(matches!(hit, 0 | 4), "hit byte must be a real visual stop");
    }
    assert_eq!(input.byte_at_x(0.0), 4);
    assert_eq!(input.byte_at_x(4.445_312_5), 0);
    assert_selection(&backend, text, &runs, 0, 4, &[(0.0, 14.046_875)]);
}
