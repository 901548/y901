//! Deterministic, test-only font fixtures shared with `y901-render`.

#![allow(dead_code)]

pub(crate) const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");
pub(crate) const LATIN_MONO: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/DejaVuSansMono.ttf");
pub(crate) const CJK: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansSC-test.ttf");
pub(crate) const EMOJI: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoEmoji-test.ttf");
pub(crate) const TTC: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVu-test.ttc");
pub(crate) const VARIABLE: &[u8] =
    include_bytes!("../../y901-render/testdata/fonts/NotoSansVar-test.ttf");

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

pub(crate) fn ttc() -> Vec<u8> {
    TTC.to_vec()
}

pub(crate) fn variable() -> Vec<u8> {
    VARIABLE.to_vec()
}
