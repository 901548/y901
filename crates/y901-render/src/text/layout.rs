//! 复杂文本的**行内排版**：把一段文字变成"要画哪些字形、画在哪、推进多少"。
//!
//! ## 什么时候走这里
//!
//! 只在这段文字**真的需要 shaping**时：[`needs_shaping`] 判定含复杂脚本
//! （连接型、Brahmic/东南亚、希伯来等）、RTL 脚本或组合记号。纯 ASCII、纯 CJK
//! 继续走原来的逐字符 cell 路径 ——
//! 这样"加 shaping"不会一次性改动所有应用的排版结果（避免整站重排和基线全红）。
//!
//! ## 与 cell 契约的关系
//!
//! shaping 之后行宽不再等于"字符数 × 格宽"。默认/legacy cell 路径的行高与
//! baseline 仍由 `cell_metrics_for` 决定；启用 Typography 行盒或真实多 face
//! 度量时，则由 `TextMetrics::font_metrics` / `line_font_metrics` 提供
//! ascent、descent 与 primary line gap，shaping 本身只负责字形选择与行内定位。
//!
//! ## 这里不做折行
//!
//! 折行是布局层的事（需要可用宽度）。本模块只排一行，调用方自己决定在哪断。

#[cfg(feature = "shaping")]
use std::collections::BTreeMap;
#[cfg(feature = "shaping")]
use std::sync::Arc;
#[cfg(feature = "shaping")]
use unicode_script::Script;
use unicode_script::UnicodeScript;
#[cfg(feature = "shaping")]
use y901_ui::TextDirection;

#[cfg(feature = "shaping")]
use super::diagnostics::MissingGlyphDiagnosticSink;
#[cfg(feature = "shaping")]
pub use super::diagnostics::{
    AssociationCompleteness, FragmentId, GlyphEvidenceId, MissingGlyphDiagnostic,
    MissingGlyphReason, OwnershipCompleteness, SourceRange, MAX_MISSING_GLYPH_DIAGNOSTICS,
};
#[cfg(feature = "shaping")]
use super::mapping::{
    validate_shaped_layout, GraphemeAssociationCompleteness, MappedLayout, MappedLayoutFailure,
    MappedLayoutFailureReason, OwnershipAccountingCompleteness, ShapedFragmentEvidence,
    ShapedGlyphEvidence, ShapedItemEvidence, SourcePartitionCompleteness,
    ValidOwnershipAvailability,
};
#[cfg(feature = "shaping")]
use super::ShapingFace;
use super::{ShapedGlyph, ShapedRun};
#[cfg(feature = "shaping")]
use crate::backend_font::ResolvedFaceId;
#[cfg(feature = "shaping")]
use crate::font::{ClusterCoverage, ClusterResolution};

#[cfg(all(test, feature = "shaping"))]
mod acceptance;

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

/// shaping 结果及其本次布局的结构化缺字诊断。
#[cfg(feature = "shaping")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct ShapedLayoutReport {
    /// 既有 shaped 布局结果。
    pub layout: ShapedLayout,
    /// 本次 layout 内去重并受上限约束的缺字诊断。
    pub diagnostics: Vec<MissingGlyphDiagnostic>,
    /// 因诊断数量或 payload 上限而未被保留的诊断事件数；0 表示未截断。
    ///
    /// 达到上限后不维护无界去重表，因此这是事件计数；已保留身份仍可去重
    /// 合并。正常布局不会因此失败。
    pub diagnostics_dropped: usize,
    /// 输入 glyph ownership ledger 的证据完整度。
    pub ownership_completeness: OwnershipCompleteness,
    /// cluster 到全局 grapheme association 的证据完整度。
    pub association_completeness: AssociationCompleteness,
    /// 与本次 `MappedLayout` 同源的公共、只读、layout-local 映射报告。
    ///
    /// `None` 仅出现在没有完整 Typography mapping evidence 的兼容路径；
    /// 新路径应由 SoftBackend 缓存并以 `Arc` 共享同一份报告。
    pub report: Option<Arc<y901_ui::TextLayoutReport>>,
}

/// 调用方已经完成 Bidi 解析的一个视觉 run。
///
/// 生产控件在段落级解析 Bidi 后再按行切片，因此不能把行子串重新交给
/// `BidiInfo` 猜测方向。该类型把这个解析结果直接交给 shaping 层，使整行
/// 共享同一份全局 grapheme partition。
#[cfg(feature = "shaping")]
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ShapingRun {
    /// 行内 UTF-8 字节区间（逻辑区间，视觉顺序由 `runs` 数组顺序决定）。
    pub range: std::ops::Range<usize>,
    /// 该 run 是否为 RTL。
    pub rtl: bool,
}

/// 某个视觉 run 的停靠点（用于编辑控件做视觉左右移动）。
#[cfg(feature = "shaping")]
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedRunCaretStop {
    /// 该停靠点所属视觉 run 在输入 `runs` 中的下标。
    pub run_index: usize,
    /// 行内逻辑字节偏移。
    pub byte: usize,
    /// 行内视觉 X。
    pub x: f32,
}

/// 带视觉停靠点的 shaped 布局结果。
#[cfg(feature = "shaping")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct ShapedRunsReport {
    /// 既有 shaped 布局结果。
    pub layout: ShapedLayout,
    /// 本次 layout 内去重并受上限约束的缺字诊断。
    pub diagnostics: Vec<MissingGlyphDiagnostic>,
    /// 因诊断数量或 payload 上限而未被保留的诊断事件数；0 表示未截断。
    ///
    /// 达到上限后不维护无界去重表，因此这是事件计数；已保留身份仍可去重
    /// 合并。正常布局不会因此失败。
    pub diagnostics_dropped: usize,
    /// 输入 glyph ownership ledger 的证据完整度。
    pub ownership_completeness: OwnershipCompleteness,
    /// cluster 到全局 grapheme association 的证据完整度。
    pub association_completeness: AssociationCompleteness,
    /// 每个视觉 run 自己的 caret 停靠点（未按逻辑偏移去重）。
    pub visual_carets: Vec<ShapedRunCaretStop>,
    /// 与本次整行 `MappedLayout` 同源的公共、只读、layout-local 映射报告。
    pub report: Option<Arc<y901_ui::TextLayoutReport>>,
}

/// shaped 布局中的一个光标停靠点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretStop {
    /// 逻辑字节偏移（grapheme cluster 边界）。
    pub byte: usize,
    /// 相对行首的 X 坐标。
    pub x: f32,
}

#[cfg(feature = "shaping")]
fn project_ownership_completeness(
    completeness: OwnershipAccountingCompleteness,
) -> OwnershipCompleteness {
    match completeness {
        OwnershipAccountingCompleteness::Complete => OwnershipCompleteness::Complete,
        OwnershipAccountingCompleteness::Partial => OwnershipCompleteness::Partial,
        OwnershipAccountingCompleteness::Unavailable => OwnershipCompleteness::Unavailable,
    }
}

#[cfg(feature = "shaping")]
fn project_association_completeness(
    completeness: GraphemeAssociationCompleteness,
) -> AssociationCompleteness {
    match completeness {
        GraphemeAssociationCompleteness::Complete => AssociationCompleteness::Complete,
        GraphemeAssociationCompleteness::Partial => AssociationCompleteness::Partial,
        GraphemeAssociationCompleteness::Unavailable => AssociationCompleteness::Unavailable,
    }
}

impl ShapedLayout {
    /// 估算本布局及其字形、光标容器保留的字节数。
    ///
    /// 计入 `Vec::capacity()`，不包含分配器元数据；该值用于有界缓存预算，
    /// 不是进程 RSS 的精确测量。
    #[doc(hidden)]
    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(
                self.glyphs
                    .capacity()
                    .saturating_mul(std::mem::size_of::<LaidGlyph>()),
            )
            .saturating_add(
                self.carets
                    .capacity()
                    .saturating_mul(std::mem::size_of::<CaretStop>()),
            )
    }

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

    /// 装饰线（下划线/删除线）应覆盖的宽度。
    ///
    /// 行尾空白不参与装饰：整行只有空白时返回 `0`；否则返回最后一个
    /// 非空白 grapheme 边界处的 X。视觉顺序非单调的行（RTL/混合 bidi）
    /// 无法用"从行首起的单一宽度"表达可见跨度，此时保守返回整行宽度。
    ///
    /// 三个 shaped 后端（软渲染、GPU、Win32）必须共用这一判定，否则同一行
    /// 文本会在不同后端得到不同长度的横线。
    pub fn decoration_width(&self, text: &str) -> f32 {
        let trimmed = text.trim_end();
        if trimmed.is_empty() {
            return 0.0;
        }
        if trimmed.len() == text.len() {
            return self.width;
        }
        let monotonic = self
            .carets
            .windows(2)
            .all(|pair| pair[1].x >= pair[0].x - 0.01);
        if !monotonic {
            return self.width;
        }
        self.caret_x(trimmed.len()).clamp(0.0, self.width)
    }
}

/// 一个已定位、可直接绘制的字形。
#[derive(Clone, Copy, Debug)]
pub struct LaidGlyph {
    /// 字体面槽位（回退链用：`0` 为主字体，非零为回退面；collection
    /// face index 另行保存在 [`crate::backend_font::ResolvedFaceId`] 中）。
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
/// 判定规则：出现**复杂或 RTL 脚本**（阿拉伯、希伯来、叙利亚、印度语系、泰文等）、**组合记号**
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
        super::script::requires_shaping_script(ch.script())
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
#[derive(Clone, Debug)]
struct PlannedCluster {
    range: std::ops::Range<usize>,
    resolution: Option<ClusterResolution>,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug)]
struct ClusterFaceChoice {
    face: u16,
    resolution: Option<ClusterResolution>,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug)]
struct ShapingItem {
    range: std::ops::Range<usize>,
    face: u16,
    script: Script,
    clusters: Vec<PlannedCluster>,
}

#[cfg(all(test, feature = "shaping"))]
fn shaping_items(
    text: &str,
    base: usize,
    face_of_cluster: &impl Fn(&str) -> Option<u16>,
) -> Vec<ShapingItem> {
    shaping_items_with_choice_result(text, base, &|cluster| {
        Some(ClusterFaceChoice {
            face: face_of_cluster(cluster).unwrap_or(0),
            resolution: None,
        })
    })
    .ok()
    .unwrap_or_default()
}

#[cfg(all(test, feature = "shaping"))]
fn shaping_items_with_choice_result(
    text: &str,
    base: usize,
    choose_cluster: &impl Fn(&str) -> Option<ClusterFaceChoice>,
) -> Result<Vec<ShapingItem>, std::ops::Range<usize>> {
    shaping_items_with_choice_range_result(text, base, &|_, cluster| choose_cluster(cluster))
}

