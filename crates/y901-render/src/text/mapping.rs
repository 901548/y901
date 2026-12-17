use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct FragmentId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ClusterId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct GraphemeId(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct GlyphEvidenceId {
    fragment: FragmentId,
    glyph_index: u32,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RejectedAnchorReason {
    OutOfRange,
    NonUtf8Boundary,
    OffsetOverflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RejectedAnchor {
    id: GlyphEvidenceId,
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
    glyph_id: u16,
    local_cluster: usize,
    result: GlyphOwnershipResult,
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
    anchor: usize,
    glyphs: Vec<GlyphEvidenceId>,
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
enum SourcePartitionCompleteness {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnershipAccountingCompleteness {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValidOwnershipAvailability {
    Available,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GraphemeAssociationCompleteness {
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
    source_partition: SourcePartition,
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

fn ordered_glyph_inputs(
    glyphs: &[MappingGlyphInput],
) -> Result<Vec<MappingGlyphInput>, MappingContractError> {
    if glyphs.len() > u32::MAX as usize {
        return Err(MappingContractError::GlyphIndexOutOfRange);
    }

    let mut slots = vec![None; glyphs.len()];
    for glyph in glyphs {
        let index = glyph.glyph_index as usize;
        if index >= slots.len() {
            return Err(MappingContractError::GlyphIndexOutOfRange);
        }
        if slots[index].is_some() {
            return Err(MappingContractError::DuplicateGlyphEvidenceId);
        }
        slots[index] = Some(*glyph);
    }

    let mut ordered = Vec::with_capacity(glyphs.len());
    for slot in slots {
        ordered.push(slot.ok_or(MappingContractError::MissingGlyphIndex)?);
    }
    Ok(ordered)
}

fn validate_anchor(
    input: &MappingGlyphInput,
    fragment_id: FragmentId,
    fragment_text: &str,
    fragment: &Range<usize>,
    full_text: &str,
) -> Result<usize, RejectedAnchor> {
    let id = GlyphEvidenceId {
        fragment: fragment_id,
        glyph_index: input.glyph_index,
    };
    let local_cluster = input.local_cluster;

    let Some(global_cluster) = fragment.start.checked_add(local_cluster) else {
        return Err(RejectedAnchor {
            id,
            local_cluster,
            global_cluster: None,
            reason: RejectedAnchorReason::OffsetOverflow,
        });
    };

    if local_cluster >= fragment_text.len()
        || global_cluster < fragment.start
        || global_cluster >= fragment.end
    {
        return Err(RejectedAnchor {
            id,
            local_cluster,
            global_cluster: Some(global_cluster),
            reason: RejectedAnchorReason::OutOfRange,
        });
    }

    if !fragment_text.is_char_boundary(local_cluster) || !full_text.is_char_boundary(global_cluster)
    {
        return Err(RejectedAnchor {
            id,
            local_cluster,
            global_cluster: Some(global_cluster),
            reason: RejectedAnchorReason::NonUtf8Boundary,
        });
    }

    Ok(global_cluster)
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
                || rejected_glyphs
                    .iter()
                    .any(|id| rejected_glyphs.iter().filter(|other| *other == id).count() != 1)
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
    for interval in &partition.intervals {
        let SourceIntervalKind::ClusterEnvelope { cluster_id } = &interval.kind else {
            continue;
        };
        for grapheme in &global.graphemes {
            if interval.range.start < grapheme.range.end
                && grapheme.range.start < interval.range.end
            {
                associations.push(GraphemeAssociation {
                    cluster_id: *cluster_id,
                    grapheme_id: grapheme.id,
                });
            }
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
        if global.graphemes.iter().any(|grapheme| {
            grapheme.range.start < fragment.end
                && fragment.start < grapheme.range.end
                && (grapheme.range.start < fragment.start || grapheme.range.end > fragment.end)
        }) {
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

fn map_fragment(input: FragmentInput<'_>) -> Result<FragmentMapping, MappingContractError> {
    if input.range.start > input.range.end {
        return Err(MappingContractError::InvalidFragmentRange);
    }
    let fragment_text = input
        .full_text
        .get(input.range.clone())
        .ok_or(MappingContractError::InvalidFragmentRange)?;
    if fragment_text != input.fragment_text {
        return Err(MappingContractError::FragmentTextMismatch);
    }
    if input.range.is_empty() && !input.glyphs.is_empty() {
        return Err(MappingContractError::EmptyFragmentWithGlyphs);
    }
    if let GraphemeSupport::Available(partition) = input.global_graphemes {
        if partition.text.as_ref() != input.full_text {
            return Err(MappingContractError::InvalidGlobalGraphemePartition);
        }
    }

    let ordered_glyphs = ordered_glyph_inputs(input.glyphs)?;
    let mut accepted_by_anchor: BTreeMap<usize, Vec<GlyphEvidenceId>> = BTreeMap::new();
    let mut decisions = Vec::with_capacity(ordered_glyphs.len());
    let mut rejected_anchors = Vec::new();

    for glyph in &ordered_glyphs {
        let id = GlyphEvidenceId {
            fragment: input.fragment_id,
            glyph_index: glyph.glyph_index,
        };
        match validate_anchor(
            glyph,
            input.fragment_id,
            fragment_text,
            &input.range,
            input.full_text,
        ) {
            Ok(global_cluster) => {
                accepted_by_anchor
                    .entry(global_cluster)
                    .or_default()
                    .push(id);
                decisions.push(Ok(global_cluster));
            }
            Err(rejected) => {
                decisions.push(Err(rejected.clone()));
                rejected_anchors.push(rejected);
            }
        }
    }

    let mut clusters = Vec::with_capacity(accepted_by_anchor.len());
    let mut cluster_ids = BTreeMap::new();
    for (index, (anchor, glyphs)) in accepted_by_anchor.iter().enumerate() {
        let id =
            ClusterId(u32::try_from(index).map_err(|_| MappingContractError::ClusterIdOverflow)?);
        cluster_ids.insert(*anchor, id);
        let mut glyphs = glyphs.clone();
        glyphs.sort_by_key(|glyph| glyph.glyph_index);
        clusters.push(ShapingClusterRecord {
            id,
            anchor: *anchor,
            glyphs,
        });
    }

    let mut records = Vec::with_capacity(ordered_glyphs.len());
    for (index, glyph) in ordered_glyphs.iter().enumerate() {
        let id = GlyphEvidenceId {
            fragment: input.fragment_id,
            glyph_index: glyph.glyph_index,
        };
        let result = match &decisions[index] {
            Ok(anchor) => GlyphOwnershipResult::ValidOwned {
                cluster_id: *cluster_ids
                    .get(anchor)
                    .ok_or(MappingContractError::OwnershipInvariantViolation)?,
            },
            Err(rejected) => GlyphOwnershipResult::Rejected {
                reason: rejected.reason,
            },
        };
        records.push(GlyphOwnershipRecord {
            id,
            glyph_id: glyph.glyph_id,
            local_cluster: glyph.local_cluster,
            result,
        });
    }

    let ownership = GlyphOwnership { records };
    validate_ownership_ledger(input.fragment_id, &ordered_glyphs, &ownership.records)?;
    rejected_anchors.sort_by_key(|anchor| anchor.id.glyph_index);

    let intervals = build_source_intervals(
        &input.range,
        input.glyphs.is_empty(),
        &clusters,
        &rejected_anchors,
    );
    let source_partition = SourcePartition { intervals };
    validate_source_partition(&input.range, &source_partition.intervals)?;
    validate_no_anchor_references(&source_partition, &ownership)?;

    let (grapheme_associations, association_completeness) = match input.global_graphemes {
        GraphemeSupport::Available(partition) => {
            let associations = build_grapheme_associations(&source_partition, partition);
            let status = association_completeness(
                input.global_graphemes,
                &input.range,
                &clusters,
                &source_partition,
                &ownership,
                &associations,
            );
            (associations, status)
        }
        GraphemeSupport::Unavailable(_) => {
            let status = GraphemeAssociationCompleteness::Unavailable;
            (Vec::new(), status)
        }
    };

    let valid_ownership_availability = if ownership.has_valid_owner() {
        ValidOwnershipAvailability::Available
    } else {
        ValidOwnershipAvailability::Unavailable
    };

    Ok(FragmentMapping {
        source_partition,
        clusters,
        glyph_ownership: ownership,
        rejected_anchors,
        grapheme_associations,
        source_completeness: SourcePartitionCompleteness::Complete,
        ownership_accounting_completeness: OwnershipAccountingCompleteness::Complete,
        valid_ownership_availability,
        association_completeness,
    })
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
}
