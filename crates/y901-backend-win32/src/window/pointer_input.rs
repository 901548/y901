//! Win32 `WM_POINTER*` translation for touch and pen input.
//!
//! Mouse messages keep their existing `WM_MOUSE*` and `SetCapture` path. This
//! module only consumes `PT_TOUCH`/`PT_PEN` pointers, so enabling pointer
//! messages does not duplicate the legacy mouse input path.

use windows_sys::Win32::Foundation::{HWND, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::Input::Pointer::{
    GetPointerInfo, GetPointerType, POINTER_BUTTON_CHANGE_TYPE, POINTER_CHANGE_SECONDBUTTON_DOWN,
    POINTER_CHANGE_SECONDBUTTON_UP, POINTER_CHANGE_THIRDBUTTON_DOWN, POINTER_CHANGE_THIRDBUTTON_UP,
    POINTER_FLAG_CANCELED, POINTER_FLAG_CAPTURECHANGED, POINTER_FLAG_INCONTACT,
    POINTER_FLAG_INRANGE, POINTER_INFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    POINTER_INPUT_TYPE, PT_PEN, PT_TOUCH, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN,
    WM_POINTERENTER, WM_POINTERLEAVE, WM_POINTERUP, WM_POINTERUPDATE,
};

use y901_runtime::RawEvent;
use y901_ui::{Modifiers, MouseButton, PointerId, PointerKind};

use super::{modifiers, with_shared, WindowShared};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerStage {
    Down,
    Enter,
    Update,
    Up,
    Leave,
    CaptureChanged,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PointerSample {
    raw_id: u32,
    source: isize,
    kind: PointerKind,
    flags: u32,
    button: MouseButton,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActivePointer {
    source: isize,
    pointer: PointerId,
    kind: PointerKind,
    button: MouseButton,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HoverPointer {
    source: isize,
    pointer: PointerId,
    kind: PointerKind,
    x: f32,
    y: f32,
}

/// Per-owner pointer ledger shared by the main window and native popups.
///
/// `UiTree` owns capture and routing. This state only preserves the platform
/// facts needed to pair Update/Up/CaptureChanged with the original Down and to
/// clear pen hover on leave or deactivation.
#[derive(Default)]
pub(super) struct PointerInputState {
    active: Vec<ActivePointer>,
    hover: Vec<HoverPointer>,
}

impl PointerInputState {
    fn apply(
        &mut self,
        stage: PointerStage,
        sample: PointerSample,
        mods: Modifiers,
        out: &mut Vec<RawEvent>,
    ) {
        let pointer = pointer_id(sample.raw_id);
        match stage {
            PointerStage::Down => {
                if is_canceled(sample.flags) {
                    return;
                }
                if let Some(index) = self
                    .active
                    .iter()
                    .position(|entry| entry.pointer == pointer)
                {
                    if self.active[index].source == sample.source {
                        return;
                    }
                    let old = self.active.remove(index);
                    out.push(cancel_event(old));
                }
                let mut index = 0;
                while index < self.hover.len() {
                    if self.hover[index].pointer == pointer {
                        out.push(cancel_event_from_hover(self.hover.remove(index)));
                    } else {
                        index += 1;
                    }
                }
                let kind = sample.kind;
                let button = if kind == PointerKind::Touch {
                    MouseButton::Left
                } else {
                    sample.button
                };
                self.active.push(ActivePointer {
                    source: sample.source,
                    pointer,
                    kind,
                    button,
                    x: sample.x,
                    y: sample.y,
                });
                out.push(RawEvent::PointerDown {
                    pointer,
                    kind,
                    x: sample.x,
                    y: sample.y,
                    button,
                    mods,
                });
            }
            PointerStage::Enter | PointerStage::Update => {
                if let Some(index) = self
                    .active
                    .iter()
                    .position(|entry| entry.pointer == pointer && entry.source == sample.source)
                {
                    if is_canceled(sample.flags) {
                        let old = self.active.remove(index);
                        out.push(RawEvent::PointerCancel {
                            pointer,
                            kind: old.kind,
                            x: sample.x,
                            y: sample.y,
                        });
                        return;
                    }
                    let active = &mut self.active[index];
                    active.x = sample.x;
                    active.y = sample.y;
                    out.push(RawEvent::PointerMove {
                        pointer,
                        kind: active.kind,
                        x: sample.x,
                        y: sample.y,
                    });
                    return;
                }
                if self.active.iter().any(|entry| entry.pointer == pointer) {
                    return;
                }
                if is_canceled(sample.flags) {
                    if let Some(index) = self
                        .hover
                        .iter()
                        .position(|entry| entry.pointer == pointer && entry.source == sample.source)
                    {
                        let hover = self.hover.remove(index);
                        out.push(cancel_event_from_hover(hover));
                    }
                    return;
                }
                if sample.kind == PointerKind::Pen
                    && sample.flags & POINTER_FLAG_INRANGE != 0
                    && sample.flags & POINTER_FLAG_INCONTACT == 0
                {
                    self.record_hover(sample, pointer);
                    out.push(RawEvent::PointerMove {
                        pointer,
                        kind: PointerKind::Pen,
                        x: sample.x,
                        y: sample.y,
                    });
                }
            }
            PointerStage::Up => {
                let Some(index) = self
                    .active
                    .iter()
                    .position(|entry| entry.pointer == pointer && entry.source == sample.source)
                else {
                    return;
                };
                let active = self.active.remove(index);
                if is_canceled(sample.flags) {
                    out.push(RawEvent::PointerCancel {
                        pointer,
                        kind: active.kind,
                        x: sample.x,
                        y: sample.y,
                    });
                    return;
                }
                out.push(RawEvent::PointerUp {
                    pointer,
                    kind: active.kind,
                    x: sample.x,
                    y: sample.y,
                    button: active.button,
                    mods,
                });
                if active.kind == PointerKind::Pen
                    && sample.flags & POINTER_FLAG_INRANGE != 0
                    && sample.flags & POINTER_FLAG_INCONTACT == 0
                {
                    self.record_hover(sample, pointer);
                    out.push(RawEvent::PointerMove {
                        pointer,
                        kind: PointerKind::Pen,
                        x: sample.x,
                        y: sample.y,
                    });
                }
            }
            PointerStage::Leave => {
                if self
                    .active
                    .iter()
                    .any(|entry| entry.pointer == pointer && entry.source == sample.source)
                {
                    return;
                }
                let Some(index) = self
                    .hover
                    .iter()
                    .position(|entry| entry.pointer == pointer && entry.source == sample.source)
                else {
                    return;
                };
                out.push(cancel_event_from_hover(self.hover.remove(index)));
            }
            PointerStage::CaptureChanged => {
                self.cancel_raw_pointer(sample.source, sample.raw_id, out);
            }
        }
    }

    fn record_hover(&mut self, sample: PointerSample, pointer: PointerId) {
        self.hover.retain(|entry| entry.source != sample.source);
        self.hover.push(HoverPointer {
            source: sample.source,
            pointer,
            kind: PointerKind::Pen,
            x: sample.x,
            y: sample.y,
        });
    }

    fn known_kind(&self, source: isize, raw_id: u32) -> Option<PointerKind> {
        let pointer = pointer_id(raw_id);
        self.active
            .iter()
            .find(|entry| entry.source == source && entry.pointer == pointer)
            .map(|entry| entry.kind)
            .or_else(|| {
                self.hover
                    .iter()
                    .find(|entry| entry.source == source && entry.pointer == pointer)
                    .map(|entry| entry.kind)
            })
    }

    fn cancel_raw_pointer(&mut self, source: isize, raw_id: u32, out: &mut Vec<RawEvent>) -> bool {
        let pointer = pointer_id(raw_id);
        let mut handled = false;
        self.active.retain(|entry| {
            if entry.source == source && entry.pointer == pointer {
                out.push(cancel_event(*entry));
                handled = true;
                false
            } else {
                true
            }
        });
        self.hover.retain(|entry| {
            if entry.source == source && entry.pointer == pointer {
                out.push(cancel_event_from_hover(*entry));
                handled = true;
                false
            } else {
                true
            }
        });
        handled
    }

    fn cancel_source(&mut self, source: isize, out: &mut Vec<RawEvent>) {
        self.active.retain(|entry| {
            if entry.source == source {
                out.push(cancel_event(*entry));
                false
            } else {
                true
            }
        });
        self.hover.retain(|entry| {
            if entry.source == source {
                out.push(cancel_event_from_hover(*entry));
                false
            } else {
                true
            }
        });
    }

    fn cancel_all(&mut self, out: &mut Vec<RawEvent>) {
        for entry in self.active.drain(..) {
            out.push(cancel_event(entry));
        }
        for entry in self.hover.drain(..) {
            out.push(cancel_event_from_hover(entry));
        }
    }
}

fn pointer_id(raw_id: u32) -> PointerId {
    PointerId::new(u64::from(raw_id.max(1)))
}

fn cancel_event(pointer: ActivePointer) -> RawEvent {
    RawEvent::PointerCancel {
        pointer: pointer.pointer,
        kind: pointer.kind,
        x: pointer.x,
        y: pointer.y,
    }
}

fn cancel_event_from_hover(pointer: HoverPointer) -> RawEvent {
    RawEvent::PointerCancel {
        pointer: pointer.pointer,
        kind: pointer.kind,
        x: pointer.x,
        y: pointer.y,
    }
}

fn is_canceled(flags: u32) -> bool {
    flags & (POINTER_FLAG_CANCELED | POINTER_FLAG_CAPTURECHANGED) != 0
}

fn pointer_kind_from_type(pointer_type: POINTER_INPUT_TYPE) -> Option<PointerKind> {
    match pointer_type {
        PT_TOUCH => Some(PointerKind::Touch),
        PT_PEN => Some(PointerKind::Pen),
        _ => None,
    }
}

fn button_for_change(change: POINTER_BUTTON_CHANGE_TYPE) -> MouseButton {
    match change {
        POINTER_CHANGE_SECONDBUTTON_DOWN | POINTER_CHANGE_SECONDBUTTON_UP => MouseButton::Right,
        POINTER_CHANGE_THIRDBUTTON_DOWN | POINTER_CHANGE_THIRDBUTTON_UP => MouseButton::Middle,
        _ => MouseButton::Left,
    }
}

enum PointerTypeQuery {
    Supported(PointerKind),
    Other,
    Unavailable,
}

fn query_pointer_type(raw_id: u32) -> PointerTypeQuery {
    let mut pointer_type: POINTER_INPUT_TYPE = 0;
    // SAFETY: `raw_id` comes from the current WM_POINTER* message and the out
    // parameter points to a live local value.
    if unsafe { GetPointerType(raw_id, &mut pointer_type) } == 0 {
        return PointerTypeQuery::Unavailable;
    }
    match pointer_kind_from_type(pointer_type) {
        Some(kind) => PointerTypeQuery::Supported(kind),
        None => PointerTypeQuery::Other,
    }
}

fn query_sample(
    owner: HWND,
    source: isize,
    raw_id: u32,
    kind: PointerKind,
) -> Option<PointerSample> {
    let mut info: POINTER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `raw_id` comes from the current WM_POINTER* message; `info` is a
    // valid, aligned local out-parameter.
    if unsafe { GetPointerInfo(raw_id, &mut info) } == 0 {
        return None;
    }
    let mut point = POINT {
        x: info.ptPixelLocation.x,
        y: info.ptPixelLocation.y,
    };
    // SAFETY: `owner` is the live owner HWND currently processing the message;
    // `point` is a valid in/out local coordinate.
    if unsafe { ScreenToClient(owner, &mut point) } == 0 {
        return None;
    }
    Some(PointerSample {
        raw_id,
        source,
        kind,
        flags: info.pointerFlags,
        button: button_for_change(info.ButtonChangeType),
        x: point.x as f32,
        y: point.y as f32,
    })
}

pub(super) fn dispatch_message(owner: HWND, source: HWND, msg: u32, wparam: WPARAM) -> bool {
    let raw_id = (wparam as u32) & 0xFFFF;
    if raw_id == 0 {
        return false;
    }
    let stage = match msg {
        WM_POINTERDOWN => PointerStage::Down,
        WM_POINTERENTER => PointerStage::Enter,
        WM_POINTERUPDATE => PointerStage::Update,
        WM_POINTERUP => PointerStage::Up,
        WM_POINTERLEAVE => PointerStage::Leave,
        WM_POINTERCAPTURECHANGED => PointerStage::CaptureChanged,
        _ => return false,
    };
    let source_key = source as isize;
    if stage == PointerStage::CaptureChanged {
        return with_shared(owner, false, |shared| {
            let WindowShared {
                pointer_input,
                queue,
                ..
            } = shared;
            pointer_input.cancel_raw_pointer(source_key, raw_id, queue)
        });
    }

    let state_kind = with_shared(owner, None, |shared| {
        shared.pointer_input.known_kind(source_key, raw_id)
    });
    let kind = match query_pointer_type(raw_id) {
        PointerTypeQuery::Supported(kind) => kind,
        PointerTypeQuery::Other => return false,
        PointerTypeQuery::Unavailable => match state_kind {
            Some(kind) => kind,
            None => return false,
        },
    };

    let sample = query_sample(owner, source_key, raw_id, kind);
    let mods = if matches!(stage, PointerStage::Down | PointerStage::Up) {
        modifiers()
    } else {
        Modifiers::default()
    };

    match stage {
        PointerStage::Leave => {
            let sample = sample.unwrap_or(PointerSample {
                raw_id,
                source: source_key,
                kind,
                flags: 0,
                button: MouseButton::Left,
                x: 0.0,
                y: 0.0,
            });
            with_shared(owner, (), |shared| {
                let WindowShared {
                    pointer_input,
                    queue,
                    ..
                } = shared;
                pointer_input.apply(stage, sample, mods, queue);
            });
        }
        PointerStage::Down | PointerStage::Enter | PointerStage::Update | PointerStage::Up => {
            if let Some(sample) = sample {
                with_shared(owner, (), |shared| {
                    let WindowShared {
                        pointer_input,
                        queue,
                        ..
                    } = shared;
                    pointer_input.apply(stage, sample, mods, queue);
                });
            } else {
                with_shared(owner, (), |shared| {
                    let WindowShared {
                        pointer_input,
                        queue,
                        ..
                    } = shared;
                    pointer_input.cancel_raw_pointer(source_key, raw_id, queue);
                });
            }
        }
        PointerStage::CaptureChanged => unreachable!("handled above"),
    }
    true
}

pub(super) fn cancel_pointers_for_source(owner: HWND, source: HWND) {
    with_shared(owner, (), |shared| {
        let WindowShared {
            pointer_input,
            queue,
            ..
        } = shared;
        pointer_input.cancel_source(source as isize, queue);
    });
}

pub(super) fn cancel_all_pointers(owner: HWND) {
    with_shared(owner, (), |shared| {
        let WindowShared {
            pointer_input,
            queue,
            ..
        } = shared;
        pointer_input.cancel_all(queue);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Input::Pointer::{
        POINTER_CHANGE_FIRSTBUTTON_DOWN, POINTER_CHANGE_NONE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{PT_MOUSE, PT_TOUCHPAD};

    fn sample(
        raw_id: u32,
        source: isize,
        kind: PointerKind,
        flags: u32,
        button: MouseButton,
        x: f32,
        y: f32,
    ) -> PointerSample {
        PointerSample {
            raw_id,
            source,
            kind,
            flags,
            button,
            x,
            y,
        }
    }

    fn touched(raw_id: u32, source: isize, kind: PointerKind, x: f32, y: f32) -> PointerSample {
        sample(raw_id, source, kind, 0, MouseButton::Left, x, y)
    }

    #[test]
    fn pointer_type_mapping_only_claims_touch_and_pen() {
        assert_eq!(pointer_kind_from_type(PT_TOUCH), Some(PointerKind::Touch));
        assert_eq!(pointer_kind_from_type(PT_PEN), Some(PointerKind::Pen));
        assert_eq!(pointer_kind_from_type(PT_MOUSE), None);
        assert_eq!(pointer_kind_from_type(PT_TOUCHPAD), None);
    }

    #[test]
    fn pen_button_change_maps_to_stable_raw_button() {
        assert_eq!(
            button_for_change(POINTER_CHANGE_FIRSTBUTTON_DOWN),
            MouseButton::Left
        );
        assert_eq!(
            button_for_change(POINTER_CHANGE_SECONDBUTTON_DOWN),
            MouseButton::Right
        );
        assert_eq!(
            button_for_change(POINTER_CHANGE_SECONDBUTTON_UP),
            MouseButton::Right
        );
        assert_eq!(
            button_for_change(POINTER_CHANGE_THIRDBUTTON_DOWN),
            MouseButton::Middle
        );
        assert_eq!(
            button_for_change(POINTER_CHANGE_THIRDBUTTON_UP),
            MouseButton::Middle
        );
        assert_eq!(button_for_change(POINTER_CHANGE_NONE), MouseButton::Left);
    }

    #[test]
    fn touch_contact_maps_to_exact_pointer_lifecycle() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(7);

        state.apply(
            PointerStage::Down,
            touched(7, 1, PointerKind::Touch, 10.0, 20.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerDown {
                pointer,
                kind: PointerKind::Touch,
                x: 10.0,
                y: 20.0,
                button: MouseButton::Left,
                mods,
            }]
        );

        out.clear();
        state.apply(
            PointerStage::Update,
            touched(7, 1, PointerKind::Touch, 15.0, 25.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerMove {
                pointer,
                kind: PointerKind::Touch,
                x: 15.0,
                y: 25.0,
            }]
        );

        out.clear();
        let mut up = touched(7, 1, PointerKind::Touch, 18.0, 30.0);
        up.flags = 0;
        state.apply(PointerStage::Up, up, mods, &mut out);
        assert_eq!(
            out,
            vec![RawEvent::PointerUp {
                pointer,
                kind: PointerKind::Touch,
                x: 18.0,
                y: 30.0,
                button: MouseButton::Left,
                mods,
            }]
        );
        assert!(state.active.is_empty());
    }

    #[test]
    fn pen_secondary_button_is_preserved_from_down_to_up() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(19);

        state.apply(
            PointerStage::Down,
            sample(19, 1, PointerKind::Pen, 0, MouseButton::Right, 4.0, 6.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerDown {
                pointer,
                kind: PointerKind::Pen,
                x: 4.0,
                y: 6.0,
                button: MouseButton::Right,
                mods,
            }]
        );

        out.clear();
        state.apply(
            PointerStage::Up,
            sample(19, 1, PointerKind::Pen, 0, MouseButton::Left, 8.0, 10.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerUp {
                pointer,
                kind: PointerKind::Pen,
                x: 8.0,
                y: 10.0,
                button: MouseButton::Right,
                mods,
            }]
        );
    }

    #[test]
    fn simultaneous_touch_pointers_keep_independent_lifecycles() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let first = PointerId::new(11);
        let second = PointerId::new(12);

        state.apply(
            PointerStage::Down,
            touched(11, 1, PointerKind::Touch, 10.0, 10.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Down,
            touched(12, 1, PointerKind::Touch, 110.0, 10.0),
            mods,
            &mut out,
        );
        out.clear();

        state.apply(
            PointerStage::Update,
            touched(11, 1, PointerKind::Touch, 20.0, 20.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Up,
            touched(12, 1, PointerKind::Touch, 120.0, 20.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Update,
            touched(11, 1, PointerKind::Touch, 30.0, 30.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Up,
            touched(11, 1, PointerKind::Touch, 40.0, 40.0),
            mods,
            &mut out,
        );

        assert_eq!(
            out,
            vec![
                RawEvent::PointerMove {
                    pointer: first,
                    kind: PointerKind::Touch,
                    x: 20.0,
                    y: 20.0,
                },
                RawEvent::PointerUp {
                    pointer: second,
                    kind: PointerKind::Touch,
                    x: 120.0,
                    y: 20.0,
                    button: MouseButton::Left,
                    mods,
                },
                RawEvent::PointerMove {
                    pointer: first,
                    kind: PointerKind::Touch,
                    x: 30.0,
                    y: 30.0,
                },
                RawEvent::PointerUp {
                    pointer: first,
                    kind: PointerKind::Touch,
                    x: 40.0,
                    y: 40.0,
                    button: MouseButton::Left,
                    mods,
                },
            ]
        );
        assert!(state.active.is_empty());
    }

    #[test]
    fn duplicate_down_and_unpaired_up_are_suppressed() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();

        state.apply(
            PointerStage::Up,
            touched(3, 1, PointerKind::Touch, 5.0, 5.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());

        state.apply(
            PointerStage::Down,
            touched(3, 1, PointerKind::Touch, 5.0, 5.0),
            mods,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        out.clear();

        state.apply(
            PointerStage::Down,
            touched(3, 1, PointerKind::Touch, 6.0, 6.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());
        assert_eq!(state.active.len(), 1);

        state.apply(
            PointerStage::Up,
            touched(3, 1, PointerKind::Touch, 7.0, 7.0),
            mods,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        out.clear();
        state.apply(
            PointerStage::Up,
            touched(3, 1, PointerKind::Touch, 8.0, 8.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn pointer_reused_after_up_starts_a_new_contact() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(23);

        state.apply(
            PointerStage::Down,
            touched(23, 1, PointerKind::Touch, 1.0, 1.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Up,
            touched(23, 1, PointerKind::Touch, 1.0, 1.0),
            mods,
            &mut out,
        );
        out.clear();
        state.apply(
            PointerStage::Down,
            touched(23, 1, PointerKind::Touch, 50.0, 60.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerDown {
                pointer,
                kind: PointerKind::Touch,
                x: 50.0,
                y: 60.0,
                button: MouseButton::Left,
                mods,
            }]
        );
    }

    #[test]
    fn canceled_update_and_capture_loss_emit_cancel_once_without_up() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(31);

        state.apply(
            PointerStage::Down,
            touched(31, 1, PointerKind::Touch, 10.0, 10.0),
            mods,
            &mut out,
        );
        out.clear();
        state.apply(
            PointerStage::Update,
            sample(
                31,
                1,
                PointerKind::Touch,
                POINTER_FLAG_CANCELED,
                MouseButton::Left,
                12.0,
                14.0,
            ),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerCancel {
                pointer,
                kind: PointerKind::Touch,
                x: 12.0,
                y: 14.0,
            }]
        );
        out.clear();
        state.apply(
            PointerStage::Up,
            touched(31, 1, PointerKind::Touch, 12.0, 14.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());

        state.apply(
            PointerStage::Down,
            touched(31, 1, PointerKind::Touch, 20.0, 20.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Update,
            touched(31, 1, PointerKind::Touch, 24.0, 28.0),
            mods,
            &mut out,
        );
        out.clear();
        state.apply(
            PointerStage::CaptureChanged,
            touched(31, 1, PointerKind::Touch, 99.0, 99.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerCancel {
                pointer,
                kind: PointerKind::Touch,
                x: 24.0,
                y: 28.0,
            }]
        );
        out.clear();
        state.apply(
            PointerStage::CaptureChanged,
            touched(31, 1, PointerKind::Touch, 0.0, 0.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn source_mismatch_does_not_corrupt_or_complete_another_contacts_gesture() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(37);

        state.apply(
            PointerStage::Down,
            touched(37, 1, PointerKind::Pen, 10.0, 10.0),
            mods,
            &mut out,
        );
        out.clear();
        state.apply(
            PointerStage::Update,
            touched(37, 2, PointerKind::Pen, 20.0, 20.0),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Up,
            touched(37, 2, PointerKind::Pen, 20.0, 20.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());
        assert_eq!(state.active.len(), 1);
        assert_eq!(state.active[0].source, 1);

        state.apply(
            PointerStage::Down,
            touched(37, 2, PointerKind::Pen, 30.0, 30.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![
                RawEvent::PointerCancel {
                    pointer,
                    kind: PointerKind::Pen,
                    x: 10.0,
                    y: 10.0,
                },
                RawEvent::PointerDown {
                    pointer,
                    kind: PointerKind::Pen,
                    x: 30.0,
                    y: 30.0,
                    button: MouseButton::Left,
                    mods,
                },
            ]
        );
    }

    #[test]
    fn pen_hover_moves_and_leave_cancel_use_last_hover_position() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(41);

        state.apply(
            PointerStage::Enter,
            sample(
                41,
                1,
                PointerKind::Pen,
                POINTER_FLAG_INRANGE,
                MouseButton::Left,
                10.0,
                12.0,
            ),
            mods,
            &mut out,
        );
        state.apply(
            PointerStage::Update,
            sample(
                41,
                1,
                PointerKind::Pen,
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                MouseButton::Left,
                50.0,
                50.0,
            ),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerMove {
                pointer,
                kind: PointerKind::Pen,
                x: 10.0,
                y: 12.0,
            }]
        );
        out.clear();
        state.apply(
            PointerStage::Leave,
            sample(41, 1, PointerKind::Pen, 0, MouseButton::Left, 0.0, 0.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerCancel {
                pointer,
                kind: PointerKind::Pen,
                x: 10.0,
                y: 12.0,
            }]
        );
        out.clear();
        state.apply(
            PointerStage::Leave,
            sample(41, 1, PointerKind::Pen, 0, MouseButton::Left, 0.0, 0.0),
            mods,
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn pen_contact_clears_hover_and_resumes_it_after_up_in_range() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();
        let pointer = PointerId::new(42);
        let hover = sample(
            42,
            1,
            PointerKind::Pen,
            POINTER_FLAG_INRANGE,
            MouseButton::Left,
            10.0,
            12.0,
        );

        state.apply(PointerStage::Enter, hover, mods, &mut out);
        out.clear();
        state.apply(
            PointerStage::Down,
            touched(42, 1, PointerKind::Pen, 11.0, 13.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![
                RawEvent::PointerCancel {
                    pointer,
                    kind: PointerKind::Pen,
                    x: 10.0,
                    y: 12.0,
                },
                RawEvent::PointerDown {
                    pointer,
                    kind: PointerKind::Pen,
                    x: 11.0,
                    y: 13.0,
                    button: MouseButton::Left,
                    mods,
                },
            ]
        );

        out.clear();
        state.apply(
            PointerStage::Up,
            sample(
                42,
                1,
                PointerKind::Pen,
                POINTER_FLAG_INRANGE,
                MouseButton::Left,
                14.0,
                16.0,
            ),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![
                RawEvent::PointerUp {
                    pointer,
                    kind: PointerKind::Pen,
                    x: 14.0,
                    y: 16.0,
                    button: MouseButton::Left,
                    mods,
                },
                RawEvent::PointerMove {
                    pointer,
                    kind: PointerKind::Pen,
                    x: 14.0,
                    y: 16.0,
                },
            ]
        );

        out.clear();
        state.apply(
            PointerStage::Leave,
            sample(42, 1, PointerKind::Pen, 0, MouseButton::Left, 0.0, 0.0),
            mods,
            &mut out,
        );
        assert_eq!(
            out,
            vec![RawEvent::PointerCancel {
                pointer,
                kind: PointerKind::Pen,
                x: 14.0,
                y: 16.0,
            }]
        );
    }

    #[test]
    fn touch_never_creates_hover_events() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        state.apply(
            PointerStage::Enter,
            sample(
                43,
                1,
                PointerKind::Touch,
                POINTER_FLAG_INRANGE,
                MouseButton::Left,
                10.0,
                10.0,
            ),
            Modifiers::default(),
            &mut out,
        );
        state.apply(
            PointerStage::Leave,
            sample(43, 1, PointerKind::Touch, 0, MouseButton::Left, 0.0, 0.0),
            Modifiers::default(),
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn cancel_source_and_cancel_all_emit_complete_ledger_sets() {
        let mut state = PointerInputState::default();
        let mut out = Vec::new();
        let mods = Modifiers::default();

        for (raw_id, source) in [(51, 1), (52, 2), (53, 2)] {
            state.apply(
                PointerStage::Down,
                touched(raw_id, source, PointerKind::Touch, raw_id as f32, 0.0),
                mods,
                &mut out,
            );
        }
        state.apply(
            PointerStage::Enter,
            sample(
                54,
                2,
                PointerKind::Pen,
                POINTER_FLAG_INRANGE,
                MouseButton::Left,
                54.0,
                5.0,
            ),
            mods,
            &mut out,
        );
        out.clear();

        state.cancel_source(2, &mut out);
        assert_eq!(
            out,
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(52),
                    kind: PointerKind::Touch,
                    x: 52.0,
                    y: 0.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(53),
                    kind: PointerKind::Touch,
                    x: 53.0,
                    y: 0.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(54),
                    kind: PointerKind::Pen,
                    x: 54.0,
                    y: 5.0,
                },
            ]
        );
        assert_eq!(state.active.len(), 1);
        out.clear();

        state.cancel_all(&mut out);
        assert_eq!(
            out,
            vec![RawEvent::PointerCancel {
                pointer: PointerId::new(51),
                kind: PointerKind::Touch,
                x: 51.0,
                y: 0.0,
            }]
        );
        assert!(state.active.is_empty());
        assert!(state.hover.is_empty());
    }

    #[test]
    fn cancel_helpers_append_exact_events_to_owner_queue() {
        let owner = 0x7A1D_0001usize as HWND;
        let source = 0x7A1D_0002usize as HWND;
        super::super::test_seed_shared(owner as isize);

        with_shared(owner, (), |shared| {
            let WindowShared {
                pointer_input,
                queue,
                ..
            } = shared;
            pointer_input.apply(
                PointerStage::Down,
                touched(61, source as isize, PointerKind::Touch, 10.0, 20.0),
                Modifiers::default(),
                queue,
            );
            pointer_input.apply(
                PointerStage::Enter,
                sample(
                    62,
                    source as isize,
                    PointerKind::Pen,
                    POINTER_FLAG_INRANGE,
                    MouseButton::Left,
                    30.0,
                    40.0,
                ),
                Modifiers::default(),
                queue,
            );
            queue.clear();
        });

        cancel_pointers_for_source(owner, source);
        let events = with_shared(owner, Vec::new(), |shared| {
            std::mem::take(&mut shared.queue)
        });
        assert_eq!(
            events,
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(61),
                    kind: PointerKind::Touch,
                    x: 10.0,
                    y: 20.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(62),
                    kind: PointerKind::Pen,
                    x: 30.0,
                    y: 40.0,
                },
            ]
        );

        super::super::test_drop_shared(owner as isize);
        assert!(!dispatch_message(owner, source, 0, 0));
        assert!(!dispatch_message(owner, source, WM_POINTERDOWN, 0));
    }
}
