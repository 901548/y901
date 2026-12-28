//! A4 内部结构化诊断模型。
//!
//! 这些类型是 renderer/backend 之间的 `#[doc(hidden)]` 桥接，不是稳定公共 API。
//! 诊断只记录本次布局实际观察到的证据，不改变正常布局结果。

#![cfg_attr(not(feature = "shaping"), allow(dead_code))]

use std::ops::Range;

use unicode_script::Script;
use y901_ui::TextDirection;

use crate::backend_font::ResolvedFaceId;

/// 一次 shaped 布局允许保留的结构化缺字诊断上限。
#[doc(hidden)]
pub const MAX_MISSING_GLYPH_DIAGNOSTICS: usize = 64;

/// 单条诊断允许保留的估算 payload 上限（字节）。
///
/// 该预算覆盖诊断结构本身、`codepoints`、`glyph_evidence_ids`、
/// `candidate_faces` 以及变体轴数组；它不是进程内存精确测量，而是防止
/// 超长 cluster / 海量 glyph evidence 撑大缓存与报告的有界契约。
const MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES: usize = 16 * 1024;

/// 一次 shaped 布局内按输入 fragment 顺序分配的私有身份。
///
/// 与 `mapping` 模块共用，避免诊断身份和 ownership ledger 身份漂移。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FragmentId(pub(crate) u32);

impl FragmentId {
    /// 从 fragment 数组下标构造身份。
    pub(crate) fn from_index(index: usize) -> Option<Self> {
        u32::try_from(index).ok().map(Self)
    }

    /// 零起始 fragment 序号。
    pub fn index(self) -> u32 {
        self.0
    }
}

/// fragment 内按输入 glyph 顺序连续编号的 evidence 身份。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlyphEvidenceId {
    pub(crate) fragment: FragmentId,
    pub(crate) glyph_index: u32,
}

impl GlyphEvidenceId {
    /// 构造 glyph evidence 身份。
    pub(crate) fn new(fragment: FragmentId, glyph_index: u32) -> Self {
        Self {
            fragment,
            glyph_index,
        }
    }

    /// 所属 fragment。
    pub fn fragment(self) -> FragmentId {
        self.fragment
    }

    /// fragment 内 glyph 序号。
    pub fn glyph_index(self) -> u32 {
        self.glyph_index
    }
}

/// 已规范化的半开 UTF-8 字节区间 `[start, end)`。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceRange {
    start: usize,
    end: usize,
}

impl SourceRange {
    /// 从文本中的范围构造；仅接受合法 UTF-8 字符边界。
    pub(crate) fn from_text_range(text: &str, range: Range<usize>) -> Option<Self> {
        (range.start <= range.end
            && range.end <= text.len()
            && text.is_char_boundary(range.start)
            && text.is_char_boundary(range.end))
        .then_some(Self {
            start: range.start,
            end: range.end,
        })
    }

    /// 覆盖整段文本的安全回退范围。
    pub(crate) fn full_text(text: &str) -> Self {
        Self {
            start: 0,
            end: text.len(),
        }
    }

    /// 闭开区间起点。
    pub fn start(self) -> usize {
        self.start
    }

    /// 闭开区间终点。
    pub fn end(self) -> usize {
        self.end
    }

    /// 字节长度。
    pub fn len(self) -> usize {
        self.end - self.start
    }

    /// 是否为空区间。
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// 转回标准 `Range`。
    pub fn as_range(self) -> Range<usize> {
        self.start..self.end
    }
}

/// shaping 后发现问题的原因。
///
/// 原因必须来自实际失败阶段；不能仅凭 cmap 缺失推断复杂上下文不安全，
/// 也不能仅凭 glyph 0 声称序列级不支持。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingGlyphReason {
    /// 至少一个必需标量在所有候选中都没有有效的非零 cmap 映射。
    MissingCmap,
    /// cmap 看似完整，但 shaping 输出包含 `.notdef`（glyph 0）。
    GlyphZeroAfterShaping,
    /// 单标量覆盖完整，但序列级 shaping 行为尚未满足预期。
    PartialSequence,
    /// 当前无法保证切换字体后仍保持复杂文字 shaping 上下文。
    ComplexScriptContextUnsafe,
    /// 每个标量都可能被某个 face 覆盖，但没有单个 face 覆盖整个 cluster。
    NoSingleFaceCoversCluster,
    /// 请求的 face 无法解析，或 shaping face 与选中的 `ResolvedFaceId` 不一致。
    InvalidFace,
    /// 字体字节损坏或无法构造 rustybuzz face。
    CorruptFont,
    /// 非空且已覆盖的源码没有产生任何 glyph 输出。
    NoGlyphOutput,
    /// shaper 的 cluster anchor 越界、落在非 UTF-8 边界或属于错误 item。
    InvalidClusterAnchor,
    /// fragment/item 分区、ownership、association 或全局 mapping 契约失败。
    MappingStructuralFailure,
}

/// ownership ledger 的证据完整度。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnershipCompleteness {
    /// 每个输入 glyph 都有且仅有一条 ownership 记录。
    Complete,
    /// 只观察到部分 ownership evidence。
    Partial,
    /// 没有可用的 ownership evidence。
    Unavailable,
}