#[cfg(feature = "shaping")]
fn shaping_items_with_choice_range_result(
    text: &str,
    base: usize,
    choose_cluster: &impl Fn(std::ops::Range<usize>, &str) -> Option<ClusterFaceChoice>,
) -> Result<Vec<ShapingItem>, std::ops::Range<usize>> {
    let chars: Vec<(usize, usize, Script)> = text
        .char_indices()
        .map(|(start, ch)| (start, ch.len_utf8(), ch.script()))
        .collect();
    let mut next_strong = vec![None; chars.len()];
    let mut next = None;
    for (i, (_, _, raw)) in chars.iter().enumerate().rev() {
        if super::script::is_strong_script(*raw) {
            next = Some(*raw);
        }
        next_strong[i] = next;
    }

    // 先保留现有"最近的强脚本"解析，让 Common/Inherited 字符（空格、组合记号、
    // ZWJ 等）仍继承正确的 bidi shaping 上下文。
    let mut resolved = Vec::with_capacity(chars.len());
    let mut previous_strong = None;
    for (i, (_, _, raw)) in chars.iter().enumerate() {
        let script = if super::script::is_strong_script(*raw) {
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

        let start = base + range.start;
        let end = base + range.end;
        let choice = choose_cluster(start..end, &text[range.clone()]).ok_or_else(|| start..end)?;
        let face = choice.face;
        let script = if super::script::is_strong_script(chars[first_char].2) {
            chars[first_char].2
        } else {
            (first_char..=last_char)
                .map(|i| chars[i].2)
                .find(|script| super::script::is_strong_script(*script))
                .unwrap_or(resolved[first_char])
        };
        let planned = PlannedCluster {
            range: start..end,
            resolution: choice.resolution,
        };
        match out.last_mut() {
            Some(last) if last.face == face && last.script == script => {
                last.range.end = end;
                last.clusters.push(planned);
            }
            _ => out.push(ShapingItem {
                range: start..end,
                face,
                script,
                clusters: vec![planned],
            }),
        }
        first_char = last_char + 1;
    }
    Ok(out)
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
fn caret_stops(text: &str, runs: &[PlacedRun], mapping: &MappedLayout) -> Option<Vec<CaretStop>> {
    if text.is_empty() {
        return Some(vec![CaretStop { byte: 0, x: 0.0 }]);
    }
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
    let mut fragments_by_start: Vec<usize> = (0..mapping.fragments.len())
        .filter(|&index| !mapping.fragments[index].range.is_empty())
        .collect();
    fragments_by_start.sort_unstable_by_key(|&index| mapping.fragments[index].range.start);
    let mut stops = Vec::new();
    let mut boundaries = mapping
        .graphemes
        .iter()
        .map(|grapheme| grapheme.range.start)
        .collect::<Vec<_>>();
    boundaries.push(text.len());
    boundaries.dedup();
    for byte in boundaries {
        let fragment = if byte == text.len() {
            fragments_by_start
                .iter()
                .copied()
                .find(|&index| mapping.fragments[index].range.end == text.len())?
        } else {
            let upper = fragments_by_start
                .partition_point(|&index| mapping.fragments[index].range.start <= byte);
            let position = upper.checked_sub(1)?;
            let index = fragments_by_start[position];
            if byte >= mapping.fragments[index].range.end {
                return None;
            }
            index
        };
        let fragment_range = &mapping.fragments[fragment].range;
        let x = if byte == text.len() {
            let index = end_run?;
            caret_in_run(&runs[index], byte, true)
        } else {
            let upper = ordered_runs.partition_point(|&index| runs[index].range.start <= byte);
            let position = upper.checked_sub(1)?;
            let index = ordered_runs[position];
            let run = &runs[index];
            if byte >= run.range.end
                || run.range.start < fragment_range.start
                || run.range.end > fragment_range.end
            {
                return None;
            }
            caret_in_run(run, byte, false)
        };
        stops.push(CaretStop { byte, x });
    }
    Some(stops)
}

#[cfg(feature = "shaping")]
fn caret_x_in_fragment(
    runs: &[PlacedRun],
    ordered_runs: &[usize],
    byte: usize,
    at_end: bool,
) -> Option<f32> {
    if at_end {
        let index = ordered_runs
            .iter()
            .copied()
            .find(|&index| runs[index].range.end == byte)?;
        return Some(caret_in_run(&runs[index], byte, true));
    }
    let upper = ordered_runs.partition_point(|&index| runs[index].range.start <= byte);
    let position = upper.checked_sub(1)?;
    let run = &runs[ordered_runs[position]];
    (byte < run.range.end).then(|| caret_in_run(run, byte, false))
}

/// 生成每个视觉 run 各自的 caret 停靠点。
///
/// 逻辑 caret 表按全局 grapheme 边界去重；视觉左右移动仍需要 run 边界两侧
/// 各自的 X。这里只输出全局 grapheme 起点/终点（或整行末尾），因此当某个
/// grapheme 被 Bidi run 切开时不会在最中间产生伪 caret。
#[cfg(feature = "shaping")]
fn run_caret_stops(
    text: &str,
    mapping: &MappedLayout,
    runs: &[PlacedRun],
    fragments: &[(std::ops::Range<usize>, std::ops::Range<usize>)],
) -> Option<Vec<ShapedRunCaretStop>> {
    let mut grapheme_starts = mapping
        .graphemes
        .iter()
        .map(|grapheme| grapheme.range.start)
        .collect::<Vec<_>>();
    grapheme_starts.sort_unstable();
    grapheme_starts.dedup();
    let mut out = Vec::new();
    for (fragment_index, (range, run_indices)) in fragments.iter().enumerate() {
        if range.is_empty() {
            continue;
        }
        let fragment_runs = runs.get(run_indices.clone())?;
        let mut ordered = (0..fragment_runs.len()).collect::<Vec<_>>();
        ordered.sort_unstable_by_key(|&index| fragment_runs[index].range.start);
        let first = grapheme_starts.partition_point(|&start| start < range.start);
        let last = grapheme_starts.partition_point(|&start| start < range.end);
        for &byte in &grapheme_starts[first..last] {
            let x = caret_x_in_fragment(fragment_runs, &ordered, byte, false)?;
            out.push(ShapedRunCaretStop {
                run_index: fragment_index,
                byte,
                x,
            });
        }
        if range.end == text.len() || grapheme_starts.binary_search(&range.end).is_ok() {
            let x = caret_x_in_fragment(fragment_runs, &ordered, range.end, true)?;
            out.push(ShapedRunCaretStop {
                run_index: fragment_index,
                byte: range.end,
                x,
            });
        }
    }
    Some(out)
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
    shape_text_by_cluster_with_faces(text, px, face_of_cluster, |face| {
        font_data_for(face).map(ShapingFace::face_zero)
    })
}

/// 使用显式 collection face index 的整行 shaping 入口。
///
/// `face_of_cluster` 返回 fallback slot（写入 [`GlyphKey::face`]）；
/// `face_for` 必须返回该 slot 对应的完整字体字节与 collection face index。
#[cfg(feature = "shaping")]
pub fn shape_text_by_cluster_with_faces<'a>(
    text: &str,
    px: f32,
    face_of_cluster: impl Fn(&str) -> Option<u16>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayout> {
    shape_text_by_cluster_with_direction_and_faces(
        text,
        px,
        TextDirection::Auto,
        face_of_cluster,
        face_for,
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
    shape_text_by_cluster_with_direction_and_faces(text, px, direction, face_of_cluster, |face| {
        font_data_for(face).map(ShapingFace::face_zero)
    })
}

/// 使用显式 collection face index 与基础方向的整行 shaping 入口。
#[cfg(feature = "shaping")]
pub fn shape_text_by_cluster_with_direction_and_faces<'a>(
    text: &str,
    px: f32,
    direction: TextDirection,
    face_of_cluster: impl Fn(&str) -> Option<u16>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayout> {
    shape_text_with_cluster_choice(
        text,
        px,
        direction,
        &|cluster| {
            Some(ClusterFaceChoice {
                face: face_of_cluster(cluster).unwrap_or(0),
                resolution: None,
            })
        },
        face_for,
    )
    .map(|build| build.layout)
}

/// 使用显式覆盖解析结果完成整行 shaping，并返回结构化缺字诊断。
///
/// 与旧入口不同，本入口要求每个 cluster 都有带精确 [`ResolvedFaceId`] 的
/// [`ClusterResolution`]。覆盖结论与缺字渲染面彼此独立；shaping 完成后检查每个
/// glyph 是否为 `.notdef`，并按逻辑 byte offset 关联回 grapheme cluster。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn shape_text_by_cluster_with_direction_and_resolution<'a>(
    text: &str,
    px: f32,
    direction: TextDirection,
    resolve_cluster: impl Fn(&str) -> Option<ClusterResolution>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayoutReport> {
    shape_text_by_cluster_with_direction_and_resolution_at(
        text,
        px,
        direction,
        |_, cluster| resolve_cluster(cluster),
        face_for,
    )
}

/// 使用显式覆盖解析结果与全局字节范围完成整行 shaping。
///
/// 与 [`shape_text_by_cluster_with_direction_and_resolution`] 相同，但解析闭包
/// 同时接收 cluster 在完整 `text` 中的字节范围，供 fallback resolver 查看
/// Arabic joining / Indic 上下文；闭包仍必须按 grapheme cluster 返回单一 face。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn shape_text_by_cluster_with_direction_and_resolution_at<'a>(
    text: &str,
    px: f32,
    direction: TextDirection,
    resolve_cluster: impl Fn(std::ops::Range<usize>, &str) -> Option<ClusterResolution>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayoutReport> {
    let build = shape_text_with_cluster_choice_range(
        text,
        px,
        direction,
        &|range, cluster| {
            let resolution = resolve_cluster(range, cluster)?;
            Some(ClusterFaceChoice {
                face: resolution.render_slot(),
                resolution: Some(resolution),
            })
        },
        face_for,
    )?;
    Some(layout_report(build))
}

#[cfg(feature = "shaping")]
fn layout_report(build: ShapedLayoutBuild) -> ShapedLayoutReport {
    let ownership_completeness =
        project_ownership_completeness(build.mapping.ownership_accounting_completeness);
    let association_completeness =
        project_association_completeness(build.mapping.association_completeness);
    ShapedLayoutReport {
        layout: build.layout,
        diagnostics: build.diagnostics.diagnostics,
        diagnostics_dropped: build.diagnostics.dropped_events,
        ownership_completeness,
        association_completeness,
        report: build.report,
    }
}

/// 使用调用方已解析的视觉 run 与 fallback face 完成整行 shaping。
///
/// 与方向入口的区别：fragment 边界来自调用方段落级 Bidi 解析，不再对行子串
/// 重新解析；整行也因此在同一份全局 grapheme partition 上完成 mapping。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn shape_text_by_cluster_with_runs_and_faces<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    face_of_cluster: impl Fn(&str) -> Option<u16>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedRunsReport> {
    let build = shape_text_with_cluster_choice_and_runs(
        text,
        px,
        runs,
        true,
        &|cluster| {
            Some(ClusterFaceChoice {
                face: face_of_cluster(cluster).unwrap_or(0),
                resolution: None,
            })
        },
        face_for,
    )?;
    Some(ShapedRunsReport {
        layout: build.layout,
        diagnostics: build.diagnostics.diagnostics,
        diagnostics_dropped: build.diagnostics.dropped_events,
        ownership_completeness: OwnershipCompleteness::Unavailable,
        association_completeness: AssociationCompleteness::Unavailable,
        visual_carets: build.visual_carets,
        report: build.report,
    })
}

/// 使用调用方已解析的视觉 run 与显式覆盖解析结果完成整行 shaping。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn shape_text_by_cluster_with_runs_and_resolution<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    resolve_cluster: impl Fn(&str) -> Option<ClusterResolution>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedRunsReport> {
    shape_text_by_cluster_with_runs_and_resolution_at(
        text,
        px,
        runs,
        |_, cluster| resolve_cluster(cluster),
        face_for,
    )
}

/// 使用调用方视觉 run、全局字节范围与显式覆盖解析完成整行 shaping。
#[cfg(feature = "shaping")]
#[doc(hidden)]
pub fn shape_text_by_cluster_with_runs_and_resolution_at<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    resolve_cluster: impl Fn(std::ops::Range<usize>, &str) -> Option<ClusterResolution>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedRunsReport> {
    let build = shape_text_with_cluster_choice_and_runs_range(
        text,
        px,
        runs,
        true,
        &|range, cluster| {
            let resolution = resolve_cluster(range, cluster)?;
            Some(ClusterFaceChoice {
                face: resolution.render_slot(),
                resolution: Some(resolution),
            })
        },
        face_for,
    )?;
    Some(runs_report(build))
}

#[cfg(feature = "shaping")]
fn runs_report(build: ShapedLayoutBuild) -> ShapedRunsReport {
    let ownership_completeness =
        project_ownership_completeness(build.mapping.ownership_accounting_completeness);
    let association_completeness =
        project_association_completeness(build.mapping.association_completeness);
    ShapedRunsReport {
        layout: build.layout,
        diagnostics: build.diagnostics.diagnostics,
        diagnostics_dropped: build.diagnostics.dropped_events,
        ownership_completeness,
        association_completeness,
        visual_carets: build.visual_carets,
        report: build.report,
    }
}

#[cfg(feature = "shaping")]
struct PreparedItem {
    item: ShapingItem,
    run: ShapedRun,
}

#[cfg(feature = "shaping")]
struct PreparedFragment {
    fragment_id: FragmentId,
    range: std::ops::Range<usize>,
    rtl: bool,
    items: Vec<PreparedItem>,
}

#[cfg(feature = "shaping")]
struct ShapedLayoutBuild {
    layout: ShapedLayout,
    diagnostics: MissingGlyphDiagnosticSink,
    #[cfg_attr(not(test), allow(dead_code))]
    mapping: MappedLayout,
    report: Option<Arc<y901_ui::TextLayoutReport>>,
    visual_carets: Vec<ShapedRunCaretStop>,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Copy)]
struct ReportGlyphMeta {
    face_slot: u16,
    glyph_id: u32,
}

#[cfg(feature = "shaping")]
fn project_source_completeness(
    completeness: SourcePartitionCompleteness,
) -> y901_ui::TextSourceCompleteness {
    match completeness {
        SourcePartitionCompleteness::Complete => y901_ui::TextSourceCompleteness::Complete,
        SourcePartitionCompleteness::Partial => y901_ui::TextSourceCompleteness::Partial,
        SourcePartitionCompleteness::Unavailable => y901_ui::TextSourceCompleteness::Unavailable,
    }
}

#[cfg(feature = "shaping")]
fn project_report_ownership_completeness(
    completeness: OwnershipAccountingCompleteness,
) -> y901_ui::TextOwnershipCompleteness {
    match completeness {
        OwnershipAccountingCompleteness::Complete => y901_ui::TextOwnershipCompleteness::Complete,
        OwnershipAccountingCompleteness::Partial => y901_ui::TextOwnershipCompleteness::Partial,
        OwnershipAccountingCompleteness::Unavailable => {
            y901_ui::TextOwnershipCompleteness::Unavailable
        }
    }
}

#[cfg(feature = "shaping")]
fn project_report_ownership_availability(
    availability: ValidOwnershipAvailability,
) -> y901_ui::TextOwnershipAvailability {
    match availability {
        ValidOwnershipAvailability::Available => y901_ui::TextOwnershipAvailability::Available,
        ValidOwnershipAvailability::Unavailable => y901_ui::TextOwnershipAvailability::Unavailable,
    }
}

#[cfg(feature = "shaping")]
fn project_report_association_completeness(
    completeness: GraphemeAssociationCompleteness,
) -> y901_ui::TextAssociationCompleteness {
    match completeness {
        GraphemeAssociationCompleteness::Complete => y901_ui::TextAssociationCompleteness::Complete,
        GraphemeAssociationCompleteness::Partial => y901_ui::TextAssociationCompleteness::Partial,
        GraphemeAssociationCompleteness::Unavailable => {
            y901_ui::TextAssociationCompleteness::Unavailable
        }
    }
}

#[cfg(feature = "shaping")]
fn project_missing_glyph_reason(reason: MissingGlyphReason) -> y901_ui::TextMissingGlyphReason {
    match reason {
        MissingGlyphReason::MissingCmap => y901_ui::TextMissingGlyphReason::MissingCmap,
        MissingGlyphReason::GlyphZeroAfterShaping => {
            y901_ui::TextMissingGlyphReason::GlyphZeroAfterShaping
        }
        MissingGlyphReason::PartialSequence => y901_ui::TextMissingGlyphReason::PartialSequence,
        MissingGlyphReason::ComplexScriptContextUnsafe => {
            y901_ui::TextMissingGlyphReason::ComplexScriptContextUnsafe
        }
        MissingGlyphReason::NoSingleFaceCoversCluster => {
            y901_ui::TextMissingGlyphReason::NoSingleFaceCoversCluster
        }
        MissingGlyphReason::InvalidFace => y901_ui::TextMissingGlyphReason::InvalidFace,
        MissingGlyphReason::CorruptFont => y901_ui::TextMissingGlyphReason::CorruptFont,
        MissingGlyphReason::NoGlyphOutput => y901_ui::TextMissingGlyphReason::NoGlyphOutput,
        MissingGlyphReason::InvalidClusterAnchor => {
            y901_ui::TextMissingGlyphReason::InvalidClusterAnchor
        }
        MissingGlyphReason::MappingStructuralFailure => {
            y901_ui::TextMissingGlyphReason::MappingStructuralFailure
        }
    }
}

#[cfg(feature = "shaping")]
fn project_missing_glyph_diagnostic(
    diagnostic: &MissingGlyphDiagnostic,
    glyph_metadata: &[Vec<ReportGlyphMeta>],
) -> y901_ui::TextMissingGlyphDiagnostic {
    let metadata_for = |evidence: &GlyphEvidenceId| {
        let fragment_index = usize::try_from(evidence.fragment().index()).ok()?;
        let glyph_index = usize::try_from(evidence.glyph_index()).ok()?;
        glyph_metadata
            .get(fragment_index)?
            .get(glyph_index)
            .copied()
    };
    let selected_evidence = diagnostic
        .glyph_evidence_ids
        .iter()
        .find_map(|evidence| {
            let metadata = metadata_for(evidence)?;
            (metadata.glyph_id == 0).then_some((*evidence, metadata))
        })
        .or_else(|| {
            diagnostic
                .glyph_evidence_ids
                .first()
                .and_then(|evidence| metadata_for(evidence).map(|metadata| (*evidence, metadata)))
        });
    y901_ui::TextMissingGlyphDiagnostic {
        reason: project_missing_glyph_reason(diagnostic.reason),
        source_range: diagnostic.source_range.as_range(),
        fragment_ordinal: diagnostic.fragment_id.map(FragmentId::index),
        glyph_ordinal: selected_evidence.map(|(evidence, _)| evidence.glyph_index()),
        face_slot: selected_evidence.map(|(_, metadata)| metadata.face_slot),
        face_index: diagnostic
            .selected_face
            .as_ref()
            .or(diagnostic.primary_face.as_ref())
            .map(ResolvedFaceId::face_index),
        glyph_id: selected_evidence.map(|(_, metadata)| metadata.glyph_id),
        direction: diagnostic.direction,
        codepoints: diagnostic.codepoints.clone(),
        notdef_count: diagnostic.notdef_count,
    }
}

