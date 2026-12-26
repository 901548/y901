//! 段落级双向文本解析与行级视觉 run。
//!
//! Unicode Bidi 的方向解析属于**段落**；软换行只是同一条解析结果上的行切分。
//! 如果每行都重新用 `BidiInfo::new(line, ...)`，中性字符、数字和标点会获得不同
//! 的层级，导致行盒、光标与最终像素顺序不一致。本模块缓存整段解析结果，并按
//! `BidiInfo::visual_runs` 的行参数生成视觉 run。

use std::ops::Range;

use unicode_bidi::{BidiClass, BidiInfo, Level};

use crate::color::TextStyle;
use crate::widget::{
    ShapedLineLayout, TextCaret, TextDirection, TextGlyph, TextMetrics, TextRun, VisualCaretStop,
};

/// shaping 在必须成功的后端上返回了结构性失败。
///
/// 这是一个不携带猜测性替代结果的 fail-closed 哨兵；调用方应停止当前
/// 行的测量/绘制，而不是退回逐字符 cell 路径或重新切分文本。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapingFailure;

/// 整行 runs shaping 的三态结果。
///
/// - `Ok(Some(..))`：成功得到完整布局与视觉停靠点。
/// - `Ok(None)`：该后端/输入不支持 runs shaping，调用方可走 legacy 路径。
/// - `Err(ShapingFailure)`：真实 Typography 后端已启用 fail-closed，必须停止。
#[doc(hidden)]
pub fn shape_line_runs_outcome<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
) -> Result<Option<(ShapedLineLayout, Vec<VisualCaretStop>)>, ShapingFailure> {
    if text.is_empty() || runs.is_empty() {
        return Ok(None);
    }
    let strict = metrics.shaping_fail_closed();
    let Some((layout, mut visual_carets)) = metrics.shaped_line_full_with_runs(text, style, runs)
    else {
        return if strict {
            Err(ShapingFailure)
        } else {
            Ok(None)
        };
    };
    if layout.carets.is_empty() {
        return if strict {
            Err(ShapingFailure)
        } else {
            Ok(None)
        };
    }
    visual_carets.sort_by_key(|stop| stop.caret.offset);
    Ok(Some((layout, visual_carets)))
}

/// 一个段落的 Bidi 解析上下文。
///
/// 该对象借用原始段落文本；同一段落的每个候选软换行都应复用它，禁止对每行
/// 重新构造 [`BidiInfo`]。`runs_for_line` 会执行 UAX #9 L1/L2 的行级调整，但不会
/// 重新解析段落的强方向。
pub struct BidiParagraph<'a> {
    info: BidiInfo<'a>,
    empty_direction: TextDirection,
}

impl<'a> BidiParagraph<'a> {
    /// 按指定基础方向解析一个段落；`Auto` 使用 UAX #9 P2/P3。
    pub fn new(text: &'a str, direction: TextDirection) -> Self {
        let base_level = match direction {
            TextDirection::Auto => None,
            TextDirection::Ltr => Some(Level::ltr()),
            TextDirection::Rtl => Some(Level::rtl()),
        };
        let info = BidiInfo::new(text, base_level);
        let empty_direction = match direction {
            TextDirection::Auto => TextDirection::Ltr,
            explicit => explicit,
        };
        Self {
            info,
            empty_direction,
        }
    }

    /// 段落的基础方向。
    pub fn direction(&self) -> TextDirection {
        self.info
            .paragraphs
            .first()
            .map(|paragraph| direction_for_level(paragraph.level))
            .unwrap_or(self.empty_direction)
    }

    /// 返回一条行范围的视觉 run，区间相对 `line.start`。
    ///
    /// `line` 必须落在本段落的 UTF-8 边界上。空行返回空列表；非空行若底层
    /// Bidi 没有给出任何 run，则退回一个整行显式方向，保证绘制不丢字。
    pub fn runs_for_line(&self, line: Range<usize>) -> Vec<TextRun> {
        let start = line.start.min(self.info.text.len());
        let end = line.end.min(self.info.text.len()).max(start);
        if start >= end {
            return Vec::new();
        }
        let Some(paragraph) = self
            .info
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.range.start <= start && start < paragraph.range.end)
        else {
            return vec![TextRun {
                range: 0..(end - start),
                direction: self.direction(),
            }];
        };
        let line_start = start.max(paragraph.range.start);
        let line_end = end.min(paragraph.range.end);
        if line_start >= line_end {
            return Vec::new();
        }

