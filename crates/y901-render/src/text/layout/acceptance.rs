use std::collections::{BTreeMap, BTreeSet};

use super::super::mapping::{
    GraphemeAssociationCompleteness, MappedGrapheme, OwnershipAccountingCompleteness,
    SourcePartitionCompleteness, ValidOwnershipAvailability,
};
use super::*;
use crate::text::{cluster_boundaries, shape_run_in_face_with_context, ShapeContext, ShapedRun};
use crate::{FontEngine, MyFontEngine, SoftBackend};
use unicode_script::Script;
use y901_ui::{BidiParagraph, ProportionalEngine, Size, TextDirection, TextMetrics, TextStyle};

const CLOSE_TOLERANCE: f32 = 1e-3;

fn fixture_engine_with_sequences(include_sequences: bool) -> MyFontEngine {
    let mut engine =
        MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(8.0, 16.0)).expect("engine");
    let mut fallbacks = vec![
        crate::test_fonts::cjk(),
        crate::test_fonts::emoji(),
        crate::test_fonts::devanagari(),
        crate::test_fonts::japanese(),
        crate::test_fonts::korean(),
        crate::test_fonts::traditional_chinese(),
    ];
    if include_sequences {
        fallbacks.push(crate::test_fonts::emoji_sequences());
    }
    for bytes in fallbacks {
        assert!(engine.push_fallback(bytes), "fallback fixture must fit");
    }
    engine
}

fn fixture_engine() -> MyFontEngine {
    fixture_engine_with_sequences(true)
}

fn fixture_engine_without_emoji_sequences() -> MyFontEngine {
    fixture_engine_with_sequences(false)
}

fn fixture_backend() -> SoftBackend {
    SoftBackend::new_headless(512, 64, Box::new(fixture_engine()), Size::new(8.0, 16.0))
        .expect("soft backend")
}

fn shape_build(engine: &MyFontEngine, text: &str, direction: TextDirection) -> ShapedLayoutBuild {
    shape_text_with_cluster_choice(
        text,
        16.0,
        direction,
        &|cluster| {
            let resolution = engine.resolve_cluster(cluster)?;
            Some(ClusterFaceChoice {
                face: resolution.render_slot(),
                resolution: Some(resolution),
            })
        },
        |face| FontEngine::shaping_face(engine, face),
    )
    .expect("mapping-validated shaping")
}

fn shape_build_in_text(
    engine: &MyFontEngine,
    text: &str,
    direction: TextDirection,
) -> ShapedLayoutBuild {
    shape_text_with_cluster_choice_range(
        text,
        16.0,
        direction,
        &|range, _cluster| {
            let resolution = engine.resolve_cluster_in_text_directional(text, direction, range)?;
            Some(ClusterFaceChoice {
                face: resolution.render_slot(),
                resolution: Some(resolution),
            })
        },
        |face| FontEngine::shaping_face(engine, face),
    )
    .expect("context-aware mapping-validated shaping")
}

fn engine_with(primary: Vec<u8>, fallbacks: impl IntoIterator<Item = Vec<u8>>) -> MyFontEngine {
    let mut engine =
        MyFontEngine::new(primary, 16.0, Size::new(8.0, 16.0)).expect("primary engine");
    for fallback in fallbacks {
        assert!(engine.push_fallback(fallback), "fallback fixture");
    }
    engine
}

fn raw_run(
    font_data: &[u8],
    face_index: u32,
    fallback_slot: u16,
    text: &str,
    rtl: bool,
    script: Script,
) -> ShapedRun {
    shape_run_in_face_with_context(
        font_data,
        face_index,
        text,
        16.0,
        fallback_slot,
        ShapeContext { rtl, script },
    )
    .expect("direct rustybuzz shaping")
}

fn expected_graphemes(text: &str) -> Vec<MappedGrapheme> {
    cluster_boundaries(text)
        .windows(2)
        .enumerate()
        .map(|(index, pair)| MappedGrapheme {
            id: u32::try_from(index).expect("grapheme id fits u32"),
            range: pair[0]..pair[1],
        })
        .collect()
}

fn assert_close(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= CLOSE_TOLERANCE,
        "{label}: expected {expected}, got {actual}"
    );
}

fn caret_pairs(layout: &ShapedLayout) -> Vec<(usize, f32)> {
    layout
        .carets
        .iter()
        .map(|caret| (caret.byte, caret.x))
        .collect()
}

fn assert_carets_close(actual: &[(usize, f32)], expected: &[(usize, f32)]) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "caret count mismatch: expected {expected:?}, got {actual:?}"
    );
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual.0, expected.0, "caret {index} logical byte");
        assert_close(actual.1, expected.1, "caret x");
    }
}

fn assert_no_diagnostics(build: &ShapedLayoutBuild) {
    assert!(
        build.diagnostics.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        build.diagnostics.diagnostics
    );
    assert_eq!(build.diagnostics.dropped_events, 0);
}