#[cfg(feature = "shaping")]
fn build_text_layout_report(
    text_len: usize,
    mapping: &MappedLayout,
    glyph_metadata: &[Vec<ReportGlyphMeta>],
    diagnostics: &MissingGlyphDiagnosticSink,
) -> Option<Arc<y901_ui::TextLayoutReport>> {
    let mut grapheme_ordinals_by_id = BTreeMap::new();
    let mut graphemes = Vec::with_capacity(mapping.graphemes.len());
    for (index, grapheme) in mapping.graphemes.iter().enumerate() {
        let ordinal = u32::try_from(index).ok()?;
        if grapheme_ordinals_by_id
            .insert(grapheme.id, ordinal)
            .is_some()
        {
            return None;
        }
        graphemes.push(y901_ui::TextGraphemeSpan {
            ordinal,
            source_range: grapheme.range.clone(),
        });
    }

    let mut fragments = Vec::with_capacity(mapping.fragments.len());
    let mut associations = Vec::new();
    for (fragment_index, fragment) in mapping.fragments.iter().enumerate() {
        let fragment_ordinal = u32::try_from(fragment_index).ok()?;
        let metadata = glyph_metadata.get(fragment_index)?;
        if metadata.len() != fragment.glyph_clusters.len() {
            return None;
        }
        let mut glyph_ranges = vec![None; fragment.glyph_clusters.len()];
        let mut clusters = Vec::with_capacity(fragment.clusters.len());
        for (cluster_index, cluster) in fragment.clusters.iter().enumerate() {
            let cluster_ordinal = u32::try_from(cluster_index).ok()?;
            let grapheme_ordinals = cluster
                .grapheme_ids
                .iter()
                .map(|grapheme_id| grapheme_ordinals_by_id.get(grapheme_id).copied())
                .collect::<Option<Vec<_>>>()?;
            for &glyph_ordinal in &cluster.glyph_indices {
                let glyph_index = usize::try_from(glyph_ordinal).ok()?;
                if glyph_ranges
                    .get_mut(glyph_index)?
                    .replace(cluster.range.clone())
                    .is_some()
                {
                    return None;
                }
                for &grapheme_ordinal in &grapheme_ordinals {
                    associations.push(y901_ui::TextGlyphAssociation {
                        fragment_ordinal,
                        glyph_ordinal,
                        cluster_ordinal,
                        source_range: cluster.range.clone(),
                        grapheme_ordinal,
                    });
                }
            }
            clusters.push(y901_ui::TextClusterOwnership {
                cluster_ordinal,
                item_ordinal: cluster.item_index,
                source_range: cluster.range.clone(),
                anchor: cluster.anchor,
                glyph_ordinals: cluster.glyph_indices.clone(),
                grapheme_ordinals,
            });
        }

        let mut glyphs = Vec::with_capacity(metadata.len());
        for (glyph_index, (&anchor, metadata)) in
            fragment.glyph_clusters.iter().zip(metadata).enumerate()
        {
            let source_range = glyph_ranges.get_mut(glyph_index)?.take()?;
            if source_range.start != anchor {
                return None;
            }
            glyphs.push(y901_ui::TextGlyphOwnership {
                glyph_ordinal: u32::try_from(glyph_index).ok()?,
                source_range,
                face_slot: metadata.face_slot,
                glyph_id: metadata.glyph_id,
            });
        }
        fragments.push(y901_ui::TextFragmentOwnership {
            fragment_ordinal,
            source_range: fragment.range.clone(),
            rtl: fragment.rtl,
            clusters,
            glyphs,
        });
    }

    let report_diagnostics = diagnostics
        .diagnostics
        .iter()
        .map(|diagnostic| project_missing_glyph_diagnostic(diagnostic, glyph_metadata))
        .collect();
    Some(Arc::new(y901_ui::TextLayoutReport {
        text_len,
        graphemes,
        fragments,
        associations,
        completeness: y901_ui::TextLayoutCompleteness {
            source: project_source_completeness(mapping.source_completeness),
            ownership_accounting: project_report_ownership_completeness(
                mapping.ownership_accounting_completeness,
            ),
            ownership_availability: project_report_ownership_availability(
                mapping.valid_ownership_availability,
            ),
            association: project_report_association_completeness(mapping.association_completeness),
        },
        diagnostics: report_diagnostics,
        diagnostics_dropped: diagnostics.dropped_events,
    }))
}

#[cfg(feature = "shaping")]
fn direction_for_rtl(rtl: bool) -> TextDirection {
    if rtl {
        TextDirection::Rtl
    } else {
        TextDirection::Ltr
    }
}

#[cfg(feature = "shaping")]
fn base_diagnostic(
    text: &str,
    range: std::ops::Range<usize>,
    reason: MissingGlyphReason,
) -> MissingGlyphDiagnostic {
    let source_range =
        SourceRange::from_text_range(text, range).unwrap_or_else(|| SourceRange::full_text(text));
    let codepoints = text[source_range.as_range()]
        .chars()
        .map(|ch| ch as u32)
        .collect();
    MissingGlyphDiagnostic {
        source_range,
        codepoints,
        script: None,
        direction: None,
        fragment_id: None,
        glyph_evidence_ids: Vec::new(),
        primary_face: None,
        candidate_faces: Vec::new(),
        selected_face: None,
        reason,
        notdef_count: 0,
    }
}

#[cfg(feature = "shaping")]
fn fragment_diagnostic(
    text: &str,
    fragment_id: Option<FragmentId>,
    direction: Option<TextDirection>,
    range: std::ops::Range<usize>,
    reason: MissingGlyphReason,
) -> MissingGlyphDiagnostic {
    let mut diagnostic = base_diagnostic(text, range, reason);
    diagnostic.fragment_id = fragment_id;
    diagnostic.direction = direction;
    diagnostic
}

#[cfg(feature = "shaping")]
fn item_resolution_faces(
    item: &ShapingItem,
) -> (
    Option<ResolvedFaceId>,
    Vec<ResolvedFaceId>,
    Option<ResolvedFaceId>,
) {
    let mut primary_face = None;
    let mut candidate_faces = Vec::new();
    let mut selected_face = None;
    for cluster in &item.clusters {
        let Some(resolution) = cluster.resolution.as_ref() else {
            continue;
        };
        if primary_face.is_none() {
            primary_face = Some(resolution.primary_face().clone());
        }
        if selected_face.is_none() {
            selected_face = Some(resolution.render_face().clone());
        }
        for face in resolution.candidate_faces() {
            if !candidate_faces.contains(face) {
                candidate_faces.push(face.clone());
            }
        }
    }
    (primary_face, candidate_faces, selected_face)
}

#[cfg(feature = "shaping")]
fn item_diagnostic(
    text: &str,
    fragment_id: FragmentId,
    rtl: bool,
    item: &ShapingItem,
    range: std::ops::Range<usize>,
    reason: MissingGlyphReason,
) -> MissingGlyphDiagnostic {
    let mut diagnostic = base_diagnostic(text, range, reason);
    diagnostic.script = Some(item.script);
    diagnostic.direction = Some(direction_for_rtl(rtl));
    diagnostic.fragment_id = Some(fragment_id);
    let (primary_face, candidate_faces, selected_face) = item_resolution_faces(item);
    diagnostic.primary_face = primary_face;
    diagnostic.candidate_faces = candidate_faces;
    diagnostic.selected_face = selected_face;
    diagnostic
}

#[cfg(feature = "shaping")]
fn prepared_fragment_glyph(
    fragment: &PreparedFragment,
    glyph_index: u32,
) -> Option<(&ShapingItem, &ShapedGlyph)> {
    let mut offset = 0u32;
    for prepared in &fragment.items {
        let count = u32::try_from(prepared.run.glyphs.len()).ok()?;
        let next = offset.checked_add(count)?;
        if glyph_index < next {
            let local = usize::try_from(glyph_index - offset).ok()?;
            let glyph = prepared.run.glyphs.get(local)?;
            return Some((&prepared.item, glyph));
        }
        offset = next;
    }
    None
}

#[cfg(feature = "shaping")]
fn mapping_failure_diagnostic(
    text: &str,
    fragments: &[PreparedFragment],
    failure: &MappedLayoutFailure,
) -> MissingGlyphDiagnostic {
    let reason = match failure.reason {
        MappedLayoutFailureReason::InvalidClusterAnchor => MissingGlyphReason::InvalidClusterAnchor,
        MappedLayoutFailureReason::MappingStructuralFailure => {
            MissingGlyphReason::MappingStructuralFailure
        }
    };
    let range = failure
        .source_range
        .clone()
        .unwrap_or_else(|| 0..text.len());
    if let Some(fragment_id) = failure.fragment_id {
        if let Some(fragment) = usize::try_from(fragment_id.index())
            .ok()
            .and_then(|index| fragments.get(index))
        {
            if let Some(glyph_index) = failure.glyph_index {
                if let Some((item, glyph)) = prepared_fragment_glyph(fragment, glyph_index) {
                    let mut diagnostic = item_diagnostic(
                        text,
                        fragment_id,
                        fragment.rtl,
                        item,
                        range.clone(),
                        reason,
                    );
                    diagnostic.glyph_evidence_ids =
                        vec![GlyphEvidenceId::new(fragment_id, glyph_index)];
                    diagnostic.notdef_count = usize::from(glyph.key.glyph == 0);
                    return diagnostic;
                }
            }
            if let Some(source_range) = failure.source_range.as_ref() {
                if let Some(prepared) = fragment
                    .items
                    .iter()
                    .find(|prepared| prepared.item.range == *source_range)
                {
                    return item_diagnostic(
                        text,
                        fragment_id,
                        fragment.rtl,
                        &prepared.item,
                        range,
                        reason,
                    );
                }
            }
            let mut diagnostic = fragment_diagnostic(
                text,
                Some(fragment_id),
                Some(direction_for_rtl(fragment.rtl)),
                range,
                reason,
            );
            let (primary_face, candidate_faces, selected_face) = fragment
                .items
                .first()
                .map(|prepared| item_resolution_faces(&prepared.item))
                .unwrap_or((None, Vec::new(), None));
            diagnostic.primary_face = primary_face;
            diagnostic.candidate_faces = candidate_faces;
            diagnostic.selected_face = selected_face;
            return diagnostic;
        }
    }
    let mut diagnostic = base_diagnostic(text, range, reason);
    diagnostic.fragment_id = failure.fragment_id;
    diagnostic
}

#[cfg(feature = "shaping")]
fn shape_text_with_cluster_choice<'a>(
    text: &str,
    px: f32,
    direction: TextDirection,
    choose_cluster: &impl Fn(&str) -> Option<ClusterFaceChoice>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayoutBuild> {
    shape_text_with_cluster_choice_range(
        text,
        px,
        direction,
        &|_, cluster| choose_cluster(cluster),
        face_for,
    )
}

#[cfg(feature = "shaping")]
fn shape_text_with_cluster_choice_range<'a>(
    text: &str,
    px: f32,
    direction: TextDirection,
    choose_cluster: &impl Fn(std::ops::Range<usize>, &str) -> Option<ClusterFaceChoice>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayoutBuild> {
    let runs = super::visual_runs_with_base(text, direction)
        .into_iter()
        .map(|visual| ShapingRun {
            range: visual.range,
            rtl: visual.rtl,
        })
        .collect::<Vec<_>>();
    shape_text_with_cluster_choice_and_runs_range(text, px, &runs, false, choose_cluster, face_for)
}

#[cfg(feature = "shaping")]
fn shape_text_with_cluster_choice_and_runs<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    collect_visual_carets: bool,
    choose_cluster: &impl Fn(&str) -> Option<ClusterFaceChoice>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayoutBuild> {
    try_shape_text_with_cluster_choice_and_runs(
        text,
        px,
        runs,
        collect_visual_carets,
        choose_cluster,
        face_for,
    )
    .ok()
}

#[cfg(feature = "shaping")]
fn shape_text_with_cluster_choice_and_runs_range<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    collect_visual_carets: bool,
    choose_cluster: &impl Fn(std::ops::Range<usize>, &str) -> Option<ClusterFaceChoice>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Option<ShapedLayoutBuild> {
    try_shape_text_with_cluster_choice_and_runs_range(
        text,
        px,
        runs,
        collect_visual_carets,
        choose_cluster,
        face_for,
    )
    .ok()
}

#[cfg(feature = "shaping")]
fn try_shape_text_with_cluster_choice_and_runs<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    collect_visual_carets: bool,
    choose_cluster: &impl Fn(&str) -> Option<ClusterFaceChoice>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Result<ShapedLayoutBuild, MissingGlyphDiagnosticSink> {
    try_shape_text_with_cluster_choice_and_runs_range(
        text,
        px,
        runs,
        collect_visual_carets,
        &|_, cluster| choose_cluster(cluster),
        face_for,
    )
}

