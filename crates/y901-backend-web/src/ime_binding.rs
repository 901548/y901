//! **Pure Web IME binding contracts (M5 Phase B1/B2 wiring).**
//!
//! This module deliberately owns **no DOM and no runtime state**. It is the
//! small, testable contract shared by the Web IME binding and the existing
//! focus/IME bridge:
//!
//! - a proxy kind decides whether the native surface is an `<input>`, a
//!   `<textarea>`, or a password `<input>`;
//! - DOM UTF-16 offsets are converted to UTF-8 byte offsets and snapped to
//!   Y901's grapheme cluster boundaries;
//! - selection and composition/epoch/echo state are represented without
//!   touching `aria.rs` or the browser listeners.
//!
//! **Wiring status:** B1 (single-line `TextInput`) and B2 (multiline
//! `TextArea`) are wired into `lib.rs`. Both default proxies mirror the full
//! value and UTF-16 selection; `ProxyKind` and the UTF-16/snapped-selection
//! helpers below are on the production path. The experimental
//! `web-editable-mirror` feature adds `ProxyKind::Mirror` for one non-sensitive
//! single-line or multiline control, while sensitive and incompatible focus
//! always fall back to the hidden native proxies. The `ImeBindingState`
//! owner/epoch/echo state machine remains a separately tested contract:
//! browser listeners still use the bridge's own focus/commit bookkeeping, so
//! do not treat every type in this module as an active routing gate.
//! Historical real-browser coverage lived in the archived `v0.14.0` smoke scripts (`ime` and
//! `textarea` probes) and `scripts/web-editable-smoke.ps1`.

use y901_ui::cluster;
use y901_ui::{TextBuffer, TextStoreCapabilities, TextStoreDeleteRequest, TextStoreSnapshot};

/// The native element kind used by the hidden IME proxy.
///
/// The native proxy is visually hidden but remains focusable and owns browser
/// focus and IME by default. With `web-editable-mirror`, one eligible
/// non-sensitive single-line or multiline mirror may own focus instead; the
/// native proxies are then hidden and cleared. Other controls keep the native
/// path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    /// Single-line, non-sensitive text.
    Input,
    /// Multi-line, non-sensitive text.
    TextArea,
    /// Single-line sensitive text.
    Password,
    /// Experimental `contenteditable` ARIA mirror for one non-sensitive,
    /// single-line or multiline text control.
    Mirror,
}

impl ProxyKind {
    /// Whether the proxy can contain newline characters.
    pub fn accepts_newlines(self) -> bool {
        matches!(self, Self::TextArea)
    }

    /// Whether the proxy represents a sensitive value.
    pub fn is_sensitive(self) -> bool {
        matches!(self, Self::Password)
    }

    /// Whether the native surface is a `<textarea>`.
    pub fn is_multiline(self) -> bool {
        matches!(self, Self::TextArea)
    }

    /// Whether this is the experimental editable ARIA mirror rather than a
    /// native hidden `<input>` / `<textarea>` proxy.
    pub fn is_mirror(self) -> bool {
        matches!(self, Self::Mirror)
    }
}

/// Capabilities claimed by the Web hidden-proxy `beforeinput` delete path.
///
/// The Web proxy exposes a bounded read-only snapshot and executes deletion
/// through the widget's controlled `TextStoreDeleteRequest` transaction.
pub(crate) fn web_delete_capabilities() -> TextStoreCapabilities {
    TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true)
}

/// Browser `beforeinput` delete intents that the Web proxy understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowserDeleteKind {
    /// `deleteContentBackward`: delete the previous grapheme cluster.
    ContentBackward,
    /// `deleteContentForward`: delete the next grapheme cluster.
    ContentForward,
    /// `deleteWordBackward`: delete the previous word run.
    WordBackward,
    /// `deleteWordForward`: delete the next word run.
    WordForward,
    /// `deleteSoftLineBackward`: delete to the start of the line. Only mapped
    /// for single-line proxies where the whole value is one visual line.
    SoftLineBackward,
}

/// Map a DOM `InputEvent.inputType` to a supported delete intent.
///
/// Unknown or non-text input types return `None` so the caller leaves the
/// browser default behavior untouched.
pub(crate) fn browser_delete_kind(input_type: &str) -> Option<BrowserDeleteKind> {
    match input_type {
        "deleteContentBackward" => Some(BrowserDeleteKind::ContentBackward),
        "deleteContentForward" => Some(BrowserDeleteKind::ContentForward),
        "deleteWordBackward" => Some(BrowserDeleteKind::WordBackward),
        "deleteWordForward" => Some(BrowserDeleteKind::WordForward),
        "deleteSoftLineBackward" => Some(BrowserDeleteKind::SoftLineBackward),
        _ => None,
    }
}

/// Gate the Web proxy `beforeinput` delete path before any DOM/snapshot work.
///
/// The path is only eligible for an active, non-sensitive, non-composing
/// native full-value proxy whose focused widget kind still matches the active
/// DOM proxy and has no unapplied full-value edit pending.
#[allow(clippy::too_many_arguments)]
pub(crate) fn proxy_delete_is_eligible(
    active_kind: Option<ProxyKind>,
    focused_kind: ProxyKind,
    composing: bool,
    value_proxy: bool,
    sensitive: bool,
    pending_edit: bool,
) -> bool {
    if composing || sensitive || pending_edit || !value_proxy {
        return false;
    }
    if !matches!(active_kind, Some(ProxyKind::Input | ProxyKind::TextArea)) {
        return false;
    }
    active_kind == Some(focused_kind) && !focused_kind.is_sensitive() && !focused_kind.is_mirror()
}

fn word_left_target(text: &str, cursor: usize) -> Option<usize> {
    let mut buffer = TextBuffer::from_text(text);
    buffer.set_cursor(cursor);
    if buffer.cursor() != cursor || !buffer.move_word_left(false) {
        return None;
    }
    let target = buffer.cursor();
    (target < cursor).then_some(target)
}