fn assert_build_contract(
    build: &ShapedLayoutBuild,
    text: &str,
    expected_association: GraphemeAssociationCompleteness,
) {
    let expected_graphemes = expected_graphemes(text);
    assert_eq!(build.mapping.graphemes, expected_graphemes);
    assert_eq!(
        build.mapping.source_completeness,
        SourcePartitionCompleteness::Complete
    );
    assert_eq!(
        build.mapping.ownership_accounting_completeness,
        OwnershipAccountingCompleteness::Complete
    );
    let expected_availability = if text.is_empty() {
        ValidOwnershipAvailability::Unavailable
    } else {
        ValidOwnershipAvailability::Available
    };
    assert_eq!(
        build.mapping.valid_ownership_availability,
        expected_availability
    );
    let expected_association = if text.is_empty() {
        GraphemeAssociationCompleteness::Unavailable
    } else {
        expected_association
    };
    assert_eq!(build.mapping.association_completeness, expected_association);

    let mut expected_caret_bytes = cluster_boundaries(text);
    expected_caret_bytes.dedup();
    assert_eq!(
        build
            .layout
            .carets
            .iter()
            .map(|caret| caret.byte)
            .collect::<Vec<_>>(),
        expected_caret_bytes
    );
    assert!(build.layout.width.is_finite() && build.layout.width >= 0.0);
    for caret in &build.layout.carets {
        assert!(caret.x.is_finite() && caret.x >= 0.0);
        assert_close(build.layout.caret_x(caret.byte), caret.x, "caret_x lookup");
        let nearest = build.layout.caret_offset(caret.x);
        let nearest_stop = build
            .layout
            .carets
            .iter()
            .find(|candidate| candidate.byte == nearest)
            .expect("caret_offset must return a caret byte");
        assert_close(nearest_stop.x, caret.x, "caret_offset roundtrip");
    }

    if text.is_empty() {
        assert!(build.layout.glyphs.is_empty());
        assert!(build.mapping.fragments.is_empty());
        return;
    }

    let mut fragments = build.mapping.fragments.iter().collect::<Vec<_>>();
    fragments.sort_by_key(|fragment| (fragment.range.start, fragment.range.end));
    let mut fragment_cursor = 0usize;
    let mut expected_anchor_counts = BTreeMap::<usize, usize>::new();
    let mut associated_graphemes = BTreeSet::new();
    let mut total_mapping_glyphs = 0usize;
    for fragment in &fragments {
        assert_eq!(fragment.range.start, fragment_cursor);
        assert!(fragment.range.end > fragment.range.start);
        assert!(text.is_char_boundary(fragment.range.start));
        assert!(text.is_char_boundary(fragment.range.end));
        fragment_cursor = fragment.range.end;

        assert!(
            fragment
                .clusters
                .windows(2)
                .all(|pair| pair[0].anchor < pair[1].anchor),
            "cluster anchors must be strictly increasing within a fragment"
        );
        let mut cluster_ranges = fragment
            .clusters
            .iter()
            .map(|cluster| cluster.range.clone())
            .collect::<Vec<_>>();
        cluster_ranges.sort_by_key(|range| range.start);
        let mut range_cursor = fragment.range.start;
        for range in cluster_ranges {
            assert_eq!(range.start, range_cursor);
            assert!(range.end > range.start);
            assert!(text.is_char_boundary(range.start));
            assert!(text.is_char_boundary(range.end));
            range_cursor = range.end;
        }
        assert_eq!(
            range_cursor, fragment.range.end,
            "cluster envelopes must cover the fragment exactly"
        );

        let mut owners = vec![None; fragment.glyph_clusters.len()];
        total_mapping_glyphs += fragment.glyph_clusters.len();
        for cluster in &fragment.clusters {
            assert!(cluster.anchor >= fragment.range.start);
            assert!(cluster.anchor < fragment.range.end);
            assert_eq!(cluster.range.start, cluster.anchor);
            assert!(cluster.range.end > cluster.range.start);
            assert!(cluster.range.end <= fragment.range.end);
            assert!(text.is_char_boundary(cluster.anchor));
            assert!(text.is_char_boundary(cluster.range.end));
            assert!(!cluster.glyph_indices.is_empty());
            let mut previous_index = None;
            for glyph_index in &cluster.glyph_indices {
                let glyph_index = usize::try_from(*glyph_index).expect("glyph index fits usize");
                assert!(glyph_index < fragment.glyph_clusters.len());
                assert!(previous_index.is_none_or(|previous| previous < glyph_index));
                previous_index = Some(glyph_index);
                assert!(
                    owners[glyph_index].replace(cluster.anchor).is_none(),
                    "each glyph must have exactly one cluster owner"
                );
            }

            let expected_ids = expected_graphemes
                .iter()
                .filter(|grapheme| {
                    grapheme.range.start < cluster.range.end
                        && cluster.range.start < grapheme.range.end
                })
                .map(|grapheme| grapheme.id)
                .collect::<Vec<_>>();
            assert_eq!(
                cluster.grapheme_ids, expected_ids,
                "grapheme associations must be the exact half-open overlap set"
            );
            associated_graphemes.extend(cluster.grapheme_ids.iter().copied());
        }
        for (glyph_index, anchor) in fragment.glyph_clusters.iter().enumerate() {
            assert_eq!(owners[glyph_index], Some(*anchor));
            *expected_anchor_counts.entry(*anchor).or_default() += 1;
        }
    }
    assert_eq!(fragment_cursor, text.len());
    assert_eq!(
        associated_graphemes,
        expected_graphemes
            .iter()
            .map(|grapheme| grapheme.id)
            .collect::<BTreeSet<_>>()
    );

    assert_eq!(build.layout.glyphs.len(), total_mapping_glyphs);
    let mut actual_anchor_counts = BTreeMap::<usize, usize>::new();
    for glyph in &build.layout.glyphs {
        assert!(glyph.x.is_finite());
        assert!(glyph.y.is_finite());
        assert!(
            expected_anchor_counts.contains_key(&glyph.cluster),
            "laid glyph anchor {} must come from mapping output",
            glyph.cluster
        );
        *actual_anchor_counts.entry(glyph.cluster).or_default() += 1;
    }
    assert_eq!(actual_anchor_counts, expected_anchor_counts);
}

fn assert_layout_matches_raw(build: &ShapedLayoutBuild, raw: &ShapedRun, face: u16) {
    assert_eq!(
        build.layout.glyphs.len(),
        raw.glyphs.len(),
        "mapping layout must preserve raw glyph count"
    );
    assert_close(build.layout.width, raw.width, "layout width vs raw width");
    let mut advance_sum = 0.0f32;
    for (index, (laid, raw_glyph)) in build.layout.glyphs.iter().zip(&raw.glyphs).enumerate() {
        assert_eq!(raw_glyph.key.face, face, "raw fallback slot {index}");
        assert_eq!(laid.face, face, "laid fallback slot {index}");
        assert_eq!(laid.glyph, raw_glyph.key.glyph, "glyph id {index}");
        assert_eq!(laid.cluster, raw_glyph.cluster, "glyph anchor {index}");
        assert_close(laid.x, raw_glyph.x, "glyph x offset");
        assert_close(laid.y, raw_glyph.y, "glyph y offset");
        assert!(
            raw_glyph.advance.is_finite() && raw_glyph.advance >= 0.0,
            "glyph advance must be finite and non-negative"
        );
        advance_sum += raw_glyph.advance;
    }
    assert_close(advance_sum, raw.width, "sum of glyph advances");
}

fn glyph_face_and_id_pairs(layout: &ShapedLayout) -> Vec<(u16, u32)> {
    layout
        .glyphs
        .iter()
        .map(|glyph| (glyph.face, glyph.glyph))
        .collect()
}

fn glyph_ids(layout: &ShapedLayout) -> Vec<u32> {
    layout.glyphs.iter().map(|glyph| glyph.glyph).collect()
}

fn glyph_anchors(layout: &ShapedLayout) -> Vec<usize> {
    layout.glyphs.iter().map(|glyph| glyph.cluster).collect()
}

