//! Deterministic, test-only font fixtures shared with `y901-render`.

#![allow(dead_code)]

pub(crate) const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");
pub(crate) const LATIN_MONO: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/DejaVuSansMono.ttf");
pub(crate) const CJK: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansSC-test.ttf");
pub(crate) const EMOJI: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoEmoji-test.ttf");
pub(crate) const DEVANAGARI: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansDevanagari-test.ttf");
pub(crate) const JAPANESE: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansJP-test.ttf");
pub(crate) const KOREAN: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansKR-test.ttf");
pub(crate) const TRADITIONAL_CHINESE: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansTC-test.ttf");
pub(crate) const EMOJI_SEQUENCES: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoEmojiSequences-test.ttf");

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