fn word_right_target(text: &str, cursor: usize) -> Option<usize> {
    let mut buffer = TextBuffer::from_text(text);
    buffer.set_cursor(cursor);
    if buffer.cursor() != cursor || !buffer.move_word_right(false) {
        return None;
    }
    let target = buffer.cursor();
    (target > cursor).then_some(target)
}

/// Validate a focused `TextStoreSnapshot` and map one browser delete intent to
/// a controlled [`TextStoreDeleteRequest`].
///
/// Every input is checked fail-closed:
/// - only `TextInput`/`TextArea` proxies are accepted (no password/mirror);
/// - `document` must be the exact full proxy value matching the snapshot
///   length and bounded window text;
/// - the DOM selection must be collapsed, exact (no mid-surrogate or
///   mid-grapheme caret), and equal to the snapshot cursor;
/// - the deletion range is computed inside the bounded window with UAX #29
///   grapheme/word boundaries and must not cross an unverified window edge;
/// - `TextStoreDeleteRequest::from_wayland` performs the final revision,
///   epoch, editable, capability, window and grapheme-boundary checks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_browser_delete(
    snapshot: &TextStoreSnapshot,
    document: &str,
    proxy_kind: ProxyKind,
    epoch: u64,
    input_type: &str,
    dom_start_utf16: usize,
    dom_end_utf16: usize,
    dom_direction: SelectionDirection,
) -> Option<TextStoreDeleteRequest> {
    let kind = browser_delete_kind(input_type)?;
    if !matches!(proxy_kind, ProxyKind::Input | ProxyKind::TextArea) {
        return None;
    }
    let capabilities = snapshot.capabilities();
    if !snapshot.is_editable()
        || !capabilities.surrounding_text
        || !capabilities.delete_surrounding_text
        || !snapshot.selection().is_collapsed()
    {
        return None;
    }
    if document.len() != snapshot.document_len() {
        return None;
    }
    let window_start = snapshot.window_start();
    let window_end = snapshot.window_end();
    let window_text = snapshot.text();
    if document.get(window_start..window_end) != Some(window_text) {
        return None;
    }

    if dom_start_utf16 != dom_end_utf16 {
        return None;
    }
    let dom = DomSelection {
        start: dom_start_utf16,
        end: dom_end_utf16,
        direction: dom_direction,
    };
    let selection = selection_from_dom(document, dom).ok()?;
    if selection.anchor() != selection.cursor() {
        return None;
    }
    let cursor = selection.cursor();
    if cursor != snapshot.selection().cursor() {
        return None;
    }
    if byte_to_utf16(document, cursor).ok()? != dom_start_utf16 {
        return None;
    }

    let local_cursor = cursor.checked_sub(window_start)?;
    if local_cursor > window_text.len()
        || !window_text.is_char_boundary(local_cursor)
        || cluster::snap(window_text, local_cursor) != local_cursor
    {
        return None;
    }

    let (local_start, local_end) = match kind {
        BrowserDeleteKind::ContentBackward => (
            cluster::prev_boundary(window_text, local_cursor)?,
            local_cursor,
        ),
        BrowserDeleteKind::ContentForward => (
            local_cursor,
            cluster::next_boundary(window_text, local_cursor)?,
        ),
        BrowserDeleteKind::WordBackward => {
            let target = word_left_target(window_text, local_cursor)?;
            if target == 0 && window_start > 0 {
                return None;
            }
            (target, local_cursor)
        }
        BrowserDeleteKind::WordForward => {
            let target = word_right_target(window_text, local_cursor)?;
            if target == window_text.len() && window_end < snapshot.document_len() {
                return None;
            }
            (local_cursor, target)
        }
        BrowserDeleteKind::SoftLineBackward => {
            if proxy_kind != ProxyKind::Input {
                return None;
            }
            let buffer = TextBuffer::from_text(window_text);
            let target = buffer.line_start(local_cursor);
            if target == 0 && window_start > 0 {
                return None;
            }
            (target, local_cursor)
        }
    };
    if local_start >= local_end {
        return None;
    }

    let start = window_start.checked_add(local_start)?;
    let end = window_start.checked_add(local_end)?;
    let (before, after) = if end == cursor && start < cursor {
        (cursor.checked_sub(start)?, 0usize)
    } else if start == cursor && end > cursor {
        (0usize, end.checked_sub(cursor)?)
    } else {
        return None;
    };
    let before = u32::try_from(before).ok()?;
    let after = u32::try_from(after).ok()?;
    TextStoreDeleteRequest::from_wayland(snapshot, epoch, before, after)
}

/// Normalize DOM text from a single-line editable mirror.
///
/// `contenteditable` browsers may materialize line breaks as `<br>` or block
/// children even when the source is logically single-line. The mirror contract
/// is plain text only, so CR/LF and Unicode line separators become one space.
/// The widget remains the authority on the resulting text and selection.
pub fn normalize_mirror_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if matches!(ch, '\r' | '\n' | '\u{2028}' | '\u{2029}') {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Normalize DOM text from a multiline editable mirror.
///
/// `contenteditable="plaintext-only"` keeps hard line breaks as `\n` when the
/// mirror uses `white-space: pre-wrap`. Browsers may still canonicalize
/// CRLF/CR or Unicode line separators, so every hard break is folded to `\n`;
/// empty lines and a trailing newline are preserved.
pub fn normalize_mirror_multiline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\u{2028}' | '\u{2029}' => out.push('\n'),
            _ => out.push(ch),
        }
    }
    out
}

/// Error returned when a DOM UTF-16 offset cannot be mapped to a byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Utf16OffsetError {
    /// The offset is beyond the string's UTF-16 length.
    OutOfRange {
        /// The rejected UTF-16 offset.
        offset: usize,
        /// The text length in UTF-16 code units.
        len: usize,
    },
    /// The offset points into the second code unit of a surrogate pair.
    InsideSurrogatePair {
        /// The UTF-16 offset that landed inside a surrogate pair.
        offset: usize,
    },
    /// A DOM selection was supplied with `start > end`.
    InvalidRange {
        /// The supplied selection start.
        start: usize,
        /// The supplied selection end.
        end: usize,
    },
}

