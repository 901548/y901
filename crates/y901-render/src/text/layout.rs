//! 复杂文本的**行内排版**：把一段文字变成"要画哪些字形、画在哪、推进多少"。
//!
//! ## 什么时候走这里
//!
//! 只在这段文字**真的需要 shaping**时：[`needs_shaping`] 判定含阿拉伯/希伯来/印度语系
//! 或组合记号。纯 ASCII、纯 CJK 继续走原来的逐字符 cell 路径 ——
//! 这样"加 shaping"不会一次性改动所有应用的排版结果（避免整站重排和基线全红）。
//!
//! ## 与 cell 契约的关系
//!
//! shaping 之后行宽不再等于"字符数 × 格宽"，但**行高与 baseline 仍由 `cell_metrics_for`
//! 决定**：格契约管的是行盒子，不是字形位置。
//!
//! ## 这里不做折行
//!
//! 折行是布局层的事（需要可用宽度）。本模块只排一行，调用方自己决定在哪断。

use unicode_script::{Script, UnicodeScript};
#[cfg(feature = "shaping")]
use y901_ui::TextDirection;

use super::{ShapedGlyph, ShapedRun};

/// 一行的 shaped 布局结果。
#[derive(Clone, Debug, Default)]
pub struct ShapedLayout {
    /// 已按视觉顺序定位的字形。
    pub glyphs: Vec<LaidGlyph>,
    /// 整行推进宽度。
    pub width: f32,
    /// 逻辑字节偏移 → 行内光标 X（按字节升序，含 `0` 与文本末尾）。
    ///
    /// bidi 行的 X 不随逻辑偏移单调变化，因此反查必须线性扫描，
    /// 不能对这个表做二分。
    pub carets: Vec<CaretStop>,
}

/// shaped 布局中的一个光标停靠点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretStop {
    /// 逻辑字节偏移（grapheme cluster 边界）。
    pub byte: usize,
    /// 相对行首的 X 坐标。
    pub x: f32,
}

impl ShapedLayout {
    /// 逻辑字节偏移对应的光标 X。
    ///
    /// 偏移落在 cluster 内部时取前一个停靠点（与 `TextBuffer` 的向下吸附一致）；
    /// 偏移超出末尾时取最后一个停靠点。
    pub fn caret_x(&self, byte: usize) -> f32 {
        if self.carets.is_empty() {
            return if byte == 0 { 0.0 } else { self.width };
        }
        match self.carets.binary_search_by_key(&byte, |c| c.byte) {
            Ok(i) => self.carets[i].x,
            Err(0) => self.carets[0].x,
            Err(i) => self.carets[i - 1].x,
        }
    }

    /// 行内 X 反推最近的逻辑字节偏移。
    ///
    /// bidi 文本里同一段视觉位置可能对应多个逻辑边界，这里按逻辑顺序
    /// 扫描并在距离相同时保留更早的边界（稳定、可预测）。
    pub fn caret_offset(&self, x: f32) -> usize {
        let mut best = self.carets.first().map_or(0, |c| c.byte);
        let mut best_dist = f32::INFINITY;
        for caret in &self.carets {
            let dist = (x - caret.x).abs();
            if dist < best_dist {
                best = caret.byte;
                best_dist = dist;
            }
        }
        best
    }
}

/// 一个已定位、可直接绘制的字形。
#[derive(Clone, Copy, Debug)]
pub struct LaidGlyph {
    /// 字体面序号（回退链用，当前恒 0）。
    pub face: u16,
    /// 字形 id。
    pub glyph: u32,
    /// 相对行首原点的 x 偏移（像素，已含 shaping 的 kerning/连字位移）。
    pub x: f32,
    /// 相对基线的 y 偏移（像素，正 = 向下）。
    pub y: f32,
    /// 该字形对应的**源字符**字节偏移（光标/选区映射用）。
    pub cluster: usize,
}