        // `unicode_bidi::BidiInfo::visual_runs` clones the paragraph-level levels
        // and applies L1 to that full clone for every line. Soft wrapping probes
        // many candidate lines, so doing that here is quadratic in paragraph
        // length. L1 only depends on the line slice, so clone/apply it locally.
        let mut levels = self.info.levels[line_start..line_end].to_vec();
        reorder_levels_for_line(
            &self.info.original_classes[line_start..line_end],
            &mut levels,
            &self.info.text[line_start..line_end],
            paragraph.level,
        );

        let runs = visual_runs_for_line(&levels);
        let mut out = Vec::with_capacity(runs.len());
        for run in runs {
            let direction = levels
                .get(run.start)
                .copied()
                .map(direction_for_level)
                .unwrap_or_else(|| direction_for_level(paragraph.level));
            out.push(TextRun {
                range: run,
                direction,
            });
        }
        if out.is_empty() {
            out.push(TextRun {
                range: 0..(line_end - line_start),
                direction: self.direction(),
            });
        }
        out
    }
}

/// 按已知视觉 run 塑造一行文本。
///
/// 优先通过 `TextMetrics::shaped_line_full_with_runs` 一次完成整行 shaping，
/// 使所有 run 共享同一份全局 grapheme partition 与 caret 表；未覆盖该接口的
/// 旧后端才回退到逐 run shaping 后按视觉顺序累加 X。返回的 caret 偏移与 glyph
/// 偏移都相对整行起点。任一 run 无法 shaping 或区间非法时返回 `None`，调用方
/// 应退回原有的整行度量路径。
pub fn shape_line_runs<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
) -> Option<ShapedLineLayout> {
    shape_line_runs_outcome(metrics, text, style, runs)
        .ok()
        .flatten()
        .map(|(layout, _)| layout)
}

/// 与 [`shape_line_runs`] 相同，但额外返回**未按逻辑偏移去重**的全部视觉 caret。
///
/// bidi run 边界上的同一个逻辑偏移可能对应两个视觉 X（离开前一个视觉 run 与
/// 进入后一个视觉 run）。`carets` 必须按逻辑偏移去重才能服务命中与选区；
/// 编辑控件做“视觉左右移动”时则需要完整停靠点，否则会跳过边界。
pub fn shape_line_runs_with_caret_stops<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
) -> Option<(ShapedLineLayout, Vec<TextCaret>)> {
    shape_line_runs_outcome(metrics, text, style, runs)
        .ok()
        .flatten()
        .map(|(layout, stops)| (layout, stops.into_iter().map(|stop| stop.caret).collect()))
}

/// 与 [`shape_line_runs_with_caret_stops`] 相同，但每个停靠点携带所属视觉 run 下标。
pub fn shape_line_runs_with_visual_stops<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
    shape_line_runs_outcome(metrics, text, style, runs)
        .ok()
        .flatten()
}

/// 旧式逐 run shaping：没有整行 mapping 能力的后端/测试替身使用。
pub(crate) fn shape_line_runs_fallback<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
    if text.is_empty() || runs.is_empty() {
        return None;
    }
    let mut width = 0.0f32;
    let mut carets = Vec::new();
    let mut visual_carets = Vec::new();
    let mut glyphs = Vec::new();
    for (run_index, run) in runs.iter().enumerate() {
        let slice = text.get(run.range.clone())?;
        if slice.is_empty() {
            continue;
        }
        let layout = match run.direction {
            TextDirection::Auto => metrics.shaped_line_full(slice, style),
            explicit => metrics.shaped_line_full_directional(slice, style, explicit),
        }?;
        let advance = finite_non_negative(layout.width);
        for caret in layout.carets {
            let caret = TextCaret {
                offset: run.range.start + caret.offset,
                x: finite_non_negative(width + caret.x),
            };
            visual_carets.push(VisualCaretStop { caret, run_index });
            carets.push(caret);
        }
        glyphs.extend(layout.glyphs.into_iter().map(|glyph| TextGlyph {
            offset: run.range.start + glyph.offset,
            x: width + glyph.x,
            ..glyph
        }));
        width += advance;
    }
    if carets.is_empty() {
        return None;
    }
    carets.sort_by_key(|caret| caret.offset);
    carets.dedup_by_key(|caret| caret.offset);
    visual_carets.sort_by_key(|stop| stop.caret.offset);
    Some((
        ShapedLineLayout {
            width,
            carets,
            glyphs,
        },
        visual_carets,
    ))
}