/// Error returned when a byte offset cannot be mapped to a DOM UTF-16 offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteOffsetError {
    /// The byte offset is beyond the string's byte length.
    OutOfRange {
        /// The rejected byte offset.
        offset: usize,
        /// The text length in bytes.
        len: usize,
    },
    /// The byte offset lands in the middle of a UTF-8 code point.
    NotCharBoundary {
        /// The byte offset that is not a UTF-8 character boundary.
        offset: usize,
    },
}

/// Number of UTF-16 code units in `text`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn exact_utf16_to_byte(text: &str, offset: usize) -> Result<usize, Utf16OffsetError> {
    let len = utf16_len(text);
    if offset > len {
        return Err(Utf16OffsetError::OutOfRange { offset, len });
    }

    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if offset == units {
            return Ok(byte);
        }
        let next = units + ch.len_utf16();
        if offset < next {
            return Err(Utf16OffsetError::InsideSurrogatePair { offset });
        }
        units = next;
    }
    Ok(text.len())
}

/// Convert a valid DOM UTF-16 offset to a byte offset and snap it to a
/// Y901 grapheme cluster boundary.
///
/// Offsets inside a surrogate pair are rejected. A valid code-point boundary
/// inside a larger grapheme cluster is snapped to the cluster start, because
/// text editing and selection must never split the cluster.
pub fn utf16_to_byte(text: &str, offset: usize) -> Result<usize, Utf16OffsetError> {
    let byte = exact_utf16_to_byte(text, offset)?;
    Ok(cluster::snap(text, byte))
}

/// Best-effort DOM conversion for browser events that may provide an offset
/// inside a surrogate pair.
///
/// The offset is clamped to the text length, an offset inside a surrogate
/// pair is moved back to that code point's start, and the result is snapped to
/// a grapheme cluster boundary. Use [`utf16_to_byte`] when invalid DOM input
/// must be rejected instead of normalized.
pub fn utf16_to_byte_snapped(text: &str, offset: usize) -> usize {
    let len = utf16_len(text);
    let offset = offset.min(len);
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if offset <= units {
            return cluster::snap(text, byte);
        }
        let next = units + ch.len_utf16();
        if offset < next {
            return cluster::snap(text, byte);
        }
        units = next;
    }
    text.len()
}

fn exact_byte_to_utf16(text: &str, byte: usize) -> Result<usize, ByteOffsetError> {
    if byte > text.len() {
        return Err(ByteOffsetError::OutOfRange {
            offset: byte,
            len: text.len(),
        });
    }
    if !text.is_char_boundary(byte) {
        return Err(ByteOffsetError::NotCharBoundary { offset: byte });
    }
    Ok(text[..byte].encode_utf16().count())
}

/// Convert a byte offset to a DOM UTF-16 offset and snap it to a grapheme
/// cluster boundary.
///
/// Non-UTF-8-boundary input is rejected. A valid byte boundary inside a
/// larger grapheme cluster is snapped to the cluster start.
pub fn byte_to_utf16(text: &str, byte: usize) -> Result<usize, ByteOffsetError> {
    exact_byte_to_utf16(text, byte)?;
    let snapped = cluster::snap(text, byte);
    Ok(text[..snapped].encode_utf16().count())
}

/// Best-effort byte-to-DOM conversion: clamp, move to a UTF-8 boundary, then
/// snap to a grapheme cluster boundary.
pub fn byte_to_utf16_snapped(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    let snapped = cluster::snap(text, byte);
    text[..snapped].encode_utf16().count()
}

/// Direction of a DOM/native text selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionDirection {
    /// No non-empty selection.
    None,
    /// The cursor is after the anchor.
    Forward,
    /// The cursor is before the anchor.
    Backward,
}

impl SelectionDirection {
    /// DOM `selectionDirection` 字符串表示。
    pub const fn as_dom_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Forward => "forward",
            Self::Backward => "backward",
        }
    }

    /// 解析 DOM `selectionDirection`；未知字符串按无方向处理。
    pub fn from_dom(value: &str) -> Self {
        match value {
            "forward" => Self::Forward,
            "backward" => Self::Backward,
            _ => Self::None,
        }
    }
}

/// A DOM selection expressed in raw UTF-16 code-unit offsets.
///
/// `start` and `end` are normalized (`start <= end`); `direction` preserves
/// which endpoint is the active cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomSelection {
    /// The UTF-16 offset of the earlier selection endpoint.
    pub start: usize,
    /// The UTF-16 offset of the later selection endpoint.
    pub end: usize,
    /// Which endpoint is the active cursor.
    pub direction: SelectionDirection,
}

/// A text selection expressed as UTF-8 byte offsets.
///
/// `anchor` is the fixed endpoint and `cursor` is the active endpoint, matching
/// `TextBuffer::anchor()` and `TextBuffer::cursor()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    anchor: usize,
    cursor: usize,
}

impl TextSelection {
    /// Construct a selection from byte offsets.
    pub const fn new(anchor: usize, cursor: usize) -> Self {
        Self { anchor, cursor }
    }

    /// Fixed endpoint in bytes.
    pub const fn anchor(self) -> usize {
        self.anchor
    }

    /// Active endpoint in bytes.
    pub const fn cursor(self) -> usize {
        self.cursor
    }

    /// Normalized start endpoint in bytes.
    pub fn start(self) -> usize {
        self.anchor.min(self.cursor)
    }

    /// Normalized end endpoint in bytes.
    pub fn end(self) -> usize {
        self.anchor.max(self.cursor)
    }

    /// Whether the active endpoint is before the anchor.
    pub fn is_reversed(self) -> bool {
        self.cursor < self.anchor
    }

    /// DOM-like direction derived from the two byte endpoints.
    pub fn direction(self) -> SelectionDirection {
        use std::cmp::Ordering;
        match self.cursor.cmp(&self.anchor) {
            Ordering::Less => SelectionDirection::Backward,
            Ordering::Equal => SelectionDirection::None,
            Ordering::Greater => SelectionDirection::Forward,
        }
    }