#[cfg(feature = "shaping")]
fn try_shape_text_with_cluster_choice_and_runs_range<'a>(
    text: &str,
    px: f32,
    runs: &[ShapingRun],
    collect_visual_carets: bool,
    choose_cluster: &impl Fn(std::ops::Range<usize>, &str) -> Option<ClusterFaceChoice>,
    face_for: impl Fn(u16) -> Option<ShapingFace<'a>>,
) -> Result<ShapedLayoutBuild, MissingGlyphDiagnosticSink> {
    let mut diagnostics = MissingGlyphDiagnosticSink::default();
    let mut prepared_fragments = Vec::with_capacity(runs.len());
    for (fragment_index, visual) in runs.iter().enumerate() {
        let Some(fragment_id) = FragmentId::from_index(fragment_index) else {
            diagnostics.push(base_diagnostic(
                text,
                0..text.len(),
                MissingGlyphReason::MappingStructuralFailure,
            ));
            return Err(diagnostics);
        };
        let direction = Some(direction_for_rtl(visual.rtl));
        let Some(slice) = text.get(visual.range.clone()) else {
            diagnostics.push(fragment_diagnostic(
                text,
                Some(fragment_id),
                direction,
                visual.range.clone(),
                MissingGlyphReason::MappingStructuralFailure,
            ));
            return Err(diagnostics);
        };
        let items =
            match shaping_items_with_choice_range_result(slice, visual.range.start, choose_cluster)
            {
                Ok(items) => items,
                Err(range) => {
                    diagnostics.push(fragment_diagnostic(
                        text,
                        Some(fragment_id),
                        direction,
                        range,
                        MissingGlyphReason::InvalidFace,
                    ));
                    return Err(diagnostics);
                }
            };
        let mut prepared_items = Vec::with_capacity(items.len());
        for item in items {
            let Some(face) = face_for(item.face) else {
                let mut diagnostic = item_diagnostic(
                    text,
                    fragment_id,
                    visual.rtl,
                    &item,
                    item.range.clone(),
                    MissingGlyphReason::InvalidFace,
                );
                diagnostic.selected_face = None;
                diagnostics.push(diagnostic);
                return Err(diagnostics);
            };
            let resolved_index_mismatch = face
                .resolved_face()
                .is_some_and(|resolved| resolved.face_index() != face.face_index());
            let face_mismatch = resolved_index_mismatch
                || item.clusters.iter().any(|cluster| {
                    cluster.resolution.as_ref().is_some_and(|resolution| {
                        face.resolved_face() != Some(resolution.render_face())
                    })
                });
            if face_mismatch {
                let mut diagnostic = item_diagnostic(
                    text,
                    fragment_id,
                    visual.rtl,
                    &item,
                    item.range.clone(),
                    MissingGlyphReason::InvalidFace,
                );
                diagnostic.selected_face = face.resolved_face().cloned();
                diagnostics.push(diagnostic);
                return Err(diagnostics);
            }
            let mut run = match super::shape_run_with_shaping_face_context(
                &face,
                &text[item.range.clone()],
                px,
                item.face,
                super::ShapeContext {
                    rtl: visual.rtl,
                    script: item.script,
                },
            ) {
                Ok(run) => run,
                Err(_) => {
                    let mut diagnostic = item_diagnostic(
                        text,
                        fragment_id,
                        visual.rtl,
                        &item,
                        item.range.clone(),
                        MissingGlyphReason::CorruptFont,
                    );
                    if let Some(selected) = face.resolved_face().cloned() {
                        diagnostic.selected_face = Some(selected);
                    }
                    diagnostics.push(diagnostic);
                    return Err(diagnostics);
                }
            };
            run.range = item.range.clone();
            prepared_items.push(PreparedItem { item, run });
        }
        prepared_fragments.push(PreparedFragment {
            fragment_id,
            range: visual.range.clone(),
            rtl: visual.rtl,
            items: prepared_items,
        });
    }

    let mut glyph_evidence_storage = Vec::with_capacity(prepared_fragments.len());
    for fragment in &prepared_fragments {
        let mut per_item = Vec::with_capacity(fragment.items.len());
        let mut next_glyph_index = 0u32;
        for prepared in &fragment.items {
            let mut glyphs = Vec::with_capacity(prepared.run.glyphs.len());
            for glyph in &prepared.run.glyphs {
                let Ok(glyph_id) = u16::try_from(glyph.key.glyph) else {
                    let mut diagnostic = item_diagnostic(
                        text,
                        fragment.fragment_id,
                        fragment.rtl,
                        &prepared.item,
                        prepared.item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    );
                    diagnostic.glyph_evidence_ids =
                        vec![GlyphEvidenceId::new(fragment.fragment_id, next_glyph_index)];
                    diagnostics.push(diagnostic);
                    return Err(diagnostics);
                };
                glyphs.push(ShapedGlyphEvidence {
                    glyph_id,
                    local_cluster: glyph.cluster,
                });
                let Some(next) = next_glyph_index.checked_add(1) else {
                    let mut diagnostic = item_diagnostic(
                        text,
                        fragment.fragment_id,
                        fragment.rtl,
                        &prepared.item,
                        prepared.item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    );
                    diagnostic.glyph_evidence_ids =
                        vec![GlyphEvidenceId::new(fragment.fragment_id, next_glyph_index)];
                    diagnostics.push(diagnostic);
                    return Err(diagnostics);
                };
                next_glyph_index = next;
            }
            per_item.push(glyphs);
        }
        glyph_evidence_storage.push(per_item);
    }

    let mut item_evidence_storage = Vec::with_capacity(prepared_fragments.len());
    for (fragment, glyphs) in prepared_fragments.iter().zip(&glyph_evidence_storage) {
        let mut per_item = Vec::with_capacity(fragment.items.len());
        for (item_index, (prepared, glyphs)) in fragment.items.iter().zip(glyphs).enumerate() {
            let Some(item_index) = u32::try_from(item_index).ok() else {
                diagnostics.push(item_diagnostic(
                    text,
                    fragment.fragment_id,
                    fragment.rtl,
                    &prepared.item,
                    prepared.item.range.clone(),
                    MissingGlyphReason::MappingStructuralFailure,
                ));
                return Err(diagnostics);
            };
            per_item.push(ShapedItemEvidence {
                item_index,
                range: prepared.item.range.clone(),
                glyphs,
            });
        }
        item_evidence_storage.push(per_item);
    }

    let report_glyph_metadata = prepared_fragments
        .iter()
        .zip(&glyph_evidence_storage)
        .map(|(fragment, glyphs_by_item)| {
            let mut metadata = Vec::new();
            for (prepared, glyphs) in fragment.items.iter().zip(glyphs_by_item) {
                metadata.extend(glyphs.iter().map(|glyph| ReportGlyphMeta {
                    face_slot: prepared.item.face,
                    glyph_id: u32::from(glyph.glyph_id),
                }));
            }
            metadata
        })
        .collect::<Vec<_>>();

    let mapping = {
        let fragment_evidence = prepared_fragments
            .iter()
            .zip(&item_evidence_storage)
            .map(|(fragment, items)| ShapedFragmentEvidence {
                range: fragment.range.clone(),
                rtl: fragment.rtl,
                items,
            })
            .collect::<Vec<_>>();
        match validate_shaped_layout(text, &fragment_evidence) {
            Ok(mapping) => mapping,
            Err(failure) => {
                diagnostics.push(mapping_failure_diagnostic(
                    text,
                    &prepared_fragments,
                    &failure,
                ));
                return Err(diagnostics);
            }
        }
    };
    if mapping.fragments.len() != prepared_fragments.len() {
        diagnostics.push(base_diagnostic(
            text,
            0..text.len(),
            MissingGlyphReason::MappingStructuralFailure,
        ));
        return Err(diagnostics);
    }

    let mut placed_runs = Vec::new();
    let mut placed_fragments = Vec::with_capacity(prepared_fragments.len());
    let mut pen = 0.0f32;
    for (fragment_index, fragment) in prepared_fragments.into_iter().enumerate() {
        let mapped_fragment = &mapping.fragments[fragment_index];
        let fragment_id = fragment.fragment_id;
        let fragment_rtl = fragment.rtl;
        let fragment_range = fragment.range.clone();
        let mut runs = Vec::with_capacity(fragment.items.len());
        let mut next_glyph = 0usize;
        let mut glyph_evidence_base = 0u32;
        for prepared in fragment.items {
            let PreparedItem { item, mut run } = prepared;
            for glyph in &mut run.glyphs {
                let Some(cluster) = mapped_fragment.glyph_clusters.get(next_glyph).copied() else {
                    diagnostics.push(item_diagnostic(
                        text,
                        fragment_id,
                        fragment_rtl,
                        &item,
                        item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    ));
                    return Err(diagnostics);
                };
                glyph.cluster = cluster;
                next_glyph += 1;
            }
            if collect_item_diagnostics(
                text,
                fragment_id,
                glyph_evidence_base,
                fragment_rtl,
                &item,
                &run,
                &mut diagnostics,
            )
            .is_none()
            {
                if diagnostics.diagnostics.is_empty() {
                    diagnostics.push(item_diagnostic(
                        text,
                        fragment_id,
                        fragment_rtl,
                        &item,
                        item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    ));
                }
                return Err(diagnostics);
            }
            let Some(next_base) = u32::try_from(run.glyphs.len())
                .ok()
                .and_then(|count| glyph_evidence_base.checked_add(count))
            else {
                diagnostics.push(item_diagnostic(
                    text,
                    fragment_id,
                    fragment_rtl,
                    &item,
                    item.range.clone(),
                    MissingGlyphReason::MappingStructuralFailure,
                ));
                return Err(diagnostics);
            };
            glyph_evidence_base = next_base;
            runs.push(run);
        }
        if next_glyph != mapped_fragment.glyph_clusters.len() {
            diagnostics.push(fragment_diagnostic(
                text,
                Some(fragment_id),
                Some(direction_for_rtl(fragment_rtl)),
                fragment_range,
                MissingGlyphReason::MappingStructuralFailure,
            ));
            return Err(diagnostics);
        }
        // `visual.range` 仍是逻辑区间，`shaping_items` 也按逻辑顺序切分；RTL 时
        // 只反转子 run。每个子 run 内部已由 rustybuzz 按视觉左→右输出，
        // 不能再反转 glyph 序列。
        if fragment_rtl {
            runs.reverse();
        }
        let run_start = placed_runs.len();
        for run in runs {
            let origin_x = pen;
            pen += run.width;
            placed_runs.push(place_visual_run(run, origin_x));
        }
        placed_fragments.push((fragment_range, run_start..placed_runs.len()));
    }
    let carets = match caret_stops(text, &placed_runs, &mapping) {
        Some(carets) => carets,
        None => {
            diagnostics.push(base_diagnostic(
                text,
                0..text.len(),
                MissingGlyphReason::MappingStructuralFailure,
            ));
            return Err(diagnostics);
        }
    };
    let visual_carets = if collect_visual_carets {
        match run_caret_stops(text, &mapping, &placed_runs, &placed_fragments) {
            Some(carets) => carets,
            None => {
                diagnostics.push(base_diagnostic(
                    text,
                    0..text.len(),
                    MissingGlyphReason::MappingStructuralFailure,
                ));
                return Err(diagnostics);
            }
        }
    } else {
        Vec::new()
    };
    // Reuse the glyph storage allocated by the visual runs. The caret table
    // only needs immutable access above, so the final flatten can move the
    // glyphs instead of copying the whole line one more time.
    let glyphs = placed_runs.into_iter().flat_map(|run| run.glyphs).collect();
    let report = match build_text_layout_report(
        text.len(),
        &mapping,
        &report_glyph_metadata,
        &diagnostics,
    ) {
        Some(report) => report,
        None => {
            diagnostics.push(base_diagnostic(
                text,
                0..text.len(),
                MissingGlyphReason::MappingStructuralFailure,
            ));
            return Err(diagnostics);
        }
    };
    Ok(ShapedLayoutBuild {
        layout: ShapedLayout {
            glyphs,
            width: pen,
            carets,
        },
        diagnostics,
        mapping,
        report: Some(report),
        visual_carets,
    })
}

#[cfg(feature = "shaping")]
fn push_failure(
    out: &mut MissingGlyphDiagnosticSink,
    diagnostic: MissingGlyphDiagnostic,
) -> Option<()> {
    out.push(diagnostic);
    None
}

#[cfg(feature = "shaping")]
fn glyph_evidence_id(
    fragment_id: FragmentId,
    glyph_evidence_base: u32,
    position: usize,
) -> Option<GlyphEvidenceId> {
    let position = u32::try_from(position).ok()?;
    let glyph_index = glyph_evidence_base.checked_add(position)?;
    Some(GlyphEvidenceId::new(fragment_id, glyph_index))
}