/// 这一行是否需要 shaping。
///
/// 判定规则：出现**复杂脚本**（阿拉伯、希伯来、印度语系、泰文等）、**组合记号**
/// （含 Combining Diacritical Marks Supplement 与 Variation Selectors Supplement）、
/// **Hangul conjoining Jamo 邻接**，或必须按 grapheme cluster 整体处理的 emoji 序列
/// 即为真。区域指示符、肤色修饰符和 emoji tag 即使没有 ZWJ/VS，也会组成一个多码点簇；
/// 漏判会让绘制退回逐字符 cell 路径，从而绕过整簇选面。
///
/// 拉丁/CJK 返回 `false`，继续走 cell 路径（同等宽契约一致，也不会扰动既有像素基线）。
pub fn needs_shaping(text: &str) -> bool {
    if y901_ui::cluster::has_hangul_conjoining_sequence(text) {
        return true;
    }
    text.chars().any(|ch| {
        if crate::text::is_combining_mark_char(ch) {
            return true;
        }
        let c = ch as u32;
        if matches!(
            c,
            0x1F1E6..=0x1F1FF // regional indicators (flags)
                | 0x1F3FB..=0x1F3FF // emoji skin-tone modifiers
                | 0xE0020..=0xE007F // emoji tag characters
                | 0x20E3 // combining enclosing keycap
        ) {
            return true;
        }
        matches!(
            ch.script(),
            Script::Arabic
                | Script::Hebrew
                | Script::Syriac
                | Script::Thaana
                | Script::Nko
                | Script::Devanagari
                | Script::Bengali
                | Script::Gurmukhi
                | Script::Gujarati
                | Script::Oriya
                | Script::Tamil
                | Script::Telugu
                | Script::Kannada
                | Script::Malayalam
                | Script::Sinhala
                | Script::Thai
                | Script::Lao
                | Script::Tibetan
                | Script::Myanmar
                | Script::Khmer
        )
    })
}

/// 一段**同字体面**的连续文字（字节区间）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceSegment {
    /// 出图的字体面；`0` = 主字体（含"整条链都没有该字形"的情况）。
    pub face: u16,
    /// 在原始字符串里的字节区间。
    pub range: std::ops::Range<usize>,
}

/// 按 grapheme cluster 切出非空字节区间。
///
/// 使用文本层统一的 cluster 规则；这里额外去掉空区间，调用方可以直接
/// 用 `&text[range]` 取到完整的一个字素簇。
fn cluster_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    super::cluster_boundaries(text)
        .windows(2)
        .map(|pair| pair[0]..pair[1])
        .collect()
}

/// 一个 cluster 的 face 由 cluster-aware 选面器决定；`None` 归主面 0。
fn cluster_face(
    text: &str,
    range: &std::ops::Range<usize>,
    face_of_cluster: &impl Fn(&str) -> Option<u16>,
) -> u16 {
    face_of_cluster(&text[range.clone()]).unwrap_or(0)
}

/// 把一段文字按**字体面**切成连续段，切点只落在 grapheme cluster 边界。
///
/// `face_of_cluster` 收到的是**完整 cluster 字符串**，因此引擎可以在同一个面内
/// 同时检查基字与组合记号/emoji 修饰符的覆盖情况；整簇只会产生一个 face。
/// 这避免了“基字在主面、记号只在回退面”时逐字符选面、把一簇拆成多个 run。
///
/// `face_of_cluster` 返回 `None` 的 cluster 归到 face 0（主字体）：由它去画 .notdef，
/// 比塞给回退面更符合"主字体说了算"。
///
/// 相邻同面 cluster 合并成一段，因此纯文本只会产生一段（调用方不用特判）。
pub fn face_segments_by_cluster(
    text: &str,
    face_of_cluster: impl Fn(&str) -> Option<u16>,
) -> Vec<FaceSegment> {
    let mut out: Vec<FaceSegment> = Vec::new();
    for range in cluster_ranges(text) {
        let face = cluster_face(text, &range, &face_of_cluster);
        match out.last_mut() {
            Some(seg) if seg.face == face => seg.range.end = range.end,
            _ => out.push(FaceSegment { face, range }),
        }
    }
    out
}

