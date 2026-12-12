//! **字形集群边界**（grapheme-ish clusters）与光标吸附。
//!
//! ## 为什么 UI 层需要它
//!
//! 文本编辑器的光标**不能落在集群中间**：`कि`（辅音 + 元音符号）、`e` + 组合重音、
//! `👩‍👩‍👧` 这类序列如果在中间插光标，后续编辑会把它们拆成两个孤立字符 —— 视觉上
//! 就是"删一个符号却删掉了半个字"。
//!
//! 边界判定使用 `unicode-segmentation` 的 UAX #29 扩展字素簇实现；本模块只保留
//! 编辑层需要的无分配吸附/前后移动 API，以及 shaping 判定所需的组合记号快速表。
//! 这样 `TextBuffer`、shaped 光标表与比例排版引擎共用同一套边界语义。

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// 判断是否为**组合记号**（组合附加符号、元音符号、零宽连接符）。
///
/// 为什么不用 `char::is_combining_mark`：标准库没有稳定 API；这里按 Unicode 的
/// Mn/Me/Mc 主要区块判断。漏判的后果只是"集群切细一点"，不会画错或删错。
pub fn is_combining_mark(ch: char) -> bool {
    let c = ch as u32;
    matches!(c,
        0x0300..=0x036F   // Combining Diacritical Marks
        | 0x0483..=0x0489 // Cyrillic combining
        | 0x0591..=0x05BD // Hebrew points
        | 0x0610..=0x061A // Arabic marks
        | 0x064B..=0x065F // Arabic vowel marks
        | 0x0670
        | 0x06D6..=0x06DC
        | 0x06DF..=0x06E4
        | 0x06E7..=0x06E8
        | 0x06EA..=0x06ED
        | 0x0900..=0x0903 // Devanagari signs
        | 0x093A..=0x094F // Devanagari vowel signs (incl. virama)
        | 0x0951..=0x0957
        | 0x0962..=0x0963
        | 0x0E31 | 0x0E34..=0x0E3A // Thai
        | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF // Combining Diacritical Marks Extended
        | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
        | 0x20D0..=0x20F0 // Combining Diacritical Marks for Symbols
        | 0xFE00..=0xFE0F // Variation Selectors
        | 0xE0100..=0xE01EF // Variation Selectors Supplement
        | 0xFE20..=0xFE2F // Combining Half Marks
    ) || ch == '\u{200D}' // ZWJ
        || ch == '\u{200C}' // ZWNJ
}

#[inline]
fn is_hangul_l(ch: char) -> bool {
    matches!(ch as u32, 0x1100..=0x115F | 0xA960..=0xA97C)
}

#[inline]
fn is_hangul_v(ch: char) -> bool {
    matches!(ch as u32, 0x1160..=0x11A7 | 0xD7B0..=0xD7C6)
}

#[inline]
fn is_hangul_t(ch: char) -> bool {
    matches!(ch as u32, 0x11A8..=0x11FF | 0xD7CB..=0xD7FB)
}

#[inline]
fn is_hangul_lv(ch: char) -> bool {
    let c = ch as u32;
    (0xAC00..=0xD7A3).contains(&c) && (c - 0xAC00).is_multiple_of(28)
}

#[inline]
fn is_hangul_lvt(ch: char) -> bool {
    let c = ch as u32;
    (0xAC00..=0xD7A3).contains(&c) && !(c - 0xAC00).is_multiple_of(28)
}

/// UAX #29 GB6/GB7/GB8 的 Hangul 邻接规则。
///
/// 只把合法的 L/V/T 组合（以及预组合 LV/LVT 与后续 V/T）合在一起：
/// 普通预组合音节彼此成界，独立 Jamo 也不会因为同属 Hangul 就被误并。
fn hangul_joins(previous: char, current: char) -> bool {
    if is_hangul_l(previous) {
        return is_hangul_l(current)
            || is_hangul_v(current)
            || is_hangul_lv(current)
            || is_hangul_lvt(current);
    }
    if is_hangul_v(previous) || is_hangul_lv(previous) {
        return is_hangul_v(current) || is_hangul_t(current);
    }
    if is_hangul_lvt(previous) || is_hangul_t(previous) {
        return is_hangul_t(current);
    }
    false
}