/// cluster 与全局 grapheme 关联的证据完整度。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssociationCompleteness {
    /// source evidence 连续覆盖全文且每个全局 grapheme 都有 association。
    Complete,
    /// 只观察到部分 association evidence。
    Partial,
    /// 没有可用的 association evidence。
    Unavailable,
}

/// 一个 shaping cluster 或结构失败源码范围的结构化诊断。
///
/// shaping cluster 可能覆盖一个或多个 UAX#29 grapheme cluster；
/// `source_range` 始终表示实际关联的完整逻辑 UTF-8 源码范围。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingGlyphDiagnostic {
    /// 原始文本中的完整逻辑源码范围。
    pub source_range: SourceRange,
    /// 完整源码范围内的 Unicode 标量值，保持逻辑文本顺序。
    pub codepoints: Vec<u32>,
    /// shaping item 推导出的脚本；仅作诊断证据。
    pub script: Option<Script>,
    /// shaping item 的解析方向；fragment 级别结构失败时为 `None`。
    pub direction: Option<TextDirection>,
    /// 所属 fragment 的私有身份。
    pub fragment_id: Option<FragmentId>,
    /// 与该诊断关联的 glyph evidence；无 glyph 输出时为空。
    pub glyph_evidence_ids: Vec<GlyphEvidenceId>,
    /// 主字体面的精确身份。
    pub primary_face: Option<ResolvedFaceId>,
    /// 参与候选覆盖判定的字体面身份；按首次出现去重。
    pub candidate_faces: Vec<ResolvedFaceId>,
    /// 实际用于 shaping / `.notdef` 渲染的字体面身份。
    pub selected_face: Option<ResolvedFaceId>,
    /// 可证明的失败原因。
    pub reason: MissingGlyphReason,
    /// 该源码范围内实际关联的 glyph 0 数量。
    pub notdef_count: usize,
}

impl MissingGlyphDiagnostic {
    /// 两个诊断是否描述同一条可聚合的证据。
    pub(super) fn same_identity(&self, other: &Self) -> bool {
        self.source_range == other.source_range
            && self.codepoints == other.codepoints
            && self.script == other.script
            && self.direction == other.direction
            && self.fragment_id == other.fragment_id
            && self.primary_face == other.primary_face
            && self.selected_face == other.selected_face
            && self.reason == other.reason
    }

    /// 合并同一身份的补充证据。
    pub(super) fn merge(&mut self, other: Self) {
        self.notdef_count = self.notdef_count.saturating_add(other.notdef_count);
        self.glyph_evidence_ids.extend(other.glyph_evidence_ids);
        self.canonicalize();
        for face in other.candidate_faces {
            if !self.candidate_faces.contains(&face) {
                self.candidate_faces.push(face);
            }
        }
        if self.primary_face.is_none() {
            self.primary_face = other.primary_face;
        }
        if self.selected_face.is_none() {
            self.selected_face = other.selected_face;
        }
    }

    /// 规范 evidence 顺序，保证去重与缓存结果确定。
    pub(super) fn canonicalize(&mut self) {
        self.glyph_evidence_ids.sort();
        self.glyph_evidence_ids.dedup();
        let mut candidate_faces = Vec::with_capacity(self.candidate_faces.len());
        for face in self.candidate_faces.drain(..) {
            if !candidate_faces.contains(&face) {
                candidate_faces.push(face);
            }
        }
        self.candidate_faces = candidate_faces;
    }

    /// 估算该诊断被报告和缓存持有时占用的有界 payload 字节数。
    ///
    /// 计入结构体本身、变长数组长度与字体面变体轴，与诊断 sink 的 payload
    /// 上限保持同一口径；不包含分配器元数据，供 backend shaped-layout 缓存
    /// 预算作保守估算。
    #[doc(hidden)]
    pub fn retained_payload_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>();
        bytes = bytes.saturating_add(
            self.codepoints
                .len()
                .saturating_mul(std::mem::size_of::<u32>()),
        );
        bytes = bytes.saturating_add(
            self.glyph_evidence_ids
                .len()
                .saturating_mul(std::mem::size_of::<GlyphEvidenceId>()),
        );
        bytes = bytes.saturating_add(self.faces_payload_bytes());
        bytes
    }

    fn faces_payload_bytes(&self) -> usize {
        let face_bytes = |face: &ResolvedFaceId| {
            std::mem::size_of::<ResolvedFaceId>().saturating_add(
                face.variation()
                    .len()
                    .saturating_mul(std::mem::size_of::<(u32, u32)>()),
            )
        };
        self.primary_face
            .iter()
            .chain(self.selected_face.iter())
            .map(face_bytes)
            .chain(self.candidate_faces.iter().map(face_bytes))
            .fold(0usize, usize::saturating_add)
    }
}

