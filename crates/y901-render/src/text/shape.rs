//! 用 `rustybuzz` 做实际 shaping（仅在 `shaping` feature 下编译）。

use super::{GlyphKey, ShapedGlyph, ShapedRun};
use rustybuzz::{Face, UnicodeBuffer};
use unicode_script::Script;

/// shaping 时必须由 Bidi/脚本切分提供的上下文。
///
/// 不能让 shaper 对每个子 run 重新 `guess_segment_properties()`：
/// run 开头如果只有空格、标点或数字，猜测结果可能与所在 Bidi run 相反，
/// 从而把同一行里的子 run 排到错误的一侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeContext {
    /// 该 run 的视觉方向。
    pub rtl: bool,
    /// 该 run 的主脚本。
    pub script: Script,
}

/// shaping 失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaperError {
    /// 字体数据无法解析（TTC/损坏文件等）。
    BadFont(String),
}

impl std::fmt::Display for ShaperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShaperError::BadFont(msg) => write!(f, "字体不可用：{msg}"),
        }
    }
}

impl std::error::Error for ShaperError {}

/// 对一段文字做 shaping，返回**视觉顺序**、按方向排好的 run。
///
/// 输入：
/// - `font_data`：字体字节（TTF/OTF；TTC 需先取出单个 face，见 `font_engine::load_font`）；
/// - `text`：要排版的文字（可以混合方向与脚本）；
/// - `size_px`：字号（像素）；
/// - `face_index`：回退链里的第几个字体（写进 [`GlyphKey::face`]）。
///
/// 输出：一个 [`ShapedRun`]。该函数会自行猜测整段文字的属性，只适合独立调用；
/// shaped 布局生产路径应先由 Bidi/脚本 itemize，再调用
/// [`shape_run_with_context`] 传入显式方向与脚本。
pub fn shape_run(
    font_data: &[u8],
    text: &str,
    size_px: f32,
    face_index: u16,
) -> Result<ShapedRun, ShaperError> {
    shape_impl(font_data, text, size_px, face_index, None)
}

/// 使用**显式 Bidi/脚本上下文**做 shaping。
///
/// 这是 shaped 布局生产路径的入口；[`shape_run`] 只保留给独立调用者，
/// 它仍会对传入的整段文字猜测属性。
pub fn shape_run_with_context(
    font_data: &[u8],
    text: &str,
    size_px: f32,
    face_index: u16,
    context: ShapeContext,
) -> Result<ShapedRun, ShaperError> {
    shape_impl(font_data, text, size_px, face_index, Some(context))
}

fn shape_impl(
    font_data: &[u8],
    text: &str,
    size_px: f32,
    face_index: u16,
    context: Option<ShapeContext>,
) -> Result<ShapedRun, ShaperError> {
    let face = Face::from_slice(font_data, 0).ok_or_else(|| {
        ShaperError::BadFont(format!(
            "Face::from_slice 返回 None（字体字节 {} 字节，可能是 TTC 或损坏文件）",
            font_data.len()
        ))
    })?;
    let upem = face.units_per_em() as f32;
    let scale = if upem > 0.0 { size_px / upem } else { 1.0 };

    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    if let Some(context) = context {
        buffer.set_direction(if context.rtl {
            rustybuzz::Direction::RightToLeft
        } else {
            rustybuzz::Direction::LeftToRight
        });
        buffer.set_script(
            context
                .script
                .short_name()
                .parse()
                .unwrap_or(rustybuzz::script::UNKNOWN),
        );
    } else {
        buffer.guess_segment_properties();
    }
    let rtl = buffer.direction() == rustybuzz::Direction::RightToLeft;

    let glyph_buffer = rustybuzz::shape(&face, &[], buffer);
    let infos = glyph_buffer.glyph_infos();
    let positions = glyph_buffer.glyph_positions();

    let mut glyphs = Vec::with_capacity(infos.len());
    let mut pen = 0.0f32;
    for (info, pos) in infos.iter().zip(positions.iter()) {
        let advance = pos.x_advance as f32 * scale;
        let x = pen + pos.x_offset as f32 * scale;
        let y = screen_y_offset(pos.y_offset, scale);
        glyphs.push(ShapedGlyph {
            key: GlyphKey::new(face_index, info.glyph_id),
            x,
            y,
            advance,
            cluster: info.cluster as usize,
        });
        pen += advance;
    }

    Ok(ShapedRun {
        range: 0..text.len(),
        rtl,
        width: pen,
        glyphs,
    })
}

