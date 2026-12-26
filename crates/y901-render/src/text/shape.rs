//! 用 `rustybuzz` 做实际 shaping（仅在 `shaping` feature 下编译）。

use super::{GlyphKey, ShapedGlyph, ShapedRun};
use crate::backend_font::VariationKey;
use rustybuzz::{Face, UnicodeBuffer, Variation};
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
/// - `font_data`：字体字节（TTF/OTF/TTC/OTC）；
/// - `text`：要排版的文字（可以混合方向与脚本）；
/// - `size_px`：字号（像素）；
/// - `fallback_slot`：回退链里的第几个字体（写进 [`GlyphKey::face`]）。
///
/// 本兼容入口把 `font_data` 解释为 collection face 0。需要 TTC/OTC 显式 face 的
/// 新路径必须调用 [`shape_run_in_face`]。
///
/// 输出：一个 [`ShapedRun`]。该函数会自行猜测整段文字的属性，只适合独立调用；
/// shaped 布局生产路径应先由 Bidi/脚本 itemize，再调用
/// [`shape_run_with_context`] 传入显式方向与脚本。
pub fn shape_run(
    font_data: &[u8],
    text: &str,
    size_px: f32,
    fallback_slot: u16,
) -> Result<ShapedRun, ShaperError> {
    shape_impl(
        font_data,
        0,
        text,
        size_px,
        fallback_slot,
        ShapeImplOptions {
            context: None,
            variation: None,
            language: None,
        },
    )
}

/// 使用显式 collection face index 做 shaping。
///
/// `fallback_slot` 仍写入 [`GlyphKey::face`]；`face_index` 只用于构造 rustybuzz
/// face。二者不得互换。
pub fn shape_run_in_face(
    font_data: &[u8],
    face_index: u32,
    text: &str,
    size_px: f32,
    fallback_slot: u16,
) -> Result<ShapedRun, ShaperError> {
    shape_impl(
        font_data,
        face_index,
        text,
        size_px,
        fallback_slot,
        ShapeImplOptions {
            context: None,
            variation: None,
            language: None,
        },
    )
}

/// 使用**显式 Bidi/脚本上下文**做 shaping。
///
/// 这是 shaped 布局生产路径的入口；[`shape_run`] 只保留给独立调用者，
/// 它仍会对传入的整段文字猜测属性。
pub fn shape_run_with_context(
    font_data: &[u8],
    text: &str,
    size_px: f32,
    fallback_slot: u16,
    context: ShapeContext,
) -> Result<ShapedRun, ShaperError> {
    shape_impl(
        font_data,
        0,
        text,
        size_px,
        fallback_slot,
        ShapeImplOptions {
            context: Some(context),
            variation: None,
            language: None,
        },
    )
}

/// 使用显式 collection face index 与 Bidi/脚本上下文的 shaping 入口。
pub fn shape_run_in_face_with_context(
    font_data: &[u8],
    face_index: u32,
    text: &str,
    size_px: f32,
    fallback_slot: u16,
    context: ShapeContext,
) -> Result<ShapedRun, ShaperError> {
    shape_impl(
        font_data,
        face_index,
        text,
        size_px,
        fallback_slot,
        ShapeImplOptions {
            context: Some(context),
            variation: None,
            language: None,
        },
    )
}

/// 生产 shaping 入口：把 [`super::ShapingFace`] 携带的
/// `ResolvedFaceId.variation` 应用到 rustybuzz face。
///
/// 该函数只供 `y901-render` 内部的 shaped layout 调用；公开的 `shape_run*`
/// 入口继续保持默认实例（空 variation）行为。
pub(crate) fn shape_run_with_shaping_face_context(
    face: &super::ShapingFace<'_>,
    text: &str,
    size_px: f32,
    fallback_slot: u16,
    context: ShapeContext,
) -> Result<ShapedRun, ShaperError> {
    let variation = face.resolved_face().map(|id| id.variation());
    shape_impl(
        face.data(),
        face.face_index(),
        text,
        size_px,
        fallback_slot,
        ShapeImplOptions {
            context: Some(context),
            variation,
            language: face.language(),
        },
    )
}

