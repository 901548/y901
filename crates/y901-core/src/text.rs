//! Unicode display-width rules shared by layout and rendering.
//!
//! The values are measured in display cells/columns, not pixels or font
//! advances. Renderers must use the same rule so caret positions, hit testing
//! and glyph placement cannot drift apart.

use unicode_width::UnicodeWidthChar;

/// Return the display width of one character in cells.
///
/// `unicode-width` reports zero for combining and zero-width characters, and
/// two for wide/full-width characters. Control characters have no width
/// information (`None`); they fall back to one cell so consecutive controls do
/// not collapse onto the same position.
pub fn char_width(ch: char) -> usize {
    match ch.width().unwrap_or(1) {
        0 => 0,
        1 => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::char_width;

    #[test]
    fn ascii_is_one_cell() {
        assert_eq!(char_width('a'), 1);
    }

    #[test]
    fn wide_char_is_two_cells() {
        assert_eq!(char_width('\u{4e2d}'), 2, "CJK should occupy two cells");
    }

    #[test]
    fn combining_mark_is_zero_cells() {
        assert_eq!(char_width('\u{301}'), 0);
    }

    #[test]
    fn zero_width_space_is_zero_cells() {
        assert_eq!(char_width('\u{200b}'), 0);
    }

    #[test]
    fn control_char_falls_back_to_one_cell() {
        assert_eq!(char_width('\u{1}'), 1);
    }
}
