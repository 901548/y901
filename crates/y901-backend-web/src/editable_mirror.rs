//! Experimental DOM Range adapter for the M5-B editable ARIA mirror.
//!
//! This module is deliberately narrow: one non-sensitive, single-line or
//! multiline `contenteditable` node owns browser focus and selection. It
//! converts flattened DOM text + `Selection` offsets to Y901's UTF-8 byte
//! contract and writes the widget snapshot back without touching the default
//! hidden-native IME proxy path.

use wasm_bindgen::{JsCast, JsValue};

use crate::bindings;
use crate::ime_binding::{
    self, byte_to_utf16_snapped, selection_from_dom_snapped, DomSelection, SelectionDirection,
    TextSelection,
};

/// Invisible caret anchor appended after a trailing `\n`.
///
/// Chromium normalizes a caret placed after a final line break back to before
/// that break, so the next typed character would land on the previous line.
/// A trailing format character keeps the caret after the newline; captures
/// remove the sentinel before handing text back to the widget. The companion
/// attribute distinguishes the generated trailing sentinel from a real
/// U+200B typed by the user.
const MIRROR_SENTINEL: char = '\u{200B}';
pub(crate) const TAIL_SENTINEL_ATTR: &str = "data-y901-tail-sentinel";

fn document() -> Option<bindings::Document> {
    bindings::global_window()?.document()
}

fn element_as_node(element: &bindings::Element) -> &bindings::Node {
    element.unchecked_ref()
}

fn clone_node(node: &bindings::Node) -> bindings::Node {
    let value: JsValue = <bindings::Node as AsRef<JsValue>>::as_ref(node).clone();
    value.unchecked_into()
}

/// Whether the focused mirror represents a multiline `TextArea`.
pub fn is_multiline(element: &bindings::Element) -> bool {
    element.get_attribute("aria-multiline").as_deref() == Some("true")
}

fn has_tail_sentinel(element: &bindings::Element) -> bool {
    is_multiline(element) && element.get_attribute(TAIL_SENTINEL_ATTR).as_deref() == Some("1")
}

fn mirror_text_from_raw(raw: &str, multiline: bool, tail_sentinel: bool) -> String {
    if multiline {
        let without_sentinel = if tail_sentinel {
            raw.strip_suffix(MIRROR_SENTINEL).unwrap_or(raw)
        } else {
            raw
        };
        ime_binding::normalize_mirror_multiline(without_sentinel)
    } else {
        ime_binding::normalize_mirror_single_line(raw)
    }
}

fn mirror_text(element: &bindings::Element) -> String {
    let raw = element.text_content().unwrap_or_default();
    mirror_text_from_raw(&raw, is_multiline(element), has_tail_sentinel(element))
}

fn dom_text_for(text: &str, multiline: bool) -> String {
    let mut dom_text = text.to_string();
    if multiline && text.ends_with('\n') {
        dom_text.push(MIRROR_SENTINEL);
    }
    dom_text
}

fn visible_utf16_offset(raw: &str, offset: u32, tail_sentinel: bool) -> usize {
    let visible_len = if tail_sentinel && raw.ends_with(MIRROR_SENTINEL) {
        ime_binding::utf16_len(raw).saturating_sub(1)
    } else {
        ime_binding::utf16_len(raw)
    };
    (offset as usize).min(visible_len)
}

fn set_tail_sentinel_attr(element: &bindings::Element, present: bool) {
    if present {
        if element.get_attribute(TAIL_SENTINEL_ATTR).as_deref() != Some("1") {
            element.set_attribute(TAIL_SENTINEL_ATTR, "1");
        }
    } else if element.get_attribute(TAIL_SENTINEL_ATTR).is_some() {
        element.remove_attribute(TAIL_SENTINEL_ATTR);
    }
}

fn flattened_offset(
    doc: &bindings::Document,
    element: &bindings::Element,
    node: &bindings::Node,
    offset: u32,
) -> Option<usize> {
    if !element.contains(node) {
        return None;
    }
    let range = doc.create_range();
    range.select_node_contents(element_as_node(element));
    range.set_end(node, offset);
    Some(ime_binding::utf16_len(&range.stringify()))
}

/// Read the current DOM selection as a normalized UTF-16 range.
///
/// Returns `None` when either endpoint is outside the editable mirror; a page
/// script or browser focus transition must not be interpreted as a Y901 edit.
pub fn read_selection(element: &bindings::Element) -> Option<DomSelection> {
    let doc = document()?;
    let selection = doc.get_selection()?;
    let anchor = selection.anchor_node()?;
    let focus = selection.focus_node()?;
    let raw = element.text_content().unwrap_or_default();
    let multiline = is_multiline(element);
    let tail_sentinel = multiline && has_tail_sentinel(element);
    let map_offset = |offset: usize| {
        if multiline {
            visible_utf16_offset(&raw, offset.min(u32::MAX as usize) as u32, tail_sentinel)
        } else {
            offset
        }
    };
    let anchor_offset = map_offset(flattened_offset(
        &doc,
        element,
        &anchor,
        selection.anchor_offset(),
    )?);
    let focus_offset = map_offset(flattened_offset(
        &doc,
        element,
        &focus,
        selection.focus_offset(),
    )?);
    let (start, end) = if anchor_offset <= focus_offset {
        (anchor_offset, focus_offset)
    } else {
        (focus_offset, anchor_offset)
    };
    let direction = if anchor_offset < focus_offset {
        SelectionDirection::Forward
    } else if anchor_offset > focus_offset {
        SelectionDirection::Backward
    } else {
        SelectionDirection::None
    };
    Some(DomSelection {
        start,
        end,
        direction,
    })
}

