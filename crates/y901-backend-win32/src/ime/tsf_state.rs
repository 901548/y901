use y901_ui::text::MAX_TEXT_LEN;
use y901_ui::{
    next_boundary, snap, Composition, Rect, TextStoreReplaceRequest, TextStoreRevision,
    TextStoreSnapshot,
};

use super::tsf_metadata::TsfCompositionMetadata;
use super::utf16_boundary_to_utf8;

pub(super) const LOCK_SYNC: u32 = 0x0001;
pub(super) const LOCK_READ: u32 = 0x0002;
pub(super) const LOCK_READWRITE: u32 = 0x0006;
const LOCK_ACCESS_MASK: u32 = LOCK_READ | 0x0004;

type CompositionExtent = core::option::Option<(i32, i32)>;
type AcpRange = core::option::Option<(i32, i32)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoreError {
    NoLock,
    ReadOnly,
    InvalidPos,
    InvalidArgument,
    NoLayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActiveEnd {
    None,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct AcpSelection {
    pub(super) anchor: i32,
    pub(super) cursor: i32,
}

impl AcpSelection {
    const fn collapsed(position: i32) -> Self {
        Self {
            anchor: position,
            cursor: position,
        }
    }

    fn range(self) -> (i32, i32) {
        let start = self.anchor.min(self.cursor);
        let end = self.anchor.max(self.cursor);
        (start, end)
    }

    fn active_end(self) -> ActiveEnd {
        if self.anchor == self.cursor {
            ActiveEnd::None
        } else if self.cursor == self.anchor.min(self.cursor) {
            ActiveEnd::Start
        } else {
            ActiveEnd::End
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SelectionAcp {
    pub(super) start: i32,
    pub(super) end: i32,
    pub(super) active_end: ActiveEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TextChange {
    pub(super) start: i32,
    pub(super) old_end: i32,
    pub(super) new_end: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TextSlice {
    pub(super) text: Vec<u16>,
    pub(super) run_count: u32,
    pub(super) next: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InsertTextResult {
    pub(super) start: i32,
    pub(super) end: i32,
    pub(super) change: Option<TextChange>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct TsfGeometry {
    pub(super) caret_rect: Option<Rect>,
    pub(super) screen_ext: Option<Rect>,
}

/// TSF 写入选区后需要回传给宿主控件的受控请求。
///
/// 偏移已经换算成完整文档中的 UTF-8 字节位置，并绑定当前快照修订号与
/// 平台世代；宿主必须在三者仍一致时才能应用，任何失配都保持原选区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SelectionSyncRequest {
    pub(super) revision: TextStoreRevision,
    pub(super) epoch: u64,
    pub(super) anchor: usize,
    pub(super) focus: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TsfEffect {
    Preedit(Composition),
    Replace(TextStoreReplaceRequest),
    TextChange(TextChange),
    AttrsChange { start: i32, end: i32 },
    SelectionChange,
    LayoutChange,
    StatusChange { read_only: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LockRequestDecision {
    GrantNow { flags: u32 },
    QueuedAsync,
    SynchronousRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LockAccess {
    Read,
    ReadWrite,
}

#[derive(Default)]
struct LockState {
    current: Option<LockAccess>,
    pending: Vec<u32>,
}

impl LockState {
    fn request(&mut self, flags: u32) -> Result<LockRequestDecision, StoreError> {
        let access_flags = flags & LOCK_ACCESS_MASK;
        if flags & !(LOCK_ACCESS_MASK | LOCK_SYNC) != 0
            || (access_flags != LOCK_READ && access_flags != LOCK_READWRITE)
        {
            return Err(StoreError::InvalidArgument);
        }
        let access = if access_flags == LOCK_READWRITE {
            LockAccess::ReadWrite
        } else {
            LockAccess::Read
        };
        if self.current.is_some() {
            if flags & LOCK_SYNC != 0 {
                return Ok(LockRequestDecision::SynchronousRejected);
            }
            self.pending.push(flags);
            return Ok(LockRequestDecision::QueuedAsync);
        }
        self.current = Some(access);
        Ok(LockRequestDecision::GrantNow { flags })
    }

    fn finish(&mut self) -> Option<u32> {
        self.current = None;
        let flags = self.pending.first().copied()?;
        self.pending.remove(0);
        self.current = Some(if flags & LOCK_ACCESS_MASK == LOCK_READWRITE {
            LockAccess::ReadWrite
        } else {
            LockAccess::Read
        });
        Some(flags)
    }

    fn has_read(&self) -> bool {
        self.current.is_some()
    }

    fn has_write(&self) -> bool {
        self.current == Some(LockAccess::ReadWrite)
    }
}

struct Baseline {
    snapshot: TextStoreSnapshot,
    utf16: Vec<u16>,
    selection: AcpSelection,
}

struct InFlightReplace {
    base_revision: TextStoreRevision,
    window_start: usize,
    expected_shadow: Vec<u16>,
    created_frame: u64,
}

struct CompositionState {
    extent: Option<(i32, i32)>,
    metadata: TsfCompositionMetadata,
}

#[derive(Default)]
pub(super) struct TsfDocument {
    epoch: u64,
    baseline: Option<Baseline>,
    shadow: Vec<u16>,
    selection: AcpSelection,
    composition: Option<CompositionState>,
    in_flight: Option<InFlightReplace>,
    lock: LockState,
    effects: Vec<TsfEffect>,
    last_preedit: Option<Composition>,
    frame_serial: u64,
    geometry: TsfGeometry,
}

impl TsfDocument {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(super) fn is_editable(&self) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|baseline| baseline.snapshot.is_editable())
    }

    pub(super) fn wants_focus(&self) -> bool {
        self.baseline.is_some() || self.composition.is_some() || self.in_flight.is_some()
    }

    pub(super) fn is_composing(&self) -> bool {
        self.composition.is_some()
    }

    pub(super) fn set_geometry(&mut self, geometry: TsfGeometry) {
        if self.geometry == geometry {
            return;
        }
        self.geometry = geometry;
        self.effects.push(TsfEffect::LayoutChange);
    }

    pub(super) fn begin_frame(&mut self) {
        self.frame_serial = self.frame_serial.wrapping_add(1);
        let expire = self.in_flight.as_ref().is_some_and(|flight| {
            flight.created_frame < self.frame_serial
                && self
                    .baseline
                    .as_ref()
                    .is_some_and(|baseline| baseline.snapshot.revision() == flight.base_revision)
        });
        if expire {
            self.in_flight = None;
            self.reset_shadow_to_baseline();
            self.publish_preedit(Composition::empty());
        }
    }

    pub(super) fn drain_effects(&mut self) -> Vec<TsfEffect> {
        std::mem::take(&mut self.effects)
    }

    pub(super) fn sync_snapshot(&mut self, epoch: u64, snapshot: Option<TextStoreSnapshot>) {
        let was_editable = self.is_editable();
        self.sync_snapshot_inner(epoch, snapshot);
        let is_editable = self.is_editable();
        if was_editable != is_editable {
            self.effects.push(TsfEffect::StatusChange {
                read_only: !is_editable,
            });
        }
    }

    fn sync_snapshot_inner(&mut self, epoch: u64, snapshot: Option<TextStoreSnapshot>) {
        if epoch != self.epoch {
            self.epoch = epoch;
            self.cancel_for_epoch_change();
        }
        let Some(snapshot) = snapshot else {
            if self.composition.is_none() && self.in_flight.is_none() {
                self.clear_baseline();
            }
            return;
        };
        if !snapshot.is_editable() || !snapshot.capabilities().surrounding_text {
            if self.composition.is_none() && self.in_flight.is_none() {
                self.clear_baseline();
            }
            return;
        }
        let Some(new_selection) = selection_from_snapshot(&snapshot) else {
            if self.composition.is_none() && self.in_flight.is_none() {
                self.clear_baseline();
            }
            return;
        };
        let new_utf16: Vec<u16> = snapshot.text().encode_utf16().collect();

        if let Some(flight) = self.in_flight.as_ref() {
            if snapshot.revision() == flight.base_revision {
                let baseline_matches = self.baseline.as_ref().is_some_and(|baseline| {
                    baseline.snapshot.revision() == snapshot.revision()
                        && baseline.snapshot.window_start() == snapshot.window_start()
                        && baseline.utf16 == new_utf16
                        && baseline.selection == new_selection
                });
                if !baseline_matches {
                    self.fail_closed_reset(snapshot, new_utf16, new_selection);
                }
                return;
            }
            let applied = snapshot.window_start() == flight.window_start
                && new_utf16 == flight.expected_shadow;
            if applied {
                let expected = flight.expected_shadow.clone();
                let shadow_matches_expected = self.shadow == expected;
                self.in_flight = None;
                self.baseline = Some(Baseline {
                    snapshot,
                    utf16: expected,
                    selection: new_selection,
                });
                if shadow_matches_expected {
                    self.selection = new_selection;
                }
                return;
            }
            self.fail_closed_reset(snapshot, new_utf16, new_selection);
            return;
        }

        if self.composition.is_some() {
            let changed = self.baseline.as_ref().is_none_or(|baseline| {
                baseline.snapshot.revision() != snapshot.revision()
                    || baseline.snapshot.window_start() != snapshot.window_start()
                    || baseline.utf16 != new_utf16
            });
            if changed {
                self.fail_closed_reset(snapshot, new_utf16, new_selection);
            }
            return;
        }

        let unchanged = self.baseline.as_ref().is_some_and(|baseline| {
            baseline.snapshot == snapshot && baseline.selection == new_selection
        });
        if unchanged {
            // TSF 可能在组合外调用 SetSelection；如果宿主控件没有接受该
            // 请求（例如不支持任意选区的控件忽略了 SetTextSelection），
            // 下一次快照会重新暴露真实选区。此时必须撤销影子选区并通知
            // TSF，不能让它继续以为控件选区已经变化。
            if self.composition.is_none()
                && self.in_flight.is_none()
                && self.selection != new_selection
            {
                self.selection = new_selection;
                self.effects.push(TsfEffect::SelectionChange);
            }
            return;
        }
        let old_len = self
            .baseline
            .as_ref()
            .map(|baseline| baseline.utf16.len())
            .unwrap_or(0);
        let old_selection = self.selection;
        let text_changed = self
            .baseline
            .as_ref()
            .is_none_or(|baseline| baseline.utf16 != new_utf16);
        let new_len = new_utf16.len();
        self.baseline = Some(Baseline {
            snapshot,
            utf16: new_utf16.clone(),
            selection: new_selection,
        });
        self.shadow = new_utf16;
        self.selection = new_selection;
        if text_changed {
            self.effects.push(TsfEffect::TextChange(TextChange {
                start: 0,
                old_end: i32::try_from(old_len).unwrap_or(i32::MAX),
                new_end: i32::try_from(new_len).unwrap_or(i32::MAX),
            }));
        }
        if old_selection != new_selection {
            self.effects.push(TsfEffect::SelectionChange);
        }
    }

    pub(super) fn flush(&mut self) {
        if self.baseline.is_none() {
            self.publish_preedit(Composition::empty());
            return;
        }
        if self.in_flight.is_some() {
            return;
        }
        if self.composition.is_some() {
            let preedit = self.compute_preedit();
            self.publish_preedit(preedit);
            return;
        }
        self.publish_preedit(Composition::empty());
        let Some(baseline) = self.baseline.as_ref() else {
            return;
        };
        if self.shadow == baseline.utf16 {
            return;
        }
        let request = self.build_replace_request();
        match request {
            Some(request) => {
                self.in_flight = Some(InFlightReplace {
                    base_revision: baseline.snapshot.revision(),
                    window_start: baseline.snapshot.window_start(),
                    expected_shadow: self.shadow.clone(),
                    created_frame: self.frame_serial,
                });
                self.effects.push(TsfEffect::Replace(request));
            }
            None => {
                let Some(baseline) = self.baseline.as_ref() else {
                    return;
                };
                let old_len = self.shadow.len();
                let new_len = baseline.utf16.len();
                let selection_changed = self.selection != baseline.selection;
                self.reset_shadow_to_baseline();
                if old_len != new_len {
                    self.effects.push(TsfEffect::TextChange(TextChange {
                        start: 0,
                        old_end: i32::try_from(old_len).unwrap_or(i32::MAX),
                        new_end: i32::try_from(new_len).unwrap_or(i32::MAX),
                    }));
                }
                if selection_changed {
                    self.effects.push(TsfEffect::SelectionChange);
                }
            }
        }
    }

    pub(super) fn request_lock(&mut self, flags: u32) -> Result<LockRequestDecision, StoreError> {
        self.lock.request(flags)
    }

    pub(super) fn finish_lock(&mut self) -> Option<u32> {
        self.lock.finish()
    }

    pub(super) fn current_selection(&self) -> Result<SelectionAcp, StoreError> {
        if !self.lock.has_read() {
            return Err(StoreError::NoLock);
        }
        let (start, end) = self.selection.range();
        Ok(SelectionAcp {
            start,
            end,
            active_end: self.selection.active_end(),
        })
    }

    pub(super) fn set_selection(
        &mut self,
        selections: &[SelectionAcp],
    ) -> Result<Option<SelectionSyncRequest>, StoreError> {
        if !self.lock.has_write() {
            return Err(StoreError::NoLock);
        }
        if selections.len() != 1 {
            return Err(StoreError::InvalidArgument);
        }
        let selection = selections[0];
        let len = i32::try_from(self.shadow.len()).map_err(|_| StoreError::InvalidPos)?;
        if selection.start < 0 || selection.end < selection.start || selection.end > len {
            return Err(StoreError::InvalidPos);
        }
        let next = match selection.active_end {
            ActiveEnd::Start => AcpSelection {
                anchor: selection.end,
                cursor: selection.start,
            },
            ActiveEnd::End => AcpSelection {
                anchor: selection.start,
                cursor: selection.end,
            },
            ActiveEnd::None => {
                if selection.start != selection.end {
                    return Err(StoreError::InvalidArgument);
                }
                AcpSelection::collapsed(selection.start)
            }
        };
        let anchor_local =
            utf16_offset_to_utf8(&self.shadow, next.anchor).ok_or(StoreError::InvalidPos)?;
        let cursor_local =
            utf16_offset_to_utf8(&self.shadow, next.cursor).ok_or(StoreError::InvalidPos)?;
        if next == self.selection {
            return Ok(None);
        }
        self.selection = next;
        if self.composition.is_some() || self.in_flight.is_some() {
            return Ok(None);
        }
        let Some(baseline) = self.baseline.as_ref() else {
            return Ok(None);
        };
        if !baseline.snapshot.is_editable()
            || !baseline.snapshot.capabilities().selection
            || self.shadow != baseline.utf16
        {
            return Ok(None);
        }
        let base = baseline.snapshot.window_start();
        let anchor = base
            .checked_add(anchor_local)
            .ok_or(StoreError::InvalidPos)?;
        let focus = base
            .checked_add(cursor_local)
            .ok_or(StoreError::InvalidPos)?;
        if anchor > baseline.snapshot.window_end() || focus > baseline.snapshot.window_end() {
            return Err(StoreError::InvalidPos);
        }
        Ok(Some(SelectionSyncRequest {
            revision: baseline.snapshot.revision(),
            epoch: self.epoch,
            anchor,
            focus,
        }))
    }

    pub(super) fn get_text(
        &self,
        start: i32,
        end: i32,
        max_units: u32,
        max_runs: u32,
    ) -> Result<TextSlice, StoreError> {
        if !self.lock.has_read() {
            return Err(StoreError::NoLock);
        }
        let len = i32::try_from(self.shadow.len()).map_err(|_| StoreError::InvalidPos)?;
        if start < 0 || end < -1 || start > len {
            return Err(StoreError::InvalidPos);
        }
        let end = if end == -1 { len } else { end };
        if end < start || end > len {
            return Err(StoreError::InvalidPos);
        }
        let available = usize::try_from(end - start).map_err(|_| StoreError::InvalidPos)?;
        let requested = usize::try_from(max_units).unwrap_or(usize::MAX);
        let copied = available.min(requested);
        let start_index = usize::try_from(start).map_err(|_| StoreError::InvalidPos)?;
        let text = self.shadow[start_index..start_index + copied].to_vec();
        let run_count = u32::from(copied > 0 && max_runs > 0);
        let next = i32::try_from(start_index + copied).map_err(|_| StoreError::InvalidPos)?;
        Ok(TextSlice {
            text,
            run_count,
            next,
        })
    }

    pub(super) fn set_text(
        &mut self,
        flags: u32,
        start: i32,
        end: i32,
        units: &[u16],
    ) -> Result<TextChange, StoreError> {
        if flags != 0 {
            return Err(StoreError::InvalidArgument);
        }
        if !self.lock.has_write() {
            return Err(StoreError::NoLock);
        }
        if !self.is_editable() {
            return Err(StoreError::ReadOnly);
        }
        let len = i32::try_from(self.shadow.len()).map_err(|_| StoreError::InvalidPos)?;
        if start < 0 || end < 0 || start > end || end > len {
            return Err(StoreError::InvalidPos);
        }
        validate_utf16(units)?;
        let mut next = self.shadow.clone();
        let start_index = usize::try_from(start).map_err(|_| StoreError::InvalidPos)?;
        let end_index = usize::try_from(end).map_err(|_| StoreError::InvalidPos)?;
        next.splice(start_index..end_index, units.iter().copied());
        self.validate_document_length(&next)?;
        let new_end = start
            .checked_add(i32::try_from(units.len()).map_err(|_| StoreError::InvalidPos)?)
            .ok_or(StoreError::InvalidPos)?;
        self.shadow = next;
        self.selection = map_selection_after_replace(self.selection, start, end, new_end);
        Ok(TextChange {
            start,
            old_end: end,
            new_end,
        })
    }

    pub(super) fn insert_text_at_selection(
        &mut self,
        flags: u32,
        units: &[u16],
    ) -> Result<InsertTextResult, StoreError> {
        const TS_IAS_NOQUERY: u32 = 0x0001;
        const TS_IAS_QUERYONLY: u32 = 0x0002;
        if flags & !(TS_IAS_NOQUERY | TS_IAS_QUERYONLY) != 0
            || flags & TS_IAS_NOQUERY != 0 && flags & TS_IAS_QUERYONLY != 0
        {
            return Err(StoreError::InvalidArgument);
        }
        let query_only = flags & TS_IAS_QUERYONLY != 0;
        if query_only {
            if !self.lock.has_read() {
                return Err(StoreError::NoLock);
            }
        } else if !self.lock.has_write() {
            return Err(StoreError::NoLock);
        }
        if !self.is_editable() {
            return Err(StoreError::ReadOnly);
        }
        validate_utf16(units)?;
        let (start, end) = self.selection.range();
        let start_index = usize::try_from(start).map_err(|_| StoreError::InvalidPos)?;
        let end_index = usize::try_from(end).map_err(|_| StoreError::InvalidPos)?;
        if start_index > self.shadow.len()
            || end_index > self.shadow.len()
            || start_index > end_index
        {
            return Err(StoreError::InvalidPos);
        }
        let mut next = self.shadow.clone();
        next.splice(start_index..end_index, units.iter().copied());
        self.validate_document_length(&next)?;
        let new_end = start
            .checked_add(i32::try_from(units.len()).map_err(|_| StoreError::InvalidPos)?)
            .ok_or(StoreError::InvalidPos)?;
        if query_only {
            return Ok(InsertTextResult {
                start,
                end: new_end,
                change: None,
            });
        }
        self.shadow = next;
        self.selection = AcpSelection::collapsed(new_end);
        Ok(InsertTextResult {
            start,
            end: new_end,
            change: Some(TextChange {
                start,
                old_end: end,
                new_end,
            }),
        })
    }

    pub(super) fn query_insert(
        &self,
        start: i32,
        end: i32,
        cch: u32,
    ) -> Result<(i32, i32), StoreError> {
        if !self.is_editable() {
            return Err(StoreError::ReadOnly);
        }
        let len = i32::try_from(self.shadow.len()).map_err(|_| StoreError::InvalidPos)?;
        if start < 0 || end < start || end > len {
            return Err(StoreError::InvalidPos);
        }
        let insert = i32::try_from(cch).map_err(|_| StoreError::InvalidPos)?;
        let new_len = len
            .checked_sub(end - start)
            .and_then(|value| value.checked_add(insert))
            .ok_or(StoreError::InvalidPos)?;
        let baseline = self.baseline.as_ref().ok_or(StoreError::ReadOnly)?;
        let old_window_bytes = baseline.snapshot.text().len();
        let new_total = baseline
            .snapshot
            .document_len()
            .checked_sub(old_window_bytes)
            .and_then(|value| value.checked_add(usize::try_from(new_len).ok()?))
            .ok_or(StoreError::InvalidPos)?;
        if new_total > MAX_TEXT_LEN {
            return Err(StoreError::InvalidPos);
        }
        Ok((start, end))
    }

    pub(super) fn end_acp(&self) -> Result<i32, StoreError> {
        if !self.lock.has_read() {
            return Err(StoreError::NoLock);
        }
        i32::try_from(self.shadow.len()).map_err(|_| StoreError::InvalidPos)
    }

    pub(super) fn text_ext(&self, start: i32, end: i32) -> Result<(Rect, bool), StoreError> {
        if !self.lock.has_read() {
            return Err(StoreError::NoLock);
        }
        let len = i32::try_from(self.shadow.len()).map_err(|_| StoreError::InvalidPos)?;
        if start < 0 || end < start || end > len {
            return Err(StoreError::InvalidPos);
        }
        let rect = self.geometry.caret_rect.ok_or(StoreError::NoLayout)?;
        let cursor = self.selection.cursor;
        if start <= cursor && cursor <= end {
            Ok((rect, false))
        } else {
            Err(StoreError::NoLayout)
        }
    }

    pub(super) fn screen_ext(&self) -> Result<Rect, StoreError> {
        self.geometry.screen_ext.ok_or(StoreError::NoLayout)
    }

    pub(super) fn on_start_composition(&mut self, extent: Option<(i32, i32)>) -> bool {
        if !self.is_editable() || self.composition.is_some() {
            return false;
        }
        if let Some((anchor, cch)) = extent {
            if !valid_extent(anchor, cch, self.shadow.len()) {
                return false;
            }
        }
        self.composition = Some(CompositionState {
            extent,
            metadata: TsfCompositionMetadata::default(),
        });
        true
    }

    pub(super) fn on_update_composition(
        &mut self,
        extent: Option<(i32, i32)>,
        metadata: TsfCompositionMetadata,
    ) -> bool {
        let shadow_len = self.shadow.len();
        let (accepted, change_range) = {
            let Some(composition) = self.composition.as_mut() else {
                return false;
            };
            let old_extent = composition.extent;
            let old_metadata = composition.metadata.clone();
            if let Some((anchor, cch)) = extent {
                if !valid_extent(anchor, cch, shadow_len) {
                    let empty = TsfCompositionMetadata::default();
                    let change_range =
                        attribute_change_range(&old_metadata, old_extent, &empty, old_extent);
                    composition.metadata = empty;
                    (false, change_range)
                } else {
                    let new_extent = Some((anchor, cch));
                    let change_range = if old_metadata.attributes_changed_from(&metadata)
                        || old_extent != new_extent
                    {
                        attribute_change_range(&old_metadata, old_extent, &metadata, new_extent)
                    } else {
                        None
                    };
                    composition.extent = new_extent;
                    composition.metadata = metadata;
                    (true, change_range)
                }
            } else {
                let change_range = if old_metadata.attributes_changed_from(&metadata) {
                    attribute_change_range(&old_metadata, old_extent, &metadata, old_extent)
                } else {
                    None
                };
                composition.metadata = metadata;
                (true, change_range)
            }
        };
        if let Some((start, end)) = change_range {
            self.effects.push(TsfEffect::AttrsChange { start, end });
        }
        accepted
    }

    pub(super) fn on_end_composition(&mut self) -> bool {
        self.clear_composition()
    }

    pub(super) fn cancel_for_focus_change(&mut self) -> bool {
        let had_composition = self.clear_composition();
        let had_change = self.in_flight.take().is_some()
            || self
                .baseline
                .as_ref()
                .is_some_and(|baseline| baseline.utf16 != self.shadow);
        self.reset_shadow_to_baseline();
        self.publish_preedit(Composition::empty());
        had_composition || had_change
    }

    fn cancel_for_epoch_change(&mut self) {
        self.in_flight = None;
        let _ = self.clear_composition();
        self.reset_shadow_to_baseline();
        self.publish_preedit(Composition::empty());
    }

    fn clear_baseline(&mut self) {
        let old_len = self.shadow.len();
        let had_selection = !self.selection.collapsed_flag();
        self.baseline = None;
        self.shadow.clear();
        self.selection = AcpSelection::collapsed(0);
        self.in_flight = None;
        let _ = self.clear_composition();
        self.publish_preedit(Composition::empty());
        if old_len > 0 {
            self.effects.push(TsfEffect::TextChange(TextChange {
                start: 0,
                old_end: i32::try_from(old_len).unwrap_or(i32::MAX),
                new_end: 0,
            }));
        }
        if had_selection {
            self.effects.push(TsfEffect::SelectionChange);
        }
    }

    fn fail_closed_reset(
        &mut self,
        snapshot: TextStoreSnapshot,
        new_utf16: Vec<u16>,
        new_selection: AcpSelection,
    ) {
        let old_len = self.shadow.len();
        let text_changed = self.shadow != new_utf16;
        let old_selection = self.selection;
        self.in_flight = None;
        let _ = self.clear_composition();
        let new_len = new_utf16.len();
        self.baseline = Some(Baseline {
            snapshot,
            utf16: new_utf16.clone(),
            selection: new_selection,
        });
        self.shadow = new_utf16;
        self.selection = new_selection;
        self.publish_preedit(Composition::empty());
        if text_changed {
            self.effects.push(TsfEffect::TextChange(TextChange {
                start: 0,
                old_end: i32::try_from(old_len).unwrap_or(i32::MAX),
                new_end: i32::try_from(new_len).unwrap_or(i32::MAX),
            }));
        }
        if old_selection != new_selection {
            self.effects.push(TsfEffect::SelectionChange);
        }
    }

    fn clear_composition(&mut self) -> bool {
        let Some(composition) = self.composition.take() else {
            return false;
        };
        if composition.metadata.has_attributes() {
            if let Some((start, end)) = attribute_extent(composition.extent) {
                self.effects.push(TsfEffect::AttrsChange { start, end });
            }
        }
        true
    }

    fn reset_shadow_to_baseline(&mut self) {
        let Some(baseline) = self.baseline.as_ref() else {
            self.shadow.clear();
            self.selection = AcpSelection::collapsed(0);
            return;
        };
        self.shadow.clone_from(&baseline.utf16);
        self.selection = baseline.selection;
    }

    fn validate_document_length(&self, shadow: &[u16]) -> Result<(), StoreError> {
        let baseline = self.baseline.as_ref().ok_or(StoreError::ReadOnly)?;
        let new_window = String::from_utf16(shadow).map_err(|_| StoreError::InvalidArgument)?;
        let new_total = baseline
            .snapshot
            .document_len()
            .checked_sub(baseline.snapshot.text().len())
            .and_then(|value| value.checked_add(new_window.len()))
            .ok_or(StoreError::InvalidPos)?;
        if new_total > MAX_TEXT_LEN {
            return Err(StoreError::InvalidPos);
        }
        Ok(())
    }

    fn publish_preedit(&mut self, desired: Composition) {
        if desired.is_active() {
            if self.last_preedit.as_ref() == Some(&desired) {
                return;
            }
            self.last_preedit = Some(desired.clone());
            self.effects.push(TsfEffect::Preedit(desired));
            return;
        }
        let was_active = self
            .last_preedit
            .as_ref()
            .is_some_and(Composition::is_active);
        self.last_preedit = Some(Composition::empty());
        if was_active {
            self.effects.push(TsfEffect::Preedit(Composition::empty()));
        }
    }

    fn compute_preedit(&self) -> Composition {
        let Some(baseline) = self.baseline.as_ref() else {
            return Composition::empty();
        };
        let base_chars = utf16_to_chars(&baseline.utf16);
        let shadow_chars = utf16_to_chars(&self.shadow);
        let Some(diff) = diff_chars(&base_chars, &shadow_chars) else {
            return Composition::empty();
        };
        let inserted_chars = &shadow_chars[diff.shadow_start..diff.shadow_end];
        if inserted_chars.is_empty() {
            return Composition::empty();
        }
        let inserted: String = inserted_chars.iter().collect();
        let inserted_units: Vec<u16> = inserted.encode_utf16().collect();
        let shadow_prefix_units: usize = shadow_chars[..diff.shadow_start]
            .iter()
            .map(|ch| ch.len_utf16())
            .sum();
        let inserted_start = i32::try_from(shadow_prefix_units).ok();
        let inserted_end = inserted_start.and_then(|start| {
            i32::try_from(inserted_units.len())
                .ok()
                .map(|len| start + len)
        });
        let (Some(inserted_start), Some(inserted_end)) = (inserted_start, inserted_end) else {
            return Composition::empty();
        };
        let cursor =
            within_range(self.selection.cursor, inserted_start, inserted_end).map(|relative| {
                utf16_boundary_to_utf8(
                    &inserted_units,
                    usize::try_from(relative).unwrap_or(usize::MAX),
                )
            });
        let selection = if let (Some(anchor), Some(cursor)) = (
            within_range(self.selection.anchor, inserted_start, inserted_end),
            within_range(self.selection.cursor, inserted_start, inserted_end),
        ) {
            let start = usize::try_from(anchor.min(cursor)).unwrap_or(usize::MAX);
            let end = usize::try_from(anchor.max(cursor)).unwrap_or(usize::MAX);
            let start = utf16_boundary_to_utf8(&inserted_units, start);
            let end = utf16_boundary_to_utf8(&inserted_units, end);
            (start < end).then_some((start, end))
        } else {
            None
        };
        let (attributes, clauses) = self
            .composition
            .as_ref()
            .map(|composition| {
                composition
                    .metadata
                    .project(inserted_start, inserted_end, &inserted_units)
            })
            .unwrap_or_default();
        let mut preedit = Composition::empty();
        preedit.set_with_metadata(inserted, selection, cursor, attributes, clauses);
        preedit
    }

    fn build_replace_request(&self) -> Option<TextStoreReplaceRequest> {
        let baseline = self.baseline.as_ref()?;
        let base_chars = utf16_to_chars(&baseline.utf16);
        let shadow_chars = utf16_to_chars(&self.shadow);
        let diff = diff_chars(&base_chars, &shadow_chars)?;
        let base_text = baseline.snapshot.text();
        let base_offsets = utf8_offsets(&base_chars);
        let base_len = base_chars.len();
        let shadow_len = shadow_chars.len();
        let raw_start_byte = base_offsets[diff.base_start];
        let raw_end_byte = base_offsets[diff.base_end];
        let (start_byte, end_byte, shadow_start, shadow_end) = if snap(base_text, raw_start_byte)
            == raw_start_byte
            && snap(base_text, raw_end_byte) == raw_end_byte
        {
            (
                raw_start_byte,
                raw_end_byte,
                diff.shadow_start,
                diff.shadow_end,
            )
        } else {
            let expanded_start_byte = snap(base_text, raw_start_byte);
            let expanded_end_byte = if snap(base_text, raw_end_byte) == raw_end_byte {
                raw_end_byte
            } else {
                next_boundary(base_text, raw_end_byte).unwrap_or(base_text.len())
            };
            let Some(expanded_base_start) = char_index_at_byte(&base_offsets, expanded_start_byte)
            else {
                return self.full_window_request();
            };
            let Some(expanded_base_end) = char_index_at_byte(&base_offsets, expanded_end_byte)
            else {
                return self.full_window_request();
            };
            let removed_suffix_chars = base_len.saturating_sub(diff.base_end);
            let added_suffix_chars = expanded_base_end.saturating_sub(diff.base_end);
            let expanded_shadow_start = expanded_base_start;
            let expanded_shadow_end =
                shadow_len.saturating_sub(removed_suffix_chars) + added_suffix_chars;
            if expanded_shadow_start > expanded_shadow_end
                || expanded_shadow_end > shadow_len
                || snap(base_text, expanded_start_byte) != expanded_start_byte
                || snap(base_text, expanded_end_byte) != expanded_end_byte
            {
                return self.full_window_request();
            }
            (
                expanded_start_byte,
                expanded_end_byte,
                expanded_shadow_start,
                expanded_shadow_end,
            )
        };
        let replacement: String = shadow_chars[shadow_start..shadow_end].iter().collect();
        let absolute = baseline.snapshot.window_start().checked_add(start_byte)?
            ..baseline.snapshot.window_start().checked_add(end_byte)?;
        TextStoreReplaceRequest::from_snapshot(
            &baseline.snapshot,
            self.epoch,
            absolute,
            replacement,
        )
    }

    fn full_window_request(&self) -> Option<TextStoreReplaceRequest> {
        let baseline = self.baseline.as_ref()?;
        let replacement = String::from_utf16(&self.shadow).ok()?;
        TextStoreReplaceRequest::from_snapshot(
            &baseline.snapshot,
            self.epoch,
            baseline.snapshot.window_start()..baseline.snapshot.window_end(),
            replacement,
        )
    }
}

fn selection_from_snapshot(snapshot: &TextStoreSnapshot) -> Option<AcpSelection> {
    let selection = snapshot.selection();
    let anchor = snapshot_byte_to_utf16(snapshot, selection.anchor())?;
    let cursor = snapshot_byte_to_utf16(snapshot, selection.cursor())?;
    Some(AcpSelection {
        anchor: i32::try_from(anchor).ok()?,
        cursor: i32::try_from(cursor).ok()?,
    })
}

fn snapshot_byte_to_utf16(snapshot: &TextStoreSnapshot, absolute: usize) -> Option<usize> {
    let local = absolute.checked_sub(snapshot.window_start())?;
    let text = snapshot.text();
    if local > text.len() || !text.is_char_boundary(local) {
        return None;
    }
    Some(text[..local].encode_utf16().count())
}

fn validate_utf16(units: &[u16]) -> Result<String, StoreError> {
    String::from_utf16(units).map_err(|_| StoreError::InvalidArgument)
}

fn map_selection_after_replace(
    selection: AcpSelection,
    start: i32,
    old_end: i32,
    new_end: i32,
) -> AcpSelection {
    fn map(position: i32, start: i32, old_end: i32, new_end: i32) -> i32 {
        if position <= start {
            position
        } else if position >= old_end {
            position + (new_end - old_end)
        } else {
            new_end
        }
    }
    AcpSelection {
        anchor: map(selection.anchor, start, old_end, new_end),
        cursor: map(selection.cursor, start, old_end, new_end),
    }
}

fn valid_extent(anchor: i32, cch: i32, len: usize) -> bool {
    let Ok(anchor) = usize::try_from(anchor) else {
        return false;
    };
    let Ok(cch) = usize::try_from(cch) else {
        return false;
    };
    anchor <= len && anchor.checked_add(cch).is_some_and(|end| end <= len)
}

fn attribute_extent(extent: CompositionExtent) -> AcpRange {
    let (anchor, cch) = extent?;
    if anchor < 0 || cch <= 0 {
        return None;
    }
    anchor.checked_add(cch).map(|end| (anchor, end))
}

fn attribute_change_range(
    old_metadata: &TsfCompositionMetadata,
    old_extent: CompositionExtent,
    new_metadata: &TsfCompositionMetadata,
    new_extent: CompositionExtent,
) -> AcpRange {
    let old_range = if old_metadata.has_attributes() {
        attribute_extent(old_extent)
    } else {
        None
    };
    let new_range = if new_metadata.has_attributes() {
        attribute_extent(new_extent)
    } else {
        None
    };
    match (old_range, new_range) {
        (Some((old_start, old_end)), Some((new_start, new_end))) => {
            Some((old_start.min(new_start), old_end.max(new_end)))
        }
        (Some(range), None) | (None, Some(range)) => Some(range),
        (None, None) => None,
    }
}

fn within_range(position: i32, start: i32, end: i32) -> Option<i32> {
    (start <= position && position <= end).then_some(position - start)
}

fn utf16_to_chars(units: &[u16]) -> Vec<char> {
    char::decode_utf16(units.iter().copied())
        .map(|decoded| decoded.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

pub(super) fn utf16_offset_to_utf8(units: &[u16], position: i32) -> Option<usize> {
    let target = usize::try_from(position).ok()?;
    if target > units.len() {
        return None;
    }
    let mut utf16 = 0usize;
    let mut utf8 = 0usize;
    for decoded in char::decode_utf16(units.iter().copied()) {
        let ch = decoded.ok()?;
        if utf16 == target {
            return Some(utf8);
        }
        let next_utf16 = utf16.checked_add(ch.len_utf16())?;
        if next_utf16 > target {
            return None;
        }
        utf16 = next_utf16;
        utf8 = utf8.checked_add(ch.len_utf8())?;
    }
    (utf16 == target).then_some(utf8)
}

fn utf8_offsets(chars: &[char]) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(chars.len() + 1);
    let mut offset = 0usize;
    offsets.push(0);
    for ch in chars {
        offset += ch.len_utf8();
        offsets.push(offset);
    }
    offsets
}

fn char_index_at_byte(offsets: &[usize], byte: usize) -> Option<usize> {
    offsets.binary_search(&byte).ok()
}

struct CharDiff {
    base_start: usize,
    base_end: usize,
    shadow_start: usize,
    shadow_end: usize,
}

fn diff_chars(base: &[char], shadow: &[char]) -> Option<CharDiff> {
    if base == shadow {
        return None;
    }
    let mut prefix = 0usize;
    while prefix < base.len() && prefix < shadow.len() && base[prefix] == shadow[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < base.len().saturating_sub(prefix)
        && suffix < shadow.len().saturating_sub(prefix)
        && base[base.len() - 1 - suffix] == shadow[shadow.len() - 1 - suffix]
    {
        suffix += 1;
    }
    Some(CharDiff {
        base_start: prefix,
        base_end: base.len() - suffix,
        shadow_start: prefix,
        shadow_end: shadow.len() - suffix,
    })
}

impl AcpSelection {
    fn collapsed_flag(self) -> bool {
        self.anchor == self.cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;
    use y901_ui::{
        CompositionAttribute, CompositionAttributeRange, CompositionClauseRange, DocumentSelection,
        TextStoreCapabilities, TextStoreRevision,
    };

    use super::super::tsf_metadata::{
        TsfAttributeRange, TsfClauseRange, TsfDisplayAttribute, TsfDisplayColor, TSF_ATTR_INPUT,
        TSF_ATTR_TARGET_CONVERTED, TSF_ATTR_TARGET_NOTCONVERTED, TSF_COLOR_COLORREF, TSF_LINE_NONE,
        TSF_LINE_SOLID, TSF_LINE_SQUIGGLE,
    };

    fn snapshot_with_window(
        revision: u64,
        document: &str,
        window: Range<usize>,
        selection: DocumentSelection,
    ) -> TextStoreSnapshot {
        TextStoreSnapshot::capture(
            TextStoreRevision::new(revision),
            document,
            window,
            selection,
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING
                .with_delete_surrounding_text(true)
                .with_caret_rect(true),
        )
        .expect("test snapshot must be valid")
    }

    fn synced_document(document: &str, cursor: usize) -> TsfDocument {
        let text = document.to_string();
        let mut state = TsfDocument::default();
        let snapshot = snapshot_with_window(
            1,
            &text,
            0..text.len(),
            DocumentSelection::new(cursor, cursor),
        );
        state.sync_snapshot(7, Some(snapshot));
        let _ = state.drain_effects();
        state
    }

    fn lock_read(state: &mut TsfDocument) {
        assert_eq!(
            state.request_lock(LOCK_READ).unwrap(),
            LockRequestDecision::GrantNow { flags: LOCK_READ }
        );
    }

    fn lock_write(state: &mut TsfDocument) {
        assert_eq!(
            state.request_lock(LOCK_READWRITE).unwrap(),
            LockRequestDecision::GrantNow {
                flags: LOCK_READWRITE
            }
        );
    }

    fn metadata_with_range(start: i32, end: i32, line_bold: bool) -> TsfCompositionMetadata {
        TsfCompositionMetadata {
            attributes: vec![TsfAttributeRange {
                start,
                end,
                attribute: TsfDisplayAttribute {
                    attribute_kind: TSF_ATTR_INPUT,
                    line_style: TSF_LINE_SOLID,
                    line_bold,
                    text_color: TsfDisplayColor::default(),
                    background_color: TsfDisplayColor::default(),
                    line_color: TsfDisplayColor::default(),
                },
            }],
            clauses: Vec::new(),
        }
    }

    #[test]
    fn acp_selection_conversion_preserves_direction_and_surrogate_offsets() {
        let text = "a\u{1F600}\u{4E2D}x";
        let mut state = TsfDocument::default();
        let snapshot = snapshot_with_window(
            1,
            text,
            0..text.len(),
            DocumentSelection::new(text.len(), 1),
        );
        state.sync_snapshot(3, Some(snapshot));
        assert_eq!(state.baseline.as_ref().unwrap().selection.anchor, 5);
        assert_eq!(state.baseline.as_ref().unwrap().selection.cursor, 1);
        lock_read(&mut state);
        let selection = state.current_selection().unwrap();
        assert_eq!(selection.start, 1);
        assert_eq!(selection.end, 5);
        assert_eq!(selection.active_end, ActiveEnd::Start);
        assert_eq!(state.end_acp().unwrap(), 5);
        assert_eq!(
            state.get_text(0, -1, 16, 4).unwrap().text,
            text.encode_utf16().collect::<Vec<_>>()
        );
    }

    #[test]
    fn read_and_write_methods_fail_closed_without_required_locks() {
        let mut state = synced_document("abc", 1);
        assert_eq!(state.current_selection(), Err(StoreError::NoLock));
        assert_eq!(state.get_text(0, 3, 8, 2), Err(StoreError::NoLock));
        assert_eq!(state.end_acp(), Err(StoreError::NoLock));
        assert_eq!(
            state.set_text(0, 1, 1, &"x".encode_utf16().collect::<Vec<_>>()),
            Err(StoreError::NoLock)
        );
        assert_eq!(
            state.set_selection(&[SelectionAcp {
                start: 0,
                end: 0,
                active_end: ActiveEnd::None,
            }]),
            Err(StoreError::NoLock)
        );
        lock_read(&mut state);
        assert_eq!(
            state.set_text(0, 1, 1, &"x".encode_utf16().collect::<Vec<_>>()),
            Err(StoreError::NoLock)
        );
        assert_eq!(
            state.set_selection(&[SelectionAcp {
                start: 0,
                end: 0,
                active_end: ActiveEnd::None,
            }]),
            Err(StoreError::NoLock)
        );
    }

    #[test]
    fn get_text_supports_end_sentinel_truncation_and_run_info() {
        let text = "ab\u{1F600}cd";
        let mut state = synced_document(text, 0);
        lock_read(&mut state);
        let full = state.get_text(0, -1, 64, 1).unwrap();
        assert_eq!(full.text, text.encode_utf16().collect::<Vec<_>>());
        assert_eq!(full.run_count, 1);
        assert_eq!(full.next, 6);

        let truncated = state.get_text(1, -1, 2, 1).unwrap();
        assert_eq!(truncated.text, vec!['b' as u16, 0xD83D]);
        assert_eq!(truncated.next, 3);
        assert_eq!(truncated.run_count, 1);

        let empty = state.get_text(2, 2, 8, 4).unwrap();
        assert!(empty.text.is_empty());
        assert_eq!(empty.run_count, 0);
        assert_eq!(empty.next, 2);
        assert_eq!(state.get_text(-1, 2, 8, 1), Err(StoreError::InvalidPos));
        assert_eq!(state.get_text(0, 99, 8, 1), Err(StoreError::InvalidPos));
        assert_eq!(state.get_text(4, 2, 8, 1), Err(StoreError::InvalidPos));
    }

    #[test]
    fn selection_set_get_round_trips_forward_reverse_and_rejects_bad_ranges() {
        let mut state = synced_document("abcd", 1);
        lock_write(&mut state);
        state
            .set_selection(&[SelectionAcp {
                start: 1,
                end: 3,
                active_end: ActiveEnd::End,
            }])
            .unwrap()
            .expect("组合外选区变化必须生成宿主同步请求");
        let selection = state.current_selection().unwrap();
        assert_eq!(selection.start, 1);
        assert_eq!(selection.end, 3);
        assert_eq!(selection.active_end, ActiveEnd::End);
        assert_eq!(
            state.selection,
            AcpSelection {
                anchor: 1,
                cursor: 3
            }
        );

        state
            .set_selection(&[SelectionAcp {
                start: 1,
                end: 3,
                active_end: ActiveEnd::Start,
            }])
            .unwrap()
            .expect("反向选区变化必须生成宿主同步请求");
        assert_eq!(
            state.selection,
            AcpSelection {
                anchor: 3,
                cursor: 1
            }
        );

        assert_eq!(
            state.set_selection(&[SelectionAcp {
                start: 1,
                end: 3,
                active_end: ActiveEnd::None,
            }]),
            Err(StoreError::InvalidArgument)
        );
        assert_eq!(
            state.set_selection(&[SelectionAcp {
                start: 0,
                end: 99,
                active_end: ActiveEnd::End,
            }]),
            Err(StoreError::InvalidPos)
        );
        assert_eq!(state.set_selection(&[]), Err(StoreError::InvalidArgument));
        assert_eq!(
            state.set_selection(&[
                SelectionAcp {
                    start: 0,
                    end: 1,
                    active_end: ActiveEnd::End,
                },
                SelectionAcp {
                    start: 2,
                    end: 3,
                    active_end: ActiveEnd::End,
                },
            ]),
            Err(StoreError::InvalidArgument),
            "当前文本存储只接受单选区"
        );
    }

    #[test]
    fn nonzero_window_start_keeps_local_acp_and_maps_selection_and_replace() {
        let document = "PRE-a\u{1F600}b-POST";
        let snapshot = snapshot_with_window(9, document, 4..10, DocumentSelection::new(5, 9));
        let mut state = TsfDocument::default();
        state.sync_snapshot(11, Some(snapshot.clone()));
        let _ = state.drain_effects();
        lock_write(&mut state);

        assert_eq!(state.end_acp().unwrap(), 4);
        assert_eq!(
            state.get_text(0, -1, 16, 1).unwrap().text,
            "a\u{1F600}b".encode_utf16().collect::<Vec<_>>()
        );
        let selection = state.current_selection().unwrap();
        assert_eq!((selection.start, selection.end), (1, 3));
        assert_eq!(
            state.set_selection(&[SelectionAcp {
                start: 1,
                end: 2,
                active_end: ActiveEnd::End,
            }]),
            Err(StoreError::InvalidPos),
            "窗口内 ACP 同样必须拒绝代理对内部位置"
        );
        let sync = state
            .set_selection(&[SelectionAcp {
                start: 0,
                end: 4,
                active_end: ActiveEnd::End,
            }])
            .unwrap()
            .expect("局部选区应换算成绝对 UTF-8 偏移");
        assert_eq!((sync.anchor, sync.focus), (4, 10));

        let mut edit = TsfDocument::default();
        edit.sync_snapshot(11, Some(snapshot));
        let _ = edit.drain_effects();
        lock_write(&mut edit);
        edit.set_text(0, 1, 3, &"Z".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        edit.flush();
        let replace = edit
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                TsfEffect::Replace(request) => Some(request),
                _ => None,
            })
            .expect("局部替换必须生成完整文档替换请求");
        assert_eq!(replace.range(), 5..9);
        assert_eq!(replace.replacement(), "Z");
    }

    #[test]
    fn selection_only_snapshot_change_does_not_emit_document_text_change() {
        let mut state = synced_document("abcd", 1);
        let snapshot = snapshot_with_window(2, "abcd", 0..4, DocumentSelection::new(1, 3));
        state.sync_snapshot(7, Some(snapshot));
        let effects = state.drain_effects();
        assert!(
            effects
                .iter()
                .all(|effect| !matches!(effect, TsfEffect::TextChange(_))),
            "仅选区变化不得伪造整文档 TextChange"
        );
        assert_eq!(
            effects
                .iter()
                .filter(|effect| matches!(effect, TsfEffect::SelectionChange))
                .count(),
            1
        );
        assert_eq!(
            state.selection,
            AcpSelection {
                anchor: 1,
                cursor: 3
            }
        );
    }

    #[test]
    fn selection_sync_uses_absolute_utf8_offsets_and_epoch() {
        let mut state = TsfDocument::default();
        let snapshot =
            snapshot_with_window(4, "prefix-AB-suffix", 7..16, DocumentSelection::new(8, 8));
        state.sync_snapshot(19, Some(snapshot));
        let _ = state.drain_effects();
        lock_write(&mut state);
        let request = state
            .set_selection(&[SelectionAcp {
                start: 1,
                end: 3,
                active_end: ActiveEnd::End,
            }])
            .unwrap()
            .expect("选区变化应生成宿主同步请求");
        assert_eq!(
            request,
            SelectionSyncRequest {
                revision: TextStoreRevision::new(4),
                epoch: 19,
                anchor: 8,
                focus: 10,
            }
        );
    }

    #[test]
    fn selection_sync_rejects_surrogate_interior_and_skips_active_composition() {
        let mut state = synced_document("a\u{1F600}b", 0);
        lock_write(&mut state);
        assert_eq!(
            state.set_selection(&[SelectionAcp {
                start: 1,
                end: 2,
                active_end: ActiveEnd::End,
            }]),
            Err(StoreError::InvalidPos),
            "UTF-16 代理对内部不是合法 ACP 选区边界"
        );

        let mut composing = synced_document("abcd", 0);
        lock_write(&mut composing);
        assert!(composing.on_start_composition(Some((0, 4))));
        composing.flush();
        let _ = composing.drain_effects();
        assert_eq!(
            composing
                .set_selection(&[SelectionAcp {
                    start: 1,
                    end: 3,
                    active_end: ActiveEnd::End,
                }])
                .unwrap(),
            None,
            "组合期选区只驱动 preedit，不应反向改宿主已提交选区"
        );
        assert_eq!(
            composing.selection,
            AcpSelection {
                anchor: 1,
                cursor: 3
            }
        );
    }

    #[test]
    fn rejected_host_selection_reverts_from_unchanged_snapshot() {
        let snapshot = snapshot_with_window(1, "abcd", 0..4, DocumentSelection::new(1, 1));
        let mut state = TsfDocument::default();
        state.sync_snapshot(7, Some(snapshot.clone()));
        let _ = state.drain_effects();
        lock_write(&mut state);
        assert!(state
            .set_selection(&[SelectionAcp {
                start: 1,
                end: 3,
                active_end: ActiveEnd::End,
            }])
            .unwrap()
            .is_some());
        state.sync_snapshot(7, Some(snapshot));
        let effects = state.drain_effects();
        assert_eq!(
            state.selection,
            AcpSelection::collapsed(1),
            "宿主拒绝选区同步后必须回到真实快照选区"
        );
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, TsfEffect::SelectionChange)));
        assert!(
            effects
                .iter()
                .all(|effect| !matches!(effect, TsfEffect::TextChange(_))),
            "撤销未应用选区不得触发正文变更"
        );
    }

    #[test]
    fn set_text_validates_range_utf16_readonly_and_updates_selection() {
        let mut state = synced_document("abcd", 3);
        lock_write(&mut state);
        let change = state
            .set_text(0, 1, 3, &"XY".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert_eq!(
            change,
            TextChange {
                start: 1,
                old_end: 3,
                new_end: 3
            }
        );
        assert_eq!(String::from_utf16(&state.shadow).unwrap(), "aXYd");
        assert_eq!(state.selection, AcpSelection::collapsed(3));
        assert_eq!(
            state.set_text(1, 0, 0, &[]),
            Err(StoreError::InvalidArgument)
        );
        assert_eq!(
            state.set_text(0, 0, 9, &"x".encode_utf16().collect::<Vec<_>>()),
            Err(StoreError::InvalidPos)
        );
        assert_eq!(
            state.set_text(0, 0, 1, &[0xD800]),
            Err(StoreError::InvalidArgument)
        );

        let mut readonly = synced_document("abcd", 0);
        let read_only_snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(2),
            "abcd",
            0..4,
            DocumentSelection::new(0, 0),
            false,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING,
        )
        .unwrap();
        readonly.sync_snapshot(7, Some(read_only_snapshot));
        lock_write(&mut readonly);
        assert_eq!(
            readonly.set_text(0, 0, 0, &"x".encode_utf16().collect::<Vec<_>>()),
            Err(StoreError::ReadOnly)
        );
    }

    #[test]
    fn insert_text_at_selection_supports_query_only_and_replaces_selection() {
        let mut state = synced_document("abcd", 0);
        state.selection = AcpSelection {
            anchor: 1,
            cursor: 3,
        };
        lock_write(&mut state);
        let units: Vec<u16> = "中".encode_utf16().collect();
        let query = state.insert_text_at_selection(0x0002, &units).unwrap();
        assert_eq!(
            query,
            InsertTextResult {
                start: 1,
                end: 2,
                change: None
            }
        );
        assert_eq!(String::from_utf16(&state.shadow).unwrap(), "abcd");

        let inserted = state.insert_text_at_selection(0, &units).unwrap();
        assert_eq!(
            inserted,
            InsertTextResult {
                start: 1,
                end: 2,
                change: Some(TextChange {
                    start: 1,
                    old_end: 3,
                    new_end: 2
                })
            }
        );
        assert_eq!(String::from_utf16(&state.shadow).unwrap(), "a中d");
        assert_eq!(state.selection, AcpSelection::collapsed(2));
        assert_eq!(
            state.insert_text_at_selection(0x0003, &units),
            Err(StoreError::InvalidArgument)
        );
        assert_eq!(
            state.insert_text_at_selection(0x0004, &units),
            Err(StoreError::InvalidArgument)
        );
    }

    #[test]
    fn query_insert_and_length_limit_use_full_document_window_accounting() {
        let document = "prefix-TARGET-suffix";
        let start = "prefix-".len();
        let end = "prefix-TARGET".len();
        let mut state = TsfDocument::default();
        let snapshot = snapshot_with_window(
            1,
            document,
            start..end,
            DocumentSelection::new(start, start),
        );
        state.sync_snapshot(9, Some(snapshot));
        assert_eq!(state.query_insert(0, 2, 3), Ok((0, 2)));
        assert_eq!(state.query_insert(0, 99, 1), Err(StoreError::InvalidPos));
        assert_eq!(
            state.query_insert(0, 0, u32::MAX),
            Err(StoreError::InvalidPos)
        );
        lock_write(&mut state);
        let units: Vec<u16> = "x".encode_utf16().collect();
        let change = state.set_text(0, 0, 2, &units).unwrap();
        assert_eq!(change.new_end, 1);
        let effects = {
            state.flush();
            state.drain_effects()
        };
        let request = effects
            .into_iter()
            .find_map(|effect| match effect {
                TsfEffect::Replace(request) => Some(request),
                _ => None,
            })
            .expect("direct edit must create replace request");
        assert_eq!(request.range(), start..start + 2);
        assert_eq!(request.replacement(), "x");
        assert_eq!(request.epoch(), 9);
    }

    #[test]
    fn lock_state_rejects_sync_reentry_and_queues_async_upgrade() {
        let mut state = TsfDocument::default();
        assert_eq!(state.request_lock(0), Err(StoreError::InvalidArgument));
        assert_eq!(
            state.request_lock(LOCK_READ).unwrap(),
            LockRequestDecision::GrantNow { flags: LOCK_READ }
        );
        assert_eq!(
            state.request_lock(LOCK_READWRITE | LOCK_SYNC).unwrap(),
            LockRequestDecision::SynchronousRejected
        );
        assert_eq!(
            state.request_lock(LOCK_READWRITE).unwrap(),
            LockRequestDecision::QueuedAsync
        );
        assert_eq!(state.finish_lock(), Some(LOCK_READWRITE));
        assert!(state.lock.has_write());
        assert_eq!(state.finish_lock(), None);
        assert!(!state.lock.has_read());
    }

    #[test]
    fn frame_expiry_resets_ignored_request_and_publishes_empty_preedit() {
        let mut state = synced_document("abc", 1);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"x".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        state.begin_frame();
        state.flush();
        let effects = state.drain_effects();
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, TsfEffect::Replace(_))));
        state.begin_frame();
        assert!(state.in_flight.is_none());
        assert_eq!(String::from_utf16(&state.shadow).unwrap(), "abc");
        assert!(state
            .drain_effects()
            .iter()
            .all(|effect| !matches!(effect, TsfEffect::Replace(_))));
    }

    #[test]
    fn composition_emits_preedit_then_one_atomic_replace_on_end() {
        let mut state = synced_document("ab", 1);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"ni".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert!(state.on_start_composition(Some((1, 2))));
        state.begin_frame();
        state.flush();
        let effects = state.drain_effects();
        let preedit = effects
            .iter()
            .find_map(|effect| match effect {
                TsfEffect::Preedit(composition) => Some(composition.clone()),
                _ => None,
            })
            .expect("composition must publish preedit");
        assert_eq!(preedit.text(), "ni");
        assert_eq!(preedit.cursor(), Some(2));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, TsfEffect::Replace(_))));

        assert!(state.on_update_composition(Some((1, 2)), TsfCompositionMetadata::default()));
        state.flush();
        assert!(
            state.drain_effects().is_empty(),
            "same preedit is deduplicated"
        );

        assert!(state.on_end_composition());
        state.flush();
        let effects = state.drain_effects();
        assert!(effects.iter().any(|effect| matches!(
            effect,
            TsfEffect::Preedit(composition) if !composition.is_active()
        )));
        let request = effects
            .iter()
            .find_map(|effect| match effect {
                TsfEffect::Replace(request) => Some(request),
                _ => None,
            })
            .expect("composition end must publish one replace");
        assert_eq!(request.range(), 1..1);
        assert_eq!(request.replacement(), "ni");
        assert_eq!(request.revision(), TextStoreRevision::new(1));
        assert_eq!(request.epoch(), 7);

        let post = snapshot_with_window(2, "ani b", 0..5, DocumentSelection::new(4, 4));
        state.sync_snapshot(7, Some(post));
        assert!(state.in_flight.is_none());
        assert_eq!(
            state.baseline.as_ref().unwrap().snapshot.revision(),
            TextStoreRevision::new(2)
        );
    }

    #[test]
    fn composition_cancel_restores_baseline_without_replace() {
        let mut state = synced_document("ab", 1);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"ni".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert!(state.on_start_composition(Some((1, 2))));
        state.flush();
        let _ = state.drain_effects();
        state
            .set_text(0, 1, 3, &"ng".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        state.flush();
        let _ = state.drain_effects();
        assert!(state.on_end_composition());
        state.flush();
        let effects = state.drain_effects();
        let request = effects
            .iter()
            .find_map(|effect| match effect {
                TsfEffect::Replace(request) => Some(request),
                _ => None,
            })
            .expect("cancelled composition text change is still committed unless restored");
        assert_eq!(request.replacement(), "ng");

        let mut canceled = synced_document("ab", 1);
        lock_write(&mut canceled);
        canceled
            .insert_text_at_selection(0, &"ni".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert!(canceled.on_start_composition(Some((1, 2))));
        canceled.flush();
        let _ = canceled.drain_effects();
        canceled.set_text(0, 1, 3, &[]).unwrap();
        canceled.selection = AcpSelection::collapsed(1);
        assert_eq!(String::from_utf16(&canceled.shadow).unwrap(), "ab");
        assert!(canceled.on_end_composition());
        canceled.flush();
        let effects = canceled.drain_effects();
        assert!(effects
            .iter()
            .all(|effect| !matches!(effect, TsfEffect::Replace(_))));
    }

    #[test]
    fn invalid_grapheme_diff_expands_to_whole_cluster() {
        let mut state = synced_document("e\u{0301}x", 0);
        lock_write(&mut state);
        state.set_text(0, 1, 1, &[0x0302]).unwrap();
        state.flush();
        let request = state
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                TsfEffect::Replace(request) => Some(request),
                _ => None,
            })
            .unwrap();
        assert_eq!(request.range(), 0..3);
        assert_eq!(request.replacement(), "e\u{0302}\u{0301}");
    }

    #[test]
    fn stale_external_revision_fails_closed_and_resets_from_snapshot() {
        let mut state = synced_document("abc", 1);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"x".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        state.flush();
        let _ = state.drain_effects();
        let external = snapshot_with_window(2, "zzzz", 0..4, DocumentSelection::new(4, 4));
        state.sync_snapshot(7, Some(external));
        assert!(state.in_flight.is_none());
        assert_eq!(String::from_utf16(&state.shadow).unwrap(), "zzzz");
        assert_eq!(state.selection, AcpSelection::collapsed(4));
        let effects = state.drain_effects();
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, TsfEffect::TextChange(_))));
    }

    #[test]
    fn epoch_change_cancels_composition_and_clears_preedit() {
        let mut state = synced_document("ab", 0);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"ni".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert!(state.on_start_composition(Some((0, 2))));
        state.flush();
        let _ = state.drain_effects();
        let next = snapshot_with_window(1, "ab", 0..2, DocumentSelection::new(0, 0));
        state.sync_snapshot(8, Some(next));
        assert_eq!(state.epoch(), 8);
        assert!(state.composition.is_none());
        assert_eq!(String::from_utf16(&state.shadow).unwrap(), "ab");
        assert!(state.drain_effects().iter().any(|effect| matches!(
            effect,
            TsfEffect::Preedit(composition) if !composition.is_active()
        )));
    }

    #[test]
    fn geometry_returns_layout_only_for_ranges_covering_the_caret() {
        let mut state = synced_document("abc", 1);
        state.set_geometry(TsfGeometry {
            caret_rect: Some(Rect::new(10.0, 20.0, 2.0, 18.0)),
            screen_ext: Some(Rect::new(100.0, 200.0, 300.0, 240.0)),
        });
        lock_read(&mut state);
        assert_eq!(
            state.text_ext(0, 2).unwrap(),
            (Rect::new(10.0, 20.0, 2.0, 18.0), false)
        );
        assert_eq!(state.text_ext(2, 3), Err(StoreError::NoLayout));
        assert_eq!(
            state.screen_ext().unwrap(),
            Rect::new(100.0, 200.0, 300.0, 240.0)
        );
        state.set_geometry(TsfGeometry::default());
        assert_eq!(state.text_ext(0, 3), Err(StoreError::NoLayout));
        assert_eq!(state.screen_ext(), Err(StoreError::NoLayout));
    }

    #[test]
    fn geometry_and_editable_transitions_emit_effects_once() {
        let mut state = TsfDocument::default();
        let geometry = TsfGeometry {
            caret_rect: Some(Rect::new(10.0, 20.0, 2.0, 18.0)),
            screen_ext: None,
        };
        state.set_geometry(geometry);
        assert_eq!(
            state
                .drain_effects()
                .iter()
                .filter(|effect| matches!(effect, TsfEffect::LayoutChange))
                .count(),
            1
        );
        state.set_geometry(geometry);
        assert!(state.drain_effects().is_empty());
        state.set_geometry(TsfGeometry::default());
        assert!(state
            .drain_effects()
            .iter()
            .any(|effect| matches!(effect, TsfEffect::LayoutChange)));

        let empty = snapshot_with_window(1, "", 0..0, DocumentSelection::new(0, 0));
        state.sync_snapshot(3, Some(empty.clone()));
        assert!(state
            .drain_effects()
            .iter()
            .any(|effect| matches!(effect, TsfEffect::StatusChange { read_only: false })));
        state.sync_snapshot(3, Some(empty));
        assert!(!state
            .drain_effects()
            .iter()
            .any(|effect| matches!(effect, TsfEffect::StatusChange { .. })));
        state.sync_snapshot(3, None);
        assert!(state
            .drain_effects()
            .iter()
            .any(|effect| matches!(effect, TsfEffect::StatusChange { read_only: true })));
    }

    #[test]
    fn composition_preedit_projects_tsf_display_attributes_and_clauses() {
        let mut state = synced_document("xy", 0);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"a\u{4E2D}".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert!(state.on_start_composition(Some((0, 2))));
        let metadata = TsfCompositionMetadata {
            attributes: vec![
                TsfAttributeRange {
                    start: 0,
                    end: 1,
                    attribute: TsfDisplayAttribute {
                        attribute_kind: TSF_ATTR_TARGET_CONVERTED,
                        line_style: TSF_LINE_SOLID,
                        line_bold: false,
                        text_color: TsfDisplayColor {
                            kind: TSF_COLOR_COLORREF,
                            value: 0x0000_00FF,
                            resolved_rgb24: None,
                        },
                        background_color: TsfDisplayColor::default(),
                        line_color: TsfDisplayColor::default(),
                    },
                },
                TsfAttributeRange {
                    start: 1,
                    end: 2,
                    attribute: TsfDisplayAttribute {
                        attribute_kind: TSF_ATTR_TARGET_NOTCONVERTED,
                        line_style: TSF_LINE_SQUIGGLE,
                        line_bold: false,
                        text_color: TsfDisplayColor::default(),
                        background_color: TsfDisplayColor {
                            kind: TSF_COLOR_COLORREF,
                            value: 0x00FF_0000,
                            resolved_rgb24: None,
                        },
                        line_color: TsfDisplayColor::default(),
                    },
                },
                TsfAttributeRange {
                    start: 0,
                    end: 2,
                    attribute: TsfDisplayAttribute {
                        attribute_kind: TSF_ATTR_INPUT,
                        line_style: TSF_LINE_NONE,
                        line_bold: false,
                        text_color: TsfDisplayColor::default(),
                        background_color: TsfDisplayColor::default(),
                        line_color: TsfDisplayColor::default(),
                    },
                },
            ],
            clauses: vec![
                TsfClauseRange { start: 0, end: 1 },
                TsfClauseRange { start: 1, end: 2 },
            ],
        };
        assert!(state.on_update_composition(Some((0, 2)), metadata));
        state.flush();
        let preedit = state
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                TsfEffect::Preedit(composition) => Some(composition),
                _ => None,
            })
            .expect("组合元数据应随 preedit 输出");
        assert_eq!(preedit.text(), "a\u{4E2D}");
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 0,
            end: 1,
            attribute: CompositionAttribute::TargetConverted,
        }));
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 0,
            end: 1,
            attribute: CompositionAttribute::Underline,
        }));
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 0,
            end: 1,
            attribute: CompositionAttribute::Foreground(0x00FF_0000),
        }));
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 1,
            end: 4,
            attribute: CompositionAttribute::TargetNotConverted,
        }));
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 1,
            end: 4,
            attribute: CompositionAttribute::UnderlineError,
        }));
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 1,
            end: 4,
            attribute: CompositionAttribute::Background(0x0000_00FF),
        }));
        assert!(preedit.attributes().contains(&CompositionAttributeRange {
            start: 0,
            end: 4,
            attribute: CompositionAttribute::Input,
        }));
        assert_eq!(
            preedit.clauses(),
            &[
                CompositionClauseRange { start: 0, end: 1 },
                CompositionClauseRange { start: 1, end: 4 },
            ]
        );
    }

    #[test]
    fn invalid_composition_update_clears_previous_metadata() {
        let mut state = synced_document("x", 0);
        lock_write(&mut state);
        state
            .insert_text_at_selection(0, &"a".encode_utf16().collect::<Vec<_>>())
            .unwrap();
        assert!(state.on_start_composition(Some((0, 1))));
        let metadata = TsfCompositionMetadata {
            attributes: vec![TsfAttributeRange {
                start: 0,
                end: 1,
                attribute: TsfDisplayAttribute {
                    attribute_kind: TSF_ATTR_INPUT,
                    line_style: TSF_LINE_NONE,
                    line_bold: false,
                    text_color: TsfDisplayColor::default(),
                    background_color: TsfDisplayColor::default(),
                    line_color: TsfDisplayColor::default(),
                },
            }],
            clauses: Vec::new(),
        };
        assert!(state.on_update_composition(Some((0, 1)), metadata));
        state.flush();
        let first = state
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                TsfEffect::Preedit(composition) => Some(composition),
                _ => None,
            })
            .expect("preedit should be emitted");
        assert!(first.attributes().contains(&CompositionAttributeRange {
            start: 0,
            end: 1,
            attribute: CompositionAttribute::Input,
        }));

        assert!(!state.on_update_composition(Some((0, 99)), TsfCompositionMetadata::default()));
        assert!(state
            .drain_effects()
            .contains(&TsfEffect::AttrsChange { start: 0, end: 1 }));
        state.flush();
        let second = state
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                TsfEffect::Preedit(composition) => Some(composition),
                _ => None,
            })
            .expect("cleared metadata should replace stale preedit");
        assert_eq!(second.text(), "a");
        assert!(
            second.attributes().is_empty(),
            "invalid extent must not retain old attributes"
        );
    }

    #[test]
    fn composition_metadata_changes_emit_precise_attr_change_ranges() {
        let mut state = synced_document("abcd", 1);
        lock_write(&mut state);
        assert!(state.on_start_composition(Some((1, 2))));

        let initial = metadata_with_range(1, 2, false);
        assert!(state.on_update_composition(Some((1, 2)), initial.clone()));
        assert_eq!(
            state.drain_effects(),
            vec![TsfEffect::AttrsChange { start: 1, end: 3 }]
        );

        assert!(state.on_update_composition(Some((1, 2)), initial));
        assert!(state.drain_effects().is_empty());

        let shifted = metadata_with_range(1, 2, true);
        assert!(state.on_update_composition(Some((0, 4)), shifted));
        assert_eq!(
            state.drain_effects(),
            vec![TsfEffect::AttrsChange { start: 0, end: 4 }]
        );

        assert!(state.on_end_composition());
        assert_eq!(
            state.drain_effects(),
            vec![TsfEffect::AttrsChange { start: 0, end: 4 }]
        );
        assert!(!state.on_end_composition());
    }

    #[test]
    fn cancelling_composition_publishes_attribute_removal() {
        let mut state = synced_document("abcd", 1);
        lock_write(&mut state);
        assert!(state.on_start_composition(Some((1, 2))));
        assert!(state.on_update_composition(Some((1, 2)), metadata_with_range(1, 2, false)));
        assert!(state
            .drain_effects()
            .contains(&TsfEffect::AttrsChange { start: 1, end: 3 }));

        assert!(state.cancel_for_focus_change());
        assert!(state
            .drain_effects()
            .contains(&TsfEffect::AttrsChange { start: 1, end: 3 }));
    }

    #[test]
    fn read_only_or_missing_snapshot_rejects_writes_and_publishes_empty_preedit() {
        let mut state = synced_document("abc", 0);
        state.sync_snapshot(7, None);
        assert!(!state.is_editable());
        assert!(!state.wants_focus());
        lock_write(&mut state);
        assert_eq!(
            state.insert_text_at_selection(0, &"x".encode_utf16().collect::<Vec<_>>()),
            Err(StoreError::ReadOnly)
        );
    }

    #[test]
    fn acp_helper_reports_collapsed_flag() {
        assert!(AcpSelection::collapsed(2).collapsed_flag());
        assert!(!AcpSelection {
            anchor: 1,
            cursor: 2
        }
        .collapsed_flag());
    }
}