fn assert_backend_matches_build(backend: &SoftBackend, build: &ShapedLayoutBuild, text: &str) {
    let style = TextStyle::default();
    let line = backend
        .shaped_line_full_directional(text, &style, TextDirection::Auto)
        .expect("backend shaped line");
    assert_close(line.width, build.layout.width, "backend width");
    assert_eq!(line.carets.len(), build.layout.carets.len());
    for (backend_caret, mapping_caret) in line.carets.iter().zip(&build.layout.carets) {
        assert_eq!(backend_caret.offset, mapping_caret.byte);
        assert_close(backend_caret.x, mapping_caret.x, "backend caret x");
    }
    assert_eq!(line.glyphs.len(), build.layout.glyphs.len());
    for (backend_glyph, mapping_glyph) in line.glyphs.iter().zip(&build.layout.glyphs) {
        assert_eq!(backend_glyph.offset, mapping_glyph.cluster);
        assert_eq!(backend_glyph.face, mapping_glyph.face);
        assert_eq!(backend_glyph.glyph, mapping_glyph.glyph);
        assert_close(backend_glyph.x, mapping_glyph.x, "backend glyph x");
        assert_close(backend_glyph.y, mapping_glyph.y, "backend glyph y");
    }

    let cached = backend
        .shaped_line_full_directional(text, &style, TextDirection::Auto)
        .expect("backend cache hit");
    assert_eq!(line, cached, "repeated shaped request must be identical");

    if crate::text::needs_shaping(text) {
        let measured = backend.measure_text(text, &style);
        assert_close(measured.w, build.layout.width, "measure_text width");
        assert_close(
            measured.h,
            backend.line_height(&style),
            "measure_text line height",
        );
        for caret in &build.layout.carets {
            assert_close(
                backend.caret_x(text, caret.byte, &style),
                caret.x,
                "metric caret_x",
            );
            let offset = backend.caret_offset(text, caret.x, &style);
            let roundtrip = build
                .layout
                .carets
                .iter()
                .find(|candidate| candidate.byte == offset)
                .expect("caret_offset must return a boundary");
            assert_close(roundtrip.x, caret.x, "metric caret_offset");
        }
    }

    let expected_direction = BidiParagraph::new(text, TextDirection::Auto).direction();
    let laid = ProportionalEngine::new(backend)
        .with_typography_geometry()
        .layout_shared(text, &style, 0.0);
    assert_eq!(laid.lines.len(), 1);
    let line_box = &laid.lines[0];
    assert_eq!(line_box.start, 0);
    assert_eq!(line_box.end, text.len());
    assert_eq!(line_box.direction, expected_direction);
    assert_close(line_box.width, build.layout.width, "proportional width");
    assert!(line_box.height > 0.0);
    assert!(line_box.baseline > 0.0);
    assert!(line_box.baseline <= line_box.height);
    let line_metrics = backend.line_font_metrics(text, &style);
    assert_close(
        line_box.baseline,
        line_metrics.ascent(),
        "multi-face baseline offset",
    );
    assert_close(
        line_box.height,
        line_metrics.ascent() + line_metrics.descent() + line_metrics.line_gap(),
        "multi-face natural line height",
    );
    assert_close(laid.size.w, line_box.width, "laid out width");
    assert_close(laid.size.h, line_box.height, "laid out height");
    assert_eq!(line_box.carets.len(), build.layout.carets.len());
    for (box_caret, mapping_caret) in line_box.carets.iter().zip(&build.layout.carets) {
        assert_eq!(box_caret.offset, mapping_caret.byte);
        assert_close(box_caret.x, mapping_caret.x, "proportional caret x");
    }
    assert_eq!(line_box.glyphs.len(), build.layout.glyphs.len());
    for (box_glyph, mapping_glyph) in line_box.glyphs.iter().zip(&build.layout.glyphs) {
        assert_eq!(box_glyph.offset, mapping_glyph.cluster);
        assert_eq!(box_glyph.face, mapping_glyph.face);
        assert_eq!(box_glyph.glyph, mapping_glyph.glyph);
        assert_close(box_glyph.x, mapping_glyph.x, "proportional glyph x");
        assert_close(box_glyph.y, mapping_glyph.y, "proportional glyph y");
    }
}

#[test]
fn latin_matrix_preserves_glyph_ids_advances_offsets_and_mapping() {
    let engine = fixture_engine();
    for text in ["Hello", "é", "x\u{0301}", "fi", "fl", "AV"] {
        let build = shape_build(&engine, text, TextDirection::Auto);
        assert_build_contract(&build, text, GraphemeAssociationCompleteness::Complete);
        assert_no_diagnostics(&build);
    }

    let hello = shape_build(&engine, "Hello", TextDirection::Auto);
    let raw_hello = raw_run(
        crate::test_fonts::LATIN,
        0,
        0,
        "Hello",
        false,
        Script::Latin,
    );
    assert_layout_matches_raw(&hello, &raw_hello, 0);
    assert_eq!(glyph_ids(&hello.layout), vec![43, 72, 79, 79, 82]);
    assert_eq!(glyph_anchors(&hello.layout), vec![0, 1, 2, 3, 4]);
    assert_close(hello.layout.width, 40.554_688, "Hello width");
    assert_eq!(
        raw_hello
            .glyphs
            .iter()
            .map(|glyph| glyph.advance)
            .collect::<Vec<_>>(),
        vec![12.03125, 9.84375, 4.4453125, 4.4453125, 9.7890625]
    );
    assert_carets_close(
        &caret_pairs(&hello.layout),
        &[
            (0, 0.0),
            (1, 12.03125),
            (2, 21.875),
            (3, 26.320313),
            (4, 30.765625),
            (5, 40.554_688),
        ],
    );

    let extended = shape_build(&engine, "é", TextDirection::Auto);
    assert_eq!(glyph_ids(&extended.layout), vec![171]);
    assert_eq!(extended.mapping.graphemes[0].range, 0..2);
    assert_close(extended.layout.width, 9.84375, "extended Latin width");

    let combining = shape_build(&engine, "x\u{0301}", TextDirection::Auto);
    let raw_combining = raw_run(
        crate::test_fonts::LATIN,
        0,
        0,
        "x\u{0301}",
        false,
        Script::Latin,
    );
    assert_layout_matches_raw(&combining, &raw_combining, 0);
    assert_eq!(glyph_ids(&combining.layout), vec![91, 690]);
    assert_eq!(glyph_anchors(&combining.layout), vec![0, 0]);
    assert_eq!(combining.mapping.fragments[0].clusters.len(), 1);
    assert_eq!(
        combining.mapping.fragments[0].clusters[0].grapheme_ids,
        vec![0]
    );
    assert_carets_close(&caret_pairs(&combining.layout), &[(0, 0.0), (3, 9.46875)]);

    for (text, ligature) in [("fi", 5042u32), ("fl", 5043u32)] {
        let build = shape_build(&engine, text, TextDirection::Auto);
        let raw = raw_run(crate::test_fonts::LATIN, 0, 0, text, false, Script::Latin);
        assert_layout_matches_raw(&build, &raw, 0);
        assert_eq!(glyph_ids(&build.layout), vec![ligature]);
        let fragment = &build.mapping.fragments[0];
        assert_eq!(fragment.glyph_clusters, vec![0]);
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(fragment.clusters[0].range, 0..2);
        assert_eq!(fragment.clusters[0].glyph_indices, vec![0]);
        assert_eq!(fragment.clusters[0].grapheme_ids, vec![0, 1]);
        assert_carets_close(
            &caret_pairs(&build.layout),
            &[(0, 0.0), (1, 10.078125), (2, 10.078125)],
        );
    }

    let kerned = shape_build(&engine, "AV", TextDirection::Auto);
    let raw_kerned = raw_run(crate::test_fonts::LATIN, 0, 0, "AV", false, Script::Latin);
    assert_layout_matches_raw(&kerned, &raw_kerned, 0);
    assert_eq!(glyph_ids(&kerned.layout), vec![36, 57]);
    assert_eq!(glyph_anchors(&kerned.layout), vec![0, 1]);
    assert_close(kerned.layout.width, 20.867_188, "kerned width");
    assert_close(kerned.layout.glyphs[1].x, 9.921875, "kerned second x");
    let width_a = shape_build(&engine, "A", TextDirection::Auto).layout.width;
    let width_v = shape_build(&engine, "V", TextDirection::Auto).layout.width;
    assert_close(width_a, 10.945_312_5, "A width");
    assert_close(width_v, 10.945_312_5, "V width");
    assert!(
        kerned.layout.width < width_a + width_v - 0.5,
        "AV must apply kerning to both advances and offsets"
    );
}

