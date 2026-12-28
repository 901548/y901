//! 自研 TTF 字体引擎 —— Milestone 1：轮廓展平 + 扫描线光栅化。
//!
//! 本模块只解决"把一个字形变成覆盖度位图"，**不接图集、不做亚像素、不做 hinting**。
//!
//! 三个硬约束（来自《字体引擎战略地图》）：
//! 1. 坐标全程 **26.6 定点**（一个单位 = 1/64 px）；
//! 2. 曲线自适应展平，平坦度阈值 **0.25px**；直线段直接保留；
//! 3. 扫描线用**非零环绕规则**，半开区间 `[ymin, ymax)` 避免顶点双计。

mod engine;
mod fallback;
mod flatten;
mod raster;

pub use engine::{is_supported_font_data, MyFontEngine};
pub use flatten::{flatten_glyph, Line};
pub use raster::{rasterize, Coverage};

use std::collections::HashSet;

use crate::font::GlyphCoverage;

/// 一个光栅化好的字形。
#[derive(Clone, Debug)]
pub struct GlyphBitmap {
    /// 位图宽度（像素）。
    pub width: u32,
    /// 位图高度（像素）。
    pub height: u32,
    /// 墨迹相对 pen 原点的 x 偏移（像素）。
    pub bearing_x: i32,
    /// 墨迹位图**底边**相对基线的 y 偏移，沿用字体轮廓坐标（y 向上：
    /// 底边在基线上方时为正；下伸字形的底边可为负，例如 `'j'`）。
    ///
    /// 因此 `baseline - bearing_y` 就是位图底边在屏幕坐标（y 向下）里的行。
    pub bearing_y: i32,
    /// 前进宽度（像素）。
    pub advance: f32,
    /// 覆盖度（每像素一字节，0..=255），**行主序、自上而下**：
    /// 第 0 行是字形的**顶部**，最后一行是底部。
    ///
    /// 这条约定必须与 `bearing_y` 一起使用：
    /// `屏幕 y = round(基线) - bearing_y - height + 行号`。
    /// 早期光栅化直接输出轮廓坐标系（自下而上）的行序，而各绘制方都按
    /// “第 0 行 = 顶部”拼接，于是每个字形按自己的高度整体下移（不同高度的字
    /// 就高低不齐），文本还压到下一行。`rasterize_glyph_phased` 现在会在返回前
    /// 翻转行序，这条约定由 `tests/soft_glyphs.rs` 逐像素固定。
    pub coverage: Vec<u8>,
}

impl GlyphBitmap {
    /// 覆盖度总和 / 255 = 墨量（即"多少个全黑像素"）。
    pub fn ink_area(&self) -> f64 {
        self.coverage.iter().map(|c| *c as f64 / 255.0).sum()
    }

    /// 位图中某像素的覆盖度（越界返回 0）。坐标原点在左上角，y 向下递增。
    pub fn at(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.coverage[(y * self.width + x) as usize]
    }

    /// 非空像素的连通域个数（四连通，阈值 `thr`）。
    ///
    /// 用途：`o`/`e` 必须等于 2（外轮廓 + 内孔之间的"环"与"内部空白"）。
    pub fn components(&self, thr: u8) -> usize {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut seen = vec![false; w * h];
        let mut count = 0usize;
        let mut stack = Vec::new();
        for start in 0..w * h {
            if seen[start] || self.coverage[start] <= thr {
                continue;
            }
            count += 1;
            stack.push(start);
            seen[start] = true;
            while let Some(i) = stack.pop() {
                let (x, y) = (i % w, i / w);
                let push = |nx: usize, ny: usize, stack: &mut Vec<usize>, seen: &mut Vec<bool>| {
                    let j = ny * w + nx;
                    if !seen[j] && self.coverage[j] > thr {
                        seen[j] = true;
                        stack.push(j);
                    }
                };
                if x > 0 {
                    push(x - 1, y, &mut stack, &mut seen);
                }
                if x + 1 < w {
                    push(x + 1, y, &mut stack, &mut seen);
                }
                if y > 0 {
                    push(x, y - 1, &mut stack, &mut seen);
                }
                if y + 1 < h {
                    push(x, y + 1, &mut stack, &mut seen);
                }
            }
        }
        count
    }
}

/// 从字体字节中取一个字形并光栅化。
///
/// 输入：`font_data`（TTF/OTF 字节，必须常驻）、`ch`、`size_px`（逻辑像素字号）。
/// 返回：`None` = 字体解析失败或该字符无轮廓（空格等）。
/// 副作用：无（不写任何缓存，M1 阶段故意）。
///
/// **为什么 `Face` 每次临时构造**：`ttf_parser::Face<'a>` 借用字体字节，
/// 若把它存进结构体就得弄自引用（`ouroboros` 那类）。构造成本只是几个表偏移的计算，
/// 相对光栅化（十微秒级）可忽略。
pub fn rasterize_glyph(font_data: &[u8], ch: char, size_px: f32) -> Option<GlyphBitmap> {
    rasterize_glyph_phased(font_data, ch, size_px, 0)
}

#[inline]
fn parse_face(font_data: &[u8], face_index: u32) -> Option<ttf_parser::Face<'_>> {
    ttf_parser::Face::parse(font_data, face_index).ok()
}