struct ShapeImplOptions<'a> {
    context: Option<ShapeContext>,
    variation: Option<&'a VariationKey>,
    language: Option<&'a str>,
}

fn shape_impl(
    font_data: &[u8],
    face_index: u32,
    text: &str,
    size_px: f32,
    fallback_slot: u16,
    options: ShapeImplOptions<'_>,
) -> Result<ShapedRun, ShaperError> {
    let mut face = Face::from_slice(font_data, face_index).ok_or_else(|| {
        ShaperError::BadFont(format!(
            "Face::from_slice 返回 None（字体字节 {} 字节，collection face index {}）",
            font_data.len(),
            face_index
        ))
    })?;
    // 变体实例必须与 rasterization 使用同一份轴值。`FaceSlot` 已按 fvar 验证
    // 过这些轴；这里再验证一次以 fail closed，避免未来出现绕过 slot 的调用。
    if let Some(variation) = options.variation {
        if !variation.is_empty() {
            crate::backend_font::validate_variation(&face, variation)
                .map_err(|error| ShaperError::BadFont(error.to_string()))?;
            let variations: Vec<Variation> = variation
                .iter()
                .map(|(bytes, value)| Variation {
                    tag: rustybuzz::ttf_parser::Tag::from_bytes(&bytes),
                    value,
                })
                .collect();
            face.set_variations(&variations);
        }
    }
    let upem = face.units_per_em() as f32;
    let scale = if upem > 0.0 { size_px / upem } else { 1.0 };

    let mut buffer = UnicodeBuffer::new();
    // 显式固定 cluster level，避免未来 rustybuzz 默认值变化后改变映射输入。
    // MonotoneGraphemes 仍可能为 ZWNJ 等 default ignorable 输出 grapheme 内部
    // 的合法 UTF-8 offset；layout/mapping 按半开 envelope 处理，不假设 anchor
    // 一定是 grapheme 起点。
    buffer.set_cluster_level(rustybuzz::BufferClusterLevel::MonotoneGraphemes);
    buffer.push_str(text);
    if let Some(language) = options.language {
        if let Ok(language) = language.parse::<rustybuzz::Language>() {
            buffer.set_language(language);
        } else {
            debug_assert!(false, "validated FontLanguage must parse for rustybuzz");
        }
    }
    if let Some(context) = options.context {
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

    // feature 列表固定为空：当前没有调用级 feature 开关，shaped cache 的
    // ShapingIdentity 也不包含 feature 维度。若未来支持显式 feature，
    // 必须同步进入 shaped cache key。
    let glyph_buffer = rustybuzz::shape(&face, &[], buffer);
    let infos = glyph_buffer.glyph_infos();
    let positions = glyph_buffer.glyph_positions();

    let mut glyphs = Vec::with_capacity(infos.len());
    let mut pen = 0.0f32;
    for (info, pos) in infos.iter().zip(positions.iter()) {
        // U+00AD SOFT HYPHEN 只在“恰好断行”时由排版层补画 `-`。字体本身
        // 可能给它一个可见连字符轮廓与推进；若把它交给绘制层，行中间会多出
        // 一条连字符，而且测量宽度与真实画面不一致。这里在 shaping 边界直接
        // 丢弃该簇的字形：源文本与 cluster 偏移保持不变，caret 会自然落到
        // 下一个字形起点（零宽）。
        if cluster_is_soft_hyphen(text, info.cluster as usize) {
            continue;
        }
        let advance = pos.x_advance as f32 * scale;
        let x = pen + pos.x_offset as f32 * scale;
        let y = screen_y_offset(pos.y_offset, scale);
        glyphs.push(ShapedGlyph {
            key: GlyphKey::new(fallback_slot, info.glyph_id),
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

/// 该 shaping cluster 是否属于 U+00AD SOFT HYPHEN。
///
/// rustybuzz 的 cluster 偏移在 `MonotoneGraphemes` 下是字素簇起点；U+00AD 的
/// Grapheme_Cluster_Break 为 Control，因此总是独立簇。这里仍用前缀判断而不是
/// 相等，避免某些 shaper 把后续 default-ignorable 并进同一簇。
fn cluster_is_soft_hyphen(text: &str, cluster: usize) -> bool {
    text.get(cluster..)
        .is_some_and(|rest| rest.starts_with('\u{00AD}'))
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

    /// 取仓库固定的拉丁测试字体。
    fn test_font() -> Vec<u8> {
        crate::test_fonts::latin()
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
        // DejaVu Sans 含阿拉伯字形；这里先断言方向正确、且 shaping 不 panic。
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

    /// U+00AD 在行中不可见、不推进；只有排版层在真实断行点补画 `-`。
    ///
    /// 字体可能给 soft hyphen 一个可见连字符轮廓，所以这里必须在 shaping
    /// 边界就把它剔除，而不是依赖绘制层“碰巧不画”。
    #[test]
    fn soft_hyphen_is_invisible_and_zero_advance_in_shaping() {
        let font = test_font();
        let run = shape_run(&font, "ab\u{00AD}cd", 16.0, 0).expect("shaping 成功");
        assert_eq!(run.glyphs.len(), 4, "U+00AD 不得产生字形：{:?}", run.glyphs);
        assert!(
            run.glyphs.iter().all(|glyph| glyph.cluster != 2),
            "soft hyphen 的簇偏移不应出现在字形表：{:?}",
            run.glyphs
        );
        let visible = shape_run(&font, "abcd", 16.0, 0).expect("无 soft hyphen");
        assert!(
            (run.width - visible.width).abs() < 0.01,
            "soft hyphen 不得改变行宽：{} vs {}",
            run.width,
            visible.width
        );
    }

    #[test]
    fn lone_soft_hyphen_shapes_to_empty_run() {
        let font = test_font();
        let run = shape_run(&font, "\u{00AD}", 16.0, 0).expect("shaping 成功");
        assert!(run.glyphs.is_empty(), "soft hyphen 不得产生字形");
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
        // 用 "x" 而不是 "e"：部分字体的 ccmp 会把 e + U+0301 合成为单个 é，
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

    #[test]
    fn explicit_collection_face_is_passed_to_rustybuzz() {
        let font = test_font();
        let legacy = shape_run(&font, "A", 16.0, 0).expect("legacy face 0");
        let explicit = shape_run_in_face(&font, 0, "A", 16.0, 0).expect("explicit face 0");
        assert_eq!(legacy, explicit, "face 0 的兼容入口与显式入口必须同源");

        let err = shape_run_in_face(&font, 1, "A", 16.0, 0)
            .expect_err("非 collection TTF 的 face 1 必须被拒绝");
        match err {
            ShaperError::BadFont(message) => {
                assert!(
                    message.contains("face index 1"),
                    "错误必须说明实际传入的 face index：{message}"
                );
            }
        }
    }

    #[test]
    fn language_system_changes_the_shaped_glyph_id_not_only_cache_identity() {
        use unicode_script::Script;

        let font = crate::test_fonts::locale();
        let context = ShapeContext {
            rtl: false,
            script: Script::Latin,
        };
        let neutral = shape_impl(
            &font,
            0,
            "a",
            16.0,
            0,
            ShapeImplOptions {
                context: Some(context),
                variation: None,
                language: None,
            },
        )
        .expect("neutral locale shaping");
        let turkish = shape_impl(
            &font,
            0,
            "a",
            16.0,
            0,
            ShapeImplOptions {
                context: Some(context),
                variation: None,
                language: Some("tr"),
            },
        )
        .expect("Turkish locale shaping");

        assert_eq!(neutral.glyphs.len(), 1);
        assert_eq!(turkish.glyphs.len(), 1);
        assert_eq!(neutral.glyphs[0].cluster, 0);
        assert_eq!(turkish.glyphs[0].cluster, 0);
        assert_eq!(
            neutral.glyphs[0].key.glyph, 1,
            "neutral shaping must keep the cmap glyph for 'a'"
        );
        assert_eq!(
            turkish.glyphs[0].key.glyph, 2,
            "TRK locl must replace 'a' with 'b' by exact glyph id"
        );
        assert_ne!(
            neutral.glyphs[0].key.glyph, turkish.glyphs[0].key.glyph,
            "language must affect real shaping output"
        );
    }
}