/// 文本中是否出现了至少一个合法的 Hangul conjoining 邻接。
///
/// 这是 `needs_shaping` 的最小判定：单个 Jamo 或普通预组合音节不需要为此
/// 触发 shaping，只有会出现复合/重排的 L/V/T 邻接才触发。
pub fn has_hangul_conjoining_sequence(text: &str) -> bool {
    let mut previous = None;
    for ch in text.chars() {
        if previous.is_some_and(|prev| hangul_joins(prev, ch)) {
            return true;
        }
        previous = Some(ch);
    }
    false
}

/// 集群边界（升序，含 `0` 与文本长度）。
///
/// 规则是 UAX #29 扩展字素簇：组合标记、emoji ZWJ/肤色/区域指示符/tag、Hangul
/// conjoining 序列与印度语系辅音连写都由 `unicode-segmentation` 处理。
pub fn cluster_boundaries(text: &str) -> Vec<usize> {
    let mut out: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    if out.first().copied() != Some(0) {
        out.insert(0, 0);
    }
    if out.last().copied() != Some(text.len()) {
        out.push(text.len());
    }
    out.dedup();
    out
}

/// 把任意字节位置**吸附到最近的集群边界**（优先向前，避免越过用户想放的位置）。
///
/// 走 `GraphemeCursor`，不物化整串边界；只有游标异常时才退回边界表。
pub fn snap(text: &str, byte: usize) -> usize {
    let byte = byte.min(text.len());
    if byte == 0 || byte >= text.len() {
        return byte;
    }
    // 落在字符中间时先退到字符起始，再看它是不是簇边界。
    let mut at = byte;
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    if at == 0 || is_grapheme_boundary(text, at) {
        return at;
    }
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    match cursor.prev_boundary(text, 0) {
        Ok(Some(previous)) => previous,
        _ => cluster_boundaries(text)
            .into_iter()
            .rev()
            .find(|&boundary| boundary < at)
            .unwrap_or(0),
    }
}