/// 带**亚像素相位**的光栅化：轮廓在 x 轴平移 `phase/4` 个像素。
///
/// 输入：`phase` ∈ 0..=3（对应 0 / 0.25 / 0.5 / 0.75 px）。
/// 为什么是"真平移"而非"取整"：取整会让一行里每个字的左右间距跳 0.5px，
/// **单个字形的最大边长**（像素）。
///
/// 4096 是常见 GPU 纹理上限，也足够覆盖任何真实字体（字号 < 3000px）。
/// 超过它基本只能是字体文件损坏。
pub const MAX_GLYPH_DIM: u32 = 4096;

/// **字形的推进宽度**（像素）——直接用字体的 `hmtx`。
///
/// 为何需要它：框架的格子布局把**所有 ASCII** 算作 1 格（固定 `cell_w`），
/// 对等宽字体正确；但**比例字体**（微软雅黑、宋体等）里 i 的推进宽度只有 m 的一半，
/// 按固定格宽画就会密密匐匐地挤在一起（看起来像字在跳舞）。
///
/// 返回：`None` = 字体没有该字形（调用方应回退到格宽）。
pub fn glyph_advance_px(font_data: &[u8], ch: char, size_px: f32) -> Option<f32> {
    glyph_advance_px_in_face(font_data, 0, ch, size_px)
}

/// [`glyph_advance_px`] 的显式 collection face 版本。
pub fn glyph_advance_px_in_face(
    font_data: &[u8],
    face_index: u32,
    ch: char,
    size_px: f32,
) -> Option<f32> {
    let face = parse_face(font_data, face_index)?;
    let gid = face.glyph_index(ch)?;
    let units = face.units_per_em() as f32;
    if units <= 0.0 || size_px <= 0.0 || !size_px.is_finite() {
        return None;
    }
    let adv = face.glyph_hor_advance(gid)? as f32;
    Some(adv * size_px / units)
}

/// 主字体 advance（字体单位）的 validated variation 版本。
///
/// `FaceSlot` 驱动的引擎用它保证 `advance()` 的字体单位来自同一变体实例。
pub(crate) fn glyph_advance_units_in_face_variation(
    font_data: &[u8],
    face_index: u32,
    ch: char,
    variation: &crate::backend_font::VariationKey,
) -> Option<f32> {
    let mut face = parse_face(font_data, face_index)?;
    crate::backend_font::apply_variation(&mut face, variation).ok()?;
    let gid = face.glyph_index(ch)?;
    face.glyph_hor_advance(gid).map(f32::from)
}

/// **按字形 id 光栅化**（带亚像素相位）——shaping 路径用。
///
/// 与 [`rasterize_glyph_phased`] 的唯一区别是**跳过 cmap 查表**：
/// shaping 之后一个字符可能对应不同字形（连字/连写形），此时必须按 glyph id 光栅化，
/// 不能再拿字符重新查一遍 cmap（那会退回"每字符一个字形"的老行为）。
///
/// 返回：`None` = 字形没有轮廓（如空格）、尺寸超上限，或字体解析失败。
pub fn rasterize_gid_phased(
    font_data: &[u8],
    gid: u16,
    size_px: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    rasterize_gid_phased_in_face(font_data, 0, gid, size_px, phase)
}

/// [`rasterize_gid_phased`] 的显式 collection face 版本。
pub fn rasterize_gid_phased_in_face(
    font_data: &[u8],
    face_index: u32,
    gid: u16,
    size_px: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    let face = parse_face(font_data, face_index)?;
    rasterize_gid_with_face(&face, gid, size_px, phase)
}

/// 已解析 face 的按 gid 光栅化主体（不带 variation，默认实例）。
fn rasterize_gid_with_face(
    face: &ttf_parser::Face<'_>,
    gid: u16,
    size_px: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    let units = face.units_per_em() as f32;
    if units <= 0.0 || size_px <= 0.0 {
        return None;
    }
    let scale = size_px / units;
    rasterize_resolved(face, ttf_parser::GlyphId(gid), scale, phase)
}

/// 按 **validated variation instance** 光栅化一个 glyph。
///
/// 这是 `FaceSlot` 驱动的生产路径专用入口：轴合法性已由
/// [`crate::backend_font::FaceSlot`] 验证；这里重新应用同一份坐标后，gvar/HVAR
/// 与 MVAR 都按该实例解析，因此 shaping 与 rasterization 共享同一 identity。
///
/// 公开的 [`rasterize_gid_phased`] / [`rasterize_gid_phased_in_face`] 保持默认
/// 实例（空 variation）行为不变。
pub(crate) fn rasterize_gid_phased_in_face_variation(
    font_data: &[u8],
    face_index: u32,
    gid: u16,
    size_px: f32,
    phase: u8,
    variation: &crate::backend_font::VariationKey,
) -> Option<GlyphBitmap> {
    let mut face = parse_face(font_data, face_index)?;
    crate::backend_font::apply_variation(&mut face, variation).ok()?;
    rasterize_gid_with_face(&face, gid, size_px, phase)
}

/// **字符 → 字形 id**（含缺字替身），供调用方把字符键升级成 glyph 键。
pub fn glyph_id_of(font_data: &[u8], ch: char) -> Option<u16> {
    glyph_id_of_in_face(font_data, 0, ch)
}

