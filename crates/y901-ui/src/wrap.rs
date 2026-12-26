//! **折行**：把一段文字按可用宽度切成多行。
//!
//! ## 为什么单独一个模块
//!
//! 折行是**纯几何**问题："给定宽度与测量函数，切在哪"。它不需要窗口、图集或字体引擎，
//! 因此可以完全单测；而组件（`TextLabel` / `RichText` / `TextArea`）只需要接上测量函数。
//!
//! ## 规则
//!
//! 1. **UAX #14 断行机会**（[`unicode_linebreak`]）决定词间断点；
//! 2. **断点吸附到 UAX #29 grapheme cluster 边界**，组合记号、ZWJ emoji 不被劈开；
//! 3. **保守避头尾**：行首不放收尾标点，行尾不放开启标点；连续禁则整段跨过；
//! 4. **所有 UAX #14 机会都放不下时按 cluster 贪心填满**（超长 URL / 单词不拆成一个字符一行）；
//! 5. **单个 cluster 比整行还宽时**：照样单独成行（宁可超宽，也不要死循环或丢字符）；
//! 6. **保留原有换行符** `\n`（显式换行永远优先，折叠它会让"多行文本"变成一行）。
//!
//! 不做：语言相关连字符断词（hyphenation）、完整语言禁则表、两端对齐。
//! U+00AD SOFT HYPHEN 由 UAX #14 产生断行机会；调用方决定是否显示连字符。
//! 这里只覆盖最常见的中日韩标点边界；遇到尚未收录的标点时保持普通 cluster 断行。

use std::borrow::Cow;

use unicode_linebreak::{linebreaks, BreakOpportunity};

/// 不允许出现在**行首**的收尾标点（保守 v1，不承诺完整 UAX #14）。
const FORBIDDEN_LINE_START: &str = "，。、；：？！）〕］｝〉》」』】〙〗〞…—～·”’";

/// 不允许留在**行尾**的开启标点（保守 v1，不承诺完整 UAX #14）。
const FORBIDDEN_LINE_END: &str = "（〔［｛〈《「『【〘〖〝“‘";

/// 这个 cluster 是否不能作为一行的第一个 cluster。
///
/// 只看首字符：组合序列/变体选择符附在标点后时仍按同一个排版边界处理。
#[inline]
pub fn is_line_start_forbidden(cluster: &str) -> bool {
    cluster
        .chars()
        .next()
        .is_some_and(|ch| FORBIDDEN_LINE_START.contains(ch))
}

/// 这个 cluster 是否不能留在一行的最后一个 cluster。
#[inline]
pub fn is_line_end_forbidden(cluster: &str) -> bool {
    cluster
        .chars()
        .next()
        .is_some_and(|ch| FORBIDDEN_LINE_END.contains(ch))
}

/// 整行是否以行首禁则标点开头（测试/诊断用）。
pub fn line_starts_forbidden(line: &str) -> bool {
    let boundaries = crate::cluster::cluster_boundaries(line);
    boundaries
        .get(1)
        .is_some_and(|&end| is_line_start_forbidden(&line[..end]))
}

/// 整行是否以行尾禁则标点结束（测试/诊断用）。
pub fn line_ends_forbidden(line: &str) -> bool {
    let boundaries = crate::cluster::cluster_boundaries(line);
    let Some(last_start) = boundaries.len().checked_sub(2) else {
        return false;
    };
    is_line_end_forbidden(&line[boundaries[last_start]..])
}