/// **兼容旧调用方**的 char-level 版本：每个 cluster 只问首字符的 face。
///
/// 新代码若需要“基字 + 记号同面”的语义，请使用 [`face_segments_by_cluster`]。
pub fn face_segments(text: &str, face_of: impl Fn(char) -> Option<u16>) -> Vec<FaceSegment> {
    face_segments_by_cluster(text, |cluster| cluster.chars().next().and_then(&face_of))
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShapingItem {
    range: std::ops::Range<usize>,
    face: u16,
    script: Script,
}

#[cfg(feature = "shaping")]
fn is_specific_script(script: Script) -> bool {
    !matches!(script, Script::Common | Script::Inherited | Script::Unknown)
}

#[cfg(feature = "shaping")]
fn shaping_items(
    text: &str,
    base: usize,
    face_of_cluster: &impl Fn(&str) -> Option<u16>,
) -> Vec<ShapingItem> {
    let chars: Vec<(usize, usize, Script)> = text
        .char_indices()
        .map(|(start, ch)| (start, ch.len_utf8(), ch.script()))
        .collect();
    let mut next_strong = vec![None; chars.len()];
    let mut next = None;
    for (i, (_, _, raw)) in chars.iter().enumerate().rev() {
        if is_specific_script(*raw) {
            next = Some(*raw);
        }
        next_strong[i] = next;
    }

    // 先保留现有"最近的强脚本"解析，让 Common/Inherited 字符（空格、组合记号、
    // ZWJ 等）仍继承正确的 bidi shaping 上下文。
    let mut resolved = Vec::with_capacity(chars.len());
    let mut previous_strong = None;
    for (i, (_, _, raw)) in chars.iter().enumerate() {
        let script = if is_specific_script(*raw) {
            previous_strong = Some(*raw);
            *raw
        } else {
            previous_strong.or(next_strong[i]).unwrap_or(Script::Common)
        };
        resolved.push(script);
    }

    // 关键：面只按 cluster 选一次。选面器拿到完整 cluster，能检查基字、组合记号
    // 与 emoji 修饰符是否由同一个 face 覆盖；不能在簇内部逐字选面后切开 run。
    let mut out: Vec<ShapingItem> = Vec::new();
    let mut first_char = 0usize;
    for range in cluster_ranges(text) {
        while first_char < chars.len() && chars[first_char].0 < range.start {
            first_char += 1;
        }
        if first_char >= chars.len() {
            break;
        }
        let mut last_char = first_char;
        while last_char + 1 < chars.len() && chars[last_char + 1].0 < range.end {
            last_char += 1;
        }

        let face = cluster_face(text, &range, face_of_cluster);
        let script = if is_specific_script(chars[first_char].2) {
            chars[first_char].2
        } else {
            (first_char..=last_char)
                .map(|i| chars[i].2)
                .find(|script| is_specific_script(*script))
                .unwrap_or(resolved[first_char])
        };
        let start = base + range.start;
        let end = base + range.end;
        match out.last_mut() {
            Some(last) if last.face == face && last.script == script => {
                last.range.end = end;
            }
            _ => out.push(ShapingItem {
                range: start..end,
                face,
                script,
            }),
        }
        first_char = last_char + 1;
    }
    out
}

/// 一个已经平移到行内绝对 X 的视觉 run。
///
/// rustybuzz 对 RTL run 也会把 glyph 序列反转成视觉顺序；
/// [`shape_text_by_cluster`] 则在 RTL visual run 内反转“脚本/字体面子 run”的
/// 顺序。到这里不能再经过 [`place_run`] 的 RTL 基座翻转，否则会形成第二次反转。
/// 这里只做平移。
#[cfg(feature = "shaping")]
struct PlacedRun {
    range: std::ops::Range<usize>,
    rtl: bool,
    origin_x: f32,
    width: f32,
    glyphs: Vec<LaidGlyph>,
}

#[cfg(feature = "shaping")]
fn place_visual_run(run: ShapedRun, origin_x: f32) -> PlacedRun {
    PlacedRun {
        range: run.range,
        rtl: run.rtl,
        origin_x,
        width: run.width,
        glyphs: run
            .glyphs
            .into_iter()
            .map(|glyph| LaidGlyph {
                face: glyph.key.face,
                glyph: glyph.key.glyph,
                x: origin_x + glyph.x,
                y: glyph.y,
                cluster: glyph.cluster,
            })
            .collect(),
    }
}

/// 计算一个逻辑偏移在所属视觉 run 内的光标 X。
///
/// 对 `byte < run.range.end` 的边界，`b` 是**下一个逻辑字符**的起点：
/// - LTR：光标在该字符字形的左边缘；
/// - RTL：光标在该字符字形的右边缘（其逻辑起点位于视觉右端）。
///
/// `at_end = true` 表示文本末尾（没有下一个字符），此时 LTR 取 run 右边缘，
/// RTL 取 run 左边缘。
#[cfg(feature = "shaping")]
fn caret_in_run(run: &PlacedRun, byte: usize, at_end: bool) -> f32 {
    #[cfg(all(test, feature = "shaping"))]
    CARET_RUN_PROBES.with(|probes| probes.set(probes.get() + 1));

    if run.rtl {
        if byte <= run.range.start {
            return run.origin_x + run.width;
        }
        let index = run.glyphs.partition_point(|glyph| glyph.cluster >= byte);
        run.glyphs.get(index).map_or(run.origin_x, |glyph| glyph.x)
    } else if at_end || byte >= run.range.end {
        run.origin_x + run.width
    } else {
        let index = run.glyphs.partition_point(|glyph| glyph.cluster < byte);
        run.glyphs
            .get(index)
            .map_or(run.origin_x + run.width, |glyph| glyph.x)
    }
}

#[cfg(all(test, feature = "shaping"))]
std::thread_local! {
    static CARET_RUN_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, feature = "shaping"))]
