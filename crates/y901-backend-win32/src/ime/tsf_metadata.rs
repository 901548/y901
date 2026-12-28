//! TSF composition metadata contract and pure projection into UI metadata.
//!
//! The bounded COM reader in `tsf_display.rs` populates display attributes from
//! `GUID_PROP_ATTRIBUTE` inside a synchronous read-only edit session. This module
//! remains pure so clamping, UTF-16 boundary handling, and semantic mapping stay
//! deterministic and independently testable without fabricating missing values.

use y901_ui::{CompositionAttribute, CompositionAttributeRange, CompositionClauseRange};

use super::tsf_state::utf16_offset_to_utf8;

pub(super) const TSF_ATTR_OTHER: i32 = -1;
pub(super) const TSF_ATTR_INPUT: i32 = 0;
pub(super) const TSF_ATTR_TARGET_CONVERTED: i32 = 1;
pub(super) const TSF_ATTR_CONVERTED: i32 = 2;
pub(super) const TSF_ATTR_TARGET_NOTCONVERTED: i32 = 3;
pub(super) const TSF_ATTR_INPUT_ERROR: i32 = 4;
pub(super) const TSF_ATTR_FIXEDCONVERTED: i32 = 5;

pub(super) const TSF_LINE_NONE: i32 = 0;
pub(super) const TSF_LINE_SOLID: i32 = 1;
pub(super) const TSF_LINE_DOT: i32 = 2;
pub(super) const TSF_LINE_DASH: i32 = 3;
pub(super) const TSF_LINE_SQUIGGLE: i32 = 4;

pub(super) const TSF_COLOR_NONE: i32 = 0;
pub(super) const TSF_COLOR_SYSCOLOR: i32 = 1;
pub(super) const TSF_COLOR_COLORREF: i32 = 2;

pub(super) fn valid_system_color_index(index: i32) -> bool {
    (0..=24).contains(&index) || (26..=30).contains(&index)
}

pub(super) fn colorref_to_rgb24(value: u32) -> u32 {
    let red = value & 0xFF;
    let green = (value >> 8) & 0xFF;
    let blue = (value >> 16) & 0xFF;
    (red << 16) | (green << 8) | blue
}