#[test]
fn arabic_matrix_handles_rtl_joining_zwnj_marks_and_mixed_direction() {
    let engine = fixture_engine();

    let rtl = shape_build(&engine, "مرحبا", TextDirection::Auto);
    assert_build_contract(&rtl, "مرحبا", GraphemeAssociationCompleteness::Complete);
    assert_no_diagnostics(&rtl);
    let raw_rtl = raw_run(
        crate::test_fonts::LATIN,
        0,
        0,
        "مرحبا",
        true,
        Script::Arabic,
    );
    assert_layout_matches_raw(&rtl, &raw_rtl, 0);
    assert_eq!(glyph_ids(&rtl.layout), vec![5256, 5260, 5277, 5288, 5341]);
    assert_eq!(glyph_anchors(&rtl.layout), vec![8, 6, 4, 2, 0]);
    assert_close(rtl.layout.width, 36.992_188, "Arabic width");
    assert_carets_close(
        &caret_pairs(&rtl.layout),
        &[
            (0, 36.992_188),
            (2, 28.421875),
            (4, 19.59375),
            (6, 9.703125),
            (8, 4.875),
            (10, 0.0),
        ],
    );

    let isolated = shape_build(&engine, "ب", TextDirection::Auto);
    assert_eq!(glyph_ids(&isolated.layout), vec![1366]);
    assert_close(isolated.layout.width, 15.0625, "isolated beh width");
    let joined = shape_build(&engine, "بب", TextDirection::Auto);
    let raw_joined = raw_run(crate::test_fonts::LATIN, 0, 0, "بب", true, Script::Arabic);
    assert_layout_matches_raw(&joined, &raw_joined, 0);
    assert_eq!(glyph_ids(&joined.layout), vec![5258, 5259]);
    assert!(
        glyph_ids(&joined.layout).iter().all(|glyph| *glyph != 1366),
        "joined beh must not reuse the isolated glyph"
    );
    assert_close(joined.layout.width, 20.164_063, "joined beh width");

    let lam_alef = shape_build(&engine, "لا", TextDirection::Auto);
    let raw_lam_alef = raw_run(crate::test_fonts::LATIN, 0, 0, "لا", true, Script::Arabic);
    assert_layout_matches_raw(&lam_alef, &raw_lam_alef, 0);
    assert_eq!(glyph_ids(&lam_alef.layout), vec![5365]);
    let lam_alef_cluster = &lam_alef.mapping.fragments[0].clusters[0];
    assert_eq!(lam_alef_cluster.range, 0..4);
    assert_eq!(lam_alef_cluster.grapheme_ids, vec![0, 1]);
    assert_carets_close(
        &caret_pairs(&lam_alef.layout),
        &[(0, 9.125), (2, 0.0), (4, 0.0)],
    );

    let text = "ب\u{200C}ت";
    let zwnj = shape_build(&engine, text, TextDirection::Auto);
    assert_build_contract(&zwnj, text, GraphemeAssociationCompleteness::Complete);
    assert_no_diagnostics(&zwnj);
    let raw_zwnj = raw_run(crate::test_fonts::LATIN, 0, 0, text, true, Script::Arabic);
    assert_layout_matches_raw(&zwnj, &raw_zwnj, 0);
    assert_eq!(glyph_ids(&zwnj.layout), vec![1368, 3, 1366]);
    assert_eq!(glyph_anchors(&zwnj.layout), vec![5, 2, 0]);
    assert_eq!(
        zwnj.mapping
            .graphemes
            .iter()
            .map(|grapheme| grapheme.range.clone())
            .collect::<Vec<_>>(),
        vec![0..5, 5..7]
    );
    let fragment = &zwnj.mapping.fragments[0];
    assert_eq!(fragment.range, 0..7);
    assert!(fragment.rtl);
    assert_eq!(fragment.glyph_clusters, vec![5, 2, 0]);
    assert_eq!(
        fragment
            .clusters
            .iter()
            .map(|cluster| (
                cluster.anchor,
                cluster.range.clone(),
                cluster.glyph_indices.clone(),
                cluster.grapheme_ids.clone()
            ))
            .collect::<Vec<_>>(),
        vec![
            (0, 0..2, vec![2], vec![0]),
            (2, 2..5, vec![1], vec![0]),
            (5, 5..7, vec![0], vec![1]),
        ]
    );
    for anchor in [0usize, 2, 5, 7] {
        assert!(
            text.is_char_boundary(anchor),
            "ZWNJ shaping uses legal UTF-8 anchors"
        );
    }
    assert_carets_close(
        &caret_pairs(&zwnj.layout),
        &[(0, 30.125), (5, 15.0625), (7, 0.0)],
    );

    let mark = shape_build(&engine, "م\u{0651}", TextDirection::Auto);
    let raw_mark = raw_run(
        crate::test_fonts::LATIN,
        0,
        0,
        "م\u{0651}",
        true,
        Script::Arabic,
    );
    assert_layout_matches_raw(&mark, &raw_mark, 0);
    assert_eq!(glyph_ids(&mark.layout), vec![1402, 1390]);
    assert_eq!(glyph_anchors(&mark.layout), vec![0, 0]);
    assert_close(mark.layout.glyphs[0].y, 1.953_125, "mark y offset");
    assert_eq!(mark.mapping.fragments[0].clusters.len(), 1);
    assert_eq!(mark.mapping.fragments[0].clusters[0].range, 0..4);
    assert_eq!(mark.mapping.fragments[0].clusters[0].grapheme_ids, vec![0]);
    assert_close(mark.layout.width, 9.90625, "Arabic mark width");

    let mixed = shape_build(&engine, "abc مرحبا 123", TextDirection::Auto);
    assert_build_contract(
        &mixed,
        "abc مرحبا 123",
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&mixed);
    assert_eq!(
        mixed
            .mapping
            .fragments
            .iter()
            .map(|fragment| (fragment.range.clone(), fragment.rtl))
            .collect::<Vec<_>>(),
        vec![(0..4, false), (15..18, false), (4..15, true)]
    );
    assert_eq!(
        glyph_ids(&mixed.layout),
        vec![68, 69, 70, 3, 20, 21, 22, 3, 5256, 5260, 5277, 5288, 5341]
    );
    assert_eq!(
        glyph_anchors(&mixed.layout),
        vec![0, 1, 2, 3, 15, 16, 17, 14, 12, 10, 8, 6, 4]
    );
    assert_close(mixed.layout.width, 106.460_94, "mixed direction width");
}