fn reset_caret_run_probes() {
    CARET_RUN_PROBES.with(|probes| probes.set(0));
}

#[cfg(all(test, feature = "shaping"))]
fn caret_run_probe_count() -> usize {
    CARET_RUN_PROBES.with(std::cell::Cell::get)
}

/// 为整行 shaped 布局生成逻辑偏移光标表。
#[cfg(feature = "shaping")]
fn caret_stops(text: &str, runs: &[PlacedRun], width: f32) -> Vec<CaretStop> {
    // Runs are in visual order, but their logical ranges are not necessarily
    // sorted (an RTL paragraph reverses the visual order). Sort only the run
    // indices once, then use an interval binary search instead of scanning
    // every run for every cluster boundary.
    let mut ordered_runs: Vec<usize> = (0..runs.len()).collect();
    ordered_runs.sort_unstable_by_key(|&index| runs[index].range.start);
    let end_run = ordered_runs
        .iter()
        .copied()
        .find(|&index| runs[index].range.end == text.len());
    let mut stops = Vec::new();
    for byte in y901_ui::cluster_boundaries(text) {
        let x = if byte == text.len() {
            end_run.map_or(width, |index| caret_in_run(&runs[index], byte, true))
        } else {
            let upper = ordered_runs.partition_point(|&index| runs[index].range.start <= byte);
            let run = upper.checked_sub(1).and_then(|position| {
                let index = ordered_runs[position];
                (byte < runs[index].range.end).then_some(&runs[index])
            });
            run.map_or(0.0, |run| caret_in_run(run, byte, false))
        };
        stops.push(CaretStop { byte, x });
    }
    stops
}

