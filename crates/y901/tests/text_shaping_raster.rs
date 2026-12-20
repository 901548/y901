//! Cross-crate integration: text shaping, font resolution and glyph rasterization.
//!
//! The tests use the checked-in DejaVu Sans fixture and headless software
//! backend so their output stays deterministic across machines.

use y901::render::soft::SoftBackend;
use y901::render::{rasterize_glyph, MyFontEngine};
use y901::ui::{Color, Pos, RenderCtx, Size, TextStyle};

const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");

fn soft() -> SoftBackend {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    SoftBackend::new_headless(240, 64, Box::new(engine), cell).expect("soft backend")
}

#[test]
fn rasterize_glyph_is_deterministic_for_fixture_font() {
    let first = rasterize_glyph(LATIN, 'H', 20.0).expect("H outline");
    let second = rasterize_glyph(LATIN, 'H', 20.0).expect("H outline");

    assert!(first.width > 0 && first.height > 0);
    assert_eq!(
        first.coverage.len(),
        (first.width * first.height) as usize,
        "coverage must match the glyph bounds"
    );
    assert_eq!(first.width, second.width);
    assert_eq!(first.height, second.height);
    assert_eq!(first.bearing_x, second.bearing_x);
    assert_eq!(first.bearing_y, second.bearing_y);
    assert_eq!(first.advance.to_bits(), second.advance.to_bits());
    assert_eq!(first.coverage, second.coverage);
    assert!(first.ink_area() > 0.0, "H must produce ink");
    assert!(first.advance > 0.0, "H must have a positive advance");
}

#[test]
fn headless_text_rendering_is_repeatable_across_frames_and_instances() {
    let style = TextStyle {
        fg: Color::WHITE,
        ..TextStyle::default()
    };
    let origin = Pos::new(8.0, 8.0);

    let mut first = soft();
    first.clear();
    let cold_width = first.draw_text(origin, "Hello", &style);
    let cold_hash = first.frame_hash();

    first.clear();
    let warm_width = first.draw_text(origin, "Hello", &style);
    let warm_hash = first.frame_hash();

    let mut second = soft();
    second.clear();
    let other_width = second.draw_text(origin, "Hello", &style);
    let other_hash = second.frame_hash();

    assert!(cold_width > 0.0);
    assert_eq!(warm_width, cold_width);
    assert_eq!(other_width, cold_width);
    assert_eq!(warm_hash, cold_hash, "warm glyph cache must not drift");
    assert_eq!(
        other_hash, cold_hash,
        "fresh backend instance must produce identical pixels"
    );
}

#[cfg(feature = "shaping")]
mod shaping {
    use std::sync::Arc;

    use y901::render::backend_font::{
        FaceSlot, FontCatalog, FontContext, FontStretch, VariationKey,
    };
    use y901::render::font_engine::rasterize_gid_phased_in_face;
    use y901::render::text::{
        shape_text_by_cluster, shape_text_by_cluster_with_faces, ShapingFace,
    };
    use y901::ui::{FontFamily, FontStyle, FontWeight};

    use super::LATIN;

    fn resolved_fixture_font() -> (
        FontContext,
        Arc<FaceSlot>,
        FontFamily,
        y901::render::backend_font::ResolvedFont,
    ) {
        let context = FontContext::new().expect("font context");
        let slot = Arc::new(
            FaceSlot::from_bytes(context.identity(), LATIN.to_vec(), 0, VariationKey::empty())
                .expect("face slot"),
        );
        let family = FontFamily::new("DejaVu Sans");
        let mut builder = FontCatalog::builder(context.identity());
        builder
            .add_face(
                family.clone(),
                FontWeight::NORMAL,
                FontStyle::Normal,
                Arc::clone(&slot),
            )
            .expect("catalog entry");
        context
            .replace_catalog(builder.build())
            .expect("install catalog");
        let resolved = context
            .resolve_font(
                &family,
                FontWeight::NORMAL,
                FontStyle::Normal,
                FontStretch::NORMAL,
            )
            .expect("resolve fixture font");
        (context, slot, family, resolved)
    }

    #[test]
    fn font_catalog_resolver_shaping_and_rasterization_stay_identity_aligned() {
        let (context, slot, family, resolved) = resolved_fixture_font();

        assert_eq!(resolved.family(), &family);
        assert_eq!(resolved.weight(), FontWeight::NORMAL);
        assert_eq!(resolved.style(), FontStyle::Normal);
        assert_eq!(resolved.face_id(), slot.id());
        assert_eq!(resolved.face_id().context(), context.identity());
        assert_eq!(resolved.face_id().face_index(), 0);
        let resolved_data: &[u8] = resolved.data().as_ref();
        assert_eq!(resolved_data, LATIN);
        let resolved_slot = resolved.face_slot().expect("resolved from face slot");
        assert!(Arc::ptr_eq(resolved_slot, &slot));

        let layout = shape_text_by_cluster_with_faces(
            "abc",
            16.0,
            |_| Some(0),
            |_| {
                Some(ShapingFace::with_resolved_face(
                    resolved.data(),
                    resolved.face_id().face_index(),
                    resolved.face_id(),
                ))
            },
        )
        .expect("shaped layout");

        assert_eq!(layout.glyphs.len(), 3);
        assert!(layout.width > 0.0);
        assert_eq!(layout.carets.first().map(|caret| caret.byte), Some(0));
        assert_eq!(layout.carets.last().map(|caret| caret.byte), Some(3));

        for glyph in &layout.glyphs {
            assert_eq!(glyph.face, 0);
            assert_ne!(glyph.glyph, 0, "fixture glyph must not be .notdef");
            let bitmap = rasterize_gid_phased_in_face(
                resolved.data(),
                resolved.face_id().face_index(),
                glyph.glyph as u16,
                16.0,
                0,
            )
            .expect("shaped glyph rasterizes via the resolved face");
            assert!(bitmap.ink_area() > 0.0);
        }
    }

    #[test]
    fn shaping_handles_combining_and_rtl_input_on_utf8_boundaries() {
        let text = "e\u{0301}x مرحبا";
        let layout =
            shape_text_by_cluster(text, 16.0, |_| Some(0), |face| (face == 0).then_some(LATIN))
                .expect("mixed-direction shaped layout");

        assert!(layout.width > 0.0);
        assert!(!layout.glyphs.is_empty());
        assert_eq!(layout.carets.first().map(|caret| caret.byte), Some(0));
        assert_eq!(
            layout.carets.last().map(|caret| caret.byte),
            Some(text.len())
        );
        for caret in &layout.carets {
            assert!(
                text.is_char_boundary(caret.byte),
                "caret {} must stay on a UTF-8 boundary",
                caret.byte
            );
        }
        for glyph in &layout.glyphs {
            assert!(
                glyph.cluster < text.len() && text.is_char_boundary(glyph.cluster),
                "glyph cluster {} must point at a UTF-8 boundary",
                glyph.cluster
            );
        }
    }
}