#[test]
fn devanagari_matrix_handles_reordering_conjuncts_and_combining_marks() {
    let engine = fixture_engine();
    let cmap = ttf_parser::Face::parse(crate::test_fonts::DEVANAGARI, 0)
        .expect("Devanagari fixture must parse");
    let ka = cmap.glyph_index('क').expect("क cmap").0;
    let i_matra = cmap.glyph_index('ि').expect("ि cmap").0;
    assert_eq!((ka, i_matra), (4, 3));

    let reordered = shape_build(&engine, "कि", TextDirection::Auto);
    assert_build_contract(&reordered, "कि", GraphemeAssociationCompleteness::Complete);
    assert_no_diagnostics(&reordered);
    let raw_reordered = raw_run(
        crate::test_fonts::DEVANAGARI,
        0,
        3,
        "कि",
        false,
        Script::Devanagari,
    );
    assert_layout_matches_raw(&reordered, &raw_reordered, 3);
    assert_eq!(
        glyph_ids(&reordered.layout),
        vec![12, 4],
        "reordering/substitution must produce shaped ids, not cmap order [क, ि]"
    );
    assert_eq!(glyph_anchors(&reordered.layout), vec![0, 0]);
    assert_close(reordered.layout.width, 16.432, "Devanagari reordered width");
    assert_carets_close(&caret_pairs(&reordered.layout), &[(0, 0.0), (6, 16.432)]);

    let conjunct = shape_build(&engine, "क्ष", TextDirection::Auto);
    let raw_conjunct = raw_run(
        crate::test_fonts::DEVANAGARI,
        0,
        3,
        "क्ष",
        false,
        Script::Devanagari,
    );
    assert_layout_matches_raw(&conjunct, &raw_conjunct, 3);
    assert_eq!(glyph_ids(&conjunct.layout), vec![6]);
    assert_eq!(glyph_anchors(&conjunct.layout), vec![0]);
    assert_eq!(conjunct.mapping.graphemes[0].range, 0..9);
    assert_close(conjunct.layout.width, 11.472, "Devanagari conjunct width");

    let complex = shape_build(&engine, "किं", TextDirection::Auto);
    let raw_complex = raw_run(
        crate::test_fonts::DEVANAGARI,
        0,
        3,
        "किं",
        false,
        Script::Devanagari,
    );
    assert_layout_matches_raw(&complex, &raw_complex, 3);
    assert_eq!(glyph_ids(&complex.layout), vec![19, 4, 26]);
    assert_eq!(glyph_anchors(&complex.layout), vec![0, 0, 0]);
    assert_close(complex.layout.width, 16.432, "complex cluster width");
    assert_eq!(
        raw_complex
            .glyphs
            .iter()
            .map(|glyph| glyph.advance)
            .collect::<Vec<_>>(),
        vec![4.144, 12.288, 0.0]
    );
    assert_eq!(complex.mapping.fragments[0].clusters.len(), 1);
    assert_eq!(complex.mapping.fragments[0].clusters[0].range, 0..9);
    assert_eq!(
        complex.mapping.fragments[0].clusters[0].glyph_indices,
        vec![0, 1, 2]
    );
    assert_eq!(
        complex.mapping.fragments[0].clusters[0].grapheme_ids,
        vec![0]
    );
}

