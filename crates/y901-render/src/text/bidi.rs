//! 双向文本（Unicode Bidi）：段落方向判定与视觉重排。

use unicode_bidi::{BidiInfo, Level};
use y901_ui::TextDirection;

/// 一个 Bidi 视觉 run，以及 shaping 所需的段落/方向上下文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualRun {
    /// 该 run 在原始字符串里的逻辑字节区间。
    pub range: std::ops::Range<usize>,
    /// 该 run 的视觉方向：`true` = 从右往左。
    pub rtl: bool,
    /// Bidi 解析后的嵌入层级（偶数 = LTR，奇数 = RTL）。
    pub level: u8,
    /// 该 run 所属段落的字节区间。
    pub paragraph: std::ops::Range<usize>,
    /// 所属段落的基础方向。
    pub paragraph_rtl: bool,
}

/// 判定一个段落的**基础方向**：`true` = 从右往左。
///
/// 规则（与 Unicode Bidi 的 P2/P3 一致）：取段落里第一个**强类型**字符
/// （L / R / AL）决定方向；没有强类型字符时按 LTR。
pub fn paragraph_level(text: &str) -> bool {
    let info = BidiInfo::new(text, None);
    info.paragraphs
        .first()
        .map(|p| p.level.is_rtl())
        .unwrap_or(false)
}

/// 把一个段落按视觉顺序重排，返回**逻辑字节下标 → 视觉顺序**的序列。
///
/// 返回值：`Vec<usize>`，`visual[i] = 逻辑字符起始位置`。
/// 纯 LTR 文本返回 `0..n` 的自然顺序；含 RTL 时按 Bidi 算法重排连续段。
///
/// 为什么返回"逻辑下标序列"而不是重排后的字符串：调用方要绘制的是字形，
/// 而字形与逻辑字符的对应关系必须保留（光标、选区、集群都依赖它）。
pub fn reorder_visual(text: &str) -> Vec<usize> {
    let info = BidiInfo::new(text, None);
    if info.paragraphs.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for para in &info.paragraphs {
        // 每个段落独立重排；本模块不做折行，折行后的重排属于布局层。
        let (_levels, runs) = info.visual_runs(para, para.range.clone());
        for range in runs {
            let level = info.levels[range.start];
            let mut idx: Vec<usize> = text[range.clone()]
                .char_indices()
                .map(|(i, _)| range.start + i)
                .collect();
            // 奇数 level = RTL：该 run 内部按视觉顺序反转。
            if level.is_rtl() {
                idx.reverse();
            }
            out.extend(idx);
        }
    }
    out
}

/// 把整段文字按 **Bidi 视觉 run** 切分，并保留每个 run 的段落与层级上下文。
///
/// 与旧实现的区别：**所有段落都会处理**，不再只取 `paragraphs.first()`。
/// 返回值按视觉顺序排列；同一段落的多个 run 已由 Unicode Bidi 排好，
/// 段落之间按逻辑顺序依次拼接。
pub fn visual_runs(text: &str) -> Vec<VisualRun> {
    visual_runs_with_base(text, TextDirection::Auto)
}

/// 按指定基础方向把整段文字切成 Bidi 视觉 run。
///
/// [`TextDirection::Auto`] 与 [`visual_runs`] 完全一致；显式方向直接作为
/// Unicode Bidi 的 paragraph base level，使只含中性标点的片段也能确定
/// 自己的视觉方向与 shaping 上下文。
pub fn visual_runs_with_base(text: &str, direction: TextDirection) -> Vec<VisualRun> {
    if text.is_empty() {
        return Vec::new();
    }
    let base_level = match direction {
        TextDirection::Auto => None,
        TextDirection::Ltr => Some(Level::ltr()),
        TextDirection::Rtl => Some(Level::rtl()),
    };
    let info = BidiInfo::new(text, base_level);
    if info.paragraphs.is_empty() {
        let rtl = direction == TextDirection::Rtl;
        return vec![VisualRun {
            range: 0..text.len(),
            rtl,
            level: u8::from(rtl),
            paragraph: 0..text.len(),
            paragraph_rtl: rtl,
        }];
    }

    let mut out = Vec::new();
    for para in &info.paragraphs {
        let paragraph_rtl = para.level.is_rtl();
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for range in runs {
            if range.is_empty() {
                continue;
            }
            let level = levels.get(range.start).copied().unwrap_or(para.level);
            out.push(VisualRun {
                range,
                rtl: level.is_rtl(),
                level: level.number(),
                paragraph: para.range.clone(),
                paragraph_rtl,
            });
        }
    }
    out
}