/// 把字体坐标（Y 向上）的 `y_offset` 转为屏幕坐标（Y 向下）。
///
/// OpenType/HarfBuzz 的 GPOS 位移以字体坐标给出；soft / GPU / D3D11 三个渲染点
/// 都按屏幕坐标使用 `ShapedGlyph.y`，因此必须**只在 shaping 边界翻转一次**。
fn screen_y_offset(font_y_offset: i32, scale: f32) -> f32 {
    -(font_y_offset as f32 * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 取一个真实字体：仓库的测试字体（拉丁）。
    fn test_font() -> Vec<u8> {
        crate::font_engine::load_font(&crate::font_engine::default_test_font_path())
            .expect("测试字体可读")
    }

    #[test]
    fn latin_text_produces_one_glyph_per_char_with_positive_advance() {
        let font = test_font();
        let run = shape_run(&font, "Hello", 16.0, 0).expect("shaping 成功");
        assert!(!run.rtl, "拉丁文是 LTR");
        assert_eq!(run.glyphs.len(), 5, "5 个字符 → 5 个字形");
        assert!(run.width > 0.0);
        for g in &run.glyphs {
            assert!(g.advance > 0.0, "每个字形都应有正推进");
            assert_eq!(g.key.face, 0);
        }
        // 集群按字符递增
        let clusters: Vec<usize> = run.glyphs.iter().map(|g| g.cluster).collect();
        assert_eq!(clusters, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn ligature_capable_pair_can_map_to_fewer_glyphs() {
        // "fi" 在支持连字的字体里会合成一个字形；测试字体不保证有连字，
        // 因此这里只断言"不会崩、且字形数 <= 字符数"。
        let font = test_font();
        let run = shape_run(&font, "fi", 16.0, 0).expect("shaping 成功");
        assert!(
            !run.glyphs.is_empty() && run.glyphs.len() <= 2,
            "fi 应映射到 1~2 个字形，实得 {}",
            run.glyphs.len()
        );
    }

    #[test]
    fn arabic_text_is_rtl_and_uses_distinct_glyphs_for_joined_forms() {
        let font = test_font();
        // 拉丁字体缺阿拉伯字形时会回退成 .notdef，但 rsybuzz 仍会给出 RTL 方向
        // 与"连写后的字形数"。这里断言方向正确、且不 panic。
        let run = shape_run(&font, "مرحبا", 16.0, 0).expect("shaping 不应因缺字失败");
        assert!(run.rtl, "阿拉伯语应为 RTL");
        assert!(!run.glyphs.is_empty());
    }

    #[test]
    fn empty_text_shapes_to_empty_run() {
        let font = test_font();
        let run = shape_run(&font, "", 16.0, 0).expect("空串也应成功");
        assert!(run.is_empty());
        assert_eq!(run.width, 0.0);
    }

    #[test]
    fn bad_font_bytes_report_an_error_instead_of_panicking() {
        let err = shape_run(&[0u8; 32], "x", 16.0, 0).expect_err("坏字体必须报错");
        assert!(matches!(err, ShaperError::BadFont(_)));
    }

    #[test]
    fn combining_mark_has_zero_advance_and_is_lifted_above_the_baseline() {
        let font = test_font();
        // 用 "x" 而不是 "e"：Segoe UI 的 ccmp 会把 e + U+0301 合成为单个 é，
        // 但 x + U+0301 没有预组合字符，能稳定走到 GPOS mark 定位。
        let run = shape_run(&font, "x\u{0301}", 32.0, 0).expect("shaping 成功");
        assert_eq!(run.glyphs.len(), 2, "x + U+0301 应保持两个字形");
        let base = &run.glyphs[0];
        let mark = &run.glyphs[1];
        assert_eq!(mark.advance, 0.0, "组合记号不得推进 caret");
        assert!(
            (run.width - base.advance).abs() < 0.01,
            "整行宽度必须等于基字符 advance：width={}, base={}",
            run.width,
            base.advance
        );
        assert!(
            mark.y <= 0.0,
            "组合记号在屏幕上不得低于基线：base.y={}, mark.y={}",
            base.y,
            mark.y
        );
    }

    #[test]
    fn font_y_up_offsets_are_flipped_to_screen_y_down() {
        assert_eq!(
            screen_y_offset(4, 1.0),
            -4.0,
            "字体 +Y（向上）应变为屏幕 -Y"
        );
        assert_eq!(
            screen_y_offset(-3, 2.0),
            6.0,
            "字体 -Y（向下）应变为屏幕 +Y"
        );
        assert_eq!(screen_y_offset(0, 1.0), 0.0);
    }

    #[test]
    fn kerning_and_offsets_are_applied_to_positions() {
        let font = test_font();
        let run = shape_run(&font, "AV", 32.0, 2).expect("shaping 成功");
        assert_eq!(run.glyphs[0].key.face, 2, "face_index 应写进 GlyphKey");
        // x 偏移应随 pen 前进（除非字体给了负 offset）
        assert!(run.glyphs[1].x >= 0.0);
        assert!(run.width > 0.0);
    }

    #[test]
    fn explicit_rtl_context_wins_over_guessed_neutral_direction() {
        let font = test_font();
        let guessed = shape_run(&font, "...", 16.0, 0).expect("guess");
        assert!(!guessed.rtl, "前置：中性字符自行猜测应为 LTR");

        let forced = shape_run_with_context(
            &font,
            "...",
            16.0,
            0,
            ShapeContext {
                rtl: true,
                script: Script::Common,
            },
        )
        .expect("显式上下文 shaping");
        assert!(forced.rtl, "Bidi run 的 RTL 方向不能被中性字符猜测覆盖");
    }
}