/// 按避头尾规则调整一个候选切点（cluster 下标）。
///
/// - `start`：当前行首个 cluster 的下标；
/// - `cut`：候选的下一行起点（也是当前行开区间终点）；
/// - `limit`：本段允许切到的最大 cluster 下标（通常是下一个显式换行）；
/// - `starts_forbidden` / `ends_forbidden`：对指定 cluster 下标查询是否触犯行首/行尾禁则。
///
/// 返回：调整后的切点。先尝试原位，再跨过连续的行尾/行首禁则 cluster：
/// 向后扫描可把连续开启标点一起拉到下一行，向前扫描可把连续收尾标点一起
/// 收进当前行。搜索始终限制在 `(start, limit]`，不会制造空行；若整段都
/// 无合法切点则保留原位，保证调用方仍能前进。
///
/// 这是 Label 的 `wrap`、RichText 的段落排版与 TextArea 的 shaped 软换行共用的
/// 唯一判定入口，避免三个控件各自实现一套略有差异的避头尾规则。
pub fn adjust_kinsoku_boundary(
    start: usize,
    cut: usize,
    limit: usize,
    mut starts_forbidden: impl FnMut(usize) -> bool,
    mut ends_forbidden: impl FnMut(usize) -> bool,
) -> usize {
    if cut > limit {
        return limit;
    }
    if cut <= start {
        return start.saturating_add(1).min(limit);
    }

    let mut valid = |candidate: usize| {
        if candidate <= start || candidate > limit {
            return false;
        }
        // 当前行不能以开启标点收尾。
        if ends_forbidden(candidate - 1) {
            return false;
        }
        // 下一行不能以收尾标点开头；切到段末时没有下一行，无需检查。
        candidate == limit || !starts_forbidden(candidate)
    };

    if valid(cut) {
        return cut;
    }
    // 优先把前文拉到下一行（避免标点落行首），连续禁则要一次跨完。
    for candidate in (start.saturating_add(1)..cut).rev() {
        if valid(candidate) {
            return candidate;
        }
    }
    // 前面没有可拉内容时，把连续标点收进当前行。
    for candidate in cut.saturating_add(1)..=limit {
        if valid(candidate) {
            return candidate;
        }
    }
    cut.max(start.saturating_add(1)).min(limit)
}

/// 一行折好的文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrappedLine {
    /// 该行内容（不含行尾空白）。
    pub text: String,
    /// 该行在原始字符串里的字节起点。
    pub start: usize,
}

/// 自动折行策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WrapMode {
    /// UAX #14 词边界折行；超长不可断片段再退回字素簇贪心填充。
    #[default]
    Word,
    /// 只在字素簇边界折行，忽略词边界（适合窄列、代码或 URL）。
    Character,
    /// 不自动折行，只按段落分隔符切行。
    NoWrap,
}

/// [`wrap_with_options`] 的选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrapOptions {
    /// 自动折行策略。
    pub mode: WrapMode,
    /// 最多保留的视觉行数；`None` 或 `Some(0)` 表示不限制。
    pub max_lines: Option<usize>,
    /// 超出 `max_lines` 时在最后一行末尾追加 `…` 并裁到可用宽度以内。
    pub ellipsis: bool,
}

impl Default for WrapOptions {
    fn default() -> Self {
        Self {
            mode: WrapMode::Word,
            max_lines: None,
            ellipsis: false,
        }
    }
}

/// 是否为 Unicode 段落分隔符。
///
/// Unicode Bidi 的段落分隔符都结束一个逻辑段落：LF、CR、CRLF、
/// U+001C..=U+001E（FS/GS/RS）、U+0085 NEXT LINE、U+2028 LINE SEPARATOR、
/// U+2029 PARAGRAPH SEPARATOR。CRLF 在 [`paragraph_ranges`] 中被当作一个分隔符。
#[inline]
pub fn is_paragraph_separator(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{001C}'..='\u{001E}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// 把文本切成逻辑段落，分隔符本身不包含在任何范围里。
///
/// 空文本返回一个 `0..0`；尾随分隔符会产生一个空的尾段，保证编辑器
/// “最后一行可以落光标”的语义与 `str::split('\n')` 一致。
pub fn paragraph_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < text.len() {
        let ch = text[index..]
            .chars()
            .next()
            .expect("index is always on a UTF-8 boundary");
        if is_paragraph_separator(ch) {
            ranges.push(start..index);
            index += ch.len_utf8();
            if ch == '\r' && text[index..].starts_with('\n') {
                index += 1;
            }
            start = index;
        } else {
            index += ch.len_utf8();
        }
    }
    ranges.push(start..text.len());
    ranges
}

/// 逻辑行/段落数，与 [`paragraph_ranges`] 同语义但不分配。
///
/// CRLF 计作一个分隔符；空文本与尾随分隔符都按“最后还有一个可落光标的空行”
/// 计数，因此结果恒大于等于 1。
pub fn logical_line_count(text: &str) -> usize {
    let mut count = 1usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if is_paragraph_separator(ch) {
            count += 1;
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
        }
    }
    count
}

/// 按 `max_w` 折行，`measure` 返回一段文字的宽度。
///
/// 参数：
/// - `text`：原始文本（可含 Unicode 段落分隔符）；
/// - `max_w`：可用宽度（像素）；非正数 / 非有限值 = **不折行**（只按段落分隔符切）；
/// - `measure`：测量函数（通常是 `TextMetrics::measure_text(..).w`）。
///
/// 返回：至少一行（空文本返回一个空行），每行 `text` 已去掉行尾空格。
pub fn wrap(text: &str, max_w: f32, measure: impl Fn(&str) -> f32) -> Vec<WrappedLine> {
    wrap_with_options(text, max_w, measure, WrapOptions::default())
}