/// 把一段文字按 **Bidi 视觉 run** 切分，返回 `(字节区间, 是否 RTL)`，**已按视觉顺序排列**。
///
/// 用途：shaping 之前必须先按方向切段 —— 一段里既有 LTR 又有 RTL 时，
/// 整段交给 shaper 会把它们按同一方向排（`"hello שלום"` 会把希伯来段当成拉丁段排），
/// 跨段的视觉顺序也无从体现。`unicode_bidi` 的 `visual_runs` 正好给出这个切分。
///
/// 返回的区间在**逻辑**上连续且互不重叠；顺序就是视觉顺序（从左到右）。
pub fn visual_runs_of(text: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    visual_runs(text)
        .into_iter()
        .map(|run| (run.range, run.rtl))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_ltr_is_left_to_right() {
        let text = "abc";
        assert!(!paragraph_level(text));
        let visual = reorder_visual(text);
        assert_eq!(visual, vec![0, 1, 2], "纯 LTR 顺序不变");
    }

    #[test]
    fn hebrew_paragraph_is_rtl() {
        // "שלום" = hello
        let text = "שלום";
        assert!(paragraph_level(text), "希伯来语段落应为 RTL");
    }

    #[test]
    fn arabic_paragraph_is_rtl() {
        // "مرحبا" = hello
        assert!(paragraph_level("مرحبا"), "阿拉伯语段落应为 RTL");
    }

    #[test]
    fn mixed_paragraph_takes_first_strong_direction() {
        // 以英文开头、含希伯来语 → 段落仍是 LTR
        assert!(!paragraph_level("hello שלום"));
        // 以希伯来语开头 → RTL
        assert!(paragraph_level("שלום hello"));
    }

    #[test]
    fn rtl_run_is_reversed_in_visual_order() {
        let text = "שלום";
        let visual = reorder_visual(text);
        assert_eq!(visual.len(), 4, "4 个希伯来字符");
        // 视觉顺序应是逻辑顺序的反转
        let mut expected: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        expected.reverse();
        assert_eq!(visual, expected, "RTL run 内部按视觉顺序反转");
    }

    #[test]
    fn visual_runs_split_mixed_directions_in_visual_order() {
        let text = "hello שלום";
        let runs = visual_runs_of(text);
        assert!(runs.len() >= 2, "混排应至少切成两段，实际 {runs:?}");
        // 视觉顺序：拉丁在前、希伯来在后
        assert!(!runs[0].1, "第一段应是 LTR：{runs:?}");
        assert!(runs.last().unwrap().1, "最后一段应是 RTL：{runs:?}");
        // 区间必须覆盖整串且不重叠
        let mut pos = 0usize;
        let mut logical: Vec<_> = runs.iter().map(|(r, _)| r.clone()).collect();
        logical.sort_by_key(|r| r.start);
        for r in &logical {
            assert_eq!(r.start, pos, "区间应连续覆盖：{logical:?}");
            pos = r.end;
        }
        assert_eq!(pos, text.len(), "区间应覆盖到末尾");
    }

    #[test]
    fn pure_rtl_is_one_rtl_run() {
        let runs = visual_runs_of("שלום");
        assert_eq!(runs.len(), 1, "单方向应只有一段：{runs:?}");
        assert!(runs[0].1, "应为 RTL");
    }

    #[test]
    fn empty_text_has_no_visual_order() {
        assert!(!paragraph_level(""));
        assert!(reorder_visual("").is_empty());
    }

    #[test]
    fn digits_inside_rtl_keep_ltr_order() {
        // 数字是弱类型：在 RTL 段落里仍按 LTR 显示（Bidi 的 EN 规则）。
        let text = "שלום 123";
        let visual = reorder_visual(text);
        // 取出数字在视觉序列里的相对顺序：1,2,3 应保持递增
        let digits: Vec<usize> = visual
            .iter()
            .copied()
            .filter(|i| text[*i..].starts_with(['1', '2', '3']))
            .collect();
        let positions: Vec<usize> = digits
            .iter()
            .map(|i| text[*i..].chars().next().unwrap().to_digit(10).unwrap() as usize)
            .collect();
        assert_eq!(positions, vec![1, 2, 3], "数字在视觉顺序里保持 123");
    }

    #[test]
    fn visual_runs_keep_every_paragraph_and_its_base_direction() {
        let text = "hello\nשלום";
        let runs = visual_runs(text);
        assert!(
            runs.iter().any(|run| !run.paragraph_rtl),
            "第一段应是 LTR：{runs:?}"
        );
        assert!(
            runs.iter()
                .any(|run| run.paragraph_rtl && run.range.start >= "hello\n".len()),
            "第二段应独立判为 RTL，不能被第一段吞掉：{runs:?}"
        );
        assert_eq!(
            runs.iter().map(|run| run.range.end).max(),
            Some(text.len()),
            "所有段落都必须进入视觉 run 序列"
        );
        assert_eq!(
            reorder_visual(text).len(),
            text.chars().count(),
            "重排序列应覆盖所有段落"
        );
    }
}