/// [`glyph_id_of`] 的显式 collection face 版本。
pub fn glyph_id_of_in_face(font_data: &[u8], face_index: u32, ch: char) -> Option<u16> {
    let face = parse_face(font_data, face_index)?;
    resolve_gid(&face, ch).map(|g| g.0)
}

/// 直接 cmap 映射得到的非零 glyph id。
///
/// `None` 与 `Some(GlyphId(0))` 都表示该 face 没有有效 cmap 覆盖；
/// 这里不走缺字替身表，因为 shaping 不会替调用方改写码点。
pub(crate) fn cmap_gid_of_in_face(font_data: &[u8], face_index: u32, ch: char) -> Option<u16> {
    let face = parse_face(font_data, face_index)?;
    face.glyph_index(ch)
        .map(|glyph| glyph.0)
        .filter(|glyph| *glyph != 0)
}

/// 单字体面覆盖分类的显式 collection face 版本。
pub(crate) fn glyph_coverage_of_in_face(
    font_data: &[u8],
    face_index: u32,
    ch: char,
) -> GlyphCoverage {
    let Some(face) = parse_face(font_data, face_index) else {
        return GlyphCoverage::Missing;
    };
    classify_glyph_id_coverage(
        |candidate| face.glyph_index(candidate).map(|glyph| glyph.0),
        ch,
    )
}

/// 用“字符对应的 cmap glyph id”对覆盖情况分类。
///
/// 只有非零 glyph id 才算直接覆盖；`Some(0)` 与 `None` 一样会继续尝试缺字替身，
/// 替身仍无有效非零 glyph 时归为 [`GlyphCoverage::Missing`]。
pub(crate) fn classify_glyph_id_coverage(
    glyph_id_of: impl Fn(char) -> Option<u16>,
    ch: char,
) -> GlyphCoverage {
    classify_glyph_coverage(
        |candidate| glyph_id_of(candidate).is_some_and(|glyph| glyph != 0),
        ch,
    )
}

/// 用“字符是否有字形”的闭包对覆盖情况分类。
///
/// 抽出来是为了让“直接覆盖 / 替身覆盖 / 完全缺失”三态可以在**不依赖本机
/// 字体集合**的情况下单测；真实字体路径仍由 [`glyph_coverage_of_in_face`] 调用。
pub(crate) fn classify_glyph_coverage(has_glyph: impl Fn(char) -> bool, ch: char) -> GlyphCoverage {
    if has_glyph(ch) {
        return GlyphCoverage::Present;
    }
    match crate::font_fallback::substitute(ch) {
        Some(replacement) if has_glyph(replacement) => GlyphCoverage::Substituted { replacement },
        _ => GlyphCoverage::Missing,
    }
}

/// 解析字符对应的字形 id（缺字时走替身表）。
///
/// 直接 cmap 得到 glyph 0 时视为“没有有效直映射”，继续尝试替身；若替身也
/// 不可用，则保留原始 glyph 0，供显式 `.notdef` 光栅化路径使用。覆盖判定必须
/// 在外面过滤这个 0，不能把“能画 .notdef”当成字符被覆盖。
fn resolve_gid(face: &ttf_parser::Face<'_>, ch: char) -> Option<ttf_parser::GlyphId> {
    let direct = face.glyph_index(ch);
    if let Some(glyph) = direct.filter(|glyph| glyph.0 != 0) {
        return Some(glyph);
    }
    crate::font_fallback::substitute(ch)
        .and_then(|sub| face.glyph_index(sub))
        .filter(|glyph| glyph.0 != 0)
        .or(direct)
}

/// **光栅化一个字形**（带亚像素相位），返回覆盖度位图。
///
/// 返回：`None` = 字体里没有该字形（且替身字符也没有），或尺寸超安全上限。
pub fn rasterize_glyph_phased(
    font_data: &[u8],
    ch: char,
    size_px: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    rasterize_glyph_phased_in_face(font_data, 0, ch, size_px, phase)
}

/// [`rasterize_glyph_phased`] 的显式 collection face 版本。
pub fn rasterize_glyph_phased_in_face(
    font_data: &[u8],
    face_index: u32,
    ch: char,
    size_px: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    let face = parse_face(font_data, face_index)?;
    let gid = resolve_gid(&face, ch)?;
    let units = face.units_per_em() as f32;
    if units <= 0.0 || size_px <= 0.0 {
        return None;
    }
    let scale = size_px / units;
    rasterize_resolved(&face, gid, scale, phase)
}