#[cfg(feature = "shaping")]
fn collect_item_diagnostics(
    text: &str,
    fragment_id: FragmentId,
    glyph_evidence_base: u32,
    rtl: bool,
    item: &ShapingItem,
    run: &ShapedRun,
    out: &mut MissingGlyphDiagnosticSink,
) -> Option<()> {
    // 旧兼容入口没有 ClusterResolution，保持其历史行为：不产生新诊断。
    if item
        .clusters
        .iter()
        .all(|cluster| cluster.resolution.is_none())
    {
        return Some(());
    }
    // 新入口要求每个 grapheme 都有 resolution；混合状态说明调用方构造错误。
    if item
        .clusters
        .iter()
        .any(|cluster| cluster.resolution.is_none())
    {
        return push_failure(
            out,
            item_diagnostic(
                text,
                fragment_id,
                rtl,
                item,
                item.range.clone(),
                MissingGlyphReason::MappingStructuralFailure,
            ),
        );
    }

    if item.range.start > item.range.end
        || item.range.end > text.len()
        || !text.is_char_boundary(item.range.start)
        || !text.is_char_boundary(item.range.end)
    {
        return push_failure(
            out,
            item_diagnostic(
                text,
                fragment_id,
                rtl,
                item,
                item.range.clone(),
                MissingGlyphReason::MappingStructuralFailure,
            ),
        );
    }

    // PlannedCluster 必须连续覆盖整个 shaping item，且边界落在 UTF-8 字符边界。
    let mut expected = item.range.start;
    for cluster in &item.clusters {
        if cluster.range.start != expected
            || cluster.range.end <= cluster.range.start
            || cluster.range.end > item.range.end
            || !text.is_char_boundary(cluster.range.start)
            || !text.is_char_boundary(cluster.range.end)
        {
            return push_failure(
                out,
                item_diagnostic(
                    text,
                    fragment_id,
                    rtl,
                    item,
                    item.range.clone(),
                    MissingGlyphReason::MappingStructuralFailure,
                ),
            );
        }
        expected = cluster.range.end;
    }
    if expected != item.range.end {
        return push_failure(
            out,
            item_diagnostic(
                text,
                fragment_id,
                rtl,
                item,
                item.range.clone(),
                MissingGlyphReason::MappingStructuralFailure,
            ),
        );
    }

    // rustybuzz 的 cluster offset 必须是 item 内的合法 UTF-8 字符边界。shaper
    // 可以为 ZWNJ 等 default ignorable 输出 grapheme 内部的合法 offset；mapping
    // 会用半开 cluster envelope 表达这种关联。越界或落在多字节字符内部仍是
    // shaper 契约破坏，必须 fail closed。
    for (position, glyph) in run.glyphs.iter().enumerate() {
        if glyph.cluster < item.range.start
            || glyph.cluster >= item.range.end
            || !text.is_char_boundary(glyph.cluster)
        {
            let Some(evidence) = glyph_evidence_id(fragment_id, glyph_evidence_base, position)
            else {
                return push_failure(
                    out,
                    item_diagnostic(
                        text,
                        fragment_id,
                        rtl,
                        item,
                        item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    ),
                );
            };
            let mut diagnostic = item_diagnostic(
                text,
                fragment_id,
                rtl,
                item,
                item.range.clone(),
                MissingGlyphReason::InvalidClusterAnchor,
            );
            diagnostic.glyph_evidence_ids = vec![evidence];
            diagnostic.notdef_count = usize::from(glyph.key.glyph == 0);
            return push_failure(out, diagnostic);
        }
    }

    // 一个 shaping cluster 可以由多个 glyph 共享同一 offset（base + mark），
    // 也可以由 GSUB 合并多个 grapheme（ligature）。这里按实际出现的 distinct
    // offset 建立逻辑源码 span：[c, next_greater_offset)，最后一个延伸到 item 末尾。
    let mut offsets: Vec<usize> = run.glyphs.iter().map(|glyph| glyph.cluster).collect();
    offsets.sort_unstable();
    offsets.dedup();

    let mut notdef_counts = vec![0usize; offsets.len()];
    for glyph in &run.glyphs {
        if glyph.key.glyph == 0 {
            let Some(index) = offsets.binary_search(&glyph.cluster).ok() else {
                return push_failure(
                    out,
                    item_diagnostic(
                        text,
                        fragment_id,
                        rtl,
                        item,
                        item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    ),
                );
            };
            notdef_counts[index] = notdef_counts[index].saturating_add(1);
        }
    }

    let mut covered = vec![false; item.clusters.len()];
    for (offset_index, &start) in offsets.iter().enumerate() {
        let end = offsets
            .get(offset_index + 1)
            .copied()
            .unwrap_or(item.range.end);
        if end <= start || end > item.range.end || !text.is_char_boundary(end) {
            return push_failure(
                out,
                item_diagnostic(
                    text,
                    fragment_id,
                    rtl,
                    item,
                    item.range.clone(),
                    MissingGlyphReason::MappingStructuralFailure,
                ),
            );
        }

        let mut span_evidence = Vec::new();
        let mut notdef_evidence = Vec::new();
        for (position, glyph) in run.glyphs.iter().enumerate() {
            if glyph.cluster != start {
                continue;
            }
            let Some(evidence) = glyph_evidence_id(fragment_id, glyph_evidence_base, position)
            else {
                return push_failure(
                    out,
                    item_diagnostic(
                        text,
                        fragment_id,
                        rtl,
                        item,
                        item.range.clone(),
                        MissingGlyphReason::MappingStructuralFailure,
                    ),
                );
            };
            span_evidence.push(evidence);
            if glyph.key.glyph == 0 {
                notdef_evidence.push(evidence);
            }
        }

        // 一个 cluster envelope 可以与 grapheme 部分重叠：正常 ligature 跨多个
        // grapheme，ZWNJ 等 shaper 输出也可能落在某个 grapheme 内部。这里按
        // 半开重叠收集所有被该 envelope 覆盖的 grapheme，不要求 envelope 恰好
        // 对齐 grapheme 边界。
        let first = item
            .clusters
            .partition_point(|cluster| cluster.range.end <= start);
        let last = item
            .clusters
            .partition_point(|cluster| cluster.range.start < end);
        if first >= last {
            let mut diagnostic = item_diagnostic(
                text,
                fragment_id,
                rtl,
                item,
                item.range.clone(),
                MissingGlyphReason::MappingStructuralFailure,
            );
            diagnostic.glyph_evidence_ids = span_evidence;
            return push_failure(out, diagnostic);
        }
        for covered_slot in &mut covered[first..last] {
            *covered_slot = true;
        }

        let mut resolutions = Vec::with_capacity(last - first);
        for cluster in &item.clusters[first..last] {
            let Some(resolution) = cluster.resolution.as_ref() else {
                let mut diagnostic = item_diagnostic(
                    text,
                    fragment_id,
                    rtl,
                    item,
                    item.range.clone(),
                    MissingGlyphReason::MappingStructuralFailure,
                );
                diagnostic.glyph_evidence_ids = span_evidence;
                return push_failure(out, diagnostic);
            };
            resolutions.push(resolution);
        }
        let primary_face = resolutions[0].primary_face().clone();
        let selected_face = resolutions[0].render_face().clone();
        for resolution in &resolutions[1..] {
            if resolution.primary_face() != &primary_face
                || resolution.render_face() != &selected_face
            {
                let mut diagnostic = item_diagnostic(
                    text,
                    fragment_id,
                    rtl,
                    item,
                    item.range.clone(),
                    MissingGlyphReason::MappingStructuralFailure,
                );
                diagnostic.glyph_evidence_ids = span_evidence;
                return push_failure(out, diagnostic);
            }
        }

        let reason = span_coverage_reason(&resolutions).or_else(|| {
            (notdef_counts[offset_index] > 0).then_some(MissingGlyphReason::GlyphZeroAfterShaping)
        });
        let Some(reason) = reason else {
            continue;
        };
        let glyph_evidence_ids = if reason == MissingGlyphReason::GlyphZeroAfterShaping {
            notdef_evidence
        } else {
            span_evidence
        };

        let mut candidate_faces = Vec::new();
        for resolution in &resolutions {
            for face in resolution.candidate_faces() {
                if !candidate_faces.contains(face) {
                    candidate_faces.push(face.clone());
                }
            }
        }

        let mut diagnostic = item_diagnostic(text, fragment_id, rtl, item, start..end, reason);
        diagnostic.primary_face = Some(primary_face);
        diagnostic.candidate_faces = candidate_faces;
        diagnostic.selected_face = Some(selected_face);
        diagnostic.glyph_evidence_ids = glyph_evidence_ids;
        diagnostic.notdef_count = notdef_counts[offset_index];
        out.push(diagnostic);
    }

    // 没有 glyph output 的 grapheme（例如整段被 shaper 消除）没有 shaping
    // cluster span；仍按 grapheme 自身范围保留覆盖诊断，notdef_count 为 0。
    for (index, cluster) in item.clusters.iter().enumerate() {
        if covered[index] {
            continue;
        }
        let Some(resolution) = cluster.resolution.as_ref() else {
            continue;
        };
        let reason = match single_cluster_coverage_reason(resolution) {
            Some(reason) => reason,
            None if text[cluster.range.clone()]
                .chars()
                .any(crate::font_engine::MyFontEngine::coverage_requires_glyph) =>
            {
                MissingGlyphReason::NoGlyphOutput
            }
            // soft hyphen 与 default-ignorable format 字符由 shaper/排版层解释，
            // 本就不要求独立字形；其 resolution 为 FullyCovered 时无 glyph output
            // 是预期行为，不得误报缺字。
            None => continue,
        };
        let mut diagnostic =
            item_diagnostic(text, fragment_id, rtl, item, cluster.range.clone(), reason);
        diagnostic.primary_face = Some(resolution.primary_face().clone());
        diagnostic.candidate_faces = resolution.candidate_faces().to_vec();
        diagnostic.selected_face = Some(resolution.render_face().clone());
        diagnostic.glyph_evidence_ids = Vec::new();
        diagnostic.notdef_count = 0;
        out.push(diagnostic);
    }

    Some(())
}

#[cfg(feature = "shaping")]
fn single_cluster_coverage_reason(resolution: &ClusterResolution) -> Option<MissingGlyphReason> {
    match resolution.coverage() {
        ClusterCoverage::FullyCovered { .. } => None,
        ClusterCoverage::PartiallyCovered { .. } | ClusterCoverage::Missing { .. } => {
            Some(if resolution.missing_anywhere().is_empty() {
                MissingGlyphReason::NoSingleFaceCoversCluster
            } else {
                MissingGlyphReason::MissingCmap
            })
        }
        ClusterCoverage::SequenceUnsupported { .. } => Some(MissingGlyphReason::PartialSequence),
        ClusterCoverage::ContextUnsafe { .. } => {
            Some(MissingGlyphReason::ComplexScriptContextUnsafe)
        }
    }
}

