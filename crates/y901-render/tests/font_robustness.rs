//! Deterministic robustness corpus for font parsing, rasterization and shaping.
//!
//! These tests are a lightweight, dependency-free substitute for fuzzing in CI:
//! every run feeds the same truncations and byte mutations to the public font
//! boundaries and requires graceful results (no panic, no out-of-bounds access).

use y901_render::backend_font::{FaceSlot, FontContext, VariationKey};
use y901_render::font_engine::{
    is_supported_font_data, rasterize_gid_phased_in_face, rasterize_glyph,
    rasterize_glyph_phased_in_face,
};
use y901_render::{MyFontEngine, SoftBackend};
use y901_ui::{RenderCtx, Size, TextStyle};

const LATIN: &[u8] = include_bytes!("../testdata/fonts/DejaVuSans.ttf");

fn cell() -> Size {
    Size::new(9.0, 18.0)
}

#[test]
fn truncated_fixture_is_handled_without_panicking() {
    let context = FontContext::new().expect("font context");
    let mut lengths = vec![0, 1, 2, 4, 8, 12, 16, 32, 64, 128, 256, 1024];
    lengths.extend([
        LATIN.len() / 4,
        LATIN.len() / 2,
        LATIN.len().saturating_sub(16),
        LATIN.len().saturating_sub(1),
    ]);
    lengths.sort_unstable();
    lengths.dedup();

    for length in lengths {
        let sample = &LATIN[..length.min(LATIN.len())];
        // The parser validates referenced tables lazily, so a trailing byte that
        // belongs to unused padding may remain parseable. Early truncations must
        // still fail closed, while every truncation must return gracefully.
        if length < LATIN.len() / 2 {
            assert!(
                !is_supported_font_data(sample),
                "fixture truncated to {length} bytes must not be accepted"
            );
        }
        let _ = rasterize_glyph(sample, 'A', 16.0);
        let _ = rasterize_glyph_phased_in_face(sample, 0, 'A', 16.0, 2);
        let _ = rasterize_gid_phased_in_face(sample, 0, 36, 16.0, 0);
        let _ = MyFontEngine::new(sample.to_vec(), 15.0, cell());
        let _ = FaceSlot::from_bytes(
            context.identity(),
            sample.to_vec(),
            0,
            VariationKey::empty(),
        );
    }
}

#[test]
fn deterministic_byte_mutations_never_panic_font_boundaries() {
    let context = FontContext::new().expect("font context");
    let offsets = [
        0, 3, 7, 12, 24, 48, 96, 192, 384, 768, 1536, 3072, 6144, 12_288, 24_576, 49_152,
    ];

    for offset in offsets {
        let mut mutated = LATIN.to_vec();
        if offset >= mutated.len() {
            continue;
        }
        mutated[offset] ^= 0xa5;
        let supported = is_supported_font_data(&mutated);
        if supported {
            let _ = rasterize_glyph(&mutated, 'A', 16.0);
            let _ = rasterize_glyph_phased_in_face(&mutated, 0, 'A', 16.0, 3);
            let _ = rasterize_gid_phased_in_face(&mutated, 0, 36, 16.0, 1);
        }
        let _ = MyFontEngine::new(mutated.clone(), 15.0, cell());
        let _ = FaceSlot::from_bytes(context.identity(), mutated, 0, VariationKey::empty());
    }
}

#[test]
fn invalid_face_indices_and_sizes_fail_without_panicking() {
    let context = FontContext::new().expect("font context");
    assert!(FaceSlot::from_bytes(
        context.identity(),
        LATIN.to_vec(),
        u32::MAX,
        VariationKey::empty(),
    )
    .is_err());
    assert!(rasterize_glyph_phased_in_face(LATIN, u32::MAX, 'A', 16.0, 0).is_none());
    assert!(rasterize_gid_phased_in_face(LATIN, u32::MAX, 36, 16.0, 0).is_none());

    for size in [0.0, -1.0, f32::NAN, f32::INFINITY, 1e20] {
        let _ = rasterize_glyph(LATIN, 'A', size);
    }
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell()).expect("fixture engine");
    let mut soft = SoftBackend::new_headless(64, 64, Box::new(engine), cell()).expect("soft");
    soft.clear();
    for size in [0.0, -1.0, f32::NAN, f32::INFINITY, 1e20] {
        let style = TextStyle {
            size: Some(size),
            ..TextStyle::default()
        };
        let _ = soft.draw_text(y901_ui::Pos::new(0.0, 0.0), "A", &style);
    }
}

#[cfg(feature = "shaping")]
mod shaping_robustness {
    use super::LATIN;
    use y901_render::backend_font::{FaceSlot, FontContext, VariationKey};
    use y901_render::text::{shape_text_by_cluster, shape_text_by_cluster_with_faces, ShapingFace};

    #[test]
    fn corrupt_corpus_and_tricky_utf8_never_panic_shaping() {
        let context = FontContext::new().expect("font context");
        let mut samples = vec![
            String::new(),
            "a\u{0301}\u{0302}\u{0303}".to_string(),
            "👩🏽‍💻".to_string(),
            "🇨🇳".to_string(),
            "مرحبا بالعالم".to_string(),
            "नमस्ते".to_string(),
            "e\u{0301}x".to_string(),
            "\u{200D}\u{FE0F}".to_string(),
            "\0\u{FFFD}".to_string(),
            "a".repeat(4096),
        ];
        samples.push("क्\u{0937}ि".to_string());
        samples.push("👨‍👩‍👧‍👦".to_string());
        samples.push("\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}".to_string());

        for text in &samples {
            if let Some(layout) = shape_text_by_cluster(text, 16.0, |_| Some(0), |_| Some(LATIN)) {
                assert_eq!(layout.carets.first().map(|caret| caret.byte), Some(0));
                assert_eq!(
                    layout.carets.last().map(|caret| caret.byte),
                    Some(text.len())
                );
                for caret in &layout.carets {
                    assert!(text.is_char_boundary(caret.byte));
                }
                for glyph in &layout.glyphs {
                    assert!(glyph.cluster < text.len());
                    assert!(text.is_char_boundary(glyph.cluster));
                }
            }
        }

        assert!(shape_text_by_cluster("abc", 16.0, |_| Some(0), |_| Some(&[][..])).is_none());
        assert!(shape_text_by_cluster_with_faces(
            "abc",
            16.0,
            |_| Some(0),
            |_| Some(ShapingFace::new(&[0xde, 0xad, 0xbe, 0xef], 0)),
        )
        .is_none());

        let truncated = &LATIN[..LATIN.len() / 2];
        let _ = shape_text_by_cluster("abc", 16.0, |_| Some(0), |_| Some(truncated));
        let slot =
            FaceSlot::from_bytes(context.identity(), LATIN.to_vec(), 0, VariationKey::empty());
        assert!(slot.is_ok());
        assert!(
            shape_text_by_cluster("a\u{0301}", 16.0, |_| Some(0), |_| Some(&LATIN[..0]),).is_none()
        );
    }
}