#[test]
fn cjk_matrix_uses_script_faces_and_keeps_wrapping_lossless() {
    let engine = fixture_engine();

    let simplified = shape_build(&engine, "中文世界", TextDirection::Auto);
    assert_build_contract(
        &simplified,
        "中文世界",
        GraphemeAssociationCompleteness::Complete,
    );
    assert_eq!(
        glyph_face_and_id_pairs(&simplified.layout),
        vec![(1, 5), (1, 8), (1, 4), (1, 12)]
    );
    assert_eq!(glyph_anchors(&simplified.layout), vec![0, 3, 6, 9]);
    assert_close(simplified.layout.width, 64.0, "simplified Chinese width");
    assert_carets_close(
        &caret_pairs(&simplified.layout),
        &[(0, 0.0), (3, 16.0), (6, 32.0), (9, 48.0), (12, 64.0)],
    );

    let traditional = shape_build(&engine, "繁體中文", TextDirection::Auto);
    assert_build_contract(
        &traditional,
        "繁體中文",
        GraphemeAssociationCompleteness::Complete,
    );
    let traditional_fragment = &traditional.mapping.fragments[0];
    assert_eq!(
        traditional.mapping.fragments[0]
            .clusters
            .iter()
            .map(|cluster| cluster.item_index)
            .collect::<Vec<_>>(),
        vec![0, 0, 1, 1]
    );
    assert_eq!(traditional_fragment.glyph_clusters, vec![0, 3, 6, 9]);
    assert_eq!(
        glyph_face_and_id_pairs(&traditional.layout),
        vec![(6, 4), (6, 5), (1, 5), (1, 8)]
    );
    assert_close(traditional.layout.width, 64.0, "traditional Chinese width");

    let japanese = shape_build(&engine, "日本語のカ", TextDirection::Auto);
    assert_build_contract(
        &japanese,
        "日本語のカ",
        GraphemeAssociationCompleteness::Complete,
    );
    let japanese_fragment = &japanese.mapping.fragments[0];
    assert_eq!(
        japanese_fragment
            .clusters
            .iter()
            .map(|cluster| cluster.item_index)
            .collect::<Vec<_>>(),
        vec![0, 0, 0, 1, 2]
    );
    assert_eq!(japanese_fragment.glyph_clusters, vec![0, 3, 6, 9, 12]);
    assert_eq!(
        glyph_face_and_id_pairs(&japanese.layout),
        vec![(1, 9), (1, 10), (1, 13), (4, 2), (4, 3)]
    );
    assert_close(japanese.layout.width, 80.0, "Japanese width");

    let korean = shape_build(&engine, "한국어한글", TextDirection::Auto);
    assert_build_contract(
        &korean,
        "한국어한글",
        GraphemeAssociationCompleteness::Complete,
    );
    assert_eq!(
        glyph_face_and_id_pairs(&korean.layout),
        vec![(5, 50), (5, 25), (5, 36), (5, 50), (5, 31)]
    );
    assert_close(korean.layout.width, 73.6, "Korean width");

    let punctuation = shape_build(&engine, "中文、。", TextDirection::Auto);
    assert_build_contract(
        &punctuation,
        "中文、。",
        GraphemeAssociationCompleteness::Complete,
    );
    assert_eq!(
        glyph_face_and_id_pairs(&punctuation.layout),
        vec![(1, 5), (1, 8), (1, 2), (1, 3)]
    );
    assert_close(punctuation.layout.width, 64.0, "CJK punctuation width");

    let backend = fixture_backend();
    let style = TextStyle::default();
    let text = "中文、。中文世界";
    let max_width = 48.0;
    let laid = ProportionalEngine::new(&backend)
        .with_typography_geometry()
        .layout_shared(text, &style, max_width);
    assert!(laid.lines.len() >= 2, "CJK text must wrap at 48px");
    let mut cursor = 0usize;
    for line in &laid.lines {
        assert_eq!(line.start, cursor);
        assert!(line.end > line.start);
        assert!(text.is_char_boundary(line.start));
        assert!(text.is_char_boundary(line.end));
        let slice = &text[line.start..line.end];
        assert!(
            !y901_ui::wrap::line_starts_forbidden(slice),
            "line must not start with closing punctuation: {slice:?}"
        );
        assert!(
            !y901_ui::wrap::line_ends_forbidden(slice),
            "line must not end with opening punctuation: {slice:?}"
        );
        assert!(
            line.width <= max_width + 0.01,
            "wrapped CJK line exceeds max width: {}",
            line.width
        );
        assert_eq!(line.direction, TextDirection::Ltr);
        let line_metrics = backend.line_font_metrics(slice, &style);
        assert_close(
            line.baseline,
            line.top + line_metrics.ascent(),
            "wrapped multi-face baseline",
        );
        cursor = line.end;
    }
    assert_eq!(cursor, text.len());
    let last = laid.lines.last().expect("at least one line");
    assert_close(laid.size.h, last.top + last.height, "wrapped layout height");

    let kinsoku = y901_ui::wrap::wrap(text, max_width, |slice| {
        backend.measure_text(slice, &style).w
    });
    let joined = kinsoku
        .iter()
        .map(|line| line.text.as_str())
        .collect::<String>();
    assert_eq!(
        joined, text,
        "kinsoku wrapping must not drop or duplicate text"
    );
    for line in &kinsoku {
        assert!(!y901_ui::wrap::line_starts_forbidden(&line.text));
        assert!(!y901_ui::wrap::line_ends_forbidden(&line.text));
    }
}

#[test]
fn emoji_matrix_uses_sequences_fallback_and_reports_missing_evidence() {
    let engine = fixture_engine();

    let variation = shape_build(&engine, "❤️", TextDirection::Auto);
    assert_build_contract(&variation, "❤️", GraphemeAssociationCompleteness::Complete);
    assert_eq!(
        variation.diagnostics.diagnostics.len(),
        1,
        "fixture 没有 U+2764 U+FE0F 的 UVS 或替换时，必须报告序列证据不足"
    );
    let variation_diagnostic = &variation.diagnostics.diagnostics[0];
    assert_eq!(variation_diagnostic.source_range.as_range(), 0..6);
    assert_eq!(
        variation_diagnostic.reason,
        MissingGlyphReason::PartialSequence
    );
    assert_eq!(variation_diagnostic.codepoints, vec![0x2764, 0xFE0F]);
    assert_eq!(variation_diagnostic.notdef_count, 0);
    assert_eq!(variation.diagnostics.dropped_events, 0);
    assert_eq!(glyph_ids(&variation.layout), vec![4076, 3]);
    assert_eq!(glyph_anchors(&variation.layout), vec![0, 0]);
    assert_eq!(variation.mapping.graphemes[0].range, 0..6);
    assert_close(variation.layout.width, 13.40625, "variation selector width");

    let flag = shape_build(&engine, "🇨🇳", TextDirection::Auto);
    assert_build_contract(&flag, "🇨🇳", GraphemeAssociationCompleteness::Complete);
    assert_no_diagnostics(&flag);
    assert_eq!(glyph_face_and_id_pairs(&flag.layout), vec![(2, 15)]);
    assert_eq!(flag.mapping.graphemes[0].range, 0..8);
    assert_close(flag.layout.width, 20.3125, "regional indicator width");

    let skin_tone = shape_build(&engine, "👍🏽", TextDirection::Auto);
    assert_build_contract(&skin_tone, "👍🏽", GraphemeAssociationCompleteness::Complete);
    assert_no_diagnostics(&skin_tone);
    assert_eq!(glyph_face_and_id_pairs(&skin_tone.layout), vec![(2, 8)]);
    assert_eq!(skin_tone.mapping.graphemes[0].range, 0..8);
    assert_close(skin_tone.layout.width, 20.3125, "skin tone width");

    let family_text = "👨‍👩‍👧‍👦";
    let family = shape_build(&engine, family_text, TextDirection::Auto);
    assert_build_contract(
        &family,
        family_text,
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&family);
    assert_eq!(glyph_face_and_id_pairs(&family.layout), vec![(7, 34)]);
    assert_eq!(family.mapping.graphemes[0].range, 0..25);
    assert_close(family.layout.width, 20.3125, "ZWJ family width");

    let keycap = shape_build(&engine, "1\u{FE0F}\u{20E3}", TextDirection::Auto);
    assert_build_contract(
        &keycap,
        "1\u{FE0F}\u{20E3}",
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&keycap);
    assert_eq!(
        glyph_face_and_id_pairs(&keycap.layout),
        vec![(7, 46), (7, 1)]
    );
    assert_eq!(keycap.mapping.graphemes[0].range, 0..7);
    assert_close(keycap.layout.width, 20.3125, "keycap width");

    let fallback_engine = fixture_engine_without_emoji_sequences();
    let missing = shape_build(&fallback_engine, family_text, TextDirection::Auto);
    assert_build_contract(
        &missing,
        family_text,
        GraphemeAssociationCompleteness::Complete,
    );
    assert!(
        missing.layout.glyphs.iter().all(|glyph| glyph.face == 0),
        "without the sequence fixture, missing evidence must stay on the primary face: {:?}",
        missing.layout.glyphs
    );
    let raw_missing = raw_run(
        crate::test_fonts::LATIN,
        0,
        0,
        family_text,
        false,
        Script::Common,
    );
    assert_layout_matches_raw(&missing, &raw_missing, 0);
    assert_eq!(missing.diagnostics.diagnostics.len(), 1);
    assert_eq!(missing.diagnostics.dropped_events, 0);
    let diagnostic = &missing.diagnostics.diagnostics[0];
    assert_eq!(diagnostic.source_range.as_range(), 0..family_text.len());
    assert_eq!(
        diagnostic.codepoints,
        vec![0x1F468, 0x200D, 0x1F469, 0x200D, 0x1F467, 0x200D, 0x1F466]
    );
    assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
    assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
    assert_eq!(diagnostic.reason, MissingGlyphReason::MissingCmap);
    let primary_face = fallback_engine.face_slot(0).map(|slot| slot.id());
    assert_eq!(diagnostic.primary_face.as_ref(), primary_face);
    assert_eq!(diagnostic.selected_face.as_ref(), primary_face);
    assert!(diagnostic.candidate_faces.is_empty());
    let actual_notdefs = missing
        .layout
        .glyphs
        .iter()
        .filter(|glyph| glyph.glyph == 0)
        .count();
    assert!(
        actual_notdefs > 0,
        "missing sequence must emit notdef glyphs"
    );
    assert_eq!(diagnostic.notdef_count, actual_notdefs);
    assert_eq!(
        diagnostic.glyph_evidence_ids.len(),
        missing.layout.glyphs.len()
    );
    for (index, evidence) in diagnostic.glyph_evidence_ids.iter().enumerate() {
        assert_eq!(evidence.fragment(), FragmentId(0));
        assert_eq!(
            evidence.glyph_index(),
            u32::try_from(index).expect("glyph index fits u32")
        );
    }
}