#[cfg(feature = "shaping")]
fn span_coverage_reason(resolutions: &[&ClusterResolution]) -> Option<MissingGlyphReason> {
    let mut missing = false;
    let mut missing_anywhere = false;
    let mut sequence_unsupported = false;
    let mut context_unsafe = false;
    for resolution in resolutions {
        match resolution.coverage() {
            ClusterCoverage::FullyCovered { .. } => {}
            ClusterCoverage::PartiallyCovered { .. } | ClusterCoverage::Missing { .. } => {
                missing = true;
                missing_anywhere |= !resolution.missing_anywhere().is_empty();
            }
            ClusterCoverage::SequenceUnsupported { .. } => sequence_unsupported = true,
            ClusterCoverage::ContextUnsafe { .. } => context_unsafe = true,
        }
    }
    if missing {
        Some(if missing_anywhere {
            MissingGlyphReason::MissingCmap
        } else {
            MissingGlyphReason::NoSingleFaceCoversCluster
        })
    } else if sequence_unsupported {
        Some(MissingGlyphReason::PartialSequence)
    } else if context_unsafe {
        Some(MissingGlyphReason::ComplexScriptContextUnsafe)
    } else {
        None
    }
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
    #[cfg(feature = "shaping")]
    use crate::text::mapping::{
        GraphemeAssociationCompleteness, MappedGrapheme, MappedLayoutCluster, MappedLayoutFragment,
        OwnershipAccountingCompleteness, SourcePartitionCompleteness, ValidOwnershipAvailability,
    };
    use crate::text::{GlyphKey, ShapedGlyph};
    #[cfg(feature = "shaping")]
    use crate::{FontEngine, MyFontEngine};
    #[cfg(feature = "shaping")]
    use std::collections::BTreeSet;
    #[cfg(feature = "shaping")]
    use y901_ui::TextDirection;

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

    #[cfg(feature = "shaping")]
    fn fixture_engine() -> MyFontEngine {
        let mut engine = MyFontEngine::new(
            crate::test_fonts::latin(),
            16.0,
            y901_ui::Size::new(8.0, 16.0),
        )
        .expect("engine");
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));
        engine
    }

    #[cfg(feature = "shaping")]
    fn full_resolution(primary: &ResolvedFaceId) -> ClusterResolution {
        ClusterResolution::new(
            ClusterCoverage::FullyCovered {
                face: primary.clone(),
            },
            primary.clone(),
            vec![primary.clone()],
            0,
            primary.clone(),
            Vec::new(),
        )
    }

    #[cfg(feature = "shaping")]
    fn cluster_run(
        range: std::ops::Range<usize>,
        rtl: bool,
        glyphs: Vec<(u32, usize)>,
    ) -> ShapedRun {
        ShapedRun {
            range,
            rtl,
            glyphs: glyphs
                .into_iter()
                .map(|(glyph, cluster)| ShapedGlyph {
                    key: GlyphKey::new(0, glyph),
                    x: 0.0,
                    y: 0.0,
                    advance: 8.0,
                    cluster,
                })
                .collect(),
            width: 0.0,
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
        assert!(!needs_shaping("\u{2D30}")); // Tifinagh 仍是简单 LTR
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
    fn extended_joining_and_brahmic_scripts_need_shaping() {
        for (label, text) in [
            ("Mongolian", "\u{1820}"),
            ("Phags-Pa", "\u{A840}"),
            ("Syriac", "\u{0710}"),
            ("NKo", "\u{07CA}"),
            ("Adlam", "\u{1E900}"),
            ("Hanifi Rohingya", "\u{10D00}"),
            ("Mandaic", "\u{0840}"),
            ("Manichaean", "\u{10AC0}"),
            ("Chorasmian", "\u{10FB0}"),
            ("Old Uyghur", "\u{10F70}"),
            ("Psalter Pahlavi", "\u{10B80}"),
            ("Sogdian", "\u{10F30}"),
            ("Thaana", "\u{0780}"),
            ("Cypriot", "\u{10800}"),
            ("Meroitic Cursive", "\u{109A0}"),
            ("Meroitic Hieroglyphs", "\u{10980}"),
            ("Old Turkic", "\u{10C00}"),
            ("Sidetic", "\u{10940}"),
            ("Kawi", "\u{11F04}"),
            ("Nag Mundari", "\u{1E4D0}"),
            ("Tulu Tigalari", "\u{11380}"),
            ("Gurung Khema", "\u{16100}"),
            ("Ol Onal", "\u{1E5D0}"),
            ("Tagalog", "\u{1700}"),
            ("Tagbanwa", "\u{1760}"),
            ("Kharoshthi", "\u{10A00}"),
            ("Zanabazar Square", "\u{11A00}"),
        ] {
            assert!(needs_shaping(text), "{label} must enter the shaped path");
        }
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
        let mapping = MappedLayout {
            fragments: (0..text.len())
                .map(|index| MappedLayoutFragment {
                    range: index..index + 1,
                    rtl: false,
                    glyph_clusters: vec![index],
                    clusters: vec![MappedLayoutCluster {
                        item_index: 0,
                        anchor: index,
                        range: index..index + 1,
                        glyph_indices: vec![0],
                        grapheme_ids: vec![index as u32],
                    }],
                    source_completeness: SourcePartitionCompleteness::Partial,
                    association_completeness: GraphemeAssociationCompleteness::Partial,
                })
                .collect(),
            graphemes: (0..text.len())
                .map(|index| MappedGrapheme {
                    id: index as u32,
                    range: index..index + 1,
                })
                .collect(),
            source_completeness: SourcePartitionCompleteness::Complete,
            ownership_accounting_completeness: OwnershipAccountingCompleteness::Complete,
            valid_ownership_availability: ValidOwnershipAvailability::Available,
            association_completeness: GraphemeAssociationCompleteness::Complete,
        };

        reset_caret_run_probes();
        let stops = caret_stops(&text, &runs, &mapping).expect("caret stops");
        let probes = caret_run_probe_count();

        assert_eq!(stops.len(), text.len() + 1);
        assert!(
            probes <= stops.len() + 1,
            "caret table 不能逐边界扫描所有 run：{} 个边界探测了 {} 次",
            stops.len(),
            probes
        );
    }

    #[cfg(feature = "shaping")]
    fn shape_build(
        engine: &MyFontEngine,
        text: &str,
        direction: TextDirection,
    ) -> ShapedLayoutBuild {
        shape_text_with_cluster_choice(
            text,
            16.0,
            direction,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |face| FontEngine::shaping_face(engine, face),
        )
        .expect("mapping-validated shaping")
    }

    #[cfg(feature = "shaping")]
    fn shape_with_resolution(
        engine: &MyFontEngine,
        text: &str,
        direction: TextDirection,
    ) -> ShapedLayoutReport {
        let build = shape_build(engine, text, direction);
        let ownership_completeness =
            project_ownership_completeness(build.mapping.ownership_accounting_completeness);
        let association_completeness =
            project_association_completeness(build.mapping.association_completeness);
        ShapedLayoutReport {
            layout: build.layout,
            diagnostics: build.diagnostics.diagnostics,
            diagnostics_dropped: build.diagnostics.dropped_events,
            ownership_completeness,
            association_completeness,
            report: build.report,
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_empty_text_uses_empty_mapping_without_failure() {
        let engine = fixture_engine();
        let build = shape_build(&engine, "", TextDirection::Auto);

        assert_eq!(
            build.mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert!(build.mapping.graphemes.is_empty());
        assert!(build.mapping.fragments.is_empty());
        assert!(build.layout.glyphs.is_empty());
        assert_eq!(
            build
                .layout
                .carets
                .iter()
                .map(|caret| (caret.byte, caret.x))
                .collect::<Vec<_>>(),
            vec![(0, 0.0)]
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_shaping_mapping_binds_clusters_to_global_graphemes_and_carets() {
        let engine = fixture_engine();
        let text = "e\u{0301}x";
        let build = shape_build(&engine, text, TextDirection::Auto);

        assert_eq!(
            build.mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            build.mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            build.mapping.graphemes,
            vec![
                MappedGrapheme { id: 0, range: 0..3 },
                MappedGrapheme { id: 1, range: 3..4 },
            ]
        );
        assert_eq!(build.mapping.fragments.len(), 1);
        let fragment = &build.mapping.fragments[0];
        assert_eq!(fragment.range, 0..text.len());
        assert_eq!(fragment.glyph_clusters.len(), build.layout.glyphs.len());
        assert!(build
            .layout
            .glyphs
            .iter()
            .all(|glyph| matches!(glyph.cluster, 0 | 3)));

        let combining = fragment
            .clusters
            .iter()
            .find(|cluster| cluster.anchor == 0)
            .expect("combining grapheme cluster");
        assert_eq!(combining.grapheme_ids, vec![0]);
        let latin_x = fragment
            .clusters
            .iter()
            .find(|cluster| cluster.anchor == 3)
            .expect("x cluster");
        assert_eq!(latin_x.grapheme_ids, vec![1]);

        assert_eq!(
            build
                .layout
                .carets
                .iter()
                .map(|caret| caret.byte)
                .collect::<Vec<_>>(),
            vec![0, 3, text.len()]
        );
        let x_after_combining = build.layout.caret_x(3);
        assert_eq!(build.layout.caret_offset(x_after_combining), 3);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_bidi_shaping_uses_logical_anchors_across_visual_runs() {
        let engine = fixture_engine();
        let text = "abc مرحبا";
        let build = shape_build(&engine, text, TextDirection::Auto);

        assert_eq!(
            build.mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert!(build.mapping.fragments.len() >= 2);
        assert!(build.mapping.fragments.iter().any(|fragment| fragment.rtl));

        let mut ranges = build
            .mapping
            .fragments
            .iter()
            .map(|fragment| fragment.range.clone())
            .collect::<Vec<_>>();
        ranges.sort_by_key(|range| range.start);
        assert_eq!(ranges.first().map(|range| range.start), Some(0));
        assert_eq!(ranges.last().map(|range| range.end), Some(text.len()));
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }

        let grapheme_starts = build
            .mapping
            .graphemes
            .iter()
            .map(|grapheme| grapheme.range.start)
            .collect::<BTreeSet<_>>();
        assert!(build
            .layout
            .glyphs
            .iter()
            .all(|glyph| grapheme_starts.contains(&glyph.cluster)));
        assert!(build
            .layout
            .glyphs
            .windows(2)
            .all(|pair| pair[0].x <= pair[1].x));

        let mut expected_carets = grapheme_starts.into_iter().collect::<Vec<_>>();
        expected_carets.push(text.len());
        expected_carets.dedup();
        assert_eq!(
            build
                .layout
                .carets
                .iter()
                .map(|caret| caret.byte)
                .collect::<Vec<_>>(),
            expected_carets
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn production_mapping_accepts_fragments_that_split_a_grapheme() {
        let text = "e\u{0301}x";
        let no_glyphs: [ShapedGlyphEvidence; 0] = [];
        let first_items = [ShapedItemEvidence {
            item_index: 0,
            range: 0..1,
            glyphs: &no_glyphs,
        }];
        let second_items = [ShapedItemEvidence {
            item_index: 0,
            range: 1..text.len(),
            glyphs: &no_glyphs,
        }];
        let fragments = [
            ShapedFragmentEvidence {
                range: 0..1,
                rtl: false,
                items: &first_items,
            },
            ShapedFragmentEvidence {
                range: 1..text.len(),
                rtl: false,
                items: &second_items,
            },
        ];
        let mapping = validate_shaped_layout(text, &fragments)
            .expect("fragment 可以在 grapheme 内部切分，由 association 表达共享关系");
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(mapping.graphemes.len(), 2);
        assert_eq!(mapping.fragments.len(), 2);
        assert_eq!(mapping.fragments[0].range, 0..1);
        assert_eq!(mapping.fragments[1].range, 1..text.len());
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn production_mapping_rejects_invalid_glyph_anchors() {
        let text = "a";
        let glyphs = [ShapedGlyphEvidence {
            glyph_id: 1,
            local_cluster: 1,
        }];
        let items = [ShapedItemEvidence {
            item_index: 0,
            range: 0..text.len(),
            glyphs: &glyphs,
        }];
        let fragments = [ShapedFragmentEvidence {
            range: 0..text.len(),
            rtl: false,
            items: &items,
        }];
        let failure = validate_shaped_layout(text, &fragments)
            .expect_err("无效 glyph anchor 不能被静默转换为成功布局");
        assert_eq!(
            failure.reason,
            MappedLayoutFailureReason::InvalidClusterAnchor
        );
        assert_eq!(failure.fragment_id, Some(FragmentId(0)));
        assert_eq!(failure.glyph_index, Some(0));
        assert_eq!(failure.source_range, Some(0..text.len()));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn production_mapping_reports_fragment_local_glyph_index() {
        let text = "abc";
        let first_glyphs = [ShapedGlyphEvidence {
            glyph_id: 1,
            local_cluster: 0,
        }];
        let second_glyphs = [ShapedGlyphEvidence {
            glyph_id: 2,
            local_cluster: 1,
        }];
        let no_glyphs: [ShapedGlyphEvidence; 0] = [];
        let first_items = [ShapedItemEvidence {
            item_index: 0,
            range: 0..1,
            glyphs: &first_glyphs,
        }];
        let second_items = [
            ShapedItemEvidence {
                item_index: 0,
                range: 1..2,
                glyphs: &second_glyphs,
            },
            ShapedItemEvidence {
                item_index: 1,
                range: 2..3,
                glyphs: &no_glyphs,
            },
        ];
        let fragments = [
            ShapedFragmentEvidence {
                range: 0..1,
                rtl: false,
                items: &first_items,
            },
            ShapedFragmentEvidence {
                range: 1..3,
                rtl: false,
                items: &second_items,
            },
        ];
        let failure = validate_shaped_layout(text, &fragments)
            .expect_err("第二个 fragment 的 anchor 位于 fragment 内但在 item 外，必须失败");
        assert_eq!(
            failure.reason,
            MappedLayoutFailureReason::InvalidClusterAnchor
        );
        assert_eq!(failure.fragment_id, Some(FragmentId(1)));
        assert_eq!(
            failure.glyph_index,
            Some(0),
            "GlyphEvidenceId.glyph_index 是 fragment-local，不得跨 fragment 累加"
        );
        assert_eq!(failure.source_range, Some(1..2));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn production_mapping_preserves_no_glyph_item_accounting() {
        let text = "ab";
        let glyphs = [ShapedGlyphEvidence {
            glyph_id: 5,
            local_cluster: 0,
        }];
        let no_glyphs: [ShapedGlyphEvidence; 0] = [];
        let items = [
            ShapedItemEvidence {
                item_index: 0,
                range: 0..1,
                glyphs: &glyphs,
            },
            ShapedItemEvidence {
                item_index: 1,
                range: 1..2,
                glyphs: &no_glyphs,
            },
        ];
        let fragments = [ShapedFragmentEvidence {
            range: 0..text.len(),
            rtl: false,
            items: &items,
        }];

        let mapping = validate_shaped_layout(text, &fragments).expect("mapping");
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
        assert_eq!(
            project_association_completeness(mapping.association_completeness),
            AssociationCompleteness::Partial
        );
        assert_eq!(mapping.fragments[0].glyph_clusters, vec![0]);
        assert_eq!(mapping.fragments[0].clusters.len(), 1);
        assert_eq!(mapping.fragments[0].clusters[0].range, 0..1);
        assert_eq!(mapping.fragments[0].clusters[0].grapheme_ids, vec![0]);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_missing_glyph_is_owned_but_not_structural_layout_failure() {
        let engine = fixture_engine();
        let text = "\u{10FFFD}";
        let build = shape_build(&engine, text, TextDirection::Auto);

        assert_eq!(
            build.mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            build.mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            build.mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
        assert!(!build.layout.glyphs.is_empty());
        assert!(build.layout.glyphs.iter().all(|glyph| glyph.glyph == 0));
        assert!(build.layout.glyphs.iter().all(|glyph| glyph.cluster == 0));
        assert!(build.mapping.fragments[0]
            .clusters
            .iter()
            .any(|cluster| cluster.anchor == 0));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_split_grapheme_bidi_runs_share_one_global_grapheme_without_inner_caret() {
        let engine = fixture_engine();
        let text = "\u{0600}\u{0627}";
        assert_eq!(text.len(), 4);
        let runs = [
            ShapingRun {
                range: 2..4,
                rtl: true,
            },
            ShapingRun {
                range: 0..2,
                rtl: false,
            },
        ];
        let build = shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |face| FontEngine::shaping_face(&engine, face),
        )
        .expect("legal Bidi split grapheme must stay mapping-valid");

        assert_eq!(
            build.mapping.graphemes,
            vec![MappedGrapheme { id: 0, range: 0..4 }]
        );
        assert_eq!(build.mapping.fragments.len(), 2);
        let first = &build.mapping.fragments[0];
        assert_eq!(first.range, 2..4);
        assert!(first.rtl);
        assert_eq!(first.glyph_clusters, vec![2]);
        assert_eq!(first.clusters.len(), 1);
        assert_eq!(first.clusters[0].anchor, 2);
        assert_eq!(first.clusters[0].range, 2..4);
        assert_eq!(first.clusters[0].grapheme_ids, vec![0]);

        let second = &build.mapping.fragments[1];
        assert_eq!(second.range, 0..2);
        assert!(!second.rtl);
        assert_eq!(second.glyph_clusters, vec![0]);
        assert_eq!(second.clusters.len(), 1);
        assert_eq!(second.clusters[0].anchor, 0);
        assert_eq!(second.clusters[0].range, 0..2);
        assert_eq!(second.clusters[0].grapheme_ids, vec![0]);

        assert_eq!(
            build
                .layout
                .carets
                .iter()
                .map(|caret| caret.byte)
                .collect::<Vec<_>>(),
            vec![0, 4],
            "split grapheme 不能在内部字节 2 发明 caret"
        );
        assert!(build
            .layout
            .carets
            .iter()
            .all(|caret| caret.x.is_finite() && caret.x >= 0.0));
        assert_eq!(
            build
                .layout
                .glyphs
                .iter()
                .map(|glyph| glyph.cluster)
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([0, 2]),
            "glyph anchor 可以落在 fragment 内的合法 UTF-8 边界，但必须来自真实 cluster"
        );
        assert!(
            build.layout.glyphs.iter().any(|glyph| glyph.glyph != 0),
            "阿拉伯字母必须产出真实字形，glyph 0 仍由 mapping 正常记账：{:?}",
            build.layout.glyphs
        );

        let mut visual = build.visual_carets.clone();
        visual.sort_by_key(|stop| stop.byte);
        assert_eq!(
            visual
                .iter()
                .map(|stop| (stop.byte, stop.run_index))
                .collect::<Vec<_>>(),
            vec![(0, 1), (4, 0)],
            "视觉 caret 只保留全局 grapheme 边界和行尾"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn partial_cluster_reports_no_single_face_and_keeps_notdef_count() {
        let engine = fixture_engine();
        let text = "中\u{301}";
        let report = shape_with_resolution(&engine, text, TextDirection::Auto);

        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(
            report.ownership_completeness,
            OwnershipCompleteness::Complete
        );
        assert_eq!(
            report.association_completeness,
            AssociationCompleteness::Complete
        );
        let diagnostic = &report.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.codepoints, vec![0x4E2D, 0x0301]);
        assert_eq!(diagnostic.script, Some(Script::Han));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(
            diagnostic.reason,
            MissingGlyphReason::NoSingleFaceCoversCluster
        );
        assert_eq!(
            diagnostic.primary_face.as_ref(),
            engine.face_slot(0).map(|slot| slot.id())
        );
        assert_eq!(
            diagnostic.selected_face.as_ref(),
            engine.face_slot(1).map(|slot| slot.id())
        );
        assert!(diagnostic
            .candidate_faces
            .iter()
            .any(|face| Some(face) == diagnostic.primary_face.as_ref()));
        assert!(diagnostic
            .candidate_faces
            .iter()
            .any(|face| Some(face) == diagnostic.selected_face.as_ref()));
        assert_eq!(
            diagnostic.glyph_evidence_ids.len(),
            report.layout.glyphs.len()
        );
        for (index, evidence) in diagnostic.glyph_evidence_ids.iter().enumerate() {
            assert_eq!(evidence.fragment(), FragmentId(0));
            assert_eq!(evidence.glyph_index(), index as u32);
        }
        let actual_notdefs = report
            .layout
            .glyphs
            .iter()
            .filter(|glyph| glyph.glyph == 0)
            .count();
        assert!(actual_notdefs >= 1, "前置：该 fixture 组合应触发 glyph 0");
        assert_eq!(diagnostic.notdef_count, actual_notdefs);
        assert!(report
            .layout
            .glyphs
            .iter()
            .filter(|glyph| glyph.glyph == 0)
            .all(|glyph| glyph.face == 1));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn zwj_family_sequence_aggregates_all_notdefs_for_one_cluster() {
        let engine = fixture_engine();
        let text = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let report = shape_with_resolution(&engine, text, TextDirection::Auto);

        assert_eq!(report.diagnostics.len(), 1);
        let diagnostic = &report.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.reason, MissingGlyphReason::MissingCmap);
        assert_eq!(
            diagnostic.selected_face.as_ref(),
            engine.face_slot(0).map(|slot| slot.id()),
            "无基字覆盖时必须选主面，而不是静默借用其它面"
        );
        let actual_notdefs = report
            .layout
            .glyphs
            .iter()
            .filter(|glyph| glyph.glyph == 0)
            .count();
        assert!(actual_notdefs > 1, "前置：ZWJ 家庭序列应产生多个 glyph 0");
        assert_eq!(
            diagnostic.notdef_count, actual_notdefs,
            "同一 cluster 的多个 glyph 0 必须聚合成一条诊断"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn fully_mapped_text_and_sequences_do_not_invent_diagnostics() {
        let engine = fixture_engine();
        for (text, direction) in [
            ("e\u{301}", TextDirection::Auto),
            ("مرحبا", TextDirection::Auto),
            ("سلام", TextDirection::Auto),
            ("👍🏽", TextDirection::Auto),
            ("🇨🇳", TextDirection::Auto),
        ] {
            let report = shape_with_resolution(&engine, text, direction);
            assert!(
                report.diagnostics.is_empty(),
                "{text:?} 不应生成缺字诊断：{:?}",
                report.diagnostics
            );
            assert_eq!(
                report.ownership_completeness,
                OwnershipCompleteness::Complete
            );
            assert_eq!(
                report.association_completeness,
                AssociationCompleteness::Complete
            );
            assert!(
                report.layout.glyphs.iter().all(|glyph| glyph.glyph != 0),
                "{text:?} 当前 fixture 路径下不应产生 glyph 0"
            );
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn unsupported_variation_sequence_reports_partial_sequence_without_notdef() {
        let engine = fixture_engine();
        let text = "❤️";
        let report = shape_with_resolution(&engine, text, TextDirection::Auto);
        assert_eq!(report.diagnostics.len(), 1);
        let diagnostic = &report.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.codepoints, vec![0x2764, 0xFE0F]);
        assert_eq!(diagnostic.reason, MissingGlyphReason::PartialSequence);
        assert_eq!(diagnostic.notdef_count, 0);
        assert_eq!(
            report.ownership_completeness,
            OwnershipCompleteness::Complete
        );
        assert_eq!(
            report.association_completeness,
            AssociationCompleteness::Complete
        );
        assert!(report.layout.glyphs.iter().all(|glyph| glyph.glyph != 0));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn glyph_zero_association_uses_logical_byte_offset_in_rtl_visual_order() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = ClusterResolution::new(
            ClusterCoverage::FullyCovered {
                face: primary.clone(),
            },
            primary.clone(),
            vec![primary.clone()],
            0,
            primary,
            Vec::new(),
        );
        let text = "مر";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Arabic,
            clusters: vec![
                PlannedCluster {
                    range: 0..2,
                    resolution: Some(resolution.clone()),
                },
                PlannedCluster {
                    range: 2..4,
                    resolution: Some(resolution),
                },
            ],
        };
        // RTL 视觉顺序先出现逻辑末尾的 glyph；关联仍必须按 glyph.cluster 查找。
        let run = ShapedRun {
            range: 0..text.len(),
            rtl: true,
            glyphs: vec![
                ShapedGlyph {
                    key: GlyphKey::new(0, 12),
                    x: 0.0,
                    y: 0.0,
                    advance: 8.0,
                    cluster: 2,
                },
                ShapedGlyph {
                    key: GlyphKey::new(0, 0),
                    x: 8.0,
                    y: 0.0,
                    advance: 8.0,
                    cluster: 0,
                },
            ],
            width: 16.0,
        };

        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, true, &item, &run, &mut sink)
                .is_some()
        );
        assert_eq!(sink.diagnostics.len(), 1);
        let diagnostic = &sink.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..2);
        assert_eq!(diagnostic.codepoints, vec!['م' as u32]);
        assert_eq!(diagnostic.direction, Some(TextDirection::Rtl));
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.reason, MissingGlyphReason::GlyphZeroAfterShaping);
        assert_eq!(diagnostic.notdef_count, 1);
        assert_eq!(
            diagnostic.glyph_evidence_ids,
            vec![GlyphEvidenceId::new(FragmentId(0), 1)]
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn merged_glyphs_do_not_assume_one_glyph_per_scalar() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = ClusterResolution::new(
            ClusterCoverage::FullyCovered {
                face: primary.clone(),
            },
            primary.clone(),
            vec![primary.clone()],
            0,
            primary,
            Vec::new(),
        );
        let text = "fi";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Latin,
            clusters: vec![
                PlannedCluster {
                    range: 0..1,
                    resolution: Some(resolution.clone()),
                },
                PlannedCluster {
                    range: 1..2,
                    resolution: Some(resolution),
                },
            ],
        };
        let run = ShapedRun {
            range: 0..text.len(),
            rtl: false,
            glyphs: vec![ShapedGlyph {
                key: GlyphKey::new(0, 42),
                x: 0.0,
                y: 0.0,
                advance: 12.0,
                cluster: 0,
            }],
            width: 12.0,
        };

        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                .is_some()
        );
        assert!(
            sink.diagnostics.is_empty(),
            "正常连字只能产生一个 glyph，不能因此制造缺字诊断：{:?}",
            sink.diagnostics
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn diagnostics_deduplicate_and_respect_the_per_layout_cap() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let secondary = engine.face_slot(1).expect("secondary").id().clone();
        let cap_text = "x".repeat(MAX_MISSING_GLYPH_DIAGNOSTICS + 8);
        let template = MissingGlyphDiagnostic {
            source_range: SourceRange::from_text_range(&cap_text, 0..1).expect("source range"),
            codepoints: vec!['A' as u32],
            script: Some(Script::Latin),
            direction: Some(TextDirection::Ltr),
            fragment_id: Some(FragmentId(0)),
            glyph_evidence_ids: vec![GlyphEvidenceId::new(FragmentId(0), 0)],
            primary_face: Some(primary.clone()),
            candidate_faces: vec![primary.clone()],
            selected_face: Some(primary.clone()),
            reason: MissingGlyphReason::GlyphZeroAfterShaping,
            notdef_count: 1,
        };
        let mut dedup = MissingGlyphDiagnosticSink::default();
        dedup.push(template.clone());
        let mut merged = template.clone();
        merged.glyph_evidence_ids = vec![GlyphEvidenceId::new(FragmentId(0), 1)];
        merged.candidate_faces = vec![primary.clone(), secondary.clone()];
        merged.notdef_count = 2;
        dedup.push(merged);
        assert_eq!(dedup.diagnostics.len(), 1, "同一诊断身份必须去重");
        assert_eq!(dedup.diagnostics[0].notdef_count, 3);
        assert_eq!(
            dedup.diagnostics[0].glyph_evidence_ids,
            vec![
                GlyphEvidenceId::new(FragmentId(0), 0),
                GlyphEvidenceId::new(FragmentId(0), 1),
            ]
        );
        assert_eq!(
            dedup.diagnostics[0].candidate_faces,
            vec![primary.clone(), secondary]
        );
        assert_eq!(dedup.dropped_events, 0);

        let mut out = MissingGlyphDiagnosticSink::default();
        for index in 0..MAX_MISSING_GLYPH_DIAGNOSTICS + 8 {
            let mut diagnostic = template.clone();
            diagnostic.source_range =
                SourceRange::from_text_range(&cap_text, index..index + 1).expect("source range");
            diagnostic.codepoints = vec![0xE000 + index as u32];
            out.push(diagnostic);
        }
        assert_eq!(
            out.diagnostics.len(),
            MAX_MISSING_GLYPH_DIAGNOSTICS,
            "单次 layout 的诊断数量必须有明确上限"
        );
        assert_eq!(
            out.dropped_events, 8,
            "超过上限的诊断事件必须记录 dropped 数量"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_rustybuzz_shaping_merges_fi_across_graphemes() {
        let latin = crate::test_fonts::latin();
        let fi = crate::text::shape_run(&latin, "fi", 16.0, 0).expect("shape fi");
        assert_eq!(fi.range, 0..2);
        assert_eq!(
            fi.glyphs.len(),
            1,
            "DejaVu Sans liga 应把 f+i 合成一个 glyph：{:?}",
            fi.glyphs
        );
        assert_eq!(fi.glyphs[0].cluster, 0);
        assert_ne!(fi.glyphs[0].key.glyph, 0);

        let fix = crate::text::shape_run(&latin, "fix", 16.0, 0).expect("shape fix");
        assert_eq!(
            fix.glyphs
                .iter()
                .map(|glyph| glyph.cluster)
                .collect::<Vec<_>>(),
            vec![0, 2],
            "fi 合并后 x 仍应有独立 cluster offset：{:?}",
            fix.glyphs
        );

        let build = shape_build(&fixture_engine(), "fi", TextDirection::Auto);
        assert_eq!(
            build.mapping.graphemes,
            vec![
                MappedGrapheme { id: 0, range: 0..1 },
                MappedGrapheme { id: 1, range: 1..2 },
            ]
        );
        assert_eq!(build.mapping.fragments.len(), 1);
        let fragment = &build.mapping.fragments[0];
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(fragment.clusters[0].anchor, 0);
        assert_eq!(fragment.clusters[0].range, 0..2);
        assert_eq!(
            fragment.clusters[0].grapheme_ids,
            vec![0, 1],
            "跨多个 grapheme 的真实 ligature 必须保留精确 GraphemeId 集合"
        );
        assert_eq!(fragment.glyph_clusters, vec![0]);
        assert_eq!(build.layout.glyphs.len(), 1);
        assert_ne!(build.layout.glyphs[0].glyph, 0);
        assert_eq!(
            build.mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn cross_grapheme_shaping_cluster_reports_full_source_span() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        let text = "fi";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Latin,
            clusters: vec![
                PlannedCluster {
                    range: 0..1,
                    resolution: Some(resolution.clone()),
                },
                PlannedCluster {
                    range: 1..2,
                    resolution: Some(resolution),
                },
            ],
        };

        // 真实 rustybuzz 输出证明 fi 属于一个跨 grapheme 的 shaping cluster；
        // 随后把该 glyph 改成 glyph 0，验证诊断关联逻辑（不是宣称真实字体缺字）。
        let mut run =
            crate::text::shape_run(&crate::test_fonts::latin(), text, 16.0, 0).expect("shape fi");
        assert_eq!(run.glyphs.len(), 1, "前置：真实 shaping 必须合并 fi");
        run.glyphs[0].key = GlyphKey::new(0, 0);
        run.glyphs.push(ShapedGlyph {
            key: GlyphKey::new(0, 0),
            x: 0.0,
            y: 0.0,
            advance: 0.0,
            cluster: 0,
        });
        run.range = 0..text.len();

        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                .is_some()
        );
        assert_eq!(sink.diagnostics.len(), 1);
        let diagnostic = &sink.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..2);
        assert_eq!(diagnostic.codepoints, vec!['f' as u32, 'i' as u32]);
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(
            diagnostic.notdef_count, 2,
            "同一 shaping cluster 的多个 glyph 0 必须聚合"
        );
        assert_eq!(diagnostic.reason, MissingGlyphReason::GlyphZeroAfterShaping);
        assert_eq!(
            diagnostic.glyph_evidence_ids,
            vec![
                GlyphEvidenceId::new(FragmentId(0), 0),
                GlyphEvidenceId::new(FragmentId(0), 1),
            ]
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn adjacent_shaping_clusters_keep_separate_source_spans() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        let text = "fix";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Latin,
            clusters: vec![
                PlannedCluster {
                    range: 0..1,
                    resolution: Some(resolution.clone()),
                },
                PlannedCluster {
                    range: 1..2,
                    resolution: Some(resolution.clone()),
                },
                PlannedCluster {
                    range: 2..3,
                    resolution: Some(resolution),
                },
            ],
        };

        let mut run =
            crate::text::shape_run(&crate::test_fonts::latin(), text, 16.0, 0).expect("shape fix");
        assert_eq!(
            run.glyphs
                .iter()
                .map(|glyph| glyph.cluster)
                .collect::<Vec<_>>(),
            vec![0, 2],
            "前置：fi 合并后 x 保留独立 offset"
        );
        for glyph in &mut run.glyphs {
            glyph.key = GlyphKey::new(0, 0);
        }
        run.range = 0..text.len();

        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                .is_some()
        );
        assert_eq!(sink.diagnostics.len(), 2);
        assert_eq!(sink.diagnostics[0].source_range.as_range(), 0..2);
        assert_eq!(sink.diagnostics[0].codepoints, vec!['f' as u32, 'i' as u32]);
        assert_eq!(sink.diagnostics[0].notdef_count, 1);
        assert_eq!(
            sink.diagnostics[0].glyph_evidence_ids,
            vec![GlyphEvidenceId::new(FragmentId(0), 0)]
        );
        assert_eq!(sink.diagnostics[1].source_range.as_range(), 2..3);
        assert_eq!(sink.diagnostics[1].codepoints, vec!['x' as u32]);
        assert_eq!(sink.diagnostics[1].notdef_count, 1);
        assert_eq!(
            sink.diagnostics[1].glyph_evidence_ids,
            vec![GlyphEvidenceId::new(FragmentId(0), 1)]
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn rtl_cross_grapheme_cluster_uses_logical_source_order() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        let text = "لا";
        assert_eq!(text.len(), 4);
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Arabic,
            clusters: vec![
                PlannedCluster {
                    range: 0..2,
                    resolution: Some(resolution.clone()),
                },
                PlannedCluster {
                    range: 2..4,
                    resolution: Some(resolution),
                },
            ],
        };
        // 两个 glyph 共享合并后的 cluster offset 0；视觉顺序不影响逻辑源码范围。
        let run = cluster_run(0..text.len(), true, vec![(0, 0), (0, 0)]);

        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, true, &item, &run, &mut sink)
                .is_some()
        );
        assert_eq!(sink.diagnostics.len(), 1);
        let diagnostic = &sink.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..4);
        assert_eq!(
            diagnostic.codepoints,
            vec!['ل' as u32, 'ا' as u32],
            "codepoints 必须保持原文逻辑顺序"
        );
        assert_eq!(diagnostic.direction, Some(TextDirection::Rtl));
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.notdef_count, 2);
        assert_eq!(diagnostic.reason, MissingGlyphReason::GlyphZeroAfterShaping);
        assert_eq!(
            diagnostic.glyph_evidence_ids,
            vec![
                GlyphEvidenceId::new(FragmentId(0), 0),
                GlyphEvidenceId::new(FragmentId(0), 1),
            ]
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_rustybuzz_rtl_lam_alef_merges_graphemes() {
        let latin = crate::test_fonts::latin();
        let run = crate::text::shape_run_with_context(
            &latin,
            "لا",
            16.0,
            0,
            crate::text::ShapeContext {
                rtl: true,
                script: Script::Arabic,
            },
        )
        .expect("shape lam-alef");
        assert!(run.rtl, "显式 RTL/Arabic 上下文必须产生 RTL run：{:?}", run);
        assert_eq!(
            run.glyphs.len(),
            1,
            "DejaVu Sans rlig 应把 lam+alef 合成一个 glyph：{:?}",
            run.glyphs
        );
        assert_eq!(run.glyphs[0].cluster, 0);

        let build = shape_build(&fixture_engine(), "لا", TextDirection::Auto);
        assert_eq!(
            build.mapping.graphemes,
            vec![
                MappedGrapheme { id: 0, range: 0..2 },
                MappedGrapheme { id: 1, range: 2..4 },
            ]
        );
        assert_eq!(build.mapping.fragments.len(), 1);
        let fragment = &build.mapping.fragments[0];
        assert_eq!(fragment.range, 0..4);
        assert!(fragment.rtl);
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(fragment.clusters[0].anchor, 0);
        assert_eq!(fragment.clusters[0].range, 0..4);
        assert_eq!(fragment.clusters[0].grapheme_ids, vec![0, 1]);
        assert_eq!(fragment.glyph_clusters, vec![0]);
        assert_eq!(build.layout.glyphs.len(), 1);
        assert_ne!(build.layout.glyphs[0].glyph, 0);
        assert_eq!(
            build.mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn invalid_shaping_cluster_offsets_fail_closed() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        fn one_range(range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
            vec![range]
        }
        let make_item =
            |range: std::ops::Range<usize>, clusters: Vec<std::ops::Range<usize>>| ShapingItem {
                range,
                face: 0,
                script: Script::Latin,
                clusters: clusters
                    .into_iter()
                    .map(|range| PlannedCluster {
                        range,
                        resolution: Some(resolution.clone()),
                    })
                    .collect(),
            };

        let cases = [
            ("ab", 0..2, vec![0..1, 1..2], 2),
            ("e\u{0301}", 0..3, one_range(0..3), 3),
            ("é", 0..2, one_range(0..2), 1),
            ("ab", 1..2, one_range(1..2), 0),
        ];
        for (text, range, cluster_ranges, bad_cluster) in cases {
            let item = make_item(range, cluster_ranges);
            let run = cluster_run(0..text.len(), false, vec![(0, bad_cluster)]);
            let mut sink = MissingGlyphDiagnosticSink::default();
            assert!(
                collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                    .is_none(),
                "{text:?} / cluster {bad_cluster} 必须 fail closed"
            );
            assert_eq!(sink.diagnostics.len(), 1);
            assert_eq!(
                sink.diagnostics[0].reason,
                MissingGlyphReason::InvalidClusterAnchor
            );
            assert_eq!(sink.diagnostics[0].fragment_id, Some(FragmentId(0)));
            assert_eq!(sink.diagnostics[0].direction, Some(TextDirection::Ltr));
            assert_eq!(
                sink.diagnostics[0].glyph_evidence_ids,
                vec![GlyphEvidenceId::new(FragmentId(0), 0)]
            );
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn inside_grapheme_shaping_offset_is_valid() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        let text = "e\u{0301}";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Latin,
            clusters: vec![PlannedCluster {
                range: 0..text.len(),
                resolution: Some(resolution),
            }],
        };
        let run = cluster_run(0..text.len(), false, vec![(86, 1)]);
        let mut sink = MissingGlyphDiagnosticSink::default();

        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                .is_some()
        );
        assert!(sink.diagnostics.is_empty());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn empty_shaping_item_produces_no_diagnostics() {
        let item = ShapingItem {
            range: 0..0,
            face: 0,
            script: Script::Common,
            clusters: Vec::new(),
        };
        let run = cluster_run(0..0, false, Vec::new());
        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics("", FragmentId(0), 0, false, &item, &run, &mut sink).is_some()
        );
        assert!(sink.diagnostics.is_empty());
        assert_eq!(sink.dropped_events, 0);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn coverage_diagnostic_without_glyph_uses_grapheme_range() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = ClusterResolution::new(
            ClusterCoverage::Missing {
                missing: vec!['中'],
            },
            primary.clone(),
            Vec::new(),
            0,
            primary,
            vec!['中'],
        );
        let text = "中";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Han,
            clusters: vec![PlannedCluster {
                range: 0..text.len(),
                resolution: Some(resolution),
            }],
        };
        let run = cluster_run(0..text.len(), false, Vec::new());
        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                .is_some()
        );
        assert_eq!(sink.diagnostics.len(), 1);
        let diagnostic = &sink.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.codepoints, vec!['中' as u32]);
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert!(diagnostic.glyph_evidence_ids.is_empty());
        assert_eq!(diagnostic.notdef_count, 0);
        assert_eq!(diagnostic.reason, MissingGlyphReason::MissingCmap);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_layout_reports_dropped_diagnostics_after_cap() {
        let engine = fixture_engine();
        let text = "\u{10FFFD}".repeat(MAX_MISSING_GLYPH_DIAGNOSTICS + 2);
        let report = shape_with_resolution(&engine, &text, TextDirection::Auto);
        assert_eq!(report.diagnostics.len(), MAX_MISSING_GLYPH_DIAGNOSTICS);
        assert_eq!(report.diagnostics_dropped, 2);
        assert_eq!(
            report.ownership_completeness,
            OwnershipCompleteness::Complete
        );
        assert_eq!(
            report.association_completeness,
            AssociationCompleteness::Complete
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn no_glyph_output_on_fully_covered_grapheme_is_reported() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        let text = "a";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Latin,
            clusters: vec![PlannedCluster {
                range: 0..text.len(),
                resolution: Some(resolution),
            }],
        };
        let run = cluster_run(0..text.len(), false, Vec::new());
        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(0), 0, false, &item, &run, &mut sink)
                .is_some()
        );
        assert_eq!(sink.diagnostics.len(), 1);
        let diagnostic = &sink.diagnostics[0];
        assert_eq!(diagnostic.source_range.as_range(), 0..1);
        assert_eq!(diagnostic.codepoints, vec!['a' as u32]);
        assert_eq!(diagnostic.script, Some(Script::Latin));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert!(diagnostic.glyph_evidence_ids.is_empty());
        assert_eq!(diagnostic.primary_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.selected_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.candidate_faces, vec![primary]);
        assert_eq!(diagnostic.reason, MissingGlyphReason::NoGlyphOutput);
        assert_eq!(diagnostic.notdef_count, 0);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn real_shaped_layout_does_not_report_soft_hyphen_as_no_glyph_output() {
        let engine = fixture_engine();
        let visible = shape_with_resolution(&engine, "abcd", TextDirection::Auto);
        let soft = shape_with_resolution(&engine, "ab\u{00AD}cd", TextDirection::Auto);

        assert!(
            soft.diagnostics.is_empty(),
            "U+00AD 零字形输出不是缺字诊断：{:?}",
            soft.diagnostics
        );
        assert_eq!(soft.diagnostics_dropped, 0);
        assert_eq!(soft.layout.glyphs.len(), 4);
        assert!(
            (soft.layout.width - visible.layout.width).abs() < 0.01,
            "soft hyphen 不得改变布局宽度：{} vs {}",
            soft.layout.width,
            visible.layout.width
        );

        let lone = shape_with_resolution(&engine, "\u{00AD}", TextDirection::Auto);
        assert!(lone.diagnostics.is_empty(), "{:?}", lone.diagnostics);
        assert!(lone.layout.glyphs.is_empty());
        assert_eq!(lone.layout.width, 0.0);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn coverage_reasons_remain_distinct_in_diagnostics() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let cases = [
            (
                ClusterCoverage::PartiallyCovered {
                    face: primary.clone(),
                    missing: Vec::new(),
                },
                Vec::new(),
                MissingGlyphReason::NoSingleFaceCoversCluster,
            ),
            (
                ClusterCoverage::Missing { missing: vec!['a'] },
                vec!['a'],
                MissingGlyphReason::MissingCmap,
            ),
            (
                ClusterCoverage::SequenceUnsupported {
                    face: primary.clone(),
                },
                Vec::new(),
                MissingGlyphReason::PartialSequence,
            ),
            (
                ClusterCoverage::ContextUnsafe {
                    reason: crate::font::ContextUnsafeReason::ComplexScriptContext,
                },
                Vec::new(),
                MissingGlyphReason::ComplexScriptContextUnsafe,
            ),
        ];
        for (coverage, missing_anywhere, expected_reason) in cases {
            let resolution = ClusterResolution::new(
                coverage,
                primary.clone(),
                vec![primary.clone()],
                0,
                primary.clone(),
                missing_anywhere,
            );
            let text = "a";
            let item = ShapingItem {
                range: 0..text.len(),
                face: 0,
                script: Script::Latin,
                clusters: vec![PlannedCluster {
                    range: 0..text.len(),
                    resolution: Some(resolution),
                }],
            };
            let run = cluster_run(0..text.len(), false, Vec::new());
            let mut sink = MissingGlyphDiagnosticSink::default();
            assert!(collect_item_diagnostics(
                text,
                FragmentId(0),
                0,
                false,
                &item,
                &run,
                &mut sink
            )
            .is_some());
            assert_eq!(sink.diagnostics.len(), 1);
            assert_eq!(sink.diagnostics[0].reason, expected_reason);
            assert_eq!(sink.diagnostics[0].notdef_count, 0);
            assert!(sink.diagnostics[0].glyph_evidence_ids.is_empty());
        }
    }

    #[cfg(feature = "shaping")]
    fn failed_layout(
        result: Result<ShapedLayoutBuild, MissingGlyphDiagnosticSink>,
    ) -> MissingGlyphDiagnosticSink {
        match result {
            Ok(build) => panic!(
                "非法输入不得返回布局：glyphs={}, diagnostics={:?}",
                build.mapping.fragments.len(),
                build.diagnostics.diagnostics
            ),
            Err(diagnostics) => diagnostics,
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn invalid_face_failures_are_reported_without_partial_layout() {
        let engine = fixture_engine();
        let text = "a";
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let runs = [ShapingRun {
            range: 0..text.len(),
            rtl: false,
        }];

        let unavailable = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |_| None,
        ));
        assert_eq!(unavailable.diagnostics.len(), 1);
        let diagnostic = &unavailable.diagnostics[0];
        assert_eq!(diagnostic.reason, MissingGlyphReason::InvalidFace);
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.primary_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.selected_face, None);
        assert!(diagnostic.glyph_evidence_ids.is_empty());

        let face_data = crate::test_fonts::latin();
        let secondary = engine.face_slot(1).expect("secondary").id().clone();
        let mismatched = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |_| Some(ShapingFace::with_resolved_face(&face_data, 0, &secondary)),
        ));
        assert_eq!(mismatched.diagnostics.len(), 1);
        let diagnostic = &mismatched.diagnostics[0];
        assert_eq!(diagnostic.reason, MissingGlyphReason::InvalidFace);
        assert_eq!(diagnostic.primary_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.selected_face.as_ref(), Some(&secondary));
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());

        // 即使 `ResolvedFaceId` 与覆盖决策一致，ShapingFace 自带的 collection
        // face index 也必须一致；否则 shaping 会用 face 1 而 rasterization
        // 仍按 face 0 缓存/绘制同一资源。
        let collection = crate::test_fonts::collection();
        let wrong_index = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |_| Some(ShapingFace::with_resolved_face(&collection, 1, &primary)),
        ));
        assert_eq!(wrong_index.diagnostics.len(), 1);
        let diagnostic = &wrong_index.diagnostics[0];
        assert_eq!(diagnostic.reason, MissingGlyphReason::InvalidFace);
        assert_eq!(diagnostic.primary_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.selected_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn missing_cluster_resolution_is_reported_as_invalid_face() {
        let engine = fixture_engine();
        let text = "a";
        let runs = [ShapingRun {
            range: 0..text.len(),
            rtl: false,
        }];
        let failure = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|_| None,
            |face| FontEngine::shaping_face(&engine, face),
        ));
        assert_eq!(failure.diagnostics.len(), 1);
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(diagnostic.reason, MissingGlyphReason::InvalidFace);
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.codepoints, vec!['a' as u32]);
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.script, None);
        assert_eq!(diagnostic.primary_face, None);
        assert_eq!(diagnostic.selected_face, None);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn corrupt_shaping_face_is_reported_as_corrupt_font() {
        let engine = fixture_engine();
        let text = "a";
        let resolution = engine.resolve_cluster(text).expect("resolution");
        let primary = resolution.primary_face().clone();
        let selected = resolution.render_face().clone();
        let corrupt = b"not a valid font";
        let runs = [ShapingRun {
            range: 0..text.len(),
            rtl: false,
        }];
        let failure = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |_| Some(ShapingFace::with_resolved_face(corrupt, 0, &selected)),
        ));
        assert_eq!(failure.diagnostics.len(), 1);
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(diagnostic.reason, MissingGlyphReason::CorruptFont);
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.primary_face.as_ref(), Some(&primary));
        assert_eq!(diagnostic.selected_face.as_ref(), Some(&selected));
        assert!(diagnostic.glyph_evidence_ids.is_empty());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn overlapping_fragments_fail_closed_with_structural_diagnostic() {
        let engine = fixture_engine();
        let text = "ab";
        let runs = [
            ShapingRun {
                range: 0..text.len(),
                rtl: false,
            },
            ShapingRun {
                range: 0..text.len(),
                rtl: false,
            },
        ];
        let failure = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |face| FontEngine::shaping_face(&engine, face),
        ));
        assert!(!failure.diagnostics.is_empty());
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(
            diagnostic.reason,
            MissingGlyphReason::MappingStructuralFailure
        );
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert!(diagnostic.glyph_evidence_ids.is_empty());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn inconsistent_item_resolution_fails_closed_with_structural_diagnostic() {
        let engine = fixture_engine();
        let primary = engine.face_slot(0).expect("primary").id().clone();
        let resolution = full_resolution(&primary);
        let text = "ab";
        let item = ShapingItem {
            range: 0..text.len(),
            face: 0,
            script: Script::Latin,
            clusters: vec![
                PlannedCluster {
                    range: 0..1,
                    resolution: Some(resolution),
                },
                PlannedCluster {
                    range: 1..2,
                    resolution: None,
                },
            ],
        };
        let run = cluster_run(0..text.len(), false, vec![(1, 0), (2, 1)]);
        let mut sink = MissingGlyphDiagnosticSink::default();
        assert!(
            collect_item_diagnostics(text, FragmentId(3), 7, false, &item, &run, &mut sink)
                .is_none()
        );
        assert_eq!(sink.diagnostics.len(), 1);
        let diagnostic = &sink.diagnostics[0];
        assert_eq!(
            diagnostic.reason,
            MissingGlyphReason::MappingStructuralFailure
        );
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(3)));
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert!(diagnostic.glyph_evidence_ids.is_empty());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn invalid_fragment_range_falls_back_to_safe_full_text_range() {
        let engine = fixture_engine();
        let text = "é";
        let runs = [ShapingRun {
            range: 0..1,
            rtl: false,
        }];
        let failure = failed_layout(try_shape_text_with_cluster_choice_and_runs(
            text,
            16.0,
            &runs,
            true,
            &|cluster| {
                let resolution = engine.resolve_cluster(cluster)?;
                Some(ClusterFaceChoice {
                    face: resolution.render_slot(),
                    resolution: Some(resolution),
                })
            },
            |face| FontEngine::shaping_face(&engine, face),
        ));
        assert_eq!(failure.diagnostics.len(), 1);
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(
            diagnostic.reason,
            MissingGlyphReason::MappingStructuralFailure
        );
        assert_eq!(diagnostic.source_range.as_range(), 0..text.len());
        assert_eq!(diagnostic.codepoints, vec!['é' as u32]);
        assert_eq!(diagnostic.fragment_id, Some(FragmentId(0)));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn legacy_runs_faces_report_marks_completeness_unavailable() {
        let engine = fixture_engine();
        let text = "e\u{301}";
        let runs = [ShapingRun {
            range: 0..text.len(),
            rtl: false,
        }];
        let report = shape_text_by_cluster_with_runs_and_faces(
            text,
            16.0,
            &runs,
            |cluster| engine.face_for_cluster(cluster),
            |face| FontEngine::shaping_face(&engine, face),
        )
        .expect("legacy runs report");
        assert_eq!(
            report.ownership_completeness,
            OwnershipCompleteness::Unavailable
        );
        assert_eq!(
            report.association_completeness,
            AssociationCompleteness::Unavailable
        );
        assert!(report.diagnostics.is_empty());
        assert!(!report.layout.glyphs.is_empty());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn completeness_projection_preserves_partial_and_unavailable() {
        for (mapping, projected) in [
            (
                OwnershipAccountingCompleteness::Complete,
                OwnershipCompleteness::Complete,
            ),
            (
                OwnershipAccountingCompleteness::Partial,
                OwnershipCompleteness::Partial,
            ),
            (
                OwnershipAccountingCompleteness::Unavailable,
                OwnershipCompleteness::Unavailable,
            ),
        ] {
            assert_eq!(project_ownership_completeness(mapping), projected);
        }
        for (mapping, projected) in [
            (
                GraphemeAssociationCompleteness::Complete,
                AssociationCompleteness::Complete,
            ),
            (
                GraphemeAssociationCompleteness::Partial,
                AssociationCompleteness::Partial,
            ),
            (
                GraphemeAssociationCompleteness::Unavailable,
                AssociationCompleteness::Unavailable,
            ),
        ] {
            assert_eq!(project_association_completeness(mapping), projected);
        }
    }

    #[test]
    fn decoration_width_excludes_trailing_whitespace_in_ltr() {
        let layout = ShapedLayout {
            glyphs: Vec::new(),
            width: 48.0,
            carets: vec![
                CaretStop { byte: 0, x: 0.0 },
                CaretStop { byte: 3, x: 24.0 },
                CaretStop { byte: 6, x: 48.0 },
            ],
        };
        assert_eq!(layout.decoration_width("abc   "), 24.0);
        assert_eq!(layout.decoration_width("abc"), 48.0);
        assert_eq!(layout.decoration_width("   "), 0.0);
        assert_eq!(layout.decoration_width(""), 0.0);
    }

    #[test]
    fn decoration_width_keeps_full_span_for_non_monotonic_bidi_layout() {
        let layout = ShapedLayout {
            glyphs: Vec::new(),
            width: 32.0,
            carets: vec![
                CaretStop { byte: 0, x: 32.0 },
                CaretStop { byte: 2, x: 16.0 },
                CaretStop { byte: 4, x: 0.0 },
            ],
        };
        assert_eq!(layout.decoration_width("مرحبا "), 32.0);
        assert_eq!(layout.decoration_width("مرحبا"), 32.0);
        assert_eq!(layout.decoration_width("   "), 0.0);
    }
}
