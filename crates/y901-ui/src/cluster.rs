//! **字形集群边界**（grapheme-ish clusters）与光标吸附。
//!
//! ## 为什么 UI 层需要它
//!
//! 文本编辑器的光标**不能落在集群中间**：`कि`（辅音 + 元音符号）、`e` + 组合重音、
//! `👩‍👩‍👧` 这类序列如果在中间插光标，后续编辑会把它们拆成两个孤立字符 —— 视觉上
//! 就是"删一个符号却删掉了半个字"。
//!
//! 本模块提供**最小可用**的集群判定（不是完整的 UAX #29）：
//!
//! 1. 组合记号（Mn/Mc/Me 的主要区间，含补充区与 Variation Selector Supplement）
//!    及其后的零宽连接符不单独成界；
//! 2. emoji ZWJ 序列、肤色修饰符、区域指示符对、emoji tag 序列按常见规则聚合；
//! 3. Hangul conjoining Jamo 的 L/V/T 按 UAX #29 的 GB6/GB7/GB8 聚合；
//! 4. 空白、控制符与脚本切换处成界。
//!
//! 覆盖"阿拉伯连写 + 印度语系音节 + 拉丁重音 + 常见 emoji 序列"；
//! 仍不承诺完整 UAX #29（例如完整 Extended_Pictographic 表、GB9c 等）。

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

/// ZWJ 之后的字符是否**仍然属于同一个 emoji 簇**。
///
/// 为什么不一律"ZWJ 后都同簇"（旧实现）：`\u{200D}` 后面跟制表符、换行、空格时，
/// 那不是 emoji 连接序列 —— 一律同簇会让 **Backspace 一次删掉"👨‍" + 制表符**，
/// 也会让 ←/→ 跨过空白落到意外的位置。UAX #29 里 ZWJ 只对 Extended_Pictographic
/// 生效（GB11），控制/空白永远成界（GB4/GB5），而且 ZWJ **之前**也必须已经有
/// Extended_Pictographic 基字；`中‍😀`、` ‍😀` 不是 emoji 连接序列。
///
/// 这里用常见 emoji 区间的保守近似，而不是"任意非 ASCII"：`👨‍中` 应当断开。
/// 漏判的代价只是"簇切得细一点"，不会丢字符。
fn joins_after_zwj(text: &str, byte: usize, ch: char) -> bool {
    is_emoji_pictographic(ch) && previous_cluster_base_is_emoji(text, byte - '\u{200D}'.len_utf8())
}

#[inline]
fn is_regional_indicator(ch: char) -> bool {
    matches!(ch as u32, 0x1F1E6..=0x1F1FF)
}

#[inline]
fn is_emoji_modifier(ch: char) -> bool {
    matches!(ch as u32, 0x1F3FB..=0x1F3FF)
}

#[inline]
fn is_emoji_tag(ch: char) -> bool {
    matches!(ch as u32, 0xE0020..=0xE007F)
}

/// 常见 Extended_Pictographic 的保守子集。
///
/// 不包含区域指示符、肤色修饰符与 tag 字符：它们各有独立规则，不能当作
/// "可被 ZWJ 连接"或"可接受肤色修饰"的普通 emoji 基字。
fn is_emoji_pictographic(ch: char) -> bool {
    if is_regional_indicator(ch) || is_emoji_modifier(ch) || is_emoji_tag(ch) {
        return false;
    }
    let c = ch as u32;
    matches!(c,
        0x1F000..=0x1FAFF
        | 0x2600..=0x27BF
        | 0x2B00..=0x2BFF
        | 0x203C | 0x2049 | 0x2122 | 0x2139
        | 0x2194..=0x2199 | 0x21A9..=0x21AA
        | 0x231A..=0x231B | 0x2328 | 0x23CF
        | 0x23E9..=0x23F3 | 0x23F8..=0x23FA
        | 0x24C2 | 0x25AA..=0x25AB | 0x25B6 | 0x25C0
        | 0x25FB..=0x25FE | 0x2934..=0x2935
        | 0x3030 | 0x303D | 0x3297 | 0x3299
    )
}

/// 当前字符之前连续的区域指示符数量（从 `byte` 向前看）。
fn preceding_regional_indicator_run(text: &str, byte: usize) -> usize {
    let mut count = 0;
    let mut end = byte;
    while end > 0 {
        #[cfg(test)]
        RI_BACKWARD_SCAN_STEPS.with(|steps| steps.set(steps.get().saturating_add(1)));
        let Some((start, ch)) = text[..end].char_indices().next_back() else {
            break;
        };
        if !is_regional_indicator(ch) {
            break;
        }
        count += 1;
        end = start;
    }
    count
}