#[test]
fn bidi_matrix_preserves_logical_ranges_visual_order_and_nested_directions() {
    let engine = fixture_engine();

    let hebrew = shape_build(&engine, "אבג 123", TextDirection::Auto);
    assert_build_contract(
        &hebrew,
        "אבג 123",
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&hebrew);
    assert_eq!(
        hebrew
            .mapping
            .fragments
            .iter()
            .map(|fragment| (fragment.range.clone(), fragment.rtl))
            .collect::<Vec<_>>(),
        vec![(7..10, false), (0..7, true)]
    );
    assert_eq!(
        glyph_ids(&hebrew.layout),
        vec![20, 21, 22, 3, 1321, 1320, 1319]
    );
    assert_eq!(glyph_anchors(&hebrew.layout), vec![7, 8, 9, 6, 4, 2, 0]);
    assert_close(hebrew.layout.width, 62.164_063, "Hebrew mixed width");
    assert_carets_close(
        &caret_pairs(&hebrew.layout),
        &[
            (0, 62.164_063),
            (2, 51.46875),
            (4, 42.21875),
            (6, 35.625),
            (7, 0.0),
            (8, 10.179_687_5),
            (9, 20.359_375),
            (10, 30.539_063),
        ],
    );

    let nested_text = "abc مرحبا (123) def";
    let nested = shape_build(&engine, nested_text, TextDirection::Auto);
    assert_build_contract(
        &nested,
        nested_text,
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&nested);
    assert_eq!(
        nested
            .mapping
            .fragments
            .iter()
            .map(|fragment| (fragment.range.clone(), fragment.rtl))
            .collect::<Vec<_>>(),
        vec![
            (0..4, false),
            (19..20, true),
            (16..19, false),
            (4..16, true),
            (20..24, false),
        ]
    );
    assert_eq!(
        glyph_ids(&nested.layout),
        vec![68, 69, 70, 3, 11, 20, 21, 22, 12, 3, 5256, 5260, 5277, 5288, 5341, 3, 71, 72, 73,]
    );
    assert_eq!(
        glyph_anchors(&nested.layout),
        vec![0, 1, 2, 3, 19, 16, 17, 18, 15, 14, 12, 10, 8, 6, 4, 20, 21, 22, 23,]
    );
    assert_close(nested.layout.width, 149.664_06, "nested bidi width");
    assert_carets_close(
        &caret_pairs(&nested.layout),
        &[
            (0, 0.0),
            (1, 9.804_687_5),
            (2, 19.960_938),
            (3, 28.757_813),
            (4, 118.945_31),
            (6, 110.375),
            (8, 101.546_875),
            (10, 91.65625),
            (12, 86.828_125),
            (14, 81.953_125),
            (15, 76.867_19),
            (16, 40.085_938),
            (17, 50.265_625),
            (18, 60.445_313),
            (19, 40.085_938),
            (20, 118.945_31),
            (21, 124.03125),
            (22, 134.1875),
            (23, 144.03125),
            (24, 149.664_06),
        ],
    );
}

#[test]
fn soft_backend_metrics_baselines_and_typography_geometry_match_shaping() {
    let backend = fixture_backend();
    let engine = fixture_engine();
    for text in [
        "Hello",
        "مرحبا",
        "ب\u{200C}ت",
        "कि",
        "中文世界",
        "❤️",
        "👨‍👩‍👧‍👦",
        "אבג 123",
        "abc مرحبا (123) def",
    ] {
        let build = shape_build(&engine, text, TextDirection::Auto);
        assert_build_contract(&build, text, GraphemeAssociationCompleteness::Complete);
        assert_backend_matches_build(&backend, &build, text);
    }
}

#[test]
fn empty_text_keeps_complete_empty_mapping_and_zero_width_caret() {
    let engine = fixture_engine();
    let build = shape_build(&engine, "", TextDirection::Auto);
    assert_build_contract(&build, "", GraphemeAssociationCompleteness::Unavailable);
    assert_no_diagnostics(&build);
    assert!(build.mapping.graphemes.is_empty());
    assert!(build.mapping.fragments.is_empty());
    assert!(build.layout.glyphs.is_empty());
    assert_carets_close(&caret_pairs(&build.layout), &[(0, 0.0)]);
}