/// 把整行文字按 Bidi 方向、脚本与字体面切分，并完成 shaping 与视觉定位。
///
/// `face_of_cluster` 收到完整 grapheme cluster；引擎可据此为整簇选择第一个同时
/// 覆盖基字与可见记号的 face。Soft、GPU 与文本度量应优先使用本入口。
///
/// 每个子 run 都继承所属 Bidi run 的方向与段落上下文，不再由 shaper 对子串
/// 重新猜测属性。
#[cfg(feature = "shaping")]
pub fn shape_text_by_cluster<'a>(
    text: &str,
    px: f32,
    face_of_cluster: impl Fn(&str) -> Option<u16>,
    font_data_for: impl Fn(u16) -> Option<&'a [u8]>,
) -> Option<ShapedLayout> {
    shape_text_by_cluster_with_direction(
        text,
        px,
        TextDirection::Auto,
        face_of_cluster,
        font_data_for,
    )
}

/// 按显式基础方向完成整行 shaping。
///
/// 与 [`shape_text_by_cluster`] 的区别只有 Bidi base direction：显式
/// [`TextDirection::Rtl`] 会让纯中性标点也进入 RTL shaping，而不是被
/// 调用方按“无复杂脚本”退回普通 LTR 绘制。
#[cfg(feature = "shaping")]
pub fn shape_text_by_cluster_with_direction<'a>(
    text: &str,
    px: f32,
    direction: TextDirection,
    face_of_cluster: impl Fn(&str) -> Option<u16>,
    font_data_for: impl Fn(u16) -> Option<&'a [u8]>,
) -> Option<ShapedLayout> {
    let mut placed_runs = Vec::new();
    let mut pen = 0.0f32;
    for visual in super::visual_runs_with_base(text, direction) {
        let slice = &text[visual.range.clone()];
        let mut runs = Vec::new();
        for item in shaping_items(slice, visual.range.start, &face_of_cluster) {
            let data = font_data_for(item.face)?;
            let mut run = super::shape_run_with_context(
                data,
                &text[item.range.clone()],
                px,
                item.face,
                super::ShapeContext {
                    rtl: visual.rtl,
                    script: item.script,
                },
            )
            .ok()?;
            run.range = item.range.clone();
            for glyph in &mut run.glyphs {
                glyph.cluster += item.range.start;
            }
            runs.push(run);
        }
        // `visual.range` 仍是逻辑区间，`shaping_items` 也按逻辑顺序切分；RTL 时
        // 只反转子 run。每个子 run 内部已由 rustybuzz 按视觉左→右输出，
        // 不能再反转 glyph 序列。
        if visual.rtl {
            runs.reverse();
        }
        for run in runs {
            let origin_x = pen;
            pen += run.width;
            placed_runs.push(place_visual_run(run, origin_x));
        }
    }
    let carets = caret_stops(text, &placed_runs, pen);
    // Reuse the glyph storage allocated by the visual runs. The caret table
    // only needs immutable access above, so the final flatten can move the
    // glyphs instead of copying the whole line one more time.
    let glyphs = placed_runs.into_iter().flat_map(|run| run.glyphs).collect();
    Some(ShapedLayout {
        glyphs,
        width: pen,
        carets,
    })
}

/// **兼容旧调用方**的 char-level shaped 入口：每个 cluster 只问首字符的 face。
///
/// 需要“基字 + 组合记号同 face”的语义时，请改用 [`shape_text_by_cluster`]。
#[cfg(feature = "shaping")]
pub fn shape_text<'a>(
    text: &str,
    px: f32,
    face_of: impl Fn(char) -> Option<u16>,
    font_data_for: impl Fn(u16) -> Option<&'a [u8]>,
) -> Option<ShapedLayout> {
    shape_text_by_cluster(
        text,
        px,
        move |cluster| cluster.chars().next().and_then(&face_of),
        font_data_for,
    )
}