/// 前一个集群边界（用于 ←/Backspace）。已在开头返回 `None`。
pub fn prev_boundary(text: &str, byte: usize) -> Option<usize> {
    let byte = snap(text, byte);
    if byte == 0 {
        return None;
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.prev_boundary(text, 0) {
        Ok(previous) => previous,
        Err(_) => cluster_boundaries(text)
            .into_iter()
            .rev()
            .find(|&boundary| boundary < byte),
    }
}

/// 后一个集群边界（用于 →/Delete）。已在末尾返回 `None`。
pub fn next_boundary(text: &str, byte: usize) -> Option<usize> {
    let byte = snap(text, byte);
    if byte >= text.len() {
        return None;
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.next_boundary(text, 0) {
        Ok(next) => next,
        Err(_) => cluster_boundaries(text)
            .into_iter()
            .find(|&boundary| boundary > byte),
    }
}

/// `at` 是否为 UAX #29 字素簇边界。
fn is_grapheme_boundary(text: &str, at: usize) -> bool {
    if at == 0 || at == text.len() {
        return true;
    }
    if !text.is_char_boundary(at) {
        return false;
    }
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    cursor.is_boundary(text, 0).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_has_one_boundary_per_char_plus_ends() {
        assert_eq!(cluster_boundaries("abc"), vec![0, 1, 2, 3]);
    }

    #[test]
    fn arabic_letters_are_individual_clusters() {
        // 与编辑器惯例一致：Backspace 删一个字母，而不是整个词。
        let text = "مرحبا";
        let b = cluster_boundaries(text);
        assert_eq!(b.len(), 6, "5 个字母 → 6 个边界，实得 {b:?}");
    }

    #[test]
    fn devanagari_vowel_sign_stays_with_its_consonant() {
        // "कि"：辅音 + 元音符号，必须同一集群（否则 Backspace 会拆掉半个音节）。
        let text = "कि";
        let b = cluster_boundaries(text);
        assert_eq!(b, vec![0, text.len()], "实得 {b:?}");
    }

    #[test]
    fn combining_accent_attaches_to_the_letter() {
        let text = "e\u{0301}x";
        let b = cluster_boundaries(text);
        assert_eq!(b, vec![0, 3, 4], "e+重音应同群，x 单群；实得 {b:?}");
    }

    #[test]
    fn snap_never_lands_inside_a_cluster() {
        let text = "कि";
        // 任意中间位置都必须吸附到 0 或末尾。
        for i in 0..=text.len() {
            let s = snap(text, i);
            assert!(s == 0 || s == text.len(), "snap({i}) = {s}");
        }
    }

    #[test]
    fn snap_clamps_out_of_range_input() {
        assert_eq!(snap("abc", 99), 3);
        assert_eq!(snap("abc", 0), 0);
        assert_eq!(snap("", 5), 0);
    }

    #[test]
    fn prev_and_next_boundary_walk_over_whole_clusters() {
        let text = "e\u{0301}x";
        assert_eq!(
            prev_boundary(text, 3),
            Some(0),
            "从 x 往左应跨过整个 e+重音"
        );
        assert_eq!(
            next_boundary(text, 0),
            Some(3),
            "从 0 往右应跨过整个 e+重音"
        );
        assert_eq!(prev_boundary(text, 0), None);
        assert_eq!(next_boundary(text, text.len()), None);
    }

    /// 物化整个边界表的参照实现，用于**对拍**无分配游走实现。
    ///
    /// 为什么保留它：`snap` / `prev_boundary` / `next_boundary` 改成"按簇游走、不分配"
    /// 之后，正确性不再能靠"读代码"保证 —— 需要一个独立参照物，在每个字节位置逐一对比。
    fn reference_snap_prev_next(text: &str, byte: usize) -> (usize, Option<usize>, Option<usize>) {
        let byte = byte.min(text.len());
        let b = cluster_boundaries(text);
        let snapped = if byte == 0 || byte >= text.len() {
            byte
        } else {
            match b.binary_search(&byte) {
                Ok(_) => byte,
                Err(idx) => b.get(idx.saturating_sub(1)).copied().unwrap_or(0),
            }
        };
        let prev = b.iter().rev().copied().find(|x| *x < snapped);
        let next = b.iter().copied().find(|x| *x > snapped);
        (snapped, prev, next)
    }

    #[test]
    fn allocation_free_walk_matches_the_materialised_reference() {
        // 覆盖面：ASCII（每字符一簇）、组合重音、天城文、阿拉伯文、ZWJ emoji 序列、
        // 以及"零散空格 + 组合记号"的混合串。
        let corpus = [
            "",
            "abc",
            "ab cd",
            "e\u{301}",
            "e\u{301}x\u{308}",
            "\u{915}\u{93F}\u{930}\u{94D}\u{92F}",
            "\u{645}\u{631}\u{62D}\u{628}\u{627}",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
            "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
            "\u{1F1E8}\u{1F1F3}",
            "1\u{FE0F}\u{20E3}",
            "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
            "\u{1F468}\u{200D}\u{4E2D}",
            "a\u{200D}b\u{200C}c",
            "  \u{301}  ",
        ];
        for text in corpus {
            for byte in 0..=text.len() {
                let (want_snap, want_prev, want_next) = reference_snap_prev_next(text, byte);
                assert_eq!(snap(text, byte), want_snap, "snap({text:?}, {byte})");
                assert_eq!(
                    prev_boundary(text, byte),
                    want_prev,
                    "prev_boundary({text:?}, {byte})"
                );
                assert_eq!(
                    next_boundary(text, byte),
                    want_next,
                    "next_boundary({text:?}, {byte})"
                );
            }
        }
    }

    #[test]
    fn walk_stays_correct_on_a_long_combining_run() {
        // 一个"基字 + 500 个组合记号"的超长簇：`snap` 必须落回基字起点，
        // `next_boundary` 必须一步跨到簇尾（不能因为簇长就退化成按字符走）。
        let mut text = String::from("a");
        for _ in 0..500 {
            text.push('\u{301}');
        }
        text.push('b');
        // "a" + 500 个组合记号（各 2 字节）= 1001 字节，'b' 从 1001 开始。
        assert_eq!(snap(&text, 250), 0, "簇中间必须吸附到簇首");
        assert_eq!(next_boundary(&text, 0), Some(1001), "下一步应一次跨到 'b'");
        assert_eq!(prev_boundary(&text, text.len()), Some(1001));
        let huge = "x".repeat(200_000);
        // 长 ASCII 文本上做 1000 次移动：旧实现每次物化一个 20 万元素的 Vec
        //（约 1.6 MB 分配 × 1000 次），新实现只走一个字符。
        let mut pos = huge.len();
        for _ in 0..1000 {
            pos = prev_boundary(&huge, pos).unwrap_or(0);
        }
        assert_eq!(pos, huge.len() - 1000, "1000 次 ← 应正好后退 1000 个字符");
    }

    /// **`ZWJ` 之后跟控制符/空白时必须断开**（UAX #29 的 GB4/GB5/GB11）。
    ///
    /// 旧实现一律"前一个是 ZWJ ⇒ 同簇"，于是 `👨‍\t`（emoji + ZWJ + 制表符）被当成
    /// 一个簇：Backspace 一次会**连制表符一起删掉**，←/→ 也会跨过空白。
    #[test]
    fn zwj_does_not_glue_control_or_space_into_the_same_cluster() {
        // ZWJ + 制表符：制表符必须自己成界（可以单独删）
        let text = "\u{1F468}\u{200D}\t";
        let b = cluster_boundaries(text);
        assert!(
            b.contains(&(text.len() - 1)),
            "制表符之前必须成界（否则它和前一个 emoji 粘成一簇）：{b:?}"
        );
        // 于是从末尾退格一次只删掉制表符
        assert_eq!(
            prev_boundary(text, text.len()),
            Some(text.len() - 1),
            "Backspace 只能删掉制表符，不能连 emoji 一起删"
        );

        // ZWJ + 换行、ZWJ + 空格同理
        for tail in ["\n", " "] {
            let t = format!("\u{1F468}\u{200D}{tail}");
            let b = cluster_boundaries(&t);
            assert!(
                b.contains(&(t.len() - tail.len())),
                "ZWJ 后的 {tail:?} 必须成界：{b:?}"
            );
        }
    }

    /// 真正的 emoji 连接序列仍然是一簇（`👨‍👩` 不能被劈开）。
    #[test]
    fn emoji_zwj_sequence_stays_one_cluster() {
        let text = "\u{1F468}\u{200D}\u{1F469}";
        let b = cluster_boundaries(text);
        assert_eq!(b, vec![0, text.len()], "emoji ZWJ 序列必须是一簇：{b:?}");
        assert_eq!(prev_boundary(text, text.len()), Some(0));
    }

    #[test]
    fn skin_tone_modifier_attaches_only_to_the_preceding_emoji() {
        let emoji = "\u{1F469}\u{1F3FD}";
        assert_eq!(
            cluster_boundaries(emoji),
            vec![0, emoji.len()],
            "肤色修饰符必须和前面的 emoji 同簇"
        );
        assert_eq!(
            cluster_boundaries("A\u{1F3FD}"),
            vec![0, 5],
            "UAX #29 把 Emoji_Modifier 视为 Extend，与前一字符同簇"
        );

        let zwj = "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}";
        assert_eq!(
            cluster_boundaries(zwj),
            vec![0, zwj.len()],
            "肤色 + ZWJ 职业 emoji 必须是一簇"
        );
    }

    #[test]
    fn regional_indicators_pair_two_by_two() {
        let pair = "\u{1F1E8}\u{1F1F3}";
        assert_eq!(
            cluster_boundaries(pair),
            vec![0, pair.len()],
            "国旗必须两两成对"
        );

        let three = "\u{1F1E8}\u{1F1F3}\u{1F1FA}";
        assert_eq!(
            cluster_boundaries(three),
            vec![0, 8, three.len()],
            "第三个 RI 开始下一簇"
        );
    }

    #[test]
    fn keycap_and_emoji_tag_sequences_are_single_clusters() {
        let keycap = "1\u{FE0F}\u{20E3}";
        assert_eq!(cluster_boundaries(keycap), vec![0, keycap.len()]);

        let tag_flag = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
        assert_eq!(cluster_boundaries(tag_flag), vec![0, tag_flag.len()]);
    }

    #[test]
    fn zwj_before_non_emoji_does_not_glue_the_cluster() {
        let text = "\u{1F468}\u{200D}\u{4E2D}";
        assert_eq!(
            cluster_boundaries(text),
            vec![0, 7, text.len()],
            "ZWJ 后接 CJK 时应在 CJK 前成界"
        );
        assert_eq!(prev_boundary(text, text.len()), Some(7));
    }

    #[test]
    fn modern_emoji_snap_and_walk_stay_on_cluster_edges() {
        for text in [
            "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
            "\u{1F1E8}\u{1F1F3}",
            "1\u{FE0F}\u{20E3}",
            "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
        ] {
            let boundaries = cluster_boundaries(text);
            assert_eq!(boundaries.len(), 2, "序列应是一簇：{text:?}");
            for byte in 0..=text.len() {
                let snapped = snap(text, byte);
                assert!(
                    snapped == 0 || snapped == text.len(),
                    "snap({text:?}, {byte}) = {snapped}，落进了簇中"
                );
            }
            assert_eq!(next_boundary(text, 0), Some(text.len()));
            assert_eq!(prev_boundary(text, text.len()), Some(0));
        }
    }

    #[test]
    fn empty_text_has_one_boundary_and_no_movement() {
        assert_eq!(cluster_boundaries(""), vec![0]);
        assert_eq!(prev_boundary("", 0), None);
        assert_eq!(next_boundary("", 0), None);
    }

    #[test]
    fn orbiting_spaces_create_boundaries() {
        let b = cluster_boundaries("ab cd");
        assert!(b.contains(&3), "空格处应成界：{b:?}");
    }

    #[test]
    fn zwj_cluster_requires_preceding_emoji_base() {
        let family = "\u{1F468}\u{200D}\u{1F469}";
        assert_eq!(
            cluster_boundaries(family),
            vec![0, family.len()],
            "emoji + ZWJ + emoji 仍应是一簇"
        );

        let cjk = "\u{4E2D}\u{200D}\u{1F600}";
        assert_eq!(
            cluster_boundaries(cjk),
            vec![0, 6, cjk.len()],
            "CJK 后的 ZWJ 不能把 emoji 粘进同一簇"
        );

        let space = "\u{20}\u{200D}\u{1F600}";
        assert_eq!(
            cluster_boundaries(space),
            vec![0, 4, space.len()],
            "空白后的 ZWJ 不能把 emoji 粘进同一簇"
        );

        let flag = "\u{1F468}\u{200D}\u{1F1E8}\u{1F1F3}";
        assert_eq!(
            cluster_boundaries(flag),
            vec![0, 7, flag.len()],
            "ZWJ 后接 RI 应断开，随后 RI 自己两两配对"
        );
        assert_eq!(prev_boundary(flag, flag.len()), Some(7));
    }

    #[test]
    fn control_breaks_cluster_before_combining_or_zwj() {
        let newline_mark = "\n\u{301}";
        assert_eq!(
            cluster_boundaries(newline_mark),
            vec![0, 1, newline_mark.len()],
            "换行后的组合记号必须另起一簇"
        );
        assert_eq!(prev_boundary(newline_mark, newline_mark.len()), Some(1));

        let tab_zwj = "\t\u{200D}\u{1F600}";
        assert_eq!(
            cluster_boundaries(tab_zwj),
            vec![0, 1, 4, tab_zwj.len()],
            "制表符后的 ZWJ 与 emoji 都不能跨控制符成簇"
        );

        let cr_zwj = "\r\u{200D}\u{1F600}";
        assert_eq!(
            cluster_boundaries(cr_zwj),
            vec![0, 1, 4, cr_zwj.len()],
            "CR 后同样必须断开"
        );
    }

    #[test]
    fn indic_conjunct_uses_uax29_boundaries() {
        // GB9c：链接符把后续辅音并入同一个字素簇。旧自研近似会多切一刀，
        // Backspace 会拆掉连写音节的一部分。
        let text = "\u{915}\u{93F}\u{930}\u{94D}\u{92F}";
        assert_eq!(cluster_boundaries(text), vec![0, 6, text.len()]);
        assert_eq!(prev_boundary(text, text.len()), Some(6));
    }

    #[test]
    fn ri_cluster_boundaries_pair_a_long_prefix() {
        let text = "\u{1F1E6}".repeat(4096);
        let boundaries = cluster_boundaries(&text);
        assert_eq!(
            boundaries.len(),
            text.len() / 4 / 2 + 1,
            "4096 个 RI 应物化成 2048 对"
        );
    }
}