/// 按策略与行数上限折行。
///
/// `max_w` 非正数 / 非有限值等价于 [`WrapMode::NoWrap`]。
/// `max_lines` 截断时仍至少保留一行；`ellipsis` 会保证最后一行加上 `…`
/// 后不超过 `max_w`（单个省略号本身比可用宽度还宽时保留省略号）。
pub fn wrap_with_options(
    text: &str,
    max_w: f32,
    measure: impl Fn(&str) -> f32,
    options: WrapOptions,
) -> Vec<WrappedLine> {
    let width_valid = max_w.is_finite() && max_w > 0.0;
    let mode = if width_valid {
        options.mode
    } else {
        WrapMode::NoWrap
    };
    let mut out = Vec::new();
    for range in paragraph_ranges(text) {
        let para = &text[range.clone()];
        if mode == WrapMode::NoWrap {
            out.push(WrappedLine {
                text: para.trim_end().to_string(),
                start: range.start,
            });
        } else {
            match mode {
                WrapMode::Word => {
                    wrap_paragraph_uax14(para, range.start, max_w, &measure, &mut out);
                }
                WrapMode::Character => {
                    wrap_paragraph_character(para, range.start, max_w, &measure, &mut out);
                }
                WrapMode::NoWrap => unreachable!("handled above"),
            }
        }
    }
    if out.is_empty() {
        out.push(WrappedLine {
            text: String::new(),
            start: 0,
        });
    }
    apply_max_lines(
        &mut out,
        max_w,
        &measure,
        options.max_lines,
        options.ellipsis,
    );
    out
}

fn boundary_at_or_before(boundaries: &[usize], offset: usize) -> usize {
    boundaries
        .partition_point(|boundary| *boundary <= offset)
        .saturating_sub(1)
        .min(boundaries.len().saturating_sub(1))
}

/// 行尾是 U+00AD 且后面还有同段文本时，断行点必须显示可见连字符。
///
/// U+00AD 本身是零宽、不可见的格式字符；只有“恰好在这里断行”才需要把
/// 它画成 `-`。段落末尾的 soft hyphen 没有断行，必须保持不可见。
fn visible_text(text: &str, start: usize, end: usize) -> Cow<'_, str> {
    let end = end.min(text.len());
    let visible = text[start..end].trim_end();
    let breaks_here = end < text.len();
    if !visible.contains('\u{00AD}') {
        return Cow::Borrowed(visible);
    }
    let mut owned = String::with_capacity(visible.len());
    let mut chars = visible.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{00AD}' {
            owned.push(ch);
            continue;
        }
        // 只有“恰好在 soft hyphen 后断行”才显示可见连字符；段落末尾或
        // 行中间的 soft hyphen 都必须保持不可见。
        if breaks_here && chars.peek().is_none() {
            owned.push('-');
        }
    }
    Cow::Owned(owned)
}

fn next_non_space_cluster(text: &str, boundaries: &[usize], offset: usize) -> usize {
    let cluster_count = boundaries.len().saturating_sub(1);
    let mut cluster = boundary_at_or_before(boundaries, offset.min(text.len()));
    while cluster < cluster_count && &text[boundaries[cluster]..boundaries[cluster + 1]] == " " {
        cluster += 1;
    }
    cluster
}