#[test]
fn fallback_context_keeps_arabic_and_indic_segments_on_one_face() {
    let arabic = engine_with(
        crate::test_fonts::arabic_meem(),
        [crate::test_fonts::latin()],
    );
    let lone_meem = arabic.resolve_cluster("\u{0645}").expect("lone meem");
    assert_eq!(
        lone_meem.render_slot(),
        0,
        "primary still covers meem alone"
    );

    let arabic_text = "مرحبا";
    let arabic_build = shape_build_in_text(&arabic, arabic_text, TextDirection::Auto);
    assert_build_contract(
        &arabic_build,
        arabic_text,
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&arabic_build);
    assert_eq!(
        arabic_build
            .mapping
            .fragments
            .iter()
            .map(|fragment| (fragment.range.clone(), fragment.rtl))
            .collect::<Vec<_>>(),
        vec![(0..10, true)]
    );
    assert!(
        arabic_build
            .layout
            .glyphs
            .iter()
            .all(|glyph| glyph.face == 1 && glyph.glyph != 0),
        "whole Arabic joining segment must stay on the fallback face: {:?}",
        arabic_build.layout.glyphs
    );

    let indic = engine_with(
        crate::test_fonts::devanagari_ka(),
        [crate::test_fonts::devanagari()],
    );
    let lone_ka = indic.resolve_cluster("क").expect("lone ka");
    assert_eq!(
        lone_ka.render_slot(),
        1,
        "cmap-only primary lacks shaping support; fallback face must win"
    );

    let indic_text = "कष";
    let indic_build = shape_build_in_text(&indic, indic_text, TextDirection::Auto);
    assert_build_contract(
        &indic_build,
        indic_text,
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&indic_build);
    assert!(
        indic_build
            .layout
            .glyphs
            .iter()
            .all(|glyph| glyph.face == 1 && glyph.glyph != 0),
        "Indic context must not split across faces: {:?}",
        indic_build.layout.glyphs
    );

    let vowel_text = "कि";
    let vowel_build = shape_build_in_text(&indic, vowel_text, TextDirection::Auto);
    assert_build_contract(
        &vowel_build,
        vowel_text,
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&vowel_build);
    assert_eq!(
        vowel_build
            .mapping
            .graphemes
            .iter()
            .map(|grapheme| grapheme.range.clone())
            .collect::<Vec<_>>(),
        vec![0..6]
    );
    assert!(vowel_build
        .layout
        .glyphs
        .iter()
        .all(|glyph| glyph.face == 1 && glyph.glyph != 0));
}

#[test]
fn context_unsafe_reports_diagnostic_and_never_switches_face_mid_context() {
    let engine = engine_with(
        crate::test_fonts::arabic_meem(),
        [crate::test_fonts::arabic_ra()],
    );
    let primary = engine.face_slot(0).expect("primary").id().clone();
    let fallback = engine.face_slot(1).expect("fallback").id().clone();
    let lone_ra = engine.resolve_cluster("\u{0631}").expect("lone ra");
    assert_eq!(lone_ra.render_slot(), 1, "fallback alone fully covers ra");
    assert_eq!(
        lone_ra.coverage(),
        &crate::font::ClusterCoverage::FullyCovered {
            face: fallback.clone(),
        }
    );

    let text = "مر";
    assert_eq!(
        engine.glyph_coverage('م'),
        crate::font::GlyphCoverage::Present
    );
    assert_eq!(
        engine.glyph_coverage('ر'),
        crate::font::GlyphCoverage::Present,
        "scalar cmap coverage may be complete on the fallback face"
    );
    assert!(
        engine.coverage_report(text).is_empty(),
        "scalar cmap coverage has no shaping-context dimension"
    );
    let build = shape_build_in_text(&engine, text, TextDirection::Auto);
    assert_build_contract(&build, text, GraphemeAssociationCompleteness::Complete);
    assert!(
        build.layout.glyphs.iter().all(|glyph| glyph.face == 0),
        "context-unsafe segment must keep the selected slot: {:?}",
        build.layout.glyphs
    );
    assert_eq!(build.diagnostics.diagnostics.len(), 1);
    assert_eq!(build.diagnostics.dropped_events, 0);
    let diagnostic = &build.diagnostics.diagnostics[0];
    assert_eq!(diagnostic.source_range.as_range(), 2..4);
    assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
    assert_eq!(
        diagnostic.reason,
        MissingGlyphReason::ComplexScriptContextUnsafe
    );
    assert_eq!(diagnostic.primary_face.as_ref(), Some(&primary));
    assert_eq!(diagnostic.selected_face.as_ref(), Some(&primary));
    assert_eq!(diagnostic.candidate_faces, vec![fallback]);
    let notdefs = build
        .layout
        .glyphs
        .iter()
        .filter(|glyph| glyph.glyph == 0)
        .count();
    assert_eq!(notdefs, 1, "only the ra cluster should render .notdef");
    assert_eq!(diagnostic.notdef_count, notdefs);
}

#[test]
fn sequence_unsupported_is_reported_and_sequence_fallback_beats_cmap_only_face() {
    let mut engine = engine_with(
        crate::test_fonts::latin(),
        [crate::test_fonts::emoji_family_no_zwj()],
    );
    let family = "👨‍👩‍👧‍👦";
    for scalar in ['👨', '👩', '👧', '👦'] {
        assert_eq!(
            engine.glyph_coverage(scalar),
            crate::font::GlyphCoverage::Present,
            "cmap-only face must still report scalar coverage for {scalar:?}"
        );
    }
    let unsupported = shape_build_in_text(&engine, family, TextDirection::Auto);
    assert_build_contract(
        &unsupported,
        family,
        GraphemeAssociationCompleteness::Complete,
    );
    assert!(
        unsupported
            .layout
            .glyphs
            .iter()
            .all(|glyph| glyph.face == 1),
        "cmap-only family face must still be selected deterministically"
    );
    assert_eq!(unsupported.diagnostics.diagnostics.len(), 1);
    let diagnostic = &unsupported.diagnostics.diagnostics[0];
    assert_eq!(diagnostic.source_range.as_range(), 0..family.len());
    assert_eq!(diagnostic.reason, MissingGlyphReason::PartialSequence);
    assert_eq!(
        diagnostic.selected_face,
        engine.face_slot(1).map(|slot| slot.id().clone())
    );
    let actual_notdefs = unsupported
        .layout
        .glyphs
        .iter()
        .filter(|glyph| glyph.glyph == 0)
        .count();
    assert_eq!(
        actual_notdefs, 0,
        "the cmap-only face has non-zero glyphs but no sequence substitution"
    );
    assert_eq!(diagnostic.notdef_count, actual_notdefs);
    assert!(
        unsupported.layout.glyphs.len() > 1,
        "without ZWJ substitution the four emoji shape as independent glyphs"
    );

    assert!(engine.push_fallback(crate::test_fonts::emoji_sequences()));
    let supported = shape_build_in_text(&engine, family, TextDirection::Auto);
    assert_build_contract(
        &supported,
        family,
        GraphemeAssociationCompleteness::Complete,
    );
    assert_no_diagnostics(&supported);
    assert!(
        supported
            .layout
            .glyphs
            .iter()
            .all(|glyph| glyph.face == 2 && glyph.glyph != 0),
        "sequence-capable later face must win over cmap-only earlier face: {:?}",
        supported.layout.glyphs
    );
}