pub(super) type ResolvedRgb24 = core::option::Option<u32>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TsfDisplayColor {
    pub(super) kind: i32,
    pub(super) value: u32,
    pub(super) resolved_rgb24: ResolvedRgb24,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TsfDisplayAttribute {
    pub(super) attribute_kind: i32,
    pub(super) line_style: i32,
    pub(super) line_bold: bool,
    pub(super) text_color: TsfDisplayColor,
    pub(super) background_color: TsfDisplayColor,
    pub(super) line_color: TsfDisplayColor,
}

impl TsfDisplayAttribute {
    fn composition_attributes(self) -> Vec<CompositionAttribute> {
        let mut attributes = Vec::new();
        match self.attribute_kind {
            TSF_ATTR_INPUT => attributes.push(CompositionAttribute::Input),
            TSF_ATTR_TARGET_CONVERTED => {
                attributes.push(CompositionAttribute::TargetConverted);
            }
            TSF_ATTR_CONVERTED => attributes.push(CompositionAttribute::Converted),
            TSF_ATTR_TARGET_NOTCONVERTED => {
                attributes.push(CompositionAttribute::TargetNotConverted);
            }
            TSF_ATTR_INPUT_ERROR => attributes.push(CompositionAttribute::InputError),
            TSF_ATTR_FIXEDCONVERTED => attributes.push(CompositionAttribute::FixedConverted),
            TSF_ATTR_OTHER => {}
            _ => {}
        }
        match self.line_style {
            TSF_LINE_SQUIGGLE => attributes.push(CompositionAttribute::UnderlineError),
            TSF_LINE_SOLID | TSF_LINE_DOT | TSF_LINE_DASH => {
                attributes.push(CompositionAttribute::Underline);
            }
            TSF_LINE_NONE => {}
            _ => {}
        }
        if let Some(foreground) = color_to_rgb24(self.text_color) {
            attributes.push(CompositionAttribute::Foreground(foreground));
        }
        if let Some(background) = color_to_rgb24(self.background_color) {
            attributes.push(CompositionAttribute::Background(background));
        }
        attributes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TsfAttributeRange {
    pub(super) start: i32,
    pub(super) end: i32,
    pub(super) attribute: TsfDisplayAttribute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TsfClauseRange {
    pub(super) start: i32,
    pub(super) end: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TsfCompositionMetadata {
    pub(super) attributes: Vec<TsfAttributeRange>,
    pub(super) clauses: Vec<TsfClauseRange>,
}

impl TsfCompositionMetadata {
    pub(super) fn has_attributes(&self) -> bool {
        !self.attributes.is_empty()
    }

    /// 比较 `GUID_PROP_ATTRIBUTE` 语义，包含尚未进入公共投影的下划线粗细/颜色。
    pub(super) fn attributes_changed_from(&self, previous: &Self) -> bool {
        self.attributes.len() != previous.attributes.len()
            || self
                .attributes
                .iter()
                .zip(&previous.attributes)
                .any(|(current, old)| {
                    current.start != old.start
                        || current.end != old.end
                        || !same_display_attribute(&current.attribute, &old.attribute)
                })
    }

    pub(super) fn project(
        &self,
        inserted_start: i32,
        inserted_end: i32,
        inserted_units: &[u16],
    ) -> (Vec<CompositionAttributeRange>, Vec<CompositionClauseRange>) {
        let mut attributes = Vec::new();
        for range in &self.attributes {
            let Some((start, end)) = project_range(
                range.start,
                range.end,
                inserted_start,
                inserted_end,
                inserted_units,
            ) else {
                continue;
            };
            for attribute in range.attribute.composition_attributes() {
                attributes.push(CompositionAttributeRange {
                    start,
                    end,
                    attribute,
                });
            }
        }
        let mut clauses = Vec::new();
        for range in &self.clauses {
            if let Some((start, end)) = project_range(
                range.start,
                range.end,
                inserted_start,
                inserted_end,
                inserted_units,
            ) {
                clauses.push(CompositionClauseRange { start, end });
            }
        }
        (attributes, clauses)
    }
}

fn same_display_color(left: &TsfDisplayColor, right: &TsfDisplayColor) -> bool {
    left.kind == right.kind
        && left.value == right.value
        && left.resolved_rgb24 == right.resolved_rgb24
}

fn same_display_attribute(left: &TsfDisplayAttribute, right: &TsfDisplayAttribute) -> bool {
    left.attribute_kind == right.attribute_kind
        && left.line_style == right.line_style
        && left.line_bold == right.line_bold
        && same_display_color(&left.text_color, &right.text_color)
        && same_display_color(&left.background_color, &right.background_color)
        && same_display_color(&left.line_color, &right.line_color)
}

fn color_to_rgb24(color: TsfDisplayColor) -> Option<u32> {
    match color.kind {
        TSF_COLOR_NONE => None,
        TSF_COLOR_SYSCOLOR => color.resolved_rgb24,
        TSF_COLOR_COLORREF => Some(colorref_to_rgb24(color.value)),
        _ => None,
    }
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

fn boundary_splits_surrogate(units: &[u16], position: usize) -> bool {
    position > 0
        && position < units.len()
        && is_high_surrogate(units[position - 1])
        && is_low_surrogate(units[position])
}

fn project_range(
    start: i32,
    end: i32,
    inserted_start: i32,
    inserted_end: i32,
    inserted_units: &[u16],
) -> Option<(usize, usize)> {
    let clipped_start = start.max(inserted_start);
    let clipped_end = end.min(inserted_end);
    if clipped_start >= clipped_end {
        return None;
    }
    let mut relative_start = usize::try_from(clipped_start.checked_sub(inserted_start)?).ok()?;
    let mut relative_end = usize::try_from(clipped_end.checked_sub(inserted_start)?).ok()?;
    if boundary_splits_surrogate(inserted_units, relative_start) {
        relative_start += 1;
    }
    if boundary_splits_surrogate(inserted_units, relative_end) {
        relative_end -= 1;
    }
    if relative_start >= relative_end {
        return None;
    }
    let utf8_start = utf16_offset_to_utf8(inserted_units, i32::try_from(relative_start).ok()?)?;
    let utf8_end = utf16_offset_to_utf8(inserted_units, i32::try_from(relative_end).ok()?)?;
    (utf8_start < utf8_end).then_some((utf8_start, utf8_end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::TextServices::{
        TF_ATTR_CONVERTED, TF_ATTR_FIXEDCONVERTED, TF_ATTR_INPUT, TF_ATTR_INPUT_ERROR,
        TF_ATTR_OTHER, TF_ATTR_TARGET_CONVERTED, TF_ATTR_TARGET_NOTCONVERTED, TF_CT_COLORREF,
        TF_CT_NONE, TF_CT_SYSCOLOR, TF_LS_DASH, TF_LS_DOT, TF_LS_NONE, TF_LS_SOLID, TF_LS_SQUIGGLE,
    };

    fn color_ref(value: u32) -> TsfDisplayColor {
        TsfDisplayColor {
            kind: TSF_COLOR_COLORREF,
            value,
            resolved_rgb24: None,
        }
    }

    fn system_color(index: u32) -> TsfDisplayColor {
        TsfDisplayColor {
            kind: TSF_COLOR_SYSCOLOR,
            value: index,
            resolved_rgb24: None,
        }
    }

    fn resolved_system_color(index: u32, rgb24: u32) -> TsfDisplayColor {
        TsfDisplayColor {
            kind: TSF_COLOR_SYSCOLOR,
            value: index,
            resolved_rgb24: Some(rgb24),
        }
    }

    fn display_attribute(
        attribute_kind: i32,
        line_style: i32,
        text_color: TsfDisplayColor,
        background_color: TsfDisplayColor,
    ) -> TsfDisplayAttribute {
        TsfDisplayAttribute {
            attribute_kind,
            line_style,
            line_bold: false,
            text_color,
            background_color,
            line_color: TsfDisplayColor::default(),
        }
    }

    #[test]
    fn constants_match_text_services_contract() {
        assert_eq!(TSF_ATTR_OTHER, TF_ATTR_OTHER.0);
        assert_eq!(TSF_ATTR_INPUT, TF_ATTR_INPUT.0);
        assert_eq!(TSF_ATTR_TARGET_CONVERTED, TF_ATTR_TARGET_CONVERTED.0);
        assert_eq!(TSF_ATTR_CONVERTED, TF_ATTR_CONVERTED.0);
        assert_eq!(TSF_ATTR_TARGET_NOTCONVERTED, TF_ATTR_TARGET_NOTCONVERTED.0);
        assert_eq!(TSF_ATTR_INPUT_ERROR, TF_ATTR_INPUT_ERROR.0);
        assert_eq!(TSF_ATTR_FIXEDCONVERTED, TF_ATTR_FIXEDCONVERTED.0);
        assert_eq!(TSF_LINE_NONE, TF_LS_NONE.0);
        assert_eq!(TSF_LINE_SOLID, TF_LS_SOLID.0);
        assert_eq!(TSF_LINE_DOT, TF_LS_DOT.0);
        assert_eq!(TSF_LINE_DASH, TF_LS_DASH.0);
        assert_eq!(TSF_LINE_SQUIGGLE, TF_LS_SQUIGGLE.0);
        assert_eq!(TSF_COLOR_NONE, TF_CT_NONE.0);
        assert_eq!(TSF_COLOR_SYSCOLOR, TF_CT_SYSCOLOR.0);
        assert_eq!(TSF_COLOR_COLORREF, TF_CT_COLORREF.0);
    }

    #[test]
    fn display_attribute_maps_semantic_underline_and_colorref_fields() {
        let converted = display_attribute(
            TSF_ATTR_TARGET_CONVERTED,
            TSF_LINE_SOLID,
            color_ref(0x0000_00FF),
            color_ref(0x00FF_0000),
        );
        let attributes = converted.composition_attributes();
        assert!(attributes.contains(&CompositionAttribute::TargetConverted));
        assert!(attributes.contains(&CompositionAttribute::Underline));
        assert!(attributes.contains(&CompositionAttribute::Foreground(0x00FF_0000)));
        assert!(attributes.contains(&CompositionAttribute::Background(0x0000_00FF)));

        let error = display_attribute(
            TSF_ATTR_INPUT_ERROR,
            TSF_LINE_SQUIGGLE,
            system_color(7),
            TsfDisplayColor::default(),
        );
        let attributes = error.composition_attributes();
        assert!(attributes.contains(&CompositionAttribute::InputError));
        assert!(attributes.contains(&CompositionAttribute::UnderlineError));
        assert_eq!(
            attributes
                .iter()
                .filter(|attribute| matches!(attribute, CompositionAttribute::Foreground(_)))
                .count(),
            0,
            "system colors cannot be encoded as RGB24 without a color resolver"
        );

        let resolved = display_attribute(
            TSF_ATTR_INPUT,
            TSF_LINE_SOLID,
            resolved_system_color(8, 0x12_3456),
            resolved_system_color(14, 0xAB_CDEF),
        );
        let attributes = resolved.composition_attributes();
        assert!(attributes.contains(&CompositionAttribute::Foreground(0x12_3456)));
        assert!(attributes.contains(&CompositionAttribute::Background(0xAB_CDEF)));

        assert!(display_attribute(
            TSF_ATTR_OTHER,
            TSF_LINE_NONE,
            TsfDisplayColor::default(),
            TsfDisplayColor::default(),
        )
        .composition_attributes()
        .is_empty());
    }

    #[test]
    fn internal_line_fields_participate_in_metadata_change_detection() {
        let mut previous = TsfCompositionMetadata {
            attributes: vec![TsfAttributeRange {
                start: 0,
                end: 4,
                attribute: display_attribute(
                    TSF_ATTR_INPUT,
                    TSF_LINE_SOLID,
                    TsfDisplayColor::default(),
                    TsfDisplayColor::default(),
                ),
            }],
            clauses: Vec::new(),
        };
        assert!(!previous.attributes_changed_from(&previous.clone()));

        let mut current = previous.clone();
        current.attributes[0].attribute.line_bold = true;
        assert!(current.attributes_changed_from(&previous));

        current = previous.clone();
        current.attributes[0].attribute.line_color = color_ref(0x0000_00FF);
        assert!(current.attributes_changed_from(&previous));

        current = previous.clone();
        current.attributes[0].attribute.text_color = resolved_system_color(8, 0x12_3456);
        assert!(current.attributes_changed_from(&previous));

        current = previous.clone();
        current.attributes[0].end = 5;
        assert!(current.attributes_changed_from(&previous));

        previous.attributes.clear();
        assert!(!previous.attributes_changed_from(&TsfCompositionMetadata::default()));
    }

    #[test]
    fn projection_clips_ranges_and_rejects_surrogate_interior_boundaries() {
        let units: Vec<u16> = "a\u{1F600}\u{4E2D}".encode_utf16().collect();
        assert_eq!(units.len(), 4);
        let metadata = TsfCompositionMetadata {
            attributes: vec![
                TsfAttributeRange {
                    start: 5,
                    end: 7,
                    attribute: display_attribute(
                        TSF_ATTR_INPUT,
                        TSF_LINE_NONE,
                        TsfDisplayColor::default(),
                        TsfDisplayColor::default(),
                    ),
                },
                TsfAttributeRange {
                    start: 7,
                    end: 8,
                    attribute: display_attribute(
                        TSF_ATTR_CONVERTED,
                        TSF_LINE_NONE,
                        TsfDisplayColor::default(),
                        TsfDisplayColor::default(),
                    ),
                },
                TsfAttributeRange {
                    start: 6,
                    end: 8,
                    attribute: display_attribute(
                        TSF_ATTR_TARGET_CONVERTED,
                        TSF_LINE_NONE,
                        TsfDisplayColor::default(),
                        TsfDisplayColor::default(),
                    ),
                },
                TsfAttributeRange {
                    start: 8,
                    end: 12,
                    attribute: display_attribute(
                        TSF_ATTR_TARGET_NOTCONVERTED,
                        TSF_LINE_NONE,
                        TsfDisplayColor::default(),
                        TsfDisplayColor::default(),
                    ),
                },
            ],
            clauses: vec![
                TsfClauseRange { start: 5, end: 8 },
                TsfClauseRange { start: 8, end: 9 },
                TsfClauseRange { start: 9, end: 12 },
            ],
        };

        let (attributes, clauses) = metadata.project(5, 9, &units);
        assert!(attributes.contains(&CompositionAttributeRange {
            start: 0,
            end: 1,
            attribute: CompositionAttribute::Input,
        }));
        assert!(attributes.contains(&CompositionAttributeRange {
            start: 1,
            end: 5,
            attribute: CompositionAttribute::TargetConverted,
        }));
        assert!(attributes.contains(&CompositionAttributeRange {
            start: 5,
            end: 8,
            attribute: CompositionAttribute::TargetNotConverted,
        }));
        assert!(
            attributes
                .iter()
                .all(|range| !(range.start == 1 && range.end == 2)),
            "surrogate-interior range must fail closed"
        );
        assert_eq!(
            clauses,
            vec![
                CompositionClauseRange { start: 0, end: 5 },
                CompositionClauseRange { start: 5, end: 8 },
            ]
        );
    }
}