/// 单次布局的有界诊断收集器。
#[derive(Debug, Default)]
pub(super) struct MissingGlyphDiagnosticSink {
    pub(super) diagnostics: Vec<MissingGlyphDiagnostic>,
    /// 因数量或 payload 上限而未被保留的诊断事件数。
    ///
    /// 这是事件计数而非去重后的全局唯一身份计数：达到上限后不再维护
    /// 无界去重表，同一未保留事件再次出现仍会计数；已保留身份仍可合并。
    pub(super) dropped_events: usize,
}

impl MissingGlyphDiagnosticSink {
    /// 稳定去重并受上限约束地接收一条诊断。
    pub(super) fn push(&mut self, mut diagnostic: MissingGlyphDiagnostic) {
        if diagnostic.retained_payload_bytes() > MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES {
            self.dropped_events = self.dropped_events.saturating_add(1);
            return;
        }
        diagnostic.canonicalize();
        if let Some(existing) = self
            .diagnostics
            .iter_mut()
            .find(|existing| existing.same_identity(&diagnostic))
        {
            let merged_bytes = existing
                .retained_payload_bytes()
                .saturating_add(diagnostic.retained_payload_bytes());
            if merged_bytes > MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES {
                self.dropped_events = self.dropped_events.saturating_add(1);
                return;
            }
            existing.merge(diagnostic);
            return;
        }
        if self.diagnostics.len() < MAX_MISSING_GLYPH_DIAGNOSTICS {
            self.diagnostics.push(diagnostic);
        } else {
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(text: &str, range: Range<usize>, codepoint: u32) -> MissingGlyphDiagnostic {
        MissingGlyphDiagnostic {
            source_range: SourceRange::from_text_range(text, range).expect("valid source range"),
            codepoints: vec![codepoint],
            script: Some(Script::Latin),
            direction: Some(TextDirection::Ltr),
            fragment_id: Some(FragmentId(0)),
            glyph_evidence_ids: vec![GlyphEvidenceId::new(FragmentId(0), 0)],
            primary_face: None,
            candidate_faces: Vec::new(),
            selected_face: None,
            reason: MissingGlyphReason::MissingCmap,
            notdef_count: 0,
        }
    }

    #[test]
    fn dropped_events_unify_docs_and_retained_identities_still_merge() {
        let text = "x".repeat(MAX_MISSING_GLYPH_DIAGNOSTICS + 4);
        let mut sink = MissingGlyphDiagnosticSink::default();
        for index in 0..MAX_MISSING_GLYPH_DIAGNOSTICS {
            let mut diagnostic = sample(&text, index..index + 1, 0xE000 + index as u32);
            diagnostic.notdef_count = 1;
            sink.push(diagnostic);
        }
        assert_eq!(sink.diagnostics.len(), MAX_MISSING_GLYPH_DIAGNOSTICS);
        assert_eq!(sink.dropped_events, 0);

        let mut duplicate = sample(&text, 0..1, 0xE000);
        duplicate.glyph_evidence_ids = vec![GlyphEvidenceId::new(FragmentId(0), 1)];
        duplicate.notdef_count = 2;
        sink.push(duplicate);
        assert_eq!(sink.diagnostics.len(), MAX_MISSING_GLYPH_DIAGNOSTICS);
        assert_eq!(sink.diagnostics[0].notdef_count, 3);
        assert_eq!(sink.dropped_events, 0);

        let dropped = MAX_MISSING_GLYPH_DIAGNOSTICS;
        for _ in 0..2 {
            sink.push(sample(&text, dropped..dropped + 1, 0xE000 + dropped as u32));
        }
        assert_eq!(sink.dropped_events, 2);
    }

    #[test]
    fn diagnostic_payload_budget_rejects_oversized_entries_and_merges() {
        let text = "x".repeat(MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES / 4 + 16);
        let mut oversized = sample(&text, 0..1, 0xE000);
        oversized.codepoints = vec![0xE001; MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES / 4 + 1];
        assert!(oversized.retained_payload_bytes() > MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES);

        let mut sink = MissingGlyphDiagnosticSink::default();
        sink.push(oversized);
        assert!(sink.diagnostics.is_empty());
        assert_eq!(sink.dropped_events, 1);

        let evidence_count = MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES / 8 / 2 + 64;
        let mut first = sample(&text, 0..1, 0xE002);
        first.glyph_evidence_ids = (0..evidence_count)
            .map(|index| GlyphEvidenceId::new(FragmentId(0), index as u32))
            .collect();
        assert!(first.retained_payload_bytes() <= MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES);
        sink.push(first);
        let retained_before = sink.diagnostics[0].clone();

        let mut second = sample(&text, 0..1, 0xE002);
        second.glyph_evidence_ids = (evidence_count..evidence_count * 2)
            .map(|index| GlyphEvidenceId::new(FragmentId(1), index as u32))
            .collect();
        assert!(second.retained_payload_bytes() <= MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES);
        sink.push(second);
        assert_eq!(sink.diagnostics.len(), 1);
        assert_eq!(sink.diagnostics[0], retained_before);
        assert_eq!(sink.dropped_events, 2);
        assert!(sink.diagnostics[0].retained_payload_bytes() <= MAX_MISSING_GLYPH_DIAGNOSTIC_BYTES);
    }
}