/// 把视觉 run 裁剪到行前缀 `0..len`，保持原视觉顺序。
///
/// 用于行尾空白不参与测量、但仍需保留原 Bidi run 分组的场景。空 run 会被
/// 丢弃；区间越界时按 `len` 截断，不产生 panic。
pub fn clip_line_runs(runs: &[TextRun], len: usize) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let start = run.range.start.min(len);
        let end = run.range.end.min(len);
        if start < end {
            out.push(TextRun {
                range: start..end,
                direction: run.direction,
            });
        }
    }
    out
}

/// 把 Unicode Bidi 层级转换成框架方向。
pub fn direction_for_level(level: Level) -> TextDirection {
    if level.is_rtl() {
        TextDirection::Rtl
    } else {
        TextDirection::Ltr
    }
}

/// Apply UAX #9 L1 to one line.
///
/// This mirrors `unicode_bidi`'s internal line preparation while keeping the
/// allocation scoped to the line instead of the whole paragraph.
fn reorder_levels_for_line(
    classes: &[BidiClass],
    levels: &mut [Level],
    text: &str,
    paragraph_level: Level,
) {
    debug_assert_eq!(classes.len(), levels.len());
    debug_assert_eq!(text.len(), levels.len());

    let mut reset_from = Some(0usize);
    let mut reset_to = None;
    let mut previous_level = paragraph_level;
    let mut index = 0usize;

    for ch in text.chars() {
        let length = ch.len_utf8();
        match classes[index] {
            BidiClass::B | BidiClass::S => {
                reset_to = Some(index + length);
                if reset_from.is_none() {
                    reset_from = Some(index);
                }
            }
            BidiClass::WS | BidiClass::FSI | BidiClass::LRI | BidiClass::RLI | BidiClass::PDI => {
                if reset_from.is_none() {
                    reset_from = Some(index);
                }
            }
            BidiClass::RLE
            | BidiClass::LRE
            | BidiClass::RLO
            | BidiClass::LRO
            | BidiClass::PDF
            | BidiClass::BN => {
                if reset_from.is_none() {
                    reset_from = Some(index);
                }
                levels[index..index + length].fill(previous_level);
            }
            _ => reset_from = None,
        }

        if let (Some(from), Some(to)) = (reset_from, reset_to) {
            levels[from..to].fill(paragraph_level);
            reset_from = None;
            reset_to = None;
        }
        previous_level = levels[index];
        index += length;
    }

    if let Some(from) = reset_from {
        levels[from..].fill(paragraph_level);
    }
}

