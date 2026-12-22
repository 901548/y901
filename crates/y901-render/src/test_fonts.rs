//! Deterministic, test-only font fixtures.

#![allow(dead_code)]

use std::path::PathBuf;

pub(crate) const LATIN: &[u8] = include_bytes!("../testdata/fonts/DejaVuSans.ttf");
pub(crate) const LATIN_MONO: &[u8] = include_bytes!("../testdata/fonts/DejaVuSansMono.ttf");
pub(crate) const CJK: &[u8] = include_bytes!("../testdata/fonts/NotoSansSC-test.ttf");
pub(crate) const EMOJI: &[u8] = include_bytes!("../testdata/fonts/NotoEmoji-test.ttf");
pub(crate) const DEVANAGARI: &[u8] =
    include_bytes!("../testdata/fonts/NotoSansDevanagari-test.ttf");
pub(crate) const JAPANESE: &[u8] = include_bytes!("../testdata/fonts/NotoSansJP-test.ttf");
pub(crate) const KOREAN: &[u8] = include_bytes!("../testdata/fonts/NotoSansKR-test.ttf");
pub(crate) const TRADITIONAL_CHINESE: &[u8] =
    include_bytes!("../testdata/fonts/NotoSansTC-test.ttf");
pub(crate) const EMOJI_SEQUENCES: &[u8] =
    include_bytes!("../testdata/fonts/NotoEmojiSequences-test.ttf");
pub(crate) const ARABIC_MEEM: &[u8] =
    include_bytes!("../testdata/fonts/DejaVuSansArabicMeem-test.ttf");
pub(crate) const ARABIC_RA: &[u8] = include_bytes!("../testdata/fonts/DejaVuSansArabicRa-test.ttf");
pub(crate) const DEVANAGARI_KA: &[u8] =
    include_bytes!("../testdata/fonts/NotoSansDevanagariKa-test.ttf");
pub(crate) const EMOJI_FAMILY_NO_ZWJ: &[u8] =
    include_bytes!("../testdata/fonts/NotoEmojiFamilyNoZwj-test.ttf");
/// Two-face TrueType collection built from `DejaVuSans.ttf` (face 0) and
/// `DejaVuSansMono.ttf` (face 1).  The collection header and table directory
/// feed the same `ttf_parser`/`rustybuzz` collection path used for OTC fonts.
pub(crate) const COLLECTION: &[u8] = include_bytes!("../testdata/fonts/DejaVu-test.ttc");
/// Two-face CFF-based OpenType Collection generated for Y901 tests.  Both
/// faces use `CFF ` outlines and deliberately different advances/outlines so
/// collection face selection can be verified through shaping and rasterization.
pub(crate) const CFF_COLLECTION: &[u8] = include_bytes!("../testdata/fonts/Y901Cff-test.otc");

pub(crate) fn latin() -> Vec<u8> {
    LATIN.to_vec()
}

pub(crate) fn latin_mono() -> Vec<u8> {
    LATIN_MONO.to_vec()
}

pub(crate) fn cjk() -> Vec<u8> {
    CJK.to_vec()
}

pub(crate) fn emoji() -> Vec<u8> {
    EMOJI.to_vec()
}

pub(crate) fn devanagari() -> Vec<u8> {
    DEVANAGARI.to_vec()
}

pub(crate) fn japanese() -> Vec<u8> {
    JAPANESE.to_vec()
}

pub(crate) fn korean() -> Vec<u8> {
    KOREAN.to_vec()
}

pub(crate) fn traditional_chinese() -> Vec<u8> {
    TRADITIONAL_CHINESE.to_vec()
}

pub(crate) fn emoji_sequences() -> Vec<u8> {
    EMOJI_SEQUENCES.to_vec()
}

pub(crate) fn arabic_meem() -> Vec<u8> {
    ARABIC_MEEM.to_vec()
}

pub(crate) fn arabic_ra() -> Vec<u8> {
    ARABIC_RA.to_vec()
}

