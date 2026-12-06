//! 字形集群（cluster）与光标映射。
//!
//! shaping 之后"一个字形"可能对应"多个字符"（连字、印度语系音节），
//! 反之亦然（一个字符拆成多个字形）。因此**光标不能按字形数走**，必须按集群。
//!
//! 集群规则的**单一事实来源**是 `y901_ui::cluster`。这里只转发，避免渲染层
//! 与编辑层对同一段文本给出不同边界。

/// 字节偏移处的**集群边界**列表（升序，含 0 与文本长度）。
///
/// 具体规则见 [`y901_ui::cluster::cluster_boundaries`]；本层不再维护第二套近似实现。
pub use y901_ui::cluster::cluster_boundaries;

/// 组合记号判定；与本模块一样直接复用 UI 的单一事实来源。
pub use y901_ui::cluster::is_combining_mark;

/// 视觉位置（集群序号）→ 逻辑字节偏移。
pub fn visual_to_logical(text: &str, cluster_index: usize) -> usize {
    let bounds = cluster_boundaries(text);
    match bounds.get(cluster_index) {
        Some(v) => *v,
        None => text.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_ui_ascii_boundaries() {
        assert_eq!(
            cluster_boundaries("hello world"),
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
        );
    }

    #[test]
    fn forwards_ui_arabic_letter_boundaries() {
        // UI 的编辑契约是"每个阿拉伯字母一簇"，render 必须使用同一结果。
        let text = "مرحبا";
        assert_eq!(cluster_boundaries(text), y901_ui::cluster_boundaries(text));
        assert_eq!(cluster_boundaries(text).len(), 6);
    }

    #[test]
    fn forwards_ui_devanagari_boundaries() {
        let text = "कि";
        assert_eq!(cluster_boundaries(text), vec![0, text.len()]);
    }

    #[test]
    fn forwards_ui_modern_emoji_boundaries() {
        for text in [
            "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
            "\u{1F1E8}\u{1F1F3}",
            "1\u{FE0F}\u{20E3}",
        ] {
            assert_eq!(
                cluster_boundaries(text),
                vec![0, text.len()],
                "render 与 UI 必须使用同一 cluster 语义：{text:?}"
            );
        }
    }

    #[test]
    fn visual_to_logical_clamps_past_the_end() {
        let text = "abc";
        assert_eq!(visual_to_logical(text, 0), 0);
        assert_eq!(visual_to_logical(text, 999), text.len());
    }

    #[test]
    fn empty_text_has_one_boundary() {
        assert_eq!(cluster_boundaries(""), vec![0]);
    }
}