/// UAX #14 词边界折行。
fn wrap_paragraph_uax14(
    para: &str,
    base: usize,
    max_w: f32,
    measure: &impl Fn(&str) -> f32,
    out: &mut Vec<WrappedLine>,
) {
    // 空段落与纯空白段落都只占一个空行：行尾空白不进入可见文本，
    // 因此 `"   "` 与 `""` 的排版结果必须一致。
    if para.trim().is_empty() {
        out.push(WrappedLine {
            text: String::new(),
            start: base,
        });
        return;
    }

    let boundaries = crate::cluster::cluster_boundaries(para);
    let cluster_count = boundaries.len() - 1;
    let mut opportunities: Vec<(usize, bool)> = linebreaks(para)
        .map(|(offset, opportunity)| {
            let snapped = boundaries[boundary_at_or_before(&boundaries, offset.min(para.len()))];
            (snapped, opportunity == BreakOpportunity::Mandatory)
        })
        .filter(|(end, _)| *end > 0 && *end <= para.len())
        .collect();
    opportunities.sort_by_key(|(end, _)| *end);
    opportunities.dedup_by(|right, left| {
        if right.0 == left.0 {
            left.1 |= right.1;
            true
        } else {
            false
        }
    });
    if opportunities.last().map(|(end, _)| *end) != Some(para.len()) {
        opportunities.push((para.len(), true));
    } else if let Some(last) = opportunities.last_mut() {
        last.0 = para.len();
        last.1 = true;
    }

    let mut line_start = 0usize;
    while line_start < para.len() {
        let first = opportunities.partition_point(|(end, _)| *end <= line_start);
        let mandatory_index = opportunities[first..]
            .iter()
            .position(|(_, mandatory)| *mandatory)
            .map(|offset| first + offset)
            .unwrap_or(opportunities.len() - 1);
        let mandatory_end = opportunities[mandatory_index].0;

        let mut selected: Option<(usize, bool)> = None;
        for (end, mandatory) in &opportunities[first..=mandatory_index] {
            if *end <= line_start {
                continue;
            }
            let visible = visible_text(para, line_start, *end);
            if visible.is_empty() {
                continue;
            }
            if measure(&visible) <= max_w {
                selected = Some((*end, *mandatory));
            } else {
                break;
            }
        }

        let (mut cut, _) = selected.unwrap_or_else(|| {
            let start_cluster = boundary_at_or_before(&boundaries, line_start);
            let end_cluster = boundary_at_or_before(&boundaries, mandatory_end);
            let mut fit = start_cluster;
            for (cluster, _boundary) in boundaries
                .iter()
                .enumerate()
                .take(end_cluster + 1)
                .skip(start_cluster + 1)
            {
                let candidate = visible_text(para, line_start, boundaries[cluster]);
                if candidate.is_empty() || measure(&candidate) <= max_w {
                    fit = cluster;
                } else {
                    break;
                }
            }
            if fit == start_cluster {
                fit = (start_cluster + 1).min(cluster_count);
            }
            (boundaries[fit], false)
        });

        if cut < para.len() && cut > line_start {
            let start_cluster = boundary_at_or_before(&boundaries, line_start);
            let cut_cluster = boundary_at_or_before(&boundaries, cut);
            let limit_cluster = boundary_at_or_before(&boundaries, mandatory_end.max(cut));
            let starts_forbidden_after_skip = |index: usize| {
                let mut actual = index;
                while actual < cluster_count
                    && para[boundaries[actual]..boundaries[actual + 1]]
                        .chars()
                        .all(char::is_whitespace)
                {
                    actual += 1;
                }
                actual < cluster_count
                    && is_line_start_forbidden(&para[boundaries[actual]..boundaries[actual + 1]])
            };
            let ends_forbidden_before_trim = |index: usize| {
                let mut actual = index;
                while actual > start_cluster
                    && para[boundaries[actual]..boundaries[actual + 1]]
                        .chars()
                        .all(char::is_whitespace)
                {
                    actual -= 1;
                }
                actual >= start_cluster
                    && is_line_end_forbidden(&para[boundaries[actual]..boundaries[actual + 1]])
            };
            let adjusted = adjust_kinsoku_boundary(
                start_cluster,
                cut_cluster,
                limit_cluster,
                starts_forbidden_after_skip,
                ends_forbidden_before_trim,
            );
            if adjusted > start_cluster {
                cut = boundaries[adjusted.min(cluster_count)];
            }
        }

        if cut <= line_start {
            let next_cluster = boundary_at_or_before(&boundaries, line_start) + 1;
            cut = boundaries[next_cluster.min(cluster_count)];
        }
        let visible = visible_text(para, line_start, cut);
        if visible.is_empty() {
            // 切点只覆盖空白：不产出空行，继续从下一个非空白字符开始。
            let cluster = next_non_space_cluster(para, &boundaries, cut);
            if cluster >= cluster_count {
                break;
            }
            line_start = boundaries[cluster];
            continue;
        }
        out.push(WrappedLine {
            text: visible.to_string(),
            start: base + line_start,
        });
        let cluster = next_non_space_cluster(para, &boundaries, cut);
        if cluster >= cluster_count {
            break;
        }
        line_start = boundaries[cluster];
    }
}

