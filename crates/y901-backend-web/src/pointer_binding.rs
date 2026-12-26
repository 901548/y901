//! Pure Web pointer-lifecycle tracking for DOM event listeners.
//!
//! Browser `pointerId` values are independent per contact/device. The DOM
//! listeners own capture and coordinate conversion, while this small state
//! machine records every active pointer so `pointerup`, `pointercancel`,
//! `lostpointercapture`, window blur and document hiding can release exactly
//! the pointers that were actually pressed.

use y901_ui::{PointerId, PointerKind};

/// Last known state of one active browser pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ActivePointer {
    /// Raw `PointerEvent.pointerId` used by `setPointerCapture` / release.
    pub(crate) dom_id: i32,
    /// Framework identity exposed to `RawEvent::Pointer*`.
    pub(crate) pointer: PointerId,
    /// Device kind captured at press time for cancel events without a usable
    /// `pointerType`.
    pub(crate) kind: PointerKind,
    /// Last converted physical-pixel X position.
    pub(crate) x: f32,
    /// Last converted physical-pixel Y position.
    pub(crate) y: f32,
}

/// Active-pointer registry shared by the Web DOM listeners.
#[derive(Debug, Default)]
pub(crate) struct PointerBindingState {
    active: Vec<ActivePointer>,
}

impl PointerBindingState {
    /// Create an empty registry.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Track a new press. Returns `false` for a duplicate active pointer id.
    pub(crate) fn begin(
        &mut self,
        dom_id: i32,
        pointer: PointerId,
        kind: PointerKind,
        x: f32,
        y: f32,
    ) -> bool {
        if self.active.iter().any(|active| active.dom_id == dom_id) {
            return false;
        }
        self.active.push(ActivePointer {
            dom_id,
            pointer,
            kind,
            x,
            y,
        });
        true
    }

    /// Update the stored position of an active pointer. Returns `false` for
    /// an unmatched or already-ended pointer id.
    pub(crate) fn update(&mut self, dom_id: i32, x: f32, y: f32) -> bool {
        let Some(active) = self
            .active
            .iter_mut()
            .find(|active| active.dom_id == dom_id)
        else {
            return false;
        };
        active.x = x;
        active.y = y;
        true
    }

    /// Remove a pointer that ended normally. Returns `false` when it was not
    /// active, so duplicate or stale `pointerup` events are ignored.
    pub(crate) fn end(&mut self, dom_id: i32) -> bool {
        let Some(index) = self
            .active
            .iter()
            .position(|active| active.dom_id == dom_id)
        else {
            return false;
        };
        self.active.remove(index);
        true
    }

    /// Remove one pointer and return its last known state for cancellation.
    pub(crate) fn cancel(&mut self, dom_id: i32) -> Option<ActivePointer> {
        let index = self
            .active
            .iter()
            .position(|active| active.dom_id == dom_id)?;
        Some(self.active.remove(index))
    }

    /// Remove every active pointer in deterministic raw-id order.
    ///
    /// Used by window blur and document hiding, where the browser does not
    /// guarantee a `pointerup` for each captured contact.
    pub(crate) fn cancel_all(&mut self) -> Vec<ActivePointer> {
        let mut active = std::mem::take(&mut self.active);
        active.sort_by_key(|active| active.dom_id);
        active
    }

    /// Whether a pointer id is currently pressed.
    #[cfg(test)]
    pub(crate) fn is_active(&self, dom_id: i32) -> bool {
        self.active.iter().any(|active| active.dom_id == dom_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiple_pointers_keep_independent_identity_and_position() {
        let mut state = PointerBindingState::new();
        assert!(state.begin(0, PointerId::new(1), PointerKind::Mouse, 10.0, 20.0,));
        assert!(state.begin(7, PointerId::new(8), PointerKind::Touch, 30.0, 40.0,));
        assert!(!state.begin(7, PointerId::new(8), PointerKind::Touch, 99.0, 99.0,));

        assert!(state.update(7, 35.0, 45.0));
        assert!(!state.update(99, 0.0, 0.0));
        assert!(state.is_active(0));
        assert!(state.is_active(7));

        assert!(state.end(0));
        assert!(!state.end(0));
        assert!(!state.is_active(0));
        assert!(state.is_active(7));

        let cancelled = state.cancel(7).expect("second pointer remains active");
        assert_eq!(
            cancelled,
            ActivePointer {
                dom_id: 7,
                pointer: PointerId::new(8),
                kind: PointerKind::Touch,
                x: 35.0,
                y: 45.0,
            }
        );
        assert!(state.cancel(7).is_none());
    }

    #[test]
    fn cancel_all_clears_state_in_deterministic_order() {
        let mut state = PointerBindingState::new();
        assert!(state.begin(9, PointerId::new(10), PointerKind::Pen, 1.0, 2.0,));
        assert!(state.begin(2, PointerId::new(3), PointerKind::Touch, 3.0, 4.0,));
        assert!(state.begin(5, PointerId::new(6), PointerKind::Touch, 5.0, 6.0,));
        assert!(state.update(5, 7.0, 8.0));

        let cancelled = state.cancel_all();
        assert_eq!(
            cancelled
                .iter()
                .map(|active| (active.dom_id, active.pointer, active.x, active.y))
                .collect::<Vec<_>>(),
            vec![
                (2, PointerId::new(3), 3.0, 4.0),
                (5, PointerId::new(6), 7.0, 8.0),
                (9, PointerId::new(10), 1.0, 2.0),
            ]
        );
        assert!(state.cancel_all().is_empty());
        assert!(state.begin(5, PointerId::new(6), PointerKind::Touch, 9.0, 10.0,));
    }
}