    /// Convert normalized DOM offsets and direction into byte offsets.
    pub fn from_dom(text: &str, dom: DomSelection) -> Result<Self, Utf16OffsetError> {
        if dom.start > dom.end {
            return Err(Utf16OffsetError::InvalidRange {
                start: dom.start,
                end: dom.end,
            });
        }
        let start = utf16_to_byte(text, dom.start)?;
        let end = utf16_to_byte(text, dom.end)?;
        Ok(match dom.direction {
            SelectionDirection::Backward => Self::new(end, start),
            SelectionDirection::Forward | SelectionDirection::None => Self::new(start, end),
        })
    }

    /// Convert byte offsets into normalized DOM offsets and direction.
    pub fn to_dom(self, text: &str) -> Result<DomSelection, ByteOffsetError> {
        Ok(DomSelection {
            start: byte_to_utf16(text, self.start())?,
            end: byte_to_utf16(text, self.end())?,
            direction: self.direction(),
        })
    }
}

/// Convert a DOM selection into a byte-based text selection.
pub fn selection_from_dom(
    text: &str,
    dom: DomSelection,
) -> Result<TextSelection, Utf16OffsetError> {
    TextSelection::from_dom(text, dom)
}

/// Best-effort DOM selection conversion for browser events that may contain
/// surrogate-half offsets.
///
/// Invalid offsets are clamped and snapped to grapheme cluster boundaries,
/// then `direction` decides which endpoint becomes the active cursor.
pub fn selection_from_dom_snapped(text: &str, dom: DomSelection) -> TextSelection {
    let (start, end) = if dom.start <= dom.end {
        (dom.start, dom.end)
    } else {
        (dom.end, dom.start)
    };
    let start = utf16_to_byte_snapped(text, start);
    let end = utf16_to_byte_snapped(text, end);
    match dom.direction {
        SelectionDirection::Backward => TextSelection::new(end, start),
        SelectionDirection::Forward | SelectionDirection::None => TextSelection::new(start, end),
    }
}

/// Convert a byte-based text selection into a DOM selection.
pub fn selection_to_dom(
    text: &str,
    selection: TextSelection,
) -> Result<DomSelection, ByteOffsetError> {
    selection.to_dom(text)
}

/// Token used to suppress the one `input` echo that some browsers emit after
/// `compositionend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EchoToken(u64);