/// 纯字素簇折行（不利用 UAX #14 词边界）。
fn wrap_paragraph_character(
    para: &str,
    base: usize,
    max_w: f32,
    measure: &impl Fn(&str) -> f32,
    out: &mut Vec<WrappedLine>,
) {
    if para.trim().is_empty() {
        out.push(WrappedLine {
            text: String::new(),
            start: base,
        });
        return;
    }
    let boundaries = crate::cluster::cluster_boundaries(para);
    let cluster_count = boundaries.len() - 1;
    let mut line_start = 0usize;
    while line_start < cluster_count {
        let mut fit = line_start;
        for cluster in line_start + 1..=cluster_count {
            let candidate = visible_text(para, boundaries[line_start], boundaries[cluster]);
            if measure(&candidate) <= max_w || candidate.is_empty() {
                fit = cluster;
            } else {
                break;
            }
        }
        if fit == line_start {
            fit = line_start + 1;
        }
        let mut cut = fit;
        if cut > line_start && cut < cluster_count {
            cut = adjust_kinsoku_boundary(
                line_start,
                cut,
                cluster_count,
                |mut index| {
                    while index < cluster_count
                        && para[boundaries[index]..boundaries[index + 1]]
                            .chars()
                            .all(char::is_whitespace)
                    {
                        index += 1;
                    }
                    index < cluster_count
                        && is_line_start_forbidden(&para[boundaries[index]..boundaries[index + 1]])
                },
                |mut index| {
                    while index > line_start
                        && para[boundaries[index]..boundaries[index + 1]]
                            .chars()
                            .all(char::is_whitespace)
                    {
                        index -= 1;
                    }
                    index >= line_start
                        && is_line_end_forbidden(&para[boundaries[index]..boundaries[index + 1]])
                },
            );
        }
        if cut <= line_start {
            cut = line_start + 1;
        }
        let visible = visible_text(para, boundaries[line_start], boundaries[cut]);
        if visible.is_empty() {
            line_start = next_non_space_cluster(para, &boundaries, boundaries[cut]);
            continue;
        }
        out.push(WrappedLine {
            text: visible.to_string(),
            start: base + boundaries[line_start],
        });
        line_start = next_non_space_cluster(para, &boundaries, boundaries[cut]);
    }
}

