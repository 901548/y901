//! P1-2：整簇选面与 face segmentation 回归。
//!
//! 纯逻辑用例用可控 cluster selector 验证「一个 cluster 只回调一次、只产生一个
//! face」；真实字体用例用 `MyFontEngine + platform_fallback_paths()` 验证选面器
//! 会选择第一个同时覆盖基字与可见记号的 face，而不是只看基字。

use std::cell::{Cell, RefCell};

use y901_render::font_engine::glyph_id_of;
use y901_render::text::layout::face_segments_by_cluster;
use y901_render::text::{cluster_boundaries, FaceSegment};
use y901_render::{default_test_font_path, load_font, platform_fallback_paths, MyFontEngine};
use y901_ui::Size;

fn texts<'a>(segments: &[FaceSegment], text: &'a str) -> Vec<&'a str> {
    segments
        .iter()
        .map(|segment| &text[segment.range.clone()])
        .collect()
}

fn engine() -> MyFontEngine {
    let (cw, ch) = y901_render::cell_metrics_for(16.0);
    MyFontEngine::new(
        load_font(&default_test_font_path()).expect("主测试字体"),
        16.0,
        Size::new(cw, ch),
    )
    .expect("MyFontEngine")
}

fn primary_data() -> Vec<u8> {
    load_font(&default_test_font_path()).expect("主测试字体")
}

/// 扫描真实字体链，找一组「主面覆盖基字、缺组合记号，回退面同时覆盖两者」的用例。
///
/// 不写死某一个码点：Windows/Linux 的主字体覆盖范围不同，固定候选很容易在另一平台
/// 失效。这里只枚举常见组合记号区间，最终以 `fontcmap` 与 grapheme cluster 判定为准。
fn find_primary_missing_mark_fallback(primary: &MyFontEngine) -> Option<(String, Vec<u8>)> {
    const BASE: char = 'A';
    const MARK_RANGES: &[std::ops::RangeInclusive<char>] = &[
        '\u{0300}'..='\u{036F}',
        '\u{1AB0}'..='\u{1AFF}',
        '\u{20D0}'..='\u{20F0}',
        '\u{FE20}'..='\u{FE2F}',
    ];

    if primary.face_for(BASE) != Some(0) {
        return None;
    }
    let primary_bytes = primary_data();
    let missing_marks: Vec<char> = MARK_RANGES
        .iter()
        .flat_map(|range| range.clone())
        .filter(|mark| glyph_id_of(&primary_bytes, *mark).is_none())
        .collect();
    if missing_marks.is_empty() {
        return None;
    }

    for path in platform_fallback_paths() {
        let Ok(data) = load_font(&path) else {
            continue;
        };
        if data == primary_bytes || glyph_id_of(&data, BASE).is_none() {
            continue;
        }
        for mark in &missing_marks {
            if glyph_id_of(&data, *mark).is_none() {
                continue;
            }
            let text = format!("{BASE}{mark}");
            if cluster_boundaries(&text).len() == 2 {
                return Some((text, data));
            }
        }
    }
    None
}

/// 找一个真实回退面：可选要求主面覆盖基字、且主面缺某个必需字符。
fn find_fallback_case(
    primary: &MyFontEngine,
    candidates: &[(&str, &[char])],
    require_primary_base: bool,
) -> Option<(String, Vec<u8>)> {
    let primary_bytes = primary_data();
    for path in platform_fallback_paths() {
        let Ok(data) = load_font(&path) else {
            continue;
        };
        if data == primary_bytes {
            continue;
        }
        for (text, required) in candidates {
            if required.is_empty() || !required.iter().all(|ch| glyph_id_of(&data, *ch).is_some()) {
                continue;
            }
            let base = required[0];
            if require_primary_base {
                if primary.face_for(base) != Some(0) {
                    continue;
                }
                if required.iter().all(|ch| primary.face_for(*ch) == Some(0)) {
                    continue;
                }
            } else if required.iter().all(|ch| primary.face_for(*ch) == Some(0)) {
                continue;
            }
            return Some(((*text).to_owned(), data));
        }
    }
    None
}