impl EchoToken {
    /// Raw token value, useful for diagnostics.
    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Result of feeding an `input` event into [`ImeBindingState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDisposition {
    /// Stale owner/epoch, or an input event observed while composing.
    Discard,
    /// A real input edit that should be applied once.
    Apply,
    /// The duplicate `input` echo emitted after a composition commit.
    SuppressEcho,
}

#[derive(Debug, Clone)]
struct PendingEcho {
    token: EchoToken,
    text: String,
}

/// Pure composition/epoch/echo state for one IME binding.
///
/// The owner and epoch gate every event. Binding a new owner, renewing the
/// epoch, or clearing the binding drops all transient composition state. A
/// successful `compositionend` creates a token whose matching `input` echo is
/// suppressed exactly once.
#[derive(Debug, Clone, Default)]
pub struct ImeBindingState {
    owner: Option<String>,
    epoch: u64,
    composing: bool,
    pending_echo: Option<PendingEcho>,
    next_echo: u64,
}

impl ImeBindingState {
    /// Create an unbound state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind to a new owner and return the new epoch.
    pub fn bind(&mut self, owner: impl Into<String>) -> u64 {
        self.owner = Some(owner.into());
        self.reset_transient();
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }

    /// Renew the epoch for the current owner and clear transient state.
    pub fn renew_epoch(&mut self) -> u64 {
        self.reset_transient();
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }

    /// Clear the owner, advance the epoch, and drop transient state.
    pub fn clear(&mut self) {
        self.owner = None;
        self.reset_transient();
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Current owner, if bound.
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Current binding epoch.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether a composition is currently active.
    pub fn composing(&self) -> bool {
        self.composing
    }

    /// Pending echo token, if a commit is waiting for its browser echo.
    pub fn pending_echo(&self) -> Option<EchoToken> {
        self.pending_echo.as_ref().map(|echo| echo.token)
    }

    /// Whether an event belongs to the current owner and epoch.
    pub fn is_active(&self, owner: &str, epoch: u64) -> bool {
        self.owner.as_deref() == Some(owner) && self.epoch == epoch
    }

    /// Begin composition. Returns `false` for stale events or an already
    /// active composition.
    pub fn composition_start(&mut self, owner: &str, epoch: u64) -> bool {
        if !self.is_active(owner, epoch) || self.composing {
            return false;
        }
        self.pending_echo = None;
        self.composing = true;
        true
    }

    /// Record a composition update. The caller can use the same `data` for
    /// `UiEvent::Compose`; this state machine only gates whether it is current.
    pub fn composition_update(&self, owner: &str, epoch: u64) -> bool {
        self.is_active(owner, epoch) && self.composing
    }

    /// Finish composition and return the token for the single commit.
    ///
    /// A second call without an intervening `composition_start` returns
    /// `None`, which makes `compositionend` idempotent. Empty commits do not
    /// create an echo token.
    pub fn composition_end(&mut self, owner: &str, epoch: u64, text: &str) -> Option<EchoToken> {
        if !self.is_active(owner, epoch) || !self.composing {
            return None;
        }
        self.composing = false;
        if text.is_empty() {
            self.pending_echo = None;
            return None;
        }
        self.next_echo = self.next_echo.wrapping_add(1);
        let token = EchoToken(self.next_echo);
        self.pending_echo = Some(PendingEcho {
            token,
            text: text.to_string(),
        });
        Some(token)
    }

    /// Feed a non-composition user keydown.
    ///
    /// A new physical key cancels a pending commit echo so a later real input
    /// with the same text is not swallowed.
    pub fn keydown(&mut self, owner: &str, epoch: u64) -> bool {
        if !self.is_active(owner, epoch) {
            return false;
        }
        self.pending_echo = None;
        true
    }

    /// Feed an `input` event.
    pub fn input(
        &mut self,
        owner: &str,
        epoch: u64,
        text: &str,
        is_composing: bool,
    ) -> InputDisposition {
        if !self.is_active(owner, epoch) || self.composing || is_composing {
            return InputDisposition::Discard;
        }
        if let Some(pending) = self.pending_echo.take() {
            if pending.text == text {
                return InputDisposition::SuppressEcho;
            }
        }
        InputDisposition::Apply
    }

    /// Blur cancels composition and any pending echo without committing text.
    pub fn blur(&mut self) {
        self.reset_transient();
    }

    fn reset_transient(&mut self) {
        self.composing = false;
        self.pending_echo = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_kinds_encode_native_surface_contract() {
        assert!(!ProxyKind::Input.accepts_newlines());
        assert!(!ProxyKind::Input.is_multiline());
        assert!(!ProxyKind::Input.is_sensitive());
        assert!(!ProxyKind::Input.is_mirror());

        assert!(ProxyKind::TextArea.accepts_newlines());
        assert!(ProxyKind::TextArea.is_multiline());
        assert!(!ProxyKind::TextArea.is_sensitive());
        assert!(!ProxyKind::TextArea.is_mirror());

        assert!(!ProxyKind::Password.accepts_newlines());
        assert!(!ProxyKind::Password.is_multiline());
        assert!(ProxyKind::Password.is_sensitive());
        assert!(!ProxyKind::Password.is_mirror());

        assert!(!ProxyKind::Mirror.accepts_newlines());
        assert!(!ProxyKind::Mirror.is_multiline());
        assert!(!ProxyKind::Mirror.is_sensitive());
        assert!(ProxyKind::Mirror.is_mirror());
    }

    #[test]
    fn mirror_single_line_normalization_collapses_dom_line_breaks() {
        assert_eq!(super::normalize_mirror_single_line("abc"), "abc");
        assert_eq!(
            super::normalize_mirror_single_line("a\r\nb\nc\u{2028}d\u{2029}e"),
            "a b c d e"
        );
        assert_eq!(super::normalize_mirror_single_line("\r\nabc"), "abc");
        assert_eq!(super::normalize_mirror_single_line("abc\r\n"), "abc");
        assert_eq!(super::normalize_mirror_single_line("a\n\nb"), "a b");
        assert_eq!(super::normalize_mirror_single_line(""), "");
    }

    #[test]
    fn mirror_multiline_normalization_preserves_hard_breaks_and_empty_lines() {
        assert_eq!(super::normalize_mirror_multiline("abc"), "abc");
        assert_eq!(
            super::normalize_mirror_multiline("a\r\nb\rc\u{2028}d\u{2029}e"),
            "a\nb\nc\nd\ne"
        );
        assert_eq!(super::normalize_mirror_multiline("a\n\nb\n"), "a\n\nb\n");
        assert_eq!(super::normalize_mirror_multiline("\r\n"), "\n");
        assert_eq!(super::normalize_mirror_multiline(""), "");
    }

    #[test]
    fn utf16_offsets_reject_surrogate_halves_and_snap_clusters() {
        let text = "👩🏽‍💻";
        let total = utf16_len(text);
        assert_eq!(total, 7);
        assert_eq!(utf16_to_byte(text, 0), Ok(0));
        assert_eq!(utf16_to_byte(text, total), Ok(text.len()));

        // A valid code-unit boundary inside the emoji cluster is snapped to
        // the cluster start rather than splitting the skin tone or ZWJ.
        assert_eq!(utf16_to_byte(text, 2), Ok(0));
        assert_eq!(utf16_to_byte(text, 5), Ok(0));

        assert_eq!(
            utf16_to_byte(text, 1),
            Err(Utf16OffsetError::InsideSurrogatePair { offset: 1 })
        );
        assert_eq!(
            utf16_to_byte(text, total + 1),
            Err(Utf16OffsetError::OutOfRange {
                offset: total + 1,
                len: total
            })
        );
        assert_eq!(utf16_to_byte_snapped(text, 1), 0);
        assert_eq!(utf16_to_byte_snapped(text, total + 99), text.len());
    }

    #[test]
    fn regional_indicator_and_combining_boundaries_round_trip() {
        let flag = "🇨🇳";
        assert_eq!(utf16_len(flag), 4);
        assert_eq!(utf16_to_byte(flag, 0), Ok(0));
        assert_eq!(utf16_to_byte(flag, 2), Ok(0));
        assert_eq!(utf16_to_byte(flag, 4), Ok(flag.len()));
        assert_eq!(byte_to_utf16(flag, 0), Ok(0));
        assert_eq!(byte_to_utf16(flag, flag.len() / 2), Ok(0));
        assert_eq!(byte_to_utf16(flag, flag.len()), Ok(4));

        let combining = "e\u{0301}x";
        assert_eq!(utf16_to_byte(combining, 1), Ok(0));
        assert_eq!(utf16_to_byte(combining, 2), Ok(3));
        assert_eq!(byte_to_utf16(combining, 3), Ok(2));
        assert_eq!(byte_to_utf16_snapped(combining, 1), 0);
    }

    #[test]
    fn backward_selection_round_trips_with_direction() {
        let text = "a🇨🇳b";
        let dom = DomSelection {
            start: 1,
            end: 5,
            direction: SelectionDirection::Backward,
        };
        let selection = selection_from_dom(text, dom).expect("valid selection");
        assert_eq!(selection.anchor(), 9);
        assert_eq!(selection.cursor(), 1);
        assert!(selection.is_reversed());
        assert_eq!(selection.start(), 1);
        assert_eq!(selection.end(), 9);
        assert_eq!(selection_to_dom(text, selection), Ok(dom));

        let forward = TextSelection::new(1, 9);
        let forward_dom = DomSelection {
            start: 1,
            end: 5,
            direction: SelectionDirection::Forward,
        };
        assert_eq!(forward.direction(), SelectionDirection::Forward);
        assert_eq!(selection_to_dom(text, forward), Ok(forward_dom));
        assert_eq!(selection_from_dom(text, forward_dom), Ok(forward));
    }

    #[test]
    fn selection_rejects_bad_dom_ranges_and_byte_offsets() {
        let text = "a👩🏽‍💻b";
        let dom = DomSelection {
            start: 2,
            end: 1,
            direction: SelectionDirection::Forward,
        };
        assert_eq!(
            selection_from_dom(text, dom),
            Err(Utf16OffsetError::InvalidRange { start: 2, end: 1 })
        );
        assert_eq!(
            byte_to_utf16(text, text.len() + 1),
            Err(ByteOffsetError::OutOfRange {
                offset: text.len() + 1,
                len: text.len()
            })
        );
        let mid = text.find('👩').expect("emoji") + 1;
        assert_eq!(
            byte_to_utf16(text, mid),
            Err(ByteOffsetError::NotCharBoundary { offset: mid })
        );
    }

    #[test]
    fn snapped_selection_clamps_surrogates_and_preserves_direction() {
        let text = "a👩🏽‍💻b";
        let dom = DomSelection {
            start: 2,
            end: 9,
            direction: SelectionDirection::Backward,
        };
        let selection = selection_from_dom_snapped(text, dom);
        assert_eq!(selection.start(), 1);
        assert_eq!(selection.end(), text.len());
        assert_eq!(selection.anchor(), text.len());
        assert_eq!(selection.cursor(), 1);

        let broken = DomSelection {
            start: 9,
            end: 2,
            direction: SelectionDirection::Forward,
        };
        let selection = selection_from_dom_snapped(text, broken);
        assert_eq!(selection.anchor(), 1);
        assert_eq!(selection.cursor(), text.len());
        assert_eq!(
            SelectionDirection::from_dom("backward"),
            SelectionDirection::Backward
        );
        assert_eq!(
            SelectionDirection::from_dom("forward"),
            SelectionDirection::Forward
        );
        assert_eq!(SelectionDirection::from_dom(""), SelectionDirection::None);
        assert_eq!(SelectionDirection::Forward.as_dom_str(), "forward");
    }

    #[test]
    fn composition_commit_suppresses_one_echo_and_ignores_composing_input() {
        let mut state = ImeBindingState::new();
        let epoch = state.bind("field-a");
        assert!(state.composition_start("field-a", epoch));
        assert!(state.composition_update("field-a", epoch));
        assert_eq!(
            state.input("field-a", epoch, "ni", true),
            InputDisposition::Discard
        );

        let token = state
            .composition_end("field-a", epoch, "你")
            .expect("commit token");
        assert_eq!(state.pending_echo(), Some(token));
        assert_eq!(
            state.input("field-a", epoch, "你", false),
            InputDisposition::SuppressEcho
        );
        assert_eq!(
            state.input("field-a", epoch, "你", false),
            InputDisposition::Apply
        );
        assert_eq!(state.composition_end("field-a", epoch, "你"), None);
    }

    #[test]
    fn keydown_clears_echo_and_blur_cancels_transient_state() {
        let mut state = ImeBindingState::new();
        let epoch = state.bind("field-a");
        assert!(state.composition_start("field-a", epoch));
        assert!(state.composition_end("field-a", epoch, "你").is_some());
        assert!(state.keydown("field-a", epoch));
        assert_eq!(state.pending_echo(), None);
        assert_eq!(
            state.input("field-a", epoch, "你", false),
            InputDisposition::Apply
        );

        assert!(state.composition_start("field-a", epoch));
        state.blur();
        assert!(!state.composing());
        assert_eq!(state.pending_echo(), None);
        assert_eq!(state.composition_end("field-a", epoch, "你"), None);
    }

    #[test]
    fn owner_and_epoch_changes_clear_stale_state() {
        let mut state = ImeBindingState::new();
        let epoch_a = state.bind("field-a");
        assert!(state.composition_start("field-a", epoch_a));
        assert!(state.composition_end("field-a", epoch_a, "你").is_some());

        let epoch_b = state.bind("field-b");
        assert_ne!(epoch_a, epoch_b);
        assert_eq!(state.owner(), Some("field-b"));
        assert_eq!(state.pending_echo(), None);
        assert!(!state.composition_start("field-a", epoch_a));
        assert_eq!(
            state.input("field-a", epoch_a, "旧", false),
            InputDisposition::Discard
        );

        let epoch_c = state.renew_epoch();
        assert_ne!(epoch_b, epoch_c);
        assert!(!state.composition_start("field-b", epoch_b));
        assert!(state.composition_start("field-b", epoch_c));
    }
}

#[cfg(test)]
mod browser_delete_tests {
    use super::*;
    use std::ops::Range;
    use y901_ui::{DocumentSelection, TextStoreRevision};

    fn capabilities() -> TextStoreCapabilities {
        web_delete_capabilities()
    }

    fn snapshot_range(text: &str, window: Range<usize>, cursor: usize) -> TextStoreSnapshot {
        TextStoreSnapshot::capture(
            TextStoreRevision::new(7),
            text,
            window,
            DocumentSelection::new(cursor, cursor),
            true,
            false,
            capabilities(),
        )
        .expect("valid snapshot")
    }

    fn snapshot_at(text: &str, cursor: usize) -> TextStoreSnapshot {
        snapshot_range(text, 0..text.len(), cursor)
    }

    fn utf16(text: &str, byte: usize) -> usize {
        byte_to_utf16(text, byte).expect("valid byte offset")
    }

    fn plan_at(
        text: &str,
        cursor: usize,
        kind: ProxyKind,
        epoch: u64,
        input_type: &str,
    ) -> Option<TextStoreDeleteRequest> {
        let snapshot = snapshot_at(text, cursor);
        plan_browser_delete(
            &snapshot,
            text,
            kind,
            epoch,
            input_type,
            utf16(text, cursor),
            utf16(text, cursor),
            SelectionDirection::None,
        )
    }

    #[test]
    fn supported_delete_types_are_explicit_and_unknown_types_fail_closed() {
        assert_eq!(
            browser_delete_kind("deleteContentBackward"),
            Some(BrowserDeleteKind::ContentBackward)
        );
        assert_eq!(
            browser_delete_kind("deleteContentForward"),
            Some(BrowserDeleteKind::ContentForward)
        );
        assert_eq!(
            browser_delete_kind("deleteWordBackward"),
            Some(BrowserDeleteKind::WordBackward)
        );
        assert_eq!(
            browser_delete_kind("deleteWordForward"),
            Some(BrowserDeleteKind::WordForward)
        );
        assert_eq!(
            browser_delete_kind("deleteSoftLineBackward"),
            Some(BrowserDeleteKind::SoftLineBackward)
        );
        for input_type in [
            "",
            "insertText",
            "deleteByCut",
            "deleteByDrag",
            "deleteHardLineBackward",
            "historyUndo",
        ] {
            assert_eq!(browser_delete_kind(input_type), None, "{input_type}");
        }
    }

    #[test]
    fn proxy_delete_gate_requires_active_plain_full_value_proxy() {
        assert!(proxy_delete_is_eligible(
            Some(ProxyKind::Input),
            ProxyKind::Input,
            false,
            true,
            false,
            false
        ));
        assert!(proxy_delete_is_eligible(
            Some(ProxyKind::TextArea),
            ProxyKind::TextArea,
            false,
            true,
            false,
            false
        ));
        for (active, focused, composing, value_proxy, sensitive, pending) in [
            (
                Some(ProxyKind::Input),
                ProxyKind::Input,
                true,
                true,
                false,
                false,
            ),
            (
                Some(ProxyKind::Input),
                ProxyKind::Input,
                false,
                false,
                false,
                false,
            ),
            (
                Some(ProxyKind::Input),
                ProxyKind::Input,
                false,
                true,
                true,
                false,
            ),
            (
                Some(ProxyKind::Input),
                ProxyKind::Input,
                false,
                true,
                false,
                true,
            ),
            (None, ProxyKind::Input, false, true, false, false),
            (
                Some(ProxyKind::Password),
                ProxyKind::Password,
                false,
                true,
                false,
                false,
            ),
            (
                Some(ProxyKind::Mirror),
                ProxyKind::Mirror,
                false,
                true,
                false,
                false,
            ),
            (
                Some(ProxyKind::TextArea),
                ProxyKind::Input,
                false,
                true,
                false,
                false,
            ),
        ] {
            assert!(
                !proxy_delete_is_eligible(
                    active,
                    focused,
                    composing,
                    value_proxy,
                    sensitive,
                    pending
                ),
                "{active:?} {focused:?} {composing} {value_proxy} {sensitive} {pending}"
            );
        }
    }

    #[test]
    fn grapheme_boundaries_and_surrogate_pairs_are_never_split() {
        let text = "a👩🏽‍💻b";
        let emoji_end = byte_to_utf16(text, 16).unwrap();
        assert_eq!(emoji_end, 8);
        let snapshot = snapshot_at(text, 16);
        let request = plan_browser_delete(
            &snapshot,
            text,
            ProxyKind::Input,
            5,
            "deleteContentBackward",
            emoji_end,
            emoji_end,
            SelectionDirection::None,
        )
        .expect("emoji cluster delete");
        assert_eq!(request.range(), 1..16);
        assert_eq!(request.cursor(), 16);
        assert_eq!(request.revision(), TextStoreRevision::new(7));
        assert_eq!(request.epoch(), 5);

        let forward_snapshot = snapshot_at(text, 1);
        let forward = plan_browser_delete(
            &forward_snapshot,
            text,
            ProxyKind::Input,
            6,
            "deleteContentForward",
            1,
            1,
            SelectionDirection::None,
        )
        .expect("forward cluster delete");
        assert_eq!(forward.range(), 1..16);

        // UTF-16 offset 1 lands inside the surrogate pair of 👩.
        let inside_surrogate = snapshot_at("👩", 0);
        assert!(plan_browser_delete(
            &inside_surrogate,
            "👩",
            ProxyKind::Input,
            7,
            "deleteContentForward",
            1,
            1,
            SelectionDirection::None,
        )
        .is_none());

        // A code-unit boundary inside e + combining acute must not be snapped
        // into an accepted delete. The DOM caret must be an exact grapheme
        // boundary that matches the widget snapshot.
        let combining = "e\u{0301}x";
        let mid_cluster = snapshot_at(combining, 0);
        assert!(plan_browser_delete(
            &mid_cluster,
            combining,
            ProxyKind::Input,
            8,
            "deleteContentForward",
            1,
            1,
            SelectionDirection::None,
        )
        .is_none());

        let after_cluster = snapshot_at(combining, 3);
        let request = plan_browser_delete(
            &after_cluster,
            combining,
            ProxyKind::Input,
            9,
            "deleteContentBackward",
            utf16(combining, 3),
            utf16(combining, 3),
            SelectionDirection::None,
        )
        .expect("whole cluster delete");
        assert_eq!(request.range(), 0..3);
    }

    #[test]
    fn content_backward_and_forward_delete_adjacent_graphemes() {
        let backward = plan_at("abc", 2, ProxyKind::Input, 3, "deleteContentBackward")
            .expect("backward delete");
        assert_eq!(backward.range(), 1..2);
        assert_eq!(backward.cursor(), 2);

        let forward =
            plan_at("abc", 2, ProxyKind::Input, 3, "deleteContentForward").expect("forward delete");
        assert_eq!(forward.range(), 2..3);
        assert_eq!(forward.cursor(), 2);

        assert!(plan_at("abc", 0, ProxyKind::Input, 3, "deleteContentBackward").is_none());
        assert!(plan_at("abc", 3, ProxyKind::Input, 3, "deleteContentForward").is_none());
    }

    #[test]
    fn word_and_soft_line_deletes_use_widget_word_and_line_semantics() {
        let text = "foo bar baz";
        let backward = plan_at(
            text,
            text.len(),
            ProxyKind::TextArea,
            4,
            "deleteWordBackward",
        )
        .expect("word backward");
        assert_eq!(backward.range(), 8..11);

        let text = "foo bar";
        let forward =
            plan_at(text, 4, ProxyKind::TextArea, 4, "deleteWordForward").expect("word forward");
        assert_eq!(forward.range(), 4..7);
        let forward_from_zero = plan_at(text, 0, ProxyKind::TextArea, 4, "deleteWordForward")
            .expect("word forward over trailing separator");
        assert_eq!(forward_from_zero.range(), 0..4);

        assert!(plan_at("abc", 2, ProxyKind::TextArea, 4, "deleteSoftLineBackward").is_none());
        let soft_line = plan_at("abc", 2, ProxyKind::Input, 4, "deleteSoftLineBackward")
            .expect("single-line soft line delete");
        assert_eq!(soft_line.range(), 0..2);
        assert!(plan_at("abc", 0, ProxyKind::Input, 4, "deleteSoftLineBackward").is_none());
    }

    #[test]
    fn bounded_window_edges_fail_closed_instead_of_truncating_word_or_line() {
        let text = "xxxxfoo bar";
        let window = 4..text.len();
        let snapshot = snapshot_range(text, window.clone(), text.len());
        let request = plan_browser_delete(
            &snapshot,
            text,
            ProxyKind::TextArea,
            5,
            "deleteWordBackward",
            utf16(text, text.len()),
            utf16(text, text.len()),
            SelectionDirection::None,
        )
        .expect("word inside bounded window");
        assert_eq!(request.range(), 8..11);

        // Cursor at the start of "bar": the previous word is outside the
        // bounded window, so the request must fail closed.
        let at_word_start = snapshot_range(text, window.clone(), 8);
        assert!(plan_browser_delete(
            &at_word_start,
            text,
            ProxyKind::TextArea,
            5,
            "deleteWordBackward",
            utf16(text, 8),
            utf16(text, 8),
            SelectionDirection::None,
        )
        .is_none());

        let text = "foo bar xxxx";
        let snapshot = snapshot_range(text, 0..7, 4);
        assert!(plan_browser_delete(
            &snapshot,
            text,
            ProxyKind::TextArea,
            5,
            "deleteWordForward",
            utf16(text, 4),
            utf16(text, 4),
            SelectionDirection::None,
        )
        .is_none());

        let text = "xxxxabc";
        let snapshot = snapshot_range(text, 4..7, 7);
        assert!(plan_browser_delete(
            &snapshot,
            text,
            ProxyKind::Input,
            5,
            "deleteSoftLineBackward",
            utf16(text, 7),
            utf16(text, 7),
            SelectionDirection::None,
        )
        .is_none());
    }

    #[test]
    fn mismatched_stale_composing_sensitive_and_read_only_states_fail_closed() {
        let text = "abc";
        let snapshot = snapshot_at(text, 2);
        // DOM value disagrees with the snapshot document length or window.
        assert!(plan_browser_delete(
            &snapshot,
            "abcd",
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            2,
            2,
            SelectionDirection::None,
        )
        .is_none());
        assert!(plan_browser_delete(
            &snapshot,
            "abd",
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            2,
            2,
            SelectionDirection::None,
        )
        .is_none());
        // DOM selection differs from the snapshot cursor or is not collapsed.
        assert!(plan_browser_delete(
            &snapshot,
            text,
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            1,
            1,
            SelectionDirection::None,
        )
        .is_none());
        assert!(plan_browser_delete(
            &snapshot,
            text,
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            1,
            2,
            SelectionDirection::None,
        )
        .is_none());

        let non_collapsed = TextStoreSnapshot::capture(
            TextStoreRevision::new(7),
            text,
            0..3,
            DocumentSelection::new(0, 2),
            true,
            false,
            capabilities(),
        )
        .expect("snapshot itself accepts a valid selection");
        assert!(plan_browser_delete(
            &non_collapsed,
            text,
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            2,
            2,
            SelectionDirection::None,
        )
        .is_none());

        let read_only = TextStoreSnapshot::capture(
            TextStoreRevision::new(7),
            text,
            0..3,
            DocumentSelection::new(2, 2),
            false,
            false,
            capabilities(),
        )
        .expect("snapshot captures editable=false");
        assert!(plan_browser_delete(
            &read_only,
            text,
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            2,
            2,
            SelectionDirection::None,
        )
        .is_none());

        let no_delete_capability = TextStoreSnapshot::capture(
            TextStoreRevision::new(7),
            text,
            0..3,
            DocumentSelection::new(2, 2),
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING,
        )
        .expect("snapshot captures read-only capabilities");
        assert!(plan_browser_delete(
            &no_delete_capability,
            text,
            ProxyKind::Input,
            1,
            "deleteContentBackward",
            2,
            2,
            SelectionDirection::None,
        )
        .is_none());

        assert!(TextStoreSnapshot::capture(
            TextStoreRevision::new(7),
            text,
            0..3,
            DocumentSelection::new(2, 2),
            true,
            true,
            capabilities(),
        )
        .is_none());

        assert!(plan_at("abc", 2, ProxyKind::Password, 1, "deleteContentBackward").is_none());
        assert!(plan_at("abc", 2, ProxyKind::Mirror, 1, "deleteContentBackward").is_none());

        let request =
            plan_at("abc", 2, ProxyKind::Input, 5, "deleteContentBackward").expect("valid request");
        assert!(request.matches_buffer(
            TextStoreRevision::new(7),
            text,
            DocumentSelection::new(2, 2)
        ));
        assert!(!request.matches_buffer(
            TextStoreRevision::new(8),
            text,
            DocumentSelection::new(2, 2)
        ));
        assert!(!request.matches_buffer(
            TextStoreRevision::new(7),
            "abcd",
            DocumentSelection::new(2, 2)
        ));
    }
}