pub(crate) fn devanagari_ka() -> Vec<u8> {
    DEVANAGARI_KA.to_vec()
}

pub(crate) fn emoji_family_no_zwj() -> Vec<u8> {
    EMOJI_FAMILY_NO_ZWJ.to_vec()
}

pub(crate) fn collection() -> Vec<u8> {
    COLLECTION.to_vec()
}

pub(crate) fn cff_collection() -> Vec<u8> {
    CFF_COLLECTION.to_vec()
}

pub(crate) fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join("fonts")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            write!(&mut out, "{byte:02x}").expect("write checksum");
        }
        out
    }

    #[test]
    fn fixture_payloads_match_sha256sums() {
        let dir = fixture_dir();
        let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).expect("read SHA256SUMS");
        let mut checked = 0usize;
        for line in sums.lines().filter(|line| !line.trim().is_empty()) {
            let (expected, name) = line
                .split_once("  ")
                .unwrap_or_else(|| panic!("bad SHA256SUMS line: {line:?}"));
            let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| {
                panic!("read fixture {name}: {e}");
            });
            assert_eq!(
                sha256_hex(&bytes),
                expected,
                "fixture checksum mismatch for {name}"
            );
            checked += 1;
        }
        assert_eq!(checked, 15, "SHA256SUMS must cover all font payloads");
    }

    #[test]
    fn fixture_fonts_parse_and_cover_their_declared_probes() {
        let latin = ttf_parser::Face::parse(LATIN, 0).expect("parse Latin fixture");
        for ch in [
            'A', '\u{0301}', '\u{0631}', '\u{0645}', '\u{05D0}', '\u{05E9}',
        ] {
            assert!(
                latin.glyph_index(ch).is_some(),
                "DejaVu Sans must cover U+{:04X}",
                ch as u32
            );
        }
        for ch in ['中', '\u{1F44D}'] {
            assert!(
                latin.glyph_index(ch).is_none(),
                "DejaVu Sans must not cover U+{:04X}",
                ch as u32
            );
        }
        for face_index in 0..2 {
            let cff = ttf_parser::Face::parse(CFF_COLLECTION, face_index)
                .unwrap_or_else(|e| panic!("parse CFF OTC face {face_index}: {e:?}"));
            assert!(
                cff.tables().cff.is_some() && cff.tables().glyf.is_none(),
                "CFF OTC face {face_index} must use CFF outlines"
            );
        }

        let cjk = ttf_parser::Face::parse(CJK, 0).expect("parse CJK fixture");
        for ch in ['中', '文', '父', '。'] {
            assert!(
                cjk.glyph_index(ch).is_some(),
                "Noto Sans SC subset must cover U+{:04X}",
                ch as u32
            );
        }

        let emoji = ttf_parser::Face::parse(EMOJI, 0).expect("parse emoji fixture");
        for ch in [
            '\u{1F600}',
            '\u{1F44D}',
            '\u{2764}',
            '\u{FE0F}',
            '\u{1F3FD}',
            '\u{1F1E8}',
            '\u{1F1F3}',
        ] {
            assert!(
                emoji.glyph_index(ch).is_some(),
                "Noto Emoji subset must cover U+{:04X}",
                ch as u32
            );
        }

        let devanagari = ttf_parser::Face::parse(DEVANAGARI, 0).expect("parse Devanagari fixture");
        for ch in ['क', 'ष', 'ा', 'ि', '्', 'ं'] {
            assert!(
                devanagari.glyph_index(ch).is_some(),
                "Noto Sans Devanagari subset must cover U+{:04X}",
                ch as u32
            );
        }

        let japanese = ttf_parser::Face::parse(JAPANESE, 0).expect("parse Japanese fixture");
        for ch in ['日', '本', '語', 'の', 'カ'] {
            assert!(
                japanese.glyph_index(ch).is_some(),
                "Noto Sans JP subset must cover U+{:04X}",
                ch as u32
            );
        }

        let korean = ttf_parser::Face::parse(KOREAN, 0).expect("parse Korean fixture");
        for ch in ['한', '국', '어', '글'] {
            assert!(
                korean.glyph_index(ch).is_some(),
                "Noto Sans KR subset must cover U+{:04X}",
                ch as u32
            );
        }

        let traditional =
            ttf_parser::Face::parse(TRADITIONAL_CHINESE, 0).expect("parse TC fixture");
        for ch in ['繁', '體', '中', '文'] {
            assert!(
                traditional.glyph_index(ch).is_some(),
                "Noto Sans TC subset must cover U+{:04X}",
                ch as u32
            );
        }

        let sequences =
            ttf_parser::Face::parse(EMOJI_SEQUENCES, 0).expect("parse emoji sequence fixture");
        for ch in [
            '\u{1F468}',
            '\u{1F469}',
            '\u{1F467}',
            '\u{1F466}',
            '\u{200D}',
            '1',
            '\u{FE0F}',
            '\u{20E3}',
        ] {
            assert!(
                sequences.glyph_index(ch).is_some(),
                "Noto Emoji sequences subset must cover U+{:04X}",
                ch as u32
            );
        }

        assert_eq!(
            ttf_parser::fonts_in_collection(COLLECTION),
            Some(2),
            "DejaVu-test.ttc must be a two-face collection"
        );
        let face_zero = ttf_parser::Face::parse(COLLECTION, 0).expect("TTC face 0");
        let face_one = ttf_parser::Face::parse(COLLECTION, 1).expect("TTC face 1");
        assert!(face_zero.glyph_index('A').is_some());
        assert!(face_one.glyph_index('A').is_some());
        assert_ne!(
            face_zero.glyph_hor_advance(face_zero.glyph_index('A').expect("A")),
            face_one.glyph_hor_advance(face_one.glyph_index('A').expect("A")),
            "face 0 (Sans) and face 1 (Mono) must be distinct outlines/metrics"
        );
        assert!(ttf_parser::Face::parse(COLLECTION, 2).is_err());

        let arabic_meem =
            ttf_parser::Face::parse(ARABIC_MEEM, 0).expect("parse Arabic meem subset");
        assert!(arabic_meem.glyph_index('\u{0645}').is_some());
        for ch in ['\u{0631}', '\u{062D}', '\u{0628}', '\u{0627}', 'A'] {
            assert!(
                arabic_meem.glyph_index(ch).is_none(),
                "Arabic meem subset must not cover U+{:04X}",
                ch as u32
            );
        }

        let arabic_ra = ttf_parser::Face::parse(ARABIC_RA, 0).expect("parse Arabic ra subset");
        assert!(arabic_ra.glyph_index('\u{0631}').is_some());
        for ch in ['\u{0645}', 'A'] {
            assert!(
                arabic_ra.glyph_index(ch).is_none(),
                "Arabic ra subset must not cover U+{:04X}",
                ch as u32
            );
        }

        let devanagari_ka =
            ttf_parser::Face::parse(DEVANAGARI_KA, 0).expect("parse Devanagari ka subset");
        assert!(devanagari_ka.glyph_index('क').is_some());
        for ch in ['ष', 'ा', 'ि', '्', 'ं', 'A'] {
            assert!(
                devanagari_ka.glyph_index(ch).is_none(),
                "Devanagari ka subset must not cover U+{:04X}",
                ch as u32
            );
        }

        let emoji_no_zwj =
            ttf_parser::Face::parse(EMOJI_FAMILY_NO_ZWJ, 0).expect("parse family no-ZWJ subset");
        for ch in ['\u{1F468}', '\u{1F469}', '\u{1F467}', '\u{1F466}'] {
            assert!(
                emoji_no_zwj.glyph_index(ch).is_some(),
                "family subset must cover U+{:04X}",
                ch as u32
            );
        }
        assert!(
            emoji_no_zwj.glyph_index('\u{200D}').is_none(),
            "family subset intentionally omits ZWJ so sequence shaping fails"
        );
    }
}
