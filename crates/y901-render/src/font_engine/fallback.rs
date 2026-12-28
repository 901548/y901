//! Fallback itemization and context-safe face selection helpers (P2.6).
//!
//! The resolver works on extended grapheme clusters, never on individual
//! scalars.  Bidi visual runs are supplied by the shaping layer; within each
//! run, adjacent grapheme clusters are grouped by script and, for complex
//! scripts, by a conservative shaping context:
//!
//! * Arabic joining runs stay on one face so joining forms are not sliced
//!   across fallback faces.
//! * Indic runs keep a conservative same-script boundary; a face switch is
//!   only allowed outside the run.
//! * Emoji clusters are independent fallback units, but every scalar inside
//!   one extended grapheme cluster uses the same face.
//!
//! Font language requests are carried separately in the selection request and
//! shaping/cache identity; fallback itemization itself stays script/context
//! based and does not invent locale-specific segmentation.

use std::ops::Range;

use unicode_script::{Script, UnicodeScript};

use crate::font::ClusterResolution;
#[cfg(feature = "shaping")]
pub(super) use crate::text::script::is_rtl_script;
pub(super) use crate::text::script::{dominant_script, is_indic_script, is_joining_script};

/// Context grouping used by the fallback resolver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FallbackContext {
    /// One face per extended grapheme cluster (Latin, CJK, emoji, ...).
    PerGrapheme,
    /// Maximal joining-script context (Arabic, Syriac, Mongolian, ...).
    Joining,
    /// Maximal same-script Indic context (conservative boundary).
    Indic(Script),
}

/// One extended grapheme cluster with the metadata needed for fallback.
#[derive(Clone, Debug)]
pub(super) struct FallbackCluster {
    /// Global UTF-8 byte range in the text supplied to the resolver.
    pub range: Range<usize>,
    /// Scalars that require a cmap glyph (format controls are excluded).
    pub required: Vec<char>,
    /// Dominant specific script, if the cluster contains one.
    pub script: Option<Script>,
    /// Context grouping for this cluster.
    pub context: FallbackContext,
    /// Index of the Bidi visual run containing the cluster start.
    pub visual_run: usize,
}

/// A contiguous group that must be assigned to at most one fallback face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FallbackSegment {
    /// Global UTF-8 byte range covered by this segment.
    pub range: Range<usize>,
    /// Segmenting context.
    pub context: FallbackContext,
    /// Indices into the full cluster list.
    pub cluster_indices: Vec<usize>,
}

/// Full cluster analysis plus its context segments.
#[derive(Clone, Debug)]
pub(super) struct FallbackAnalysis {
    /// All extended grapheme clusters in logical order.
    pub clusters: Vec<FallbackCluster>,
    /// Context segments referencing `clusters` by index.
    pub segments: Vec<FallbackSegment>,
}

/// Full-coverage outcome for one cluster across an ordered face chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FullFaceChoice {
    /// A face covers every required scalar and passes sequence shaping.
    Covered {
        /// Fallback slot index in the engine face chain.
        slot: usize,
    },
    /// A face covers every required scalar through cmap, but shaping the
    /// complete sequence did not produce a clean glyph run.
    SequenceUnsupported {
        /// First fully cmap-covered face in deterministic chain order.
        slot: usize,
    },
}

fn is_emoji_codepoint(ch: char) -> bool {
    let cp = ch as u32;
    (0x1F000..=0x1FAFF).contains(&cp)
        || (0x2600..=0x27BF).contains(&cp)
        || (0x2300..=0x23FF).contains(&cp)
        || cp == 0x20E3
}

fn is_emoji_cluster(cluster: &str) -> bool {
    cluster.chars().any(is_emoji_codepoint)
}

/// Whether the cluster exercises emoji sequence shaping rather than
/// independent per-scalar glyph lookup (ZWJ, keycap, flags, skin tone).
pub(super) fn is_emoji_sequence_cluster(cluster: &str) -> bool {
    let mut emoji_scalars = 0usize;
    let mut regional_indicators = 0usize;
    let mut has_zwj = false;
    let mut has_emoji_modifier = false;
    let mut has_keycap = false;
    let mut has_emoji_variation_selector = false;
    for ch in cluster.chars() {
        let cp = ch as u32;
        if cp == 0x200D {
            has_zwj = true;
        }
        if cp == 0x20E3 {
            has_keycap = true;
        }
        if (0x1F3FB..=0x1F3FF).contains(&cp) {
            has_emoji_modifier = true;
        }
        if matches!(cp, 0xFE0E | 0xFE0F) {
            has_emoji_variation_selector = true;
        }
        if (0x1F1E6..=0x1F1FF).contains(&cp) {
            regional_indicators += 1;
            emoji_scalars += 1;
        } else if is_emoji_codepoint(ch) {
            emoji_scalars += 1;
        }
    }
    has_keycap
        || regional_indicators >= 2
        || (emoji_scalars > 0 && (has_zwj || has_emoji_modifier || has_emoji_variation_selector))
}