/// 已解析字形 id 之后的光栅化主体（`rasterize_glyph_phased` 与
/// `rasterize_gid_phased` 共用，保证两者**逐像素一致**）。
fn rasterize_resolved(
    face: &ttf_parser::Face<'_>,
    gid: ttf_parser::GlyphId,
    scale: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    // 26.6：先用 f32 算到像素，再转 i32 定点（四舍五入，避免截断偏差）
    let size_px = scale * f32::from(face.units_per_em());
    let (lines, advance) = match flatten::flatten_glyph(face, gid, scale) {
        Some(v) => v,
        None => return rasterize_bitmap_glyph(face, gid, size_px, phase),
    };
    if lines.is_empty() {
        // 颜色 emoji（CBDT/COLR/sbix）没有可展平的轮廓，但可能有内嵌位图。
        // 先走位图路径；空格等既无轮廓也无位图的字形仍返回 None。
        return rasterize_bitmap_glyph(face, gid, size_px, phase);
    }

    // 包围盒（含 1px 留边，保证抗锯不被裁）
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for l in &lines {
        for (x, y) in [(l.x0, l.y0), (l.x1, l.y1)] {
            let x = x as f32 / 64.0;
            let y = y as f32 / 64.0;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }
    let bearing_x = min_x.floor() as i32;
    let bearing_y = min_y.floor() as i32;
    let width = (max_x.ceil() as i32 - bearing_x).max(1) as u32 + 1;
    let height = (max_y.ceil() as i32 - bearing_y).max(1) as u32 + 1;

    // **字形尺寸安全限制**：包围盒来自**字体文件里的坐标**，
    // 损坏/恶意的 TTF 可以把顶点写成巨大值，使导出图像达到数万像素。
    // 不拦就会在 `rasterize` 里 `vec![0f32; w*h]` 直接 OOM。
    // 此处拦在**分配之前**，并明确告知（而不是静默失败）。
    if width > MAX_GLYPH_DIM || height > MAX_GLYPH_DIM || !raster::area_is_safe(width, height) {
        eprintln!(
            "[y901] 字形尺寸异常，已拒绝光栅化: {}x{} (字体坐标可能损坏)",
            width, height
        );
        return None;
    }

    // 亚像素平移：phase/4 像素 = phase*16，单位仍是 26.6（1/64 px）
    let subpixel = (phase as i32 & 3) * 16;
    // 平移到位图坐标（仍然 26.6）
    let ox = (bearing_x as i64) * 64;
    let oy = (bearing_y as i64) * 64;
    let shifted: Vec<Line> = lines
        .iter()
        .map(|l| Line {
            // 亚像素平移是**向右**的：phase 越大，字形越往右
            x0: l.x0 - ox as i32 + subpixel,
            y0: l.y0 - oy as i32,
            x1: l.x1 - ox as i32 + subpixel,
            y1: l.y1 - oy as i32,
        })
        .collect();

    let cov = raster::rasterize(&shifted, width, height)?;
    Some(GlyphBitmap {
        width,
        height,
        bearing_x,
        bearing_y,
        advance: advance * scale,
        coverage: flip_rows(&cov.0, width as usize, height as usize),
    })
}

/// 把字体里的**内嵌位图字形**（CBDT/CBLC、sbix、EBLC/EBDT）转成覆盖度位图。
///
/// 为什么需要：Linux 的 NotoColorEmoji 只有 CBDT/PNG 位图，没有轮廓；
/// `flatten_glyph` 拿不到任何线段，若直接返回 `None` 就会把整串 emoji 画成空白。
/// ttf-parser 已负责选 strike 与解析 CBDT 头，这里只负责解码 PNG/BGRA、
/// 装箱到 alpha 覆盖度并缩放到目标字号。颜色位图暂按 alpha 单通道渲染
/// （图集目前没有颜色通道）；至少不再出现 tofu。
fn rasterize_bitmap_glyph(
    face: &ttf_parser::Face<'_>,
    gid: ttf_parser::GlyphId,
    size_px: f32,
    phase: u8,
) -> Option<GlyphBitmap> {
    let ppem = size_px.round().clamp(1.0, f32::from(u16::MAX)) as u16;
    let image = face.glyph_raster_image(gid, ppem)?;
    if image.width == 0 || image.height == 0 || image.pixels_per_em == 0 {
        return None;
    }

    let src_w = usize::from(image.width);
    let src_h = usize::from(image.height);
    let scale = size_px / f32::from(image.pixels_per_em);
    let out_w = (f32::from(image.width) * scale).round().max(1.0) as u32;
    let out_h = (f32::from(image.height) * scale).round().max(1.0) as u32;
    if out_w > MAX_GLYPH_DIM || out_h > MAX_GLYPH_DIM || !raster::area_is_safe(out_w, out_h) {
        eprintln!(
            "[y901] 位图字形尺寸异常，已拒绝光栅化: {}x{} (字体坐标可能损坏)",
            out_w, out_h
        );
        return None;
    }

    let coverage = decode_raster_coverage(&image, src_w, src_h)?;
    let coverage = resize_coverage(&coverage, src_w, src_h, out_w as usize, out_h as usize);

    // rustybuzz 对同一张位图的 extents 计算是
    //   y_bearing = (img.y + img.height) * scale
    // 因此 img.y 是位图**底边**相对基线的 y（向上为正），与 GlyphBitmap::bearing_y
    // 的含义一致，不能再减一次 height。
    let bearing_x = (f32::from(image.x) * scale + f32::from(phase & 3) * 0.25).round() as i32;
    let bearing_y = (f32::from(image.y) * scale).round() as i32;
    let advance = face
        .glyph_hor_advance(gid)
        .map(|a| f32::from(a) * size_px / f32::from(face.units_per_em()))
        .unwrap_or(f32::from(image.width) * scale);

    Some(GlyphBitmap {
        width: out_w,
        height: out_h,
        bearing_x,
        bearing_y,
        advance,
        coverage,
    })
}

/// 解码一张 `RasterGlyphImage` 为自上而下的 alpha 覆盖度。
fn decode_raster_coverage(
    image: &ttf_parser::RasterGlyphImage<'_>,
    width: usize,
    height: usize,
) -> Option<Vec<u8>> {
    let pixels = match image.format {
        ttf_parser::RasterImageFormat::PNG => decode_png_coverage(image.data, width, height)?,
        ttf_parser::RasterImageFormat::BitmapPremulBgra32 => {
            let data = image.data;
            if data.len() < width * height * 4 {
                return None;
            }
            let mut out = vec![0u8; width * height];
            for (i, px) in data.chunks_exact(4).enumerate() {
                out[i] = px[3];
            }
            out
        }
        ttf_parser::RasterImageFormat::BitmapGray8 => {
            if image.data.len() < width * height {
                return None;
            }
            image.data[..width * height].to_vec()
        }
        format => unpack_bitmap_bits(image.data, width, height, format)?,
    };
    Some(pixels)
}

/// 解码 CBDT/PNG 的 alpha。`normalize_to_color8()` 会把调色板/16 位样本
/// 展开成 8 位 RGB(A)，因此这里只需要处理四种常规通道。
fn decode_png_coverage(data: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if usize::try_from(info.width).ok()? != width || usize::try_from(info.height).ok()? != height {
        return None;
    }
    let raw = &buf[..info.buffer_size()];
    let count = width.checked_mul(height)?;
    let mut out = vec![0u8; count];
    match info.color_type {
        png::ColorType::Rgba => {
            for (i, px) in raw.chunks_exact(4).take(count).enumerate() {
                out[i] = px[3];
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (i, px) in raw.chunks_exact(2).take(count).enumerate() {
                out[i] = px[1];
            }
        }
        png::ColorType::Grayscale => {
            out.copy_from_slice(&raw[..count]);
        }
        png::ColorType::Rgb => {
            for (i, px) in raw.chunks_exact(3).take(count).enumerate() {
                let min = px[0].min(px[1]).min(px[2]);
                out[i] = 255 - min;
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some(out)
}

/// 解包 1/2/4 位灰度或单色位图（按行对齐或紧凑两种布局）。
fn unpack_bitmap_bits(
    data: &[u8],
    width: usize,
    height: usize,
    format: ttf_parser::RasterImageFormat,
) -> Option<Vec<u8>> {
    use ttf_parser::RasterImageFormat as F;
    let (bits, packed, mono) = match format {
        F::BitmapMono => (1u8, false, true),
        F::BitmapMonoPacked => (1u8, true, true),
        F::BitmapGray2 => (2, false, false),
        F::BitmapGray2Packed => (2, true, false),
        F::BitmapGray4 => (4, false, false),
        F::BitmapGray4Packed => (4, true, false),
        _ => return None,
    };
    let row_bits = width.checked_mul(usize::from(bits))?;
    let row_bytes = row_bits.checked_add(7)? / 8;
    if data.len() < row_bytes.checked_mul(height)? {
        return None;
    }
    let mut out = vec![0u8; width.checked_mul(height)?];
    let max = (1u16 << bits) - 1;
    let mask = max as u8;
    for y in 0..height {
        for x in 0..width {
            // byte-aligned 布局每行从字节边界开始；packed 布局把所有行位流
            // 连续排在一起，行首不一定落在字节边界。
            let bit = if packed {
                y.checked_mul(row_bits)? + x * usize::from(bits)
            } else {
                y.checked_mul(row_bytes)? * 8 + x * usize::from(bits)
            };
            let byte = data.get(bit / 8)?;
            let shift = 8 - usize::from(bits) - (bit % 8);
            let value = u16::from((*byte >> shift) & mask);
            out[y * width + x] = if mono {
                if value == 1 {
                    255
                } else {
                    0
                }
            } else {
                (value * 255 / max) as u8
            };
        }
    }
    Some(out)
}

/// 把源覆盖度缩放到目标像素尺寸；缩小时使用 box filter 求平均，
/// 放大时退化为最近邻。emoji 常用 strike 是 136ppem，缩到 16px 必须降采样。
fn resize_coverage(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }
    let mut out = vec![0u8; dst_w * dst_h];
    for dy in 0..dst_h {
        let y0 = dy * src_h / dst_h;
        let y1 = ((dy + 1) * src_h / dst_h).max(y0 + 1).min(src_h);
        for dx in 0..dst_w {
            let x0 = dx * src_w / dst_w;
            let x1 = ((dx + 1) * src_w / dst_w).max(x0 + 1).min(src_w);
            let mut sum = 0u32;
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    sum += u32::from(src[sy * src_w + sx]);
                    count += 1;
                }
            }
            out[dy * dst_w + dx] = if count == 0 { 0 } else { (sum / count) as u8 };
        }
    }
    out
}

/// 把扫描线光栅化的覆盖率**翻转成自上而下的行序**。
///
/// 为什么必须翻：`raster::rasterize` 的扫描线沿轮廓坐标系（字体 Y 向上）递增，
/// 所以它的第 0 行是字形**底部**；而所有绘制方（软后端、图集、mip）都按
/// “第 0 行 = 顶部 + 行号向下”拼接。不翻的话每个字形会以**自身高度**为偏移
/// 整体错位——正是“一行里字高低不齐、行距发紧”的成因。
fn flip_rows(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let from = (h - 1 - y) * w;
        out[y * w..(y + 1) * w].copy_from_slice(&src[from..from + w]);
    }
    out
}

/// 对扁平化后的多边形计算**带符号面积**（shoelace，单位：像素²）。
///
/// 用途：面积恒等式——`覆盖度总和/255` 必须等于 `|多边形面积|`。
/// 外圈顺时针、内孔逆时针 → 代数和 = 实际墨量（内孔被自然扣除）。
pub fn polygon_area(lines: &[Line]) -> f64 {
    let mut sum = 0.0f64;
    for l in lines {
        let x0 = l.x0 as f64 / 64.0;
        let y0 = l.y0 as f64 / 64.0;
        let x1 = l.x1 as f64 / 64.0;
        let y1 = l.y1 as f64 / 64.0;
        sum += x0 * y1 - x1 * y0;
    }
    (sum * 0.5).abs()
}

/// 一个字形的几何信息（不光栅化，供对比用）。
pub struct GlyphGeometry {
    /// 展平后的线段（已按字号缩放到 26.6 像素）。
    pub lines: Vec<Line>,
    /// 前进宽度（像素）。
    pub advance: f32,
}

/// 只取几何（不光栅化），供"面积恒等式"与对比测试使用。
pub fn glyph_geometry(font_data: &[u8], ch: char, size_px: f32) -> Option<GlyphGeometry> {
    glyph_geometry_in_face(font_data, 0, ch, size_px)
}

/// [`glyph_geometry`] 的显式 collection face 版本。
pub fn glyph_geometry_in_face(
    font_data: &[u8],
    face_index: u32,
    ch: char,
    size_px: f32,
) -> Option<GlyphGeometry> {
    let face = parse_face(font_data, face_index)?;
    let gid = face.glyph_index(ch)?;
    let units = face.units_per_em() as f32;
    let scale = size_px / units;
    let (lines, advance) = flatten::flatten_glyph(&face, gid, scale)?;
    Some(GlyphGeometry {
        lines,
        advance: advance * scale,
    })
}

/// 便利：读一个系统字体到内存（常驻）。
pub fn load_font(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("读字体失败 {path}: {e}"))
}

