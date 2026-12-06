//! Unicode 簇完整性回归：补充组合记号、Variation Selector Supplement 与
//! Hangul conjoining Jamo。测试刻意覆盖边界表、光标吸附和前后移动三条路径。

use y901_ui::cluster::{
    cluster_boundaries, has_hangul_conjoining_sequence, is_combining_mark, next_boundary,
    prev_boundary, snap,
};

fn assert_single_cluster(text: &str) {
    assert_eq!(
        cluster_boundaries(text),
        vec![0, text.len()],
        "{text:?} 必须是一个完整簇"
    );
    for byte in 0..=text.len() {
        let snapped = snap(text, byte);
        assert!(
            snapped == 0 || snapped == text.len(),
            "{text:?} 的 snap({byte}) 落进了簇内：{snapped}"
        );
    }
    assert_eq!(
        next_boundary(text, 0),
        Some(text.len()),
        "{text:?} 的 next_boundary 必须跨过整簇"
    );
    assert_eq!(
        prev_boundary(text, text.len()),
        Some(0),
        "{text:?} 的 prev_boundary 必须跨过整簇"
    );
}

#[test]
fn variation_selector_supplement_stays_with_its_base() {
    assert!(is_combining_mark('\u{E0100}'));
    let text = "\u{845B}\u{E0100}x";
    assert_eq!(
        cluster_boundaries(text),
        vec![0, 7, 8],
        "VS Supplement 必须与葛同簇，x 另起一簇"
    );
    assert_eq!(snap(text, 1), 0, "葛的 UTF-8 中间必须吸附到簇首");
    assert_eq!(
        next_boundary(text, 0),
        Some(7),
        "next 必须跨过葛 + VS Supplement"
    );
    assert_eq!(
        prev_boundary(text, text.len()),
        Some(7),
        "prev 只能跨过 x，不能拆开葛 + VS Supplement"
    );
    assert_single_cluster("\u{845B}\u{E0100}");
}

#[test]
fn combining_diacritical_marks_supplement_stays_with_its_base() {
    assert!(is_combining_mark('\u{1DC0}'));
    let text = "a\u{1DC0}b";
    assert_eq!(
        cluster_boundaries(text),
        vec![0, 4, 5],
        "Combining Supplement 必须与 a 同簇，b 另起一簇"
    );
    assert_eq!(snap(text, 1), 0, "组合记号内部必须吸附到 a 的起点");
    assert_eq!(
        next_boundary(text, 0),
        Some(4),
        "next 必须跨过 a + Combining Supplement"
    );
    assert_eq!(
        prev_boundary(text, text.len()),
        Some(4),
        "prev 只能删除 b，不能拆开 a + Combining Supplement"
    );
    assert_single_cluster("a\u{1DC0}");
}

#[test]
fn hangul_conjoining_jamo_sequences_are_single_clusters() {
    let sequences = [
        "\u{1100}\u{1161}",         // L + V
        "\u{1100}\u{1161}\u{11A8}", // L + V + T
        "\u{AC00}\u{11A8}",         // LV + T
        "\u{AC01}\u{11A8}",         // LVT + T
    ];
    for text in sequences {
        assert!(
            has_hangul_conjoining_sequence(text),
            "{text:?} 应触发 Hangul conjoining shaping"
        );
        assert_single_cluster(text);
    }
}

#[test]
fn ordinary_hangul_and_independent_jamo_do_not_merge() {
    for text in [
        "\u{AC00}\u{AC01}", // 两个普通预组合音节
        "\u{1100}\u{11A8}", // L + T，不是合法 Hangul 邻接
        "\u{1161}\u{1100}", // V + L，不是合法 Hangul 邻接
        "\u{11A8}\u{1100}", // T + L，不是合法 Hangul 邻接
    ] {
        assert!(
            !has_hangul_conjoining_sequence(text),
            "{text:?} 不应被误判为 conjoining 序列"
        );
        assert_eq!(
            cluster_boundaries(text),
            vec![0, 3, 6],
            "{text:?} 不能把两个独立字符误并"
        );
    }

    let text = "\u{AC00}\u{AC01}";
    assert_eq!(next_boundary(text, 0), Some(3));
    assert_eq!(prev_boundary(text, text.len()), Some(3));
}