#[cfg(test)]
thread_local! {
    static RI_BACKWARD_SCAN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 当前字符前一个 cluster 的基字是否为普通 emoji。
///
/// 跳过组合记号、VS、肤色修饰符和 tag，使 `☝️🏽`、`🏴 + tags` 仍能找到
/// 真正的基字；遇到 ASCII 或 RI 则返回 false，不让修饰符乱粘。
fn previous_cluster_base_is_emoji(text: &str, byte: usize) -> bool {
    let mut end = byte;
    while end > 0 {
        let Some((start, ch)) = text[..end].char_indices().next_back() else {
            return false;
        };
        if is_combining_mark(ch) || is_emoji_modifier(ch) || is_emoji_tag(ch) {
            end = start;
            continue;
        }
        return is_emoji_pictographic(ch);
    }
    false
}

/// `i` 处的字符是否开启一个新 cluster；`preceding_ri_run` 是此前连续 RI 的数量。
///
/// 物化边界时由调用方单遍维护 RI 奇偶，走查 API 再用无分配局部扫描补上，
/// 这样整串物化不会因为每个 RI 都回看前文而退化成 O(n²)。
fn starts_new_cluster_with_ri_run(text: &str, i: usize, ch: char, preceding_ri_run: usize) -> bool {
    debug_assert!(text.is_char_boundary(i));
    if i == 0 || i >= text.len() {
        return false;
    }
    let previous = text[..i].chars().next_back().unwrap_or('\0');
    // GB4/GB5：控制符之后的 Extend/ZWJ 仍必须成界，不能让换行或制表符
    // 与后面的组合记号粘成同一个 cluster。
    if previous.is_control() {
        return true;
    }
    if previous == '\u{200D}' {
        if is_combining_mark(ch) {
            return false;
        }
        return !joins_after_zwj(text, i, ch);
    }
    if is_combining_mark(ch) {
        return false;
    }
    if hangul_joins(previous, ch) {
        return false;
    }
    if is_regional_indicator(ch) {
        // GB12/GB13：RI 两两成对，奇数个前缀 RI 表示当前 RI 与上一个配对。
        return preceding_ri_run.is_multiple_of(2);
    }
    if is_emoji_modifier(ch) || is_emoji_tag(ch) {
        return !previous_cluster_base_is_emoji(text, i);
    }
    true
}

/// 走查 API 使用：RI 奇偶由局部反向扫描补足，调用方保证一次只走一个 cluster。
fn starts_new_cluster(text: &str, i: usize) -> bool {
    debug_assert!(text.is_char_boundary(i));
    if i == 0 || i >= text.len() {
        return false;
    }
    let ch = text[i..].chars().next().unwrap_or('\0');
    let preceding_ri_run = if is_regional_indicator(ch) {
        preceding_regional_indicator_run(text, i)
    } else {
        0
    };
    starts_new_cluster_with_ri_run(text, i, ch, preceding_ri_run)
}
/// 集群边界（升序，含 `0` 与文本长度）。
///
/// 规则（**按字素簇而不是按单词**）：
/// - **每个字符都成界**，除非它是组合记号 / ZWJ / ZWNJ，或它前一个是 ZWJ、
///   前一个 cluster 基字与它自己都是 emoji；肤色修饰符只附着到前一个 emoji；
///   RI 两两成对；tag 附着到 emoji；
///   `ZWJ + 制表符` 不是一簇；
/// - 于是阿拉伯语是"每个字母一簇"（Backspace 删一个字母，符合编辑器惯例），
///   而 `कि`、`e◌́` 这类"基础字符 + 附加符号"是一簇（不会删掉半个音节）。
///
/// 早期实现按"同一脚本归一群"切分，那会让 `abc` 整体成为一个簇、←/→ 直接跳过整个词，
/// 与用户预期相反 —— 已改掉。
pub fn cluster_boundaries(text: &str) -> Vec<usize> {
    let mut out = vec![0usize];
    let mut preceding_ri_run = 0usize;
    for (i, ch) in text.char_indices() {
        if starts_new_cluster_with_ri_run(text, i, ch, preceding_ri_run) {
            out.push(i);
        }
        if is_regional_indicator(ch) {
            preceding_ri_run += 1;
        } else {
            preceding_ri_run = 0;
        }
    }
    out.push(text.len());
    out.dedup();
    out
}

/// `i` 是否是集群边界（`i` 必须是某个字符的起始偏移，且 `0 < i < len`）。
///
/// 与 [`cluster_boundaries`] 的推导规则**逐字对应**：
/// 位置 `i` 成界 ⟺ `starts_new_cluster(text, i)`。
#[inline]
fn is_boundary_at(text: &str, i: usize) -> bool {
    debug_assert!(text.is_char_boundary(i));
    if i == 0 || i >= text.len() {
        return false; // 两端由调用方单独处理（0 恒为界，len 也是界）
    }
    starts_new_cluster(text, i)
}

/// 从 `byte` 往回找最近的边界（含 `byte` 自己）。
///
/// 复杂度：O(一个簇的长度) —— 常见情况是 1 个字符（拉丁/中文/阿拉伯），
/// 最坏是一个超长组合记号序列。**不分配内存**（旧实现每次建整个 `Vec<usize>`）。
fn boundary_at_or_before(text: &str, byte: usize) -> usize {
    let mut end = byte;
    while end > 0 {
        let Some((start, _)) = text[..end].char_indices().next_back() else {
            return 0;
        };
        if start == 0 {
            return 0; // 0 恒为界
        }
        if is_boundary_at(text, start) {
            return start;
        }
        end = start;
    }
    0
}

/// 把任意字节位置**吸附到最近的集群边界**（优先向前，避免越过用户想放的位置）。
///
/// 不分配内存：只为"调用它的那条光标"走一个簇。
pub fn snap(text: &str, byte: usize) -> usize {
    let byte = byte.min(text.len());
    if byte == 0 {
        return 0;
    }
    if byte >= text.len() {
        return text.len();
    }
    // 落在字符中间时先退到字符起始，再看它是不是簇边界。
    let mut at = byte;
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    if text.is_char_boundary(at) && (is_boundary_at(text, at) || at == 0) {
        return at;
    }
    boundary_at_or_before(text, at)
}

/// 前一个集群边界（用于 ←/Backspace）。已在开头返回 `None`。
pub fn prev_boundary(text: &str, byte: usize) -> Option<usize> {
    let byte = snap(text, byte);
    if byte == 0 {
        return None;
    }
    // `snap` 已经把位置对齐到边界，往回走一个字符再找边界即可。
    let mut end = byte;
    while end > 0 {
        let (start, _) = text[..end].char_indices().next_back()?;
        if start == 0 {
            return Some(0); // 0 恒为界，且 `0 < byte`
        }
        if is_boundary_at(text, start) {
            return Some(start);
        }
        end = start;
    }
    Some(0)
}

/// 后一个集群边界（用于 →/Delete）。已在末尾返回 `None`。
pub fn next_boundary(text: &str, byte: usize) -> Option<usize> {
    let byte = snap(text, byte);
    if byte >= text.len() {
        return None;
    }
    // 从 `byte` 之后逐字符前进；每个候选位置自己判断是否成界。
    let mut it = text[byte..].char_indices();
    // 跳过起点自身（`byte` 已经是边界）。
    it.next();
    for (offset, ch) in it {
        let i = byte + offset;
        // i == len 时 `chars().next()` 为空 → 不可能是组合记号，直接用规则判定。
        let _ = ch;
        // 统一走 `is_boundary_at`：规则只写一处，两条实现路径（走簇 / 物化表）不会分叉。
        if is_boundary_at(text, i) {
            return Some(i);
        }
    }
    // 走到头：`len` 本身是边界。
    Some(text.len())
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
            vec![0, 1, 5],
            "肤色修饰符不能附着到普通 ASCII"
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
    fn ri_cluster_boundaries_do_not_backscan_the_prefix() {
        let text = "\u{1F1E6}".repeat(4096);
        RI_BACKWARD_SCAN_STEPS.with(|steps| steps.set(0));
        let boundaries = cluster_boundaries(&text);
        assert_eq!(
            boundaries.len(),
            text.len() / 4 / 2 + 1,
            "4096 个 RI 应物化成 2048 对"
        );
        assert_eq!(
            RI_BACKWARD_SCAN_STEPS.with(std::cell::Cell::get),
            0,
            "整串物化不能对每个 RI 反向扫描前文"
        );
    }
}
