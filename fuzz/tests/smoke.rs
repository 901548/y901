//! Deterministic stand-in for `cargo fuzz` on hosts without libFuzzer.
//!
//! The corpus is fixed so failures reproduce exactly; each entry is replayed
//! through the same entry points the nightly fuzz targets call.

use y901_fuzz::{
    event_sequences, fixtures_supported, font_parse, layout_constraints, reconcile_widget,
    shaping_cluster, utf8_text,
};

const CORPUS: &[&[u8]] = &[
    b"",
    b"\0",
    b"a",
    b"ab",
    "e\u{0301}x".as_bytes(),
    "e\u{0301}\u{0327}\u{0301}".as_bytes(),
    "👩🏽\u{200D}💻".as_bytes(),
    "🇨🇳🇯🇵🇺🇸".as_bytes(),
    "👨\u{200D}👩\u{200D}👧\u{200D}👦".as_bytes(),
    "مرحبا بالعالم".as_bytes(),
    "नमस्ते क्षि".as_bytes(),
    "中文日本語한국어".as_bytes(),
    b"a\r\nb\nc\r",
    b"\xff\xfe\xfd",
    b"\x00\x01\x02\x03\xff\x80",
    b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
];

fn lcg_corpus() -> Vec<Vec<u8>> {
    let mut state = 0x1234_5678_9ABC_DEF0u64;
    let mut out = Vec::new();
    for len in [0usize, 1, 2, 3, 7, 16, 33, 64, 127, 256, 512, 1024] {
        let mut buffer = Vec::with_capacity(len);
        for _ in 0..len {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buffer.push((state >> 33) as u8);
        }
        out.push(buffer);
    }
    out
}

/// Code-point-level corpus: builds valid UTF-8 from the code points that stress
/// grapheme segmentation, bidi runs and shaping (marks, ZWJ, regional
/// indicators, Indic viramas, Hangul jamo, CJK, controls).
fn structured_corpus() -> Vec<Vec<u8>> {
    const POOL: &[char] = &[
        'a',
        'Z',
        '0',
        ' ',
        '\n',
        '\t',
        '\u{0301}',
        '\u{0327}',
        '\u{200D}',
        '\u{200C}',
        '\u{FE0F}',
        '\u{1F600}',
        '\u{1F3FD}',
        '\u{1F1E8}',
        '\u{1F1F3}',
        '\u{0915}',
        '\u{093F}',
        '\u{094D}',
        '\u{05D0}',
        '\u{0627}',
        '\u{0644}',
        '\u{4E2D}',
        '\u{AC00}',
        '\u{1100}',
        '\u{1161}',
        '\u{0}',
        '\u{FFFD}',
    ];
    let mut state = 0xDEAD_BEEF_CAFE_BABEu64;
    let mut out = Vec::new();
    for _ in 0..48 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let len = (state as usize) % 40;
        let mut text = String::new();
        for _ in 0..len {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            text.push(POOL[(state >> 33) as usize % POOL.len()]);
        }
        out.push(text.into_bytes());
    }
    out
}

#[test]
fn harnesses_survive_the_deterministic_corpus() {
    let mut inputs: Vec<Vec<u8>> = CORPUS.iter().map(|entry| entry.to_vec()).collect();
    inputs.extend(lcg_corpus());
    inputs.extend(structured_corpus());
    for data in &inputs {
        utf8_text(data);
        shaping_cluster(data);
        font_parse(data);
        layout_constraints(data);
        event_sequences(data);
        reconcile_widget(data);
    }
}

#[test]
fn tricky_text_sequences_are_covered() {
    for text in [
        "e\u{0301}x",
        "👩🏽\u{200D}💻",
        "مرحبا",
        "नमस्ते",
        "🇨🇳🇯🇵",
        "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
        "a\u{200D}\u{FE0F}\u{FFFD}",
        "\u{0}\u{1}\u{7F}\u{80}\u{10FFFF}",
    ] {
        utf8_text(text.as_bytes());
        shaping_cluster(text.as_bytes());
    }
}

#[test]
fn bundled_fixtures_parse() {
    assert!(
        fixtures_supported(),
        "bundled font fixtures must remain valid for shaping/font fuzz targets"
    );
}
