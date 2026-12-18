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
        assert_eq!(checked, 9, "SHA256SUMS must cover all font payloads");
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
    }
}