fn is_attachable_neutral(cluster: &str) -> bool {
    cluster.chars().all(|ch| {
        let script = ch.script();
        matches!(script, Script::Common | Script::Inherited | Script::Unknown)
            && !ch.is_whitespace()
            && (crate::font_engine::MyFontEngine::coverage_requires_glyph(ch)
                || matches!(
                    ch as u32,
                    0x200B..=0x200F
                        | 0x202A..=0x202E
                        | 0x2060..=0x206F
                        | 0xFE00..=0xFE0F
                        | 0xE0000..=0xE0FFF
                ))
    })
}

fn context_for_cluster(cluster: &str, script: Option<Script>) -> FallbackContext {
    if is_emoji_cluster(cluster) {
        return FallbackContext::PerGrapheme;
    }
    match script {
        Some(script) if is_joining_script(script) => FallbackContext::Joining,
        Some(script) if is_indic_script(script) => FallbackContext::Indic(script),
        _ => FallbackContext::PerGrapheme,
    }
}

fn visual_run_index(runs: &[Range<usize>], start: usize) -> usize {
    runs.iter()
        .position(|run| run.start <= start && start < run.end)
        .unwrap_or(0)
}

/// Split `text` into extended grapheme clusters and group complex contexts.
///
/// `visual_runs` must be non-overlapping logical ranges covering `text` (the
/// output of the shaping layer's Bidi resolution).  The returned segments
/// preserve logical order; all clusters appear exactly once.
pub(super) fn analyze_text(text: &str, visual_runs: &[Range<usize>]) -> FallbackAnalysis {
    let boundaries = crate::text::cluster_boundaries(text);
    if boundaries.len() < 2 {
        return FallbackAnalysis {
            clusters: Vec::new(),
            segments: Vec::new(),
        };
    }
    let mut clusters = Vec::with_capacity(boundaries.len() - 1);
    for pair in boundaries.windows(2) {
        let range = pair[0]..pair[1];
        let cluster = &text[range.clone()];
        let required: Vec<char> = cluster
            .chars()
            .filter(|ch| crate::font_engine::MyFontEngine::coverage_requires_glyph(*ch))
            .collect();
        let script = dominant_script(cluster);
        let context = context_for_cluster(cluster, script);
        let visual_run = visual_run_index(visual_runs, range.start);
        clusters.push(FallbackCluster {
            range,
            required,
            script,
            context,
            visual_run,
        });
    }

    // A stand-alone inherited mark/format cluster has no strong script of its
    // own.  Attach it to the preceding complex context only when it is not a
    // whitespace/punctuation separator.
    for index in 1..clusters.len() {
        if clusters[index].context == FallbackContext::PerGrapheme
            && clusters[index].script.is_none()
            && clusters[index - 1].context != FallbackContext::PerGrapheme
            && clusters[index - 1].range.end == clusters[index].range.start
            && clusters[index - 1].visual_run == clusters[index].visual_run
            && is_attachable_neutral(&text[clusters[index].range.clone()])
        {
            clusters[index].context = clusters[index - 1].context;
        }
    }

    let mut segments: Vec<FallbackSegment> = Vec::new();
    for (index, cluster) in clusters.iter().enumerate() {
        let can_join = match segments.last() {
            Some(previous) => {
                previous.context == cluster.context
                    && previous.context != FallbackContext::PerGrapheme
                    && previous.range.end == cluster.range.start
                    && clusters[*previous.cluster_indices.last().expect("non-empty segment")]
                        .visual_run
                        == cluster.visual_run
            }
            None => false,
        };
        if can_join {
            let previous = segments.last_mut().expect("checked above");
            previous.range.end = cluster.range.end;
            previous.cluster_indices.push(index);
        } else {
            segments.push(FallbackSegment {
                range: cluster.range.clone(),
                context: cluster.context,
                cluster_indices: vec![index],
            });
        }
    }
    FallbackAnalysis { clusters, segments }
}

/// Choose a full-cmap face using deterministic chain order.
///
/// `covers` answers whether a face has a non-zero direct cmap mapping for a
/// scalar; `sequence_supported` answers whether shaping the complete cluster
/// in that face produces clean output.  A face that only passes the cmap
/// check is reported as [`FullFaceChoice::SequenceUnsupported`] when no later
/// face handles the sequence.
pub(super) fn choose_full_face(
    face_count: usize,
    required: &[char],
    covers: impl Fn(usize, char) -> bool,
    mut sequence_supported: impl FnMut(usize) -> bool,
) -> Option<FullFaceChoice> {
    let mut first_unsupported = None;
    for slot in 0..face_count {
        if required.iter().all(|ch| covers(slot, *ch)) {
            if sequence_supported(slot) {
                return Some(FullFaceChoice::Covered { slot });
            }
            if first_unsupported.is_none() {
                first_unsupported = Some(slot);
            }
        }
    }
    first_unsupported.map(|slot| FullFaceChoice::SequenceUnsupported { slot })
}