/// Capture the mirror's complete plain text and snapped byte selection.
///
/// Empty text is a valid edit (deleting the last character). If the browser
/// has no selection inside the mirror, the caret falls back to the end.
pub fn capture(element: &bindings::Element) -> (String, TextSelection) {
    let text = mirror_text(element);
    let selection = read_selection(element)
        .map(|dom| selection_from_dom_snapped(&text, dom))
        .unwrap_or_else(|| TextSelection::new(text.len(), text.len()));
    (text, selection)
}

fn selection_node(element: &bindings::Element, text: &str, dom_text: &str) -> bindings::Node {
    if text.is_empty() {
        return clone_node(element_as_node(element));
    }
    if let Some(first) = element.first_child() {
        if first.node_type() == 3 && first.next_sibling().is_none() {
            return first;
        }
    }
    // A browser may materialize `<br>`/block children even for plain typing.
    // Replacing with one text node restores the canonical mirror contract;
    // multiline mirrors render its `\n` through `white-space: pre-wrap`.
    element.set_text_content(dom_text);
    element
        .first_child()
        .unwrap_or_else(|| clone_node(element_as_node(element)))
}

/// Write a widget snapshot into the mirror and restore its UTF-16 selection.
///
/// The caller must have already paused the ARIA MutationObserver so these
/// programmatic writes are not mistaken for external DOM tampering.
pub fn sync_value_and_selection(
    element: &bindings::Element,
    text: &str,
    anchor: usize,
    cursor: usize,
) -> bool {
    let Some(doc) = document() else {
        return false;
    };
    let current = element.text_content().unwrap_or_default();
    let multiline = is_multiline(element);
    let tail_sentinel = multiline && text.ends_with('\n');
    let dom_text = dom_text_for(text, multiline);
    let mut changed = false;
    if current != dom_text {
        element.set_text_content(&dom_text);
        changed = true;
    }
    set_tail_sentinel_attr(element, tail_sentinel);
    let node = selection_node(element, text, &dom_text);
    let start = byte_to_utf16_snapped(text, anchor.min(cursor));
    let end = byte_to_utf16_snapped(text, anchor.max(cursor));
    let direction = if cursor < anchor {
        SelectionDirection::Backward
    } else if cursor > anchor {
        SelectionDirection::Forward
    } else {
        SelectionDirection::None
    };
    let desired = DomSelection {
        start,
        end,
        direction,
    };
    let current_selection =
        read_selection(element).map(|dom| selection_from_dom_snapped(text, dom));
    let desired_selection = selection_from_dom_snapped(text, desired);
    if current_selection != Some(desired_selection) {
        let Some(selection) = doc.get_selection() else {
            return changed;
        };
        let anchor_offset = if direction == SelectionDirection::Backward {
            end
        } else {
            start
        };
        let focus_offset = if direction == SelectionDirection::Backward {
            start
        } else {
            end
        };
        selection.set_base_and_extent(
            &node,
            anchor_offset.min(u32::MAX as usize) as u32,
            &node,
            focus_offset.min(u32::MAX as usize) as u32,
        );
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_and_reversed_dom_selections_keep_byte_contract() {
        let text = "ab你";
        let forward = DomSelection {
            start: 1,
            end: 3,
            direction: SelectionDirection::Forward,
        };
        assert_eq!(
            selection_from_dom_snapped(text, forward),
            TextSelection::new(1, 5)
        );
        let backward = DomSelection {
            start: 1,
            end: 3,
            direction: SelectionDirection::Backward,
        };
        assert_eq!(
            selection_from_dom_snapped(text, backward),
            TextSelection::new(5, 1)
        );
        let collapsed = DomSelection {
            start: 3,
            end: 3,
            direction: SelectionDirection::None,
        };
        assert_eq!(
            selection_from_dom_snapped(text, collapsed),
            TextSelection::new(5, 5)
        );
    }

    #[test]
    fn multiline_sentinel_keeps_trailing_newline_caret_stable() {
        assert_eq!(dom_text_for("a\n", true), "a\n\u{200B}");
        assert_eq!(dom_text_for("a\n\n", true), "a\n\n\u{200B}");
        assert_eq!(dom_text_for("a", true), "a");
        assert_eq!(dom_text_for("a\n", false), "a\n");
        assert_eq!(visible_utf16_offset("a\n\u{200B}", 0, true), 0);
        assert_eq!(visible_utf16_offset("a\n\u{200B}", 2, true), 2);
        assert_eq!(visible_utf16_offset("a\n\u{200B}", 3, true), 2);
        assert_eq!(visible_utf16_offset("😀\u{200B}", 2, true), 2);
        assert_eq!(visible_utf16_offset("😀\u{200B}", 3, true), 2);
    }

    #[test]
    fn only_the_marked_trailing_sentinel_is_removed() {
        assert_eq!(
            mirror_text_from_raw("a\u{200B}b\n\u{200B}", true, true),
            "a\u{200B}b\n"
        );
        assert_eq!(
            mirror_text_from_raw("a\u{200B}b\u{200B}", true, false),
            "a\u{200B}b\u{200B}"
        );
        assert_eq!(
            mirror_text_from_raw("a\n\u{200B}\u{200B}", true, true),
            "a\n\u{200B}"
        );
        assert_eq!(
            mirror_text_from_raw("a\u{200B}b\n\u{200B}", true, false),
            "a\u{200B}b\n\u{200B}"
        );
        assert_eq!(visible_utf16_offset("a\u{200B}b\n\u{200B}", 4, true), 4);
        assert_eq!(visible_utf16_offset("a\u{200B}b\n\u{200B}", 5, true), 4);
        assert_eq!(visible_utf16_offset("a\u{200B}b\u{200B}", 4, false), 4);
    }
}