fn font_path_candidates(family: &str) -> &'static [(&'static str, u32)] {
    let f = family.to_ascii_lowercase();
    if f.contains("consolas") {
        &[
            ("C:\\Windows\\Fonts\\consola.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
        ]
    } else if f.contains("cascadia") {
        &[
            ("C:\\Windows\\Fonts\\CascadiaMono.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", 0),
        ]
    } else if f.contains("nsimsun") {
        &[
            ("C:\\Windows\\Fonts\\simsun.ttc", 1),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
        ]
    } else if f.contains("simsun") {
        &[
            ("C:\\Windows\\Fonts\\simsun.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
        ]
    } else if f.contains("microsoft yahei ui") || f.contains("msyh ui") {
        &[
            ("C:\\Windows\\Fonts\\msyh.ttc", 1),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
        ]
    } else if f.contains("microsoft yahei") || f.contains("msyh") {
        &[
            ("C:\\Windows\\Fonts\\msyh.ttc", 0),
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
        ]
    } else {
        &[
            ("C:\\Windows\\Fonts\\segoeui.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
        ]
    }
}

/// 根据族名解析旧字体路径与 collection face index。
///
/// 返回路径与 [`resolve_font_path`] 完全一致；`face_index` 用于在
/// TTC/OTC collection 中区分真实家族（例如 SimSun 为 face 0、NSimSun
/// 为 face 1）。这是旧字体路径的兼容补充；生产目录路径继续使用平台
/// locator 与该族名的真实 face index。
#[doc(hidden)]
pub fn resolve_font_face(family: &str) -> (String, u32) {
    for &(path, face_index) in font_path_candidates(family) {
        if std::path::Path::new(path).exists() {
            return (path.to_string(), face_index);
        }
    }
    (default_test_font_path(), 0)
}

/// 根据族名找字体文件（只支持几个常见 Windows 字体，M2 不做完整回退链）。
pub fn resolve_font_path(family: &str) -> String {
    resolve_font_face(family).0
}

/// 默认字体（**按平台选择实际存在的一个**）。
///
/// 为什么不写死一个路径：这个函数之前返回 `C:\Windows\Fonts\simsun.ttc`，
/// 一到 Linux 就报 `No such file or directory`——这是"平台无关层"里唯一该分平台的地方（资源路径）。
#[derive(Clone, Copy)]
enum PlatformFallbackFaces {
    Single,
    Ordered(&'static [u32]),
    Collection,
}

#[derive(Clone, Copy)]
struct PlatformFallbackCandidate {
    path: &'static str,
    faces: PlatformFallbackFaces,
}

const MSYH_FACES: &[u32] = &[1, 0];
const SIMSUN_FACES: &[u32] = &[0, 1];

/// 平台默认回退链。Windows 按 Win32 `platform_font_policy` 的候选顺序排列；
/// Linux 保持现有 Debian/Ubuntu、Fedora 常见路径顺序。
const PLATFORM_FALLBACK_CANDIDATES: &[PlatformFallbackCandidate] = &[
    // Windows：策略优先级的系统多语言字体。
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\segoeui.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\seguisym.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\seguiemj.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\tahoma.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\msyh.ttc",
        faces: PlatformFallbackFaces::Ordered(MSYH_FACES),
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\simsun.ttc",
        faces: PlatformFallbackFaces::Ordered(SIMSUN_FACES),
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\Nirmala.ttc",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\Nirmala.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "C:\\Windows\\Fonts\\LeelawUI.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    // Linux：Debian/Ubuntu 与 Fedora 的常见路径。
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/opentype/noto/NotoSansArabic-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/opentype/noto/NotoSansDevanagari-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/opentype/noto/NotoSansHebrew-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/opentype/noto/NotoSansThai-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoEmoji-Regular.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/symbola/Symbola.ttf",
        faces: PlatformFallbackFaces::Single,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        faces: PlatformFallbackFaces::Collection,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        faces: PlatformFallbackFaces::Collection,
    },
    PlatformFallbackCandidate {
        path: "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        faces: PlatformFallbackFaces::Collection,
    },
];

/// **平台默认回退字体链**（按优先级排序的候选路径，只返回**存在**的文件）。
///
/// 为什么需要它：主字体（NSimSun / Segoe UI / DejaVu）只覆盖拉丁+CJK，
/// 阿拉伯语、印度语系、希腊/西里尔扩展很可能一个字都没有。`shaping` 路径已经支持
/// 回退面（`push_fallback` + `GlyphKey.face`），缺的只是"去哪找这些字体"。
///
/// 这里刻意**不引入 fontconfig**：那是 C 库，会破零 C 守卫。取而代之是一张
/// 按平台列出的候选表 —— 覆盖 Windows 自带的多语言字体与主流 Linux 发行版的
/// 常见路径。找不到就返回空表（调用方按"没有回退"处理，不报错）。
///
/// 顺序即优先级：先覆盖面最广的（Segoe UI / Noto Sans），再补 CJK、阿拉伯语、
/// 希伯来语、Thai 与 emoji 专用面。Windows 的 `seguiemj.ttf` / `LeelawUI.ttf`
/// 与 Linux 的 Noto Thai / Emoji 必须进候选表，否则同一套 shaped 文本在桌面
/// 三平台上会得到不同的缺字结果。
pub fn platform_fallback_paths() -> Vec<String> {
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for candidate in PLATFORM_FALLBACK_CANDIDATES {
        if seen.insert(candidate.path) && std::path::Path::new(candidate.path).exists() {
            paths.push(candidate.path.to_string());
        }
    }
    paths
}

fn register_fallback_candidates(
    engine: &mut MyFontEngine,
    primary: Option<(&str, u32)>,
    candidates: &[PlatformFallbackCandidate],
    mut load: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> usize {
    let mut seen_faces = HashSet::new();
    let mut registered = 0usize;
    for candidate in candidates {
        let Ok(bytes) = load(candidate.path) else {
            continue;
        };
        let face_count = ttf_parser::fonts_in_collection(&bytes).unwrap_or(1);
        let indices: Vec<u32> = match candidate.faces {
            PlatformFallbackFaces::Single => vec![0],
            PlatformFallbackFaces::Ordered(faces) => faces.to_vec(),
            PlatformFallbackFaces::Collection => (0..face_count).collect(),
        };
        for face_index in indices {
            if primary == Some((candidate.path, face_index))
                || !seen_faces.insert((candidate.path, face_index))
            {
                continue;
            }
            if engine.push_fallback_face(bytes.clone(), face_index) {
                registered += 1;
            }
        }
    }
    registered
}

/// 按平台策略优先级注册回退 face，跳过主 `(path, face_index)` 并去重。
///
/// 与 [`platform_fallback_paths`] 不同，这个入口显式区分 TTC/OTC 的
/// collection face：Windows 的系统 collection 按策略族顺序注册指定 face，
/// 而不是把文件中所有 face 按文件顺序加入。主 face 不再导致整个文件被跳过；
/// 同一 collection 中策略列出的其他 face 仍可补齐。返回成功注册的回退 face 数。
#[doc(hidden)]
pub fn register_platform_fallback_faces(
    engine: &mut MyFontEngine,
    primary_path: &str,
    primary_face: u32,
) -> usize {
    register_fallback_candidates(
        engine,
        Some((primary_path, primary_face)),
        PLATFORM_FALLBACK_CANDIDATES,
        load_font,
    )
}

/// 测试/默认路径：按平台候选表返回**第一个存在**的字体文件。
///
/// 全部不存在时返回候选表第一项，让调用方的错误信息里带上路径，
/// 而不是报一个看不出原因的"找不到字体"。
pub fn default_test_font_path() -> String {
    const CANDIDATES: &[&str] = &[
        // Windows（与旧行为一致：一直用 Segoe UI）
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        // Linux（Debian/Ubuntu 常见）
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    ];
    for c in CANDIDATES {
        if std::path::Path::new(c).exists() {
            return (*c).to_string();
        }
    }
    // 都不存在时返回第一个：让调用方的错误信息里带上路径，而不是报"找不到字体"
    CANDIDATES[0].to_string()
}

/// 渲染一个字符到终端（调试用：`#` = 不透明度高，`.` = 低）。
pub fn debug_ascii(g: &GlyphBitmap) -> String {
    let mut s = String::new();
    for y in 0..g.height {
        for x in 0..g.width {
            let c = g.at(x, y);
            s.push(match c {
                0..=8 => ' ',
                9..=80 => '.',
                81..=180 => '+',
                _ => '#',
            });
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn legacy_font_candidate_mapping_keeps_collection_face_indices_exact() {
        assert_eq!(
            font_path_candidates("NSimSun")[0],
            ("C:\\Windows\\Fonts\\simsun.ttc", 1)
        );
        assert_eq!(
            font_path_candidates("SimSun")[0],
            ("C:\\Windows\\Fonts\\simsun.ttc", 0)
        );
        assert_eq!(
            font_path_candidates("Microsoft YaHei UI")[0],
            ("C:\\Windows\\Fonts\\msyh.ttc", 1)
        );
        assert_eq!(
            font_path_candidates("Microsoft YaHei")[0],
            ("C:\\Windows\\Fonts\\msyh.ttc", 0)
        );
        assert_eq!(
            font_path_candidates("Consolas")[0],
            ("C:\\Windows\\Fonts\\consola.ttf", 0)
        );
    }

    #[test]
    fn platform_fallback_candidates_follow_policy_order_and_collection_faces() {
        let windows = &PLATFORM_FALLBACK_CANDIDATES[..9];
        let paths: Vec<&str> = windows.iter().map(|candidate| candidate.path).collect();
        assert_eq!(
            paths,
            vec![
                "C:\\Windows\\Fonts\\segoeui.ttf",
                "C:\\Windows\\Fonts\\seguisym.ttf",
                "C:\\Windows\\Fonts\\seguiemj.ttf",
                "C:\\Windows\\Fonts\\tahoma.ttf",
                "C:\\Windows\\Fonts\\msyh.ttc",
                "C:\\Windows\\Fonts\\simsun.ttc",
                "C:\\Windows\\Fonts\\Nirmala.ttc",
                "C:\\Windows\\Fonts\\Nirmala.ttf",
                "C:\\Windows\\Fonts\\LeelawUI.ttf",
            ]
        );
        let PlatformFallbackFaces::Ordered(msyh) = windows[4].faces else {
            panic!("msyh.ttc 必须使用显式策略 face 顺序");
        };
        assert_eq!(msyh, &[1, 0], "Microsoft YaHei UI 必须先于普通 YaHei");
        let PlatformFallbackFaces::Ordered(simsun) = windows[5].faces else {
            panic!("simsun.ttc 必须使用显式策略 face 顺序");
        };
        assert_eq!(simsun, &[0, 1], "SimSun 必须先于 NSimSun");
        assert!(matches!(windows[0].faces, PlatformFallbackFaces::Single));
        assert!(PLATFORM_FALLBACK_CANDIDATES[windows.len()..]
            .iter()
            .any(|candidate| candidate.path.contains("NotoSansCJK-Regular.ttc")));
    }

    #[test]
    fn register_fallback_candidates_skips_primary_face_and_deduplicates() {
        let mut engine = MyFontEngine::new_with_face(
            crate::test_fonts::latin(),
            0,
            16.0,
            y901_ui::Size::new(8.0, 16.0),
        )
        .expect("fixture engine");
        let candidates = [
            PlatformFallbackCandidate {
                path: "primary.ttc",
                faces: PlatformFallbackFaces::Ordered(&[1, 0]),
            },
            PlatformFallbackCandidate {
                path: "primary.ttc",
                faces: PlatformFallbackFaces::Ordered(&[1, 0]),
            },
            PlatformFallbackCandidate {
                path: "fallback.ttf",
                faces: PlatformFallbackFaces::Single,
            },
            PlatformFallbackCandidate {
                path: "missing.ttf",
                faces: PlatformFallbackFaces::Single,
            },
        ];
        let registered = register_fallback_candidates(
            &mut engine,
            Some(("primary.ttc", 1)),
            &candidates,
            |path| match path {
                "primary.ttc" => Ok(crate::test_fonts::collection()),
                "fallback.ttf" => Ok(crate::test_fonts::cjk()),
                _ => Err("missing fixture".to_string()),
            },
        );
        assert_eq!(registered, 2);
        assert_eq!(engine.fallback_count(), 2);
        assert_eq!(engine.font_face_index_for(1), Some(0));
        assert_eq!(engine.font_face_index_for(2), Some(0));
    }

    #[test]
    fn glyph_zero_is_never_valid_cmap_coverage() {
        assert_eq!(
            classify_glyph_id_coverage(|_| None, 'A'),
            GlyphCoverage::Missing
        );
        assert_eq!(
            classify_glyph_id_coverage(|_| Some(0), 'A'),
            GlyphCoverage::Missing
        );
        assert_eq!(
            classify_glyph_id_coverage(|_| Some(7), 'A'),
            GlyphCoverage::Present
        );

        let minus = '\u{2212}';
        assert_eq!(
            classify_glyph_id_coverage(|ch| (ch == '-').then_some(0), minus),
            GlyphCoverage::Missing,
            "替身映射到 glyph 0 也不能算覆盖"
        );
        assert_eq!(
            classify_glyph_id_coverage(|ch| (ch == '-').then_some(3), minus),
            GlyphCoverage::Substituted { replacement: '-' }
        );
    }
}