/// Convert a primary/missing resolution helper into a `ClusterResolution`.
///
/// This keeps the forced-face and ordinary resolution paths consistent.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_resolution(
    coverage: crate::font::ClusterCoverage,
    primary_face: crate::backend_font::ResolvedFaceId,
    candidate_faces: Vec<crate::backend_font::ResolvedFaceId>,
    render_slot: usize,
    render_face: crate::backend_font::ResolvedFaceId,
    missing_anywhere: Vec<char>,
) -> Option<ClusterResolution> {
    let slot = u16::try_from(render_slot).ok()?;
    Some(ClusterResolution::new(
        coverage,
        primary_face,
        candidate_faces,
        slot,
        render_face,
        missing_anywhere,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend_font::{FontContextIdentity, FontResourceId, ResolvedFaceId, VariationKey};

    fn face(value: u64) -> ResolvedFaceId {
        ResolvedFaceId::new(
            FontContextIdentity::from_nonzero(1).expect("context"),
            FontResourceId::from_nonzero(value).expect("resource"),
            0,
            VariationKey::empty(),
        )
    }

    #[test]
    fn segmentation_keeps_graphemes_atomic_and_groups_arabic_joining_context() {
        let text = "ab\u{0645}\u{0631}\u{0645} \u{0645}";
        let full = 0..text.len();
        let analysis = analyze_text(text, std::slice::from_ref(&full));
        let segments = &analysis.segments;
        assert!(
            segments
                .iter()
                .all(|segment| segment.context != FallbackContext::Joining
                    || !segment.cluster_indices.is_empty()),
            "Arabic clusters must never be split inside a grapheme"
        );
        let arabic: Vec<_> = segments
            .iter()
            .filter(|segment| segment.context == FallbackContext::Joining)
            .collect();
        assert_eq!(arabic.len(), 2, "space must break joining context");
        assert_eq!(arabic[0].cluster_indices.len(), 3);
        assert_eq!(arabic[1].cluster_indices.len(), 1);
        let boundaries = crate::text::cluster_boundaries(text);
        for pair in boundaries.windows(2) {
            let range = pair[0]..pair[1];
            assert_eq!(
                segments
                    .iter()
                    .filter(|segment| segment.range.start <= range.start
                        && range.end <= segment.range.end)
                    .count(),
                1,
                "each grapheme cluster belongs to exactly one segment"
            );
        }
    }

    #[test]
    fn segmentation_groups_same_script_indic_and_splits_at_other_script() {
        let text = "\u{0915}\u{0937} a \u{0915}";
        let full = 0..text.len();
        let analysis = analyze_text(text, std::slice::from_ref(&full));
        let segments = &analysis.segments;
        let devanagari: Vec<_> = segments
            .iter()
            .filter(|segment| {
                matches!(
                    segment.context,
                    FallbackContext::Indic(script) if script == Script::Devanagari
                )
            })
            .collect();
        assert_eq!(devanagari.len(), 2);
        assert_eq!(devanagari[0].cluster_indices.len(), 2);
        assert_eq!(devanagari[1].cluster_indices.len(), 1);
    }

    #[test]
    fn segmentation_treats_emoji_sequence_as_one_per_grapheme_unit() {
        let text = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{1F44D}";
        let full = 0..text.len();
        let analysis = analyze_text(text, std::slice::from_ref(&full));
        let segments = &analysis.segments;
        let boundaries = crate::text::cluster_boundaries(text);
        assert_eq!(
            segments.len(),
            boundaries.len() - 1,
            "emoji clusters are independent fallback units"
        );
        for (segment, pair) in segments.iter().zip(boundaries.windows(2)) {
            assert_eq!(segment.range, pair[0]..pair[1]);
            assert_eq!(segment.context, FallbackContext::PerGrapheme);
            assert_eq!(segment.cluster_indices.len(), 1);
        }
    }

    #[test]
    fn fallback_context_direction_and_shaping_gate_agree() {
        let cases: &[(Script, &str, FallbackContext)] = &[
            (Script::Arabic, "\u{0628}", FallbackContext::Joining),
            (Script::Syriac, "\u{0710}", FallbackContext::Joining),
            (Script::Nko, "\u{07CA}", FallbackContext::Joining),
            (Script::Adlam, "\u{1E900}", FallbackContext::Joining),
            (
                Script::Hanifi_Rohingya,
                "\u{10D00}",
                FallbackContext::Joining,
            ),
            (Script::Mandaic, "\u{0840}", FallbackContext::Joining),
            (Script::Manichaean, "\u{10AC0}", FallbackContext::Joining),
            (Script::Chorasmian, "\u{10FB0}", FallbackContext::Joining),
            (Script::Old_Uyghur, "\u{10F70}", FallbackContext::Joining),
            (
                Script::Psalter_Pahlavi,
                "\u{10B80}",
                FallbackContext::Joining,
            ),
            (Script::Sogdian, "\u{10F30}", FallbackContext::Joining),
            (Script::Mongolian, "\u{1820}", FallbackContext::Joining),
            (Script::Phags_Pa, "\u{A840}", FallbackContext::Joining),
            // RTL but not joining: direction/shaping stay true, fallback must not
            // pretend they need a joining-preserving face segment.
            (Script::Thaana, "\u{0780}", FallbackContext::PerGrapheme),
            (Script::Hebrew, "\u{05D0}", FallbackContext::PerGrapheme),
            (Script::Cypriot, "\u{10800}", FallbackContext::PerGrapheme),
            (
                Script::Meroitic_Cursive,
                "\u{109A0}",
                FallbackContext::PerGrapheme,
            ),
            (
                Script::Meroitic_Hieroglyphs,
                "\u{10980}",
                FallbackContext::PerGrapheme,
            ),
            (
                Script::Old_Turkic,
                "\u{10C00}",
                FallbackContext::PerGrapheme,
            ),
            (Script::Sidetic, "\u{10940}", FallbackContext::PerGrapheme),
            // Brahmic/Indic contexts, including the RTL Kharoshthi script.
            (
                Script::Devanagari,
                "\u{0915}",
                FallbackContext::Indic(Script::Devanagari),
            ),
            (
                Script::Thai,
                "\u{0E01}",
                FallbackContext::Indic(Script::Thai),
            ),
            (
                Script::Kharoshthi,
                "\u{10A00}",
                FallbackContext::Indic(Script::Kharoshthi),
            ),
            (
                Script::Tagalog,
                "\u{1700}",
                FallbackContext::Indic(Script::Tagalog),
            ),
            (
                Script::Tagbanwa,
                "\u{1760}",
                FallbackContext::Indic(Script::Tagbanwa),
            ),
            (
                Script::Zanabazar_Square,
                "\u{11A00}",
                FallbackContext::Indic(Script::Zanabazar_Square),
            ),
            // Simple LTR scripts must stay outside both shaped and joining paths.
            (Script::Latin, "a", FallbackContext::PerGrapheme),
            (Script::Tifinagh, "\u{2D30}", FallbackContext::PerGrapheme),
        ];

        for &(script, text, expected_context) in cases {
            let full = 0..text.len();
            let analysis = analyze_text(text, std::slice::from_ref(&full));
            assert_eq!(analysis.clusters.len(), 1, "{script:?}");
            let cluster = &analysis.clusters[0];
            assert_eq!(cluster.script, Some(script), "{script:?}");
            assert_eq!(cluster.context, expected_context, "{script:?}");

            let properties = crate::text::script::script_properties(script);
            assert_eq!(is_joining_script(script), properties.joining, "{script:?}");
            assert_eq!(
                is_indic_script(script),
                properties.indic_context,
                "{script:?}"
            );
            assert_eq!(
                crate::text::needs_shaping(text),
                properties.rtl || properties.complex_layout,
                "{script:?}"
            );
            #[cfg(feature = "shaping")]
            assert_eq!(is_rtl_script(script), properties.rtl, "{script:?}");
        }
    }

    #[test]
    fn full_face_choice_prefers_first_sequence_supported_face() {
        let required = ['\u{0645}', '\u{0631}'];
        let covered = |slot: usize, ch: char| match slot {
            0 => ch == '\u{0645}',
            1 => true,
            _ => false,
        };
        let supported = |slot: usize| slot == 1;
        assert_eq!(
            choose_full_face(2, &required, covered, supported),
            Some(FullFaceChoice::Covered { slot: 1 })
        );

        let none_supported = choose_full_face(2, &required, covered, |_| false);
        assert_eq!(
            none_supported,
            Some(FullFaceChoice::SequenceUnsupported { slot: 1 })
        );
    }

    #[test]
    fn resolution_slot_conversion_is_checked() {
        let primary = face(1);
        let resolution = build_resolution(
            crate::font::ClusterCoverage::FullyCovered {
                face: primary.clone(),
            },
            primary,
            Vec::new(),
            0,
            face(1),
            Vec::new(),
        )
        .expect("slot fits");
        assert_eq!(resolution.render_slot(), 0);
    }
}