fn apply_max_lines(
    lines: &mut Vec<WrappedLine>,
    max_w: f32,
    measure: &impl Fn(&str) -> f32,
    max_lines: Option<usize>,
    ellipsis: bool,
) {
    let Some(limit) = max_lines.filter(|limit| *limit > 0) else {
        return;
    };
    if lines.len() <= limit {
        return;
    }
    lines.truncate(limit);
    if !ellipsis {
        return;
    }
    let Some(last) = lines.last_mut() else {
        return;
    };
    let boundaries = crate::cluster::cluster_boundaries(&last.text);
    let mut best = 0usize;
    for &cluster in &boundaries {
        let candidate = format!("{}…", &last.text[..cluster]);
        if max_w.is_finite() && max_w > 0.0 && measure(&candidate) > max_w {
            break;
        }
        best = cluster;
    }
    last.text.truncate(best);
    if !last.text.ends_with('…') {
        last.text.push('…');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 等宽测量：每字符 10px（便于手算）。
    fn mono(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    fn texts(lines: &[WrappedLine]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn short_text_stays_on_one_line() {
        let out = wrap("hello", 100.0, mono);
        assert_eq!(texts(&out), vec!["hello"]);
        assert_eq!(out[0].start, 0);
    }

    #[test]
    fn text_with_spaces_that_fits_is_not_split_at_the_last_space() {
        let text = "最多 200 字";
        let out = wrap(text, 360.0, mono);
        assert_eq!(texts(&out), vec![text]);
    }

    #[test]
    fn wraps_at_spaces_and_never_splits_a_word() {
        // 每词 5 字符 = 50px；宽度 60 → 一行一个词。
        let out = wrap("aaaaa bbbbb ccccc", 60.0, mono);
        assert_eq!(texts(&out), vec!["aaaaa", "bbbbb", "ccccc"]);
        // start 指向每行首字符在原文里的位置
        assert_eq!(out[1].start, 6);
        assert_eq!(out[2].start, 12);
    }

    #[test]
    fn trailing_spaces_are_trimmed_from_wrapped_lines() {
        let out = wrap("aa bb", 50.0, mono);
        for l in &out {
            assert!(!l.text.ends_with(' '), "行尾不该留下空格：{l:?}");
        }
    }

    #[test]
    fn cjk_without_spaces_breaks_by_character() {
        // 6 个汉字 ×10px，宽度 30 → 每行 3 个。
        let out = wrap("中文折行测试", 30.0, mono);
        assert_eq!(texts(&out), vec!["中文折", "行测试"]);
    }

    #[test]
    fn explicit_newlines_are_preserved() {
        let out = wrap("ab\ncd", 100.0, mono);
        assert_eq!(texts(&out), vec!["ab", "cd"]);
        assert_eq!(out[1].start, 3);
    }

    #[test]
    fn unicode_paragraph_separators_are_preserved_without_entering_the_line() {
        let text = "ab\r\ncd\u{2028}ef\u{2029}gh\rzz\u{0085}ij\u{001C}kl";
        let out = wrap(text, 100.0, mono);
        assert_eq!(texts(&out), vec!["ab", "cd", "ef", "gh", "zz", "ij", "kl"]);
        assert_eq!(out[1].start, 4);
        assert_eq!(out[2].start, 9);
        assert_eq!(out[3].start, 14);
        assert_eq!(out[4].start, 17);
        assert_eq!(out[5].start, 21);
        assert_eq!(out[6].start, 24);
        assert_eq!(logical_line_count(text), out.len());
        assert_eq!(logical_line_count(""), 1);
        assert_eq!(logical_line_count("ab\u{2029}"), 2);
    }

    #[test]
    fn non_positive_or_infinite_width_disables_wrapping() {
        let long = "aaaaaaaaaa bbbbbbbbbb";
        assert_eq!(texts(&wrap(long, 0.0, mono)), vec![long]);
        assert_eq!(texts(&wrap(long, -5.0, mono)), vec![long]);
        assert_eq!(texts(&wrap(long, f32::INFINITY, mono)), vec![long]);
        assert_eq!(texts(&wrap(long, f32::NAN, mono)), vec![long]);
    }

    #[test]
    fn single_char_wider_than_the_line_still_gets_its_own_line() {
        // 宽度 5px，而每个字符 10px：不许死循环，也不许丢字符。
        let out = wrap("abc", 5.0, mono);
        assert_eq!(texts(&out), vec!["a", "b", "c"]);
    }

    #[test]
    fn empty_text_yields_one_empty_line() {
        let out = wrap("", 50.0, mono);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "");
    }

    #[test]
    fn closing_punctuation_never_starts_a_line() {
        let out = wrap("中文，中文", 20.0, mono);
        assert!(
            out.iter().all(|line| !line_starts_forbidden(&line.text)),
            "行首不得是收尾标点：{out:?}"
        );
        let joined: String = out.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(joined, "中文，中文", "折行不能复制或吞掉标点");
    }

    #[test]
    fn opening_punctuation_does_not_end_a_wrapped_line() {
        let out = wrap("中《文", 20.0, mono);
        assert!(
            out.iter().all(|line| !line_ends_forbidden(&line.text)),
            "行尾不得是开启标点：{out:?}"
        );
        let joined: String = out.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(joined, "中《文");
    }

    #[test]
    fn paired_cjk_punctuation_stays_with_its_text() {
        for text in ["《中文》", "「你好」"] {
            let out = wrap(text, 20.0, mono);
            assert!(
                out.iter()
                    .all(|line| !line_starts_forbidden(&line.text)
                        && !line_ends_forbidden(&line.text)),
                "{text:?} 出现了禁则边界：{out:?}"
            );
            let joined: String = out.iter().map(|line| line.text.as_str()).collect();
            assert_eq!(joined, text);
        }
    }

    #[test]
    fn cjk_ascii_mix_keeps_punctuation_and_letters_lossless() {
        let text = "中文 abc，def 混排";
        let out = wrap(text, 50.0, mono);
        let strip = |s: &str| {
            s.chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
        };
        let joined: String = out.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(strip(&joined), strip(text));
        assert!(
            out.iter().all(|line| !line_starts_forbidden(&line.text)),
            "混排时行首也不能出现收尾标点：{out:?}"
        );
    }

    #[test]
    fn wraparound_keeps_grapheme_clusters_intact() {
        let out = wrap("e\u{301}x", 10.0, mono);
        assert_eq!(texts(&out), vec!["e\u{301}", "x"]);
    }

    #[test]
    fn kinsoku_single_cluster_cases_keep_expected_direction() {
        let cut = adjust_kinsoku_boundary(0, 2, 5, |index| index == 2, |_| false);
        assert_eq!(cut, 1, "只允许把前一个 cluster 拉到下一行");

        let cut = adjust_kinsoku_boundary(0, 1, 5, |index| index == 1, |_| false);
        assert_eq!(cut, 2, "前面没有 cluster 可拉时，只能把标点收进当前行");

        let cut = adjust_kinsoku_boundary(0, 2, 5, |_| false, |index| index == 1);
        assert_eq!(cut, 1, "开启标点不能留在行尾");
    }

    #[test]
    fn kinsoku_crosses_consecutive_forbidden_clusters() {
        let cut = adjust_kinsoku_boundary(0, 1, 3, |index| index >= 1, |_| false);
        assert_eq!(cut, 3, "连续收尾标点必须整段跨过，不能只挪一格");

        let cut = adjust_kinsoku_boundary(0, 3, 5, |_| false, |index| index == 1 || index == 2);
        assert_eq!(cut, 1, "连续开启标点必须整段拉回下一行");
    }

    #[test]
    fn kinsoku_consecutive_punctuation_never_starts_a_line() {
        for text in ["中，，", "中， ，"] {
            let out = wrap(text, 10.0, mono);
            let lines = texts(&out);
            assert!(
                lines.iter().all(|line| !line.is_empty()),
                "{text:?} 不能制造空行：{lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .all(|line| !crate::wrap::line_starts_forbidden(line)),
                "{text:?} 在极窄宽下仍把禁则标点放到行首：{lines:?}"
            );
            let joined: String = lines.concat();
            let strip = |s: &str| {
                s.chars()
                    .filter(|ch| !ch.is_whitespace())
                    .collect::<String>()
            };
            assert_eq!(
                strip(&joined),
                strip(text),
                "{text:?} 的禁则调整不得复制或吞字"
            );
        }
    }

    #[test]
    fn kinsoku_always_advances_without_passing_limit() {
        let cut = adjust_kinsoku_boundary(2, 3, 4, |_| true, |_| true);
        assert!(
            (2..=4).contains(&cut) && cut > 2,
            "必须前进且不越 limit：{cut}"
        );

        let cut = adjust_kinsoku_boundary(2, 2, 4, |_| true, |_| true);
        assert_eq!(cut, 3, "零宽候选也必须落到 start 之后");
    }

    #[test]
    fn text_that_exactly_fits_is_not_wrapped() {
        // 10 字符 = 100px，宽度正好 100 → 不折。
        let out = wrap("abcdefghij", 100.0, mono);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn wrapping_is_lossless_except_for_collapsed_spaces() {
        // 每个非空格字符都要出现且顺序不变（折行不能吞字）。
        let src = "alpha beta gamma delta";
        let out = wrap(src, 60.0, mono);
        let joined: String = out
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let strip = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert_eq!(strip(&joined), strip(src));
    }

    #[test]
    fn wrapper_options_support_character_no_wrap_and_ellipsis() {
        let character = wrap_with_options(
            "a b c",
            16.0,
            mono,
            WrapOptions {
                mode: WrapMode::Character,
                ..WrapOptions::default()
            },
        );
        assert_eq!(texts(&character), vec!["a", "b", "c"]);

        let no_wrap = wrap_with_options(
            "aa bb cc",
            10.0,
            mono,
            WrapOptions {
                mode: WrapMode::NoWrap,
                ..WrapOptions::default()
            },
        );
        assert_eq!(texts(&no_wrap), vec!["aa bb cc"]);

        let ellipsized = wrap_with_options(
            "alpha beta gamma",
            60.0,
            mono,
            WrapOptions {
                mode: WrapMode::Word,
                max_lines: Some(1),
                ellipsis: true,
            },
        );
        assert_eq!(ellipsized.len(), 1);
        assert_eq!(ellipsized[0].text, "alpha…");
        assert!(mono(&ellipsized[0].text) <= 60.0);
        assert_eq!(ellipsized[0].start, 0);
    }

    #[test]
    fn soft_hyphen_creates_a_uax14_break_opportunity() {
        let out = wrap("hy\u{00ad}phen", 45.0, mono);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "hy-", "断行点必须显示可见连字符");
        assert_eq!(out[1].text, "phen");
        assert_eq!(out[1].start, 4, "下一行 start 指向 soft hyphen 之后");
    }

    #[test]
    fn soft_hyphen_stays_invisible_when_no_break_happens() {
        let out = wrap("hy\u{00ad}phen", 200.0, mono);
        assert_eq!(texts(&out), vec!["hyphen"]);
        assert_eq!(out[0].start, 0);
    }

    #[test]
    fn soft_hyphen_break_accounts_for_visible_hyphen_width() {
        // 每字符 10px；`hy-` = 30px、`phen` = 40px。宽度 40 时两行都应放得下；
        // 若测量把 U+00AD 当成免费字符，断行候选会与实际绘制宽度脱节。
        let out = wrap("hy\u{00ad}phen", 40.0, mono);
        assert_eq!(texts(&out), vec!["hy-", "phen"]);
        assert!(mono(&out[0].text) <= 40.0);
    }

    #[test]
    fn soft_hyphen_before_paragraph_separators_never_adds_a_visible_hyphen() {
        for separator in [
            "\n", "\r\n", "\r", "\u{001C}", "\u{001D}", "\u{001E}", "\u{0085}", "\u{2028}",
            "\u{2029}",
        ] {
            let text = format!("hy\u{00AD}{separator}next");
            let out = wrap(&text, 200.0, mono);
            assert_eq!(
                texts(&out),
                vec!["hy", "next"],
                "分隔符 {separator:?} 前的 U+00AD 不得显示为连字符"
            );
        }
    }

    #[test]
    fn leading_spaces_are_preserved_when_they_fit_with_content() {
        for mode in [WrapMode::Word, WrapMode::Character] {
            let out = wrap_with_options(
                "  abc",
                100.0,
                mono,
                WrapOptions {
                    mode,
                    ..WrapOptions::default()
                },
            );
            assert_eq!(texts(&out), vec!["  abc"], "mode={mode:?}");
            assert_eq!(out[0].start, 0, "mode={mode:?}");
        }
    }

    #[test]
    fn narrow_leading_spaces_do_not_create_empty_lines() {
        for mode in [WrapMode::Word, WrapMode::Character] {
            let out = wrap_with_options(
                "  abc",
                20.0,
                mono,
                WrapOptions {
                    mode,
                    ..WrapOptions::default()
                },
            );
            assert!(
                out.iter().all(|line| !line.text.is_empty()),
                "mode={mode:?} 不应生成空行：{out:?}"
            );
            assert_eq!(
                texts(&out).concat(),
                "abc",
                "mode={mode:?} 只裁掉无法与内容一起容纳的前导空格"
            );
            assert_eq!(out[0].start, 2, "mode={mode:?}");
        }
    }

    #[test]
    fn whitespace_only_paragraphs_own_one_empty_line_in_every_mode() {
        for mode in [WrapMode::Word, WrapMode::Character, WrapMode::NoWrap] {
            let out = wrap_with_options(
                " \t\u{3000}",
                50.0,
                mono,
                WrapOptions {
                    mode,
                    ..WrapOptions::default()
                },
            );
            assert_eq!(out.len(), 1, "mode={mode:?}");
            assert_eq!(out[0].text, "", "mode={mode:?}");
        }
    }

    #[test]
    fn trailing_unicode_whitespace_is_trimmed_in_every_mode() {
        for mode in [WrapMode::Word, WrapMode::Character, WrapMode::NoWrap] {
            let out = wrap_with_options(
                "abc\u{3000}\u{00a0} ",
                100.0,
                mono,
                WrapOptions {
                    mode,
                    ..WrapOptions::default()
                },
            );
            assert_eq!(texts(&out), vec!["abc"], "mode={mode:?}");
        }
    }

    #[test]
    fn character_mode_respects_cjk_kinsoku() {
        for text in ["中文，中文", "中《文", "「你好」"] {
            let out = wrap_with_options(
                text,
                20.0,
                mono,
                WrapOptions {
                    mode: WrapMode::Character,
                    ..WrapOptions::default()
                },
            );
            assert!(
                out.iter()
                    .all(|line| !line_starts_forbidden(line.text.trim_start())),
                "{text:?} 在 Character 模式把收尾标点放到行首：{out:?}"
            );
            assert!(
                out.iter()
                    .all(|line| !line_ends_forbidden(line.text.trim_end())),
                "{text:?} 在 Character 模式把开启标点留到行尾：{out:?}"
            );
            let joined: String = out.iter().map(|line| line.text.as_str()).collect();
            assert_eq!(joined, text, "{text:?} 的 Character 折行必须无损");
        }
    }

    #[test]
    fn kinsoku_skips_intervening_whitespace() {
        let out = wrap("中 ，中", 24.0, mono);
        assert_eq!(texts(&out), vec!["中 ，", "中"]);
        assert!(
            out.iter()
                .all(|line| !line_starts_forbidden(line.text.trim_start())),
            "跳过空白后仍不得把收尾标点放到行首：{out:?}"
        );
    }
}