/// 把一段 `ShapedRun` 铺到行上，返回带绝对偏移的字形列表与总宽度。
///
/// `rtl_base` = 段落是 RTL 时的**行右边界** x（RTL 从右往左排）；
/// LTR 传 `0.0` 即可（偏移相对行首）。
///
/// 为什么把布局（而非绘制）单独抽出来：它不碰像素，能在没有图集/没有窗口的情况下单测。
pub fn place_run(run: &ShapedRun, rtl_base: f32) -> (Vec<LaidGlyph>, f32) {
    let mut out = Vec::with_capacity(run.glyphs.len());
    let width = run.width;
    // RTL：整行从右边界往左排，因此每个字形的位置要按"行宽 - 自身偏移"翻过来。
    let flip = if run.rtl { rtl_base - width } else { rtl_base };
    for ShapedGlyph {
        key,
        x,
        y,
        advance: _,
        cluster,
    } in &run.glyphs
    {
        out.push(LaidGlyph {
            face: key.face,
            glyph: key.glyph,
            x: flip + x,
            y: *y,
            cluster: *cluster,
        });
    }
    (out, width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{GlyphKey, ShapedGlyph};

    fn run(glyphs: Vec<(u32, f32, f32, usize)>, rtl: bool, width: f32) -> ShapedRun {
        ShapedRun {
            range: 0..4,
            rtl,
            glyphs: glyphs
                .into_iter()
                .map(|(g, x, y, cluster)| ShapedGlyph {
                    key: GlyphKey::new(0, g),
                    x,
                    y,
                    advance: 8.0,
                    cluster,
                })
                .collect(),
            width,
        }
    }

    #[test]
    fn face_segments_group_consecutive_same_face() {
        // 'a','b' 主字体；'م','ر' 回退面 1；'c' 又回主字体。
        let segs = face_segments("abمرc", |ch| match ch {
            'م' | 'ر' => Some(1),
            _ => Some(0),
        });
        assert_eq!(segs.len(), 3, "应按面切成三段，实得 {segs:?}");
        assert_eq!(segs[0].face, 0);
        assert_eq!(segs[1].face, 1);
        assert_eq!(segs[2].face, 0);
        assert_eq!(&"abمرc"[segs[1].range.clone()], "مر");
    }

    #[test]
    fn unknown_face_chars_go_to_the_primary_font() {
        // face_of 返回 None 的字符归主字体（由它画 .notdef），不塞给回退面。
        let segs = face_segments("a中b", |ch| if ch == '中' { None } else { Some(0) });
        assert_eq!(segs.len(), 1, "全归主字体 → 合并成一段，实得 {segs:?}");
        assert_eq!(segs[0].face, 0);
        assert_eq!(segs[0].range, 0.."a中b".len());
    }

    #[test]
    fn plain_text_is_a_single_segment() {
        let segs = face_segments("hello", |_| Some(0));
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].range, 0..5);
    }

    #[test]
    fn empty_text_has_no_segments() {
        assert!(face_segments("", |_| Some(0)).is_empty());
    }
    #[test]
    fn ascii_does_not_need_shaping() {
        assert!(!needs_shaping("hello world"));
        assert!(!needs_shaping("中文字符")); // CJK 走 cell 契约
        assert!(!needs_shaping(""));
    }

    #[test]
    fn complex_scripts_need_shaping() {
        assert!(needs_shaping("مرحبا"), "阿拉伯语");
        assert!(needs_shaping("שלום"), "希伯来语");
        assert!(needs_shaping("कि"), "天城文");
        assert!(
            needs_shaping("abc مرحبا"),
            "混排里只要有一段复杂脚本就整体走 shaping"
        );
    }

    #[test]
    fn combining_mark_alone_needs_shaping() {
        assert!(
            needs_shaping("e\u{0301}"),
            "组合重音必须 shaping（否则会占一格错位）"
        );
    }

    #[test]
    fn supplemental_marks_need_shaping() {
        assert!(
            needs_shaping("葛\u{E0100}"),
            "VS Supplement 必须触发 shaped 整簇处理"
        );
        assert!(
            needs_shaping("a\u{1DC0}"),
            "Combining Diacritical Marks Supplement 必须触发 shaping"
        );
    }

    #[test]
    fn conjoining_hangul_needs_shaping_but_plain_syllables_do_not() {
        for text in [
            "\u{1100}\u{1161}",
            "\u{1100}\u{1161}\u{11A8}",
            "\u{AC00}\u{11A8}",
            "\u{AC01}\u{11A8}",
        ] {
            assert!(
                needs_shaping(text),
                "Hangul conjoining 序列必须 shaping：{text:?}"
            );
        }
        assert!(
            !needs_shaping("\u{AC00}\u{AC01}"),
            "普通预组合 Hangul 仍走 cell 契约"
        );
        assert!(
            !needs_shaping("\u{1100}\u{11A8}"),
            "非法 L+T 邻接不应触发 shaping"
        );
    }

    #[test]
    fn multi_codepoint_emoji_need_shaping_without_zwj_or_vs() {
        assert!(needs_shaping("👍🏽"), "肤色修饰符必须按整簇 shaping");
        assert!(needs_shaping("🇨🇳"), "区域指示符旗必须按整簇 shaping");
        assert!(
            needs_shaping("\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}"),
            "emoji tag 序列必须按整簇 shaping"
        );
        assert!(needs_shaping("A👍🏽🇨🇳"), "混排中的纯 emoji 簇也不得漏判");
    }

    #[test]
    fn ltr_placement_keeps_shaped_offsets() {
        let r = run(vec![(1, 0.0, 0.0, 0), (2, 8.0, 0.0, 1)], false, 16.0);
        let (laid, width) = place_run(&r, 0.0);
        assert_eq!(width, 16.0);
        assert_eq!(laid.len(), 2);
        assert_eq!((laid[0].x, laid[1].x), (0.0, 8.0));
        assert_eq!(laid[0].glyph, 1);
    }

    #[test]
    fn rtl_placement_starts_from_the_right_edge() {
        // 行右边界 100、行宽 16：整行应落在 x ∈ [84, 100)。
        let r = run(vec![(1, 0.0, 0.0, 0), (2, 8.0, 0.0, 1)], true, 16.0);
        let (laid, _) = place_run(&r, 100.0);
        assert_eq!(laid[0].x, 84.0);
        assert_eq!(laid[1].x, 92.0);
    }

    #[test]
    fn shaped_screen_y_offset_is_preserved() {
        let r = run(vec![(7, 0.0, -2.0, 3)], false, 8.0);
        let (laid, _) = place_run(&r, 0.0);
        assert_eq!(
            laid[0].y, -2.0,
            "shape.rs 已完成字体 Y-up → 屏幕 Y-down 的翻转；布局层不得再翻一次"
        );
        assert_eq!(laid[0].cluster, 3);
    }

    #[test]
    fn empty_run_lays_out_nothing() {
        let (laid, width) = place_run(&ShapedRun::empty(), 50.0);
        assert!(laid.is_empty());
        assert_eq!(width, 0.0);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn script_switches_split_shaping_items_without_common_fragments() {
        let text = "abc مرحبا 中文";
        let items = shaping_items(text, 0, &|_| Some(0));
        assert_eq!(
            items.iter().map(|item| item.script).collect::<Vec<_>>(),
            vec![Script::Latin, Script::Arabic, Script::Han]
        );
        assert_eq!(items[0].range.start, 0);
        assert_eq!(items.last().unwrap().range.end, text.len());
        for pair in items.windows(2) {
            assert_eq!(pair[0].range.end, pair[1].range.start);
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn inherited_marks_stay_with_the_preceding_script() {
        let text = "a\u{0301}ب";
        let items = shaping_items(text, 0, &|_| Some(0));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].script, Script::Latin);
        assert_eq!(items[1].script, Script::Arabic);
        assert_eq!(&text[items[0].range.clone()], "a\u{0301}");
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn combining_mark_uses_cluster_face_for_whole_cluster() {
        let text = "e\u{0301}";
        let items = shaping_items(text, 0, &|cluster| match cluster {
            "e\u{0301}" => Some(1),
            _ => None,
        });
        assert_eq!(items.len(), 1, "组合记号不得把簇切成两个 run：{items:?}");
        assert_eq!(items[0].face, 1, "整簇必须使用同时覆盖基字与记号的面");
        assert_eq!(items[0].range, 0..text.len());
        assert_eq!(items[0].script, Script::Latin);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn variation_selector_uses_cluster_face_for_whole_cluster() {
        let text = "\u{2764}\u{FE0F}";
        let items = shaping_items(text, 0, &|cluster| match cluster {
            "\u{2764}\u{FE0F}" => Some(0),
            _ => None,
        });
        assert_eq!(items.len(), 1, "VS 不得把簇切成两个 run：{items:?}");
        assert_eq!(items[0].face, 0, "VS 不要求 cmap 覆盖，整簇仍走基字面");
        assert_eq!(items[0].range, 0..text.len());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn emoji_zwj_and_modifier_use_cluster_face_for_whole_cluster() {
        let text = "👨‍👩🏽";
        let items = shaping_items(text, 0, &|cluster| match cluster {
            "👨‍👩🏽" => Some(1),
            _ => None,
        });
        assert_eq!(
            items.len(),
            1,
            "emoji ZWJ/修饰符不得把簇切成多个 run：{items:?}"
        );
        assert_eq!(items[0].face, 1, "整簇必须使用引擎选出的同一个面");
        assert_eq!(items[0].range, 0..text.len());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn supplemental_and_hangul_clusters_are_not_split_by_shaping_items() {
        for text in [
            "\u{845B}\u{E0100}",
            "a\u{1DC0}",
            "\u{1100}\u{1161}",
            "\u{1100}\u{1161}\u{11A8}",
            "\u{AC00}\u{11A8}",
            "\u{AC01}\u{11A8}",
        ] {
            let items = shaping_items(text, 0, &|_| Some(0));
            assert_eq!(
                items.len(),
                1,
                "{text:?} 必须作为一个完整 cluster 进入 shaping，实得 {items:?}"
            );
            assert_eq!(items[0].range, 0..text.len());
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn face_change_splits_at_cluster_boundary_only() {
        let text = "e\u{0301}x";
        let items = shaping_items(text, 0, &|cluster| match cluster {
            "e\u{0301}" => Some(0),
            "x" => Some(1),
            _ => None,
        });
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(items[0].range, 0.."e\u{0301}".len());
        assert_eq!(items[1].range, "e\u{0301}".len()..text.len());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn caret_stops_probes_one_run_per_cluster_boundary() {
        let text = "a".repeat(256);
        let runs: Vec<PlacedRun> = (0..text.len())
            .map(|index| PlacedRun {
                range: index..index + 1,
                rtl: false,
                origin_x: index as f32,
                width: 1.0,
                glyphs: vec![LaidGlyph {
                    face: 0,
                    glyph: index as u32,
                    x: index as f32,
                    y: 0.0,
                    cluster: index,
                }],
            })
            .collect();

        reset_caret_run_probes();
        let stops = caret_stops(&text, &runs, text.len() as f32);
        let probes = caret_run_probe_count();

        assert_eq!(stops.len(), text.len() + 1);
        assert!(
            probes <= stops.len() + 1,
            "caret table 不能逐边界扫描所有 run：{} 个边界探测了 {} 次",
            stops.len(),
            probes
        );
    }
}
