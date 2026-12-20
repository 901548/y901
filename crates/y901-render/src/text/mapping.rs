use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use super::diagnostics::{FragmentId, GlyphEvidenceId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ClusterId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct GraphemeId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ShapingItemId {
    fragment: FragmentId,
    item_index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ShapingClusterId {
    fragment: FragmentId,
    cluster: ClusterId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShapingDirection {
    Ltr,
    Rtl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GlobalGraphemeRange {
    id: GraphemeId,
    range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValidatedGlobalPartition {
    text: Arc<str>,
    graphemes: Vec<GlobalGraphemeRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GraphemeUnavailableReason {
    NotProvided,
}

#[derive(Clone, Copy, Debug)]
enum GraphemeSupport<'a> {
    Available(&'a ValidatedGlobalPartition),
    Unavailable(GraphemeUnavailableReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MappingGlyphInput {
    glyph_index: u32,
    glyph_id: u16,
    local_cluster: usize,
}

struct FragmentInput<'a> {
    fragment_id: FragmentId,
    full_text: &'a str,
    fragment_text: &'a str,
    range: Range<usize>,
    glyphs: &'a [MappingGlyphInput],
    global_graphemes: GraphemeSupport<'a>,
}

struct MappingShapingItemInput<'a> {
    item_index: u32,
    text: &'a str,
    range: Range<usize>,
    direction: ShapingDirection,
    glyphs: &'a [MappingGlyphInput],
}

struct MappingFragmentInput<'a> {
    fragment_id: FragmentId,
    fragment_text: &'a str,
    range: Range<usize>,
    items: &'a [MappingShapingItemInput<'a>],
}

struct MultiFragmentInput<'a> {
    full_text: &'a str,
    global_graphemes: &'a ValidatedGlobalPartition,
    fragments: &'a [MappingFragmentInput<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RejectedAnchorReason {
    OutOfRange,
    NonUtf8Boundary,
    OffsetOverflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RejectedAnchor {
    id: GlyphEvidenceId,
    item: ShapingItemId,
    local_cluster: usize,
    global_cluster: Option<usize>,
    reason: RejectedAnchorReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GlyphOwnershipResult {
    ValidOwned { cluster_id: ClusterId },
    Rejected { reason: RejectedAnchorReason },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GlyphOwnershipRecord {
    id: GlyphEvidenceId,
    item: ShapingItemId,
    glyph_id: u16,
    local_cluster: usize,
    result: GlyphOwnershipResult,
}

impl GlyphOwnershipRecord {
    fn global_cluster_id(&self) -> Option<ShapingClusterId> {
        match self.result {
            GlyphOwnershipResult::ValidOwned { cluster_id } => Some(ShapingClusterId {
                fragment: self.id.fragment,
                cluster: cluster_id,
            }),
            GlyphOwnershipResult::Rejected { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GlyphOwnership {
    records: Vec<GlyphOwnershipRecord>,
}

impl GlyphOwnership {
    fn has_valid_owner(&self) -> bool {
        self.records
            .iter()
            .any(|record| matches!(record.result, GlyphOwnershipResult::ValidOwned { .. }))
    }

    fn has_rejected(&self) -> bool {
        self.records
            .iter()
            .any(|record| matches!(record.result, GlyphOwnershipResult::Rejected { .. }))
    }

    fn rejected_ids(&self) -> Vec<GlyphEvidenceId> {
        self.records
            .iter()
            .filter_map(|record| {
                matches!(record.result, GlyphOwnershipResult::Rejected { .. }).then_some(record.id)
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ShapingClusterRecord {
    id: ClusterId,
    item: ShapingItemId,
    direction: Option<ShapingDirection>,
    anchor: usize,
    glyphs: Vec<GlyphEvidenceId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ShapingItemRecord {
    id: ShapingItemId,
    range: Range<usize>,
    direction: Option<ShapingDirection>,
    cluster_ids: Vec<ClusterId>,
    rejected_glyphs: Vec<GlyphEvidenceId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnanchoredReason {
    PrefixBeforeFirstAnchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoAnchorOutputReason {
    NoGlyphOutput,
    AllAnchorsInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceIntervalKind {
    ClusterEnvelope {
        cluster_id: ClusterId,
    },
    Unanchored {
        reason: UnanchoredReason,
    },
    NoAnchorOutput {
        reason: NoAnchorOutputReason,
        rejected_glyphs: Vec<GlyphEvidenceId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceInterval {
    range: Range<usize>,
    kind: SourceIntervalKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourcePartition {
    intervals: Vec<SourceInterval>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SourcePartitionCompleteness {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OwnershipAccountingCompleteness {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ValidOwnershipAvailability {
    Available,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GraphemeAssociationCompleteness {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GraphemeAssociation {
    cluster_id: ClusterId,
    grapheme_id: GraphemeId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FragmentMapping {
    fragment_id: FragmentId,
    source_partition: SourcePartition,
    items: Vec<ShapingItemRecord>,
    clusters: Vec<ShapingClusterRecord>,
    glyph_ownership: GlyphOwnership,
    rejected_anchors: Vec<RejectedAnchor>,
    grapheme_associations: Vec<GraphemeAssociation>,
    source_completeness: SourcePartitionCompleteness,
    ownership_accounting_completeness: OwnershipAccountingCompleteness,
    valid_ownership_availability: ValidOwnershipAvailability,
    association_completeness: GraphemeAssociationCompleteness,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MultiShapingClusterRecord {
    id: ShapingClusterId,
    item: ShapingItemId,
    range: Range<usize>,
    direction: Option<ShapingDirection>,
    anchor: usize,
    glyphs: Vec<GlyphEvidenceId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MultiGraphemeAssociation {
    cluster_id: ShapingClusterId,
    grapheme_id: GraphemeId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MultiFragmentMapping {
    fragments: Vec<FragmentMapping>,
    clusters: Vec<MultiShapingClusterRecord>,
    glyph_ownership: GlyphOwnership,
    rejected_anchors: Vec<RejectedAnchor>,
    grapheme_associations: Vec<MultiGraphemeAssociation>,
    source_completeness: SourcePartitionCompleteness,
    ownership_accounting_completeness: OwnershipAccountingCompleteness,
    valid_ownership_availability: ValidOwnershipAvailability,
    association_completeness: GraphemeAssociationCompleteness,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MappingContractError {
    InvalidFragmentRange,
    FragmentTextMismatch,
    EmptyFragmentWithGlyphs,
    DuplicateGlyphEvidenceId,
    GlyphIndexOutOfRange,
    MissingGlyphIndex,
    EmptyInterval,
    IntervalOutsideFragment,
    NonContiguousOrOutOfOrder,
    PartitionEndMismatch,
    MissingPartitionCoverage,
    EmptyFragmentHasIntervals,
    NoAnchorOutputMixedWithOtherIntervals,
    NoAnchorOutputNotFullFragment,
    NoAnchorRejectedSetMismatch,
    OwnershipInvariantViolation,
    InvalidGlobalGraphemePartition,
    ClusterIdOverflow,
    DuplicateFragmentId,
    OverlappingFragmentRanges,
    EmptyFragmentWithShapingItems,
    EmptyShapingItem,
    InvalidShapingItemRange,
    ShapingItemTextMismatch,
    ShapingItemOutsideFragment,
    DuplicateShapingItemId,
    NonContiguousShapingItems,
    MissingShapingItemCoverage,
    GlyphAnchorOutsideShapingItem,
}

impl ValidatedGlobalPartition {
    fn from_text(text: &str) -> Result<Self, MappingContractError> {
        let boundaries = y901_ui::cluster::cluster_boundaries(text);
        let mut graphemes = Vec::with_capacity(boundaries.len().saturating_sub(1));
        for (index, pair) in boundaries.windows(2).enumerate() {
            let id = u32::try_from(index)
                .map_err(|_| MappingContractError::InvalidGlobalGraphemePartition)?;
            graphemes.push(GlobalGraphemeRange {
                id: GraphemeId(id),
                range: pair[0]..pair[1],
            });
        }
        Self::from_ranges(text, graphemes)
    }

    fn from_ranges(
        text: &str,
        graphemes: Vec<GlobalGraphemeRange>,
    ) -> Result<Self, MappingContractError> {
        validate_global_partition(text, &graphemes)?;
        Ok(Self {
            text: Arc::from(text),
            graphemes,
        })
    }

    fn range_for(&self, id: GraphemeId) -> Option<Range<usize>> {
        self.graphemes
            .iter()
            .find(|grapheme| grapheme.id == id)
            .map(|grapheme| grapheme.range.clone())
    }
}

fn validate_global_partition(
    text: &str,
    graphemes: &[GlobalGraphemeRange],
) -> Result<(), MappingContractError> {
    if text.is_empty() {
        return if graphemes.is_empty() {
            Ok(())
        } else {
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        };
    }
    if graphemes.is_empty() {
        return Err(MappingContractError::InvalidGlobalGraphemePartition);
    }

    let mut cursor = 0usize;
    let mut ids = BTreeSet::new();
    for grapheme in graphemes {
        if grapheme.range.start >= grapheme.range.end
            || grapheme.range.end > text.len()
            || grapheme.range.start != cursor
            || !text.is_char_boundary(grapheme.range.start)
            || !text.is_char_boundary(grapheme.range.end)
        {
            return Err(MappingContractError::InvalidGlobalGraphemePartition);
        }
        if !ids.insert(grapheme.id) {
            return Err(MappingContractError::InvalidGlobalGraphemePartition);
        }
        cursor = grapheme.range.end;
    }
    if cursor != text.len() {
        return Err(MappingContractError::InvalidGlobalGraphemePartition);
    }
    Ok(())
}

fn validate_item_anchor(
    input: &MappingGlyphInput,
    item: ShapingItemId,
    fragment_text: &str,
    fragment: &Range<usize>,
    item_range: &Range<usize>,
    full_text: &str,
) -> Result<Result<usize, RejectedAnchor>, MappingContractError> {
    let id = GlyphEvidenceId {
        fragment: item.fragment,
        glyph_index: input.glyph_index,
    };
    let local_cluster = input.local_cluster;

    let Some(global_cluster) = fragment.start.checked_add(local_cluster) else {
        return Ok(Err(RejectedAnchor {
            id,
            item,
            local_cluster,
            global_cluster: None,
            reason: RejectedAnchorReason::OffsetOverflow,
        }));
    };

    if local_cluster >= fragment_text.len()
        || global_cluster < fragment.start
        || global_cluster >= fragment.end
    {
        return Ok(Err(RejectedAnchor {
            id,
            item,
            local_cluster,
            global_cluster: Some(global_cluster),
            reason: RejectedAnchorReason::OutOfRange,
        }));
    }

    if global_cluster < item_range.start || global_cluster >= item_range.end {
        return Err(MappingContractError::GlyphAnchorOutsideShapingItem);
    }

    if !fragment_text.is_char_boundary(local_cluster) || !full_text.is_char_boundary(global_cluster)
    {
        return Ok(Err(RejectedAnchor {
            id,
            item,
            local_cluster,
            global_cluster: Some(global_cluster),
            reason: RejectedAnchorReason::NonUtf8Boundary,
        }));
    }

    Ok(Ok(global_cluster))
}

fn build_source_intervals(
    fragment: &Range<usize>,
    glyph_input_empty: bool,
    clusters: &[ShapingClusterRecord],
    rejected: &[RejectedAnchor],
) -> Vec<SourceInterval> {
    if fragment.is_empty() {
        return Vec::new();
    }

    if glyph_input_empty {
        return vec![SourceInterval {
            range: fragment.clone(),
            kind: SourceIntervalKind::NoAnchorOutput {
                reason: NoAnchorOutputReason::NoGlyphOutput,
                rejected_glyphs: Vec::new(),
            },
        }];
    }

    if clusters.is_empty() {
        return vec![SourceInterval {
            range: fragment.clone(),
            kind: SourceIntervalKind::NoAnchorOutput {
                reason: NoAnchorOutputReason::AllAnchorsInvalid,
                rejected_glyphs: rejected.iter().map(|anchor| anchor.id).collect(),
            },
        }];
    }

    let mut intervals = Vec::with_capacity(clusters.len() + 1);
    let first_anchor = clusters[0].anchor;
    if first_anchor > fragment.start {
        intervals.push(SourceInterval {
            range: fragment.start..first_anchor,
            kind: SourceIntervalKind::Unanchored {
                reason: UnanchoredReason::PrefixBeforeFirstAnchor,
            },
        });
    }

    for (index, cluster) in clusters.iter().enumerate() {
        let end = clusters
            .get(index + 1)
            .map_or(fragment.end, |next| next.anchor);
        intervals.push(SourceInterval {
            range: cluster.anchor..end,
            kind: SourceIntervalKind::ClusterEnvelope {
                cluster_id: cluster.id,
            },
        });
    }
    intervals
}

fn validate_source_partition(
    fragment: &Range<usize>,
    intervals: &[SourceInterval],
) -> Result<(), MappingContractError> {
    if fragment.start > fragment.end {
        return Err(MappingContractError::InvalidFragmentRange);
    }
    if fragment.start == fragment.end {
        return if intervals.is_empty() {
            Ok(())
        } else {
            Err(MappingContractError::EmptyFragmentHasIntervals)
        };
    }
    if intervals.is_empty() {
        return Err(MappingContractError::MissingPartitionCoverage);
    }

    let no_anchor_intervals: Vec<&SourceInterval> = intervals
        .iter()
        .filter(|interval| matches!(interval.kind, SourceIntervalKind::NoAnchorOutput { .. }))
        .collect();
    if !no_anchor_intervals.is_empty() {
        if intervals.len() != 1 {
            return Err(MappingContractError::NoAnchorOutputMixedWithOtherIntervals);
        }
        if intervals[0].range != *fragment {
            return Err(MappingContractError::NoAnchorOutputNotFullFragment);
        }
        if let SourceIntervalKind::NoAnchorOutput {
            rejected_glyphs, ..
        } = &intervals[0].kind
        {
            if !rejected_glyphs
                .windows(2)
                .all(|pair| pair[0].glyph_index < pair[1].glyph_index)
            {
                return Err(MappingContractError::NoAnchorRejectedSetMismatch);
            }
        }
    }

    let mut cursor = fragment.start;
    for interval in intervals {
        if interval.range.start >= interval.range.end {
            return Err(MappingContractError::EmptyInterval);
        }
        if interval.range.start != cursor {
            return Err(MappingContractError::NonContiguousOrOutOfOrder);
        }
        if interval.range.end > fragment.end {
            return Err(MappingContractError::IntervalOutsideFragment);
        }
        cursor = interval.range.end;
    }
    if cursor != fragment.end {
        return Err(MappingContractError::PartitionEndMismatch);
    }

    Ok(())
}

fn validate_no_anchor_references(
    partition: &SourcePartition,
    ownership: &GlyphOwnership,
) -> Result<(), MappingContractError> {
    let rejected_ids = ownership.rejected_ids();
    for interval in &partition.intervals {
        if let SourceIntervalKind::NoAnchorOutput {
            rejected_glyphs, ..
        } = &interval.kind
        {
            if rejected_glyphs != &rejected_ids {
                return Err(MappingContractError::NoAnchorRejectedSetMismatch);
            }
        }
    }
    Ok(())
}

fn validate_ownership_ledger(
    fragment_id: FragmentId,
    inputs: &[MappingGlyphInput],
    records: &[GlyphOwnershipRecord],
) -> Result<(), MappingContractError> {
    if records.len() != inputs.len() {
        return Err(MappingContractError::OwnershipInvariantViolation);
    }

    let mut seen = BTreeSet::new();
    for record in records {
        if record.id.fragment != fragment_id
            || !seen.insert(record.id)
            || record.id.glyph_index as usize >= inputs.len()
        {
            return Err(MappingContractError::OwnershipInvariantViolation);
        }

        let input = &inputs[record.id.glyph_index as usize];
        if input.glyph_index != record.id.glyph_index
            || input.glyph_id != record.glyph_id
            || input.local_cluster != record.local_cluster
        {
            return Err(MappingContractError::OwnershipInvariantViolation);
        }
    }

    for input in inputs {
        let id = GlyphEvidenceId {
            fragment: fragment_id,
            glyph_index: input.glyph_index,
        };
        if !seen.contains(&id) {
            return Err(MappingContractError::OwnershipInvariantViolation);
        }
    }
    Ok(())
}

fn build_grapheme_associations(
    partition: &SourcePartition,
    global: &ValidatedGlobalPartition,
) -> Vec<GraphemeAssociation> {
    let mut associations = Vec::new();
    let mut grapheme_cursor = 0usize;
    for interval in &partition.intervals {
        let SourceIntervalKind::ClusterEnvelope { cluster_id } = &interval.kind else {
            continue;
        };
        while grapheme_cursor < global.graphemes.len()
            && global.graphemes[grapheme_cursor].range.end <= interval.range.start
        {
            grapheme_cursor += 1;
        }
        let mut grapheme_index = grapheme_cursor;
        while grapheme_index < global.graphemes.len()
            && global.graphemes[grapheme_index].range.start < interval.range.end
        {
            associations.push(GraphemeAssociation {
                cluster_id: *cluster_id,
                grapheme_id: global.graphemes[grapheme_index].id,
            });
            grapheme_index += 1;
        }
    }
    associations
}

fn association_completeness(
    global_graphemes: GraphemeSupport<'_>,
    fragment: &Range<usize>,
    clusters: &[ShapingClusterRecord],
    partition: &SourcePartition,
    ownership: &GlyphOwnership,
    associations: &[GraphemeAssociation],
) -> GraphemeAssociationCompleteness {
    if matches!(global_graphemes, GraphemeSupport::Unavailable(_)) || clusters.is_empty() {
        return GraphemeAssociationCompleteness::Unavailable;
    }
    if ownership.has_rejected()
        || partition
            .intervals
            .iter()
            .any(|interval| matches!(interval.kind, SourceIntervalKind::Unanchored { .. }))
    {
        return GraphemeAssociationCompleteness::Partial;
    }
    if let GraphemeSupport::Available(global) = global_graphemes {
        let first_overlap = global
            .graphemes
            .partition_point(|grapheme| grapheme.range.end <= fragment.start);
        if global.graphemes[first_overlap..]
            .iter()
            .take_while(|grapheme| grapheme.range.start < fragment.end)
            .any(|grapheme| {
                grapheme.range.start < fragment.start || grapheme.range.end > fragment.end
            })
        {
            return GraphemeAssociationCompleteness::Partial;
        }
    }
    if partition
        .intervals
        .iter()
        .any(|interval| matches!(interval.kind, SourceIntervalKind::NoAnchorOutput { .. }))
        || associations.is_empty()
    {
        return GraphemeAssociationCompleteness::Partial;
    }
    GraphemeAssociationCompleteness::Complete
}

fn fragment_source_completeness(
    full_text: &str,
    fragment: &Range<usize>,
) -> SourcePartitionCompleteness {
    if full_text.is_empty() || (fragment.start == 0 && fragment.end == full_text.len()) {
        SourcePartitionCompleteness::Complete
    } else {
        SourcePartitionCompleteness::Partial
    }
}

struct PlannedShapingItem<'a> {
    id: ShapingItemId,
    text: &'a str,
    range: Range<usize>,
    direction: Option<ShapingDirection>,
    glyphs: &'a [MappingGlyphInput],
}

fn plan_shaping_items<'a>(
    fragment_id: FragmentId,
    full_text: &'a str,
    fragment_text: &'a str,
    fragment: &Range<usize>,
    explicit: Option<&'a [MappingShapingItemInput<'a>]>,
    implicit_glyphs: &'a [MappingGlyphInput],
) -> Result<Vec<PlannedShapingItem<'a>>, MappingContractError> {
    if fragment.is_empty() {
        return if explicit.is_some_and(|items| !items.is_empty()) {
            Err(MappingContractError::EmptyFragmentWithShapingItems)
        } else {
            Ok(Vec::new())
        };
    }

    let mut planned = match explicit {
        Some(items) if !items.is_empty() => items
            .iter()
            .map(|item| PlannedShapingItem {
                id: ShapingItemId {
                    fragment: fragment_id,
                    item_index: item.item_index,
                },
                text: item.text,
                range: item.range.clone(),
                direction: Some(item.direction),
                glyphs: item.glyphs,
            })
            .collect::<Vec<_>>(),
        Some(_) => return Err(MappingContractError::MissingShapingItemCoverage),
        None => vec![PlannedShapingItem {
            id: ShapingItemId {
                fragment: fragment_id,
                item_index: 0,
            },
            text: fragment_text,
            range: fragment.clone(),
            direction: None,
            glyphs: implicit_glyphs,
        }],
    };

    planned.sort_by_key(|item| (item.range.start, item.range.end, item.id.item_index));

    let mut ids = BTreeSet::new();
    for item in &planned {
        if item.range.is_empty() {
            return Err(MappingContractError::EmptyShapingItem);
        }
        if item.range.start < fragment.start || item.range.end > fragment.end {
            return Err(MappingContractError::ShapingItemOutsideFragment);
        }
        let item_text = full_text
            .get(item.range.clone())
            .ok_or(MappingContractError::InvalidShapingItemRange)?;
        if item_text != item.text {
            return Err(MappingContractError::ShapingItemTextMismatch);
        }
        if !ids.insert(item.id) {
            return Err(MappingContractError::DuplicateShapingItemId);
        }
    }

    let mut cursor = fragment.start;
    for item in &planned {
        if item.range.start < cursor {
            return Err(MappingContractError::NonContiguousShapingItems);
        }
        if item.range.start > cursor {
            return Err(MappingContractError::MissingShapingItemCoverage);
        }
        cursor = item.range.end;
    }
    if cursor != fragment.end {
        return Err(MappingContractError::MissingShapingItemCoverage);
    }

    Ok(planned)
}

fn validate_fragment_interval_coverage(
    fragment: &Range<usize>,
    intervals: &[SourceInterval],
) -> Result<(), MappingContractError> {
    let mut cursor = fragment.start;
    for interval in intervals {
        if interval.range.start >= interval.range.end {
            return Err(MappingContractError::EmptyInterval);
        }
        if interval.range.start != cursor {
            return Err(MappingContractError::NonContiguousOrOutOfOrder);
        }
        if interval.range.end > fragment.end {
            return Err(MappingContractError::IntervalOutsideFragment);
        }
        cursor = interval.range.end;
    }
    if cursor != fragment.end {
        return Err(MappingContractError::MissingPartitionCoverage);
    }
    Ok(())
}

fn map_fragment_items<'a>(
    fragment_id: FragmentId,
    full_text: &'a str,
    fragment_text: &'a str,
    range: Range<usize>,
    explicit_items: Option<&'a [MappingShapingItemInput<'a>]>,
    implicit_glyphs: &'a [MappingGlyphInput],
    global_graphemes: GraphemeSupport<'a>,
) -> Result<FragmentMapping, MappingContractError> {
    if range.start > range.end {
        return Err(MappingContractError::InvalidFragmentRange);
    }
    let fragment_text_from_full = full_text
        .get(range.clone())
        .ok_or(MappingContractError::InvalidFragmentRange)?;
    if fragment_text_from_full != fragment_text {
        return Err(MappingContractError::FragmentTextMismatch);
    }
    if range.is_empty() && explicit_items.is_none() && !implicit_glyphs.is_empty() {
        return Err(MappingContractError::EmptyFragmentWithGlyphs);
    }

    let planned_items = plan_shaping_items(
        fragment_id,
        full_text,
        fragment_text,
        &range,
        explicit_items,
        implicit_glyphs,
    )?;
    let mut total_glyphs = 0usize;
    for item in &planned_items {
        total_glyphs = total_glyphs
            .checked_add(item.glyphs.len())
            .ok_or(MappingContractError::GlyphIndexOutOfRange)?;
    }
    if total_glyphs > u32::MAX as usize || total_glyphs > isize::MAX as usize {
        return Err(MappingContractError::GlyphIndexOutOfRange);
    }
    if range.is_empty() && total_glyphs != 0 {
        return Err(MappingContractError::EmptyFragmentWithGlyphs);
    }
    if let GraphemeSupport::Available(partition) = global_graphemes {
        if partition.text.as_ref() != full_text {
            return Err(MappingContractError::InvalidGlobalGraphemePartition);
        }
    }

    let mut slots: Vec<Option<(&PlannedShapingItem<'_>, MappingGlyphInput)>> =
        vec![None; total_glyphs];
    for item in &planned_items {
        for glyph in item.glyphs {
            let index = glyph.glyph_index as usize;
            if index >= slots.len() {
                return Err(MappingContractError::GlyphIndexOutOfRange);
            }
            if slots[index].is_some() {
                return Err(MappingContractError::DuplicateGlyphEvidenceId);
            }
            slots[index] = Some((item, *glyph));
        }
    }

    let mut decisions: Vec<Option<Result<usize, RejectedAnchor>>> = vec![None; total_glyphs];
    let mut accepted_by_item: BTreeMap<ShapingItemId, BTreeMap<usize, Vec<GlyphEvidenceId>>> =
        BTreeMap::new();
    let mut rejected_by_item: BTreeMap<ShapingItemId, Vec<RejectedAnchor>> = BTreeMap::new();

    for (index, slot) in slots.iter().enumerate() {
        let (item, glyph) = slot
            .as_ref()
            .ok_or(MappingContractError::MissingGlyphIndex)?;
        let evidence = GlyphEvidenceId {
            fragment: fragment_id,
            glyph_index: glyph.glyph_index,
        };
        match validate_item_anchor(
            glyph,
            item.id,
            fragment_text,
            &range,
            &item.range,
            full_text,
        )? {
            Ok(anchor) => {
                accepted_by_item
                    .entry(item.id)
                    .or_default()
                    .entry(anchor)
                    .or_default()
                    .push(evidence);
                decisions[index] = Some(Ok(anchor));
            }
            Err(rejected) => {
                rejected_by_item
                    .entry(item.id)
                    .or_default()
                    .push(rejected.clone());
                decisions[index] = Some(Err(rejected));
            }
        }
    }
    for rejected in rejected_by_item.values_mut() {
        rejected.sort_by_key(|anchor| anchor.id.glyph_index);
    }

    let mut clusters = Vec::new();
    let mut cluster_ids: BTreeMap<(ShapingItemId, usize), ClusterId> = BTreeMap::new();
    let mut item_cluster_ids: BTreeMap<ShapingItemId, Vec<ClusterId>> = BTreeMap::new();
    for item in &planned_items {
        let Some(by_anchor) = accepted_by_item.get(&item.id) else {
            continue;
        };
        for (anchor, glyphs) in by_anchor {
            let id = ClusterId(
                u32::try_from(clusters.len())
                    .map_err(|_| MappingContractError::ClusterIdOverflow)?,
            );
            let mut glyphs = glyphs.clone();
            glyphs.sort_by_key(|glyph| glyph.glyph_index);
            clusters.push(ShapingClusterRecord {
                id,
                item: item.id,
                direction: item.direction,
                anchor: *anchor,
                glyphs,
            });
            cluster_ids.insert((item.id, *anchor), id);
            item_cluster_ids.entry(item.id).or_default().push(id);
        }
    }

    let mut records = Vec::with_capacity(total_glyphs);
    let mut ordered_inputs = Vec::with_capacity(total_glyphs);
    for (index, slot) in slots.iter().enumerate() {
        let (item, glyph) = slot
            .as_ref()
            .ok_or(MappingContractError::MissingGlyphIndex)?;
        ordered_inputs.push(*glyph);
        let decision = decisions[index]
            .as_ref()
            .ok_or(MappingContractError::MissingGlyphIndex)?;
        let result = match decision {
            Ok(anchor) => GlyphOwnershipResult::ValidOwned {
                cluster_id: *cluster_ids
                    .get(&(item.id, *anchor))
                    .ok_or(MappingContractError::OwnershipInvariantViolation)?,
            },
            Err(rejected) => GlyphOwnershipResult::Rejected {
                reason: rejected.reason,
            },
        };
        records.push(GlyphOwnershipRecord {
            id: GlyphEvidenceId {
                fragment: fragment_id,
                glyph_index: glyph.glyph_index,
            },
            item: item.id,
            glyph_id: glyph.glyph_id,
            local_cluster: glyph.local_cluster,
            result,
        });
    }
    let ownership = GlyphOwnership { records };
    validate_ownership_ledger(fragment_id, &ordered_inputs, &ownership.records)?;
    for record in &ownership.records {
        let slot = slots
            .get(record.id.glyph_index as usize)
            .and_then(Option::as_ref)
            .ok_or(MappingContractError::OwnershipInvariantViolation)?;
        if slot.0.id != record.item {
            return Err(MappingContractError::OwnershipInvariantViolation);
        }
    }

    let mut clusters_by_item: BTreeMap<ShapingItemId, Vec<ShapingClusterRecord>> = BTreeMap::new();
    for cluster in &clusters {
        clusters_by_item
            .entry(cluster.item)
            .or_default()
            .push(cluster.clone());
    }
    let mut ownership_by_item: BTreeMap<ShapingItemId, Vec<GlyphOwnershipRecord>> = BTreeMap::new();
    for record in &ownership.records {
        ownership_by_item
            .entry(record.item)
            .or_default()
            .push(record.clone());
    }

    let mut intervals = Vec::new();
    let mut item_records = Vec::with_capacity(planned_items.len());
    for item in &planned_items {
        let item_clusters = clusters_by_item.get(&item.id).cloned().unwrap_or_default();
        let item_rejected = rejected_by_item.get(&item.id).cloned().unwrap_or_default();
        let item_intervals = build_source_intervals(
            &item.range,
            item.glyphs.is_empty(),
            &item_clusters,
            &item_rejected,
        );
        validate_source_partition(&item.range, &item_intervals)?;
        let item_ownership = GlyphOwnership {
            records: ownership_by_item.get(&item.id).cloned().unwrap_or_default(),
        };
        validate_no_anchor_references(
            &SourcePartition {
                intervals: item_intervals.clone(),
            },
            &item_ownership,
        )?;
        intervals.extend(item_intervals);
        item_records.push(ShapingItemRecord {
            id: item.id,
            range: item.range.clone(),
            direction: item.direction,
            cluster_ids: item_cluster_ids.get(&item.id).cloned().unwrap_or_default(),
            rejected_glyphs: item_rejected.iter().map(|anchor| anchor.id).collect(),
        });
    }
    validate_fragment_interval_coverage(&range, &intervals)?;
    let source_partition = SourcePartition { intervals };

    let mut rejected_anchors = Vec::new();
    for item in &planned_items {
        if let Some(rejected) = rejected_by_item.get(&item.id) {
            rejected_anchors.extend(rejected.iter().cloned());
        }
    }

    let source_completeness = fragment_source_completeness(full_text, &range);
    let (grapheme_associations, mut association_status) = match global_graphemes {
        GraphemeSupport::Available(partition) => {
            let associations = build_grapheme_associations(&source_partition, partition);
            let status = association_completeness(
                global_graphemes,
                &range,
                &clusters,
                &source_partition,
                &ownership,
                &associations,
            );
            (associations, status)
        }
        GraphemeSupport::Unavailable(_) => {
            (Vec::new(), GraphemeAssociationCompleteness::Unavailable)
        }
    };
    if source_completeness == SourcePartitionCompleteness::Partial
        && association_status == GraphemeAssociationCompleteness::Complete
    {
        association_status = GraphemeAssociationCompleteness::Partial;
    }

    let valid_ownership_availability = if ownership.has_valid_owner() {
        ValidOwnershipAvailability::Available
    } else {
        ValidOwnershipAvailability::Unavailable
    };

    Ok(FragmentMapping {
        fragment_id,
        source_partition,
        items: item_records,
        clusters,
        glyph_ownership: ownership,
        rejected_anchors,
        grapheme_associations,
        source_completeness,
        ownership_accounting_completeness: OwnershipAccountingCompleteness::Complete,
        valid_ownership_availability,
        association_completeness: association_status,
    })
}

fn map_fragment(input: FragmentInput<'_>) -> Result<FragmentMapping, MappingContractError> {
    map_fragment_items(
        input.fragment_id,
        input.full_text,
        input.fragment_text,
        input.range,
        None,
        input.glyphs,
        input.global_graphemes,
    )
}

fn multi_source_completeness(
    full_text: &str,
    fragments: &[FragmentMapping],
) -> SourcePartitionCompleteness {
    if full_text.is_empty() {
        return SourcePartitionCompleteness::Complete;
    }

    let mut cursor = 0usize;
    let mut covered = false;
    for fragment in fragments {
        if fragment.source_partition.intervals.is_empty() {
            continue;
        }
        covered = true;
        if fragment
            .source_partition
            .intervals
            .first()
            .is_none_or(|interval| interval.range.start != cursor)
        {
            return SourcePartitionCompleteness::Partial;
        }
        let end = fragment
            .source_partition
            .intervals
            .last()
            .map(|interval| interval.range.end)
            .unwrap_or(cursor);
        if end < cursor {
            return SourcePartitionCompleteness::Partial;
        }
        cursor = end;
    }

    if covered && cursor == full_text.len() {
        SourcePartitionCompleteness::Complete
    } else {
        SourcePartitionCompleteness::Partial
    }
}

fn multi_association_completeness(
    full_text: &str,
    global: &ValidatedGlobalPartition,
    fragments: &[FragmentMapping],
    clusters: &[MultiShapingClusterRecord],
    associations: &[MultiGraphemeAssociation],
) -> GraphemeAssociationCompleteness {
    if full_text.is_empty() || clusters.is_empty() {
        return GraphemeAssociationCompleteness::Unavailable;
    }

    let mut envelope_ranges = Vec::new();
    let mut has_non_envelope_interval = false;
    let mut has_rejected = false;
    for fragment in fragments {
        has_rejected |= fragment.glyph_ownership.has_rejected();
        for interval in &fragment.source_partition.intervals {
            match &interval.kind {
                SourceIntervalKind::ClusterEnvelope { .. } => {
                    envelope_ranges.push(interval.range.clone());
                }
                _ => has_non_envelope_interval = true,
            }
        }
    }
    if has_rejected || has_non_envelope_interval {
        return GraphemeAssociationCompleteness::Partial;
    }

    envelope_ranges.sort_by_key(|range| (range.start, range.end));
    let mut cursor = 0usize;
    for range in envelope_ranges {
        if range.start > cursor {
            return GraphemeAssociationCompleteness::Partial;
        }
        if range.end > cursor {
            cursor = range.end;
        }
    }
    if cursor != full_text.len() {
        return GraphemeAssociationCompleteness::Partial;
    }

    let associated = associations
        .iter()
        .map(|association| association.grapheme_id)
        .collect::<BTreeSet<_>>();
    if global
        .graphemes
        .iter()
        .any(|grapheme| !associated.contains(&grapheme.id))
    {
        return GraphemeAssociationCompleteness::Partial;
    }

    GraphemeAssociationCompleteness::Complete
}

fn map_fragments(
    input: MultiFragmentInput<'_>,
) -> Result<MultiFragmentMapping, MappingContractError> {
    if input.global_graphemes.text.as_ref() != input.full_text {
        return Err(MappingContractError::InvalidGlobalGraphemePartition);
    }

    let mut ids = BTreeSet::new();
    for fragment in input.fragments {
        if !ids.insert(fragment.fragment_id) {
            return Err(MappingContractError::DuplicateFragmentId);
        }
    }

    let mut ordered = input.fragments.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|fragment| {
        (
            fragment.range.start,
            fragment.range.end,
            fragment.fragment_id,
        )
    });
    let mut previous_end = None;
    for fragment in &ordered {
        if fragment.range.is_empty() {
            continue;
        }
        if previous_end.is_some_and(|end| fragment.range.start < end) {
            return Err(MappingContractError::OverlappingFragmentRanges);
        }
        previous_end = Some(
            previous_end
                .unwrap_or(fragment.range.start)
                .max(fragment.range.end),
        );
    }

    let mut fragments = Vec::with_capacity(ordered.len());
    for fragment in ordered {
        fragments.push(map_fragment_items(
            fragment.fragment_id,
            input.full_text,
            fragment.fragment_text,
            fragment.range.clone(),
            Some(fragment.items),
            &[],
            GraphemeSupport::Available(input.global_graphemes),
        )?);
    }

    let mut clusters = Vec::new();
    let mut associations = Vec::new();
    let mut ownership_records = Vec::new();
    let mut rejected_anchors = Vec::new();
    for fragment in &fragments {
        let mut envelope_by_cluster = BTreeMap::new();
        for interval in &fragment.source_partition.intervals {
            if let SourceIntervalKind::ClusterEnvelope { cluster_id } = &interval.kind {
                if envelope_by_cluster
                    .insert(*cluster_id, interval.range.clone())
                    .is_some()
                {
                    return Err(MappingContractError::MissingPartitionCoverage);
                }
            }
        }
        for cluster in &fragment.clusters {
            let range = envelope_by_cluster
                .get(&cluster.id)
                .cloned()
                .ok_or(MappingContractError::MissingPartitionCoverage)?;
            clusters.push(MultiShapingClusterRecord {
                id: ShapingClusterId {
                    fragment: fragment.fragment_id,
                    cluster: cluster.id,
                },
                item: cluster.item,
                range,
                direction: cluster.direction,
                anchor: cluster.anchor,
                glyphs: cluster.glyphs.clone(),
            });
        }
        associations.extend(fragment.grapheme_associations.iter().map(|association| {
            MultiGraphemeAssociation {
                cluster_id: ShapingClusterId {
                    fragment: fragment.fragment_id,
                    cluster: association.cluster_id,
                },
                grapheme_id: association.grapheme_id,
            }
        }));
        ownership_records.extend(fragment.glyph_ownership.records.iter().cloned());
        rejected_anchors.extend(fragment.rejected_anchors.iter().cloned());
    }

    let mut seen_glyphs = BTreeSet::new();
    for record in &ownership_records {
        if !seen_glyphs.insert(record.id) {
            return Err(MappingContractError::OwnershipInvariantViolation);
        }
    }
    let glyph_ownership = GlyphOwnership {
        records: ownership_records,
    };
    let valid_ownership_availability = if glyph_ownership.has_valid_owner() {
        ValidOwnershipAvailability::Available
    } else {
        ValidOwnershipAvailability::Unavailable
    };
    let source_completeness = multi_source_completeness(input.full_text, &fragments);
    let association_completeness = multi_association_completeness(
        input.full_text,
        input.global_graphemes,
        &fragments,
        &clusters,
        &associations,
    );

    Ok(MultiFragmentMapping {
        fragments,
        clusters,
        glyph_ownership,
        rejected_anchors,
        grapheme_associations: associations,
        source_completeness,
        ownership_accounting_completeness: OwnershipAccountingCompleteness::Complete,
        valid_ownership_availability,
        association_completeness,
    })
}

#[cfg(feature = "shaping")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShapedGlyphEvidence {
    pub(super) glyph_id: u16,
    pub(super) local_cluster: usize,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShapedItemEvidence<'a> {
    pub(super) item_index: u32,
    pub(super) range: Range<usize>,
    pub(super) glyphs: &'a [ShapedGlyphEvidence],
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShapedFragmentEvidence<'a> {
    pub(super) range: Range<usize>,
    pub(super) rtl: bool,
    pub(super) items: &'a [ShapedItemEvidence<'a>],
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MappedGrapheme {
    pub(super) id: u32,
    pub(super) range: Range<usize>,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MappedLayoutCluster {
    pub(super) item_index: u32,
    pub(super) anchor: usize,
    pub(super) range: Range<usize>,
    pub(super) glyph_indices: Vec<u32>,
    pub(super) grapheme_ids: Vec<u32>,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MappedLayoutFragment {
    pub(super) range: Range<usize>,
    pub(super) rtl: bool,
    /// Glyph-indexed absolute UTF-8 anchors, in source item order.
    pub(super) glyph_clusters: Vec<usize>,
    pub(super) clusters: Vec<MappedLayoutCluster>,
    pub(super) source_completeness: SourcePartitionCompleteness,
    pub(super) association_completeness: GraphemeAssociationCompleteness,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MappedLayout {
    pub(super) fragments: Vec<MappedLayoutFragment>,
    pub(super) graphemes: Vec<MappedGrapheme>,
    pub(super) source_completeness: SourcePartitionCompleteness,
    pub(super) ownership_accounting_completeness: OwnershipAccountingCompleteness,
    pub(super) valid_ownership_availability: ValidOwnershipAvailability,
    pub(super) association_completeness: GraphemeAssociationCompleteness,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MappedLayoutFailureReason {
    InvalidClusterAnchor,
    MappingStructuralFailure,
}

#[cfg(feature = "shaping")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MappedLayoutFailure {
    pub(super) reason: MappedLayoutFailureReason,
    pub(super) fragment_id: Option<FragmentId>,
    pub(super) glyph_index: Option<u32>,
    pub(super) source_range: Option<Range<usize>>,
}

#[cfg(feature = "shaping")]
impl MappedLayoutFailure {
    fn structural(fragment_id: Option<FragmentId>, source_range: Option<Range<usize>>) -> Self {
        Self {
            reason: MappedLayoutFailureReason::MappingStructuralFailure,
            fragment_id,
            glyph_index: None,
            source_range,
        }
    }

    fn invalid_cluster_anchor(
        fragment_id: Option<FragmentId>,
        glyph_index: Option<u32>,
        source_range: Option<Range<usize>>,
    ) -> Self {
        Self {
            reason: MappedLayoutFailureReason::InvalidClusterAnchor,
            fragment_id,
            glyph_index,
            source_range,
        }
    }
}

/// Validate real rustybuzz evidence through the A2 mapping contract and project
/// the resulting source ownership back to the layout layer.
///
/// This bridge deliberately does not repair or re-segment input. Any structural
/// mismatch, rejected anchor, partial source coverage, duplicate or missing
/// glyph ownership, or cluster anchor outside a valid UTF-8 boundary inside its
/// fragment/item makes the whole production layout fail closed.
///
/// Fragments and items may split a global grapheme at valid UTF-8 boundaries
/// (for example when Bidi visual runs separate a prepend scalar from its base).
/// Half-open cluster overlays preserve the shared [`GraphemeId`] association
/// without inventing an inner caret.
#[cfg(feature = "shaping")]
pub(super) fn validate_shaped_layout(
    full_text: &str,
    fragments: &[ShapedFragmentEvidence<'_>],
) -> Result<MappedLayout, MappedLayoutFailure> {
    let global = ValidatedGlobalPartition::from_text(full_text)
        .map_err(|_| MappedLayoutFailure::structural(None, None))?;

    for (fragment_index, fragment) in fragments.iter().enumerate() {
        let fragment_id = FragmentId::from_index(fragment_index);
        if fragment.range.start > fragment.range.end
            || fragment.range.end > full_text.len()
            || !full_text.is_char_boundary(fragment.range.start)
            || !full_text.is_char_boundary(fragment.range.end)
        {
            return Err(MappedLayoutFailure::structural(fragment_id, None));
        }
        for item in fragment.items {
            if item.range.start > item.range.end
                || item.range.start < fragment.range.start
                || item.range.end > fragment.range.end
                || !full_text.is_char_boundary(item.range.start)
                || !full_text.is_char_boundary(item.range.end)
            {
                return Err(MappedLayoutFailure::structural(
                    fragment_id,
                    Some(item.range.clone()),
                ));
            }
        }
    }

    struct OwnedItem<'a> {
        item_index: u32,
        text: &'a str,
        range: Range<usize>,
        direction: ShapingDirection,
        glyphs: Vec<MappingGlyphInput>,
    }
    struct OwnedFragment<'a> {
        fragment_id: FragmentId,
        text: &'a str,
        range: Range<usize>,
        rtl: bool,
        items: Vec<OwnedItem<'a>>,
    }

    let mut owned_fragments = Vec::with_capacity(fragments.len());
    for (fragment_index, fragment) in fragments.iter().enumerate() {
        let fragment_id = FragmentId::from_index(fragment_index)
            .ok_or_else(|| MappedLayoutFailure::structural(None, None))?;
        let fragment_text = full_text.get(fragment.range.clone()).ok_or_else(|| {
            MappedLayoutFailure::structural(Some(fragment_id), Some(fragment.range.clone()))
        })?;
        let mut owned_items = Vec::with_capacity(fragment.items.len());
        let mut next_glyph_index = 0u32;
        for item in fragment.items {
            let item_text = full_text.get(item.range.clone()).ok_or_else(|| {
                MappedLayoutFailure::structural(Some(fragment_id), Some(item.range.clone()))
            })?;
            let mut glyphs = Vec::with_capacity(item.glyphs.len());
            for glyph in item.glyphs {
                let fragment_local = item
                    .range
                    .start
                    .checked_sub(fragment.range.start)
                    .and_then(|base| base.checked_add(glyph.local_cluster))
                    .ok_or_else(|| {
                        MappedLayoutFailure::invalid_cluster_anchor(
                            Some(fragment_id),
                            Some(next_glyph_index),
                            Some(item.range.clone()),
                        )
                    })?;
                glyphs.push(MappingGlyphInput {
                    glyph_index: next_glyph_index,
                    glyph_id: glyph.glyph_id,
                    local_cluster: fragment_local,
                });
                next_glyph_index = next_glyph_index.checked_add(1).ok_or_else(|| {
                    MappedLayoutFailure::structural(Some(fragment_id), Some(item.range.clone()))
                })?;
            }
            owned_items.push(OwnedItem {
                item_index: item.item_index,
                text: item_text,
                range: item.range.clone(),
                direction: if fragment.rtl {
                    ShapingDirection::Rtl
                } else {
                    ShapingDirection::Ltr
                },
                glyphs,
            });
        }
        owned_fragments.push(OwnedFragment {
            fragment_id,
            text: fragment_text,
            range: fragment.range.clone(),
            rtl: fragment.rtl,
            items: owned_items,
        });
    }

    let item_views = owned_fragments
        .iter()
        .map(|fragment| {
            fragment
                .items
                .iter()
                .map(|item| MappingShapingItemInput {
                    item_index: item.item_index,
                    text: item.text,
                    range: item.range.clone(),
                    direction: item.direction,
                    glyphs: &item.glyphs,
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let fragment_views = owned_fragments
        .iter()
        .zip(&item_views)
        .map(|(fragment, items)| MappingFragmentInput {
            fragment_id: fragment.fragment_id,
            fragment_text: fragment.text,
            range: fragment.range.clone(),
            items,
        })
        .collect::<Vec<_>>();

    let mapping = match map_fragments(MultiFragmentInput {
        full_text,
        global_graphemes: &global,
        fragments: &fragment_views,
    }) {
        Ok(mapping) => mapping,
        Err(MappingContractError::GlyphAnchorOutsideShapingItem) => {
            let mut glyph_index = 0u32;
            for (fragment_index, fragment) in owned_fragments.iter().enumerate() {
                let fragment_id = FragmentId::from_index(fragment_index);
                for item in &fragment.items {
                    for glyph in &item.glyphs {
                        let absolute = fragment.range.start.checked_add(glyph.local_cluster);
                        let inside_fragment = absolute.is_some_and(|offset| {
                            offset >= fragment.range.start && offset < fragment.range.end
                        });
                        let outside_item = absolute.is_none_or(|offset| {
                            offset < item.range.start || offset >= item.range.end
                        });
                        if inside_fragment && outside_item {
                            return Err(MappedLayoutFailure::invalid_cluster_anchor(
                                fragment_id,
                                Some(glyph_index),
                                Some(item.range.clone()),
                            ));
                        }
                        glyph_index = glyph_index.saturating_add(1);
                    }
                }
            }
            return Err(MappedLayoutFailure::invalid_cluster_anchor(
                None, None, None,
            ));
        }
        Err(_) => {
            return Err(MappedLayoutFailure::structural(
                None,
                Some(0..full_text.len()),
            ));
        }
    };

    if mapping.source_completeness != SourcePartitionCompleteness::Complete
        || mapping.ownership_accounting_completeness != OwnershipAccountingCompleteness::Complete
    {
        return Err(MappedLayoutFailure::structural(
            None,
            Some(0..full_text.len()),
        ));
    }

    let fragment_range = |fragment_id: FragmentId| {
        usize::try_from(fragment_id.index())
            .ok()
            .and_then(|index| owned_fragments.get(index))
            .map(|fragment| fragment.range.clone())
    };
    if let Some(rejected) = mapping.rejected_anchors.first() {
        let item_range = mapping
            .fragments
            .iter()
            .find(|fragment| fragment.fragment_id == rejected.id.fragment)
            .and_then(|fragment| fragment.items.iter().find(|item| item.id == rejected.item))
            .map(|item| item.range.clone());
        return Err(MappedLayoutFailure::invalid_cluster_anchor(
            Some(rejected.id.fragment),
            Some(rejected.id.glyph_index),
            item_range.or_else(|| fragment_range(rejected.id.fragment)),
        ));
    }
    if let Some(rejected) = mapping.glyph_ownership.rejected_ids().into_iter().next() {
        return Err(MappedLayoutFailure::invalid_cluster_anchor(
            Some(rejected.fragment),
            Some(rejected.glyph_index),
            fragment_range(rejected.fragment),
        ));
    }

    let projected = (|| -> Option<MappedLayout> {
        let mut associations_by_cluster: BTreeMap<ShapingClusterId, Vec<u32>> = BTreeMap::new();
        for association in &mapping.grapheme_associations {
            associations_by_cluster
                .entry(association.cluster_id)
                .or_default()
                .push(association.grapheme_id.0);
        }

        let mut projected_fragments = Vec::with_capacity(fragments.len());
        for fragment in &owned_fragments {
            let fragment_mapping = mapping
                .fragments
                .iter()
                .find(|mapped| mapped.fragment_id == fragment.fragment_id)?;
            let glyph_count = fragment
                .items
                .iter()
                .try_fold(0usize, |count, item| count.checked_add(item.glyphs.len()))?;
            let mut ownership_by_index = vec![None; glyph_count];
            for record in &fragment_mapping.glyph_ownership.records {
                if record.id.fragment != fragment.fragment_id {
                    return None;
                }
                let slot = ownership_by_index.get_mut(record.id.glyph_index as usize)?;
                if slot.replace(record).is_some() {
                    return None;
                }
            }
            if ownership_by_index.iter().any(Option::is_none) {
                return None;
            }
            let mut glyph_clusters = vec![None; glyph_count];
            let mut clusters = Vec::new();
            let mut cluster_anchors = BTreeMap::new();
            for cluster in mapping
                .clusters
                .iter()
                .filter(|cluster| cluster.id.fragment == fragment.fragment_id)
            {
                if cluster.anchor < fragment.range.start
                    || cluster.anchor >= fragment.range.end
                    || cluster.range.start != cluster.anchor
                    || cluster.range.end > fragment.range.end
                    || cluster.range.start >= cluster.range.end
                {
                    return None;
                }
                if cluster_anchors
                    .insert(cluster.id.cluster, cluster.anchor)
                    .is_some()
                {
                    return None;
                }
                for glyph in &cluster.glyphs {
                    if glyph.fragment != fragment.fragment_id {
                        return None;
                    }
                    let record = (*ownership_by_index.get(glyph.glyph_index as usize)?)?;
                    if record.item != cluster.item
                        || !matches!(
                            record.result,
                            GlyphOwnershipResult::ValidOwned { cluster_id }
                                if cluster_id == cluster.id.cluster
                        )
                    {
                        return None;
                    }
                }
                let grapheme_ids = associations_by_cluster
                    .get(&cluster.id)
                    .cloned()
                    .unwrap_or_default();
                if grapheme_ids.is_empty() {
                    return None;
                }
                clusters.push(MappedLayoutCluster {
                    item_index: cluster.item.item_index,
                    anchor: cluster.anchor,
                    range: cluster.range.clone(),
                    glyph_indices: cluster
                        .glyphs
                        .iter()
                        .map(|glyph| glyph.glyph_index)
                        .collect(),
                    grapheme_ids,
                });
            }
            for record in ownership_by_index.into_iter().flatten() {
                let GlyphOwnershipResult::ValidOwned { cluster_id } = record.result else {
                    return None;
                };
                let anchor = *cluster_anchors.get(&cluster_id)?;
                let slot = glyph_clusters.get_mut(record.id.glyph_index as usize)?;
                if slot.replace(anchor).is_some() {
                    return None;
                }
            }
            let glyph_clusters = glyph_clusters.into_iter().collect::<Option<Vec<_>>>()?;
            projected_fragments.push(MappedLayoutFragment {
                range: fragment.range.clone(),
                rtl: fragment.rtl,
                glyph_clusters,
                clusters,
                source_completeness: fragment_mapping.source_completeness,
                association_completeness: fragment_mapping.association_completeness,
            });
        }

        Some(MappedLayout {
            fragments: projected_fragments,
            graphemes: global
                .graphemes
                .iter()
                .map(|grapheme| MappedGrapheme {
                    id: grapheme.id.0,
                    range: grapheme.range.clone(),
                })
                .collect(),
            source_completeness: mapping.source_completeness,
            ownership_accounting_completeness: mapping.ownership_accounting_completeness,
            valid_ownership_availability: mapping.valid_ownership_availability,
            association_completeness: mapping.association_completeness,
        })
    })();

    projected.ok_or_else(|| MappedLayoutFailure::structural(None, Some(0..full_text.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAGMENT: FragmentId = FragmentId(7);

    fn partition(text: &str) -> ValidatedGlobalPartition {
        ValidatedGlobalPartition::from_text(text).expect("valid global partition")
    }

    fn glyph(index: u32, local_cluster: usize) -> MappingGlyphInput {
        MappingGlyphInput {
            glyph_index: index,
            glyph_id: (index as u16) + 1,
            local_cluster,
        }
    }

    fn input<'a>(
        full_text: &'a str,
        range: Range<usize>,
        glyphs: &'a [MappingGlyphInput],
        graphemes: &'a ValidatedGlobalPartition,
    ) -> FragmentInput<'a> {
        let fragment_text = &full_text[range.clone()];
        FragmentInput {
            fragment_id: FRAGMENT,
            full_text,
            fragment_text,
            range,
            glyphs,
            global_graphemes: GraphemeSupport::Available(graphemes),
        }
    }

    fn input_without_graphemes<'a>(
        full_text: &'a str,
        range: Range<usize>,
        glyphs: &'a [MappingGlyphInput],
    ) -> FragmentInput<'a> {
        let fragment_text = &full_text[range.clone()];
        FragmentInput {
            fragment_id: FRAGMENT,
            full_text,
            fragment_text,
            range,
            glyphs,
            global_graphemes: GraphemeSupport::Unavailable(GraphemeUnavailableReason::NotProvided),
        }
    }

    fn map<'a>(
        full_text: &'a str,
        range: Range<usize>,
        glyphs: &'a [MappingGlyphInput],
        graphemes: &'a ValidatedGlobalPartition,
    ) -> Result<FragmentMapping, MappingContractError> {
        map_fragment(input(full_text, range, glyphs, graphemes))
    }

    fn cluster_interval(range: Range<usize>, cluster_id: u32) -> SourceInterval {
        SourceInterval {
            range,
            kind: SourceIntervalKind::ClusterEnvelope {
                cluster_id: ClusterId(cluster_id),
            },
        }
    }

    fn unanchored_interval(range: Range<usize>) -> SourceInterval {
        SourceInterval {
            range,
            kind: SourceIntervalKind::Unanchored {
                reason: UnanchoredReason::PrefixBeforeFirstAnchor,
            },
        }
    }

    fn no_anchor_interval(
        range: Range<usize>,
        reason: NoAnchorOutputReason,
        rejected_glyphs: Vec<GlyphEvidenceId>,
    ) -> SourceInterval {
        SourceInterval {
            range,
            kind: SourceIntervalKind::NoAnchorOutput {
                reason,
                rejected_glyphs,
            },
        }
    }

    fn assert_no_anchor_output(mapping: &FragmentMapping, reason: NoAnchorOutputReason) {
        assert_eq!(mapping.source_partition.intervals.len(), 1);
        let interval = &mapping.source_partition.intervals[0];
        assert!(matches!(
            interval.kind,
            SourceIntervalKind::NoAnchorOutput {
                reason: actual_reason,
                ..
            } if actual_reason == reason
        ));
        assert!(mapping.clusters.is_empty());
        assert!(mapping.grapheme_associations.is_empty());
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
    }

    fn shaping_item<'a>(
        full_text: &'a str,
        item_index: u32,
        range: Range<usize>,
        direction: ShapingDirection,
        glyphs: &'a [MappingGlyphInput],
    ) -> MappingShapingItemInput<'a> {
        MappingShapingItemInput {
            item_index,
            text: full_text
                .get(range.clone())
                .expect("test shaping item range must be a valid UTF-8 slice"),
            range,
            direction,
            glyphs,
        }
    }

    fn mapping_fragment<'a>(
        full_text: &'a str,
        fragment_id: u32,
        range: Range<usize>,
        items: &'a [MappingShapingItemInput<'a>],
    ) -> MappingFragmentInput<'a> {
        MappingFragmentInput {
            fragment_id: FragmentId(fragment_id),
            fragment_text: full_text
                .get(range.clone())
                .expect("test fragment range must be a valid UTF-8 slice"),
            range,
            items,
        }
    }

    fn map_multi<'a>(
        full_text: &'a str,
        global_graphemes: &'a ValidatedGlobalPartition,
        fragments: &'a [MappingFragmentInput<'a>],
    ) -> Result<MultiFragmentMapping, MappingContractError> {
        map_fragments(MultiFragmentInput {
            full_text,
            global_graphemes,
            fragments,
        })
    }

    fn global_cluster(fragment: u32, cluster: u32) -> ShapingClusterId {
        ShapingClusterId {
            fragment: FragmentId(fragment),
            cluster: ClusterId(cluster),
        }
    }

    #[test]
    fn synthetic_input_normal_fragment() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters.len(), 1);
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_input_rejects_out_of_bounds_range() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [];
        let result = map_fragment(FragmentInput {
            fragment_id: FRAGMENT,
            full_text: text,
            fragment_text: "",
            range: 0..4,
            glyphs: &glyphs,
            global_graphemes: GraphemeSupport::Available(&p),
        });
        assert_eq!(result, Err(MappingContractError::InvalidFragmentRange));
    }

    #[test]
    fn synthetic_input_rejects_non_utf8_range_endpoint() {
        let text = "é";
        let p = partition(text);
        let glyphs = [];
        let result = map_fragment(FragmentInput {
            fragment_id: FRAGMENT,
            full_text: text,
            fragment_text: "",
            range: 0..1,
            glyphs: &glyphs,
            global_graphemes: GraphemeSupport::Available(&p),
        });
        assert_eq!(result, Err(MappingContractError::InvalidFragmentRange));
    }

    #[test]
    fn synthetic_input_rejects_fragment_text_mismatch() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [];
        let result = map_fragment(FragmentInput {
            fragment_id: FRAGMENT,
            full_text: text,
            fragment_text: "x",
            range: 0..1,
            glyphs: &glyphs,
            global_graphemes: GraphemeSupport::Available(&p),
        });
        assert_eq!(result, Err(MappingContractError::FragmentTextMismatch));
    }

    #[test]
    fn synthetic_input_empty_fragment_and_empty_glyphs() {
        let text = "";
        let p = partition(text);
        let glyphs = [];
        let mapping = map(text, 0..0, &glyphs, &p).unwrap();
        assert!(mapping.source_partition.intervals.is_empty());
        assert!(mapping.clusters.is_empty());
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[test]
    fn synthetic_input_rejects_empty_fragment_with_glyphs() {
        let text = "";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let result = map_fragment(input(text, 0..0, &glyphs, &p));
        assert_eq!(result, Err(MappingContractError::EmptyFragmentWithGlyphs));
    }

    #[test]
    fn synthetic_input_rejects_duplicate_glyph_index() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(0, 1)];
        let result = map_fragment(input(text, 0..3, &glyphs, &p));
        assert_eq!(result, Err(MappingContractError::DuplicateGlyphEvidenceId));
    }

    #[test]
    fn synthetic_input_rejects_out_of_range_glyph_index_representing_missing_index() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(2, 2)];
        let result = map_fragment(input(text, 0..3, &glyphs, &p));
        assert_eq!(result, Err(MappingContractError::GlyphIndexOutOfRange));
    }

    #[test]
    fn synthetic_input_rejects_out_of_range_glyph_index() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(1, 0)];
        let result = map_fragment(input(text, 0..3, &glyphs, &p));
        assert_eq!(result, Err(MappingContractError::GlyphIndexOutOfRange));
    }

    #[test]
    fn synthetic_global_partition_valid_and_empty() {
        let p = partition("abc");
        assert_eq!(p.graphemes.len(), 3);
        assert_eq!(p.graphemes[0].range, 0..1);
        assert_eq!(p.graphemes[2].range, 2..3);

        let empty = partition("");
        assert!(empty.graphemes.is_empty());
        assert_eq!(empty.text.len(), 0);
    }

    #[test]
    fn synthetic_global_partition_rejects_gap_overlap_order_and_bounds() {
        let text = "abc";
        let cases = [
            vec![
                GlobalGraphemeRange {
                    id: GraphemeId(1),
                    range: 0..1,
                },
                GlobalGraphemeRange {
                    id: GraphemeId(2),
                    range: 2..3,
                },
            ],
            vec![
                GlobalGraphemeRange {
                    id: GraphemeId(1),
                    range: 0..2,
                },
                GlobalGraphemeRange {
                    id: GraphemeId(2),
                    range: 1..3,
                },
            ],
            vec![
                GlobalGraphemeRange {
                    id: GraphemeId(1),
                    range: 1..2,
                },
                GlobalGraphemeRange {
                    id: GraphemeId(2),
                    range: 0..1,
                },
            ],
            vec![GlobalGraphemeRange {
                id: GraphemeId(1),
                range: 0..4,
            }],
        ];
        for graphemes in cases {
            assert_eq!(
                ValidatedGlobalPartition::from_ranges(text, graphemes),
                Err(MappingContractError::InvalidGlobalGraphemePartition)
            );
        }
    }

    #[test]
    fn synthetic_global_partition_rejects_duplicate_ids_and_ranges() {
        let text = "ab";
        let duplicate_ids = vec![
            GlobalGraphemeRange {
                id: GraphemeId(1),
                range: 0..1,
            },
            GlobalGraphemeRange {
                id: GraphemeId(1),
                range: 1..2,
            },
        ];
        assert_eq!(
            ValidatedGlobalPartition::from_ranges(text, duplicate_ids),
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        );

        let duplicate_ranges = vec![
            GlobalGraphemeRange {
                id: GraphemeId(1),
                range: 0..1,
            },
            GlobalGraphemeRange {
                id: GraphemeId(2),
                range: 0..1,
            },
        ];
        assert_eq!(
            ValidatedGlobalPartition::from_ranges(text, duplicate_ranges),
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        );
    }

    #[test]
    fn synthetic_global_partition_rejects_non_utf8_boundary() {
        let text = "é";
        let graphemes = vec![GlobalGraphemeRange {
            id: GraphemeId(1),
            range: 0..1,
        }];
        assert_eq!(
            ValidatedGlobalPartition::from_ranges(text, graphemes),
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        );
    }

    #[test]
    fn synthetic_global_partition_rejects_empty_text_with_ranges() {
        let graphemes = vec![GlobalGraphemeRange {
            id: GraphemeId(1),
            range: 0..1,
        }];
        assert_eq!(
            ValidatedGlobalPartition::from_ranges("", graphemes),
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        );
    }

    #[test]
    fn synthetic_global_grapheme_shared_across_fragments() {
        let text = "e\u{0301}x";
        let p = partition(text);
        let first_glyph = [glyph(0, 0)];
        let second_glyph = [glyph(0, 0)];
        let first_range = 0..1;
        let second_range = 1..3;

        let first = map_fragment(FragmentInput {
            fragment_id: FragmentId(10),
            full_text: text,
            fragment_text: &text[first_range.clone()],
            range: first_range,
            glyphs: &first_glyph,
            global_graphemes: GraphemeSupport::Available(&p),
        })
        .unwrap();
        let second = map_fragment(FragmentInput {
            fragment_id: FragmentId(11),
            full_text: text,
            fragment_text: &text[second_range.clone()],
            range: second_range,
            glyphs: &second_glyph,
            global_graphemes: GraphemeSupport::Available(&p),
        })
        .unwrap();

        assert_eq!(first.grapheme_associations.len(), 1);
        assert_eq!(second.grapheme_associations.len(), 1);
        let first_grapheme = first.grapheme_associations[0].grapheme_id;
        let second_grapheme = second.grapheme_associations[0].grapheme_id;
        assert_eq!(first_grapheme, p.graphemes[0].id);
        assert_eq!(second_grapheme, p.graphemes[0].id);
        assert_ne!(first_grapheme, p.graphemes[1].id);

        assert_eq!(first.clusters[0].id, ClusterId(0));
        assert_eq!(second.clusters[0].id, ClusterId(0));
        assert_eq!(
            first.clusters[0].id,
            first.grapheme_associations[0].cluster_id
        );
        assert_eq!(
            second.clusters[0].id,
            second.grapheme_associations[0].cluster_id
        );
        assert_eq!(first.clusters[0].glyphs[0].fragment, FragmentId(10));
        assert_eq!(second.clusters[0].glyphs[0].fragment, FragmentId(11));

        assert_eq!(
            first.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
        assert_eq!(
            second.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
    }

    #[test]
    fn synthetic_unavailable_global_partition_keeps_mapping_but_no_association() {
        let text = "abc";
        let glyphs = [glyph(0, 0)];
        let mapping = map_fragment(input_without_graphemes(text, 0..3, &glyphs)).unwrap();
        assert!(mapping.grapheme_associations.is_empty());
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_available_global_partition_with_wrong_text_length_is_rejected() {
        let text = "ab";
        let p = partition("abc");
        let glyphs = [glyph(0, 0)];
        let result = map_fragment(FragmentInput {
            fragment_id: FRAGMENT,
            full_text: text,
            fragment_text: text,
            range: 0..2,
            glyphs: &glyphs,
            global_graphemes: GraphemeSupport::Available(&p),
        });
        assert_eq!(
            result,
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        );
    }

    #[test]
    fn synthetic_global_partition_rejects_same_length_different_text() {
        let partition_source = String::from("ab");
        let actual_text = String::from("é");
        let p = partition(&partition_source);
        let glyphs = [glyph(0, 0)];

        assert_eq!(p.text.len(), actual_text.len());
        assert_ne!(p.text.as_ref(), actual_text.as_str());
        assert_eq!(
            map(&actual_text, 0..2, &glyphs, &p),
            Err(MappingContractError::InvalidGlobalGraphemePartition)
        );
    }

    #[test]
    fn synthetic_global_partition_accepts_equal_text_from_independent_storage() {
        let partition_source = String::from("abc");
        let actual_text = String::from("abc");
        let p = partition(&partition_source);
        let glyphs = [glyph(0, 0)];

        assert_ne!(partition_source.as_ptr(), actual_text.as_ptr());
        assert_ne!(p.text.as_ptr(), actual_text.as_ptr());
        assert_eq!(p.text.as_ref(), actual_text.as_str());
        let mapping = map(&actual_text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters[0].id, ClusterId(0));
        assert_eq!(
            mapping.grapheme_associations,
            p.graphemes
                .iter()
                .map(|grapheme| GraphemeAssociation {
                    cluster_id: ClusterId(0),
                    grapheme_id: grapheme.id,
                })
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn synthetic_anchor_at_fragment_start_is_valid() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.source_partition.intervals[0].range, 0..3);
        assert!(matches!(
            mapping.source_partition.intervals[0].kind,
            SourceIntervalKind::ClusterEnvelope { .. }
        ));
    }

    #[test]
    fn synthetic_anchor_inside_utf8_but_not_grapheme_start_is_valid() {
        let text = "e\u{0301}";
        let p = partition(text);
        let glyphs = [glyph(0, 1)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters.len(), 1);
        assert_eq!(mapping.clusters[0].id, ClusterId(0));
        assert_eq!(mapping.clusters[0].anchor, 1);
        assert_eq!(mapping.source_partition.intervals.len(), 2);
        assert_eq!(mapping.source_partition.intervals[0].range, 0..1);
        assert!(matches!(
            mapping.source_partition.intervals[0].kind,
            SourceIntervalKind::Unanchored {
                reason: UnanchoredReason::PrefixBeforeFirstAnchor
            }
        ));
        assert_eq!(mapping.source_partition.intervals[1].range, 1..3);
        assert!(matches!(
            mapping.source_partition.intervals[1].kind,
            SourceIntervalKind::ClusterEnvelope {
                cluster_id: ClusterId(0)
            }
        ));
        for interval in &mapping.source_partition.intervals {
            assert!(text.is_char_boundary(interval.range.start));
            assert!(text.is_char_boundary(interval.range.end));
        }
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
    }

    #[test]
    fn synthetic_anchor_local_zero_at_nonzero_fragment_start_is_valid() {
        let text = "ab";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 1..2, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters.len(), 1);
        assert_eq!(mapping.clusters[0].anchor, 1);
        assert_eq!(mapping.source_partition.intervals[0].range, 1..2);
    }

    #[test]
    fn synthetic_anchor_at_fragment_end_is_rejected() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 3)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_no_anchor_output(&mapping, NoAnchorOutputReason::AllAnchorsInvalid);
        assert_eq!(
            mapping.rejected_anchors[0].reason,
            RejectedAnchorReason::OutOfRange
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );
    }

    #[test]
    fn synthetic_anchor_on_utf8_continuation_byte_is_rejected_without_snapping() {
        let text = "é";
        let p = partition(text);
        let glyphs = [glyph(0, 1)];
        let mapping = map(text, 0..2, &glyphs, &p).unwrap();
        assert_no_anchor_output(&mapping, NoAnchorOutputReason::AllAnchorsInvalid);
        assert_eq!(
            mapping.rejected_anchors[0].reason,
            RejectedAnchorReason::NonUtf8Boundary
        );
        assert!(mapping.clusters.is_empty());
    }

    #[test]
    fn synthetic_anchor_checked_offset_overflow_is_rejected() {
        let text = "ab";
        let p = partition(text);
        let glyphs = [MappingGlyphInput {
            glyph_index: 0,
            glyph_id: 1,
            local_cluster: usize::MAX,
        }];
        let mapping = map(text, 1..2, &glyphs, &p).unwrap();
        assert_eq!(
            mapping.rejected_anchors[0].reason,
            RejectedAnchorReason::OffsetOverflow
        );
    }

    #[test]
    fn synthetic_source_partition_empty_uses_no_interval() {
        let fragment = 0..0;
        assert_eq!(validate_source_partition(&fragment, &[]), Ok(()));
        assert_eq!(
            validate_source_partition(&fragment, &[cluster_interval(0..0, 0)],),
            Err(MappingContractError::EmptyFragmentHasIntervals)
        );
    }

    #[test]
    fn synthetic_source_partition_no_glyph_is_full_no_anchor_output() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_no_anchor_output(&mapping, NoAnchorOutputReason::NoGlyphOutput);
        assert_eq!(mapping.source_partition.intervals[0].range, 0..3);
        let SourceIntervalKind::NoAnchorOutput {
            reason,
            rejected_glyphs,
        } = &mapping.source_partition.intervals[0].kind
        else {
            panic!("expected no-anchor interval");
        };
        assert_eq!(*reason, NoAnchorOutputReason::NoGlyphOutput);
        assert!(rejected_glyphs.is_empty());
        assert!(mapping.glyph_ownership.records.is_empty());
        assert!(mapping.rejected_anchors.is_empty());
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[test]
    fn synthetic_source_partition_all_invalid_is_full_no_anchor_output() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 3), glyph(1, 4)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_no_anchor_output(&mapping, NoAnchorOutputReason::AllAnchorsInvalid);
        assert_eq!(mapping.source_partition.intervals[0].range, 0..3);
        let SourceIntervalKind::NoAnchorOutput {
            reason,
            rejected_glyphs,
        } = &mapping.source_partition.intervals[0].kind
        else {
            panic!("expected no-anchor interval");
        };
        assert_eq!(*reason, NoAnchorOutputReason::AllAnchorsInvalid);
        assert_eq!(mapping.rejected_anchors.len(), 2);
        let expected_rejected = vec![
            GlyphEvidenceId {
                fragment: FRAGMENT,
                glyph_index: 0,
            },
            GlyphEvidenceId {
                fragment: FRAGMENT,
                glyph_index: 1,
            },
        ];
        let ownership_rejected = mapping.glyph_ownership.rejected_ids();
        assert_eq!(rejected_glyphs, &expected_rejected);
        assert_eq!(rejected_glyphs, &ownership_rejected);
        assert_eq!(mapping.glyph_ownership.records.len(), 2);
        assert!(mapping
            .glyph_ownership
            .records
            .iter()
            .all(|record| matches!(record.result, GlyphOwnershipResult::Rejected { .. })));
        assert!(!mapping.glyph_ownership.has_valid_owner());
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[test]
    fn synthetic_source_partition_prefix_unanchored_and_envelope() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 2)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.source_partition.intervals.len(), 2);
        assert_eq!(
            mapping.source_partition.intervals[0],
            unanchored_interval(0..2)
        );
        assert!(matches!(
            mapping.source_partition.intervals[1].kind,
            SourceIntervalKind::ClusterEnvelope { .. }
        ));
        assert_eq!(mapping.source_partition.intervals[1].range, 2..3);
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
    }

    #[test]
    fn synthetic_source_partition_multiple_envelopes_and_duplicate_anchor() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(1, 0), glyph(2, 2)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters.len(), 2);
        assert_eq!(mapping.clusters[0].glyphs.len(), 2);
        assert_eq!(mapping.source_partition.intervals.len(), 2);
        assert_eq!(mapping.source_partition.intervals[0].range, 0..2);
        assert_eq!(mapping.source_partition.intervals[1].range, 2..3);
    }

    #[test]
    fn synthetic_source_partition_validates_empty_outside_order_and_gaps() {
        let fragment = 0..3;
        assert_eq!(
            validate_source_partition(&fragment, &[cluster_interval(0..0, 0)]),
            Err(MappingContractError::EmptyInterval)
        );
        assert_eq!(
            validate_source_partition(&fragment, &[cluster_interval(0..4, 0)]),
            Err(MappingContractError::IntervalOutsideFragment)
        );
        assert_eq!(
            validate_source_partition(
                &fragment,
                &[cluster_interval(1..3, 0), cluster_interval(0..1, 1)],
            ),
            Err(MappingContractError::NonContiguousOrOutOfOrder)
        );
        assert_eq!(
            validate_source_partition(
                &fragment,
                &[cluster_interval(0..1, 0), cluster_interval(2..3, 1)],
            ),
            Err(MappingContractError::NonContiguousOrOutOfOrder)
        );
        assert_eq!(
            validate_source_partition(
                &fragment,
                &[cluster_interval(0..2, 0), cluster_interval(1..3, 1)],
            ),
            Err(MappingContractError::NonContiguousOrOutOfOrder)
        );
    }

    #[test]
    fn synthetic_source_partition_rejects_mixed_or_incomplete_no_anchor_output() {
        let fragment = 0..3;
        assert_eq!(
            validate_source_partition(
                &fragment,
                &[
                    no_anchor_interval(0..3, NoAnchorOutputReason::NoGlyphOutput, vec![]),
                    cluster_interval(0..3, 0),
                ],
            ),
            Err(MappingContractError::NoAnchorOutputMixedWithOtherIntervals)
        );
        assert_eq!(
            validate_source_partition(
                &fragment,
                &[no_anchor_interval(
                    0..2,
                    NoAnchorOutputReason::NoGlyphOutput,
                    vec![],
                )],
            ),
            Err(MappingContractError::NoAnchorOutputNotFullFragment)
        );
    }

    #[test]
    fn synthetic_source_partition_rejects_mismatched_no_anchor_rejected_set() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 3), glyph(1, 4)];
        let mut mapping = map(text, 0..3, &glyphs, &p).unwrap();
        let interval = &mut mapping.source_partition.intervals[0];
        let SourceIntervalKind::NoAnchorOutput {
            rejected_glyphs, ..
        } = &mut interval.kind
        else {
            panic!("expected no-anchor interval");
        };
        rejected_glyphs.pop();
        assert_eq!(
            validate_no_anchor_references(&mapping.source_partition, &mapping.glyph_ownership),
            Err(MappingContractError::NoAnchorRejectedSetMismatch)
        );
    }

    #[test]
    fn synthetic_ownership_empty_all_valid_all_rejected_and_mixed() {
        let empty_glyphs = [];
        let empty = map("abc", 0..3, &empty_glyphs, &partition("abc")).unwrap();
        assert_eq!(
            empty.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            empty.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );

        let valid_glyphs = [glyph(0, 0), glyph(1, 1)];
        let valid = map("ab", 0..2, &valid_glyphs, &partition("ab")).unwrap();
        assert_eq!(
            valid.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            valid.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );

        let rejected_glyphs = [glyph(0, 3), glyph(1, 4)];
        let rejected = map("abc", 0..3, &rejected_glyphs, &partition("abc")).unwrap();
        assert_eq!(
            rejected.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            rejected.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );

        let mixed_glyphs = [glyph(0, 0), glyph(1, 4)];
        let mixed = map("abc", 0..3, &mixed_glyphs, &partition("abc")).unwrap();
        assert_eq!(
            mixed.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mixed.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
    }

    #[test]
    fn synthetic_ownership_ledger_rejects_missing_and_duplicate_records() {
        let text = "ab";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(1, 1)];
        let mapping = map(text, 0..2, &glyphs, &p).unwrap();
        let mut missing = mapping.glyph_ownership.records.clone();
        missing.pop();
        assert_eq!(
            validate_ownership_ledger(FRAGMENT, &glyphs, &missing),
            Err(MappingContractError::OwnershipInvariantViolation)
        );

        let mut duplicate = mapping.glyph_ownership.records.clone();
        duplicate.push(duplicate[0].clone());
        assert_eq!(
            validate_ownership_ledger(FRAGMENT, &glyphs, &duplicate),
            Err(MappingContractError::OwnershipInvariantViolation)
        );
    }

    #[test]
    fn synthetic_ownership_keeps_glyph_zero_evidence() {
        let text = "a";
        let p = partition(text);
        let glyphs = [MappingGlyphInput {
            glyph_index: 0,
            glyph_id: 0,
            local_cluster: 0,
        }];
        let mapping = map(text, 0..1, &glyphs, &p).unwrap();
        assert_eq!(mapping.glyph_ownership.records[0].glyph_id, 0);
        assert_eq!(mapping.glyph_ownership.records.len(), 1);
    }

    #[test]
    fn synthetic_association_one_envelope_to_multiple_graphemes() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.grapheme_associations.len(), 3);
        assert_eq!(mapping.clusters[0].id, ClusterId(0));
        let actual_graphemes: Vec<GraphemeId> = mapping
            .grapheme_associations
            .iter()
            .map(|association| association.grapheme_id)
            .collect();
        let expected_graphemes: Vec<GraphemeId> =
            p.graphemes.iter().map(|grapheme| grapheme.id).collect();
        assert_eq!(actual_graphemes, expected_graphemes);
        assert!(mapping
            .grapheme_associations
            .iter()
            .all(|association| association.cluster_id == ClusterId(0)));
    }

    #[test]
    fn synthetic_association_multiple_envelopes_to_one_grapheme() {
        let text = "e\u{0301}";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(1, 1)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters.len(), 2);
        assert_eq!(mapping.grapheme_associations.len(), 2);
        assert!(mapping
            .grapheme_associations
            .iter()
            .all(|association| association.grapheme_id == p.graphemes[0].id));
    }

    #[test]
    fn synthetic_association_boundary_contact_does_not_create_edge() {
        let text = "ab";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 0..1, &glyphs, &p).unwrap();
        assert_eq!(mapping.grapheme_associations.len(), 1);
        assert_eq!(
            mapping.grapheme_associations[0].grapheme_id,
            p.graphemes[0].id
        );
    }

    #[test]
    fn synthetic_association_no_anchor_and_unanchored_do_not_create_edges() {
        let text = "abc";
        let p = partition(text);
        let no_glyphs = [];
        let no_anchor = map(text, 0..3, &no_glyphs, &p).unwrap();
        assert!(no_anchor.grapheme_associations.is_empty());

        let glyphs = [glyph(0, 2)];
        let unanchored = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(unanchored.grapheme_associations.len(), 1);
        assert_eq!(
            unanchored.grapheme_associations[0].grapheme_id,
            p.graphemes[2].id
        );
    }

    #[test]
    fn synthetic_association_prefix_gap_is_partial() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 2)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
    }

    #[test]
    fn synthetic_association_fragment_cutting_a_grapheme_is_partial() {
        let text = "e\u{0301}";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 0..1, &glyphs, &p).unwrap();
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
        assert_eq!(mapping.grapheme_associations.len(), 1);
    }

    #[test]
    fn synthetic_association_rejected_evidence_is_partial_but_not_accounting_failure() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(1, 3)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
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
    }

    #[test]
    fn synthetic_rejected_glyph_does_not_create_association() {
        let text = "éx";
        let p = partition(text);
        let glyphs = [glyph(0, 2), glyph(1, 1)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();

        assert_eq!(p.graphemes.len(), 2);
        assert_eq!(mapping.clusters.len(), 1);
        assert_eq!(mapping.clusters[0].id, ClusterId(0));
        assert_eq!(mapping.clusters[0].anchor, 2);
        assert_eq!(mapping.clusters[0].glyphs.len(), 1);
        assert_eq!(mapping.clusters[0].glyphs[0].glyph_index, 0);

        assert_eq!(mapping.rejected_anchors.len(), 1);
        assert_eq!(mapping.rejected_anchors[0].id.glyph_index, 1);
        assert_eq!(
            mapping.rejected_anchors[0].reason,
            RejectedAnchorReason::NonUtf8Boundary
        );

        assert_eq!(mapping.glyph_ownership.records.len(), 2);
        assert!(matches!(
            mapping.glyph_ownership.records[0].result,
            GlyphOwnershipResult::ValidOwned {
                cluster_id: ClusterId(0)
            }
        ));
        assert!(matches!(
            mapping.glyph_ownership.records[1].result,
            GlyphOwnershipResult::Rejected {
                reason: RejectedAnchorReason::NonUtf8Boundary
            }
        ));
        assert_eq!(
            mapping.grapheme_associations.len(),
            1,
            "rejected glyph evidence must not add associations"
        );
        assert_eq!(
            mapping.grapheme_associations[0].grapheme_id,
            p.graphemes[1].id
        );
        assert_ne!(
            mapping.grapheme_associations[0].grapheme_id,
            p.graphemes[0].id
        );
        assert_eq!(mapping.source_partition.intervals.len(), 2);
        assert_eq!(mapping.source_partition.intervals[0].range, 0..2);
        assert!(matches!(
            mapping.source_partition.intervals[0].kind,
            SourceIntervalKind::Unanchored {
                reason: UnanchoredReason::PrefixBeforeFirstAnchor
            }
        ));
        assert_eq!(mapping.source_partition.intervals[1].range, 2..3);
        assert!(matches!(
            mapping.source_partition.intervals[1].kind,
            SourceIntervalKind::ClusterEnvelope {
                cluster_id: ClusterId(0)
            }
        ));
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
    }

    #[test]
    fn synthetic_rejected_glyph_is_not_a_cluster_member_or_owner() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0), glyph(1, 3)];
        let mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(mapping.clusters.len(), 1);
        assert_eq!(mapping.clusters[0].glyphs.len(), 1);
        assert_eq!(mapping.clusters[0].glyphs[0].glyph_index, 0);
        assert_eq!(mapping.rejected_anchors.len(), 1);
        assert_eq!(mapping.rejected_anchors[0].id.glyph_index, 1);
    }

    #[test]
    fn synthetic_association_unavailable_global_partition_is_unavailable() {
        let text = "abc";
        let glyphs = [glyph(0, 0)];
        let mapping = map_fragment(input_without_graphemes(text, 0..3, &glyphs)).unwrap();
        assert!(mapping.grapheme_associations.is_empty());
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[test]
    fn synthetic_accounting_and_availability_do_not_imply_association() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let mapping = map(text, 0..1, &glyphs, &p).unwrap();
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Partial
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

        let full_mapping = map(text, 0..3, &glyphs, &p).unwrap();
        assert_eq!(
            full_mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            full_mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );

        let prefix_text = "abc";
        let prefix_glyphs = [glyph(0, 2)];
        let prefix_mapping =
            map(prefix_text, 0..3, &prefix_glyphs, &partition(prefix_text)).unwrap();
        assert_eq!(
            prefix_mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            prefix_mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
        assert_eq!(
            prefix_mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
    }

    #[test]
    fn synthetic_multi_empty_text_and_empty_fragment() {
        let text = "";
        let p = partition(text);
        let items = [];
        let fragments = [mapping_fragment(text, 1, 0..0, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(mapping.fragments.len(), 1);
        assert_eq!(mapping.fragments[0].fragment_id, FragmentId(1));
        assert!(mapping.fragments[0].source_partition.intervals.is_empty());
        assert!(mapping.fragments[0].items.is_empty());
        assert!(mapping.clusters.is_empty());
        assert!(mapping.glyph_ownership.records.is_empty());
        assert!(mapping.grapheme_associations.is_empty());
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
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[test]
    fn synthetic_multi_empty_fragment_coexists_with_nonempty_text() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let items = [shaping_item(text, 0, 0..3, ShapingDirection::Ltr, &glyphs)];
        let empty_items = [];
        let fragments = [
            mapping_fragment(text, 1, 1..1, &empty_items),
            mapping_fragment(text, 2, 0..3, &items),
        ];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(mapping.fragments.len(), 2);
        assert_eq!(mapping.fragments[0].fragment_id, FragmentId(2));
        assert_eq!(mapping.fragments[1].fragment_id, FragmentId(1));
        assert_eq!(mapping.fragments[0].clusters.len(), 1);
        assert!(mapping.fragments[1].items.is_empty());
        assert!(mapping.fragments[1].source_partition.intervals.is_empty());
        assert!(mapping.fragments[1].glyph_ownership.records.is_empty());
        assert_eq!(
            mapping.fragments[0].source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.fragments[1].source_completeness,
            SourcePartitionCompleteness::Partial
        );
        assert_eq!(
            mapping.fragments[1].association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_single_fragment_preserves_a1_contract() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 2)];
        let items = [shaping_item(text, 0, 0..3, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 7, 0..3, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.fragment_id, FragmentId(7));
        assert_eq!(fragment.items.len(), 1);
        assert_eq!(
            fragment.items[0].id,
            ShapingItemId {
                fragment: FragmentId(7),
                item_index: 0,
            }
        );
        assert_eq!(fragment.items[0].range, 0..3);
        assert_eq!(fragment.items[0].direction, Some(ShapingDirection::Ltr));
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(fragment.clusters[0].id, ClusterId(0));
        assert_eq!(fragment.clusters[0].anchor, 2);
        assert_eq!(
            fragment.grapheme_associations,
            vec![GraphemeAssociation {
                cluster_id: ClusterId(0),
                grapheme_id: p.graphemes[2].id,
            }]
        );
        assert_eq!(
            fragment.source_partition.intervals,
            vec![unanchored_interval(0..2), cluster_interval(2..3, 0)]
        );

        assert_eq!(mapping.clusters.len(), 1);
        assert_eq!(mapping.clusters[0].id, global_cluster(7, 0));
        assert_eq!(mapping.clusters[0].range, 2..3);
        assert_eq!(
            mapping.grapheme_associations,
            vec![MultiGraphemeAssociation {
                cluster_id: global_cluster(7, 0),
                grapheme_id: p.graphemes[2].id,
            }]
        );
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
    }

    #[test]
    fn synthetic_multi_fragments_share_one_global_grapheme() {
        let text = "e\u{0301}x";
        let p = partition(text);
        assert_eq!(p.graphemes.len(), 2);
        assert_eq!(p.graphemes[0].range, 0..3);
        assert_eq!(p.graphemes[1].range, 3..4);

        let first_glyphs = [glyph(0, 0)];
        let first_items = [shaping_item(
            text,
            0,
            0..1,
            ShapingDirection::Ltr,
            &first_glyphs,
        )];
        let second_glyphs = [glyph(0, 0)];
        let second_items = [shaping_item(
            text,
            0,
            1..4,
            ShapingDirection::Ltr,
            &second_glyphs,
        )];
        let fragments = [
            mapping_fragment(text, 10, 0..1, &first_items),
            mapping_fragment(text, 11, 1..4, &second_items),
        ];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(mapping.fragments[0].clusters[0].id, ClusterId(0));
        assert_eq!(mapping.fragments[1].clusters[0].id, ClusterId(0));
        assert_eq!(mapping.clusters.len(), 2);
        assert_eq!(mapping.clusters[0].id, global_cluster(10, 0));
        assert_eq!(mapping.clusters[1].id, global_cluster(11, 0));
        assert_ne!(mapping.clusters[0].id, mapping.clusters[1].id);

        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(10, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(11, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(11, 0),
                    grapheme_id: p.graphemes[1].id,
                },
            ]
        );
        assert_eq!(
            mapping
                .glyph_ownership
                .records
                .iter()
                .map(GlyphOwnershipRecord::global_cluster_id)
                .collect::<Vec<_>>(),
            vec![Some(global_cluster(10, 0)), Some(global_cluster(11, 0)),]
        );
        assert_eq!(
            mapping.fragments[0].association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
        assert_eq!(
            mapping.fragments[1].association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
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
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_fragment_split_mid_utf8_is_rejected() {
        let text = "é";
        let p = partition(text);
        let items = [];
        let fragments = [MappingFragmentInput {
            fragment_id: FragmentId(1),
            fragment_text: "",
            range: 0..1,
            items: &items,
        }];
        assert_eq!(
            map_multi(text, &p, &fragments),
            Err(MappingContractError::InvalidFragmentRange)
        );
    }

    #[test]
    fn synthetic_multi_rejects_duplicate_ids_and_overlapping_ranges() {
        let text = "abc";
        let p = partition(text);
        let items = [];
        let duplicate = [
            mapping_fragment(text, 1, 0..1, &items),
            mapping_fragment(text, 1, 1..2, &items),
        ];
        assert_eq!(
            map_multi(text, &p, &duplicate),
            Err(MappingContractError::DuplicateFragmentId)
        );

        let overlapping = [
            mapping_fragment(text, 2, 0..2, &items),
            mapping_fragment(text, 3, 1..3, &items),
        ];
        assert_eq!(
            map_multi(text, &p, &overlapping),
            Err(MappingContractError::OverlappingFragmentRanges)
        );
    }

    #[test]
    fn synthetic_multi_shaping_items_are_validated_as_an_exact_partition() {
        let text = "abcd";
        let p = partition(text);

        let partial_glyphs = [];
        let partial_items = [shaping_item(
            text,
            0,
            0..1,
            ShapingDirection::Ltr,
            &partial_glyphs,
        )];
        let partial = [mapping_fragment(text, 1, 0..2, &partial_items)];
        assert_eq!(
            map_multi(text, &p, &partial),
            Err(MappingContractError::MissingShapingItemCoverage)
        );

        let overlapping_items = [
            shaping_item(text, 0, 0..2, ShapingDirection::Ltr, &partial_glyphs),
            shaping_item(text, 1, 1..2, ShapingDirection::Ltr, &partial_glyphs),
        ];
        let overlapping = [mapping_fragment(text, 2, 0..2, &overlapping_items)];
        assert_eq!(
            map_multi(text, &p, &overlapping),
            Err(MappingContractError::NonContiguousShapingItems)
        );

        let outside_items = [shaping_item(
            text,
            0,
            0..3,
            ShapingDirection::Ltr,
            &partial_glyphs,
        )];
        let outside = [mapping_fragment(text, 3, 0..2, &outside_items)];
        assert_eq!(
            map_multi(text, &p, &outside),
            Err(MappingContractError::ShapingItemOutsideFragment)
        );

        let duplicate_items = [
            shaping_item(text, 1, 0..1, ShapingDirection::Ltr, &partial_glyphs),
            shaping_item(text, 1, 1..2, ShapingDirection::Ltr, &partial_glyphs),
        ];
        let duplicate = [mapping_fragment(text, 4, 0..2, &duplicate_items)];
        assert_eq!(
            map_multi(text, &p, &duplicate),
            Err(MappingContractError::DuplicateShapingItemId)
        );

        let empty_items = [shaping_item(
            text,
            0,
            0..0,
            ShapingDirection::Ltr,
            &partial_glyphs,
        )];
        let empty_item = [mapping_fragment(text, 5, 0..1, &empty_items)];
        assert_eq!(
            map_multi(text, &p, &empty_item),
            Err(MappingContractError::EmptyShapingItem)
        );

        let empty_fragment_items = [shaping_item(
            text,
            0,
            0..1,
            ShapingDirection::Ltr,
            &partial_glyphs,
        )];
        let empty_fragment = [mapping_fragment(text, 6, 0..0, &empty_fragment_items)];
        assert_eq!(
            map_multi(text, &p, &empty_fragment),
            Err(MappingContractError::EmptyFragmentWithShapingItems)
        );

        let mismatch_items = [MappingShapingItemInput {
            item_index: 0,
            text: "x",
            range: 0..1,
            direction: ShapingDirection::Ltr,
            glyphs: &partial_glyphs,
        }];
        let mismatch = [mapping_fragment(text, 7, 0..1, &mismatch_items)];
        assert_eq!(
            map_multi(text, &p, &mismatch),
            Err(MappingContractError::ShapingItemTextMismatch)
        );

        let non_utf8_text = "é";
        let non_utf8_partition = partition(non_utf8_text);
        let non_utf8_items = [MappingShapingItemInput {
            item_index: 0,
            text: "",
            range: 0..1,
            direction: ShapingDirection::Ltr,
            glyphs: &partial_glyphs,
        }];
        let non_utf8 = [mapping_fragment(non_utf8_text, 8, 0..2, &non_utf8_items)];
        assert_eq!(
            map_multi(non_utf8_text, &non_utf8_partition, &non_utf8),
            Err(MappingContractError::InvalidShapingItemRange)
        );
    }

    #[test]
    fn synthetic_multi_items_get_canonical_source_order_and_identity() {
        let text = "abcd";
        let p = partition(text);
        let second_glyphs = [glyph(1, 2)];
        let first_glyphs = [glyph(0, 0)];
        let items = [
            shaping_item(text, 5, 2..4, ShapingDirection::Ltr, &second_glyphs),
            shaping_item(text, 2, 0..2, ShapingDirection::Ltr, &first_glyphs),
        ];
        let fragments = [mapping_fragment(text, 20, 0..4, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(
            fragment
                .items
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            vec![
                ShapingItemId {
                    fragment: FragmentId(20),
                    item_index: 2,
                },
                ShapingItemId {
                    fragment: FragmentId(20),
                    item_index: 5,
                },
            ]
        );
        assert_eq!(
            fragment
                .clusters
                .iter()
                .map(|cluster| (cluster.id, cluster.item, cluster.anchor))
                .collect::<Vec<_>>(),
            vec![
                (
                    ClusterId(0),
                    ShapingItemId {
                        fragment: FragmentId(20),
                        item_index: 2,
                    },
                    0,
                ),
                (
                    ClusterId(1),
                    ShapingItemId {
                        fragment: FragmentId(20),
                        item_index: 5,
                    },
                    2,
                ),
            ]
        );
        assert_eq!(
            fragment.source_partition.intervals,
            vec![cluster_interval(0..2, 0), cluster_interval(2..4, 1)]
        );
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_glyph_anchor_must_belong_to_its_shaping_item() {
        let text = "abc";
        let p = partition(text);
        let first_glyphs = [glyph(0, 1)];
        let second_glyphs = [glyph(1, 1)];
        let items = [
            shaping_item(text, 0, 0..1, ShapingDirection::Ltr, &first_glyphs),
            shaping_item(text, 1, 1..3, ShapingDirection::Ltr, &second_glyphs),
        ];
        let fragments = [mapping_fragment(text, 3, 0..3, &items)];
        assert_eq!(
            map_multi(text, &p, &fragments),
            Err(MappingContractError::GlyphAnchorOutsideShapingItem)
        );
    }

    #[test]
    fn synthetic_multi_cross_item_continuation_anchor_is_structural_error() {
        let text = "aé";
        let p = partition(text);
        let first_glyphs = [glyph(0, 2)];
        let second_glyphs = [glyph(1, 0)];
        let items = [
            shaping_item(text, 0, 0..1, ShapingDirection::Ltr, &first_glyphs),
            shaping_item(text, 1, 1..3, ShapingDirection::Ltr, &second_glyphs),
        ];
        let fragments = [mapping_fragment(text, 3, 0..3, &items)];
        assert_eq!(
            map_multi(text, &p, &fragments),
            Err(MappingContractError::GlyphAnchorOutsideShapingItem),
            "跨 item 的 anchor 必须优先报告结构错误，不能降级为可恢复的 UTF-8 拒绝"
        );
    }

    #[test]
    fn synthetic_multi_duplicate_and_missing_glyph_identities_fail_closed() {
        let text = "ab";
        let p = partition(text);
        let first_glyphs = [glyph(0, 0)];
        let duplicate_glyphs = [glyph(0, 1)];
        let duplicate_items = [
            shaping_item(text, 0, 0..1, ShapingDirection::Ltr, &first_glyphs),
            shaping_item(text, 1, 1..2, ShapingDirection::Ltr, &duplicate_glyphs),
        ];
        let duplicate = [mapping_fragment(text, 1, 0..2, &duplicate_items)];
        assert_eq!(
            map_multi(text, &p, &duplicate),
            Err(MappingContractError::DuplicateGlyphEvidenceId)
        );

        let missing_glyphs = [glyph(0, 0), glyph(2, 1)];
        let missing_items = [shaping_item(
            text,
            0,
            0..2,
            ShapingDirection::Ltr,
            &missing_glyphs,
        )];
        let missing = [mapping_fragment(text, 2, 0..2, &missing_items)];
        assert_eq!(
            map_multi(text, &p, &missing),
            Err(MappingContractError::GlyphIndexOutOfRange)
        );
    }

    #[test]
    fn synthetic_multi_no_anchor_item_coexists_with_valid_item() {
        let text = "ab";
        let p = partition(text);
        let no_glyphs = [];
        let valid_glyphs = [glyph(0, 1)];
        let items = [
            shaping_item(text, 0, 0..1, ShapingDirection::Ltr, &no_glyphs),
            shaping_item(text, 1, 1..2, ShapingDirection::Ltr, &valid_glyphs),
        ];
        let fragments = [mapping_fragment(text, 4, 0..2, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.source_partition.intervals.len(), 2);
        assert_eq!(
            fragment.source_partition.intervals[0],
            no_anchor_interval(0..1, NoAnchorOutputReason::NoGlyphOutput, vec![])
        );
        assert_eq!(
            fragment.source_partition.intervals[1],
            cluster_interval(1..2, 0)
        );
        assert_eq!(fragment.items[0].cluster_ids, vec![]);
        assert!(fragment.items[0].rejected_glyphs.is_empty());
        assert_eq!(fragment.items[1].cluster_ids, vec![ClusterId(0)]);
        assert_eq!(fragment.grapheme_associations.len(), 1);
        assert_eq!(
            fragment.grapheme_associations[0].grapheme_id,
            p.graphemes[1].id
        );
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
    }

    #[test]
    fn synthetic_multi_rtl_preserves_visual_glyphs_and_logical_clusters() {
        let text = "אב";
        let p = partition(text);
        assert_eq!(p.graphemes.len(), 2);
        assert_eq!(p.graphemes[0].range, 0..2);
        assert_eq!(p.graphemes[1].range, 2..4);

        // Visual glyph order is compared against descending logical anchors:
        // cluster construction must not assume anchors are monotonic in input order.
        let glyphs = [glyph(0, 2), glyph(1, 0)];
        let items = [shaping_item(text, 0, 0..4, ShapingDirection::Rtl, &glyphs)];
        let fragments = [mapping_fragment(text, 30, 0..4, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.items[0].direction, Some(ShapingDirection::Rtl));
        assert_eq!(fragment.clusters.len(), 2);
        assert_eq!(
            fragment
                .clusters
                .iter()
                .map(|cluster| (cluster.id, cluster.anchor, cluster.glyphs.clone()))
                .collect::<Vec<_>>(),
            vec![
                (
                    ClusterId(0),
                    0,
                    vec![GlyphEvidenceId {
                        fragment: FragmentId(30),
                        glyph_index: 1,
                    }],
                ),
                (
                    ClusterId(1),
                    2,
                    vec![GlyphEvidenceId {
                        fragment: FragmentId(30),
                        glyph_index: 0,
                    }],
                ),
            ]
        );
        assert!(fragment
            .clusters
            .iter()
            .all(|cluster| cluster.direction == Some(ShapingDirection::Rtl)));
        assert_eq!(
            fragment.source_partition.intervals,
            vec![cluster_interval(0..2, 0), cluster_interval(2..4, 1)]
        );
        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(30, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(30, 1),
                    grapheme_id: p.graphemes[1].id,
                },
            ]
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_cluster_associates_exact_many_graphemes_and_glyphs() {
        let text = "fi";
        let p = partition(text);
        assert_eq!(p.graphemes.len(), 2);
        let glyphs = [glyph(0, 0), glyph(1, 0)];
        let items = [shaping_item(text, 0, 0..2, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 40, 0..2, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(fragment.clusters[0].anchor, 0);
        assert_eq!(
            fragment.clusters[0].glyphs,
            vec![
                GlyphEvidenceId {
                    fragment: FragmentId(40),
                    glyph_index: 0,
                },
                GlyphEvidenceId {
                    fragment: FragmentId(40),
                    glyph_index: 1,
                },
            ]
        );
        assert_eq!(
            fragment.source_partition.intervals,
            vec![cluster_interval(0..2, 0)]
        );
        assert_eq!(
            fragment.grapheme_associations,
            vec![
                GraphemeAssociation {
                    cluster_id: ClusterId(0),
                    grapheme_id: p.graphemes[0].id,
                },
                GraphemeAssociation {
                    cluster_id: ClusterId(0),
                    grapheme_id: p.graphemes[1].id,
                },
            ]
        );
        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(40, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(40, 0),
                    grapheme_id: p.graphemes[1].id,
                },
            ]
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_ligature_maps_many_graphemes_to_one_glyph() {
        let text = "fi";
        let p = partition(text);
        assert_eq!(p.graphemes.len(), 2);
        let glyphs = [MappingGlyphInput {
            glyph_index: 0,
            glyph_id: 0x1234,
            local_cluster: 0,
        }];
        let items = [shaping_item(text, 0, 0..2, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 41, 0..2, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(
            fragment.clusters[0].glyphs,
            vec![GlyphEvidenceId {
                fragment: FragmentId(41),
                glyph_index: 0,
            }]
        );
        assert_eq!(
            fragment.source_partition.intervals,
            vec![cluster_interval(0..2, 0)]
        );
        assert_eq!(
            fragment.grapheme_associations,
            vec![
                GraphemeAssociation {
                    cluster_id: ClusterId(0),
                    grapheme_id: p.graphemes[0].id,
                },
                GraphemeAssociation {
                    cluster_id: ClusterId(0),
                    grapheme_id: p.graphemes[1].id,
                },
            ]
        );
        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(41, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(41, 0),
                    grapheme_id: p.graphemes[1].id,
                },
            ]
        );
        assert_eq!(mapping.glyph_ownership.records.len(), 1);
        assert_eq!(mapping.glyph_ownership.records[0].glyph_id, 0x1234);
        assert_eq!(
            mapping.glyph_ownership.records[0].global_cluster_id(),
            Some(global_cluster(41, 0))
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_large_ascii_text_keeps_exact_cluster_order() {
        const COUNT: usize = 512;
        let text = "a".repeat(COUNT);
        let p = partition(&text);
        assert_eq!(p.graphemes.len(), COUNT);
        let glyphs = (0..COUNT)
            .map(|index| glyph(index as u32, index))
            .collect::<Vec<_>>();
        let items = [shaping_item(
            &text,
            0,
            0..COUNT,
            ShapingDirection::Ltr,
            &glyphs,
        )];
        let fragments = [mapping_fragment(&text, 99, 0..COUNT, &items)];
        let mapping = map_multi(&text, &p, &fragments).unwrap();

        assert_eq!(mapping.clusters.len(), COUNT);
        assert_eq!(mapping.glyph_ownership.records.len(), COUNT);
        assert_eq!(mapping.grapheme_associations.len(), COUNT);
        assert!(mapping
            .grapheme_associations
            .iter()
            .enumerate()
            .all(|(index, association)| {
                association.cluster_id == global_cluster(99, index as u32)
                    && association.grapheme_id == p.graphemes[index].id
            }));
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_one_grapheme_can_have_multiple_clusters() {
        let text = "e\u{0301}";
        let p = partition(text);
        assert_eq!(p.graphemes.len(), 1);
        assert_eq!(p.graphemes[0].range, 0..3);
        let glyphs = [glyph(0, 0), glyph(1, 1)];
        let items = [shaping_item(text, 0, 0..3, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 45, 0..3, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.clusters.len(), 2);
        assert_eq!(
            fragment.source_partition.intervals,
            vec![cluster_interval(0..1, 0), cluster_interval(1..3, 1)]
        );
        assert_eq!(
            fragment.grapheme_associations,
            vec![
                GraphemeAssociation {
                    cluster_id: ClusterId(0),
                    grapheme_id: p.graphemes[0].id,
                },
                GraphemeAssociation {
                    cluster_id: ClusterId(1),
                    grapheme_id: p.graphemes[0].id,
                },
            ]
        );
        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(45, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(45, 1),
                    grapheme_id: p.graphemes[0].id,
                },
            ]
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_glyph_zero_is_owned_evidence_not_coverage() {
        let text = "a";
        let p = partition(text);
        let glyphs = [MappingGlyphInput {
            glyph_index: 0,
            glyph_id: 0,
            local_cluster: 0,
        }];
        let items = [shaping_item(text, 0, 0..1, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 46, 0..1, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(mapping.glyph_ownership.records.len(), 1);
        assert_eq!(mapping.glyph_ownership.records[0].glyph_id, 0);
        assert!(matches!(
            mapping.glyph_ownership.records[0].result,
            GlyphOwnershipResult::ValidOwned {
                cluster_id: ClusterId(0)
            }
        ));
        assert_eq!(
            mapping.grapheme_associations,
            vec![MultiGraphemeAssociation {
                cluster_id: global_cluster(46, 0),
                grapheme_id: p.graphemes[0].id,
            }]
        );
        assert_eq!(
            mapping.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
    }

    #[test]
    fn synthetic_multi_combining_marks_and_zwnj_keep_global_grapheme_ranges() {
        let text = "e\u{0301}a\u{200C}b";
        let p = partition(text);
        assert_eq!(
            p.graphemes
                .iter()
                .map(|grapheme| grapheme.range.clone())
                .collect::<Vec<_>>(),
            vec![0..3, 3..7, 7..8]
        );
        let glyphs = [glyph(0, 0), glyph(1, 3)];
        let items = [shaping_item(text, 0, 0..8, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 50, 0..8, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(
            mapping.fragments[0].source_partition.intervals,
            vec![cluster_interval(0..3, 0), cluster_interval(3..8, 1)]
        );
        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(50, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(50, 1),
                    grapheme_id: p.graphemes[1].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(50, 1),
                    grapheme_id: p.graphemes[2].id,
                },
            ]
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_fragment_cutting_grapheme_is_partial_without_other_half() {
        let text = "e\u{0301}x";
        let p = partition(text);
        let glyphs = [glyph(0, 0)];
        let items = [shaping_item(text, 0, 0..1, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 60, 0..1, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Partial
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
    }

    #[test]
    fn synthetic_multi_rejected_glyph_does_not_create_association() {
        let text = "éx";
        let p = partition(text);
        assert_eq!(p.graphemes[0].range, 0..2);
        assert_eq!(p.graphemes[1].range, 2..3);
        let glyphs = [glyph(0, 2), glyph(1, 1)];
        let items = [shaping_item(text, 0, 0..3, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 70, 0..3, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        let fragment = &mapping.fragments[0];
        assert_eq!(fragment.clusters.len(), 1);
        assert_eq!(fragment.clusters[0].anchor, 2);
        assert_eq!(fragment.clusters[0].glyphs.len(), 1);
        assert_eq!(fragment.clusters[0].glyphs[0].glyph_index, 0);
        assert_eq!(fragment.rejected_anchors.len(), 1);
        assert_eq!(fragment.rejected_anchors[0].id.glyph_index, 1);
        assert_eq!(
            fragment.rejected_anchors[0].reason,
            RejectedAnchorReason::NonUtf8Boundary
        );
        assert_eq!(
            fragment.grapheme_associations,
            vec![GraphemeAssociation {
                cluster_id: ClusterId(0),
                grapheme_id: p.graphemes[1].id,
            }]
        );
        assert_eq!(
            mapping.glyph_ownership.rejected_ids(),
            vec![GlyphEvidenceId {
                fragment: FragmentId(70),
                glyph_index: 1,
            }]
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
    }

    #[test]
    fn synthetic_multi_all_anchors_invalid_keeps_rejected_ledger_without_associations() {
        let text = "abc";
        let p = partition(text);
        let glyphs = [glyph(0, 3), glyph(1, 4)];
        let items = [shaping_item(text, 0, 0..3, ShapingDirection::Ltr, &glyphs)];
        let fragments = [mapping_fragment(text, 80, 0..3, &items)];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(mapping.fragments[0].clusters.len(), 0);
        assert_eq!(
            mapping.fragments[0].source_partition.intervals,
            vec![no_anchor_interval(
                0..3,
                NoAnchorOutputReason::AllAnchorsInvalid,
                vec![
                    GlyphEvidenceId {
                        fragment: FragmentId(80),
                        glyph_index: 0,
                    },
                    GlyphEvidenceId {
                        fragment: FragmentId(80),
                        glyph_index: 1,
                    },
                ],
            )]
        );
        assert_eq!(
            mapping.glyph_ownership.rejected_ids(),
            vec![
                GlyphEvidenceId {
                    fragment: FragmentId(80),
                    glyph_index: 0,
                },
                GlyphEvidenceId {
                    fragment: FragmentId(80),
                    glyph_index: 1,
                },
            ]
        );
        assert_eq!(mapping.rejected_anchors.len(), 2);
        assert!(mapping
            .glyph_ownership
            .records
            .iter()
            .all(|record| { matches!(record.result, GlyphOwnershipResult::Rejected { .. }) }));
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
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }

    #[test]
    fn synthetic_multi_fragment_order_is_deterministic_and_source_canonical() {
        let text = "abcd";
        let p = partition(text);
        let late_glyphs = [glyph(0, 0)];
        let late_items = [shaping_item(
            text,
            0,
            2..4,
            ShapingDirection::Ltr,
            &late_glyphs,
        )];
        let early_glyphs = [glyph(0, 0)];
        let early_items = [shaping_item(
            text,
            0,
            0..2,
            ShapingDirection::Ltr,
            &early_glyphs,
        )];
        let fragments = [
            mapping_fragment(text, 9, 2..4, &late_items),
            mapping_fragment(text, 3, 0..2, &early_items),
        ];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(
            mapping
                .fragments
                .iter()
                .map(|fragment| fragment.fragment_id)
                .collect::<Vec<_>>(),
            vec![FragmentId(3), FragmentId(9)]
        );
        assert_eq!(
            mapping
                .clusters
                .iter()
                .map(|cluster| cluster.id)
                .collect::<Vec<_>>(),
            vec![global_cluster(3, 0), global_cluster(9, 0)]
        );
        assert_eq!(
            mapping.grapheme_associations,
            vec![
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(3, 0),
                    grapheme_id: p.graphemes[0].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(3, 0),
                    grapheme_id: p.graphemes[1].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(9, 0),
                    grapheme_id: p.graphemes[2].id,
                },
                MultiGraphemeAssociation {
                    cluster_id: global_cluster(9, 0),
                    grapheme_id: p.graphemes[3].id,
                },
            ]
        );
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Complete
        );
    }

    #[test]
    fn synthetic_multi_rejected_and_association_order_follow_source_not_fragment_id() {
        let text = "abcd";
        let p = partition(text);

        let late_glyphs = [glyph(0, 0), glyph(1, 2)];
        let late_items = [shaping_item(
            text,
            0,
            2..4,
            ShapingDirection::Ltr,
            &late_glyphs,
        )];
        let early_glyphs = [glyph(0, 0), glyph(1, 2)];
        let early_items = [shaping_item(
            text,
            0,
            0..2,
            ShapingDirection::Ltr,
            &early_glyphs,
        )];
        let fragments = [
            mapping_fragment(text, 3, 2..4, &late_items),
            mapping_fragment(text, 9, 0..2, &early_items),
        ];
        let mapping = map_multi(text, &p, &fragments).unwrap();

        assert_eq!(
            mapping
                .fragments
                .iter()
                .map(|fragment| {
                    let intervals = &fragment.source_partition.intervals;
                    (
                        fragment.fragment_id,
                        intervals.first().unwrap().range.start,
                        intervals.last().unwrap().range.end,
                    )
                })
                .collect::<Vec<_>>(),
            vec![(FragmentId(9), 0, 2), (FragmentId(3), 2, 4)]
        );
        assert_eq!(
            mapping
                .rejected_anchors
                .iter()
                .map(|anchor| (anchor.item.fragment, anchor.id.glyph_index))
                .collect::<Vec<_>>(),
            vec![(FragmentId(9), 1), (FragmentId(3), 1)]
        );
        assert_eq!(
            mapping
                .grapheme_associations
                .iter()
                .map(|association| (association.cluster_id.fragment, association.grapheme_id))
                .collect::<Vec<_>>(),
            vec![
                (FragmentId(9), p.graphemes[0].id),
                (FragmentId(9), p.graphemes[1].id),
                (FragmentId(3), p.graphemes[2].id),
                (FragmentId(3), p.graphemes[3].id),
            ]
        );
        assert_eq!(
            mapping.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            mapping.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );
    }

    #[test]
    fn synthetic_multi_source_ownership_and_association_statuses_stay_independent() {
        let text = "abc";
        let p = partition(text);
        let no_glyphs = [];
        let no_glyph_items = [shaping_item(
            text,
            0,
            0..3,
            ShapingDirection::Ltr,
            &no_glyphs,
        )];
        let no_glyph_fragments = [mapping_fragment(text, 1, 0..3, &no_glyph_items)];
        let no_glyph = map_multi(text, &p, &no_glyph_fragments).unwrap();
        assert_eq!(
            no_glyph.source_completeness,
            SourcePartitionCompleteness::Complete
        );
        assert_eq!(
            no_glyph.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            no_glyph.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            no_glyph.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );

        let subset_glyphs = [glyph(0, 0)];
        let subset_items = [shaping_item(
            text,
            0,
            0..2,
            ShapingDirection::Ltr,
            &subset_glyphs,
        )];
        let subset_fragments = [mapping_fragment(text, 2, 0..2, &subset_items)];
        let subset = map_multi(text, &p, &subset_fragments).unwrap();
        assert_eq!(
            subset.source_completeness,
            SourcePartitionCompleteness::Partial
        );
        assert_eq!(
            subset.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            subset.valid_ownership_availability,
            ValidOwnershipAvailability::Available
        );
        assert_eq!(
            subset.association_completeness,
            GraphemeAssociationCompleteness::Partial
        );

        let empty_fragments: [MappingFragmentInput<'_>; 0] = [];
        let empty = map_multi(text, &p, &empty_fragments).unwrap();
        assert_eq!(
            empty.source_completeness,
            SourcePartitionCompleteness::Partial
        );
        assert_eq!(
            empty.ownership_accounting_completeness,
            OwnershipAccountingCompleteness::Complete
        );
        assert_eq!(
            empty.valid_ownership_availability,
            ValidOwnershipAvailability::Unavailable
        );
        assert_eq!(
            empty.association_completeness,
            GraphemeAssociationCompleteness::Unavailable
        );
    }
}