#[test]
fn combining_mark_uses_cluster_selector_face() {
    let text = "e\u{0301}";
    let calls = RefCell::new(Vec::new());
    let segments = face_segments_by_cluster(text, |cluster| {
        calls.borrow_mut().push(cluster.to_owned());
        Some(1)
    });
    assert_eq!(
        calls.into_inner(),
        vec![text.to_owned()],
        "selector 必须收到完整 cluster"
    );
    assert_eq!(
        segments.len(),
        1,
        "组合记号不得把簇切成两个 face：{segments:?}"
    );
    assert_eq!(segments[0].face, 1, "整簇应使用 selector 返回的回退面");
    assert_eq!(&text[segments[0].range.clone()], text);
}

#[test]
fn variation_selector_and_emoji_zwj_are_single_cluster_callbacks() {
    for text in ["\u{2764}\u{FE0F}", "👨‍👩🏽"] {
        let calls = Cell::new(0);
        let segments = face_segments_by_cluster(text, |_| {
            calls.set(calls.get() + 1);
            Some(0)
        });
        assert_eq!(calls.get(), 1, "{text:?} 必须只回调一次");
        assert_eq!(
            segments.len(),
            1,
            "{text:?} 不得被拆成多个 face：{segments:?}"
        );
    }
}

#[test]
fn face_change_splits_only_at_a_cluster_boundary() {
    let text = "e\u{0301}x";
    let segments = face_segments_by_cluster(text, |cluster| match cluster {
        "e\u{0301}" => Some(0),
        "x" => Some(1),
        _ => None,
    });
    assert_eq!(segments.len(), 2, "{segments:?}");
    assert_eq!(texts(&segments, text), vec!["e\u{0301}", "x"]);
    assert_eq!(segments[0].face, 0);
    assert_eq!(segments[1].face, 1);
}

#[test]
fn myfontengine_prefers_fallback_covering_base_and_mark() {
    let primary = engine();
    let Some((text, fallback)) = find_primary_missing_mark_fallback(&primary) else {
        panic!("本机没有可构造“基字在主面、记号在回退面”的真实字体对");
    };

    let mut with_fallback = engine();
    assert!(with_fallback.push_fallback(fallback), "回退面应可注册");
    let mut chars = text.chars();
    let base = chars.next().expect("基字");
    let mark = chars.next().expect("组合记号");
    assert_eq!(with_fallback.face_for(base), Some(0), "基字仍应由主面覆盖");
    assert_eq!(
        with_fallback.face_for(mark),
        Some(1),
        "组合记号由回退面补上；若这里仍是 0，说明主面并未缺该记号"
    );
    assert_eq!(
        with_fallback.face_for_cluster(&text),
        Some(1),
        "{text:?} 应整簇使用覆盖基字与记号的回退面"
    );
    assert_eq!(
        cluster_boundaries(&text).len(),
        2,
        "测试文本必须是一个 grapheme cluster"
    );
    let segments =
        face_segments_by_cluster(&text, |cluster| with_fallback.face_for_cluster(cluster));
    assert_eq!(
        segments.len(),
        1,
        "整簇不得在基字与记号之间拆面：{segments:?}"
    );
    assert_eq!(segments[0].face, 1);
}

#[test]
fn myfontengine_cluster_face_ignores_vs_and_zwj_coverage() {
    let engine = engine();
    assert_eq!(engine.face_for('A'), Some(0));
    for text in ["A\u{FE0F}", "A\u{200D}"] {
        assert_eq!(cluster_boundaries(text).len(), 2, "{text:?} 应是一簇");
        assert_eq!(
            engine.face_for_cluster(text),
            Some(0),
            "VS/ZWJ 不应把整簇推到回退面：{text:?}"
        );
    }
}

#[test]
fn myfontengine_keeps_emoji_zwj_and_modifier_on_one_face() {
    let primary = engine();
    let candidates: &[(&str, &[char])] = &[
        ("👍🏽", &['👍', '🏽']),
        ("👨‍👩", &['👨', '👩']),
        ("👩🏽‍💻", &['👩', '🏽', '💻']),
    ];
    let Some((text, fallback)) = find_fallback_case(&primary, candidates, false) else {
        panic!("本机没有覆盖 emoji ZWJ/修饰符的真实回退面");
    };

    let mut with_fallback = engine();
    assert!(with_fallback.push_fallback(fallback), "回退面应可注册");
    assert_eq!(
        with_fallback.face_for_cluster(&text),
        Some(1),
        "{text:?} 必须整簇使用同一个回退面"
    );
    assert_eq!(
        cluster_boundaries(&text).len(),
        2,
        "测试文本必须是一个 grapheme cluster"
    );
}