/// Apply UAX #9 L2 to one line and return level runs in visual order.
fn visual_runs_for_line(levels: &[Level]) -> Vec<Range<usize>> {
    if levels.is_empty() {
        return Vec::new();
    }

    let mut runs = Vec::new();
    let mut run_start = 0usize;
    let mut run_level = levels[0];
    let mut minimum_level = run_level;
    let mut maximum_level = run_level;

    for (index, &level) in levels.iter().enumerate().skip(1) {
        if level != run_level {
            runs.push(run_start..index);
            run_start = index;
            run_level = level;
            minimum_level = minimum_level.min(run_level);
            maximum_level = maximum_level.max(run_level);
        }
    }
    runs.push(run_start..levels.len());

    let minimum_odd = minimum_level.number() | 1;
    let mut maximum = maximum_level.number();
    while maximum >= minimum_odd {
        let mut sequence_start = 0usize;
        while sequence_start < runs.len() {
            if levels[runs[sequence_start].start].number() < maximum {
                sequence_start += 1;
                continue;
            }
            let mut sequence_end = sequence_start + 1;
            while sequence_end < runs.len() && levels[runs[sequence_end].start].number() >= maximum
            {
                sequence_end += 1;
            }
            runs[sequence_start..sequence_end].reverse();
            sequence_start = sequence_end;
        }
        if maximum == 0 {
            break;
        }
        maximum -= 1;
    }

    runs
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_wrap_keeps_paragraph_level_visual_runs() {
        let text = "abc123 אבג (456) def";
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        assert_eq!(bidi.direction(), TextDirection::Ltr);
        assert_eq!(
            bidi.runs_for_line(0..20),
            vec![
                TextRun {
                    range: 0..7,
                    direction: TextDirection::Ltr,
                },
                TextRun {
                    range: 18..19,
                    direction: TextDirection::Rtl,
                },
                TextRun {
                    range: 15..18,
                    direction: TextDirection::Ltr,
                },
                TextRun {
                    range: 7..15,
                    direction: TextDirection::Rtl,
                },
                TextRun {
                    range: 19..20,
                    direction: TextDirection::Ltr,
                },
            ],
            "软换行必须沿用整段的 UBA 层级与视觉顺序，不能对行子串重新解析"
        );
    }

    #[test]
    fn line_runs_are_relative_to_the_visual_line() {
        let text = "abc123 אבג (456) def";
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        let runs = bidi.runs_for_line(7..20);
        assert_eq!(runs.iter().map(|run| run.range.start).min(), Some(0));
        assert_eq!(runs.iter().map(|run| run.range.end).max(), Some(13));
        assert!(runs.iter().all(|run| run.range.end <= 13));
    }

    #[test]
    fn caret_stop_side_channel_keeps_bidi_run_boundary_positions() {
        struct MonoBidi;

        impl TextMetrics for MonoBidi {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> crate::geometry::Size {
                crate::geometry::Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                let boundaries = crate::cluster::cluster_boundaries(text);
                let width = (boundaries.len().saturating_sub(1) * 8) as f32;
                Some(ShapedLineLayout {
                    width,
                    carets: boundaries
                        .into_iter()
                        .enumerate()
                        .map(|(index, offset)| TextCaret {
                            offset,
                            x: if direction == TextDirection::Rtl {
                                width - index as f32 * 8.0
                            } else {
                                index as f32 * 8.0
                            },
                        })
                        .collect(),
                    glyphs: Vec::new(),
                })
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let text = "aאבb";
        let style = TextStyle::default();
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        let runs = bidi.runs_for_line(0..text.len());
        let (layout, stops) =
            shape_line_runs_with_caret_stops(&MonoBidi, text, &style, &runs).unwrap();

        assert_eq!(
            layout
                .carets
                .iter()
                .map(|caret| caret.offset)
                .collect::<Vec<_>>(),
            vec![0, 1, 3, 5, 6],
            "逻辑查表必须继续按偏移去重"
        );
        assert_eq!(
            stops.iter().map(|caret| caret.offset).collect::<Vec<_>>(),
            vec![0, 1, 1, 3, 5, 5, 6],
            "视觉停靠点必须保留 run 边界的双 caret"
        );
        let boundary_xs = |offset| {
            stops
                .iter()
                .filter(|caret| caret.offset == offset)
                .map(|caret| caret.x)
                .collect::<Vec<_>>()
        };
        assert_eq!(boundary_xs(1), vec![8.0, 24.0]);
        assert_eq!(boundary_xs(5), vec![8.0, 24.0]);
    }

    #[test]
    fn single_rtl_run_keeps_its_resolved_direction() {
        let text = "abc אבג";
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        assert_eq!(bidi.direction(), TextDirection::Ltr);
        assert_eq!(
            bidi.runs_for_line(4..text.len()),
            vec![TextRun {
                range: 0..text.len() - 4,
                direction: TextDirection::Rtl,
            }],
            "LTR 段落里的纯 RTL 软换行行不能退回段落基础方向"
        );
    }

    #[test]
    fn whole_line_runs_metric_receives_full_text_and_original_runs_once() {
        struct RecordingMetrics {
            calls: std::cell::Cell<usize>,
            per_run_calls: std::cell::Cell<usize>,
            seen_text: std::cell::RefCell<String>,
            seen_runs: std::cell::RefCell<Vec<TextRun>>,
        }

        impl RecordingMetrics {
            fn new() -> Self {
                Self {
                    calls: std::cell::Cell::new(0),
                    per_run_calls: std::cell::Cell::new(0),
                    seen_text: std::cell::RefCell::new(String::new()),
                    seen_runs: std::cell::RefCell::new(Vec::new()),
                }
            }
        }

        impl TextMetrics for RecordingMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> crate::geometry::Size {
                crate::geometry::Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                _text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                self.per_run_calls.set(self.per_run_calls.get() + 1);
                None
            }

            fn shaped_line_full_with_runs(
                &self,
                text: &str,
                _style: &TextStyle,
                runs: &[TextRun],
            ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
                self.calls.set(self.calls.get() + 1);
                *self.seen_text.borrow_mut() = text.to_owned();
                *self.seen_runs.borrow_mut() = runs.to_vec();
                Some((
                    ShapedLineLayout {
                        width: 16.0,
                        carets: vec![
                            TextCaret { offset: 0, x: 16.0 },
                            TextCaret { offset: 2, x: 8.0 },
                            TextCaret { offset: 4, x: 0.0 },
                        ],
                        glyphs: Vec::new(),
                    },
                    vec![
                        VisualCaretStop {
                            caret: TextCaret { offset: 0, x: 16.0 },
                            run_index: 0,
                        },
                        VisualCaretStop {
                            caret: TextCaret { offset: 4, x: 0.0 },
                            run_index: 0,
                        },
                    ],
                ))
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let metrics = RecordingMetrics::new();
        let text = "\u{0600}\u{0627}";
        let runs = [
            TextRun {
                range: 2..4,
                direction: TextDirection::Rtl,
            },
            TextRun {
                range: 0..2,
                direction: TextDirection::Ltr,
            },
        ];
        let (layout, stops) =
            shape_line_runs_with_visual_stops(&metrics, text, &TextStyle::default(), &runs)
                .expect("whole-line runs shaping");

        assert_eq!(metrics.calls.get(), 1, "整行 shaping 只能调用一次");
        assert_eq!(
            metrics.per_run_calls.get(),
            0,
            "覆盖 runs 接口后不能再退回逐 run shaping"
        );
        assert_eq!(*metrics.seen_text.borrow(), text);
        assert_eq!(*metrics.seen_runs.borrow(), runs);
        assert_eq!(layout.width, 16.0);
        assert_eq!(
            stops
                .iter()
                .map(|stop| (stop.caret.offset, stop.run_index))
                .collect::<Vec<_>>(),
            vec![(0, 0), (4, 0)]
        );
    }

    #[test]
    fn shaping_outcome_distinguishes_unsupported_from_strict_failure() {
        struct OutcomeMetrics {
            strict: bool,
            result: Option<(ShapedLineLayout, Vec<VisualCaretStop>)>,
        }

        impl TextMetrics for OutcomeMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> crate::geometry::Size {
                crate::geometry::Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_with_runs(
                &self,
                _text: &str,
                _style: &TextStyle,
                _runs: &[TextRun],
            ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
                self.result.clone()
            }

            fn shaping_fail_closed(&self) -> bool {
                self.strict
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let text = "e\u{301}";
        let style = TextStyle::default();
        let runs = [TextRun {
            range: 0..text.len(),
            direction: TextDirection::Ltr,
        }];
        let result = |width: f32, carets: Vec<TextCaret>, stops: Vec<VisualCaretStop>| {
            Some((
                ShapedLineLayout {
                    width,
                    carets,
                    glyphs: Vec::new(),
                },
                stops,
            ))
        };

        let unsupported = OutcomeMetrics {
            strict: false,
            result: None,
        };
        assert_eq!(
            shape_line_runs_outcome(&unsupported, text, &style, &runs),
            Ok(None),
            "非严格测试替身必须保留 legacy 兼容三态"
        );

        let failed = OutcomeMetrics {
            strict: true,
            result: None,
        };
        assert_eq!(
            shape_line_runs_outcome(&failed, text, &style, &runs),
            Err(ShapingFailure),
            "严格后端返回 None 必须是结构失败"
        );

        let empty_carets = OutcomeMetrics {
            strict: true,
            result: result(16.0, Vec::new(), Vec::new()),
        };
        assert_eq!(
            shape_line_runs_outcome(&empty_carets, text, &style, &runs),
            Err(ShapingFailure),
            "严格后端返回空 caret 表也不能被伪装成成功布局"
        );

        let success = OutcomeMetrics {
            strict: true,
            result: result(
                16.0,
                vec![
                    TextCaret { offset: 0, x: 0.0 },
                    TextCaret {
                        offset: text.len(),
                        x: 16.0,
                    },
                ],
                vec![
                    VisualCaretStop {
                        caret: TextCaret {
                            offset: text.len(),
                            x: 16.0,
                        },
                        run_index: 0,
                    },
                    VisualCaretStop {
                        caret: TextCaret { offset: 0, x: 0.0 },
                        run_index: 0,
                    },
                ],
            ),
        };
        let (layout, stops) = shape_line_runs_outcome(&success, text, &style, &runs)
            .expect("严格后端成功结果")
            .expect("完整 shaped 行");
        assert_eq!(layout.width, 16.0);
        assert_eq!(
            stops
                .iter()
                .map(|stop| stop.caret.offset)
                .collect::<Vec<_>>(),
            vec![0, text.len()],
            "视觉停靠点必须按逻辑偏移规范化排序"
        );
        assert_eq!(
            shape_line_runs_outcome(&failed, "", &style, &runs),
            Ok(None),
            "空文本不触发 shaping 失败"
        );
    }
}
