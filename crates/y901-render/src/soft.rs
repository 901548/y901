//! 纯 CPU 软渲染后端（Step 1）。
//!
//! **目标**：把"画到窗口"这一步从 GPU 上摆脱，字体仍用 DirectWrite（图集在 `TextEngine` 里）。
//!
//! 设计要点：
//! 1. 一块 `Vec<u32>` 帧缓冲（每像素 `0xAARRGGBB`，内存里就是 B,G,R,A），尺寸跟随窗口；
//! 2. 手写扫描线光栅化：实心、渐变、SDF 圆角（含 1px 抗锯）、字形图集拼贴；
//! 3. 混合用标准源超并发（straight alpha），与 GPU 侧 `lerp` 一致；
//! 4. 呈现用 GDI `StretchDIBits`（不要求 D3D）。
//!
//! 为什么先不动字体：字形光栅化需要 TTF 解析 + 贝塞尔离散化，
//! 那是 Step 2；本轮先把"图元 + 呈现"这两段彻底搬到 CPU。

use std::collections::BTreeMap;

use y901_ui::theme::Theme;
#[cfg(feature = "shaping")]
use y901_ui::TextGlyph;
use y901_ui::{
    Affine2D, BlendMode, Color, Edges, FontGeneration, FontMetrics, LayerMask, LayerSpec, Pos,
    Rect, RenderCtx, ShapedLineLayout, ShapedLineMetrics, Size, TextDirection, TextMetrics,
    TextRun, TextStyle, TypographyStyle,
};

#[cfg(feature = "shaping")]
use crate::backend_font::FontSelectionRequest;
use crate::backend_font::{FaceSlotError, FontCatalog, FontContext};
use crate::composite::{
    composite_premultiplied, expand_gaussian_blur_bounds, layer_geometry, mask_factor,
};
use crate::font::{FontEngine, GlyphCoverage};
use crate::gaussian::gaussian_kernel;

/// 每个字体配置最多输出的缺字诊断行数。
///
/// 计数表仍保留全部字符与出现次数；上限只约束 stderr，避免粘贴一大段
/// 互异缺字码点时把日志刷爆。
const MAX_MISSING_GLYPH_LOGS: usize = 64;

/// `char → GlyphCoverage` 纯缓存条目上限；到高水位后整体清空并重新查询。
///
/// 该表不承载缺字计数或日志语义，清空只会增加一次 cmap 查询。
const COVERAGE_CACHE_CAPACITY: usize = 4096;

/// 离屏 layer 的最大嵌套深度。
///
/// 参考实现为每层分配整视口缓冲；不设上限时异常调用方的深层嵌套会让内存
/// 成倍放大。超过上限的 `push_layer` 仍然压入一个无效占位层，保证
/// `pop_layer` 配对语义不变，内容按 fail-closed 丢弃。
const MAX_LAYER_DEPTH: usize = 8;

/// 一个 32 位像素（存储为 `0xAARRGGBB`，适后直接交给 GDI）。
type Px = u32;

#[inline]
fn pack(c: Color, cov: f32, opacity: f32) -> Px {
    let a = (c.a.clamp(0.0, 1.0) * cov.clamp(0.0, 1.0) * opacity.clamp(0.0, 1.0) * 255.0).round()
        as u32;
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Source-over 合成（**按直通 alpha 存储**）。
///
/// 不透明目标（`da == 255`）走原来的无除法快路径：
/// `out_c = (src_c*sa + dst_c*(1-sa))`，`out_a = 255`。软后端正常上屏路径
/// 每帧都由 `clear()` 填成不透明清屏色，因此文字/图形的像素基线与性能不变。
///
/// 半透明目标走严格直通 alpha source-over：
/// `out_a = sa + da*(1-sa)`，
/// `out_c = (src_c*sa + dst_c*da*(1-sa)) / out_a`。
/// 这段只在离屏/半透明合成时进入，用整数分子分母一次除法，避免整屏快路径退化。
#[inline]
fn blend(dst: Px, src: Px) -> Px {
    let sa = (src >> 24) & 0xff;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let inv = 255 - sa;
    let da = (dst >> 24) & 0xff;
    if da != 255 {
        // out_a = sa + da*inv/255；这里把颜色与 alpha 同乘 255 消去分母：
        //   out_c = (src*sa*255 + dst*da*inv) / (sa*255 + da*inv)
        // denom 最大 65025、分子最大 16.6M，u32 足够。
        let denom = sa * 255 + da * inv;
        if denom == 0 {
            return 0;
        }
        let a = (denom + 127) / 255;
        let rb = |shift: u32| -> u32 {
            let s = (src >> shift) & 0xff;
            let d = (dst >> shift) & 0xff;
            (s * sa * 255 + d * da * inv + denom / 2) / denom
        };
        return (a << 24) | (rb(16) << 16) | (rb(8) << 8) | rb(0);
    }
    let rb = |shift: u32| -> u32 {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        (s * sa + d * inv + 127) / 255
    };
    let a = sa + da * inv / 255;
    (a << 24) | (rb(16) << 16) | (rb(8) << 8) | rb(0)
}

/// 预乘 alpha 的逐通道相加（`ONE / ONE`）在直通 alpha 缓冲上的等价结果。
///
/// 先把目标与源都转换到预乘空间相加并钳制到 1，再按相加后的 alpha 转回直通
/// alpha 存储。RGB 与 alpha 同时相加；源 alpha 为 0 时保持目标不变。
#[inline]
fn blend_add(dst: Px, src: Px) -> Px {
    let sa = (src >> 24) & 0xff;
    if sa == 0 {
        return dst;
    }
    let da = (dst >> 24) & 0xff;
    let out_a = (da + sa).min(255);
    if out_a == 0 {
        return 0;
    }
    let rb = |shift: u32| -> u32 {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        let premul = (d * da + s * sa).min(255 * 255);
        ((premul + out_a / 2) / out_a).min(255)
    };
    (out_a << 24) | (rb(16) << 16) | (rb(8) << 8) | rb(0)
}

/// straight-alpha `Px` 转预乘浮点 RGBA（各通道 `[0, 1]`）。
#[inline]
fn premul_from_px(px: Px) -> [f32; 4] {
    let a = ((px >> 24) & 0xff) as f32 / 255.0;
    let r = ((px >> 16) & 0xff) as f32 / 255.0;
    let g = ((px >> 8) & 0xff) as f32 / 255.0;
    let b = (px & 0xff) as f32 / 255.0;
    [r * a, g * a, b * a, a]
}

/// 预乘浮点 RGBA 转 straight-alpha `Px`；alpha 量化到 0 时返回透明黑。
#[inline]
fn px_from_premul(premul: [f32; 4]) -> Px {
    let a = if premul[3].is_finite() {
        premul[3].clamp(0.0, 1.0)
    } else {
        0.0
    };
    let a8 = (a * 255.0).round().clamp(0.0, 255.0) as u32;
    if a8 == 0 {
        return 0;
    }
    let channel = |value: f32| -> u32 {
        let value = if value.is_finite() {
            value.clamp(0.0, a)
        } else {
            0.0
        };
        ((value / a) * 255.0).round().clamp(0.0, 255.0) as u32
    };
    (a8 << 24) | (channel(premul[0]) << 16) | (channel(premul[1]) << 8) | channel(premul[2])
}

/// 在预乘 RGBA 区域上做双线性采样，区域外按透明黑处理。
///
/// 坐标 `sx/sy` 是连续像素坐标：区域第 `i` 个 texel 的中心位于 `i + 0.5`。
fn sample_premul_region(
    data: &[[f32; 4]],
    width: usize,
    height: usize,
    sx: f32,
    sy: f32,
) -> [f32; 4] {
    if width == 0 || height == 0 || !sx.is_finite() || !sy.is_finite() {
        return [0.0; 4];
    }
    let fx = sx - 0.5;
    let fy = sy - 0.5;
    if !fx.is_finite() || !fy.is_finite() {
        return [0.0; 4];
    }
    let x0 = fx.floor();
    let y0 = fy.floor();
    let tx = fx - x0;
    let ty = fy - y0;
    let xi = x0 as i64;
    let yi = y0 as i64;
    let at = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
            [0.0; 4]
        } else {
            data[y as usize * width + x as usize]
        }
    };
    let p00 = at(xi, yi);
    let p10 = at(xi + 1, yi);
    let p01 = at(xi, yi + 1);
    let p11 = at(xi + 1, yi + 1);
    let mut out = [0.0f32; 4];
    for channel in 0..4 {
        let top = p00[channel] * (1.0 - tx) + p10[channel] * tx;
        let bottom = p01[channel] * (1.0 - tx) + p11[channel] * tx;
        out[channel] = top * (1.0 - ty) + bottom * ty;
    }
    out
}

/// 在 straight-alpha `Px` 图层缓冲上做预乘双线性采样。
///
/// 坐标约定与 [`sample_premul_region`] 相同；区域外按透明黑处理。返回值为
/// straight-alpha `Px`，供后续按既有整数或 W3C 公式合成。
fn sample_layer_px(data: &[Px], width: usize, height: usize, sx: f32, sy: f32) -> Px {
    if width == 0 || height == 0 || !sx.is_finite() || !sy.is_finite() {
        return 0;
    }
    let fx = sx - 0.5;
    let fy = sy - 0.5;
    if !fx.is_finite() || !fy.is_finite() {
        return 0;
    }
    let x0 = fx.floor();
    let y0 = fy.floor();
    let tx = fx - x0;
    let ty = fy - y0;
    let xi = x0 as i64;
    let yi = y0 as i64;
    let at = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
            [0.0; 4]
        } else {
            premul_from_px(data[y as usize * width + x as usize])
        }
    };
    let p00 = at(xi, yi);
    let p10 = at(xi + 1, yi);
    let p01 = at(xi, yi + 1);
    let p11 = at(xi + 1, yi + 1);
    let mut out = [0.0f32; 4];
    for channel in 0..4 {
        let top = p00[channel] * (1.0 - tx) + p10[channel] * tx;
        let bottom = p01[channel] * (1.0 - tx) + p11[channel] * tx;
        out[channel] = top * (1.0 - ty) + bottom * ty;
    }
    px_from_premul(out)
}

#[cfg(test)]
mod blend_tests {
    use super::{blend, blend_add};

    #[test]
    fn opaque_destination_keeps_the_fast_path_pixels() {
        // 保持既有像素基线：不透明底仍走无除法公式。
        assert_eq!(blend(0xFF10_2030, 0x8040_A0B0), 0xFF28_6070);
    }

    #[test]
    fn transparent_destination_preserves_the_source_exactly() {
        assert_eq!(blend(0x0000_0000, 0x8040_2010), 0x8040_2010);
    }

    #[test]
    fn translucent_over_translucent_uses_straight_alpha_source_over() {
        // 手工按 out_c = (s*sa + d*da*(1-sa)) / out_a 逐项算出的期望值。
        assert_eq!(blend(0x8040_6080, 0x80C0_2040), 0xC095_3555);
    }

    #[test]
    fn add_clamps_premultiplied_channels_and_alpha() {
        // dst premul (128,64,32)，src premul (128,128,128)；相加后 alpha
        // 钳制为 255，premul RGB 钳制为 (255,192,160)。
        assert_eq!(blend_add(0xFF80_4020, 0x80FF_FFFF), 0xFFFF_C0A0);
        // 两个 64 alpha 的红色相加：out alpha=128，premul 红=128 -> straight 红=255。
        assert_eq!(blend_add(0x40FF_0000, 0x40FF_0000), 0x80FF_0000);
    }

    #[test]
    fn add_handles_translucent_straight_alpha_and_zero_source() {
        // (64,96,128)@128 + (192,32,64)@128 -> alpha 钳制 255，
        // 直通 RGB = (129,64,96)。
        assert_eq!(blend_add(0x8040_6080, 0x80C0_2040), 0xFF81_4060);
        assert_eq!(blend_add(0x8040_6080, 0x00FF_FFFF), 0x8040_6080);
        assert_eq!(blend_add(0x0000_0000, 0x0000_0000), 0);
    }

    #[test]
    fn add_into_transparent_destination_ignores_destination_rgb() {
        assert_eq!(blend_add(0x0000_0000, 0x8040_2010), 0x8040_2010);
        assert_eq!(
            blend_add(0x00FF_FFFF, 0x8040_2010),
            0x8040_2010,
            "直通 alpha 目标 alpha=0 时，残留 RGB 不得泄漏进预乘相加"
        );
    }
}

/// 圆角矩形的 SDF：`q = |p - center| - half + r`，`d = min(max(qx,qy),0)+|max(q,0)|-r`。
#[inline]
fn round_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hw + r;
    let qy = (py - cy).abs() - hh + r;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    qx.max(qy).min(0.0) + outside - r
}

/// 离屏 layer 记录（[`RenderCtx::push_layer`] 的实现）。
///
/// 参考实现使用与视口等大的 straight-alpha 缓冲，优先保证合成语义正确而不是性能。
/// `bounds` 已与视口和压栈时的设备空间 clip 求交；`previous_buf` 保存父缓冲，
/// 三个深度用于在弹栈时丢弃调用方遗留在 layer 内的 clip/transform/opacity。
struct SoftLayer {
    /// 父缓冲；`None` 表示过深嵌套的占位层，从未换出父缓冲。
    previous_buf: Option<Vec<Px>>,
    /// 图层内容录制与局部裁剪使用的设备像素边界。
    local_bounds: Rect,
    /// 合成到父目标时允许写入的设备像素边界。
    output_bounds: Rect,
    opacity: f32,
    blend: BlendMode,
    mask: Option<LayerMask>,
    transform: Option<Affine2D>,
    blur_sigma: f32,
    clip_depth: usize,
    transform_depth: usize,
    opacity_depth: usize,
    valid: bool,
}

/// 纯 CPU 后端。
pub struct SoftBackend {
    width: u32,
    height: u32,
    /// 帧缓冲：`0xAARRGGBB`。
    buf: Vec<Px>,
    /// 剪辀栈 / 变换栈 / 悬停 / 主题 / 动画：与 D3D 后端共用。
    state: crate::render_state::RenderState,
    textures: std::collections::HashMap<y901_ui::image::TextureId, (u32, u32, Vec<u8>, u32)>,
    /// 静态图片的 mip 级（**只存 L1 及以上**：L0 就是 `textures` 里的原始字节）。
    ///
    /// 为何不存 L0：存一份就多占 `w*h*4` 字节，而 `level == 0` 的路径**必须**和改造前
    /// 逐字节相同（否则的哈希门禁会报“渲染回归”但实际上什么都没变）。
    mips: std::collections::HashMap<y901_ui::image::TextureId, Vec<crate::mip::RgbaMipLevel>>,
    next_texture: u64,
    text: Box<dyn super::font::FontEngine>,
    cell: Size,
    /// 字体内容版本；`set_font` 递增，供上层布局缓存失效。
    font_revision: u64,
    /// 字体上下文身份与 revision（T1）：真实 `FontGeneration` 的来源。
    font_context: FontContext,
    /// **DPI 缩放（物理 / 逻辑）**。默认 1.0（X11 / 测试），
    /// 由平台层在窗口创建后注入（Windows 软渲染 fallback 也注入）。
    dpi_scale: f32,
    /// 本帧清屏用的背景色（与 GPU 清屏色一致：0.02,0.02,0.03）。
    clear_color: Color,

    /// **是否按字体的真实字宽推进**（比例字体用）。
    ///
    /// 默认 `false` = **格宽布局**（所有 ASCII 占 1 格）——桌面与 GPU 路径因此逐像素不变。
    /// web 端启用后字符按字体自身的 `hmtx` 推进，比例字体才不会挤在一起。
    proportional_text: bool,
    /// 非粗体文本行是否使用 SSSE3 混合（仅 x86_64 且 CPU 支持时为真）。
    text_simd: bool,

    /// 水平渐变的**每列颜色缓存**（复用，避免每次绘制都分配）。
    ///
    /// 只在 `fill_gradient_rect_dir` 的"水平渐变"快路里用：那里的颜色逐列恒定，
    /// 算一遍再按行铺即可（行数通常远多于列数）。
    grad_lut: Vec<u32>,

    /// 文本覆盖率→像素的 256 项 LUT 缓存。
    ///
    /// 一屏通常有几十到上百次 `draw_text`，但前景色与透明度往往只有少数几种。
    /// 每调用一次就重算 256 次 `pack` 会白白消耗浮点运算；这里按精确位模式缓存，
    /// 绘制时直接借用，避免每个 `draw_text` 复制 1 KiB。
    text_lut: [Px; 256],
    /// `[fg.r, fg.g, fg.b, fg.a, opacity]` 的 `f32` 位模式；全 `u32::MAX` = 未初始化。
    text_lut_key: [u32; 5],
    /// 字符 → 当前字体链的覆盖分类缓存。
    ///
    /// 缺字查询要解析 cmap，不能每帧对同一字符重复做。字体只在 [`Self::set_font`]
    /// 时替换，因此那时必须整体清空。
    coverage_cache: BTreeMap<char, GlyphCoverage>,
    /// 完全缺字字符 → 实际绘制次数（去重统计，次数不丢）。
    missing_glyph_counts: BTreeMap<char, u64>,
    /// 已经输出过诊断日志的缺字条目数（每个字符最多一条，受全局上限约束）。
    missing_glyph_log_count: usize,
    /// 是否已经为“达到日志上限”输出过一条汇总。
    missing_glyph_log_capped: bool,
    /// 替身映射 → 实际绘制次数（诊断用；替身不算缺字）。
    substituted_glyph_counts: BTreeMap<(char, char), u64>,
    /// shaping 后的行布局缓存。布局只取决于文本与最终字号，和原点/颜色/裁剪无关。
    #[cfg(feature = "shaping")]
    shaped_layouts: std::sync::Mutex<Vec<Option<std::sync::Arc<CachedShapedLayout>>>>,
    /// shaped-layout 缓存 LRU 时钟；只在缓存锁内更新。
    #[cfg(feature = "shaping")]
    shaped_layout_clock: std::sync::atomic::AtomicU64,
    /// 离屏 layer 栈（[`RenderCtx::push_layer`]）；参考实现使用视口等大缓冲。
    layers: Vec<SoftLayer>,
}

use crate::font::{glyph_top, strike_through_y};

/// 采样 L0 位图到缩小后的目标像素，使用像素中心映射并夹紧边界。
///
/// 朴素的 `dst * source / target` 在非整数缩放下可能永远不访问源图末行，
/// 特别是 `s=0.75` 且维度取整时会切掉真实墨迹底行。
#[inline]
fn center_sample_index(dst: u32, source_len: u32, target_len: u32) -> u32 {
    debug_assert!(source_len > 0 && target_len > 0);
    ((((dst as f32 + 0.5) * source_len as f32) / target_len as f32).floor() as u32)
        .min(source_len - 1)
}

/// 一个 1:1 贴图的字形位置（目标坐标 + 图集区域）。
#[derive(Clone, Copy)]
struct GlyphBlit {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    atlas_x: u32,
    atlas_y: u32,
}

/// 绘制所需的最小字形快照。
///
/// 从 `GlyphInfo` 只复制这 6 个字段，避免每个字符复制整份结构（含 3 级 mip）。
#[derive(Clone, Copy)]
struct GlyphMetrics {
    width: u32,
    height: u32,
    bearing_x: i32,
    bearing_y: i32,
    atlas_x: u32,
    atlas_y: u32,
}

/// 裁剪框按像素中心语义换算后的整数闭开区间。
///
/// 同一文本绘制调用内裁剪不变，因此在字符循环外算一次，避免每个字形重复做
/// 4 次浮点 ceil 与类型转换。
#[derive(Clone, Copy)]
struct GlyphClip {
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
}

#[inline]
fn glyph_clip(clip: Option<Rect>) -> Option<GlyphClip> {
    clip.map(|clip| GlyphClip {
        x0: (clip.x - 0.5).ceil() as i32,
        x1: (clip.right() - 0.5).ceil() as i32,
        y0: (clip.y - 0.5).ceil() as i32,
        y1: (clip.bottom() - 0.5).ceil() as i32,
    })
}

/// 当前目标是否可走 SSSE3 文本混合快路。
#[inline]
fn text_simd_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("ssse3")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// SSSE3 文本行混合：每轮处理 4 个像素，只走不透明目标缓冲快路。
///
/// 非不透明像素组逐组回退到标量 [`blend`]，因此输出与标量路径逐位一致。
/// 覆盖率 4 像素全为 0 时整组跳过，与标量路径的"零覆盖不写"语义相同。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn blend_row_ssse3(dst: &mut [Px], src: &[u8], lut: &[Px; 256]) {
    use std::arch::x86_64::*;

    debug_assert_eq!(dst.len() * 4, src.len());
    let shuf_bg = _mm_setr_epi8(
        0, -128, 4, -128, 8, -128, 12, -128, 1, -128, 5, -128, 9, -128, 13, -128,
    );
    let shuf_r = _mm_setr_epi8(
        2, -128, 6, -128, 10, -128, 14, -128, -128, -128, -128, -128, -128, -128, -128, -128,
    );
    let shuf_alpha = _mm_setr_epi8(
        3, -128, 7, -128, 11, -128, 15, -128, -128, -128, -128, -128, -128, -128, -128, -128,
    );
    let shuf_out = _mm_setr_epi8(0, 4, 8, -128, 1, 5, 9, -128, 2, 6, 10, -128, 3, 7, 11, -128);
    let c255 = _mm_set1_epi16(255);
    let c127 = _mm_set1_epi16(127);
    let c1 = _mm_set1_epi16(1);
    let alpha_mask = _mm_set1_epi32(0xFF00_0000u32 as i32);

    let mut i = 0usize;
    while i + 4 <= dst.len() {
        let cov = [
            src[i * 4],
            src[(i + 1) * 4],
            src[(i + 2) * 4],
            src[(i + 3) * 4],
        ];
        if cov.iter().all(|c| *c == 0) {
            i += 4;
            continue;
        }

        let dst_ptr = dst.as_mut_ptr().add(i);
        let dst_v = _mm_loadu_si128(dst_ptr.cast());
        let dst_alpha = _mm_and_si128(dst_v, alpha_mask);
        if _mm_movemask_epi8(_mm_cmpeq_epi32(dst_alpha, alpha_mask)) != 0xFFFF {
            for j in 0..4 {
                dst[i + j] = blend(dst[i + j], lut[cov[j] as usize]);
            }
            i += 4;
            continue;
        }

        let src_v = _mm_set_epi32(
            lut[cov[3] as usize] as i32,
            lut[cov[2] as usize] as i32,
            lut[cov[1] as usize] as i32,
            lut[cov[0] as usize] as i32,
        );
        let src_bg = _mm_shuffle_epi8(src_v, shuf_bg);
        let dst_bg = _mm_shuffle_epi8(dst_v, shuf_bg);
        let src_r = _mm_shuffle_epi8(src_v, shuf_r);
        let dst_r = _mm_shuffle_epi8(dst_v, shuf_r);
        let alpha = _mm_shuffle_epi8(src_v, shuf_alpha);
        let alpha = _mm_unpacklo_epi64(alpha, alpha);
        let inv = _mm_sub_epi16(c255, alpha);

        let bg = _mm_add_epi16(
            _mm_add_epi16(_mm_mullo_epi16(src_bg, alpha), _mm_mullo_epi16(dst_bg, inv)),
            c127,
        );
        let bg = _mm_add_epi16(bg, _mm_add_epi16(c1, _mm_srli_epi16(bg, 8)));
        let bg = _mm_srli_epi16(bg, 8);

        let r = _mm_add_epi16(
            _mm_add_epi16(_mm_mullo_epi16(src_r, alpha), _mm_mullo_epi16(dst_r, inv)),
            c127,
        );
        let r = _mm_add_epi16(r, _mm_add_epi16(c1, _mm_srli_epi16(r, 8)));
        let r = _mm_srli_epi16(r, 8);

        let packed = _mm_packus_epi16(bg, r);
        let interleaved = _mm_shuffle_epi8(packed, shuf_out);
        let out = _mm_or_si128(interleaved, alpha_mask);
        _mm_storeu_si128(dst_ptr.cast(), out);
        i += 4;
    }
    for j in i..dst.len() {
        let cov = src[j * 4];
        if cov != 0 {
            dst[j] = blend(dst[j], lut[cov as usize]);
        }
    }
}

/// 把已按目标字号光栅化的字形 1:1 贴进帧缓冲。
///
/// 裁剪像素中心 `[x, x+1)` 的语义一次换算成整数区间，随后按行切片混合；
/// 不再逐像素查裁剪栈、逐像素做视口 bounds check。
#[inline]
#[allow(clippy::too_many_arguments)]
fn blit_glyph_1to1(
    buf: &mut [Px],
    dst_w: u32,
    dst_h: u32,
    atlas: &[u8],
    atlas_size: usize,
    glyph: GlyphBlit,
    clip: Option<GlyphClip>,
    lut: &[Px; 256],
    bold: bool,
    simd: bool,
) {
    let mut x_from = glyph.x.max(0);
    let mut x_to = (glyph.x + glyph.width as i32).min(dst_w as i32);
    let mut y_from = glyph.y.max(0);
    let mut y_to = (glyph.y + glyph.height as i32).min(dst_h as i32);
    if let Some(clip) = clip {
        x_from = x_from.max(clip.x0);
        x_to = x_to.min(clip.x1);
        y_from = y_from.max(clip.y0);
        y_to = y_to.min(clip.y1);
    }
    if x_from >= x_to || y_from >= y_to {
        return;
    }

    let ax0 = glyph.atlas_x as usize + (x_from - glyph.x) as usize;
    let ay0 = glyph.atlas_y as usize + (y_from - glyph.y) as usize;
    let gx0 = (x_from - glyph.x) as u32;
    let run = (x_to - x_from) as usize;
    for row in 0..(y_to - y_from) as usize {
        let src_row = (ay0 + row) * atlas_size + ax0;
        let dst_row = (y_from as usize + row) * dst_w as usize + x_from as usize;
        let Some(dst) = buf.get_mut(dst_row..dst_row + run) else {
            continue;
        };
        let Some(src) = atlas.get(src_row * 4..(src_row + run) * 4) else {
            continue;
        };
        if bold {
            // 粗体要读右侧邻居，不能按 4 字节块直接迭代。
            for (i, d) in dst.iter_mut().enumerate() {
                let mut cov_u8 = src[i * 4];
                let gx = gx0 + i as u32;
                if gx + 1 < glyph.width && i + 1 < run {
                    cov_u8 = cov_u8.max(src[(i + 1) * 4]);
                }
                if cov_u8 != 0 {
                    *d = blend(*d, lut[cov_u8 as usize]);
                }
            }
        } else {
            #[cfg(target_arch = "x86_64")]
            if simd {
                // SAFETY: 调用方只在 `is_x86_feature_detected!("ssse3")` 为真时
                // 设置 `simd`；切片长度由字形行裁剪保证一致。
                unsafe {
                    blend_row_ssse3(dst, src, lut);
                }
                continue;
            }
            let _ = simd;
            // 覆盖率保持 **u8**（不再转 f32）：查表下标就是它，
            // 省掉每像素一次除法与后续的浮点乘/round。
            for (d, px) in dst.iter_mut().zip(src.chunks_exact(4)) {
                let cov_u8 = px[0];
                if cov_u8 != 0 {
                    *d = blend(*d, lut[cov_u8 as usize]);
                }
            }
        }
    }
}

#[cfg(feature = "shaping")]
const SHAPED_LAYOUT_SLOTS: usize = 64;

#[cfg(feature = "shaping")]
struct CachedShapedLayout {
    text: String,
    px_key: u32,
    direction: TextDirection,
    runs: Option<Vec<crate::text::ShapingRun>>,
    generation: FontGeneration,
    shaping_identity: crate::font::ShapingIdentity,
    /// 调用级字体请求；`None` 表示 legacy 固定链路径。比较按完整请求值。
    request: Option<FontSelectionRequest>,
    layout: std::sync::Arc<crate::text::ShapedLayout>,
    visual_carets: Vec<y901_ui::VisualCaretStop>,
    report: Option<std::sync::Arc<y901_ui::TextLayoutReport>>,
    last_used: std::sync::atomic::AtomicU64,
}

#[cfg(feature = "shaping")]
impl CachedShapedLayout {
    fn touch(&self, tick: u64) {
        self.last_used
            .store(tick, std::sync::atomic::Ordering::Relaxed);
    }

    fn last_used(&self) -> u64 {
        self.last_used.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>().saturating_add(self.text.capacity());
        if let Some(runs) = &self.runs {
            bytes = bytes.saturating_add(
                runs.capacity()
                    .saturating_mul(std::mem::size_of::<crate::text::ShapingRun>()),
            );
        }
        if let Some(request) = &self.request {
            bytes = bytes.saturating_add(request.retained_bytes());
        }
        bytes = bytes
            .saturating_add(self.layout.retained_bytes())
            .saturating_add(
                self.visual_carets
                    .capacity()
                    .saturating_mul(std::mem::size_of::<y901_ui::VisualCaretStop>()),
            );
        if let Some(report) = &self.report {
            bytes = bytes.saturating_add(report.retained_bytes());
        }
        bytes
    }
}

#[cfg(feature = "shaping")]
fn shaped_layout_slot(
    text: &str,
    px_key: u32,
    direction: TextDirection,
    runs: Option<&[crate::text::ShapingRun]>,
    generation: FontGeneration,
    shaping_identity: crate::font::ShapingIdentity,
) -> usize {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    px_key.hash(&mut hasher);
    direction.hash(&mut hasher);
    match runs {
        Some(runs) => {
            1u8.hash(&mut hasher);
            runs.hash(&mut hasher);
        }
        None => 0u8.hash(&mut hasher),
    }
    generation.hash(&mut hasher);
    shaping_identity.hash(&mut hasher);
    hasher.finish() as usize & (SHAPED_LAYOUT_SLOTS - 1)
}

#[cfg(feature = "shaping")]
fn insert_shaped_layout(
    cache: &mut [Option<std::sync::Arc<CachedShapedLayout>>],
    slot: usize,
    entry: std::sync::Arc<CachedShapedLayout>,
    max_entry_bytes: usize,
    max_total_bytes: usize,
) -> bool {
    let entry_bytes = entry.retained_bytes();
    if entry_bytes > max_entry_bytes || entry_bytes > max_total_bytes {
        return false;
    }
    loop {
        let total_bytes = cache.iter().flatten().fold(0usize, |total, entry| {
            total.saturating_add(entry.retained_bytes())
        });
        if total_bytes.saturating_add(entry_bytes) <= max_total_bytes {
            break;
        }
        let oldest = cache
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| entry.as_ref().map(|entry| (index, entry.last_used())))
            .min_by_key(|(_, last_used)| *last_used)
            .map(|(index, _)| index);
        let Some(index) = oldest else {
            break;
        };
        cache[index] = None;
    }
    let target = if cache[slot].is_none() {
        slot
    } else {
        cache.iter().position(Option::is_none).unwrap_or(slot)
    };
    cache[target] = Some(entry);
    true
}

#[cfg(feature = "shaping")]
fn ui_runs_to_shaping_runs(text: &str, runs: &[TextRun]) -> Option<Vec<crate::text::ShapingRun>> {
    if text.is_empty() || runs.is_empty() {
        return None;
    }
    runs.iter()
        .map(|run| {
            let slice = text.get(run.range.clone())?;
            let rtl = match run.direction {
                TextDirection::Ltr => false,
                TextDirection::Rtl => true,
                TextDirection::Auto => crate::text::paragraph_level(slice),
            };
            Some(crate::text::ShapingRun {
                range: run.range.clone(),
                rtl,
            })
        })
        .collect()
}

#[cfg(feature = "shaping")]
fn runs_cover_text_exactly(text: &str, runs: &[TextRun]) -> bool {
    if text.is_empty() || runs.is_empty() {
        return true;
    }
    let mut ranges: Vec<std::ops::Range<usize>> =
        runs.iter().map(|run| run.range.clone()).collect();
    ranges.sort_unstable_by_key(|range| range.start);
    let mut cursor = 0usize;
    for range in ranges {
        if range.start != cursor
            || range.end < range.start
            || range.end > text.len()
            || !text.is_char_boundary(range.start)
            || !text.is_char_boundary(range.end)
        {
            return false;
        }
        cursor = range.end;
    }
    cursor == text.len()
}

/// 把完整 [`TypographyStyle`] 的字体选择轴投影为请求值。
#[cfg(feature = "shaping")]
pub(crate) fn typography_font_request(style: &TypographyStyle) -> FontSelectionRequest {
    FontSelectionRequest::new(style.family().clone(), style.weight(), style.style())
        .with_stretch(style.stretch())
        .with_fallback(style.fallback().clone())
        .with_language(style.language().cloned())
}

/// 未启用 styled 选面时的 legacy 投影，与 `TypographyStyle::legacy_text_style` 同口径。
fn typography_legacy_text_style(style: &TypographyStyle) -> TextStyle {
    TextStyle {
        size: style.size(),
        bold: style.weight().get() >= 600,
        italic: matches!(
            style.style(),
            y901_ui::FontStyle::Italic | y901_ui::FontStyle::Oblique
        ),
        ..Default::default()
    }
}

/// styled 绘制退化为 legacy 路由时保留颜色/背景/装饰，并覆盖字体轴。
pub(crate) fn styled_legacy_render_style(
    style: &TextStyle,
    typography: &TypographyStyle,
) -> TextStyle {
    let mut merged = *style;
    merged.size = typography.size();
    merged.bold = typography.weight().get() >= 600;
    merged.italic = matches!(
        typography.style(),
        y901_ui::FontStyle::Italic | y901_ui::FontStyle::Oblique
    );
    merged
}

#[cfg(feature = "shaping")]
fn cached_shaped_ui_layout(
    entry: &CachedShapedLayout,
) -> (ShapedLineLayout, Vec<y901_ui::VisualCaretStop>) {
    let mut carets: Vec<y901_ui::TextCaret> = entry
        .layout
        .carets
        .iter()
        .map(|caret| y901_ui::TextCaret {
            offset: caret.byte,
            x: caret.x,
        })
        .collect();
    if carets.is_empty() {
        carets.push(y901_ui::TextCaret { offset: 0, x: 0.0 });
    }
    let glyphs = entry
        .layout
        .glyphs
        .iter()
        .map(|glyph| TextGlyph {
            offset: glyph.cluster,
            face: glyph.face,
            glyph: glyph.glyph,
            x: glyph.x,
            y: glyph.y,
        })
        .collect();
    (
        ShapedLineLayout {
            width: entry.layout.width,
            carets,
            glyphs,
        },
        entry.visual_carets.clone(),
    )
}

impl SoftBackend {
    /// 设置 **DPI 缩放比**（物理 / 逻辑）。
    ///
    /// 由平台层在窗口创建后调用；`y901-render` 本身不知道 DPI。
    /// **开关：是否按字体真实字宽推进**。
    ///
    /// 开：比例字体（微软雅黑等）按 `hmtx` 推进，字距自然；
    /// 关（默认）：格宽布局，桌面/帧哈希不受影响。
    pub fn set_proportional_text(&mut self, on: bool) {
        self.proportional_text = on;
    }

    /// 当前是否按字体真实 advance 推进（比例字体模式）。
    ///
    /// GPU 场景层用它决定字形是否像 CPU 路径一样直接落在 pen 位置，
    /// 而不是再按格宽做水平居中。
    pub fn proportional_text(&self) -> bool {
        self.proportional_text
    }

    /// 当前格尺寸（宽、高）。
    pub fn cell_size(&self) -> Size {
        self.cell
    }

    /// 当前 DPI 缩放比。
    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    /// 当前清屏色。
    pub fn clear_color(&self) -> Color {
        self.clear_color
    }

    /// 当前主题（GPU 场景初始化与主题同步用）。
    pub fn theme(&self) -> &Theme {
        self.state.theme()
    }

    /// 只读字形引擎（GPU 场景的光栅化/图集来源）。
    pub fn font_engine(&self) -> &dyn FontEngine {
        self.text.as_ref()
    }

    /// 可变字形引擎（GPU 场景按需光栅化新字形）。
    pub fn font_engine_mut(&mut self) -> &mut dyn FontEngine {
        self.text.as_mut()
    }

    /// 推进字形图集的帧号，但**不取走脏区**。
    ///
    /// GPU 路径需要在 `UiTree::render` 后读取脏区并上传，不能走
    /// [`RenderCtx::begin_frame`] 的“取走并丢弃”语义。
    pub fn begin_text_frame(&mut self) {
        self.text.begin_frame();
    }

    /// 取走本帧字形图集脏区（消耗式）。
    pub fn take_font_dirty(&mut self) -> (bool, Vec<crate::font::DirtyRect>) {
        self.text.take_dirty()
    }

    /// 当前字形图集像素与边长。
    pub fn font_atlas(&self) -> (&[u8], u32) {
        (self.text.atlas(), self.text.atlas_size())
    }

    /// 字符占用的格数（与布局路径同源）。
    pub fn text_cell_span(&self, ch: char) -> u32 {
        self.text.cell_span(ch)
    }

    /// 引擎基准字号（像素）。
    pub fn text_size_px(&self) -> f32 {
        self.text.size_px()
    }

    /// 引擎基准字号的 ascent（像素）。
    pub fn text_ascent(&self) -> f32 {
        self.text.ascent()
    }

    /// 按“比例字体开关 + 指定格宽”计算推进宽度。
    pub fn text_advance_for(&self, ch: char, px: f32, cell_w: f32) -> f32 {
        self.advance_of(ch, px, cell_w)
    }

    /// 当前一个字符的推进宽度（像素）。
    ///
    /// `proportional_text=false` 时一律返回 `格数 × 格宽`（与旧行为一致）。
    fn advance_of(&self, ch: char, px: f32, cell_w: f32) -> f32 {
        if !self.proportional_text {
            return self.text.cell_span(ch) as f32 * cell_w;
        }
        let adv = self.text.advance(ch, px);
        // **保底**：算出 0 / 负数 / 非法值时回退到格宽。
        // 不然一旦 advance 出错，所有字就叠在同一个 X 上（看起来像乱码）。
        if !(adv.is_finite() && adv > 0.5) {
            return self.text.cell_span(ch) as f32 * cell_w;
        }
        adv
    }

    /// 确保文本覆盖率 LUT 与当前前景色/透明度一致。
    ///
    /// 绘制路径随后直接借用 `self.text_lut`，避免每次 `draw_text` 把 1 KiB
    /// 数组按值复制到栈上。前景色/透明度不变时不触碰数组。
    #[inline]
    fn ensure_text_lut(&mut self, fg: Color, opacity: f32) {
        let key = [
            fg.r.to_bits(),
            fg.g.to_bits(),
            fg.b.to_bits(),
            fg.a.to_bits(),
            opacity.to_bits(),
        ];
        if self.text_lut_key != key {
            for (i, slot) in self.text_lut.iter_mut().enumerate() {
                *slot = pack(fg, i as f32 / 255.0, opacity);
            }
            self.text_lut_key = key;
        }
    }

    /// 设置 **DPI 缩放比**（物理 / 逻辑），由平台层在窗口创建后调用。
    pub fn set_dpi_scale(&mut self, scale: f32) {
        self.dpi_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
    }

    /// 当前纹理表大小（测试与诊断用）。
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// 某张纹理的引用计数（测试与诊断用）。
    pub fn texture_refcount(&self, id: y901_ui::image::TextureId) -> Option<u32> {
        self.textures.get(&id).map(|e| e.3)
    }

    /// 字体图集当前帧号（**诊断用**）。
    ///
    /// 软路径每调一次 [`y901_ui::UiTree::render`] 应恰好 +1（见
    /// [`y901_ui::RenderCtx::begin_frame`]）；若恒为 0，说明帧边界没接上，
    /// LRU 的热集保护会失效（RENDER-BUG-02 / issue #8）。
    pub fn font_frame(&self) -> u64 {
        self.text.frame()
    }

    /// 尚未被消费的字体脏区数量（**诊断用**）。
    ///
    /// 软路径不上传图集，但必须每帧消费脏区；否则该值随"光栅化过的字形数"单调增长。
    pub fn font_pending_dirty(&self) -> usize {
        self.text.pending_dirty_len()
    }

    /// **当前字体链中完全缺字的字符清单**（去重、按字符排序）。
    ///
    /// 替身可用的字符不会出现在这里；它们由
    /// [`Self::substituted_glyph_pairs`] 单独暴露。
    pub fn missing_glyph_chars(&self) -> Vec<char> {
        self.missing_glyph_counts.keys().copied().collect()
    }

    /// **缺字实际出现总次数**（同一字符每绘制一次计一次）。
    pub fn missing_glyph_count(&self) -> u64 {
        self.missing_glyph_counts
            .values()
            .copied()
            .fold(0, u64::saturating_add)
    }

    /// **逐字符缺字次数**（按字符排序），供诊断面展示缺字优先级。
    pub fn missing_glyph_occurrences(&self) -> Vec<(char, u64)> {
        self.missing_glyph_counts
            .iter()
            .map(|(ch, count)| (*ch, *count))
            .collect()
    }

    /// **已输出的缺字诊断日志条数**。
    ///
    /// 每个完全缺字字符最多一条；重复绘制只增加次数，不重复刷屏。
    pub fn missing_glyph_log_count(&self) -> usize {
        self.missing_glyph_log_count
    }

    /// **使用替身映射的字符对**（原字符, 替身字符），按原字符排序。
    pub fn substituted_glyph_pairs(&self) -> Vec<(char, char)> {
        self.substituted_glyph_counts.keys().copied().collect()
    }

    /// **替身字形实际出现总次数**（替身不等于缺字）。
    pub fn substituted_glyph_count(&self) -> u64 {
        self.substituted_glyph_counts
            .values()
            .copied()
            .fold(0, u64::saturating_add)
    }

    /// 统计一次文本绘制的覆盖情况。
    ///
    /// 空白与由 shaper 解释的 format 字符（ZWJ/VS/tag 等）不需要独立字形，
    /// 不参与缺字统计。覆盖分类按字符缓存；缺字计数按实际出现次数累加，
    /// 诊断日志只在某字符第一次出现时输出。
    fn observe_text_coverage(&mut self, text: &str) {
        let mut newly_missing = Vec::new();
        for ch in text.chars() {
            if ch.is_whitespace() || !crate::font_engine::MyFontEngine::coverage_requires_glyph(ch)
            {
                continue;
            }
            let coverage = match self.coverage_cache.get(&ch) {
                Some(coverage) => *coverage,
                None => {
                    let coverage = self.text.glyph_coverage(ch);
                    if self.coverage_cache.len() >= COVERAGE_CACHE_CAPACITY {
                        self.coverage_cache.clear();
                    }
                    self.coverage_cache.insert(ch, coverage);
                    coverage
                }
            };
            match coverage {
                GlyphCoverage::Present => {}
                GlyphCoverage::Missing => {
                    let count = self.missing_glyph_counts.entry(ch).or_insert(0);
                    *count = count.saturating_add(1);
                    if *count == 1 {
                        newly_missing.push(ch);
                    }
                }
                GlyphCoverage::Substituted { replacement } => {
                    let count = self
                        .substituted_glyph_counts
                        .entry((ch, replacement))
                        .or_insert(0);
                    *count = count.saturating_add(1);
                }
            }
        }
        for ch in newly_missing {
            if self.missing_glyph_log_count < MAX_MISSING_GLYPH_LOGS {
                self.missing_glyph_log_count = self.missing_glyph_log_count.saturating_add(1);
                eprintln!(
                    "[y901] missing glyph '{ch}' (U+{:04X}): cell path skips it; shaped path keeps the font .notdef",
                    ch as u32
                );
            } else if !self.missing_glyph_log_capped {
                self.missing_glyph_log_capped = true;
                eprintln!(
                    "[y901] missing glyph diagnostics capped at {MAX_MISSING_GLYPH_LOGS} unique characters ({} recorded); query missing_glyph_chars()/missing_glyph_occurrences() for totals",
                    self.missing_glyph_counts.len()
                );
            }
        }
    }

    /// 创建软后端（同时创建 DirectWrite 字形引擎）。
    pub fn new(
        width: u32,
        height: u32,
        mut font: Box<dyn FontEngine>,
        cell: Size,
        theme: Option<Theme>,
    ) -> Result<Self, String> {
        let font_context =
            FontContext::new().map_err(|error| format!("字体上下文初始化失败：{error}"))?;
        font.rebind_font_context(font_context.identity())
            .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
        Self::from_font_context_parts(width, height, font, cell, theme, font_context)
    }

    /// 使用调用方已经构造并发布字体目录的 [`FontContext`] 创建软后端。
    ///
    /// 引擎已有的上下文身份必须与 `font_context` 一致；旧引擎没有上下文
    /// 身份（`None`）时会按既有兼容路径绑定一次。这里不会悄悄改绑已经属于
    /// 其他上下文的引擎，否则其 `ResolvedFaceId` 会与目录身份脱节。
    #[doc(hidden)]
    pub fn new_with_font_context(
        width: u32,
        height: u32,
        mut font: Box<dyn FontEngine>,
        cell: Size,
        theme: Option<Theme>,
        font_context: FontContext,
    ) -> Result<Self, String> {
        match font.font_context_identity() {
            Some(identity) if identity != font_context.identity() => {
                return Err(format!(
                    "字体引擎上下文不匹配：engine={:?}, backend={:?}",
                    identity,
                    font_context.identity()
                ));
            }
            Some(_) => {}
            None => {
                font.rebind_font_context(font_context.identity())
                    .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
            }
        }
        Self::from_font_context_parts(width, height, font, cell, theme, font_context)
    }

    fn from_font_context_parts(
        width: u32,
        height: u32,
        font: Box<dyn FontEngine>,
        cell: Size,
        theme: Option<Theme>,
        font_context: FontContext,
    ) -> Result<Self, String> {
        // `width * height` 用 usize：u32 相乘在 >2^32 像素时会溢出。
        let px_count = (width.max(1) as usize) * (height.max(1) as usize);
        Ok(Self {
            width: width.max(1),
            height: height.max(1),
            buf: vec![0; px_count],
            textures: std::collections::HashMap::new(),
            mips: std::collections::HashMap::new(),
            next_texture: 0,
            text: font,
            cell,
            font_revision: 0,
            font_context,
            state: crate::render_state::RenderState::new(theme.unwrap_or(Theme::DARK)),
            clear_color: Color::rgba(0.02, 0.02, 0.03, 1.0),
            dpi_scale: 1.0,
            proportional_text: false,
            text_simd: text_simd_supported(),
            grad_lut: Vec::new(),
            text_lut: [0; 256],
            text_lut_key: [u32::MAX; 5],
            coverage_cache: BTreeMap::new(),
            missing_glyph_counts: BTreeMap::new(),
            missing_glyph_log_count: 0,
            missing_glyph_log_capped: false,
            substituted_glyph_counts: BTreeMap::new(),
            #[cfg(feature = "shaping")]
            shaped_layouts: std::sync::Mutex::new((0..SHAPED_LAYOUT_SLOTS).map(|_| None).collect()),
            #[cfg(feature = "shaping")]
            shaped_layout_clock: std::sync::atomic::AtomicU64::new(0),
            layers: Vec::new(),
        })
    }

    /// 无窗口构造（仅测试用）：不能 `present`，但光栅化行为完全一致。
    #[doc(hidden)]
    pub fn new_headless(
        width: u32,
        height: u32,
        mut font: Box<dyn FontEngine>,
        cell: Size,
    ) -> Result<Self, String> {
        let font_context =
            FontContext::new().map_err(|error| format!("字体上下文初始化失败：{error}"))?;
        font.rebind_font_context(font_context.identity())
            .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
        Self::from_font_context_parts(width, height, font, cell, None, font_context)
    }

    /// 取某个像素（`0xAARRGGBB`）。越界返回 `None`。
    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.buf.get((y * self.width + x) as usize).copied()
    }

    /// 调整尺寸。返回：`true` = 缓冲被重建（内容丢失，调用方需整窗重绘）。
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let (w, h) = (width.max(1), height.max(1));
        if w == self.width && h == self.height {
            return false;
        }
        self.abort_layers();
        // **usize 乘法**：`w * h` 在 u32 上会在 >2^32 像素时溢出（debug panic，
        // release 回绕成一个小缓冲，随后的绘制按大尺寸写就越界）。
        let Some(pixels) = (w as usize).checked_mul(h as usize) else {
            return false; // 尺寸不可表示：保持原样，不破坏已有缓冲
        };
        self.width = w;
        self.height = h;
        self.buf = vec![0; pixels];
        // 尺寸变了：旧的裁剪/变换矩形是按旧视口算的，留着只会画错。
        self.state.clear_frame_stacks();
        true
    }

    /// 切换主题（只影响后续绘制的槽位色）。
    pub fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        self.state.set_theme(theme);
        Ok(())
    }

    /// 切换字体：建新的字形引擎（尺寸变化 → 重排）。
    pub fn set_font(&mut self, engine: Box<dyn FontEngine>, cell: Size) {
        self.replace_font(engine, cell, true);
    }

    /// DPI / scale 变化重建字形引擎：引擎像素尺寸变化但字体资源集合未变。
    ///
    /// 不递增 `FontContextRevision`（DPI 不属于上下文级字体环境变化），但保留
    /// legacy `font_revision()` 的既有递增行为，并清空依赖字体内容的缓存。
    pub fn set_font_for_scale(&mut self, engine: Box<dyn FontEngine>, cell: Size) {
        self.replace_font(engine, cell, false);
    }

    fn replace_font(&mut self, mut engine: Box<dyn FontEngine>, cell: Size, context_changed: bool) {
        // 新引擎必须在提交前绑定到 backend 的上下文；失败时保留旧引擎。
        if let Err(error) = engine.rebind_font_context(self.font_context.identity()) {
            eprintln!("[y901] 字体引擎上下文绑定失败，保留旧引擎：{error}");
            return;
        }
        self.text = engine;
        self.cell = cell;
        self.font_revision = self.font_revision.wrapping_add(1);
        if context_changed && self.font_context.bump_revision().is_err() {
            // Revision 空间耗尽时轮换上下文身份：旧 generation 永不再命中，
            // 避免在字体内容已替换后继续复用旧缓存。
            self.font_context = FontContext::new().expect("font context identity exhausted");
            if let Err(error) = self.text.rebind_font_context(self.font_context.identity()) {
                eprintln!("[y901] 字体引擎上下文轮换失败：{error}");
            }
        }
        self.clear_font_caches();
    }

    /// 安装一个已绑定到本后端上下文的字体引擎；不递增 `FontContextRevision`。
    ///
    /// 与 [`Self::set_font`] 的区别：`set_font` 表示字体环境变化并负责递增上下文
    /// revision；本入口供显式字体注册表在自行原子发布 `FontCatalog`（或显式
    /// `bump_revision`）后提交引擎，避免同一次更新被重复递增 revision。
    /// 引擎绑定失败时保留旧引擎与旧缓存。
    #[doc(hidden)]
    pub fn install_font_engine(
        &mut self,
        engine: Box<dyn FontEngine>,
        cell: Size,
    ) -> Result<(), FaceSlotError> {
        self.install_font_engine_impl(engine, cell, true)
    }

    /// 安装只更新字体上下文快照、未改变资源/face 链的字体引擎。
    ///
    /// catalog-only 元数据更新会递增 `FontContextRevision` 并清空依赖字体内容的
    /// 缓存，但不需要改变 legacy `font_revision`（例如只改了 family/weight 标签）。
    #[doc(hidden)]
    pub fn install_font_engine_snapshot(
        &mut self,
        engine: Box<dyn FontEngine>,
        cell: Size,
    ) -> Result<(), FaceSlotError> {
        self.install_font_engine_impl(engine, cell, false)
    }

    fn install_font_engine_impl(
        &mut self,
        mut engine: Box<dyn FontEngine>,
        cell: Size,
        bump_legacy_revision: bool,
    ) -> Result<(), FaceSlotError> {
        engine.rebind_font_context(self.font_context.identity())?;
        self.text = engine;
        self.cell = cell;
        if bump_legacy_revision {
            self.font_revision = self.font_revision.wrapping_add(1);
        }
        self.clear_font_caches();
        Ok(())
    }

    fn clear_font_caches(&mut self) {
        self.coverage_cache.clear();
        self.missing_glyph_counts.clear();
        self.missing_glyph_log_count = 0;
        self.missing_glyph_log_capped = false;
        self.substituted_glyph_counts.clear();
        #[cfg(feature = "shaping")]
        {
            self.shaped_layouts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .fill(None);
            self.shaped_layout_clock
                .store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// 释放后端持有的像素缓冲、纹理、图集与字体上下文（幂等）。
    ///
    /// 仅用于 runtime 终止；调用后该后端不再用于绘制。先恢复未配对的 layer，
    /// 再丢弃大块缓冲与字体资源，避免已销毁的实例继续占用内存。
    pub fn release_resources(&mut self) {
        self.abort_layers();
        self.layers = Vec::new();
        self.buf = Vec::new();
        self.width = 0;
        self.height = 0;
        self.textures = std::collections::HashMap::new();
        self.mips = std::collections::HashMap::new();
        self.next_texture = 0;
        self.grad_lut = Vec::new();
        self.text_lut = [0; 256];
        self.text_lut_key = [u32::MAX; 5];
        self.clear_font_caches();
        self.text.release_resources();
        self.state.clear_frame_stacks();
        self.state.set_hovered(None);
        let identity = self.font_context.identity();
        // 保留上下文身份与单调递增的 revision，只发布空目录以释放字体字节。
        if self
            .font_context
            .replace_catalog(FontCatalog::empty(identity))
            .is_err()
        {
            // revision 极端耗尽时退回同身份的全新空上下文，仍须释放旧目录。
            let policy = self.font_context.policy();
            if let Ok(empty) = FontContext::with_identity(identity, policy) {
                self.font_context = empty;
            }
        }
    }

    /// 当前字体上下文（身份、revision 与上下文级策略）。
    pub fn font_context(&self) -> &FontContext {
        &self.font_context
    }

    /// 清屏（整张缓冲）。
    ///
    /// **同时清空裁剪栈与变换栈**：清屏是"新一帧的起点"，
    /// 上一帧遗留的裁剪区不应跨帧生效（否则一次泄漏会让
    /// **之后每一帧**都只剩一个小矩形可见，就是那个全黑现象）。
    pub fn clear(&mut self) {
        self.abort_layers();
        let px = pack(self.clear_color, 1.0, 1.0);
        self.buf.fill(px);
        // 防御式：任何组件的 `push_clip` / `push_transform` / `push_opacity` 不配对
        // 都不会污染到下一帧（旧实现只清了裁剪栈，泄漏的缩放/透明度会一直累积）。
        self.state.clear_frame_stacks();
    }

    /// **局部清屏**：只把给定矩形洗成清屏色，保留缓冲其余像素。
    ///
    /// 这条路径给"保留帧缓冲 + 只重绘脏区"的后端用（Web、D3D 自持 RT 的 CPU 对位）。
    /// 与 [`Self::clear`] 一样，调用即视为**一帧的起点**：裁剪/变换/透明度栈全部清空，
    /// 避免上一帧的泄漏污染本帧。
    ///
    /// 矩形是**设备像素**（与 `UiTree` 脏区同单位）；边界向外取整到完整像素，
    /// 并裁剪到视口。空切片只重置状态栈，不改任何像素。
    pub fn clear_rects(&mut self, rects: &[Rect]) {
        self.abort_layers();
        self.state.clear_frame_stacks();
        let viewport = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        let px = pack(self.clear_color, 1.0, 1.0);
        for rect in rects {
            let Some(rect) = crate::render_state::finite_rect(*rect) else {
                continue;
            };
            let r = rect.intersect(viewport);
            if r.w <= 0.0 || r.h <= 0.0 {
                continue;
            }
            let x0 = r.x.floor() as i32;
            let x1 = r.right().ceil() as i32;
            let y0 = r.y.floor() as i32;
            let y1 = r.bottom().ceil() as i32;
            for y in y0..y1 {
                let row = (y as u32 * self.width) as usize;
                let start = row + x0 as usize;
                let end = row + x1 as usize;
                if let Some(dst) = self.buf.get_mut(start..end) {
                    dst.fill(px);
                }
            }
        }
    }

    /// 当前帧缓冲尺寸。
    pub fn width(&self) -> u32 {
        self.width
    }

    /// 当前帧缓冲高度。
    pub fn height(&self) -> u32 {
        self.height
    }

    /// 把一帧 **BGRA** 字节拷贝进帧缓冲（供 `Presenter::present` 使用）。
    ///
    /// 为什么不直接换成 `Vec<u32>`：底层已经是 `u32`，而 `present` 只拿到字节切片；
    /// 这里做一次无分配的按字节拷贝（不转换颜色通道顺序，因为它们本来就一致）。
    pub fn blit(&mut self, pixels: &[u8], width: u32, height: u32) {
        if self.resize(width, height) {
            // 尺寸变了 → 缓冲区已重建；接下来全量拷贝即可
        }
        let need = (width as usize) * (height as usize) * 4;
        if pixels.len() < need {
            return;
        }
        // SAFETY: `buf` 是 `u32` 数组，`pixels` 至少 `need` 字节，
        // 且两边长度一致；这是按字节拷贝到已分配的同尺寸内存。
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.buf.as_mut_ptr() as *mut u8, need);
        }
    }

    /// 像素内存（BGRA 字节序，GDI 直接可用）。
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: `Px` 是 `u32`，`u32` 的内存布局就是 4 个字节；
        // 这里只是重解释成字节切片，不修改容器。
        unsafe {
            std::slice::from_raw_parts(
                self.buf.as_ptr() as *const u8,
                self.buf.len() * std::mem::size_of::<Px>(),
            )
        }
    }

    /// 整帧像素的 FNV-1a 哈希（供确定性对比）。
    pub fn frame_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in self.pixels() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// 叠代复合变换：从最内层开始得到屏幕坐标。
    /// 变换栈的**缩放乘积**（不含平移）。
    ///
    /// 用于选 mip 级：嵌套的变换会逐层相乘，所以这里也要相乘。
    /// 没有变换时返回 1.0（调用方无需特别判断）。
    fn map_scale(&self) -> f32 {
        let mut s = 1.0f32;
        for (_, scale) in self.state.transforms() {
            s *= *scale;
        }
        if s.is_finite() && s > 0.0 {
            s
        } else {
            1.0
        }
    }

    fn map_point(&self, p: y901_ui::Pos) -> y901_ui::Pos {
        let mut x = p.x;
        let mut y = p.y;
        for (o, s) in self.state.transforms().iter().rev() {
            x = o.x + (x - o.x) * s;
            y = o.y + (y - o.y) * s;
        }
        y901_ui::Pos::new(x, y)
    }

    /// 变换一个矩形（位置与尺寸同时缩放）。
    fn map_rect(&self, r: Rect) -> Rect {
        if self.state.transforms_empty() {
            return r;
        }
        let a = self.map_point(y901_ui::Pos::new(r.x, r.y));
        let b = self.map_point(y901_ui::Pos::new(r.right(), r.bottom()));
        Rect::new(a.x, a.y, (b.x - a.x).max(0.0), (b.y - a.y).max(0.0))
    }

    /// 双线性采样（像素中心对齐）。
    ///
    /// 为什么要 `-0.5`：直接用 `sx` 当索引会把边缘采到"半个像素外"，
    /// 2×2 纹理放大到 20×20 时四角颜色会明显偏 —— 这是最容易踩的 off-by-half。
    fn sample_bilinear_tex(data: (&[u8], u32, u32), sx: f32, sy: f32) -> [f32; 4] {
        let (data, w, h) = data;
        if w == 0 || h == 0 || data.is_empty() {
            return [0.0; 4];
        }
        let (wf, hf) = (w as f32, h as f32);
        let x = (sx - 0.5).clamp(0.0, wf - 1.0);
        let y = (sy - 0.5).clamp(0.0, hf - 1.0);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let x1 = (x0 + 1.0).min(wf - 1.0);
        let y1 = (y0 + 1.0).min(hf - 1.0);
        let at = |px: f32, py: f32| -> [f32; 4] {
            let i = ((py as u32 * w + px as u32) * 4) as usize;
            let d = |k: usize| data.get(i + k).copied().unwrap_or(0) as f32 / 255.0;
            [d(0), d(1), d(2), d(3)]
        };
        let (p00, p10, p01, p11) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        let mut out = [0.0f32; 4];
        for k in 0..4 {
            let top = p00[k] * (1.0 - fx) + p10[k] * fx;
            let bottom = p01[k] * (1.0 - fx) + p11[k] * fx;
            out[k] = top * (1.0 - fy) + bottom * fy;
        }
        out
    }

    fn fill_rect_device(&mut self, rect: Rect, color: Color) {
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let px = pack(color, 1.0, self.state.current_opacity());
        let x0 = r.x.floor() as i32;
        let x1 = r.right().ceil() as i32;
        let y0 = r.y.floor() as i32;
        let y1 = r.bottom().ceil() as i32;
        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let start = row + x0 as usize;
            let end = row + x1 as usize;
            if px >> 24 == 0xff {
                if let Some(dst) = self.buf.get_mut(start..end) {
                    dst.fill(px);
                }
            } else if let Some(dst) = self.buf.get_mut(start..end) {
                for pixel in dst {
                    *pixel = blend(*pixel, px);
                }
            }
        }
    }

    /// 在设备坐标中绘制线性渐变（调用方已完成变换映射）。
    fn fill_gradient_rect_dir_device(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
    ) {
        let area = self.clip_rect(rect);
        if area.w <= 0.0 || area.h <= 0.0 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let Some((gx, gy, bias)) = gradient_projection(rect, dir) else {
            self.fill_rect_device(rect, from);
            return;
        };
        let (r0, g0, b0, a0) = (from.r, from.g, from.b, from.a);
        let (dr, dg, db, da) = (to.r - r0, to.g - g0, to.b - b0, to.a - a0);
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let opacity = self.state.current_opacity();
        let opaque = a0 >= 1.0 && da == 0.0 && opacity >= 1.0;

        let px_at = |tt: f32, opaque: bool| -> Px {
            let r = (r0 + dr * tt).clamp(0.0, 1.0);
            let g = (g0 + dg * tt).clamp(0.0, 1.0);
            let b = (b0 + db * tt).clamp(0.0, 1.0);
            if opaque {
                (255u32 << 24)
                    | ((r * 255.0 + 0.5) as u32) << 16
                    | ((g * 255.0 + 0.5) as u32) << 8
                    | (b * 255.0 + 0.5) as u32
            } else {
                pack(Color::rgba(r, g, b, a0 + da * tt), 1.0, opacity)
            }
        };

        if gy.abs() < 1e-9 {
            let mut lut = std::mem::take(&mut self.grad_lut);
            lut.clear();
            lut.reserve((x1 - x0).max(0) as usize);
            for x in x0..x1 {
                let tt = (gx * (x as f32 + 0.5 - rect.x) + bias).clamp(0.0, 1.0);
                lut.push(px_at(tt, opaque));
            }
            for y in y0..y1 {
                let row = (y as u32 * self.width) as usize;
                let start = row + x0 as usize;
                let end = start + lut.len();
                if opaque {
                    if let Some(dst) = self.buf.get_mut(start..end) {
                        dst.copy_from_slice(&lut);
                    }
                } else if let Some(dst) = self.buf.get_mut(start..end) {
                    for (d, s) in dst.iter_mut().zip(lut.iter()) {
                        *d = blend(*d, *s);
                    }
                }
            }
            self.grad_lut = lut;
            return;
        }

        if gx.abs() < 1e-9 {
            let width = (x1 - x0).max(0) as usize;
            for y in y0..y1 {
                let tt = (gy * (y as f32 + 0.5 - rect.y) + bias).clamp(0.0, 1.0);
                let px = px_at(tt, opaque);
                let row = (y as u32 * self.width) as usize;
                let start = row + x0 as usize;
                let end = start + width;
                if opaque {
                    if let Some(dst) = self.buf.get_mut(start..end) {
                        dst.fill(px);
                    }
                } else if let Some(dst) = self.buf.get_mut(start..end) {
                    for d in dst {
                        *d = blend(*d, px);
                    }
                }
            }
            return;
        }

        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let ly = y as f32 + 0.5 - rect.y;
            let mut tt = gx * (x0 as f32 + 0.5 - rect.x) + gy * ly + bias;
            for x in x0..x1 {
                let px = px_at(tt.clamp(0.0, 1.0), opaque);
                let i = row + x as usize;
                if let Some(dst) = self.buf.get_mut(i) {
                    if opaque {
                        *dst = px;
                    } else {
                        *dst = blend(*dst, px);
                    }
                }
                tt += gx;
            }
        }
    }

    /// 在设备坐标中绘制径向渐变（调用方已完成变换映射与半径缩放）。
    fn fill_radial_gradient_device(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        center: (f32, f32),
        radius: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_gradient_color(from)
            || !finite_gradient_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
        {
            return;
        }
        let area = self.clip_rect(rect);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let opacity = self.state.current_opacity();
        if opacity <= 0.0 {
            return;
        }
        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let dy = y as f32 + 0.5 - center.1;
            let dy2 = dy * dy;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - center.0;
                let t = ((dx * dx + dy2).sqrt() / radius).clamp(0.0, 1.0);
                let px = pack(from.lerp(to, t), 1.0, opacity);
                if let Some(dst) = self.buf.get_mut(row + x as usize) {
                    *dst = blend(*dst, px);
                }
            }
        }
    }

    /// 在设备坐标中绘制锥形渐变（调用方已完成圆心变换映射）。
    fn fill_conical_gradient_device(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        center: (f32, f32),
        start_angle: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_gradient_color(from)
            || !finite_gradient_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !start_angle.is_finite()
        {
            return;
        }
        let area = self.clip_rect(rect);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let opacity = self.state.current_opacity();
        if opacity <= 0.0 {
            return;
        }
        let tau = std::f32::consts::TAU;
        let start_angle = start_angle.rem_euclid(tau);
        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let dy = y as f32 + 0.5 - center.1;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - center.0;
                let t = if dx * dx + dy * dy <= 1e-12 {
                    0.0
                } else {
                    (dy.atan2(dx) - start_angle).rem_euclid(tau) / tau
                };
                let px = pack(from.lerp(to, t), 1.0, opacity);
                if let Some(dst) = self.buf.get_mut(row + x as usize) {
                    *dst = blend(*dst, px);
                }
            }
        }
    }

    fn clip_rect(&self, r: Rect) -> Rect {
        let Some(r) = crate::render_state::finite_rect(r) else {
            return Rect::ZERO;
        };
        // **必须用求交，而不是"把左上角钳到 0 再保留原宽高"**：
        // 后者会把"被屏幕左边裁掉的部分"补到右边 —— 一个 `x=-8,w=20` 的矩形
        // 会在 `0..20` 上画满，而正确结果是只画 `0..12`。
        // 负 x/y 的矩形在真实场景里很常见（轮播页、出血图、自己画到窗口外的控件）。
        let viewport = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        let mut out = r.intersect(viewport);
        if let Some(c) = self.state.current_clip() {
            out = out.intersect(c);
        }
        out
    }
}

/// 离屏 layer 实现（[`RenderCtx::push_layer`] / [`RenderCtx::pop_layer`]）。
///
/// 这里的 group opacity 与 [`RenderCtx::push_opacity`] 的逐图元 opacity 是两个
/// 不同契约：layer 内图元仍按当时已有的透明度栈绘制，layer 自己的 opacity 只在
/// 弹栈合成时乘到 straight-alpha 的 alpha 上一次。
impl SoftBackend {
    /// 压入一个离屏 layer（[`RenderCtx::push_layer`] 的实现）。
    ///
    /// 完整遵循 [`LayerSpec`]：遮罩、仿射变换与高斯模糊在弹栈合成阶段统一
    /// 应用。返回 `false` 表示规格无效、遮罩纹理缺失或嵌套超过
    /// [`MAX_LAYER_DEPTH`]；调用方仍必须配对调用 [`Self::pop_layer_impl`]，
    /// 无效 layer 的内容会被完整丢弃。
    fn push_layer_spec_impl(&mut self, spec: LayerSpec) -> bool {
        let clip_depth = self.state.clips().len();
        let transform_depth = self.state.transforms().len();
        let opacity_depth = self.state.opacity_depth();
        let viewport = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        let mask_ready = match spec.mask {
            Some(mask) => self
                .textures
                .get(&mask.texture)
                .is_some_and(|texture| texture.0 > 0 && texture.1 > 0),
            None => true,
        };
        let geometry = if self.layers.len() < MAX_LAYER_DEPTH && mask_ready {
            layer_geometry(&spec, viewport, self.state.current_clip())
        } else {
            None
        };
        let Some(geometry) = geometry else {
            // 超深嵌套或无效规格不再分配缓冲：压入空 clip 与占位层，内容全部
            // 丢弃但保持配对。
            self.state.push_clip(Rect::ZERO);
            self.layers.push(SoftLayer {
                previous_buf: None,
                local_bounds: Rect::ZERO,
                output_bounds: Rect::ZERO,
                opacity: 0.0,
                blend: BlendMode::Normal,
                mask: None,
                transform: None,
                blur_sigma: 0.0,
                clip_depth,
                transform_depth,
                opacity_depth,
                valid: false,
            });
            return false;
        };

        // 与视口等大的透明缓冲让所有既有绘制函数继续使用同一设备像素坐标。
        let buffer_len = self.buf.len();
        let previous_buf = std::mem::replace(&mut self.buf, vec![0; buffer_len]);
        self.state.push_clip(geometry.local_bounds);
        self.layers.push(SoftLayer {
            previous_buf: Some(previous_buf),
            local_bounds: geometry.local_bounds,
            output_bounds: geometry.output_bounds,
            opacity: geometry.opacity,
            blend: spec.blend,
            mask: spec.mask,
            transform: spec.transform,
            blur_sigma: spec.gaussian_blur,
            clip_depth,
            transform_depth,
            opacity_depth,
            valid: true,
        });
        true
    }

    /// 弹出并合成顶层 layer（[`RenderCtx::pop_layer`] 的实现）。
    ///
    /// 弹栈时先把调用方可能遗留在 layer 内的 clip/transform/opacity 全部恢复，
    /// 再按 [`LayerSpec`] 对 layer 缓冲做模糊/仿射/遮罩/混合合成。
    fn pop_layer_impl(&mut self) {
        let Some(mut layer) = self.layers.pop() else {
            return;
        };
        let Some(previous_buf) = layer.previous_buf.take() else {
            // 超深嵌套占位层：从未换出父缓冲，只需恢复调用方遗留的状态栈。
            self.restore_layer_state(layer.clip_depth, layer.transform_depth, layer.opacity_depth);
            return;
        };
        let mut layer_pixels = std::mem::replace(&mut self.buf, previous_buf);
        self.restore_layer_state(layer.clip_depth, layer.transform_depth, layer.opacity_depth);
        if layer.valid {
            self.composite_layer_spec(&mut layer_pixels, &layer);
        }
    }

    /// 当前 layer 栈深度（测试诊断用）。
    #[cfg(test)]
    fn layer_depth(&self) -> usize {
        self.layers.len()
    }

    /// 把逐帧状态栈恢复到 layer 压栈前的深度。
    ///
    /// 若调用方在 layer 内少弹了栈，这里会移除多余项；调用方若多弹了栈，
    /// 私有契约已被破坏，测试构建用断言显式失败，而不是静默接受损坏状态。
    fn restore_layer_state(
        &mut self,
        clip_depth: usize,
        transform_depth: usize,
        opacity_depth: usize,
    ) {
        debug_assert!(self.state.clips().len() >= clip_depth);
        debug_assert!(self.state.transforms().len() >= transform_depth);
        debug_assert!(self.state.opacity_depth() >= opacity_depth);
        while self.state.clips().len() > clip_depth {
            self.state.pop_clip();
        }
        while self.state.transforms().len() > transform_depth {
            self.state.pop_transform();
        }
        while self.state.opacity_depth() > opacity_depth {
            self.state.pop_opacity();
        }
    }

    /// 清屏/换尺寸/帧边界若遇到未配对的 layer，先安全恢复父缓冲和状态。
    fn abort_layers(&mut self) {
        while let Some(layer) = self.layers.pop() {
            if let Some(previous_buf) = layer.previous_buf {
                self.buf = previous_buf;
            }
            self.restore_layer_state(layer.clip_depth, layer.transform_depth, layer.opacity_depth);
        }
    }

    /// 将 straight-alpha layer 像素按 group opacity 合成到当前父缓冲。
    ///
    /// 只缩放 alpha，不预乘 RGB；随后按 `blend_mode` 复用 straight-alpha 的
    /// [`blend`] 或 [`blend_add`]。
    fn composite_layer(&mut self, src: &[Px], bounds: Rect, opacity: f32, blend_mode: BlendMode) {
        if !opacity.is_finite() || opacity <= 0.0 || bounds.is_empty() {
            return;
        }
        let composite = match blend_mode {
            BlendMode::Normal => blend,
            BlendMode::Add => blend_add,
            _ => return,
        };
        let opacity = opacity.clamp(0.0, 1.0);
        let width = self.width as i32;
        let height = self.height as i32;
        let x0 = (bounds.x.floor() as i32).clamp(0, width);
        let x1 = (bounds.right().ceil() as i32).clamp(0, width);
        let y0 = (bounds.y.floor() as i32).clamp(0, height);
        let y1 = (bounds.bottom().ceil() as i32).clamp(0, height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            for x in x0..x1 {
                let index = row + x as usize;
                let Some(&source) = src.get(index) else {
                    continue;
                };
                let alpha = source >> 24;
                if alpha == 0 {
                    continue;
                }
                let scaled_alpha = ((alpha as f32 * opacity).round() as u32).min(255);
                if scaled_alpha == 0 {
                    continue;
                }
                let scaled = (scaled_alpha << 24) | (source & 0x00FF_FFFF);
                if let Some(destination) = self.buf.get_mut(index) {
                    *destination = composite(*destination, scaled);
                }
            }
        }
    }

    /// 对给定的局部影响区域执行预乘可分离高斯模糊。
    ///
    /// `bounds` 已按核截断半径外扩；缓冲仍是全视口大小，但只有 `bounds`
    /// 覆盖的像素会被读取和写回，区域外按透明黑处理；这样既复用全视口
    /// 坐标，也不会为模糊额外分配整屏缓冲。
    fn blur_layer_pixels(&self, pixels: &mut [Px], bounds: Rect, sigma: f32) {
        let Some(kernel) = gaussian_kernel(sigma) else {
            return;
        };
        let width = self.width as usize;
        let height = self.height as usize;
        let x0 = (bounds.x.floor() as i64).clamp(0, width as i64) as usize;
        let x1 = (bounds.right().ceil() as i64).clamp(0, width as i64) as usize;
        let y0 = (bounds.y.floor() as i64).clamp(0, height as i64) as usize;
        let y1 = (bounds.bottom().ceil() as i64).clamp(0, height as i64) as usize;
        if x0 >= x1 || y0 >= y1 || width == 0 || height == 0 {
            return;
        }
        let region_w = x1 - x0;
        let region_h = y1 - y0;
        if pixels.len() < width.saturating_mul(height) {
            return;
        }
        let mut source = vec![[0.0f32; 4]; region_w * region_h];
        for y in 0..region_h {
            let row = (y0 + y) * width;
            for x in 0..region_w {
                source[y * region_w + x] = premul_from_px(pixels[row + x0 + x]);
            }
        }
        let mut horizontal = vec![[0.0f32; 4]; region_w * region_h];
        let radius = crate::gaussian::GAUSSIAN_SAMPLES_PER_SIDE as isize;
        for y in 0..region_h {
            let center_y = y as f32 + 0.5;
            for x in 0..region_w {
                let center_x = x as f32 + 0.5;
                let mut accum = [0.0f32; 4];
                for (tap, weight) in kernel.weights.iter().enumerate() {
                    let offset = (tap as isize - radius) as f32 * kernel.step;
                    let sample = sample_premul_region(
                        &source,
                        region_w,
                        region_h,
                        center_x + offset,
                        center_y,
                    );
                    for channel in 0..4 {
                        accum[channel] += sample[channel] * weight;
                    }
                }
                horizontal[y * region_w + x] = accum;
            }
        }
        for y in 0..region_h {
            let center_y = y as f32 + 0.5;
            for x in 0..region_w {
                let center_x = x as f32 + 0.5;
                let mut accum = [0.0f32; 4];
                for (tap, weight) in kernel.weights.iter().enumerate() {
                    let offset = (tap as isize - radius) as f32 * kernel.step;
                    let sample = sample_premul_region(
                        &horizontal,
                        region_w,
                        region_h,
                        center_x,
                        center_y + offset,
                    );
                    for channel in 0..4 {
                        accum[channel] += sample[channel] * weight;
                    }
                }
                source[y * region_w + x] = accum;
            }
        }
        for y in 0..region_h {
            let row = (y0 + y) * width;
            for x in 0..region_w {
                pixels[row + x0 + x] = px_from_premul(source[y * region_w + x]);
            }
        }
    }

    /// 按完整 [`LayerSpec`] 把 layer 像素合成到当前父缓冲。
    fn composite_layer_spec(&mut self, layer_pixels: &mut [Px], layer: &SoftLayer) {
        if !layer.opacity.is_finite() || layer.opacity <= 0.0 || layer.output_bounds.is_empty() {
            return;
        }
        if layer.blur_sigma > 0.0 {
            if let Some(blur_bounds) =
                expand_gaussian_blur_bounds(layer.local_bounds, layer.blur_sigma)
            {
                self.blur_layer_pixels(layer_pixels, blur_bounds, layer.blur_sigma);
            }
        }
        let plain_normal_or_add =
            layer.mask.is_none() && layer.transform.is_none() && !needs_w3c_blend(layer.blend);
        if plain_normal_or_add {
            self.composite_layer(
                layer_pixels,
                layer.output_bounds,
                layer.opacity,
                layer.blend,
            );
            return;
        }

        let inverse = match layer.transform {
            Some(transform) => match transform.inverse() {
                Some(inverse) => Some(inverse),
                None => return,
            },
            None => None,
        };
        let width = self.width as usize;
        let height = self.height as usize;
        if width == 0 || height == 0 || self.buf.len() < width.saturating_mul(height) {
            return;
        }
        let bounds = layer.output_bounds;
        let x0 = (bounds.x.floor() as i64).clamp(0, width as i64) as usize;
        let x1 = (bounds.right().ceil() as i64).clamp(0, width as i64) as usize;
        let y0 = (bounds.y.floor() as i64).clamp(0, height as i64) as usize;
        let y1 = (bounds.bottom().ceil() as i64).clamp(0, height as i64) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let opacity = layer.opacity.clamp(0.0, 1.0);
        let textures = &self.textures;
        let buffer = &mut self.buf;
        for y in y0..y1 {
            let row = y * width;
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let index = row + x;
                let Some(&destination) = buffer.get(index) else {
                    continue;
                };
                let mut source = match inverse {
                    Some(inverse) => {
                        let local = inverse.transform_point(Pos::new(px, py));
                        sample_layer_px(layer_pixels, width, height, local.x, local.y)
                    }
                    None => layer_pixels.get(index).copied().unwrap_or(0),
                };
                let alpha = source >> 24;
                if alpha == 0 {
                    continue;
                }
                let scaled_alpha = ((alpha as f32 * opacity).round() as u32).min(255);
                if scaled_alpha == 0 {
                    continue;
                }
                source = (scaled_alpha << 24) | (source & 0x00FF_FFFF);
                if let Some(mask) = layer.mask {
                    let factor = mask_coverage_at(textures, mask, px, py);
                    if factor <= 0.0 {
                        continue;
                    }
                    let masked_alpha = ((scaled_alpha as f32 * factor).round() as u32).min(255);
                    if masked_alpha == 0 {
                        continue;
                    }
                    source = (masked_alpha << 24) | (source & 0x00FF_FFFF);
                }
                let blended = if needs_w3c_blend(layer.blend) {
                    let result = composite_premultiplied(
                        layer.blend,
                        premul_from_px(destination),
                        premul_from_px(source),
                    );
                    px_from_premul(result)
                } else if layer.blend == BlendMode::Add {
                    blend_add(destination, source)
                } else {
                    blend(destination, source)
                };
                if let Some(target) = buffer.get_mut(index) {
                    *target = blended;
                }
            }
        }
    }
}

// 在设备坐标中填充抗锯圆角矩形（调用方已完成变换映射与半径缩放）。
impl SoftBackend {
    fn fill_round_rect_device(&mut self, rect: Rect, color: Color, radius: f32) {
        let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if r <= 0.5 {
            self.fill_rect_device(rect, color);
            return;
        }
        let area = self.clip_rect(rect);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let hw = rect.w * 0.5;
        let hh = rect.h * 0.5;
        // 抗锯：1px 过渡带，与 GPU 侧 `soft = 1.0` 一致
        let soft = 1.0;
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let opacity = self.state.current_opacity();
        // **"确定内部"快路**：中间带（`|py-cy| <= hh - r`，没有圆角曲率）里，
        // 像素中心离边界 ≥0.5px 的那些点覆盖率恒为 1，于是**整段一次 pack + 逐像素 blend**，
        // 不必每个像素算一次 SDF（`rounded_rect_distance` 里有 sqrt）。
        //
        // 为什么覆盖率恒为 1：`cov = (0.5 - d)` 且 d 是"到圆角矩形边界的有符号距离"，
        // 内部为负；`d <= -0.5` ⇔ 在"内缩 0.5px 的圆角矩形"里。中间带的截面是直线，
        // 内缩后左右边界就是 `cx ± (hw - 0.5)`，所以区间可以直接算出来，无需开方。
        let cov1_px = pack(color, 1.0, opacity);
        let band_top = cy - (hh - r);
        let band_bottom = cy + (hh - r);
        let full_left = cx - (hw - 0.5);
        let full_right = cx + (hw - 0.5);
        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let py = y as f32 + 0.5;
            let in_band = py >= band_top && py <= band_bottom;
            // 确定内部的 x 区间（像素中心落在 `[full_left, full_right]` 内）
            let (fx0, fx1) = if in_band && hw > 0.5 && r > 0.5 {
                let a = (full_left - 0.5).ceil() as i32;
                let b = (full_right - 0.5).floor() as i32;
                (a.max(x0), (b + 1).min(x1))
            } else {
                (x0, x0)
            };
            for x in x0..fx0 {
                let cov =
                    (0.5 - round_sdf(x as f32 + 0.5, py, cx, cy, hw, hh, r) / soft).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let px = pack(color, cov, opacity);
                if let Some(dst) = self.buf.get_mut(row + x as usize) {
                    *dst = blend(*dst, px);
                }
            }
            if fx1 > fx0 {
                let start = row + fx0 as usize;
                let end = row + fx1 as usize;
                if let Some(dst) = self.buf.get_mut(start..end) {
                    for d in dst {
                        *d = blend(*d, cov1_px);
                    }
                }
            }
            for x in fx1.max(fx0)..x1 {
                let cov =
                    (0.5 - round_sdf(x as f32 + 0.5, py, cx, cy, hw, hh, r) / soft).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let px = pack(color, cov, opacity);
                if let Some(dst) = self.buf.get_mut(row + x as usize) {
                    *dst = blend(*dst, px);
                }
            }
        }
    }
}

/// 是否需要走 W3C 浮点合成（`Normal`/`Add` 保留既有整数快速公式）。
fn needs_w3c_blend(blend: BlendMode) -> bool {
    !matches!(blend, BlendMode::Normal | BlendMode::Add)
}

/// 采样遮罩纹理在父设备坐标 `(px, py)` 处的最终遮罩系数。
fn mask_coverage_at(
    textures: &std::collections::HashMap<y901_ui::image::TextureId, (u32, u32, Vec<u8>, u32)>,
    mask: LayerMask,
    px: f32,
    py: f32,
) -> f32 {
    let Some((texture_width, texture_height, data, _)) = textures.get(&mask.texture) else {
        return 0.0;
    };
    if *texture_width == 0 || *texture_height == 0 {
        return 0.0;
    }
    let u = (px - mask.rect.x) / mask.rect.w;
    let v = (py - mask.rect.y) / mask.rect.h;
    if !u.is_finite() || !v.is_finite() || !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return if mask.invert { 1.0 } else { 0.0 };
    }
    let rgba = SoftBackend::sample_bilinear_tex(
        (data.as_slice(), *texture_width, *texture_height),
        u * *texture_width as f32,
        v * *texture_height as f32,
    );
    mask_factor(mask.mode, rgba, mask.invert)
}

impl TextMetrics for SoftBackend {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        // **per-text 字号**：`Some(px)` 时按该字号**现算 cell**（不按比例缩放，
        // 避免 CJK/等宽混排的亚像素误差）；`None` 走引擎默认 cell —— 与加字段前逐像素一致。
        let cell = match style.size {
            Some(px) if px > 0.0 => {
                // **per-text 字号乘 DPI**：`px` 是逻辑像素，引擎需物理像素。
                let (w, h) = crate::font::cell_metrics_for(px * self.dpi_scale);
                Size::new(w, h)
            }
            _ => self.cell,
        };
        // **复杂脚本按 shaping 结果量宽度**（feature `shaping`）。
        //
        // 为什么必须：`draw_text` 对复杂脚本走 shaped 路径，实际推进是 shaping 给出的
        // advance 之和；若这里仍按"字符数 × 格宽"算，量出来的宽度与画出来的宽度不一致 ——
        // 表现为标签被裁 / 留白、折行按错误宽度断句。
        #[cfg(feature = "shaping")]
        {
            if crate::text::needs_shaping(text) {
                let px = self.physical_px(style);
                if let Some(layout) = self.cached_shaped_layout(text, px) {
                    return Size::new(layout.layout.width, cell.h);
                }
                if self.shaping_fail_closed_for() {
                    return Size::new(0.0, cell.h);
                }
                if let Some(w) = self.text.shaped_width(text, px) {
                    return Size::new(w, cell.h);
                }
            }
        }
        // 格数的**唯一来源**是 `y901_core::char_width`（经 `cell_span`），
        // 此处**不做二次加工**：零宽/组合字符就是 0 格（控制字符由 core 的 `unwrap_or(1)` 兜底为 1）。
        if self.proportional_text {
            // **无显式字号时用引擎基准字号**：
            // 光栅化用的就是它，用 `cell.w`(8) 会算出半宽的 advance，
            // 而字形仍按 16px 画 ⇒ **所有字重叠在一起**。
            let px = self.physical_px(style);
            // 与 `draw_text_sized` 共用 `advance_of`：异常/零/负 advance 必须回退到
            // 同一套格宽，否则测量宽度与实际绘制推进在缺字时不一致。
            let w: f32 = text.chars().map(|c| self.advance_of(c, px, cell.w)).sum();
            return Size::new(w, cell.h);
        }
        let cells: f32 = text.chars().map(|c| self.text.cell_span(c) as f32).sum();
        Size::new(cells * cell.w, cell.h)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        {
            if crate::text::needs_shaping(text) {
                let px = self.physical_px(style);
                if let Some(layout) = self.cached_shaped_layout(text, px) {
                    return Some(ShapedLineMetrics {
                        width: layout.layout.width,
                        carets: layout
                            .layout
                            .carets
                            .iter()
                            .map(|caret| y901_ui::TextCaret {
                                offset: caret.byte,
                                x: caret.x,
                            })
                            .collect(),
                    });
                }
            }
            None
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style);
            None
        }
    }

    fn shaped_line_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        {
            if direction != TextDirection::Auto || crate::text::needs_shaping(text) {
                let px = self.physical_px(style);
                if let Some(layout) = self.cached_shaped_layout_directional(text, px, direction) {
                    return Some(ShapedLineMetrics {
                        width: layout.layout.width,
                        carets: layout
                            .layout
                            .carets
                            .iter()
                            .map(|caret| y901_ui::TextCaret {
                                offset: caret.byte,
                                x: caret.x,
                            })
                            .collect(),
                    });
                }
            }
            None
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style, direction);
            None
        }
    }

    fn shaped_line_full(&self, text: &str, style: &TextStyle) -> Option<ShapedLineLayout> {
        self.shaped_line_full_directional(text, style, TextDirection::Auto)
    }

    fn shaped_line_full_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        #[cfg(feature = "shaping")]
        {
            // 这里**不**先问 `needs_shaping`：比例排版需要 kerning/ligature 的真实
            // advance 与 glyph id，即使文本只含 Latin。
            let px = self.physical_px(style);
            if let Some(layout) = self.cached_shaped_layout_directional(text, px, direction) {
                return Some(cached_shaped_ui_layout(&layout).0);
            }
            None
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style, direction);
            None
        }
    }

    fn shaped_layout_report_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> y901_ui::TextLayoutReportLookup {
        #[cfg(feature = "shaping")]
        {
            let px = self.physical_px(style);
            if let Some(entry) = self.cached_shaped_layout_directional(text, px, direction) {
                if let Some(report) = &entry.report {
                    return y901_ui::TextLayoutReportLookup::Available(std::sync::Arc::clone(
                        report,
                    ));
                }
            }
            y901_ui::TextLayoutReportLookup::Unavailable
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style, direction);
            y901_ui::TextLayoutReportLookup::Unavailable
        }
    }

    fn shaped_line_full_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        #[cfg(feature = "shaping")]
        {
            let shaping_runs = ui_runs_to_shaping_runs(text, runs)?;
            let px = self.physical_px(style);
            let layout = self.cached_shaped_layout_with_runs(text, px, &shaping_runs)?;
            Some(cached_shaped_ui_layout(&layout))
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style, runs);
            None
        }
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        #[cfg(feature = "shaping")]
        if crate::text::needs_shaping(text) {
            let px = self.physical_px(style);
            if let Some(layout) = self.cached_shaped_layout(text, px) {
                return layout.layout.caret_x(offset);
            }
            if self.shaping_fail_closed_for() {
                return 0.0;
            }
        }
        cell_caret_x(self, text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        #[cfg(feature = "shaping")]
        if crate::text::needs_shaping(text) {
            let px = self.physical_px(style);
            if let Some(layout) = self.cached_shaped_layout(text, px) {
                return layout.layout.caret_offset(x);
            }
            if self.shaping_fail_closed_for() {
                return 0;
            }
        }
        cell_caret_offset(self, text, x, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        match style.size {
            Some(px) if px > 0.0 => crate::font::cell_metrics_for(px * self.dpi_scale).1,
            _ => self.cell.h,
        }
    }

    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        let px = self.physical_px(style);
        crate::font::ascent_at_size(self.text.ascent(), self.text.size_px(), px)
    }

    /// 墨迹深度 = `(ascent + descent) × 字号比`（见 `TextMetrics::ink_bounds`）。
    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        let px = self.physical_px(style);
        (
            0.0,
            crate::font::ascent_at_size(
                self.text.ascent() + self.text.descent(),
                self.text.size_px(),
                px,
            ),
        )
    }

    fn theme_tokens(&self) -> y901_ui::theme::ThemeTokens {
        *self.theme().tokens()
    }

    fn scale(&self) -> f32 {
        self.dpi_scale
    }

    fn font_revision(&self) -> u64 {
        self.font_revision
    }

    fn font_generation(&self) -> FontGeneration {
        self.font_context.generation()
    }

    fn shaping_fail_closed(&self) -> bool {
        #[cfg(feature = "shaping")]
        {
            self.shaping_fail_closed_for()
        }
        #[cfg(not(feature = "shaping"))]
        {
            false
        }
    }

    fn font_metrics(&self, style: &TextStyle) -> FontMetrics {
        let px = self.physical_px(style);
        if let Some(metrics) = self.text.primary_font_metrics(px) {
            return metrics;
        }
        let base = self.text.size_px().max(1.0);
        FontMetrics::new(
            crate::font::ascent_at_size(self.text.ascent(), base, px),
            crate::font::ascent_at_size(self.text.descent(), base, px),
            0.0,
            px,
            0,
        )
    }

    fn line_font_metrics(&self, text: &str, style: &TextStyle) -> FontMetrics {
        let px = self.physical_px(style);
        let primary = self.font_metrics(style);
        crate::font::line_font_metrics_for_engine(self.text.as_ref(), text, primary, px)
    }

    fn line_font_metrics_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        #[cfg(feature = "shaping")]
        if direction != TextDirection::Auto {
            let px = self.physical_px(style);
            let primary = self.font_metrics(style);
            return crate::font::line_font_metrics_for_engine_directional(
                self.text.as_ref(),
                text,
                primary,
                px,
                direction,
            );
        }
        #[cfg(not(feature = "shaping"))]
        let _ = direction;
        self.line_font_metrics(text, style)
    }

    fn line_font_metrics_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        #[cfg(feature = "shaping")]
        if let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) {
            let px = self.physical_px(style);
            let primary = self.font_metrics(style);
            return crate::font::line_font_metrics_for_engine_with_runs(
                self.text.as_ref(),
                text,
                primary,
                px,
                &shaping_runs,
            );
        }
        #[cfg(not(feature = "shaping"))]
        let _ = runs;
        self.line_font_metrics(text, style)
    }

    fn styled_metrics_supported(&self) -> bool {
        #[cfg(feature = "shaping")]
        {
            self.styled_selection_active()
        }
        #[cfg(not(feature = "shaping"))]
        {
            false
        }
    }

    fn measure_text_styled(&self, text: &str, style: &TypographyStyle) -> Size {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            let line_h = self.styled_cell(style).h;
            if text.is_empty() {
                return Size::new(0.0, line_h);
            }
            if let Some(layout) = self.cached_shaped_layout_directional_styled(
                text,
                px,
                TextDirection::Auto,
                &request,
            ) {
                return Size::new(layout.layout.width, line_h);
            }
            return Size::new(0.0, line_h);
        }
        self.measure_text(text, &typography_legacy_text_style(style))
    }

    fn shaped_line_styled(&self, text: &str, style: &TypographyStyle) -> Option<ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            if text.is_empty() {
                return None;
            }
            let px = self.styled_physical_px(style);
            let layout = self.cached_shaped_layout_directional_styled(
                text,
                px,
                TextDirection::Auto,
                &request,
            )?;
            return Some(ShapedLineMetrics {
                width: layout.layout.width,
                carets: layout
                    .layout
                    .carets
                    .iter()
                    .map(|caret| y901_ui::TextCaret {
                        offset: caret.byte,
                        x: caret.x,
                    })
                    .collect(),
            });
        }
        self.shaped_line(text, &typography_legacy_text_style(style))
    }

    fn shaped_line_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            if text.is_empty() {
                return None;
            }
            let px = self.styled_physical_px(style);
            let layout =
                self.cached_shaped_layout_directional_styled(text, px, direction, &request)?;
            return Some(ShapedLineMetrics {
                width: layout.layout.width,
                carets: layout
                    .layout
                    .carets
                    .iter()
                    .map(|caret| y901_ui::TextCaret {
                        offset: caret.byte,
                        x: caret.x,
                    })
                    .collect(),
            });
        }
        self.shaped_line_directional(text, &typography_legacy_text_style(style), direction)
    }

    fn shaped_line_full_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            let layout =
                self.cached_shaped_layout_directional_styled(text, px, direction, &request)?;
            return Some(cached_shaped_ui_layout(&layout).0);
        }
        self.shaped_line_full_directional(text, &typography_legacy_text_style(style), direction)
    }

    fn shaped_line_full_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let shaping_runs = ui_runs_to_shaping_runs(text, runs)?;
            let px = self.styled_physical_px(style);
            let layout =
                self.cached_shaped_layout_with_runs_styled(text, px, &shaping_runs, &request)?;
            return Some(cached_shaped_ui_layout(&layout));
        }
        self.shaped_line_full_with_runs(text, &typography_legacy_text_style(style), runs)
    }

    fn shaped_layout_report_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> y901_ui::TextLayoutReportLookup {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            if let Some(entry) =
                self.cached_shaped_layout_directional_styled(text, px, direction, &request)
            {
                if let Some(report) = &entry.report {
                    return y901_ui::TextLayoutReportLookup::Available(std::sync::Arc::clone(
                        report,
                    ));
                }
            }
            return y901_ui::TextLayoutReportLookup::Unavailable;
        }
        self.shaped_layout_report_directional(text, &typography_legacy_text_style(style), direction)
    }

    fn caret_x_styled(&self, text: &str, offset: usize, style: &TypographyStyle) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            if text.is_empty() {
                return 0.0;
            }
            let px = self.styled_physical_px(style);
            return self
                .cached_shaped_layout_directional_styled(text, px, TextDirection::Auto, &request)
                .map(|layout| layout.layout.caret_x(offset))
                .unwrap_or(0.0);
        }
        cell_caret_x(self, text, offset, &typography_legacy_text_style(style))
    }

    fn caret_offset_styled(&self, text: &str, x: f32, style: &TypographyStyle) -> usize {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            if text.is_empty() {
                return 0;
            }
            let px = self.styled_physical_px(style);
            return self
                .cached_shaped_layout_directional_styled(text, px, TextDirection::Auto, &request)
                .map(|layout| layout.layout.caret_offset(x))
                .unwrap_or(0);
        }
        cell_caret_offset(self, text, x, &typography_legacy_text_style(style))
    }

    fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
        self.styled_cell(style).h
    }

    fn baseline_offset_styled(&self, style: &TypographyStyle) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            return self
                .text
                .primary_font_metrics_styled(&request, px)
                .map(|metrics| metrics.ascent())
                .unwrap_or(0.0);
        }
        self.baseline_offset(&typography_legacy_text_style(style))
    }

    fn ink_bounds_styled(&self, style: &TypographyStyle) -> (f32, f32) {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            let depth = self
                .text
                .primary_font_metrics_styled(&request, px)
                .map(|metrics| metrics.ascent() + metrics.descent())
                .unwrap_or(0.0);
            return (0.0, depth);
        }
        self.ink_bounds(&typography_legacy_text_style(style))
    }

    fn font_metrics_styled(&self, style: &TypographyStyle) -> FontMetrics {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            return self
                .text
                .primary_font_metrics_styled(&request, px)
                .unwrap_or_else(|| FontMetrics::new(0.0, 0.0, 0.0, px, 0));
        }
        self.font_metrics(&typography_legacy_text_style(style))
    }

    fn line_font_metrics_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            let px = self.styled_physical_px(style);
            let primary = self.font_metrics_styled(style);
            return crate::font::line_font_metrics_for_engine_styled_directional(
                self.text.as_ref(),
                &request,
                text,
                primary,
                px,
                direction,
            );
        }
        self.line_font_metrics_directional(text, &typography_legacy_text_style(style), direction)
    }

    fn line_font_metrics_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        #[cfg(feature = "shaping")]
        if let Some(request) = self.styled_request_or_legacy(style) {
            if let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) {
                let px = self.styled_physical_px(style);
                let primary = self.font_metrics_styled(style);
                return crate::font::line_font_metrics_for_engine_styled_with_runs(
                    self.text.as_ref(),
                    &request,
                    text,
                    primary,
                    px,
                    &shaping_runs,
                );
            }
            return self.font_metrics_styled(style);
        }
        self.line_font_metrics_with_runs(text, &typography_legacy_text_style(style), runs)
    }
}

/// 逐字符光标 X 的默认算法（与 `TextMetrics::caret_x` 的默认实现同口径）。
fn cell_caret_x(metrics: &dyn TextMetrics, text: &str, offset: usize, style: &TextStyle) -> f32 {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let mut x = 0.0;
    let mut buf = [0u8; 4];
    for ch in text[..offset].chars() {
        x += metrics.measure_text(ch.encode_utf8(&mut buf), style).w;
    }
    x
}

/// 逐字符反查光标的默认算法（与 `TextMetrics::caret_offset` 的默认实现同口径）。
fn cell_caret_offset(metrics: &dyn TextMetrics, text: &str, x: f32, style: &TextStyle) -> usize {
    let mut best = 0;
    let mut best_dist = x.abs();
    let mut pen = 0.0;
    let mut buf = [0u8; 4];
    for (idx, ch) in text.char_indices() {
        pen += metrics.measure_text(ch.encode_utf8(&mut buf), style).w;
        let boundary = idx + ch.len_utf8();
        let dist = (x - pen).abs();
        if dist < best_dist {
            best = boundary;
            best_dist = dist;
        }
    }
    best
}

impl SoftBackend {
    /// 当前样式最终使用的物理字号。
    ///
    /// 缺省字号直接取引擎已物理化的基准字号；显式逻辑字号才乘窗口 DPI。
    fn physical_px(&self, style: &TextStyle) -> f32 {
        crate::font::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0)
    }

    /// styled 度量使用的最终物理字号（逻辑字号乘 DPI，缺省用引擎物理基准）。
    #[cfg(feature = "shaping")]
    fn styled_physical_px(&self, style: &TypographyStyle) -> f32 {
        crate::font::physical_text_px(style.size(), self.text.size_px(), self.dpi_scale, 1.0)
    }

    /// styled 行盒使用的 cell 尺寸，与 legacy `measure_text` 同口径。
    fn styled_cell(&self, style: &TypographyStyle) -> Size {
        match style.size() {
            Some(px) if px.is_finite() && px > 0.0 => {
                let (w, h) = crate::font::cell_metrics_for(px * self.dpi_scale);
                Size::new(w, h)
            }
            _ => self.cell,
        }
    }

    /// 仅当引擎具备逐调用选面能力时构造完整请求。
    #[cfg(feature = "shaping")]
    fn styled_request_or_legacy(&self, style: &TypographyStyle) -> Option<FontSelectionRequest> {
        self.styled_selection_active()
            .then(|| typography_font_request(style))
    }

    #[cfg(feature = "shaping")]
    fn shaping_fail_closed_for(&self) -> bool {
        self.text.font_context_identity().is_some()
    }

    #[cfg(feature = "shaping")]
    fn next_shaped_layout_tick(&self) -> u64 {
        self.shaped_layout_clock
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1)
    }

    #[cfg(feature = "shaping")]
    fn find_shaped_layout(
        &self,
        matches: &impl Fn(&CachedShapedLayout) -> bool,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let cache = self
            .shaped_layouts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = cache.iter().flatten().find(|entry| matches(entry))?;
        entry.touch(self.next_shaped_layout_tick());
        Some(std::sync::Arc::clone(entry))
    }

    #[cfg(feature = "shaping")]
    fn commit_shaped_layout(
        &self,
        slot: usize,
        matches: &impl Fn(&CachedShapedLayout) -> bool,
        entry: std::sync::Arc<CachedShapedLayout>,
    ) -> std::sync::Arc<CachedShapedLayout> {
        let mut cache = self
            .shaped_layouts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = cache.iter().flatten().find(|entry| matches(entry)) {
            existing.touch(self.next_shaped_layout_tick());
            return std::sync::Arc::clone(existing);
        }
        entry.touch(self.next_shaped_layout_tick());
        insert_shaped_layout(
            &mut cache,
            slot,
            std::sync::Arc::clone(&entry),
            crate::text::SHAPED_LAYOUT_CACHE_ENTRY_MAX_BYTES,
            crate::text::SHAPED_LAYOUT_CACHE_MAX_BYTES,
        );
        entry
    }

    /// **按字号绘制文本**（per-text 字号）。
    ///
    /// 组合方式（**字号与变换缩放的关系**）：
    /// `px_final = px * map_scale()`，然后**按 `px_final` 光栅化**字形。
    ///
    /// 为何不用"固定字号 + mip 降采样"（旧路径的做法）：
    /// mip 链只能**缩小**（L1=1/2、L2=1/4），而字号可大可小；
    /// 按目标字号重新光栅化能得到**真实轮廓**，这正是引擎已具备的能力。
    ///
    /// 基线：ascent 随目标字号按基准引擎字号同比缩放，且 `px_final` 已包括
    /// DPI 与变换缩放。不要复用固定 ascent，否则不同字号会共用一条基线。
    #[cfg(feature = "shaping")]
    fn cached_shaped_layout(
        &self,
        text: &str,
        px: f32,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        self.cached_shaped_layout_directional(text, px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    fn cached_shaped_layout_directional(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let generation = self.font_context.generation();
        let shaping_identity = self.text.shaping_identity();
        self.cached_shaped_layout_with_identity(text, px, direction, generation, shaping_identity)
    }

    #[cfg(feature = "shaping")]
    fn cached_shaped_layout_with_identity(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
        generation: FontGeneration,
        shaping_identity: crate::font::ShapingIdentity,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let px_key = px.to_bits();
        let slot = shaped_layout_slot(text, px_key, direction, None, generation, shaping_identity);
        let matches = |entry: &CachedShapedLayout| {
            entry.px_key == px_key
                && entry.direction == direction
                && entry.runs.is_none()
                && entry.generation == generation
                && entry.shaping_identity == shaping_identity
                && entry.request.is_none()
                && entry.text == text
        };
        if let Some(entry) = self.find_shaped_layout(&matches) {
            return Some(entry);
        }

        let report = self.build_shaped_layout_report_directional(text, px, direction)?;
        let entry = std::sync::Arc::new(CachedShapedLayout {
            text: text.to_owned(),
            px_key,
            direction,
            runs: None,
            generation,
            shaping_identity,
            request: None,
            layout: std::sync::Arc::new(report.layout),
            visual_carets: Vec::new(),
            report: report.report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit_shaped_layout(slot, &matches, entry))
    }

    #[cfg(feature = "shaping")]
    fn cached_shaped_layout_with_runs(
        &self,
        text: &str,
        px: f32,
        runs: &[crate::text::ShapingRun],
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        self.cached_shaped_layout_with_runs_and_identity(
            text,
            px,
            runs,
            self.font_context.generation(),
            self.text.shaping_identity(),
        )
    }

    #[cfg(feature = "shaping")]
    fn cached_shaped_layout_with_runs_and_identity(
        &self,
        text: &str,
        px: f32,
        runs: &[crate::text::ShapingRun],
        generation: FontGeneration,
        shaping_identity: crate::font::ShapingIdentity,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        if text.is_empty() || runs.is_empty() {
            return None;
        }
        let px_key = px.to_bits();
        let slot = shaped_layout_slot(
            text,
            px_key,
            TextDirection::Auto,
            Some(runs),
            generation,
            shaping_identity,
        );
        let matches = |entry: &CachedShapedLayout| {
            entry.px_key == px_key
                && entry.runs.as_deref() == Some(runs)
                && entry.generation == generation
                && entry.shaping_identity == shaping_identity
                && entry.request.is_none()
                && entry.text == text
        };
        if let Some(entry) = self.find_shaped_layout(&matches) {
            return Some(entry);
        }

        let report = self.build_shaped_layout_report_with_runs(text, px, runs)?;
        let visual_carets = report
            .visual_carets
            .into_iter()
            .map(|stop| y901_ui::VisualCaretStop {
                caret: y901_ui::TextCaret {
                    offset: stop.byte,
                    x: stop.x,
                },
                run_index: stop.run_index,
            })
            .collect();
        let entry = std::sync::Arc::new(CachedShapedLayout {
            text: text.to_owned(),
            px_key,
            direction: TextDirection::Auto,
            runs: Some(runs.to_vec()),
            generation,
            shaping_identity,
            request: None,
            layout: std::sync::Arc::new(report.layout),
            visual_carets,
            report: report.report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit_shaped_layout(slot, &matches, entry))
    }

    /// 当前引擎是否具备逐调用请求选面能力（必须同时启用 `shaping`）。
    #[cfg(feature = "shaping")]
    fn styled_selection_active(&self) -> bool {
        self.text.styled_font_selection_supported()
    }

    #[cfg(feature = "shaping")]
    #[allow(clippy::too_many_arguments)]
    fn cached_shaped_layout_styled_inner(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
        runs: Option<&[crate::text::ShapingRun]>,
        generation: FontGeneration,
        shaping_identity: crate::font::ShapingIdentity,
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        if runs.is_some() && (text.is_empty() || runs.is_some_and(|runs| runs.is_empty())) {
            return None;
        }
        let px_key = px.to_bits();
        let slot = shaped_layout_slot(text, px_key, direction, runs, generation, shaping_identity);
        let matches = |entry: &CachedShapedLayout| {
            entry.px_key == px_key
                && entry.direction == direction
                && entry.runs.as_deref() == runs
                && entry.generation == generation
                && entry.shaping_identity == shaping_identity
                && entry.request.as_ref() == Some(request)
                && entry.text == text
        };
        if let Some(entry) = self.find_shaped_layout(&matches) {
            return Some(entry);
        }

        let (layout, visual_carets, report) = match runs {
            Some(shaping_runs) => {
                let report = self.build_shaped_layout_report_with_runs_styled(
                    text,
                    px,
                    shaping_runs,
                    request,
                )?;
                let visual_carets = report
                    .visual_carets
                    .into_iter()
                    .map(|stop| y901_ui::VisualCaretStop {
                        caret: y901_ui::TextCaret {
                            offset: stop.byte,
                            x: stop.x,
                        },
                        run_index: stop.run_index,
                    })
                    .collect();
                (report.layout, visual_carets, report.report)
            }
            None => {
                let report = self
                    .build_shaped_layout_report_directional_styled(text, px, direction, request)?;
                (report.layout, Vec::new(), report.report)
            }
        };
        let entry = std::sync::Arc::new(CachedShapedLayout {
            text: text.to_owned(),
            px_key,
            direction,
            runs: runs.map(<[crate::text::ShapingRun]>::to_vec),
            generation,
            shaping_identity,
            request: Some(request.clone()),
            layout: std::sync::Arc::new(layout),
            visual_carets,
            report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit_shaped_layout(slot, &matches, entry))
    }

    #[cfg(feature = "shaping")]
    fn cached_shaped_layout_directional_styled(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let generation = self.font_context.generation();
        let shaping_identity = self.text.shaping_identity_styled(request);
        self.cached_shaped_layout_styled_inner(
            text,
            px,
            direction,
            None,
            generation,
            shaping_identity,
            request,
        )
    }

    #[cfg(feature = "shaping")]
    fn cached_shaped_layout_with_runs_styled(
        &self,
        text: &str,
        px: f32,
        runs: &[crate::text::ShapingRun],
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let generation = self.font_context.generation();
        let shaping_identity = self.text.shaping_identity_styled(request);
        self.cached_shaped_layout_styled_inner(
            text,
            px,
            TextDirection::Auto,
            Some(runs),
            generation,
            shaping_identity,
            request,
        )
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_report_directional_styled(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
        request: &FontSelectionRequest,
    ) -> Option<crate::text::ShapedLayoutReport> {
        crate::text::layout::shape_text_by_cluster_with_direction_and_resolution_at(
            text,
            px,
            direction,
            |range, _cluster| {
                self.text
                    .resolve_cluster_in_text_directional_styled(request, text, direction, range)
            },
            |face| self.text.shaping_face_styled(request, face),
        )
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_report_with_runs_styled(
        &self,
        text: &str,
        px: f32,
        runs: &[crate::text::ShapingRun],
        request: &FontSelectionRequest,
    ) -> Option<crate::text::ShapedRunsReport> {
        crate::text::shape_text_by_cluster_with_runs_and_resolution_at(
            text,
            px,
            runs,
            |range, _cluster| {
                self.text
                    .resolve_cluster_in_text_with_runs_styled(request, text, runs, range)
            },
            |face| self.text.shaping_face_styled(request, face),
        )
    }

    #[cfg(feature = "shaping")]
    #[allow(dead_code)]
    fn build_shaped_layout(&self, text: &str, px: f32) -> Option<crate::text::ShapedLayout> {
        self.build_shaped_layout_directional(text, px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_directional(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
    ) -> Option<crate::text::ShapedLayout> {
        self.build_shaped_layout_report_directional(text, px, direction)
            .map(|report| report.layout)
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_report_directional(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
    ) -> Option<crate::text::ShapedLayoutReport> {
        if self.text.font_context_identity().is_some() {
            return crate::text::layout::shape_text_by_cluster_with_direction_and_resolution_at(
                text,
                px,
                direction,
                |range, _cluster| {
                    self.text
                        .resolve_cluster_in_text_directional(text, direction, range)
                },
                |face| self.text.shaping_face(face),
            );
        }
        crate::text::layout::shape_text_by_cluster_with_direction_and_faces(
            text,
            px,
            direction,
            |cluster| self.text.face_for_cluster(cluster),
            |face| self.text.shaping_face(face),
        )
        .map(|layout| crate::text::ShapedLayoutReport {
            layout,
            diagnostics: Vec::new(),
            diagnostics_dropped: 0,
            ownership_completeness: crate::text::OwnershipCompleteness::Unavailable,
            association_completeness: crate::text::AssociationCompleteness::Unavailable,
            report: None,
        })
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_report_with_runs(
        &self,
        text: &str,
        px: f32,
        runs: &[crate::text::ShapingRun],
    ) -> Option<crate::text::ShapedRunsReport> {
        if self.text.font_context_identity().is_some() {
            return crate::text::shape_text_by_cluster_with_runs_and_resolution_at(
                text,
                px,
                runs,
                |range, _cluster| {
                    self.text
                        .resolve_cluster_in_text_with_runs(text, runs, range)
                },
                |face| self.text.shaping_face(face),
            );
        }
        crate::text::shape_text_by_cluster_with_runs_and_faces(
            text,
            px,
            runs,
            |cluster| self.text.face_for_cluster(cluster),
            |face| self.text.shaping_face(face),
        )
    }

    /// 供 GPU 场景复用的 shaped 布局缓存。
    ///
    /// GPU 与 Soft 共用同一个 `FontEngine` 和同一套 shaping 参数；如果 GPU 自己
    /// 每帧重新 shaping，会在 WebGL/D3D 的文本密集帧里重复付出 rustybuzz 的成本。
    /// 这里返回缓存里的 `Arc<ShapedLayout>`，不复制字形列表。
    #[cfg(feature = "shaping")]
    #[allow(dead_code)]
    pub(crate) fn shaped_layout_for_gpu(
        &self,
        text: &str,
        px: f32,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.shaped_layout_for_gpu_directional(text, px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    pub(crate) fn shaped_layout_for_gpu_directional(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.cached_shaped_layout_directional(text, px, direction)
            .map(|entry| std::sync::Arc::clone(&entry.layout))
    }

    #[cfg(feature = "shaping")]
    pub(crate) fn shaped_layout_for_gpu_with_runs(
        &self,
        text: &str,
        px: f32,
        runs: &[TextRun],
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        let shaping_runs = ui_runs_to_shaping_runs(text, runs)?;
        self.cached_shaped_layout_with_runs(text, px, &shaping_runs)
            .map(|entry| std::sync::Arc::clone(&entry.layout))
    }

    /// 供 GPU 场景复用的调用级 styled shaped 布局（显式方向）。
    #[cfg(feature = "shaping")]
    pub(crate) fn shaped_layout_for_gpu_directional_styled(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.cached_shaped_layout_directional_styled(text, px, direction, request)
            .map(|entry| std::sync::Arc::clone(&entry.layout))
    }

    /// 供 GPU 场景复用的调用级 styled shaped 布局（显式视觉 run）。
    #[cfg(feature = "shaping")]
    pub(crate) fn shaped_layout_for_gpu_with_runs_styled(
        &self,
        text: &str,
        px: f32,
        runs: &[TextRun],
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        let shaping_runs = ui_runs_to_shaping_runs(text, runs)?;
        self.cached_shaped_layout_with_runs_styled(text, px, &shaping_runs, request)
            .map(|entry| std::sync::Arc::clone(&entry.layout))
    }

    #[cfg(feature = "shaping")]
    pub(crate) fn styled_selection_supported(&self) -> bool {
        self.styled_selection_active()
    }

    /// styled shaped 绘制入口。
    ///
    /// `None` 表示当前引擎没有请求级选面能力，调用方应按
    /// [`styled_legacy_render_style`] 转交 legacy 绘制；一旦请求级选面生效，
    /// 任何 shaping / face 解析失败都 fail closed 并返回 `Some(0.0)`，不得
    /// 静默回退到构造期固定链。
    #[cfg(feature = "shaping")]
    #[allow(clippy::too_many_arguments)]
    fn draw_shaped_text_styled(
        &mut self,
        user_origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        direction: TextDirection,
        runs: Option<&[TextRun]>,
        baseline_offset: Option<f32>,
    ) -> Option<f32> {
        if !self.styled_selection_active() {
            return None;
        }
        if text.is_empty() {
            return Some(0.0);
        }
        let request = typography_font_request(typography);
        let px_final = crate::font::physical_text_px(
            typography.size(),
            self.text.size_px(),
            self.dpi_scale,
            self.map_scale(),
        );
        let layout = match runs {
            Some(runs) => {
                let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) else {
                    return Some(0.0);
                };
                let Some(layout) = self.cached_shaped_layout_with_runs_styled(
                    text,
                    px_final,
                    &shaping_runs,
                    &request,
                ) else {
                    return Some(0.0);
                };
                layout
            }
            None => {
                let Some(layout) = self
                    .cached_shaped_layout_directional_styled(text, px_final, direction, &request)
                else {
                    return Some(0.0);
                };
                layout
            }
        };
        Some(self.paint_shaped_layout_with(
            user_origin,
            text,
            style,
            px_final,
            &layout,
            Some(&request),
            baseline_offset,
        ))
    }

    /// **shaped 绘制**（feature `shaping`）：按字形 id 从图集取位图，按 shaping 给出的
    /// 偏移/推移落笔。与 `draw_text_sized` 共用同一套裁剪、加粗、混色逻辑。
    ///
    /// 返回：本行推进的宽度（像素）。
    #[cfg(feature = "shaping")]
    fn draw_text_shaped(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        style_px: Option<f32>,
    ) -> f32 {
        self.draw_text_shaped_directional(origin, text, style, style_px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    fn draw_text_shaped_directional(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        style_px: Option<f32>,
        direction: TextDirection,
    ) -> f32 {
        // **保留未映射的原点**：下面两条回退路径会转调 `draw_text_sized`，而它自己
        // 入口会 `map_point`。如果这里把已经映射过的点传下去，变换就被应用两次
        // （`p → o + (p−o)·s²`）：有缩放动画时复杂文本会整体偏移
        // （s=0.8、距变换原点 300px 时偏约 48px），而恒等变换下完全看不出来。
        let user_origin = origin;
        let scale = self.map_scale();
        let px_final =
            crate::font::physical_text_px(style_px, self.text.size_px(), self.dpi_scale, scale);

        let Some(layout) = self.cached_shaped_layout_directional(text, px_final, direction) else {
            if self.shaping_fail_closed_for() {
                return 0.0;
            }
            let fallback_px = style_px.filter(|px| px.is_finite() && *px > 0.0).unwrap_or(
                self.text.size_px()
                    / if self.dpi_scale.is_finite() && self.dpi_scale > 0.0 {
                        self.dpi_scale
                    } else {
                        1.0
                    },
            );
            return self.draw_text_sized(user_origin, text, style, fallback_px);
        };
        self.paint_shaped_layout(user_origin, text, style, px_final, &layout)
    }

    #[cfg(feature = "shaping")]
    fn draw_text_runs_shaped(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<f32> {
        let strict = self.shaping_fail_closed_for();
        let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) else {
            return strict.then_some(0.0);
        };
        let scale = self.map_scale();
        let px_final =
            crate::font::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, scale);
        if let Some(layout) = self.cached_shaped_layout_with_runs(text, px_final, &shaping_runs) {
            return Some(self.paint_shaped_layout(origin, text, style, px_final, &layout));
        }
        if strict && runs_cover_text_exactly(text, runs) {
            return Some(0.0);
        }
        None
    }

    #[cfg(feature = "shaping")]
    fn paint_shaped_layout(
        &mut self,
        user_origin: Pos,
        text: &str,
        style: &TextStyle,
        px_final: f32,
        layout: &CachedShapedLayout,
    ) -> f32 {
        self.paint_shaped_layout_with(user_origin, text, style, px_final, layout, None, None)
    }

    #[cfg(feature = "shaping")]
    #[allow(clippy::too_many_arguments)]
    fn paint_shaped_layout_with(
        &mut self,
        user_origin: Pos,
        text: &str,
        style: &TextStyle,
        px_final: f32,
        layout: &CachedShapedLayout,
        request: Option<&FontSelectionRequest>,
        baseline_offset: Option<f32>,
    ) -> f32 {
        let mapped = self.map_point(user_origin);
        let origin = Pos::new(mapped.x, mapped.y);
        let (cell_w, cell_h) = crate::font::cell_metrics_for(px_final);
        let ascent = baseline_offset
            .filter(|offset| offset.is_finite())
            .map(|offset| (offset * self.map_scale()).max(0.0))
            .or_else(|| {
                request.and_then(|request| {
                    self.text
                        .primary_font_metrics_styled(request, px_final)
                        .map(|metrics| metrics.ascent())
                })
            })
            .unwrap_or_else(|| {
                crate::font::ascent_at_size(self.text.ascent(), self.text.size_px(), px_final)
            });
        self.observe_text_coverage(text);
        let width = layout.layout.width;
        let box_w = width.max(cell_w);

        if style.bg.a > 0.0 {
            // 背景按**行盒**刷（含 haw 的整行高度），与 cell 路径一致。
            // 背景总是从行首原点开始铺（RTL 也一样：origin.x 已是行左边界）。
            let bg_x = origin.x;
            // 设备坐标（`origin` 已在入口映射过）→ 用 `fill_rect_device`，别再映射一次。
            self.fill_rect_device(Rect::new(bg_x, origin.y, box_w, cell_h), style.bg);
        }
        if style.underline {
            let decoration_w = layout.layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(origin.x, origin.y + cell_h - 2.0, decoration_w, 1.0),
                    style.fg,
                );
            }
        }
        if style.strike_through {
            let decoration_w = layout.layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(
                        origin.x,
                        origin.y + strike_through_y(cell_h),
                        decoration_w,
                        1.0,
                    ),
                    style.fg,
                );
            }
        }

        let atlas_size = self.text.atlas_size() as usize;
        let opacity = self.state.current_opacity();
        let clip = glyph_clip(self.state.current_clip());
        self.ensure_text_lut(style.fg, opacity);
        for g in &layout.layout.glyphs {
            // **按 `px_final` 取位图**：shaping 用 `px_final` 算推进/偏移，
            // 位图也必须按同一字号光栅化，否则"按 30px 排版、用 15px 的图"。
            let key = crate::text::GlyphKey::new(g.face, g.glyph);
            let glyph = match request {
                Some(request) => self.text.glyph_keyed_at_styled(request, key, 0, px_final),
                None => self.text.glyph_keyed_at(key, 0, px_final),
            }
            .map(|gi| GlyphMetrics {
                width: gi.width,
                height: gi.height,
                bearing_x: gi.bearing_x,
                bearing_y: gi.bearing_y,
                atlas_x: gi.atlas_x,
                atlas_y: gi.atlas_y,
            });
            let Some(gi) = glyph else { continue };
            if gi.width == 0 || gi.height == 0 {
                continue;
            }
            let bx = (origin.x + g.x + gi.bearing_x as f32).floor() as i32;
            let by = glyph_top(
                origin.y + g.y,
                ascent,
                gi.bearing_y as f32,
                gi.height as f32,
            ) as i32;
            let atlas = self.text.atlas();
            blit_glyph_1to1(
                &mut self.buf,
                self.width,
                self.height,
                atlas,
                atlas_size,
                GlyphBlit {
                    x: bx,
                    y: by,
                    width: gi.width,
                    height: gi.height,
                    atlas_x: gi.atlas_x,
                    atlas_y: gi.atlas_y,
                },
                clip,
                &self.text_lut,
                style.bold,
                self.text_simd,
            );
        }
        // 推进量就是整行宽度（两种段落方向都一样：`origin` 已是行左边界）
        width
    }
    fn draw_text_sized(&mut self, origin: Pos, text: &str, style: &TextStyle, px: f32) -> f32 {
        let mapped = self.map_point(origin);
        let origin = Pos::new(mapped.x, mapped.y);
        let scale = self.map_scale();
        // **DPI × 变换缩放**（两个不同来源，不重复）。
        let px_final =
            crate::font::physical_text_px(Some(px), self.text.size_px(), self.dpi_scale, scale);
        let (cell_w, cell_h) = crate::font::cell_metrics_for(px_final);
        self.observe_text_coverage(text);
        // 与旧路径同式：基线 = 顶部 + ascent
        // 引擎返回的是其基准字号的像素级 ascent；按 px_final / size_px 缩放，
        // 而不是按 cell_h / self.cell.h（可能是整数取整后的格高）近似换算。
        let ascent = crate::font::ascent_at_size(self.text.ascent(), self.text.size_px(), px_final);
        let atlas_size = self.text.atlas_size() as usize;
        // 覆盖率 → 像素的查找表（见 `draw_text` 里的说明）：逐位等价，且把浮点运算
        // 从"每像素"降到"每绘制一次"。
        let opacity = self.state.current_opacity();
        // 裁剪在整个函数里不变：提到字符循环外，避免每个像素都去查一次裁剪栈。
        let clip = glyph_clip(self.state.current_clip());
        self.ensure_text_lut(style.fg, opacity);
        let visible_end = text.trim_end().len();
        let mut pen_x = origin.x;
        let start = pen_x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            // **推进宽度**：比例字体用真实字宽，否则按格宽。
            let adv = self.advance_of(ch, px_final, cell_w);
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, adv, cell_h), style.bg);
            }
            if ch != ' ' {
                // 只复制绘制需要的字段，避免每个字符复制整份 `GlyphInfo`（含 mip 链）。
                let glyph = self.text.glyph_at_size(ch, px_final).map(|g| GlyphMetrics {
                    width: g.width,
                    height: g.height,
                    bearing_x: g.bearing_x,
                    bearing_y: g.bearing_y,
                    atlas_x: g.atlas_x,
                    atlas_y: g.atlas_y,
                });
                if let Some(g) = glyph {
                    if g.width > 0 && g.height > 0 {
                        let bx = (pen_x + g.bearing_x as f32).floor() as i32;
                        // **保证字形顶部不高于 `origin.y`**。
                        // 字形顶 = origin.y + ascent + bearing_y；`bearing_y` 为负且幅度大时
                        // （SimHei 的数字）顶部会跑到 origin.y 之上 → 被裁剪成上半截断
                        // （"8080" → "ouou"）。这里只补"溢出那部分"，不多补。
                        // **不限制裁剪区**：只要碰到 '8' 就记一次（每帧首个）。
                        // `clip` 无时仍记 -1，这样能分辨"压根没压裁剪"这种情况。
                        // **字形顶部**：引擎的 `bearing_y` 是**位图底边**相对基线的位置
                        // （y 向上：'8' = 0 贴基线，'设' = -2 下伸），不是顶部偏移。
                        // 顶部 = 基线 − bearing_y − 字形高度。
                        // **行级 baseline 取整 + 字形原始偏移**（见 `glyph_top`）
                        let by =
                            glyph_top(origin.y, ascent, g.bearing_y as f32, g.height as f32) as i32;
                        let atlas = self.text.atlas();
                        blit_glyph_1to1(
                            &mut self.buf,
                            self.width,
                            self.height,
                            atlas,
                            atlas_size,
                            GlyphBlit {
                                x: bx,
                                y: by,
                                width: g.width,
                                height: g.height,
                                atlas_x: g.atlas_x,
                                atlas_y: g.atlas_y,
                            },
                            clip,
                            &self.text_lut,
                            style.bold,
                            self.text_simd,
                        );
                    }
                }
            }
            if style.underline && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + cell_h - 2.0, adv, 1.0),
                    style.fg,
                );
            }
            if style.strike_through && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + strike_through_y(cell_h), adv, 1.0),
                    style.fg,
                );
            }
            pen_x += adv;
        }
        pen_x - start
    }
}

impl RenderCtx for SoftBackend {
    /// **字体图集的帧边界**：软渲染路径的唯一挂载点（由 `UiTree::render` 调用）。
    ///
    /// 软后端没有 GPU 上传，所以"脏区"以前根本没人消费。后果不是花屏，而是：
    /// 1. `MyFontEngine::frame` 恒为 0 → `evict_one` 的热集判定
    ///    `g.last_used < cutoff`（`cutoff = frame - 512`，从 0 起算时为 0）永远为假，
    ///    只能走"全表最冷"回退分支，图集满时可能淘汰**正在用**的字形（抖动）；
    /// 2. `MyFontEngine::dirty` 只增不减（每个光栅化过的字形一条矩形，永不释放）。
    ///
    /// 每帧做两件事：推进帧号（LRU 时钟），再 `take_dirty()` 把上一帧累积的脏区
    /// **取走丢弃**。软路径直接读 CPU 图集，不需要上传，关键是让增长停止。
    fn begin_frame(&mut self) {
        self.abort_layers();
        self.text.begin_frame();
        let _ = self.text.take_dirty();
        self.state.clear_frame_stacks();
    }

    fn size(&self) -> Size {
        Size::new(self.width as f32, self.height as f32)
    }

    fn theme(&self) -> &Theme {
        self.state.theme()
    }

    /// 压入一层缩放变换（以 `origin` 为中心）。
    ///
    /// 语义与 `Map` 一致：`p' = origin + (p - origin) * scale`，嵌套时逐层复合。
    fn push_transform(&mut self, origin: Pos, scale: f32) {
        // 缩放为 0 或负数会让矩形退化成 0/反向，直接忽略更安全
        if !(scale.is_finite() && scale > 0.0) {
            return;
        }
        self.state.push_transform(origin, scale);
    }

    fn pop_transform(&mut self) {
        self.state.pop_transform();
    }

    fn is_hovered(&self, id: &str) -> bool {
        self.state.is_hovered(id)
    }

    fn set_hovered(&mut self, id: Option<&str>) {
        self.state.set_hovered(id);
    }

    fn animation(&self, key: u64) -> f32 {
        self.state.animation(key)
    }

    fn set_animations(&mut self, snapshot: &y901_ui::animation::AnimSnapshot) {
        self.state.set_animations(snapshot);
    }

    fn upload_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> y901_ui::image::TextureId {
        // **用 usize/checked 乘法**：`width * height * 4` 在 u32 上会溢出
        // （65536×65536 → 0），release 下"空切片"竟然能通过长度校验，
        // 随后 mip 构建按截断后的尺寸写越界。尺寸来自解码器/窗口管理器，
        // 不是我们能控制的输入，所以拒绝而不是回绕。
        let Some(need) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return y901_ui::image::TextureId::INVALID;
        };
        if width == 0 || height == 0 || rgba.len() < need {
            return y901_ui::image::TextureId::INVALID;
        }
        self.next_texture += 1;
        let id = y901_ui::image::TextureId(self.next_texture);
        // 只保留需要的字节：调用方可能持有一个很大的缓冲
        let bytes = rgba[..need].to_vec();
        // 上传即拥有一次引用（创建者）
        self.textures.insert(id, (width, height, bytes, 1));
        // 静态图片：就地建完整 mip 链（L1 起直到 1×1）。
        //
        // 与 GPU 后端共用 `mip::full_rgba_mip_levels` 的确定性 CPU 降采样结果，
        // 保证奇数尺寸和 8 位舍入一致。完整链的总存储不超过 L0 的约 4/3。
        let levels = crate::mip::full_rgba_mip_levels(width, height, &self.textures[&id].2);
        if !levels.is_empty() {
            self.mips.insert(id, levels);
        }
        id
    }

    fn retain_texture(&mut self, id: y901_ui::image::TextureId) {
        // 共享纹理（如图标复用）必须先加一次计数，
        // 否则第一个卸载的使用者会把别人还在用的纹理释放掉。
        if let Some(entry) = self.textures.get_mut(&id) {
            entry.3 = entry.3.saturating_add(1);
        }
    }

    fn release_texture(&mut self, id: y901_ui::image::TextureId) {
        // 引用计数归零才真正释放：同一张纹理可能被多个控件共享。
        // 为什么计数放在后端：`TextureId` 对控件是不透明的，控件不应该能知道"还有几个人在用"。
        let free = match self.textures.get_mut(&id) {
            Some(entry) => {
                entry.3 = entry.3.saturating_sub(1);
                entry.3 == 0
            }
            None => false,
        };
        if free {
            self.textures.remove(&id);
            self.mips.remove(&id);
        }
    }

    fn draw_image(
        &mut self,
        rect: Rect,
        texture: y901_ui::image::TextureId,
        style: y901_ui::image::ImageStyle,
    ) {
        // 变换在入口应用一次；采样本身用绝对像素坐标
        let rect = self.map_rect(rect);
        // 只取尺寸（不持有对 `self.textures` 的长作用域借用）。
        let Some((tw, th)) = self.textures.get(&texture).map(|t| (t.0, t.1)) else {
            return;
        };
        if tw == 0 || th == 0 {
            return;
        }

        // 适配模式在 CPU 侧就先化简成"目标子矩形 + 源子矩形"，
        // 采样循环里只做比例映射 —— 避免每条扫描线重算 fit 语义。
        let (dst, src) = style.layout(rect, tw, th);
        if crate::render_state::finite_rect(dst).is_none()
            || crate::render_state::finite_rect(src).is_none()
            || dst.w <= 0.0
            || dst.h <= 0.0
            || src.w <= 0.0
            || src.h <= 0.0
        {
            return;
        }

        // 额外裁剪：与目标求交，并按同一比例把裁剪回推到源区域。
        // 非有限 style.clip 必须整体丢弃，不能靠 `intersect` 退化成未裁剪。
        let area = match style.clip {
            Some(c) => {
                let Some(c) = crate::render_state::finite_rect(c) else {
                    return;
                };
                dst.intersect(c)
            }
            None => dst,
        };
        let area = self.clip_rect(area);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }

        // 归一化源坐标：裁剪不改变原图映射，LOD 级切换也不需要重算相位。
        let u0 = (src.x + (area.x - dst.x) / dst.w * src.w) / tw as f32;
        let v0 = (src.y + (area.y - dst.y) / dst.h * src.h) / th as f32;
        let du = (src.w / dst.w) / tw as f32;
        let dv = (src.h / dst.h) / th as f32;

        // **零拷贝**：只借用 `self.textures` 这一个字段。
        //
        // 为什么这样能编译：`self.textures` 与下面要写的 `self.buf` 是**不相交字段**，
        // Rust 允许同时存在它们的不可变/可变借用；旧实现先把整个 `self` 借了一轮，
        // 才不得不拷整张纹理（`1024²` → 4 MiB/帧，实测见 `perf_texture_alloc`）。
        // 实际绘制倍率 = 目标子矩形 / 源子矩形（每 1 源像素占多少屏幕像素）。
        // 两个方向取 **min**：取更细的那个会让缩小较多的轴采样不足而走样，
        // 而走样是**错误**；取更粗的一个只是让另一轴略模糊，是**取舍**。
        let scale_x = dst.w / src.w;
        let scale_y = dst.h / src.h;
        let draw_scale = scale_x.min(scale_y);
        let max_level = self.mips.get(&texture).map(|m| m.len()).unwrap_or(0);
        let level = crate::mip::level_for_image(draw_scale, max_level);

        let base_bytes = self
            .textures
            .get(&texture)
            .map(|t| t.2.as_slice())
            .unwrap_or(&[]);
        let (tw, th, tex_bytes) = if level > 0 {
            match self
                .mips
                .get(&texture)
                .and_then(|levels| levels.get(level - 1))
            {
                Some(selected) => (selected.width, selected.height, selected.rgba.as_slice()),
                None => (tw, th, base_bytes),
            }
        } else {
            (tw, th, base_bytes)
        };

        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        for y in y0..y1 {
            if y < 0 || y >= self.height as i32 {
                continue;
            }
            let py = y as f32 + 0.5;
            if py < area.y || py >= area.bottom() {
                continue;
            }
            let v = v0 + (py - area.y) * dv;
            for x in x0..x1 {
                if x < 0 || x >= self.width as i32 {
                    continue;
                }
                let px = x as f32 + 0.5;
                if px < area.x || px >= area.right() {
                    continue;
                }
                let u = u0 + (px - area.x) * du;
                let mut c =
                    Self::sample_bilinear_tex((tex_bytes, tw, th), u * tw as f32, v * th as f32);
                if let Some(t) = style.tint {
                    c[0] *= t.r;
                    c[1] *= t.g;
                    c[2] *= t.b;
                    c[3] *= t.a;
                }
                if c[3] <= 0.0 {
                    continue;
                }
                // **必须乘上透明栈**：旧实现把 opacity 写死成 1.0，于是
                // `push_opacity(0.2); draw_image(...)` 里图片不淡出、而同色的 `fill_rect` 淡出
                // —— 与 D3D 后端（对每个实例都乘 `current_opacity()`）行为相左。
                let o = self.state.current_opacity();
                let src_px = pack(Color::rgba(c[0], c[1], c[2], c[3]), o, 1.0);
                let di = (y as u32 * self.width + x as u32) as usize;
                if let Some(dst_px) = self.buf.get_mut(di) {
                    *dst_px = blend(*dst_px, src_px);
                }
            }
        }
    }

    /// 背景色：取主题 panel 槽位的底色（用于弹层淡入適罩）。
    fn background_color(&self) -> Color {
        self.state.background_color()
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        let rect = self.map_rect(rect);
        self.fill_rect_device(rect, color);
    }

    /// 圆角矩形描边：与 D3D shader 同公式的 SDF 覆盖率（包含 1px 过渡）。
    ///
    /// 与 `fill_rect` 的区别：那里 alpha 恒为 1（硬边），这里每个像素都带一个
    /// 覆盖率，所以弧线不再锯齿。
    fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
        if width <= 0.0 || rect.is_empty() {
            return;
        }
        let rect = self.map_rect(rect);
        // 与 D3D 一致：有 transform 时 radius 与线宽都要跟随缩放。
        let (radius, width) = if self.state.transforms_empty() {
            (radius, width)
        } else {
            let one = self.map_rect(Rect::new(0.0, 0.0, 1.0, 1.0));
            let s = one.w.clamp(0.0001, 1000.0);
            (radius * s, width * s)
        };
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let half = (rect.w * 0.5, rect.h * 0.5);
        let cx = rect.x + half.0;
        let cy = rect.y + half.1;
        // 遍历：只扫环带外扩 width/2 + 1 的包围盒（边界像素需要部分覆盖率）。
        let pad = width * 0.5 + 1.0;
        let x0 = ((rect.x - pad).max(r.x)).floor() as i32;
        let x1 = ((rect.right() + pad).min(r.right())).ceil() as i32;
        let y0 = ((rect.y - pad).max(r.y)).floor() as i32;
        let y1 = ((rect.bottom() + pad).min(r.bottom())).ceil() as i32;
        let px_color = color;
        for y in y0..y1 {
            let py = y as f32 + 0.5 - cy; // 像素中心采样，与 shader 的 local 一致
            let row = (y as u32 * self.width) as usize;
            for x in x0..x1 {
                let px = x as f32 + 0.5 - cx;
                // 便宜剪枝：远离环带的像素直接跳过
                if px.abs() > half.0 + pad || py.abs() > half.1 + pad {
                    continue;
                }
                let d = crate::sdf::rounded_rect_distance((px, py), half, radius);
                let cov = crate::sdf::stroke_coverage(d, width, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let i = row + x as usize;
                if let Some(dst) = self.buf.get_mut(i) {
                    *dst = blend(*dst, pack(px_color, cov, self.state.current_opacity()));
                }
            }
        }
    }

    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
        if !width.is_finite() || width <= 0.0 || rect.is_empty() {
            return;
        }
        let band = width.max(1.0).min(rect.w * 0.5).min(rect.h * 0.5);
        let inner_h = (rect.h - band * 2.0).max(0.0);
        self.fill_rect(Rect::new(rect.x, rect.y, rect.w, band), color);
        if inner_h > 0.0 {
            self.fill_rect(Rect::new(rect.x, rect.y + band, band, inner_h), color);
            self.fill_rect(
                Rect::new(rect.right() - band, rect.y + band, band, inner_h),
                color,
            );
        }
        self.fill_rect(Rect::new(rect.x, rect.bottom() - band, rect.w, band), color);
    }

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        // **复杂文本走 shaping 路径**（feature `shaping`）。
        //
        // 触发条件刻意收窄：只有 [`needs_shaping`] 判定为复杂脚本（阿拉伯/希伯来/
        // 印度语系/组合记号）才走这里。纯 ASCII 与 CJK 继续走下面的逐字符 cell 路径——
        // 那是等宽契约的地盘，换路径只会白白改变像素基线。
        #[cfg(feature = "shaping")]
        if crate::text::needs_shaping(text) {
            let px = style.size.filter(|p| p.is_finite() && *p > 0.0);
            return self.draw_text_shaped(origin, text, style, px);
        }
        // **per-text 字号路径**：字号 × 变换缩放 = 最终像素字号，按该字号**光栅化**（不拉伸位图）。
        // 这是新分支；**下面的旧路径逐字未动**，`size` 为 `None` 时行为与改前逐像素相同。
        if let Some(px) = style.size {
            if px.is_finite() && px > 0.0 {
                return self.draw_text_sized(origin, text, style, px);
            }
        }
        // 文本第一版**只跟随平移，不缩放**（缩放需要重新光栅化或重采样）。
        // 这是已知限制，已写在报告与文档里。
        let mapped = self.map_point(origin);
        let origin = Pos::new(mapped.x, mapped.y);
        // 变换栈的缩放乘积：决定选哪一级 mip，也决定字形末尺寸
        let scale = self.map_scale();
        let decoration = crate::font::legacy_text_geometry(self.cell.h, scale);
        self.observe_text_coverage(text);
        let mut pen_x = origin.x;
        let start = pen_x;
        let cell_w = self.cell.w;
        let ascent = self.text.ascent();
        // **覆盖率 → 像素的 256 项查找表**（每次 `draw_text` 建一次，约 256 次 pack）。
        //
        // 为什么要它：字形贴图逐像素都要 `pack(fg, cov, opacity)` —— 那是 4 次 clamp +
        // 4 次乘 + 4 次 round，而**只有 alpha 随覆盖率变**、RGB 是常量。查表后每像素
        // 只剩"读一个 u8 → 查表"，浮点运算从内层循环里彻底消失。
        // 表项就是用**同一个 `pack`** 对 256 个覆盖率算出来的，所以逐位等价。
        let opacity = self.state.current_opacity();
        self.ensure_text_lut(style.fg, opacity);
        let visible_end = text.trim_end().len();
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            // 格数只有一个来源（`width_of_char`）。**span = 0 时仍绘制字形、pen 不推进** ——
            // 组合字符（如 U+0301）必须画在前一个字上面才能显示重音。
            let span = self.text.cell_span(ch) as f32;
            // **推进宽度**：比例字体用真实字宽（否则按格宽）。
            // 旧路径的字形按**基准字号 × 变换缩放**绘制，advance 必须同比例。
            let base_px = self.text.size_px();
            let adv = self.advance_of(ch, base_px, cell_w) * scale;
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, adv, decoration.cell_h), style.bg);
            }
            if ch != ' ' {
                // 按当前缩放选一级字形（level 0 = L0，与不缩放时逐像素相同）
                if let Some(sg) = self.text.glyph_at_scale(ch, scale) {
                    if sg.w > 0 && sg.h > 0 {
                        let atlas_size = self.text.atlas_size() as usize;
                        // **目标尺寸统一用 L0 × scale，bearing 统一换回 L0 量纲**。
                        //
                        // 曾经 `level > 0` 直接按 slot 尺寸（1:2 / 1:4）绘制，而 `advance`
                        // 与 `ascent` 用的是连续的 `scale` —— `s ∈ (0.25, 0.5)` 时字形按 1/4
                        // 画、字距按 0.4× 推进，字宽与推进脱钩，基线也对不齐。
                        //
                        // `slot.bearing_*` 是**该级自己**的像素量纲（每级独立重新光栅化），
                        // 所以先乘 `h / slot.height`（≈ 2^level）换回 L0，再乘 `scale` 到屏幕。
                        let (sw, sh) = (sg.slot.width.max(1), sg.slot.height.max(1));
                        let k = sg.h as f32 / sh as f32;
                        let target_w = (sg.w as f32 * scale).round().max(1.0) as i32;
                        let target_h = (sg.h as f32 * scale).round().max(1.0) as i32;
                        // **当目标尺寸与该级位图几乎相等时按 1:1 贴**：这时再"缩放到目标"
                        // 只会白白多一次半像素重采样，把 MAD 从 0.03 抬到 0.08
                        //（`supersample` 的形状 MAD 用例就是被这一步弄红的）。
                        // 只有真正的"级与目标尺寸不符"（例如 s=0.3 却拿到 L1）才缩放。
                        let one_to_one = sg.level > 0
                            && (sw as i32 - target_w).abs() <= 1
                            && (sh as i32 - target_h).abs() <= 1;
                        let (dw, dh, bear_x, bear_y) = if one_to_one {
                            (sw as i32, sh as i32, sg.slot.bearing_x, sg.slot.bearing_y)
                        } else {
                            (
                                target_w,
                                target_h,
                                sg.slot.bearing_x * k * scale,
                                sg.slot.bearing_y * k * scale,
                            )
                        };
                        // 基线：布局始终用原字号的 bearing，屏幕位置再乘缩放因子
                        let bx = (pen_x + bear_x).floor() as i32;
                        // **字形顶部**（见 `glyph_top`）：布局始终用 L0 字号的 ascent，
                        // 基线 = origin.y + ascent × scale；字形高度按 scale 缩放。
                        // `bearing_y` 是底边偏移，不能当顶部用。
                        let by = glyph_top(origin.y, ascent * scale, bear_y, dh as f32) as i32;
                        // **1:1 直贴快路**：无变换缩放、取到 L0 位图、目标尺寸等于位图尺寸时，
                        // 源像素与目标像素一一对应。内层循环因此可以：
                        // * 跳过 `center_sample_index`（每像素两次浮点除 + floor）；
                        // * 把裁剪/视口检查**提到循环外**（先把 x/y 区间夹好）；
                        // * 目标行用切片，不再逐像素 `get_mut`。
                        // 不满足条件时（有缩放 / 取了 mip / 裁剪是分数）仍走下面的通用路径。
                        if sg.level == 0
                            && (scale - 1.0).abs() < 1e-6
                            && sw as i32 == dw
                            && sh as i32 == dh
                        {
                            let mut x_from = bx.max(0);
                            let mut x_to = (bx + dw).min(self.width as i32);
                            let mut y_from = by.max(0);
                            let mut y_to = (by + dh).min(self.height as i32);
                            // 裁剪：`contains` 语义是"像素中心落在 [左,右)"，换算成整数区间
                            if let Some(clip) = self.state.current_clip() {
                                x_from = x_from.max((clip.x - 0.5).ceil() as i32);
                                x_to = x_to.min((clip.right() - 0.5).ceil() as i32);
                                y_from = y_from.max((clip.y - 0.5).ceil() as i32);
                                y_to = y_to.min((clip.bottom() - 0.5).ceil() as i32);
                            }
                            if x_from < x_to && y_from < y_to {
                                let ax0 = sg.slot.atlas_x as usize + (x_from - bx) as usize;
                                let ay0 = sg.slot.atlas_y as usize + (y_from - by) as usize;
                                let run = (x_to - x_from) as usize;
                                let atlas = self.text.atlas();
                                for row in 0..(y_to - y_from) as usize {
                                    let src_row = (ay0 + row) * atlas_size + ax0;
                                    let dst_row = (y_from as usize + row) * self.width as usize
                                        + x_from as usize;
                                    let Some(dst) = self.buf.get_mut(dst_row..dst_row + run) else {
                                        continue;
                                    };
                                    for (i, d) in dst.iter_mut().enumerate() {
                                        let mut cov_u8 =
                                            atlas.get((src_row + i) * 4).copied().unwrap_or(0);
                                        // 合成粗体：取右侧邻居。**必须守住字形右边界** ——
                                        // 越界会读到"槽位 padding / 图集下一行首像素"，
                                        // 那是依赖"padding 恰好为 0"的隐式假设（图集一旦复用
                                        // 区域就不再成立），表现为最右一列亮边。
                                        if style.bold && i + 1 < run {
                                            cov_u8 = cov_u8.max(
                                                atlas
                                                    .get((src_row + i + 1) * 4)
                                                    .copied()
                                                    .unwrap_or(0),
                                            );
                                        }
                                        if cov_u8 != 0 {
                                            *d = blend(*d, self.text_lut[cov_u8 as usize]);
                                        }
                                    }
                                }
                            }
                            // 下划线在**推进之前**画（与通用路径同序）：画在"当前字符"的
                            // x 上，先推进就会整体右移一格。
                            if style.underline && visible {
                                self.fill_rect_device(
                                    Rect::new(
                                        pen_x,
                                        origin.y + decoration.underline_offset,
                                        adv,
                                        decoration.thickness,
                                    ),
                                    style.fg,
                                );
                            }
                            if style.strike_through && visible {
                                self.fill_rect_device(
                                    Rect::new(
                                        pen_x,
                                        origin.y + decoration.strike_offset,
                                        adv,
                                        decoration.thickness,
                                    ),
                                    style.fg,
                                );
                            }
                            pen_x += adv;
                            continue;
                        }
                        let g = crate::GlyphInfo {
                            width: dw as u32,
                            height: dh as u32,
                            bearing_x: 0,
                            bearing_y: 0,
                            advance: sg.advance,
                            atlas_x: sg.slot.atlas_x,
                            atlas_y: sg.slot.atlas_y,
                            last_used: 0,
                            ink: 0.0,
                            mips: [None, None, None],
                        };
                        for gy in 0..g.height as i32 {
                            let dy = by + gy;
                            if dy < 0 || dy >= self.height as i32 {
                                continue;
                            }
                            for gx in 0..g.width as i32 {
                                let dx = bx + gx;
                                if dx < 0 || dx >= self.width as i32 {
                                    continue;
                                }
                                if let Some(clip) = self.state.current_clip() {
                                    if !clip.contains(Pos::new(dx as f32 + 0.5, dy as f32 + 0.5)) {
                                        continue;
                                    }
                                }
                                // 从 slot 取像素：目标像素映射到级内坐标
                                // 像素中心到源像素中心的映射可覆盖末端行/列，
                                // 避免 L0 缩小时漏掉承载真实墨迹的最后一行。
                                let sx = center_sample_index(gx as u32, sw, g.width);
                                let sy = center_sample_index(gy as u32, sh, g.height);
                                let ax = sg.slot.atlas_x as usize + sx as usize;
                                let ay = sg.slot.atlas_y as usize + sy as usize;
                                let si = (ay * atlas_size + ax) * 4;
                                // 覆盖率保持 **u8**（不再转 f32）：查表下标就是它，
                                // 省掉每像素一次除法与后续的浮点乘/round。
                                let mut cov_u8 = self.text.atlas().get(si).copied().unwrap_or(0);
                                if style.bold {
                                    // 合成粗体（synthetic bold）：把当前像素与"左侧一列"的覆盖度取最大值，
                                    // 等价于把字形向右拓宽 1px。
                                    //
                                    // 为什么用 max 而不是"画两遍 blend"：两次混合会把半透明边缘叠加成更黑，
                                    // 字形边缘会发模糊；max 只拓宽、不加深，边缘仍保持单次抗锯。
                                    // 取**右侧邻居**的覆盖度取最大值 → 字形向右拓宽 1px。
                                    // （取左邻居是错的：它只会把已有的墨再加深，字形几乎不变宽）。
                                    let right = if (gx as u32) + 1 < g.width && sx + 1 < sw {
                                        self.text.atlas().get(si + 4).copied().unwrap_or(0)
                                    } else {
                                        0
                                    };
                                    cov_u8 = cov_u8.max(right);
                                }
                                if cov_u8 == 0 {
                                    continue;
                                }
                                let px = self.text_lut[cov_u8 as usize];
                                let di = dy as u32 * self.width + dx as u32;
                                if let Some(dst) = self.buf.get_mut(di as usize) {
                                    *dst = blend(*dst, px);
                                }
                            }
                        }
                    }
                }
            }
            if style.underline && visible {
                self.fill_rect_device(
                    Rect::new(
                        pen_x,
                        origin.y + decoration.underline_offset,
                        adv,
                        decoration.thickness,
                    ),
                    style.fg,
                );
            }
            if style.strike_through && visible {
                self.fill_rect_device(
                    Rect::new(
                        pen_x,
                        origin.y + decoration.strike_offset,
                        adv,
                        decoration.thickness,
                    ),
                    style.fg,
                );
            }
            let _ = span;
            pen_x += adv;
        }
        pen_x - start
    }

    fn draw_text_directional(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> f32 {
        if direction == TextDirection::Auto {
            return self.draw_text(origin, text, style);
        }
        #[cfg(feature = "shaping")]
        {
            let px = style.size.filter(|p| p.is_finite() && *p > 0.0);
            self.draw_text_shaped_directional(origin, text, style, px, direction)
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = direction;
            self.draw_text(origin, text, style)
        }
    }

    fn draw_text_runs(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> f32 {
        if runs.is_empty() {
            return 0.0;
        }
        #[cfg(feature = "shaping")]
        if let Some(width) = self.draw_text_runs_shaped(origin, text, style, runs) {
            return width;
        }
        let mut pen_x = origin.x;
        for run in runs {
            let Some(slice) = text.get(run.range.clone()) else {
                continue;
            };
            if slice.is_empty() {
                continue;
            }
            pen_x +=
                self.draw_text_directional(Pos::new(pen_x, origin.y), slice, style, run.direction);
        }
        pen_x - origin.x
    }

    fn draw_text_line(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
        direction: TextDirection,
    ) -> f32 {
        if runs.is_empty() {
            return self.draw_text_directional(origin, text, style, direction);
        }
        self.draw_text_runs(origin, text, style, runs)
    }

    fn draw_text_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
    ) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(width) = self.draw_shaped_text_styled(
            origin,
            text,
            style,
            typography,
            TextDirection::Auto,
            None,
            None,
        ) {
            return width;
        }
        let legacy = styled_legacy_render_style(style, typography);
        self.draw_text(origin, text, &legacy)
    }

    fn draw_text_directional_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        direction: TextDirection,
    ) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(width) =
            self.draw_shaped_text_styled(origin, text, style, typography, direction, None, None)
        {
            return width;
        }
        let legacy = styled_legacy_render_style(style, typography);
        self.draw_text_directional(origin, text, &legacy, direction)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_line_styled(
        &mut self,
        origin: Pos,
        baseline_offset: f32,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        runs: &[TextRun],
        direction: TextDirection,
    ) -> f32 {
        #[cfg(not(feature = "shaping"))]
        let _ = baseline_offset;
        #[cfg(feature = "shaping")]
        if let Some(width) = self.draw_shaped_text_styled(
            origin,
            text,
            style,
            typography,
            direction,
            (!runs.is_empty()).then_some(runs),
            Some(baseline_offset),
        ) {
            return width;
        }
        let legacy = styled_legacy_render_style(style, typography);
        self.draw_text_line(origin, text, &legacy, runs, direction)
    }

    /// 压入一层不透明度（委托给 RenderState，嵌套乘积）。
    fn push_opacity(&mut self, opacity: f32) {
        self.state.push_opacity(opacity);
    }

    /// 弹出栈顶不透明度。
    fn pop_opacity(&mut self) {
        self.state.pop_opacity();
    }

    /// 压入一个离屏 layer（图层隔离 + 组透明度，参考实现）。
    fn push_layer(&mut self, bounds: Rect, opacity: f32) -> bool {
        self.push_layer_spec_impl(LayerSpec::new(bounds, opacity))
    }

    fn push_layer_with_blend(&mut self, bounds: Rect, opacity: f32, mode: BlendMode) -> bool {
        self.push_layer_spec_impl(LayerSpec::new(bounds, opacity).with_blend(mode))
    }

    fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
        self.push_layer_spec_impl(spec)
    }

    /// 弹出栈顶 layer 并按组透明度合成到父缓冲。
    fn pop_layer(&mut self) {
        self.pop_layer_impl();
    }

    fn push_clip(&mut self, rect: Rect) {
        let rect = crate::render_state::finite_rect(rect).unwrap_or(Rect::ZERO);
        let clipped = match self.state.current_clip() {
            Some(outer) => rect.intersect(outer),
            None => rect,
        };
        self.state.push_clip(clipped);
    }

    fn pop_clip(&mut self) {
        self.state.pop_clip();
    }

    fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        let rect = self.map_rect(rect);
        // **半径必须同样跟随变换缩放**：`map_rect` 已经把矩形乘过缩放，
        // 若半径不乘，缩放动画（弹层 0.8）里填充的圆角与描边的圆角就不一致 ——
        // `stroke_round_rect` / `fill_gradient_round_rect` 都乘了，这里漏了。
        let radius = radius * self.map_scale();
        self.fill_round_rect_device(rect, color, radius);
    }

    fn fill_gradient_rect_dir(&mut self, rect: Rect, from: Color, to: Color, dir: (f32, f32)) {
        let rect = self.map_rect(rect);
        self.fill_gradient_rect_dir_device(rect, from, to, dir);
    }

    fn fill_radial_gradient(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        center: (f32, f32),
        radius: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_gradient_color(from)
            || !finite_gradient_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
        {
            return;
        }
        let rect = self.map_rect(rect);
        let center = self.map_point(Pos::new(center.0, center.1));
        let radius = radius * self.map_scale();
        self.fill_radial_gradient_device(rect, from, to, (center.x, center.y), radius);
    }

    fn fill_conical_gradient(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        center: (f32, f32),
        start_angle: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_gradient_color(from)
            || !finite_gradient_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !start_angle.is_finite()
        {
            return;
        }
        let rect = self.map_rect(rect);
        let center = self.map_point(Pos::new(center.0, center.1));
        self.fill_conical_gradient_device(rect, from, to, (center.x, center.y), start_angle);
    }

    fn fill_gradient_round_rect(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
        radius: f32,
    ) {
        // 先画圆角不透明遮罩再叠渐变：保证角上的抗锯与纯圆角一致
        //
        // **必须过变换栈**：同级的 `fill_round_rect` / `fill_gradient_rect_dir` /
        // `stroke_round_rect` 都先 `map_rect`，只有这里漏了 —— 弹层打开动画
        // （整棵子树在 0.8→1.0 缩放下绘制）里渐变圆角面板会保持原尺寸，
        // 与它自己的子节点错位。
        let rect = self.map_rect(rect);
        let radius = radius * self.map_scale();
        let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if r <= 0.5 {
            self.fill_gradient_rect_dir_device(rect, from, to, dir);
            return;
        }
        let area = self.clip_rect(rect);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let (hw, hh) = (rect.w * 0.5, rect.h * 0.5);
        let projection = gradient_projection(rect, dir);
        let soft = 1.0;
        for y in area.y.floor() as i32..area.bottom().ceil() as i32 {
            let row = (y as u32 * self.width) as usize;
            let py = y as f32 + 0.5;
            for x in area.x.floor() as i32..area.right().ceil() as i32 {
                let px_pos = x as f32 + 0.5;
                let d = round_sdf(px_pos, py, cx, cy, hw, hh, r);
                let cov = (0.5 - d / soft).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let t = match projection {
                    Some((gx, gy, bias)) => {
                        (gx * (px_pos - rect.x) + gy * (py - rect.y) + bias).clamp(0.0, 1.0)
                    }
                    None => 0.0,
                };
                let c = Color::rgba(
                    from.r + (to.r - from.r) * t,
                    from.g + (to.g - from.g) * t,
                    from.b + (to.b - from.b) * t,
                    from.a + (to.a - from.a) * t,
                );
                let px = pack(c, cov, self.state.current_opacity());
                let i = row + x as usize;
                if let Some(dst) = self.buf.get_mut(i) {
                    *dst = blend(*dst, px);
                }
            }
        }
    }

    fn fill_shadow_with_spread(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        blur: f32,
        spread: f32,
    ) {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !color.r.is_finite()
            || !color.g.is_finite()
            || !color.b.is_finite()
            || !color.a.is_finite()
            || color.a <= 0.0
            || !radius.is_finite()
            || !offset.0.is_finite()
            || !offset.1.is_finite()
            || !blur.is_finite()
            || blur < 0.0
            || !spread.is_finite()
        {
            return;
        }

        let rect = self.map_rect(rect);
        let scale = self.map_scale();
        let shape = Rect::new(
            rect.x + offset.0 * scale,
            rect.y + offset.1 * scale,
            rect.w,
            rect.h,
        );
        let radius = radius.max(0.0) * scale;
        let blur = blur * scale;
        let spread = spread * scale;
        let expansion = blur + 1.0;
        if !shape.x.is_finite()
            || !shape.y.is_finite()
            || !shape.w.is_finite()
            || !shape.h.is_finite()
            || !radius.is_finite()
            || !blur.is_finite()
            || !spread.is_finite()
        {
            return;
        }
        let Some((half, radius)) =
            crate::sdf::outer_shadow_geometry((shape.w * 0.5, shape.h * 0.5), radius, spread)
        else {
            return;
        };
        let center = (shape.x + shape.w * 0.5, shape.y + shape.h * 0.5);
        let visible = Rect::new(
            center.0 - half.0 - expansion,
            center.1 - half.1 - expansion,
            2.0 * (half.0 + expansion),
            2.0 * (half.1 + expansion),
        );
        if !visible.x.is_finite()
            || !visible.y.is_finite()
            || !visible.w.is_finite()
            || !visible.h.is_finite()
        {
            return;
        }
        let area = self.clip_rect(visible);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let opacity = self.state.current_opacity();
        if opacity <= 0.0 {
            return;
        }

        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let d =
                    crate::sdf::rounded_rect_distance((px - center.0, py - center.1), half, radius);
                let cov = crate::sdf::shadow_coverage(d, blur);
                if cov <= 0.0 {
                    continue;
                }
                let pixel = pack(color, cov, opacity);
                let index = row + x as usize;
                if let Some(dst) = self.buf.get_mut(index) {
                    *dst = blend(*dst, pixel);
                }
            }
        }
    }

    fn fill_gaussian_shadow_with_spread(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        sigma: f32,
        spread: f32,
    ) {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !color.r.is_finite()
            || !color.g.is_finite()
            || !color.b.is_finite()
            || !color.a.is_finite()
            || color.a <= 0.0
            || !radius.is_finite()
            || !offset.0.is_finite()
            || !offset.1.is_finite()
            || !sigma.is_finite()
            || sigma < 0.0
            || !spread.is_finite()
        {
            return;
        }

        let rect = self.map_rect(rect);
        let scale = self.map_scale();
        let sigma = sigma * scale;
        let spread = spread * scale;
        if !scale.is_finite()
            || !sigma.is_finite()
            || sigma < 0.0
            || !spread.is_finite()
            || !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
        {
            return;
        }
        let shape = Rect::new(
            rect.x + offset.0 * scale - spread,
            rect.y + offset.1 * scale - spread,
            rect.w + 2.0 * spread,
            rect.h + 2.0 * spread,
        );
        if !shape.x.is_finite()
            || !shape.y.is_finite()
            || !shape.w.is_finite()
            || !shape.h.is_finite()
            || shape.is_empty()
        {
            return;
        }
        let base_radius = (radius.max(0.0) * scale).clamp(0.0, rect.w.min(rect.h) * 0.5);
        let shape_radius = (base_radius + spread).clamp(0.0, shape.w.min(shape.h) * 0.5);
        if sigma <= 0.0 {
            self.fill_round_rect_device(shape, color, shape_radius);
            return;
        }
        let Some(kernel) = crate::gaussian::gaussian_kernel(sigma) else {
            return;
        };
        let blur_radius = kernel.step * crate::gaussian::GAUSSIAN_SAMPLES_PER_SIDE as f32;
        let pad = blur_radius.ceil() + 1.0;
        let layer_bounds = Rect::new(
            shape.x - pad,
            shape.y - pad,
            shape.w + 2.0 * pad,
            shape.h + 2.0 * pad,
        );
        let spec = LayerSpec::new(layer_bounds, 1.0).with_gaussian_blur(sigma);
        if !self.push_layer_spec_impl(spec) {
            self.pop_layer_impl();
            return;
        }
        self.fill_round_rect_device(shape, color, shape_radius);
        self.pop_layer_impl();
    }

    fn fill_inner_shadow_with_spread(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        blur: f32,
        spread: f32,
    ) {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !color.r.is_finite()
            || !color.g.is_finite()
            || !color.b.is_finite()
            || !color.a.is_finite()
            || color.a <= 0.0
            || !radius.is_finite()
            || !offset.0.is_finite()
            || !offset.1.is_finite()
            || !blur.is_finite()
            || blur < 0.0
            || !spread.is_finite()
        {
            return;
        }

        let rect = self.map_rect(rect);
        let scale = self.map_scale();
        let radius = radius.max(0.0) * scale;
        let (offset_x, offset_y) = (offset.0 * scale, offset.1 * scale);
        let blur = blur * scale;
        let spread = spread * scale;
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || !radius.is_finite()
            || !blur.is_finite()
            || !spread.is_finite()
            || !offset_x.is_finite()
            || !offset_y.is_finite()
        {
            return;
        }
        let area = self.clip_rect(rect);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let opacity = self.state.current_opacity();
        if opacity <= 0.0 {
            return;
        }

        let half = (rect.w * 0.5, rect.h * 0.5);
        let center = (rect.x + half.0, rect.y + half.1);
        let shifted_center = (center.0 + offset_x, center.1 + offset_y);
        let inside_radius = radius.clamp(0.0, half.0.min(half.1));
        let hole = crate::sdf::inner_shadow_geometry(half, radius, spread);
        let x0 = area.x.floor() as i32;
        let x1 = area.right().ceil() as i32;
        let y0 = area.y.floor() as i32;
        let y1 = area.bottom().ceil() as i32;
        for y in y0..y1 {
            let row = (y as u32 * self.width) as usize;
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let inside_d = crate::sdf::rounded_rect_distance(
                    (px - center.0, py - center.1),
                    half,
                    inside_radius,
                );
                let cov = match hole {
                    Some((hole_half, hole_radius)) => {
                        let shifted_d = crate::sdf::rounded_rect_distance(
                            (px - shifted_center.0, py - shifted_center.1),
                            hole_half,
                            hole_radius,
                        );
                        crate::sdf::inner_shadow_coverage(inside_d, shifted_d, blur)
                    }
                    None => (0.5 - inside_d).clamp(0.0, 1.0),
                };
                if cov <= 0.0 {
                    continue;
                }
                let pixel = pack(color, cov, opacity);
                let index = row + x as usize;
                if let Some(dst) = self.buf.get_mut(index) {
                    *dst = blend(*dst, pixel);
                }
            }
        }
    }
}

/// 未使用的导入占位（`Edges` 在未来的文本布局里会用到）。
// 测试 API：`_unused`：类型见证，保证 `Edges` 仍被引用
// 归类：编译见证 —— `_unused` 证明 Edges 被使用
#[allow(dead_code)]
fn _unused(_e: Edges) {}

/// 把方向向量投影到矩形范围并归一化到 `0..=1`，与 GPU 的
/// `GpuInstance::gradient_rect` 使用同一套数学定义。
fn gradient_projection(rect: Rect, dir: (f32, f32)) -> Option<(f32, f32, f32)> {
    if !rect.w.is_finite()
        || !rect.h.is_finite()
        || rect.w <= 0.0
        || rect.h <= 0.0
        || !dir.0.is_finite()
        || !dir.1.is_finite()
    {
        return None;
    }
    let len2 = dir.0 * dir.0 + dir.1 * dir.1;
    if len2 <= f32::EPSILON {
        return None;
    }
    let tx = rect.w * dir.0 / len2;
    let ty = rect.h * dir.1 / len2;
    let t_min = 0.0f32.min(tx).min(ty).min(tx + ty);
    let t_max = 0.0f32.max(tx).max(ty).max(tx + ty);
    let span = t_max - t_min;
    if span <= f32::EPSILON {
        return None;
    }
    Some((dir.0 / (len2 * span), dir.1 / (len2 * span), -t_min / span))
}

fn finite_gradient_rect(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.right().is_finite()
        && rect.bottom().is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
}

fn finite_gradient_color(color: Color) -> bool {
    color.r.is_finite() && color.g.is_finite() && color.b.is_finite() && color.a.is_finite()
}

#[cfg(all(test, feature = "shaping"))]
mod shaped_text_tests {
    //! shaped 路径的端到端验证（软光栅器层）。
    //!
    //! 用固定的 DejaVu Sans fixture 验证 shaped 分支、字形定位与像素落点。

    use super::*;

    fn backend(w: u32, h: u32) -> SoftBackend {
        let engine = crate::MyFontEngine::new(
            crate::test_fonts::latin(),
            16.0,
            y901_ui::Size::new(8.0, 16.0),
        )
        .expect("engine");
        SoftBackend::new(w, h, Box::new(engine), y901_ui::Size::new(8.0, 16.0), None).expect("soft")
    }

    fn fixture_engine() -> crate::MyFontEngine {
        let mut engine = crate::MyFontEngine::new(
            crate::test_fonts::latin(),
            16.0,
            y901_ui::Size::new(8.0, 16.0),
        )
        .expect("engine");
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));
        engine
    }

    fn fixture_backend(w: u32, h: u32) -> SoftBackend {
        SoftBackend::new(
            w,
            h,
            Box::new(fixture_engine()),
            y901_ui::Size::new(8.0, 16.0),
            None,
        )
        .expect("soft")
    }

    fn locale_backend(w: u32, h: u32) -> SoftBackend {
        use crate::backend_font::{
            FaceSlot, FontCatalog, FontContext, FontSelectionRequest, VariationKey,
        };
        use y901_ui::{FontFamily, FontStyle, FontWeight};

        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let context = FontContext::new().expect("locale font context");
        let slot = std::sync::Arc::new(
            FaceSlot::from_bytes(
                context.identity(),
                crate::test_fonts::locale(),
                0,
                VariationKey::empty(),
            )
            .expect("locale face slot"),
        );
        let mut builder = FontCatalog::builder(context.identity());
        builder
            .add_face(
                FontFamily::new("Y901 Locale Test"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                slot,
            )
            .expect("locale catalog entry");
        context
            .replace_catalog(builder.build())
            .expect("publish locale catalog");
        let request = FontSelectionRequest::new(
            FontFamily::new("Y901 Locale Test"),
            FontWeight::NORMAL,
            FontStyle::Normal,
        );
        let engine =
            crate::MyFontEngine::from_font_context_with_request(&context, &request, 16.0, cell)
                .expect("locale engine");
        SoftBackend::new_with_font_context(w, h, Box::new(engine), cell, None, context)
            .expect("locale soft backend")
    }

    fn public_report(entry: &CachedShapedLayout) -> &y901_ui::TextLayoutReport {
        entry
            .report
            .as_deref()
            .expect("shaped cache entry must retain its public mapping report")
    }

    fn failing_shaping_backend(w: u32, h: u32) -> SoftBackend {
        let engine = crate::MyFontEngine::new(
            crate::test_fonts::latin(),
            16.0,
            y901_ui::Size::new(8.0, 16.0),
        )
        .expect("engine");
        SoftBackend::new(
            w,
            h,
            Box::new(crate::test_fonts::FailingShapingEngine::new(engine)),
            y901_ui::Size::new(8.0, 16.0),
            None,
        )
        .expect("soft")
    }

    fn ink_count(b: &SoftBackend) -> usize {
        b.pixels().chunks_exact(4).filter(|p| p[0] > 8).count()
    }

    #[test]
    fn complex_script_through_draw_text_lands_ink_without_panicking() {
        let mut b = backend(240, 40);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let w = b.draw_text(y901_ui::Pos::new(2.0, 4.0), "مرحبا", &style);
        assert!(w > 0.0, "RTL 的行推进宽度必须为正，实得 {w}");
        assert!(ink_count(&b) > 0, "shaped 路径应当真的画上像素");
    }

    #[test]
    fn combining_mark_text_renders_via_shaping() {
        let mut b = backend(160, 40);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let _ = b.draw_text(y901_ui::Pos::new(2.0, 4.0), "e\u{0301}", &style);
        assert!(ink_count(&b) > 0, "带组合记号也要能画出来");
    }

    #[test]
    fn split_grapheme_bidi_runs_share_one_layout_cache_entry_and_render() {
        let b = fixture_backend(240, 48);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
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
        let shaping_runs = [
            crate::text::ShapingRun {
                range: 2..4,
                rtl: true,
            },
            crate::text::ShapingRun {
                range: 0..2,
                rtl: false,
            },
        ];

        let first = b
            .cached_shaped_layout_with_runs(text, 16.0, &shaping_runs)
            .expect("split grapheme layout");
        let second = b
            .cached_shaped_layout_with_runs(text, 16.0, &shaping_runs)
            .expect("split grapheme cache hit");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "相同文本、字号与 runs 必须复用同一缓存项"
        );

        let (layout, stops) = b
            .shaped_line_full_with_runs(text, &style, &runs)
            .expect("TextMetrics 整行 runs shaping");
        assert_eq!(layout.width, first.layout.width);
        assert_eq!(
            layout
                .carets
                .iter()
                .map(|caret| caret.offset)
                .collect::<Vec<_>>(),
            vec![0, 4],
            "不能在 split grapheme 内部发明 caret"
        );
        let mut stops = stops;
        stops.sort_by_key(|stop| stop.caret.offset);
        assert_eq!(
            stops
                .iter()
                .map(|stop| (stop.caret.offset, stop.run_index))
                .collect::<Vec<_>>(),
            vec![(0, 1), (4, 0)]
        );

        let mut draw_backend = fixture_backend(240, 48);
        let drawn = draw_backend.draw_text_runs(y901_ui::Pos::new(2.0, 4.0), text, &style, &runs);
        assert!((drawn - layout.width).abs() < 0.01);
        assert!(ink_count(&draw_backend) > 0, "整行 runs 绘制必须落墨");
    }

    #[test]
    fn runs_aware_shaped_cache_key_covers_boundaries_order_and_direction_mode() {
        let b = fixture_backend(240, 48);
        let text = "ab";
        let single = [crate::text::ShapingRun {
            range: 0..2,
            rtl: false,
        }];
        let split = [
            crate::text::ShapingRun {
                range: 0..1,
                rtl: false,
            },
            crate::text::ShapingRun {
                range: 1..2,
                rtl: false,
            },
        ];
        let reversed = [
            crate::text::ShapingRun {
                range: 1..2,
                rtl: false,
            },
            crate::text::ShapingRun {
                range: 0..1,
                rtl: false,
            },
        ];

        let single_a = b
            .cached_shaped_layout_with_runs(text, 16.0, &single)
            .expect("single run");
        let single_b = b
            .cached_shaped_layout_with_runs(text, 16.0, &single)
            .expect("single run cache hit");
        assert!(std::sync::Arc::ptr_eq(&single_a, &single_b));

        let split_a = b
            .cached_shaped_layout_with_runs(text, 16.0, &split)
            .expect("split runs");
        let split_b = b
            .cached_shaped_layout_with_runs(text, 16.0, &split)
            .expect("split run cache hit");
        let reversed_a = b
            .cached_shaped_layout_with_runs(text, 16.0, &reversed)
            .expect("reversed runs");
        let auto = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Auto)
            .expect("direction-derived layout");

        assert!(!std::sync::Arc::ptr_eq(&single_a, &split_a));
        assert!(!std::sync::Arc::ptr_eq(&split_a, &reversed_a));
        assert!(!std::sync::Arc::ptr_eq(&split_a, &auto));
        assert!(std::sync::Arc::ptr_eq(&split_a, &split_b));
    }

    #[test]
    fn draw_text_runs_mapping_failure_falls_back_per_run() {
        let text = "abc";
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let runs = [TextRun {
            range: 0..1,
            direction: TextDirection::Ltr,
        }];

        let mut partial = fixture_backend(240, 48);
        let partial_width =
            partial.draw_text_runs(y901_ui::Pos::new(2.0, 4.0), text, &style, &runs);

        let mut expected = fixture_backend(240, 48);
        let expected_width = expected.draw_text_directional(
            y901_ui::Pos::new(2.0, 4.0),
            "a",
            &style,
            TextDirection::Ltr,
        );

        let mut whole = fixture_backend(240, 48);
        let whole_width = whole.draw_text(y901_ui::Pos::new(2.0, 4.0), text, &style);

        assert!((partial_width - expected_width).abs() < 0.01);
        assert!(
            partial_width < whole_width - 0.01,
            "回退必须按 run 绘制，不能重新把完整文本交给 Auto Bidi"
        );
    }

    #[test]
    fn strict_shaping_failure_does_not_fall_back_to_cell_draw() {
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let text = "e\u{301}x";
        let origin = y901_ui::Pos::new(2.0, 4.0);

        let mut auto = failing_shaping_backend(240, 48);
        assert!(y901_ui::TextMetrics::shaping_fail_closed(&auto));
        assert_eq!(auto.draw_text(origin, text, &style), 0.0);
        assert_eq!(ink_count(&auto), 0, "Auto shaping 失败不得退回 cell 绘制");

        let mut directional = failing_shaping_backend(240, 48);
        assert_eq!(
            directional.draw_text_directional(origin, "abc", &style, TextDirection::Ltr),
            0.0
        );
        assert_eq!(
            ink_count(&directional),
            0,
            "显式方向 shaping 失败不得退回 cell 绘制"
        );

        let mut runs = failing_shaping_backend(240, 48);
        let full_runs = [TextRun {
            range: 0..text.len(),
            direction: TextDirection::Ltr,
        }];
        assert_eq!(runs.draw_text_runs(origin, text, &style, &full_runs), 0.0);
        assert_eq!(
            ink_count(&runs),
            0,
            "完整覆盖的 runs shaping 失败不得逐 run 退回 cell"
        );

        let mut invalid = failing_shaping_backend(240, 48);
        let invalid_runs = [TextRun {
            range: 0..text.len() + 1,
            direction: TextDirection::Ltr,
        }];
        assert_eq!(
            invalid.draw_text_runs(origin, text, &style, &invalid_runs),
            0.0
        );
        assert_eq!(
            ink_count(&invalid),
            0,
            "非法 run 范围在严格后端必须 fail closed"
        );
    }

    #[test]
    fn strict_shaping_failure_zeros_metrics_and_carets_without_cell_fallback() {
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let backend = failing_shaping_backend(240, 48);
        let text = "e\u{301}x";

        let measured = TextMetrics::measure_text(&backend, text, &style);
        assert_eq!(measured.w, 0.0, "复杂文本 shaped 失败不得回退 cell 宽度");
        assert_eq!(measured.h, 16.0);
        assert_eq!(
            TextMetrics::caret_x(&backend, text, text.len(), &style),
            0.0,
            "复杂文本 shaped 失败不得回退逐字符 caret_x"
        );
        assert_eq!(
            TextMetrics::caret_offset(&backend, text, 12.0, &style),
            0,
            "复杂文本 shaped 失败不得回退逐字符 caret_offset"
        );

        let ascii = "abc";
        assert_eq!(
            TextMetrics::measure_text(&backend, ascii, &style).w,
            24.0,
            "不触发 shaped 的纯 ASCII 仍保留 legacy cell 兼容度量"
        );
        assert_eq!(
            TextMetrics::caret_x(&backend, ascii, 2, &style),
            16.0,
            "纯 ASCII caret 不应被复杂脚本 fail-closed 影响"
        );
        assert_eq!(TextMetrics::caret_offset(&backend, ascii, 16.0, &style), 2);
    }

    #[test]
    fn shaped_layout_cache_preserves_entries_that_share_a_hash_slot() {
        let backend = fixture_backend(240, 48);
        let generation = backend.font_context.generation();
        let identity = FontEngine::shaping_identity(backend.text.as_ref());
        let px_key = 16.0f32.to_bits();
        let mut buckets: [Option<String>; SHAPED_LAYOUT_SLOTS] = std::array::from_fn(|_| None);
        let mut collision = None;
        for index in 0..4096usize {
            let candidate = format!("ab{index}");
            let slot = shaped_layout_slot(
                &candidate,
                px_key,
                TextDirection::Auto,
                None,
                generation,
                identity,
            );
            if let Some(previous) = buckets[slot].take() {
                collision = Some((previous, candidate));
                break;
            }
            buckets[slot] = Some(candidate);
        }
        let (first_text, second_text) = collision.expect("64 槽中应能找到两个同槽文本");
        assert_eq!(
            shaped_layout_slot(
                &first_text,
                px_key,
                TextDirection::Auto,
                None,
                generation,
                identity,
            ),
            shaped_layout_slot(
                &second_text,
                px_key,
                TextDirection::Auto,
                None,
                generation,
                identity,
            )
        );

        let first = backend
            .cached_shaped_layout(&first_text, 16.0)
            .expect("首个碰撞文本");
        let second = backend
            .cached_shaped_layout(&second_text, 16.0)
            .expect("第二个碰撞文本");
        assert!(!std::sync::Arc::ptr_eq(&first, &second));
        let first_again = backend
            .cached_shaped_layout(&first_text, 16.0)
            .expect("首个碰撞文本仍须命中");
        let second_again = backend
            .cached_shaped_layout(&second_text, 16.0)
            .expect("第二个碰撞文本仍须命中");
        assert!(
            std::sync::Arc::ptr_eq(&first, &first_again),
            "同哈希槽的新条目不得覆盖旧条目"
        );
        assert!(
            std::sync::Arc::ptr_eq(&second, &second_again),
            "第二个条目必须保持缓存命中"
        );
    }

    fn take_cached_shaped_layout(
        backend: &SoftBackend,
        text: &str,
        px: f32,
    ) -> std::sync::Arc<CachedShapedLayout> {
        let returned = backend
            .cached_shaped_layout(text, px)
            .expect("fixture shaped layout");
        let mut slots = backend
            .shaped_layouts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for slot in slots.iter_mut() {
            if slot
                .as_ref()
                .is_some_and(|entry| std::sync::Arc::ptr_eq(entry, &returned))
            {
                return slot.take().expect("entry present");
            }
        }
        drop(slots);
        returned
    }

    #[test]
    fn shaped_layout_cache_budget_rejects_oversized_entry_and_evicts_oldest() {
        let backend = fixture_backend(240, 48);
        let first = take_cached_shaped_layout(&backend, "e\u{301}", 16.0);
        let second = take_cached_shaped_layout(&backend, "مرحبا", 16.0);
        let third = take_cached_shaped_layout(&backend, "שלום", 16.0);

        let first_bytes = first.retained_bytes();
        let second_bytes = second.retained_bytes();
        let third_bytes = third.retained_bytes();
        assert!(first_bytes > std::mem::size_of::<CachedShapedLayout>());

        let mut slots: Vec<Option<std::sync::Arc<CachedShapedLayout>>> =
            (0..SHAPED_LAYOUT_SLOTS).map(|_| None).collect();
        assert!(
            !insert_shaped_layout(
                &mut slots,
                2,
                std::sync::Arc::clone(&first),
                first_bytes - 1,
                crate::text::SHAPED_LAYOUT_CACHE_MAX_BYTES,
            ),
            "单条超过 max_entry_bytes 必须拒绝缓存"
        );
        assert!(slots.iter().all(Option::is_none));

        first.touch(10);
        second.touch(20);
        slots[1] = Some(std::sync::Arc::clone(&first));
        slots[4] = Some(std::sync::Arc::clone(&second));
        let max_entry = first_bytes.max(second_bytes).max(third_bytes);
        let total_budget = first_bytes + second_bytes + third_bytes - 1;
        assert!(insert_shaped_layout(
            &mut slots,
            7,
            std::sync::Arc::clone(&third),
            max_entry,
            total_budget,
        ));
        assert!(slots[1].is_none(), "应淘汰 last_used 最旧的条目");
        assert!(slots[4]
            .as_ref()
            .is_some_and(|entry| std::sync::Arc::ptr_eq(entry, &second)));
        assert!(slots[7]
            .as_ref()
            .is_some_and(|entry| std::sync::Arc::ptr_eq(entry, &third)));
    }

    #[test]
    fn coverage_cache_clears_at_high_water_mark() {
        let mut backend = fixture_backend(240, 48);
        for offset in 0..COVERAGE_CACHE_CAPACITY {
            let ch = char::from_u32(0xE000 + offset as u32).expect("private-use char");
            backend.coverage_cache.insert(ch, GlyphCoverage::Present);
        }
        assert_eq!(backend.coverage_cache.len(), COVERAGE_CACHE_CAPACITY);

        backend.observe_text_coverage("A");
        assert_eq!(
            backend.coverage_cache.len(),
            1,
            "到达高水位后应清空并只缓存本次新查询"
        );
        assert!(backend.coverage_cache.contains_key(&'A'));
    }

    #[test]
    fn shaped_decorations_do_not_paint_whitespace_only_lines() {
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0))
            .underline()
            .strike_through();
        let mut whitespace = fixture_backend(240, 48);
        let width = whitespace.draw_text(y901_ui::Pos::new(2.0, 4.0), "   ", &style);
        assert!(width > 0.0, "空格仍有推进宽度：{width}");
        assert_eq!(ink_count(&whitespace), 0, "纯空白行不得绘制下划线或删除线");

        let mut visible = fixture_backend(240, 48);
        let width = visible.draw_text(y901_ui::Pos::new(2.0, 4.0), "abc", &style);
        assert!(width > 0.0);
        assert!(ink_count(&visible) > 0, "可见文本必须绘制装饰线");
    }

    fn rightmost_ink_x(b: &SoftBackend, y: u32) -> Option<u32> {
        let width = b.width() as usize;
        let row = &b.pixels()[y as usize * width * 4..(y as usize + 1) * width * 4];
        row.chunks_exact(4)
            .rposition(|pixel| pixel[0] > 8)
            .map(|x| x as u32)
    }

    #[test]
    fn trailing_whitespace_does_not_extend_cell_decorations() {
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0))
            .underline()
            .strike_through();
        let mut plain = fixture_backend(240, 48);
        let plain_width = plain.draw_text(y901_ui::Pos::new(2.0, 4.0), "abc", &style);
        let mut padded = fixture_backend(240, 48);
        let padded_width = padded.draw_text(y901_ui::Pos::new(2.0, 4.0), "abc   ", &style);
        assert!(
            padded_width > plain_width + 1.0,
            "尾随空格仍占推进宽度：{padded_width} vs {plain_width}"
        );
        for y in [12, 18] {
            let plain_x = rightmost_ink_x(&plain, y);
            let padded_x = rightmost_ink_x(&padded, y);
            assert!(plain_x.is_some(), "可见行必须绘制装饰线 (y={y})");
            assert_eq!(plain_x, padded_x, "尾随空格不得延长装饰线 (y={y})");
        }
    }

    #[test]
    fn shaped_decoration_width_excludes_trailing_whitespace() {
        let b = fixture_backend(240, 48);
        let text = "e\u{0301}   ";
        assert!(crate::text::needs_shaping(text));
        let layout = b.cached_shaped_layout(text, 16.0).expect("layout");
        let padded = layout.layout.decoration_width(text);
        let trimmed = layout.layout.caret_x("e\u{0301}".len());
        assert!(trimmed > 0.0, "可见前缀宽度必须为正");
        assert!(
            (trimmed - padded).abs() < 0.01,
            "装饰线宽度必须止于最后一个可见 grapheme：{padded} vs {trimmed}"
        );
        assert!(
            padded < layout.layout.width - 1.0,
            "尾随空格不得计入装饰线宽度：{} vs {}",
            padded,
            layout.layout.width
        );
        assert_eq!(layout.layout.decoration_width("   "), 0.0);
    }

    #[test]
    fn mixed_faces_in_one_string_both_land_ink() {
        // 主字体（Segoe UI / DejaVu）有拉丁、没有 CJK；这里不注册回退面，
        // 但**分段逻辑**必须把两种字符都交给 shaping，且不 panic、宽度为正。
        let mut b = backend(300, 40);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let w = b.draw_text(
            y901_ui::Pos::new(2.0, 4.0),
            "abc\u{0645}\u{0631}xyz",
            &style,
        );
        assert!(w > 0.0);
        assert!(ink_count(&b) > 0, "混排（拉丁+阿拉伯）应当有像素");
    }

    #[test]
    fn shaped_layout_cache_reuses_only_exact_text_and_size() {
        let b = backend(300, 40);
        let text = "مرحبا بالعالم";
        let first = b.cached_shaped_layout(text, 16.0).expect("首次排版");
        let second = b.cached_shaped_layout(text, 16.0).expect("缓存命中");
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(first.layout.width, second.layout.width);
        assert_eq!(first.layout.glyphs.len(), second.layout.glyphs.len());

        let other_size = b.cached_shaped_layout(text, 17.0).expect("另一字号");
        assert!(!std::sync::Arc::ptr_eq(&first, &other_size));
        let other_text = b.cached_shaped_layout("שלום", 16.0).expect("另一文本");
        assert!(!std::sync::Arc::ptr_eq(&first, &other_text));
        assert_eq!(
            b.shaped_layouts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .len(),
            SHAPED_LAYOUT_SLOTS
        );
    }

    #[test]
    fn shaped_layout_cache_isolates_auto_ltr_and_rtl() {
        let b = backend(300, 40);
        let text = "مرحبا";
        let auto = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Auto)
            .expect("Auto shaping");
        let ltr = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Ltr)
            .expect("显式 LTR shaping");
        let rtl = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Rtl)
            .expect("显式 RTL shaping");
        assert_eq!(auto.direction, TextDirection::Auto);
        assert_eq!(ltr.direction, TextDirection::Ltr);
        assert_eq!(rtl.direction, TextDirection::Rtl);
        assert!(!std::sync::Arc::ptr_eq(&auto, &ltr));
        assert!(!std::sync::Arc::ptr_eq(&auto, &rtl));
        assert!(!std::sync::Arc::ptr_eq(&ltr, &rtl));

        let auto_again = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Auto)
            .expect("Auto 缓存命中");
        let ltr_again = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Ltr)
            .expect("LTR 缓存命中");
        let rtl_again = b
            .cached_shaped_layout_directional(text, 16.0, TextDirection::Rtl)
            .expect("RTL 缓存命中");
        assert!(std::sync::Arc::ptr_eq(&auto, &auto_again));
        assert!(std::sync::Arc::ptr_eq(&ltr, &ltr_again));
        assert!(std::sync::Arc::ptr_eq(&rtl, &rtl_again));
    }

    #[test]
    fn shaped_cache_key_covers_generation_faces_request_and_variation() {
        let b = backend(300, 40);
        let text = "مرحبا";
        let generation = b.font_context.generation();
        let identity = b.text.shaping_identity();

        let first = b
            .cached_shaped_layout_with_identity(
                text,
                16.0,
                TextDirection::Auto,
                generation,
                identity,
            )
            .expect("first layout");
        let same = b
            .cached_shaped_layout_with_identity(
                text,
                16.0,
                TextDirection::Auto,
                generation,
                identity,
            )
            .expect("same layout");
        assert!(
            std::sync::Arc::ptr_eq(&first, &same),
            "完全相同输入必须命中"
        );

        let mut face_changed = identity;
        face_changed.face_set ^= 0x51;
        let mut request_changed = identity;
        request_changed.request ^= 0x52;
        let mut variation_changed = identity;
        variation_changed.variation ^= 0x53;
        let other_generation =
            FontGeneration::from_parts(generation.context(), generation.revision() + 1)
                .expect("generation");

        // script 由 text + direction 在 shaping 内推导（两者均已在 cache key 中），
        // features 固定为空；ShapingIdentity 不伪造这两个维度。
        for changed in [
            ("face_set", face_changed),
            ("request", request_changed),
            ("variation", variation_changed),
        ] {
            let layout = b
                .cached_shaped_layout_with_identity(
                    text,
                    16.0,
                    TextDirection::Auto,
                    generation,
                    changed.1,
                )
                .expect("changed identity layout");
            assert!(
                !std::sync::Arc::ptr_eq(&first, &layout),
                "{} 变化必须 miss",
                changed.0
            );
        }
        let other_generation_layout = b
            .cached_shaped_layout_with_identity(
                text,
                16.0,
                TextDirection::Auto,
                other_generation,
                identity,
            )
            .expect("other generation layout");
        assert!(
            !std::sync::Arc::ptr_eq(&first, &other_generation_layout),
            "FontGeneration 变化必须 miss"
        );
    }

    #[test]
    fn shaped_cache_misses_for_actual_family_weight_style_and_language_requests() {
        use crate::backend_font::{FaceSlot, VariationKey};
        use y901_ui::{FontFamily, FontLanguage, FontStyle, FontWeight};

        let b = backend(300, 40);
        let text = "مرحبا";
        let generation = b.font_context.generation();
        let slot = std::sync::Arc::new(
            FaceSlot::from_bytes(
                b.font_context.identity(),
                crate::test_fonts::latin(),
                0,
                VariationKey::empty(),
            )
            .expect("shared primary face"),
        );
        let identity =
            |family: &str, weight: FontWeight, style: FontStyle, language: Option<FontLanguage>| {
                crate::MyFontEngine::from_face_slot(
                    std::sync::Arc::clone(&slot),
                    16.0,
                    Size::new(8.0, 16.0),
                )
                .expect("engine from shared face")
                .with_font_selection(FontFamily::new(family), weight, style)
                .with_font_language(language)
                .shaping_identity()
            };

        let base = identity("DejaVu Sans", FontWeight::NORMAL, FontStyle::Normal, None);
        let first = b
            .cached_shaped_layout_with_identity(text, 16.0, TextDirection::Auto, generation, base)
            .expect("base layout");

        for (label, changed) in [
            (
                "family",
                identity("Other", FontWeight::NORMAL, FontStyle::Normal, None),
            ),
            (
                "weight",
                identity("DejaVu Sans", FontWeight::BOLD, FontStyle::Normal, None),
            ),
            (
                "style",
                identity("DejaVu Sans", FontWeight::NORMAL, FontStyle::Italic, None),
            ),
            (
                "language",
                identity(
                    "DejaVu Sans",
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    Some(FontLanguage::parse("ar").expect("language")),
                ),
            ),
        ] {
            assert_eq!(
                changed.face_set, base.face_set,
                "测试必须只改变请求轴，不能让 face set 变化"
            );
            let layout = b
                .cached_shaped_layout_with_identity(
                    text,
                    16.0,
                    TextDirection::Auto,
                    generation,
                    changed,
                )
                .expect("changed request layout");
            assert!(
                !std::sync::Arc::ptr_eq(&first, &layout),
                "{label} 请求变化必须 miss"
            );
        }
    }

    #[test]
    fn styled_language_request_isolates_shaped_cache_and_matches_locale_glyph_ids() {
        use y901_ui::{FontFamily, FontLanguage, FontStyle, FontWeight};

        let mut backend = locale_backend(240, 40);
        assert!(
            TextMetrics::styled_metrics_supported(&backend),
            "catalog-backed engine must enable styled per-call selection"
        );

        let neutral = TypographyStyle::new("Y901 Locale Test").with_size(16.0);
        let turkish = neutral
            .clone()
            .with_language(FontLanguage::parse("tr").expect("Turkish language tag"));
        let neutral_request = typography_font_request(&neutral);
        let turkish_request = typography_font_request(&turkish);

        assert_eq!(
            neutral_request,
            crate::backend_font::FontSelectionRequest::new(
                FontFamily::new("Y901 Locale Test"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
        );
        assert_eq!(neutral_request.language(), None);
        assert_eq!(
            turkish_request.language().map(FontLanguage::as_str),
            Some("tr")
        );

        let neutral_layout = TextMetrics::shaped_line_full_directional_styled(
            &backend,
            "a",
            &neutral,
            TextDirection::Auto,
        )
        .expect("neutral styled layout");
        let turkish_layout = TextMetrics::shaped_line_full_directional_styled(
            &backend,
            "a",
            &turkish,
            TextDirection::Auto,
        )
        .expect("Turkish styled layout");

        assert_eq!(neutral_layout.glyphs.len(), 1);
        assert_eq!(turkish_layout.glyphs.len(), 1);
        assert_eq!(neutral_layout.glyphs[0].face, 0);
        assert_eq!(turkish_layout.glyphs[0].face, 0);
        assert_eq!(
            neutral_layout.glyphs[0].glyph, 1,
            "language-neutral shaping must keep the cmap glyph id for a"
        );
        assert_eq!(
            turkish_layout.glyphs[0].glyph, 2,
            "TRK locl must map a to b under the Turkish request"
        );

        let neutral_cached = backend
            .cached_shaped_layout_directional_styled(
                &String::from("a"),
                16.0,
                TextDirection::Auto,
                &neutral_request,
            )
            .expect("neutral cache entry");
        let turkish_cached = backend
            .cached_shaped_layout_directional_styled(
                &String::from("a"),
                16.0,
                TextDirection::Auto,
                &turkish_request,
            )
            .expect("Turkish cache entry");
        assert!(
            !std::sync::Arc::ptr_eq(&neutral_cached, &turkish_cached),
            "different language requests must not share one shaped layout entry"
        );
        assert_eq!(neutral_cached.request.as_ref(), Some(&neutral_request));
        assert_eq!(turkish_cached.request.as_ref(), Some(&turkish_request));
        assert_eq!(neutral_cached.layout.glyphs[0].glyph, 1);
        assert_eq!(turkish_cached.layout.glyphs[0].glyph, 2);

        {
            let cache = backend
                .shaped_layouts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entries = cache
                .iter()
                .flatten()
                .filter(|entry| entry.text == "a")
                .collect::<Vec<_>>();
            assert_eq!(entries.len(), 2);
            assert!(entries
                .iter()
                .any(|entry| entry.request.as_ref() == Some(&neutral_request)));
            assert!(entries
                .iter()
                .any(|entry| entry.request.as_ref() == Some(&turkish_request)));
        }

        let neutral_same_storage = backend
            .cached_shaped_layout_directional_styled(
                "a",
                16.0,
                TextDirection::Auto,
                &neutral_request,
            )
            .expect("same-content neutral hit");
        let turkish_same_storage = backend
            .cached_shaped_layout_directional_styled(
                "a",
                16.0,
                TextDirection::Auto,
                &turkish_request,
            )
            .expect("same-content Turkish hit");
        assert!(
            std::sync::Arc::ptr_eq(&neutral_cached, &neutral_same_storage),
            "equal text content must hit the neutral cache entry"
        );
        assert!(
            std::sync::Arc::ptr_eq(&turkish_cached, &turkish_same_storage),
            "equal text content must hit the Turkish cache entry"
        );

        let red = TextStyle::fg(Color::rgba(1.0, 0.0, 0.0, 1.0));
        let blue = TextStyle::fg(Color::rgba(0.0, 0.0, 1.0, 1.0));
        let origin = Pos::new(4.0, 4.0);
        let red_width = backend.draw_text_styled(origin, "a", &red, &neutral);
        let blue_width = backend.draw_text_styled(origin, "a", &blue, &turkish);
        assert!(red_width > 0.0 && blue_width > 0.0);
        assert!(ink_count(&backend) > 0, "styled draw must land ink");

        let neutral_after_draw = backend
            .cached_shaped_layout_directional_styled(
                "a",
                16.0,
                TextDirection::Auto,
                &neutral_request,
            )
            .expect("neutral cache after draw");
        let turkish_after_draw = backend
            .cached_shaped_layout_directional_styled(
                "a",
                16.0,
                TextDirection::Auto,
                &turkish_request,
            )
            .expect("Turkish cache after draw");
        assert!(
            std::sync::Arc::ptr_eq(&neutral_cached, &neutral_after_draw),
            "foreground color must not invalidate or duplicate the neutral layout"
        );
        assert!(
            std::sync::Arc::ptr_eq(&turkish_cached, &turkish_after_draw),
            "foreground color must not invalidate or duplicate the Turkish layout"
        );
    }

    #[test]
    fn color_only_changes_do_not_invalidate_shaped_layouts() {
        let mut b = backend(300, 40);
        let text = "مرحبا";
        let red = TextStyle::fg(y901_ui::Color::rgba(1.0, 0.0, 0.0, 1.0));
        let blue = TextStyle::fg(y901_ui::Color::rgba(0.0, 0.0, 1.0, 1.0));
        let first = b.cached_shaped_layout(text, 16.0).expect("layout");
        let _ = b.draw_text(y901_ui::Pos::new(2.0, 4.0), text, &red);
        let _ = b.draw_text(y901_ui::Pos::new(2.0, 4.0), text, &blue);
        let after = b
            .cached_shaped_layout(text, 16.0)
            .expect("layout after color");
        assert!(
            std::sync::Arc::ptr_eq(&first, &after),
            "颜色不能进入 shaped layout cache key"
        );
    }

    #[test]
    fn set_font_clears_shaped_layout_cache() {
        let mut b = backend(300, 40);
        let text = "مرحبا بالعالم";
        let cell = y901_ui::Size::new(8.0, 16.0);
        let first = b.cached_shaped_layout(text, 16.0).expect("首次排版");
        let revision = b.font_revision();

        let replacement = crate::MyFontEngine::new(crate::test_fonts::latin_mono(), 16.0, cell)
            .expect("replacement engine");
        b.set_font(Box::new(replacement), cell);
        assert_eq!(b.font_revision(), revision.wrapping_add(1));

        {
            let cache = b
                .shaped_layouts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert!(
                cache.iter().all(Option::is_none),
                "set_font 后所有 shaped 布局槽必须清空"
            );
        }

        let after = b
            .cached_shaped_layout(text, 16.0)
            .expect("换字体后重新排版");
        assert!(
            !std::sync::Arc::ptr_eq(&first, &after),
            "同一文本/字号在换字体后不能复用旧布局"
        );
        assert!(
            first.layout.width > 0.0,
            "缓存清空后，已取出的旧 Arc 仍应保持有效"
        );
    }

    #[test]
    fn fixture_shaping_is_repeatable_for_widths_faces_and_carets() {
        let mut b = fixture_backend(360, 48);
        let text = "abc مرحبا 中👍🏽 e\u{301}";
        let first = b.cached_shaped_layout(text, 16.0).expect("首次 shaping");

        assert!(first.layout.width > 0.0);
        assert!(
            first.layout.glyphs.iter().any(|glyph| glyph.face == 1),
            "CJK 字形必须来自 CJK fixture 面"
        );
        assert!(
            first.layout.glyphs.iter().any(|glyph| glyph.face == 2),
            "emoji 字形必须来自 emoji fixture 面"
        );
        assert_eq!(
            first
                .layout
                .carets
                .iter()
                .map(|caret| caret.byte)
                .collect::<Vec<_>>(),
            crate::text::cluster_boundaries(text),
            "caret 停靠点必须与 grapheme cluster 边界一致"
        );

        let cached = b.cached_shaped_layout(text, 16.0).expect("缓存命中");
        assert!(
            std::sync::Arc::ptr_eq(&first, &cached),
            "相同文本/字号必须复用布局缓存"
        );

        let cell = y901_ui::Size::new(8.0, 16.0);
        b.set_font(Box::new(fixture_engine()), cell);
        let rebuilt = b.cached_shaped_layout(text, 16.0).expect("换引擎后重建");
        assert_eq!(
            rebuilt.layout.width, first.layout.width,
            "固定字体宽度必须稳定"
        );
        assert_eq!(
            rebuilt
                .layout
                .carets
                .iter()
                .map(|caret| (caret.byte, caret.x))
                .collect::<Vec<_>>(),
            first
                .layout
                .carets
                .iter()
                .map(|caret| (caret.byte, caret.x))
                .collect::<Vec<_>>(),
            "固定字体的 caret 映射必须可重复"
        );
        assert_eq!(
            rebuilt
                .layout
                .glyphs
                .iter()
                .map(|glyph| (glyph.face, glyph.glyph, glyph.cluster))
                .collect::<Vec<_>>(),
            first
                .layout
                .glyphs
                .iter()
                .map(|glyph| (glyph.face, glyph.glyph, glyph.cluster))
                .collect::<Vec<_>>(),
            "固定字体的 glyph/cluster 映射必须可重复"
        );
    }

    #[test]
    fn shaped_cache_retains_cluster_diagnostics_without_masking_notdef() {
        let b = fixture_backend(240, 48);
        let partial = b
            .cached_shaped_layout("中\u{301}", 16.0)
            .expect("partial cluster layout");
        let report = public_report(&partial);
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(
            report.completeness.ownership_accounting,
            y901_ui::TextOwnershipCompleteness::Complete
        );
        assert_eq!(
            report.completeness.association,
            y901_ui::TextAssociationCompleteness::Complete
        );
        let diagnostic = &report.diagnostics[0];
        assert_eq!(
            diagnostic.reason,
            y901_ui::TextMissingGlyphReason::NoSingleFaceCoversCluster
        );
        assert_eq!(diagnostic.fragment_ordinal, Some(0));
        assert_eq!(diagnostic.direction, Some(TextDirection::Ltr));
        assert_eq!(diagnostic.source_range, 0.."中\u{301}".len());
        assert_eq!(diagnostic.face_slot, Some(1));
        assert_eq!(diagnostic.glyph_id, Some(0));
        assert!(diagnostic.notdef_count > 0);
        let notdef = report.fragments[0]
            .glyphs
            .iter()
            .find(|glyph| Some(glyph.glyph_ordinal) == diagnostic.glyph_ordinal)
            .expect("diagnostic glyph ordinal must identify an ownership record");
        assert_eq!(notdef.glyph_id, 0);
        assert_eq!(notdef.face_slot, 1);
        assert_eq!(notdef.source_range, diagnostic.source_range);
        assert!(report.associations.iter().any(|association| {
            association.fragment_ordinal == 0
                && Some(association.glyph_ordinal) == diagnostic.glyph_ordinal
                && association.source_range == diagnostic.source_range
                && association.grapheme_ordinal == 0
        }));
        assert!(partial
            .layout
            .glyphs
            .iter()
            .filter(|glyph| glyph.glyph == 0)
            .all(|glyph| glyph.face == 1));

        let normal = b
            .cached_shaped_layout("e\u{301}", 16.0)
            .expect("fully covered cluster");
        let normal_report = public_report(&normal);
        assert!(
            normal_report.diagnostics.is_empty(),
            "完整覆盖不得生成缺字诊断：{:?}",
            normal_report.diagnostics
        );

        let family = b
            .cached_shaped_layout("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", 16.0)
            .expect("missing family sequence");
        let family_report = public_report(&family);
        assert_eq!(family_report.diagnostics.len(), 1);
        assert_eq!(
            family_report.diagnostics[0].reason,
            y901_ui::TextMissingGlyphReason::MissingCmap
        );
    }

    #[test]
    fn shaped_cache_hit_preserves_cluster_diagnostics_and_truncation() {
        let b = fixture_backend(240, 48);

        let first = b
            .cached_shaped_layout("中\u{301}", 16.0)
            .expect("partial cluster layout");
        let second = b
            .cached_shaped_layout("中\u{301}", 16.0)
            .expect("partial cluster cache hit");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "相同文本与字号必须命中同一个 shaped cache entry"
        );
        let first_report = public_report(&first);
        let second_report = public_report(&second);
        assert!(std::sync::Arc::ptr_eq(
            first.report.as_ref().expect("first report"),
            second.report.as_ref().expect("second report"),
        ));
        assert_eq!(first_report.diagnostics, second_report.diagnostics);
        assert_eq!(
            first_report.diagnostics_dropped,
            second_report.diagnostics_dropped
        );
        assert_eq!(first_report.completeness, second_report.completeness);
        assert_eq!(
            first_report.completeness.ownership_accounting,
            y901_ui::TextOwnershipCompleteness::Complete
        );
        assert_eq!(
            first_report.completeness.source,
            y901_ui::TextSourceCompleteness::Complete
        );
        assert_eq!(
            first_report.completeness.ownership_availability,
            y901_ui::TextOwnershipAvailability::Available
        );
        assert_eq!(
            first_report.completeness.association,
            y901_ui::TextAssociationCompleteness::Complete
        );
        assert!(!first_report.diagnostics.is_empty());

        let capped_text = "\u{10FFFD}".repeat(crate::text::MAX_MISSING_GLYPH_DIAGNOSTICS + 2);
        let capped = b
            .cached_shaped_layout(&capped_text, 16.0)
            .expect("capped diagnostics layout");
        let capped_again = b
            .cached_shaped_layout(&capped_text, 16.0)
            .expect("capped diagnostics cache hit");
        assert!(std::sync::Arc::ptr_eq(&capped, &capped_again));
        let capped_report = public_report(&capped);
        let capped_again_report = public_report(&capped_again);
        assert_eq!(
            capped_report.diagnostics.len(),
            crate::text::MAX_MISSING_GLYPH_DIAGNOSTICS
        );
        assert_eq!(capped_report.diagnostics_dropped, 2);
        assert_eq!(capped_report.diagnostics, capped_again_report.diagnostics);
        assert_eq!(
            capped_report.diagnostics_dropped,
            capped_again_report.diagnostics_dropped
        );
        assert_eq!(capped_report.completeness, capped_again_report.completeness);
    }

    #[test]
    fn shaped_diagnostics_survive_frames_and_reset_with_font_generation() {
        let mut backend = fixture_backend(240, 48);
        let text = "中\u{301}";
        let first = backend
            .cached_shaped_layout(text, 16.0)
            .expect("partial cluster layout");
        let first_report = public_report(&first);
        let first_diagnostics = first_report.diagnostics.clone();
        let first_dropped = first_report.diagnostics_dropped;
        let first_generation = first.generation;
        assert_eq!(first_diagnostics.len(), 1);
        assert_eq!(first_diagnostics[0].notdef_count, 1);

        RenderCtx::begin_frame(&mut backend);
        let after_frame = backend
            .cached_shaped_layout(text, 16.0)
            .expect("cache hit after frame boundary");
        assert!(std::sync::Arc::ptr_eq(&first, &after_frame));
        let after_frame_report = public_report(&after_frame);
        assert_eq!(after_frame_report.diagnostics, first_diagnostics);
        assert_eq!(after_frame_report.diagnostics_dropped, first_dropped);
        assert_eq!(after_frame.generation, first_generation);

        backend.set_font(Box::new(fixture_engine()), y901_ui::Size::new(8.0, 16.0));
        let new_generation = backend.font_context.generation();
        assert_ne!(new_generation, first_generation);
        let rebuilt = backend
            .cached_shaped_layout(text, 16.0)
            .expect("rebuilt layout after font replacement");
        assert!(!std::sync::Arc::ptr_eq(&first, &rebuilt));
        assert_eq!(rebuilt.generation, new_generation);
        let rebuilt_report = public_report(&rebuilt);
        assert_eq!(rebuilt_report.diagnostics.len(), 1);
        assert_eq!(
            rebuilt_report.diagnostics[0].reason,
            first_diagnostics[0].reason
        );
        assert_eq!(
            rebuilt_report.diagnostics[0].source_range,
            first_diagnostics[0].source_range
        );
        assert_eq!(rebuilt_report.diagnostics_dropped, 0);
    }

    #[test]
    fn metrics_and_proportional_engine_share_cached_layout_reports() {
        let backend = fixture_backend(240, 48);
        let style = TextStyle {
            size: Some(16.0),
            ..TextStyle::default()
        };
        let combining_text = "x\u{301}";
        let first = y901_ui::TextMetrics::shaped_layout_report_directional(
            &backend,
            combining_text,
            &style,
            TextDirection::Auto,
        );
        let y901_ui::TextLayoutReportLookup::Available(first_report) = first else {
            panic!("SoftBackend shaping report must be available on cache miss");
        };
        let second = y901_ui::TextMetrics::shaped_layout_report_directional(
            &backend,
            combining_text,
            &style,
            TextDirection::Auto,
        );
        let y901_ui::TextLayoutReportLookup::Available(second_report) = second else {
            panic!("SoftBackend shaping report must remain available on cache hit");
        };
        assert!(std::sync::Arc::ptr_eq(&first_report, &second_report));
        assert_eq!(first_report.text_len, combining_text.len());
        assert_eq!(
            first_report
                .graphemes
                .iter()
                .map(|grapheme| (grapheme.ordinal, grapheme.source_range.clone()))
                .collect::<Vec<_>>(),
            vec![(0, 0..combining_text.len())]
        );
        assert_eq!(first_report.fragments.len(), 1);
        let combining_fragment = &first_report.fragments[0];
        assert_eq!(combining_fragment.source_range, 0..combining_text.len());
        assert_eq!(combining_fragment.clusters.len(), 1);
        assert_eq!(
            combining_fragment.clusters[0].source_range,
            0..combining_text.len()
        );
        assert_eq!(combining_fragment.clusters[0].grapheme_ordinals, vec![0]);
        assert_eq!(
            combining_fragment.clusters[0].glyph_ordinals,
            combining_fragment
                .glyphs
                .iter()
                .map(|glyph| glyph.glyph_ordinal)
                .collect::<Vec<_>>()
        );
        assert!(combining_fragment.glyphs.len() >= 2);
        assert!(combining_fragment.glyphs.iter().all(|glyph| {
            glyph.source_range == (0..combining_text.len()) && glyph.face_slot == 0
        }));
        assert_eq!(
            first_report.associations.len(),
            combining_fragment.glyphs.len()
        );
        assert!(first_report.associations.iter().all(|association| {
            association.source_range == (0..combining_text.len())
                && association.grapheme_ordinal == 0
                && association.cluster_ordinal == 0
        }));
        assert_eq!(
            first_report.completeness,
            y901_ui::TextLayoutCompleteness {
                source: y901_ui::TextSourceCompleteness::Complete,
                ownership_accounting: y901_ui::TextOwnershipCompleteness::Complete,
                ownership_availability: y901_ui::TextOwnershipAvailability::Available,
                association: y901_ui::TextAssociationCompleteness::Complete,
            }
        );
        assert!(first_report.diagnostics.is_empty());
        assert_eq!(first_report.diagnostics_dropped, 0);

        let proportional = y901_ui::ProportionalEngine::new(&backend);
        let y901_ui::TextLayoutReportLookup::Available(proportional_report) =
            proportional.shaped_layout_report(combining_text, &style)
        else {
            panic!("ProportionalEngine must forward the renderer's report");
        };
        assert!(std::sync::Arc::ptr_eq(&first_report, &proportional_report));

        let ligature_text = "fi";
        let y901_ui::TextLayoutReportLookup::Available(ligature_report) =
            y901_ui::TextMetrics::shaped_layout_report_directional(
                &backend,
                ligature_text,
                &style,
                TextDirection::Auto,
            )
        else {
            panic!("forced full shaping must report Latin ligatures too");
        };
        assert_eq!(
            ligature_report
                .graphemes
                .iter()
                .map(|grapheme| grapheme.source_range.clone())
                .collect::<Vec<_>>(),
            vec![0..1, 1..2]
        );
        let ligature_fragment = &ligature_report.fragments[0];
        assert_eq!(ligature_fragment.clusters.len(), 1);
        assert_eq!(ligature_fragment.clusters[0].source_range, 0..2);
        assert_eq!(ligature_fragment.clusters[0].grapheme_ordinals, vec![0, 1]);
        assert_eq!(ligature_fragment.clusters[0].glyph_ordinals.len(), 1);
        assert_eq!(ligature_fragment.glyphs.len(), 1);
        assert_eq!(ligature_fragment.glyphs[0].source_range, 0..2);
        assert_eq!(ligature_report.associations.len(), 2);
        assert!(ligature_report.associations.iter().all(|association| {
            association.glyph_ordinal == ligature_fragment.glyphs[0].glyph_ordinal
                && association.source_range == (0..2)
        }));
        assert_eq!(
            ligature_report.completeness.association,
            y901_ui::TextAssociationCompleteness::Complete
        );
    }

    #[test]
    fn failed_shaping_report_is_explicitly_unavailable() {
        let backend = failing_shaping_backend(240, 48);
        let style = TextStyle::default();
        assert!(matches!(
            y901_ui::TextMetrics::shaped_layout_report_directional(
                &backend,
                "e\u{301}x",
                &style,
                TextDirection::Auto,
            ),
            y901_ui::TextLayoutReportLookup::Unavailable
        ));
    }

    #[test]
    fn dpi_is_not_applied_twice_to_the_engine_default_size() {
        let (cw, ch) = crate::cell_metrics_for(20.0);
        let engine =
            crate::MyFontEngine::new(crate::test_fonts::latin(), 20.0, y901_ui::Size::new(cw, ch))
                .expect("engine");
        let mut b =
            SoftBackend::new_headless(300, 60, Box::new(engine), y901_ui::Size::new(cw, ch))
                .expect("soft");
        b.set_dpi_scale(2.0);

        let text = "مرحبا";
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let expected = b
            .cached_shaped_layout(text, 20.0)
            .expect("engine-size shaping");
        assert_eq!(
            b.measure_text(text, &style).w,
            expected.layout.width,
            "缺省字号必须直接使用物理化的引擎字号"
        );
        assert_eq!(
            b.shaped_line_full(text, &style)
                .expect("full shaping")
                .width,
            expected.layout.width
        );
        let drawn = b.draw_text_shaped(y901_ui::Pos::new(4.0, 8.0), text, &style, None);
        assert_eq!(
            drawn, expected.layout.width,
            "绘制与测量必须使用同一个物理字号"
        );

        let expected_baseline =
            crate::font::ascent_at_size(b.text.ascent(), b.text.size_px(), 20.0);
        assert!(
            (b.baseline_offset(&style) - expected_baseline).abs() < 1e-3,
            "缺省字号基线不得随 DPI 二次缩放"
        );

        let explicit = TextStyle {
            size: Some(10.0),
            ..style
        };
        assert_eq!(
            b.measure_text(text, &explicit).w,
            expected.layout.width,
            "逻辑字号 10 × DPI 2 应与引擎物理字号 20 完全同宽"
        );
    }

    #[test]
    fn cached_layout_width_matches_the_engine_shaped_width() {
        let b = backend(400, 40);
        for text in ["hello שלום", "שלום مرحبا", "abc中文مرحبا", "hello\nשלום"]
        {
            let cached = b.cached_shaped_layout(text, 16.0).expect("共享布局");
            let engine_width = b.text.shaped_width(text, 16.0).expect("共享度量");
            assert_eq!(
                cached.layout.width, engine_width,
                "{text}: Soft 缓存布局与 FontEngine 度量必须同源"
            );
        }
    }

    #[test]
    fn segments_cover_the_whole_string_once() {
        // 分段必须无重叠地覆盖整串（否则会有字符被画两次或漏画）。
        let text = "abمرcd";
        let segs = crate::text::face_segments(text, |_| Some(0));
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].range, 0..text.len());
    }
    #[test]
    fn ascii_still_goes_through_the_cell_path() {
        assert!(!crate::text::needs_shaping("Hello"));
        let mut b = backend(160, 40);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let w = b.draw_text(y901_ui::Pos::new(2.0, 4.0), "Hello", &style);
        assert!(w > 0.0);
        assert!(ink_count(&b) > 0);
    }

    #[test]
    fn shaped_path_records_missing_cjk_and_explicitly_keeps_notdef() {
        let mut b = backend(96, 40);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let origin = y901_ui::Pos::new(2.0, 4.0);

        let width = b.draw_text_shaped(origin, "中中", &style, None);
        assert!(width > 0.0);
        assert_eq!(b.missing_glyph_chars(), vec!['中']);
        assert_eq!(b.missing_glyph_occurrences(), vec![('中', 2)]);
        assert_eq!(b.missing_glyph_log_count(), 1);
        assert!(
            ink_count(&b) > 0,
            "shaped 路径的明确策略是保留字体的 .notdef 像素"
        );

        let _ = b.draw_text_shaped(origin, "中中", &style, None);
        assert_eq!(b.missing_glyph_occurrences(), vec![('中', 4)]);
        assert_eq!(
            b.missing_glyph_log_count(),
            1,
            "shaped 路径重复绘制也不得重复刷日志"
        );
    }

    #[test]
    fn shaped_tag_flag_does_not_report_tag_scalars_as_missing() {
        const TAG_FLAG: &str = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";

        let mut b = backend(240, 40);
        let style = TextStyle::fg(y901_ui::Color::rgba(1.0, 1.0, 1.0, 1.0));
        let origin = y901_ui::Pos::new(2.0, 4.0);

        let _ = b.draw_text_shaped(origin, TAG_FLAG, &style, None);
        assert!(
            !b.missing_glyph_chars()
                .iter()
                .any(|ch| matches!(*ch as u32, 0xE0020..=0xE007F)),
            "tag 字符由 shaper 消费，不能逐个误报为缺字：{:?}",
            b.missing_glyph_chars()
        );

        let _ = b.draw_text_shaped(origin, "中", &style, None);
        assert!(
            b.missing_glyph_chars().contains(&'中'),
            "format 字符静音后，真实缺字仍必须可诊断"
        );
    }
}

#[cfg(test)]
mod glyph_top_tests {
    use super::glyph_top;

    /// 数字底边贴基线（`'8'`: bearing_y = 0, height = 13, ascent = 13.75）。
    /// 旧公式给出 113.75（整整低了一个字高）；正确值是 100.75。
    #[test]
    fn digits_sitting_on_the_baseline_are_lifted_by_their_height() {
        // 新语义：基线 = round(100 + 13.75) = 114；顶部 = 114 - 0 - 13 = 101
        let top = glyph_top(100.0, 13.75, 0.0, 13.0);
        assert!((top - 101.0).abs() < 0.001, "top = {top}");
    }

    /// 有下伸的字形（`'设'`: bearing_y = -2, height = 16）：底边在基线下 2px，
    /// 所以顶部比贴基线的字形要低一点点。
    #[test]
    fn descenders_are_pushed_down_by_a_negative_bearing() {
        // 基线 114；top = 114 + 2 - 16 = 100
        let top = glyph_top(100.0, 13.75, -2.0, 16.0);
        assert!((top - 100.0).abs() < 0.001, "top = {top}");
    }

    /// 推导的不变量：底边 = 顶部 + 字高 = 基线 − bearing_y。
    #[test]
    fn bottom_edge_equals_baseline_minus_bearing() {
        let (origin_y, ascent, bearing, height) = (40.0, 12.0, -3.0, 15.0);
        let top = glyph_top(origin_y, ascent, bearing, height);
        let bottom = top + height;
        // 底边 = round(基线) − bearing（基线被取整，所有字都落在同一整数线）
        assert!((bottom - ((origin_y + ascent).round() - bearing)).abs() < 0.001);
    }

    // ---- clear() 必须清空裁剪栈（防"一次泄漏 ⇒ 永久全黑"）----

    #[test]
    fn clear_resets_clip_stack() {
        use y901_ui::{Color, Rect};
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine =
            crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, y901_ui::Size::new(cw, ch))
                .expect("engine");
        let mut soft = crate::soft::SoftBackend::new_headless(
            64,
            64,
            Box::new(engine),
            y901_ui::Size::new(cw, ch),
        )
        .expect("soft");
        // 故意压一层小裁剪区（模拟某个组件忘记 pop）
        <crate::soft::SoftBackend as y901_ui::RenderCtx>::push_clip(
            &mut soft,
            Rect::new(4.0, 4.0, 8.0, 8.0),
        );
        // 清屏后裁剪栈必须回到空
        soft.clear();
        <crate::soft::SoftBackend as y901_ui::RenderCtx>::fill_rect(
            &mut soft,
            Rect::new(0.0, 0.0, 64.0, 64.0),
            Color::rgba(1.0, 0.0, 1.0, 1.0),
        );
        let px = soft.pixel(0, 0).expect("px");
        assert_eq!(
            px & 0x00FF_FFFF,
            0x00FF_00FF,
            "清屏后仍受旧裁剪区限制：(0,0) 没被全屏矩形覆盖"
        );
    }

    // ---- 基线对齐（"字在跳舞"的回归）----

    #[test]
    fn sized_baseline_scales_from_base_font_size() {
        use crate::font::ascent_at_size;

        let base_ascent = 16.0;
        let base_size = 32.0;
        let a12 = ascent_at_size(base_ascent, base_size, 12.0);
        let a24 = ascent_at_size(base_ascent, base_size, 24.0);
        assert!((a12 - 6.0).abs() < 0.001, "12px ascent = {a12}");
        assert!((a24 - 12.0).abs() < 0.001, "24px ascent = {a24}");
        assert!((a24 / a12 - 2.0).abs() < 0.001, "24px/12px ascent ratio");
    }

    #[test]
    fn l0_center_sampling_reaches_last_source_row_at_fractional_scales() {
        use super::center_sample_index;

        // Rounded target dimensions from representative source glyph heights.
        for (source_h, target_h) in [(10, 9), (8, 6)] {
            // s=0.9 and s=0.75
            let last_source_row = (0..target_h)
                .map(|gy| center_sample_index(gy, source_h, target_h))
                .max()
                .expect("target has at least one row");
            assert_eq!(
                last_source_row,
                source_h - 1,
                "末端源行必须可达：{source_h} -> {target_h}"
            );
        }
    }

    #[test]
    fn all_glyph_bottoms_land_on_one_integer_baseline() {
        // Baseline formula: one integer baseline per line, bearing_y used as-is.
        let (origin_y, ascent) = (40.0f32, 16.93f32);
        let baseline = (origin_y + ascent).round();
        // (char, bearing_y, height): round latin, ascender, descender, colon, CJK
        let glyphs = [
            ("a", -1i32, 11i32),
            ("b", -1, 15),
            ("h", 0, 14),
            ("g", -5, 15),
            (":", -2, 8),
            ("\u{4f60}", -3, 18),
        ];
        for (name, bearing_y, height) in glyphs {
            let top = glyph_top(origin_y, ascent, bearing_y as f32, height as f32);
            let bottom = top + height as f32;
            // bottom = round(baseline) - bearing_y  (authentic bearing, no clamping)
            assert_eq!(
                bottom,
                baseline - bearing_y as f32,
                "{name}: bottom must be baseline - bearing"
            );
            assert_eq!(bottom.fract(), 0.0, "{name}: bottom must be integer pixel");
        }
        // Same bearing_y => identical bottom (no per-glyph rounding jitter)
        let a = glyph_top(origin_y, ascent, -1.0, 11.0) + 11.0;
        let b = glyph_top(origin_y, ascent, -1.0, 15.0) + 15.0;
        assert_eq!(
            a, b,
            "a and b share bearing -1, so their bottoms must match"
        );
        // Descenders keep their own lower bottom
        let g = glyph_top(origin_y, ascent, -5.0, 15.0) + 15.0;
        assert!(
            g > a,
            "descender must sit lower than baseline-sitting glyphs"
        );
    }
    // 同一行内，所有“|bearing|≤1”的字底边必须**完全相等**
}

#[cfg(test)]
mod sized_text_tests {
    use super::*;
    use y901_ui::{Color, Rect, RenderCtx, Size};

    fn backend(w: u32, h: u32) -> SoftBackend {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine = crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
            .expect("engine");
        SoftBackend::new_headless(w, h, Box::new(engine), Size::new(cw, ch)).expect("soft")
    }

    /// 合成粗体读取右邻居时，裁剪后的行切片可能比字形窄。
    /// 此时最右像素没有再下一个源像素可读，不能越出切片。
    #[test]
    fn bold_sized_text_clipped_on_the_right_does_not_read_past_the_run() {
        let mut b = backend(64, 64);
        b.push_clip(Rect::new(0.0, 0.0, 16.0, 64.0));
        let style = TextStyle {
            fg: Color::rgba(1.0, 1.0, 1.0, 1.0),
            size: Some(32.0),
            bold: true,
            ..TextStyle::default()
        };
        let width = b.draw_text(Pos::new(0.0, 4.0), "W", &style);
        b.pop_clip();
        assert!(width > 0.0);
        assert!(
            b.pixels().chunks_exact(4).any(|p| p[0] > 8),
            "裁剪区内应当仍有字形墨迹"
        );
    }

    #[test]
    fn cell_path_reports_missing_cjk_without_drawing_notdef() {
        let mut b = backend(64, 32);
        let style = TextStyle::fg(Color::rgba(1.0, 1.0, 1.0, 1.0));
        let origin = Pos::new(2.0, 4.0);

        let width = b.draw_text(origin, "中中", &style);
        assert!(width > 0.0);
        assert_eq!(b.missing_glyph_chars(), vec!['中']);
        assert_eq!(b.missing_glyph_occurrences(), vec![('中', 2)]);
        assert_eq!(b.missing_glyph_count(), 2);
        assert_eq!(
            b.missing_glyph_log_count(),
            1,
            "同一缺字只能输出一条诊断日志"
        );
        assert!(
            !b.pixels()
                .chunks_exact(4)
                .any(|pixel| pixel[0] > 8 || pixel[1] > 8 || pixel[2] > 8),
            "cell 路径的明确策略是跳过 .notdef，而不是画方框"
        );

        let _ = b.draw_text(origin, "中中", &style);
        assert_eq!(b.missing_glyph_occurrences(), vec![('中', 4)]);
        assert_eq!(b.missing_glyph_count(), 4);
        assert_eq!(b.missing_glyph_log_count(), 1, "重复绘制不得重复刷日志");
    }

    #[test]
    fn sized_path_ignores_tag_scalars_but_keeps_real_missing_glyphs() {
        const TAG_FLAG: &str = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";

        let mut b = backend(240, 32);
        let style = TextStyle::fg(Color::rgba(1.0, 1.0, 1.0, 1.0));
        let origin = Pos::new(2.0, 4.0);

        let _ = b.draw_text_sized(origin, TAG_FLAG, &style, 16.0);
        assert!(
            !b.missing_glyph_chars()
                .iter()
                .any(|ch| matches!(*ch as u32, 0xE0020..=0xE007F)),
            "sized/cell 共用的诊断不能把 tag 字符误报为缺字：{:?}",
            b.missing_glyph_chars()
        );

        let _ = b.draw_text_sized(origin, "中", &style, 16.0);
        assert!(
            b.missing_glyph_chars().contains(&'中'),
            "跳过 format 字符不能同时静音真实缺字"
        );
    }

    #[test]
    fn missing_glyph_logs_are_capped_but_counts_stay_complete() {
        let mut b = backend(64, 32);
        let first: String = (0..MAX_MISSING_GLYPH_LOGS + 8)
            .map(|offset| char::from_u32(0x4E00 + offset as u32).expect("CJK scalar"))
            .collect();
        b.observe_text_coverage(&first);

        assert_eq!(
            b.missing_glyph_chars().len(),
            MAX_MISSING_GLYPH_LOGS + 8,
            "日志上限不能截断诊断数据"
        );
        assert_eq!(
            b.missing_glyph_log_count(),
            MAX_MISSING_GLYPH_LOGS,
            "每个字体配置最多输出固定数量的逐字符缺字日志"
        );

        let extra: String = (0..4)
            .map(|offset| char::from_u32(0x4F00 + offset).expect("CJK scalar"))
            .collect();
        b.observe_text_coverage(&extra);
        assert_eq!(
            b.missing_glyph_chars().len(),
            MAX_MISSING_GLYPH_LOGS + 12,
            "后续缺字仍进入计数表"
        );
        assert_eq!(
            b.missing_glyph_log_count(),
            MAX_MISSING_GLYPH_LOGS,
            "达到上限后不得继续增加日志行"
        );
    }

    #[test]
    fn cell_path_stops_reporting_missing_after_fallback_covers_cjk() {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let mut engine =
            crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
                .expect("engine");
        assert_eq!(
            engine.glyph_coverage('中'),
            crate::font::GlyphCoverage::Missing
        );

        assert!(
            engine.push_fallback(crate::test_fonts::cjk()),
            "CJK 回退面应可注册"
        );

        let mut b =
            SoftBackend::new_headless(64, 32, Box::new(engine), Size::new(cw, ch)).expect("soft");
        let style = TextStyle::fg(Color::rgba(1.0, 1.0, 1.0, 1.0));
        let _ = b.draw_text(Pos::new(2.0, 4.0), "中中", &style);
        assert!(
            b.missing_glyph_chars().is_empty(),
            "回退面补上 CJK 后不得误报缺字"
        );
        assert_eq!(b.missing_glyph_count(), 0);
        assert_eq!(b.missing_glyph_log_count(), 0);
    }

    #[allow(clippy::too_many_arguments)]
    fn scalar_glyph_1to1(
        buf: &mut [Px],
        dst_w: u32,
        dst_h: u32,
        atlas: &[u8],
        atlas_size: usize,
        glyph: GlyphBlit,
        clip: Option<Rect>,
        lut: &[Px; 256],
        bold: bool,
    ) {
        for gy in 0..glyph.height as i32 {
            let dy = glyph.y + gy;
            if dy < 0 || dy >= dst_h as i32 {
                continue;
            }
            for gx in 0..glyph.width as i32 {
                let dx = glyph.x + gx;
                if dx < 0 || dx >= dst_w as i32 {
                    continue;
                }
                if let Some(clip) = clip {
                    if !clip.contains(Pos::new(dx as f32 + 0.5, dy as f32 + 0.5)) {
                        continue;
                    }
                }
                let ax = glyph.atlas_x as usize + gx as usize;
                let ay = glyph.atlas_y as usize + gy as usize;
                let si = (ay * atlas_size + ax) * 4;
                let mut cov = atlas.get(si).copied().unwrap_or(0);
                if bold && gx as u32 + 1 < glyph.width && dx + 1 < dst_w as i32 {
                    let right_visible = clip.is_none_or(|clip| {
                        clip.contains(Pos::new(dx as f32 + 1.5, dy as f32 + 0.5))
                    });
                    if right_visible {
                        cov = cov.max(atlas.get(si + 4).copied().unwrap_or(0));
                    }
                }
                if cov != 0 {
                    let di = dy as u32 * dst_w + dx as u32;
                    if let Some(dst) = buf.get_mut(di as usize) {
                        *dst = blend(*dst, lut[cov as usize]);
                    }
                }
            }
        }
    }

    fn pattern_bytes(len: usize, mut state: u32) -> Vec<u8> {
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect()
    }

    fn assert_glyph_blit_matches_scalar(dst_alpha: u32, simd: bool) {
        let dst_w = 19;
        let dst_h = 13;
        let atlas_size = 32usize;
        let atlas = pattern_bytes(atlas_size * atlas_size * 4, 0x5eed_1234);
        let mut lut = [0u32; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = pack(Color::rgba(0.23, 0.41, 0.79, 0.86), i as f32 / 255.0, 0.67);
        }
        let clips = [
            None,
            Some(Rect::new(1.25, -0.75, 7.5, 8.25)),
            Some(Rect::new(-2.1, 1.1, 10.0, 5.5)),
            Some(Rect::new(8.0, 4.0, 4.0, 4.0)),
            Some(Rect::new(0.5, 0.5, 0.0, 10.0)),
            Some(Rect::new(-50.0, -50.0, 200.0, 200.0)),
        ];
        let placements = [(-4, -3), (0, 0), (3, 2), (15, 11)];

        for &(x, y) in &placements {
            let glyph = GlyphBlit {
                x,
                y,
                width: 11,
                height: 8,
                atlas_x: 5,
                atlas_y: 7,
            };
            for &clip in &clips {
                for bold in [false, true] {
                    let original = pattern_bytes((dst_w * dst_h) as usize * 4, 0x0bad_cafe);
                    let mut actual: Vec<Px> = original
                        .chunks_exact(4)
                        .map(|p| {
                            u32::from_le_bytes([p[0], p[1], p[2], p[3]]) | dst_alpha | 0x0001_0203
                        })
                        .collect();
                    let mut expected = actual.clone();
                    blit_glyph_1to1(
                        &mut actual,
                        dst_w,
                        dst_h,
                        &atlas,
                        atlas_size,
                        glyph,
                        glyph_clip(clip),
                        &lut,
                        bold,
                        simd,
                    );
                    scalar_glyph_1to1(
                        &mut expected,
                        dst_w,
                        dst_h,
                        &atlas,
                        atlas_size,
                        glyph,
                        clip,
                        &lut,
                        bold,
                    );
                    assert_eq!(
                        actual, expected,
                        "glyph at ({x}, {y}), clip {clip:?}, bold {bold}, simd {simd}, dst_alpha {dst_alpha:#010x}"
                    );
                }
            }
        }
    }

    #[test]
    fn glyph_blit_matches_scalar_reference_across_clips_and_edges() {
        assert_glyph_blit_matches_scalar(0x4000_0000, false);
    }

    #[test]
    fn simd_glyph_blit_matches_scalar_reference() {
        if !text_simd_supported() {
            return;
        }
        assert_glyph_blit_matches_scalar(0xFF00_0000, true);
        // 非不透明底必须逐组回退到标量，结果仍与参考一致。
        assert_glyph_blit_matches_scalar(0x4000_0000, true);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn simd_blend_covers_every_coverage_value() {
        if !text_simd_supported() {
            return;
        }
        let mut lut = [0u32; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = pack(Color::rgba(0.19, 0.57, 0.91, 0.73), i as f32 / 255.0, 0.61);
        }
        let mut cov = vec![0u8; 256 * 4];
        for (i, slot) in cov.chunks_exact_mut(4).enumerate() {
            slot[0] = i as u8;
        }
        let mut simd: Vec<Px> = (0..=255u32)
            .map(|i| 0xFF00_0000 | i.wrapping_mul(0x0001_0101) | 0x0000_00ff)
            .collect();
        let mut scalar = simd.clone();
        // SAFETY: 测试先做运行期 SSSE3 检测。
        unsafe {
            blend_row_ssse3(&mut simd, &cov, &lut);
        }
        for (i, c) in cov.chunks_exact(4).enumerate() {
            let c = c[0];
            if c != 0 {
                scalar[i] = blend(scalar[i], lut[c as usize]);
            }
        }
        assert_eq!(simd, scalar);
    }

    #[test]
    fn text_lut_cache_reuses_matching_keys_and_invalidates_on_changes() {
        let mut b = backend(32, 32);
        let color = Color::rgba(0.21, 0.43, 0.65, 0.87);
        b.ensure_text_lut(color, 0.39);
        let first = b.text_lut;
        let expected: [Px; 256] = std::array::from_fn(|i| pack(color, i as f32 / 255.0, 0.39));
        assert_eq!(first, expected);
        let first_key = b.text_lut_key;

        b.ensure_text_lut(color, 0.39);
        let second = b.text_lut;
        assert_eq!(second, first);
        assert_eq!(b.text_lut_key, first_key, "相同颜色/透明度不应重建 LUT");

        let other_color = Color::rgba(0.77, 0.11, 0.29, 0.53);
        b.ensure_text_lut(other_color, 0.39);
        let third = b.text_lut;
        assert_eq!(
            third,
            std::array::from_fn(|i| pack(other_color, i as f32 / 255.0, 0.39))
        );
        assert_ne!(b.text_lut_key, first_key);

        b.ensure_text_lut(other_color, 0.71);
        let fourth = b.text_lut;
        assert_eq!(
            fourth,
            std::array::from_fn(|i| pack(other_color, i as f32 / 255.0, 0.71))
        );
        assert_ne!(b.text_lut_key[4], 0.39f32.to_bits());
    }
}

#[cfg(test)]
mod font_context_tests {
    use std::sync::Arc;

    use super::*;
    use y901_ui::{Size, TextStyle};

    fn backend(w: u32, h: u32) -> SoftBackend {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine = crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
            .expect("engine");
        SoftBackend::new_headless(w, h, Box::new(engine), Size::new(cw, ch)).expect("soft")
    }

    #[test]
    fn font_context_generation_is_unique_across_backend_instances() {
        let first = backend(32, 32);
        let second = backend(32, 32);
        assert_eq!(first.font_revision(), 0);
        assert_eq!(second.font_revision(), 0);
        assert_ne!(
            first.font_generation(),
            second.font_generation(),
            "即使 legacy revision 都是 0，不同 backend 的 generation 也必须不同"
        );
        assert!(!first.font_generation().is_legacy());
        assert_ne!(
            first.font_context().identity(),
            second.font_context().identity()
        );
    }

    #[test]
    fn set_font_bumps_context_revision_but_scale_rebuild_does_not() {
        let mut backend = backend(64, 32);
        let cell = Size::new(8.0, 15.0);
        let generation = backend.font_generation();
        let revision = backend.font_revision();
        assert_eq!(
            backend.font_engine().font_context_identity(),
            Some(backend.font_context().identity()),
            "构造时必须把引擎 face slots 绑定到 backend 上下文"
        );

        let engine =
            crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        backend.set_font_for_scale(Box::new(engine), cell);
        assert_eq!(
            backend.font_revision(),
            revision.wrapping_add(1),
            "legacy font_revision 保持既有递增行为"
        );
        assert_eq!(
            backend.font_generation(),
            generation,
            "DPI/scale 重建不得递增 FontContextRevision"
        );
        assert_eq!(
            backend.font_engine().font_context_identity(),
            Some(backend.font_context().identity()),
            "scale 重建后的引擎必须复用原 backend 上下文"
        );

        let engine =
            crate::MyFontEngine::new(crate::test_fonts::latin_mono(), 15.0, cell).expect("engine");
        backend.set_font(Box::new(engine), cell);
        assert_eq!(
            backend.font_generation().context(),
            generation.context(),
            "同一 backend 的上下文 identity 不变"
        );
        assert_eq!(
            backend.font_generation().revision(),
            generation.revision() + 1,
            "字体资源变化必须递增 context revision"
        );
        assert_ne!(backend.font_generation(), generation);
        assert_eq!(
            backend.font_engine().font_context_identity(),
            Some(backend.font_context().identity()),
            "set_font 替换后引擎必须继续绑定同一 backend 上下文"
        );
    }

    #[test]
    fn font_metrics_reflect_the_primary_face_slot() {
        let backend = backend(64, 32);
        let metrics = backend.font_metrics(&TextStyle::default());
        let reference = crate::backend_font::FaceSlot::from_bytes(
            crate::backend_font::FontContextIdentity::from_nonzero(1).expect("context"),
            crate::test_fonts::latin(),
            0,
            crate::backend_font::VariationKey::empty(),
        )
        .expect("reference face slot");
        assert_eq!(metrics, reference.metrics().to_logical_px(15.0));
        assert!(metrics.ascent() > 0.0);
        assert!(metrics.descent() > 0.0);
        assert_eq!(metrics.size_px(), 15.0);
        assert!(
            metrics.units_per_em() > 0,
            "新 Typography 路径必须携带真实 units_per_em"
        );
        assert_eq!(
            metrics.natural_line_height(),
            metrics.ascent() + metrics.descent() + metrics.line_gap()
        );
    }

    #[test]
    fn line_font_metrics_aggregate_fallback_faces_and_keep_primary_line_gap() {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let mut engine =
            crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
                .expect("engine");
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        let backend =
            SoftBackend::new_headless(128, 64, Box::new(engine), Size::new(cw, ch)).expect("soft");
        let style = TextStyle::default();
        let primary = backend.font_metrics(&style);
        let cjk = crate::backend_font::FaceSlot::from_bytes(
            crate::backend_font::FontContextIdentity::from_nonzero(2).expect("context"),
            crate::test_fonts::cjk(),
            0,
            crate::backend_font::VariationKey::empty(),
        )
        .expect("CJK face")
        .metrics()
        .to_logical_px(15.0);

        let latin_only = backend.line_font_metrics("Abc", &style);
        assert_eq!(
            latin_only, primary,
            "primary-only line keeps primary metrics"
        );

        let mixed = backend.line_font_metrics("A中", &style);
        assert_eq!(mixed.ascent(), primary.ascent().max(cjk.ascent()));
        assert_eq!(mixed.descent(), primary.descent().max(cjk.descent()));
        assert_eq!(
            mixed.line_gap(),
            primary.line_gap(),
            "line gap always comes from the primary face"
        );
        assert_eq!(mixed.units_per_em(), primary.units_per_em());
        assert_eq!(mixed.size_px(), 15.0);
        assert!(
            mixed.ascent() > primary.ascent(),
            "the CJK fallback face must raise the line ascent"
        );

        let layout_engine = y901_ui::ProportionalEngine::new(&backend).with_typography_geometry();
        let layout = layout_engine.layout_shared("A中", &style, 0.0);
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(
            layout.lines[0].height,
            mixed.natural_line_height(),
            "Typography line height must use max ascent/descent plus primary line gap"
        );
        assert_eq!(layout.lines[0].baseline, mixed.ascent());
        let repeat = layout_engine.layout_shared("A中", &style, 0.0);
        assert_eq!(repeat.lines[0].height, layout.lines[0].height);
        assert_eq!(repeat.lines[0].baseline, layout.lines[0].baseline);
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn line_font_metrics_directional_and_runs_match_shaping_face_selection() {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let mut latin = crate::test_fonts::latin();
        let mut cjk = crate::test_fonts::cjk();
        // Distinct, non-zero primary/fallback line gaps also prove that the
        // aggregated line gap always comes from the primary face.
        patch_hhea_line_gap(&mut latin, 410);
        patch_hhea_line_gap(&mut cjk, 900);
        let mut engine = crate::MyFontEngine::new(latin, 15.0, Size::new(cw, ch)).expect("engine");
        assert!(engine.push_fallback(cjk));
        let backend =
            SoftBackend::new_headless(128, 64, Box::new(engine), Size::new(cw, ch)).expect("soft");
        let style = TextStyle::default();
        let primary = backend.font_metrics(&style);
        let fallback = backend
            .font_engine()
            .font_metrics_for_face(1, 15.0)
            .expect("fallback metrics");
        assert!(
            fallback.ascent() > primary.ascent() && fallback.descent() < primary.descent(),
            "fixture faces must have distinct ascent/descent"
        );
        assert_ne!(fallback.line_gap(), primary.line_gap());

        // U+0645 (Arabic meem) is covered only by the Latin primary face;
        // U+3001 (ideographic comma) is covered only by the CJK fallback face.
        // Under Auto, both form one RTL Arabic/neutral segment, so the
        // context-face tie keeps the primary face. Under explicit LTR, the
        // trailing neutral becomes its own LTR run and uses the fallback face.
        let text = "\u{0645}\u{3001}";
        let auto = backend.line_font_metrics_directional(text, &style, TextDirection::Auto);
        assert_eq!(
            auto,
            backend.line_font_metrics(text, &style),
            "Auto directional metrics must preserve the legacy wrapper"
        );
        assert_eq!(auto, primary, "Auto context selects only the primary face");

        let ltr = backend.line_font_metrics_directional(text, &style, TextDirection::Ltr);
        assert_eq!(ltr.ascent(), primary.ascent().max(fallback.ascent()));
        assert_eq!(ltr.descent(), primary.descent().max(fallback.descent()));
        assert_eq!(
            ltr.line_gap(),
            primary.line_gap(),
            "line gap must remain the primary face's gap"
        );
        assert_eq!(ltr.units_per_em(), primary.units_per_em());
        assert_eq!(ltr.size_px(), 15.0);
        assert!(
            ltr.ascent() > auto.ascent(),
            "explicit LTR must aggregate the selected fallback face"
        );

        let ltr_runs =
            y901_ui::BidiParagraph::new(text, TextDirection::Ltr).runs_for_line(0..text.len());
        assert_eq!(
            ltr_runs.len(),
            2,
            "explicit LTR must split the trailing neutral into a separate run: {ltr_runs:?}"
        );
        let runs_metrics = backend.line_font_metrics_with_runs(text, &style, &ltr_runs);
        assert_eq!(
            runs_metrics, ltr,
            "runs-aware metrics must match explicit-direction metrics"
        );

        let auto_shaped =
            TextMetrics::shaped_line_full_directional(&backend, text, &style, TextDirection::Auto)
                .expect("Auto shaping");
        let ltr_shaped =
            TextMetrics::shaped_line_full_directional(&backend, text, &style, TextDirection::Ltr)
                .expect("LTR shaping");
        let runs_shaped =
            TextMetrics::shaped_line_full_with_runs(&backend, text, &style, &ltr_runs)
                .expect("runs shaping")
                .0;
        assert!(
            auto_shaped.glyphs.iter().all(|glyph| glyph.face == 0),
            "Auto shaping must stay on the primary face: {:?}",
            auto_shaped.glyphs
        );
        assert!(
            ltr_shaped.glyphs.iter().any(|glyph| glyph.face == 1),
            "explicit LTR shaping must select the fallback face: {:?}",
            ltr_shaped.glyphs
        );
        let mut ltr_faces: Vec<u16> = ltr_shaped.glyphs.iter().map(|glyph| glyph.face).collect();
        let mut runs_faces: Vec<u16> = runs_shaped.glyphs.iter().map(|glyph| glyph.face).collect();
        ltr_faces.sort_unstable();
        runs_faces.sort_unstable();
        assert_eq!(
            runs_faces, ltr_faces,
            "runs shaping must select the same faces as explicit-direction shaping"
        );

        let auto_layout = y901_ui::ProportionalEngine::new(&backend)
            .with_typography_geometry()
            .layout_shared(text, &style, 0.0);
        let ltr_layout = y901_ui::ProportionalEngine::new(&backend)
            .with_typography_geometry()
            .with_direction(TextDirection::Ltr)
            .layout_shared(text, &style, 0.0);
        assert_eq!(auto_layout.lines.len(), 1);
        assert_eq!(ltr_layout.lines.len(), 1);
        assert_eq!(auto_layout.lines[0].height, auto.natural_line_height());
        assert_eq!(auto_layout.lines[0].baseline, auto.ascent());
        assert_eq!(ltr_layout.lines[0].height, ltr.natural_line_height());
        assert_eq!(ltr_layout.lines[0].baseline, ltr.ascent());
        assert!(ltr_layout.lines[0].height > auto_layout.lines[0].height);
        assert!(ltr_layout.lines[0].baseline > auto_layout.lines[0].baseline);
        assert_eq!(
            ltr_layout.lines[0].height,
            ltr.ascent() + ltr.descent() + primary.line_gap(),
            "Typography height must use selected faces plus primary line gap"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn styled_multi_face_metrics_match_directional_runs_and_layout_geometry() {
        use crate::backend_font::{
            FaceSlot, FontCatalog, FontContext, FontSelectionRequest, VariationKey,
        };
        use y901_ui::{
            FontFallback, FontFamily, FontPolicy, FontStyle, FontWeight, TextDirection,
            TypographyStyle,
        };

        let mut latin = crate::test_fonts::latin();
        let mut cjk = crate::test_fonts::cjk();
        patch_hhea_line_gap(&mut latin, 410);
        patch_hhea_line_gap(&mut cjk, 900);
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let context = FontContext::with_policy(FontPolicy::new()).expect("font context");
        let mut builder = FontCatalog::builder(context.identity());
        for (family, bytes) in [("DejaVu Sans", latin), ("Noto Sans SC", cjk)] {
            let slot = Arc::new(
                FaceSlot::from_bytes(context.identity(), bytes, 0, VariationKey::empty())
                    .expect("fixture face slot"),
            );
            builder
                .add_face(
                    FontFamily::new(family),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    slot,
                )
                .expect("catalog face");
        }
        context
            .replace_catalog(builder.build())
            .expect("publish fixture catalog");
        let engine = crate::MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            15.0,
            cell,
        )
        .expect("context-backed engine");
        let backend =
            SoftBackend::new_with_font_context(128, 64, Box::new(engine), cell, None, context)
                .expect("styled soft backend");
        assert!(
            TextMetrics::styled_metrics_supported(&backend),
            "catalog-backed engine must enable styled per-call selection"
        );

        let style = TypographyStyle::new("DejaVu Sans")
            .with_size(15.0)
            .with_fallback(FontFallback::new([FontFamily::new("Noto Sans SC")]));
        let request = typography_font_request(&style);
        assert_eq!(
            request,
            FontSelectionRequest::new(
                FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                FontStyle::Normal,
            )
            .with_fallback(FontFallback::new([FontFamily::new("Noto Sans SC")]))
        );

        let primary = backend.font_metrics_styled(&style);
        let fallback = backend
            .font_engine()
            .font_metrics_for_face_styled(&request, 1, 15.0)
            .expect("styled fallback face metrics");
        assert!(fallback.ascent() > primary.ascent());
        assert!(fallback.descent() < primary.descent());
        assert_ne!(fallback.line_gap(), primary.line_gap());

        let latin_only =
            backend.line_font_metrics_directional_styled("Abc", &style, TextDirection::Auto);
        assert_eq!(
            latin_only, primary,
            "primary-only text must keep the primary face metrics"
        );

        let auto = backend.line_font_metrics_directional_styled("A中", &style, TextDirection::Auto);
        let ltr = backend.line_font_metrics_directional_styled("A中", &style, TextDirection::Ltr);
        for metrics in [auto, ltr] {
            assert_eq!(metrics.ascent(), primary.ascent().max(fallback.ascent()));
            assert_eq!(metrics.descent(), primary.descent().max(fallback.descent()));
            assert_eq!(
                metrics.line_gap(),
                primary.line_gap(),
                "styled multi-face line gap must remain the primary face's gap"
            );
            assert_eq!(metrics.units_per_em(), primary.units_per_em());
            assert_eq!(metrics.size_px(), 15.0);
            assert!(
                metrics.ascent() > primary.ascent(),
                "the CJK fallback face must raise the styled line ascent"
            );
        }

        let runs =
            y901_ui::BidiParagraph::new("A中", TextDirection::Ltr).runs_for_line(0.."A中".len());
        let runs_metrics = backend.line_font_metrics_with_runs_styled("A中", &style, &runs);
        assert_eq!(
            runs_metrics, ltr,
            "styled runs-aware metrics must match explicit-direction metrics"
        );

        let mut cache = y901_ui::TextLayoutCache::new();
        let layout = cache.layout_shared_typography(&backend, "A中", &style, 0.0);
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(
            layout.lines[0].height,
            ltr.natural_line_height(),
            "styled Typography line height must aggregate the selected faces"
        );
        assert_eq!(layout.lines[0].baseline, ltr.ascent());
    }

    /// 在内存中改写 fixture 的 `hhea.lineGap`，证明非零 line_gap 从 FaceSlot
    /// 一路进入 T1 Typography 行盒；不新增或修改 fixture 文件。
    fn patch_hhea_line_gap(bytes: &mut [u8], line_gap: i16) {
        let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        for index in 0..num_tables {
            let record = 12 + index * 16;
            if &bytes[record..record + 4] == b"hhea" {
                let offset =
                    u32::from_be_bytes(bytes[record + 8..record + 12].try_into().unwrap()) as usize;
                let gap = offset + 8;
                bytes[gap..gap + 2].copy_from_slice(&line_gap.to_be_bytes());
                return;
            }
        }
        panic!("fixture 缺少 hhea 表");
    }

    #[test]
    fn typography_geometry_consumes_primary_face_line_gap() {
        let mut font = crate::test_fonts::latin();
        patch_hhea_line_gap(&mut font, 410);
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine = crate::MyFontEngine::new(font, 15.0, Size::new(cw, ch)).expect("engine");
        let backend =
            SoftBackend::new_headless(64, 32, Box::new(engine), Size::new(cw, ch)).expect("soft");

        let metrics = backend.font_metrics(&TextStyle::default());
        let expected_gap = 410.0 * 15.0 / 2048.0;
        assert!(
            (metrics.line_gap() - expected_gap).abs() < 1e-4,
            "line_gap 必须来自 primary FaceSlot，实得 {}，期望 {expected_gap}",
            metrics.line_gap()
        );
        assert!(metrics.line_gap() > 0.0);
        assert_eq!(metrics.units_per_em(), 2048);

        let layout_engine = y901_ui::ProportionalEngine::new(&backend).with_typography_geometry();
        let layout = layout_engine.layout_shared("Hi", &TextStyle::default(), 0.0);
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(
            layout.lines[0].height,
            metrics.natural_line_height(),
            "T1 Typography 行盒高度必须包含 primary line gap"
        );
        assert_eq!(layout.lines[0].baseline, metrics.ascent());
    }

    struct LegacyMetricsEngine(crate::MyFontEngine);

    impl crate::font::FontEngine for LegacyMetricsEngine {
        fn glyph(&mut self, ch: char) -> Option<&crate::font::GlyphInfo> {
            self.0.glyph(ch)
        }
        fn cell_span(&self, ch: char) -> u32 {
            self.0.cell_span(ch)
        }
        fn atlas(&self) -> &[u8] {
            self.0.atlas()
        }
        fn atlas_size(&self) -> u32 {
            self.0.atlas_size()
        }
        fn take_dirty(&mut self) -> (bool, Vec<crate::font::DirtyRect>) {
            self.0.take_dirty()
        }
        fn begin_frame(&mut self) {
            self.0.begin_frame();
        }
        fn ascent(&self) -> f32 {
            self.0.ascent()
        }
        fn descent(&self) -> f32 {
            self.0.descent()
        }
        fn cell_width(&self) -> f32 {
            self.0.cell_width()
        }
        fn cell_height(&self) -> f32 {
            self.0.cell_height()
        }
        fn size_px(&self) -> f32 {
            self.0.size_px()
        }
    }

    #[test]
    fn legacy_engines_keep_the_zero_line_gap_compatibility_metrics() {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let inner = crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
            .expect("engine");
        let backend = SoftBackend::new_headless(
            64,
            32,
            Box::new(LegacyMetricsEngine(inner)),
            Size::new(cw, ch),
        )
        .expect("soft");
        let metrics = backend.font_metrics(&TextStyle::default());
        assert_eq!(metrics.line_gap(), 0.0);
        assert_eq!(metrics.units_per_em(), 0);
        assert_eq!(
            metrics.natural_line_height(),
            metrics.ascent() + metrics.descent(),
            "legacy 引擎必须保持零 line_gap 的既有行为"
        );
    }

    #[test]
    fn new_with_font_context_preserves_catalog_and_rejects_foreign_engine() {
        use crate::backend_font::{FaceSlot, FontCatalog, FontContext, VariationKey};
        use y901_ui::{FontFallback, FontFamily, FontPolicy, FontWeight};

        let (cw, ch) = crate::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let policy =
            FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Noto Sans SC")]));
        let context = FontContext::with_policy(policy).expect("font context");
        let mut builder = FontCatalog::builder(context.identity());
        let latin = Arc::new(
            FaceSlot::from_bytes(
                context.identity(),
                crate::test_fonts::latin(),
                0,
                VariationKey::empty(),
            )
            .expect("latin slot"),
        );
        let cjk = Arc::new(
            FaceSlot::from_bytes(
                context.identity(),
                crate::test_fonts::cjk(),
                0,
                VariationKey::empty(),
            )
            .expect("CJK slot"),
        );
        builder
            .add_face(
                FontFamily::new("DejaVu Sans"),
                FontWeight::NORMAL,
                y901_ui::FontStyle::Normal,
                Arc::clone(&latin),
            )
            .expect("latin entry");
        builder
            .add_face(
                FontFamily::new("Noto Sans SC"),
                FontWeight::NORMAL,
                y901_ui::FontStyle::Normal,
                Arc::clone(&cjk),
            )
            .expect("CJK entry");
        let revision = context
            .replace_catalog(builder.build())
            .expect("publish fixture catalog");
        let catalog = context.catalog();
        let identity = context.identity();

        let foreign_engine = crate::MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            y901_ui::FontStyle::Normal,
            15.0,
            cell,
        )
        .expect("foreign engine");
        let target_context = FontContext::new().expect("target context");
        let target_identity = target_context.identity();
        let error = SoftBackend::new_with_font_context(
            64,
            32,
            Box::new(foreign_engine),
            cell,
            None,
            target_context,
        )
        .err()
        .expect("foreign engine context must be rejected");
        assert!(error.contains("上下文不匹配"), "{error}");

        let engine = crate::MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            y901_ui::FontStyle::Normal,
            15.0,
            cell,
        )
        .expect("matching engine");
        let backend =
            SoftBackend::new_with_font_context(64, 32, Box::new(engine), cell, None, context)
                .expect("soft backend");
        assert_eq!(backend.font_context().identity(), identity);
        assert_ne!(identity, target_identity);
        assert_eq!(backend.font_context().revision(), revision);
        assert_eq!(backend.font_context().catalog(), catalog);
        assert_eq!(
            backend.font_engine().font_context_identity(),
            Some(identity)
        );
        assert_eq!(
            backend
                .font_engine()
                .resolve_cluster("中")
                .expect("CJK cluster")
                .render_face(),
            cjk.id()
        );
    }
}

#[cfg(test)]
mod clear_rects_tests {
    use y901_ui::{Color, Rect, RenderCtx, Size};

    fn soft() -> super::SoftBackend {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine = crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
            .expect("engine");
        super::SoftBackend::new_headless(64, 64, Box::new(engine), Size::new(cw, ch)).expect("soft")
    }

    /// 局部清屏只改给定矩形，且把裁剪/透明度栈当作新帧起点清空。
    ///
    /// 若不清栈，旧裁剪区会把 `clear_rects` 本身限制在一个 8×8 小方块里；
    /// 若保留旧透明度，随后画的全屏不透明色会被整体淡化。
    #[test]
    fn clears_requested_pixels_and_resets_frame_stacks() {
        let mut backend = soft();
        backend.clear();
        let clear_px = backend.pixel(0, 0).expect("clear pixel");
        let magenta = 0x00FF_00FF;
        backend.fill_rect(
            Rect::new(0.0, 0.0, 64.0, 64.0),
            Color::rgba(1.0, 0.0, 1.0, 1.0),
        );

        backend.push_clip(Rect::new(4.0, 4.0, 8.0, 8.0));
        backend.push_opacity(0.25);
        backend.clear_rects(&[Rect::new(0.0, 0.0, 32.0, 64.0)]);

        assert_eq!(
            backend.pixel(0, 0),
            Some(clear_px),
            "左半屏必须被清屏色覆盖（旧裁剪栈没有重置）"
        );
        assert_eq!(
            backend.pixel(20, 20),
            Some(clear_px),
            "清屏矩形内部必须是清屏色"
        );
        assert_eq!(
            backend.pixel(40, 0).map(|px| px & 0x00FF_FFFF),
            Some(magenta),
            "清屏矩形之外必须保持原像素"
        );

        // 旧透明度栈若还在，这一笔会变成 25% 绿色，而不是纯绿。
        backend.fill_rect(
            Rect::new(0.0, 0.0, 64.0, 64.0),
            Color::rgba(0.0, 1.0, 0.0, 1.0),
        );
        assert_eq!(
            backend.pixel(40, 40).map(|px| px & 0x00FF_FFFF),
            Some(0x0000_FF00),
            "清屏必须重置透明度栈"
        );
    }

    /// 越界矩形按视口裁剪，边界向外取整，不触碰视口外（也不越界写缓冲）。
    #[test]
    fn clips_out_of_bounds_rect_to_viewport() {
        let mut backend = soft();
        backend.clear();
        let clear_px = backend.pixel(0, 0).expect("clear pixel");
        backend.fill_rect(
            Rect::new(0.0, 0.0, 64.0, 64.0),
            Color::rgba(1.0, 0.0, 1.0, 1.0),
        );

        backend.clear_rects(&[Rect::new(-10.0, -10.0, 20.0, 20.0)]);
        assert_eq!(backend.pixel(0, 0), Some(clear_px));
        assert_eq!(backend.pixel(9, 9), Some(clear_px));
        assert_eq!(
            backend.pixel(10, 5).map(|px| px & 0x00FF_FFFF),
            Some(0x00FF_00FF),
            "矩形右边界外不应被清"
        );
        assert_eq!(
            backend.pixel(5, 10).map(|px| px & 0x00FF_FFFF),
            Some(0x00FF_00FF),
            "矩形下边界外不应被清"
        );
    }

    #[test]
    fn non_finite_clear_rects_are_skipped_without_clearing_the_viewport() {
        let mut backend = soft();
        backend.clear();
        let clear_px = backend.pixel(0, 0).expect("clear pixel");
        let magenta = 0x00FF_00FF;
        backend.fill_rect(
            Rect::new(0.0, 0.0, 64.0, 64.0),
            Color::rgba(1.0, 0.0, 1.0, 1.0),
        );
        let painted_hash = backend.frame_hash();

        backend.clear_rects(&[
            Rect::new(f32::NAN, 0.0, 64.0, 64.0),
            Rect::new(0.0, 0.0, f32::INFINITY, 64.0),
            Rect::new(0.0, 0.0, 32.0, f32::NAN),
            Rect::new(f32::NEG_INFINITY, 0.0, 64.0, 64.0),
        ]);
        assert_eq!(
            backend.frame_hash(),
            painted_hash,
            "全为非法矩形的清屏不得改动任何像素"
        );
        assert_eq!(
            backend.pixel(0, 0).map(|px| px & 0x00FF_FFFF),
            Some(magenta)
        );
        assert_eq!(
            backend.pixel(63, 63).map(|px| px & 0x00FF_FFFF),
            Some(magenta)
        );

        backend.clear_rects(&[
            Rect::new(f32::NAN, 0.0, 64.0, 64.0),
            Rect::new(f32::NEG_INFINITY, 0.0, f32::INFINITY, f32::INFINITY),
            Rect::new(0.0, 0.0, 32.0, f32::NAN),
        ]);
        assert_eq!(
            backend.frame_hash(),
            painted_hash,
            "与合法矩形混排的非法矩形也必须逐项 fail closed"
        );

        backend.clear_rects(&[
            Rect::new(f32::NAN, 0.0, 64.0, 64.0),
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Rect::new(0.0, 0.0, f32::INFINITY, 64.0),
        ]);
        assert_eq!(backend.pixel(8, 8), Some(clear_px));
        assert_eq!(backend.pixel(23, 23), Some(clear_px));
        assert_eq!(
            backend.pixel(7, 8).map(|px| px & 0x00FF_FFFF),
            Some(magenta)
        );
        assert_eq!(
            backend.pixel(24, 8).map(|px| px & 0x00FF_FFFF),
            Some(magenta)
        );

        let mut expected = soft();
        expected.clear();
        expected.fill_rect(
            Rect::new(0.0, 0.0, 64.0, 64.0),
            Color::rgba(1.0, 0.0, 1.0, 1.0),
        );
        expected.clear_rects(&[Rect::new(8.0, 8.0, 16.0, 16.0)]);
        assert_eq!(backend.pixels(), expected.pixels());
        assert_eq!(backend.frame_hash(), expected.frame_hash());
    }
}

#[cfg(test)]
mod render_contract_tests {
    use y901_ui::image::ImageStyle;
    use y901_ui::{Color, Pos, Rect, RenderCtx, Size, TextStyle};

    use super::{BlendMode, SoftBackend, MAX_LAYER_DEPTH};

    const BLACK: u32 = 0xFF00_0000;
    const WHITE: u32 = 0xFFFF_FFFF;
    const RED: u32 = 0xFFFF_0000;
    const GREEN: u32 = 0xFF00_FF00;
    const BLUE: u32 = 0xFF00_00FF;

    fn backend(width: u32, height: u32) -> SoftBackend {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine = crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
            .expect("fixture latin font");
        SoftBackend::new_headless(width, height, Box::new(engine), Size::new(cw, ch))
            .expect("headless soft backend")
    }

    fn black_background(width: u32, height: u32) -> SoftBackend {
        let mut backend = backend(width, height);
        backend.clear();
        backend.fill_rect(
            Rect::new(0.0, 0.0, width as f32, height as f32),
            Color::rgb(0.0, 0.0, 0.0),
        );
        backend
    }

    #[test]
    fn clip_chain_intersects_and_pops_lifo() {
        let mut backend = black_background(16, 16);
        backend.push_clip(Rect::new(2.0, 2.0, 8.0, 8.0));
        backend.push_clip(Rect::new(6.0, 4.0, 8.0, 8.0));
        backend.fill_rect(Rect::new(0.0, 0.0, 16.0, 16.0), Color::rgb(1.0, 0.0, 0.0));

        assert_eq!(backend.pixel(6, 4), Some(RED));
        assert_eq!(backend.pixel(9, 7), Some(RED));
        assert_eq!(backend.pixel(5, 4), Some(BLACK));
        assert_eq!(backend.pixel(10, 4), Some(BLACK));
        assert_eq!(backend.pixel(6, 10), Some(BLACK));
        assert_eq!(backend.pixel(6, 3), Some(BLACK));

        backend.pop_clip();
        backend.fill_rect(Rect::new(0.0, 0.0, 16.0, 16.0), Color::rgb(0.0, 1.0, 0.0));
        assert_eq!(backend.pixel(2, 2), Some(GREEN));
        assert_eq!(backend.pixel(5, 4), Some(GREEN));
        assert_eq!(backend.pixel(10, 2), Some(BLACK));
    }

    #[test]
    fn legacy_scaled_text_decorations_follow_the_scaled_cell_height() {
        let bg = Color::rgb(0.2, 0.4, 0.6);
        let plain = TextStyle::fg(Color::WHITE).with_bg(bg);
        let decorated = TextStyle::fg(Color::WHITE)
            .with_bg(bg)
            .underline()
            .strike_through();
        let render = |style: &TextStyle| {
            let mut backend = black_background(48, 64);
            backend.push_transform(Pos::new(0.0, 0.0), 2.0);
            backend.draw_text(Pos::new(2.0, 2.0), "a", style);
            backend.pop_transform();
            backend
        };
        let plain = render(&plain);
        let decorated = render(&decorated);

        let mut changed_rows = Vec::new();
        for y in 0..decorated.height() {
            let row_start = y as usize * decorated.width() as usize * 4;
            let row_end = row_start + decorated.width() as usize * 4;
            if decorated.pixels()[row_start..row_end] != plain.pixels()[row_start..row_end] {
                changed_rows.push(y);
            }
        }
        assert_eq!(
            changed_rows,
            vec![20, 21, 30, 31],
            "2× 变换下删除线应位于 y=20..22，下划线应位于 y=30..32"
        );
    }

    #[test]
    fn non_finite_rects_clips_and_opacity_fail_closed() {
        let mut backend = black_background(16, 16);
        backend.fill_rect(
            Rect::new(f32::NAN, 0.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
        );
        backend.fill_rect(
            Rect::new(0.0, 0.0, f32::INFINITY, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
        );
        assert_eq!(backend.pixel(0, 0), Some(BLACK), "NaN/无穷矩形不得落墨");

        backend.push_clip(Rect::new(f32::NAN, 0.0, 8.0, 8.0));
        backend.fill_rect(Rect::new(0.0, 0.0, 16.0, 16.0), Color::rgb(0.0, 1.0, 0.0));
        assert_eq!(backend.pixel(0, 0), Some(BLACK), "NaN 裁剪必须为空裁剪");
        backend.pop_clip();

        backend.push_opacity(f32::NAN);
        backend.fill_rect(Rect::new(0.0, 0.0, 16.0, 16.0), Color::rgb(1.0, 1.0, 1.0));
        assert_eq!(
            backend.pixel(0, 0),
            Some(BLACK),
            "NaN 透明度必须 fail closed 为 0"
        );
        backend.pop_opacity();

        backend.fill_rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::rgb(1.0, 0.0, 0.0));
        assert_eq!(backend.pixel(0, 0), Some(RED), "弹栈后必须恢复正常绘制");
    }

    #[test]
    fn transforms_scale_about_origin_while_clip_stays_device_space() {
        let mut backend = black_background(24, 24);
        backend.push_transform(Pos::new(8.0, 8.0), 2.0);
        backend.fill_rect(Rect::new(6.0, 7.0, 2.0, 2.0), Color::rgb(1.0, 0.0, 0.0));
        backend.pop_transform();
        assert_eq!(backend.pixel(4, 6), Some(RED));
        assert_eq!(backend.pixel(7, 9), Some(RED));
        assert_eq!(backend.pixel(3, 6), Some(BLACK));
        assert_eq!(backend.pixel(8, 6), Some(BLACK));
        assert_eq!(backend.pixel(4, 10), Some(BLACK));

        let mut clipped = black_background(24, 24);
        clipped.push_transform(Pos::new(0.0, 0.0), 2.0);
        clipped.push_clip(Rect::new(0.0, 0.0, 4.0, 4.0));
        clipped.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::rgb(0.0, 1.0, 0.0));
        assert_eq!(clipped.pixel(3, 3), Some(GREEN));
        assert_eq!(
            clipped.pixel(4, 4),
            Some(BLACK),
            "clip 是设备像素坐标，不跟随 transform 缩放"
        );
    }

    #[test]
    fn strokes_clamp_to_one_pixel_and_reject_invalid_widths() {
        let mut backend = black_background(16, 16);
        backend.stroke_rect(
            Rect::new(2.0, 2.0, 8.0, 6.0),
            Color::rgb(1.0, 0.0, 0.0),
            0.25,
        );
        assert_eq!(backend.pixel(2, 2), Some(RED));
        assert_eq!(backend.pixel(9, 2), Some(RED));
        assert_eq!(backend.pixel(2, 7), Some(RED));
        assert_eq!(backend.pixel(9, 7), Some(RED));
        assert_eq!(backend.pixel(3, 3), Some(BLACK));
        assert_eq!(backend.pixel(8, 6), Some(BLACK));

        backend.stroke_rect(Rect::new(10.0, 2.0, 4.0, 4.0), Color::WHITE, f32::NAN);
        backend.stroke_rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::WHITE, 0.0);
        backend.stroke_rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::WHITE, -1.0);
        assert_eq!(backend.pixel(10, 2), Some(BLACK));
        assert_eq!(backend.pixel(0, 0), Some(BLACK));
    }

    #[test]
    fn translucent_stroke_corners_are_composited_once() {
        let mut backend = black_background(16, 16);
        let stroke = Color::rgba(1.0, 1.0, 1.0, 0.5);
        backend.stroke_rect(Rect::new(2.0, 2.0, 8.0, 8.0), stroke, 2.0);
        let edge = backend.pixel(6, 2).expect("top edge within viewport");
        let corner = backend.pixel(3, 3).expect("corner within viewport");
        assert_eq!(
            corner, edge,
            "corner must not composite the translucent stroke twice"
        );
        assert_eq!(corner, 0xFF80_8080);
        assert_eq!(backend.pixel(5, 5), Some(BLACK));

        let mut oversized = black_background(8, 8);
        oversized.stroke_rect(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgba(1.0, 1.0, 1.0, 0.5),
            20.0,
        );
        assert_eq!(oversized.pixel(0, 0), Some(0xFF80_8080));
        assert_eq!(oversized.pixel(7, 7), Some(0xFF80_8080));
        assert_eq!(oversized.pixel(4, 4), Some(0xFF80_8080));
    }

    #[test]
    fn straight_alpha_and_nested_opacity_match_hand_computed_pixels() {
        let mut translucent = backend(8, 8);
        translucent.fill_rect(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgba(1.0, 0.0, 0.0, 0.5),
        );
        assert_eq!(translucent.pixel(0, 0), Some(0x80FF_0000));
        translucent.fill_rect(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgba(0.0, 0.0, 1.0, 0.5),
        );
        assert_eq!(translucent.pixel(0, 0), Some(0xC055_00AA));

        let mut nested = black_background(8, 8);
        nested.push_opacity(0.5);
        nested.push_opacity(0.5);
        nested.fill_rect(Rect::new(0.0, 0.0, 8.0, 8.0), Color::rgb(1.0, 1.0, 1.0));
        assert_eq!(nested.pixel(0, 0), Some(0xFF40_4040));
    }

    #[test]
    fn clipped_gradient_keeps_original_basis_and_round_fill_uses_sdf() {
        let mut gradient = black_background(16, 8);
        gradient.push_clip(Rect::new(4.0, 0.0, 4.0, 4.0));
        gradient.fill_gradient_rect_dir(
            Rect::new(0.0, 0.0, 8.0, 4.0),
            Color::rgb(0.0, 0.0, 0.0),
            Color::rgb(1.0, 1.0, 1.0),
            (1.0, 0.0),
        );
        assert_eq!(
            gradient.pixel(4, 0),
            Some(0xFF8F_8F8F),
            "裁剪后 t 仍按原 8px 宽归一化，而不是按可见 4px 重算"
        );
        assert_eq!(gradient.pixel(7, 0), Some(0xFFEF_EFEF));
        assert_eq!(gradient.pixel(3, 0), Some(BLACK));
        assert_eq!(gradient.pixel(4, 4), Some(BLACK));

        let mut rounded = black_background(8, 8);
        rounded.fill_gradient_round_rect(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgb(0.0, 0.0, 0.0),
            Color::rgb(1.0, 1.0, 1.0),
            (1.0, 0.0),
            4.0,
        );
        assert_eq!(rounded.pixel(0, 0), Some(BLACK));
        assert_eq!(rounded.pixel(4, 4), Some(0xFF8F_8F8F));
        assert_ne!(
            rounded.pixel(4, 0),
            Some(BLACK),
            "圆角边界必须保留抗锯齿覆盖率"
        );

        let mut solid = black_background(8, 8);
        solid.fill_round_rect(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgb(1.0, 0.0, 0.0),
            4.0,
        );
        assert_eq!(solid.pixel(4, 4), Some(RED));
        assert_eq!(solid.pixel(0, 0), Some(BLACK));
    }

    #[test]
    fn radial_gradient_matches_pixel_centers_and_preserves_clipped_basis() {
        let mut radial = black_background(24, 24);
        radial.fill_radial_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            8.0,
        );
        assert_eq!(radial.pixel(12, 12), Some(RED), "圆心必须是 from 色");
        assert_eq!(
            radial.pixel(16, 12),
            Some(0xFF80_0080),
            "半径中点 t=0.5 必须精确插值"
        );
        assert_eq!(
            radial.pixel(19, 12),
            Some(0xFF20_00DF),
            "t=7/8 必须逐像素插值，而不是分档近似"
        );
        assert_eq!(radial.pixel(4, 4), Some(BLUE), "超过半径必须钳到 to");
        assert_eq!(radial.pixel(0, 0), Some(BLACK), "rect 外不得绘制");

        let mut clipped = black_background(24, 24);
        clipped.push_clip(Rect::new(8.0, 4.0, 8.0, 16.0));
        clipped.fill_radial_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            8.0,
        );
        assert_eq!(
            clipped.pixel(8, 12),
            Some(0xFF80_0080),
            "裁剪后 t 仍以原圆心/半径计算，不能按可见半区重定基"
        );
        assert_eq!(clipped.pixel(15, 12), Some(0xFF9F_0060));
        assert_eq!(clipped.pixel(7, 12), Some(BLACK));

        let mut scaled = black_background(24, 24);
        scaled.push_transform(Pos::new(0.0, 0.0), 2.0);
        scaled.push_opacity(0.5);
        scaled.fill_radial_gradient(
            Rect::new(2.0, 2.0, 8.0, 8.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (6.25, 6.25),
            4.0,
        );
        assert_eq!(
            scaled.pixel(12, 12),
            Some(0xFF80_0000),
            "圆心、半径和透明度必须一起随变换缩放"
        );
        assert_eq!(scaled.pixel(16, 12), Some(0xFF40_0040));
    }

    #[test]
    fn conical_gradient_is_clockwise_wraps_and_preserves_clipped_basis() {
        let mut conical = black_background(24, 24);
        conical.fill_conical_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            0.0,
        );
        assert_eq!(conical.pixel(12, 12), Some(RED), "圆心定义为 t=0");
        assert_eq!(conical.pixel(16, 12), Some(RED), "+x 方向为起点");
        assert_eq!(
            conical.pixel(12, 16),
            Some(0xFFBF_0040),
            "+y（视觉顺时针 90°）必须是 t=0.25"
        );
        assert_eq!(conical.pixel(8, 12), Some(0xFF80_0080), "180° 必须是 t=0.5");
        assert_eq!(
            conical.pixel(12, 8),
            Some(0xFF40_00BF),
            "270° 必须是 t=0.75"
        );
        assert_eq!(conical.pixel(0, 0), Some(BLACK));

        let mut rotated = black_background(24, 24);
        rotated.fill_conical_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            std::f32::consts::FRAC_PI_2,
        );
        assert_eq!(
            rotated.pixel(16, 12),
            Some(0xFF40_00BF),
            "start_angle=π/2 必须把起点旋转到 +y"
        );

        let mut clipped = black_background(24, 24);
        clipped.push_clip(Rect::new(12.0, 4.0, 8.0, 16.0));
        clipped.fill_conical_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            0.0,
        );
        assert_eq!(
            clipped.pixel(16, 12),
            Some(RED),
            "裁剪后角度仍相对原始圆心计算"
        );
        assert_eq!(clipped.pixel(11, 12), Some(BLACK));

        let mut scaled = black_background(24, 24);
        scaled.push_transform(Pos::new(0.0, 0.0), 2.0);
        scaled.push_opacity(0.5);
        scaled.fill_conical_gradient(
            Rect::new(2.0, 2.0, 8.0, 8.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (6.25, 6.25),
            0.0,
        );
        assert_eq!(scaled.pixel(16, 12), Some(0xFF80_0000));
        assert_eq!(scaled.pixel(12, 16), Some(0xFF60_0020));
    }

    #[test]
    fn radial_and_conical_gradients_reject_invalid_inputs() {
        let mut backend = black_background(16, 16);
        let before = backend.frame_hash();
        let red = Color::rgb(1.0, 0.0, 0.0);
        let blue = Color::rgb(0.0, 0.0, 1.0);
        backend.fill_radial_gradient(Rect::new(0.0, 0.0, 8.0, 8.0), red, blue, (4.0, 4.0), 0.0);
        backend.fill_radial_gradient(Rect::new(0.0, 0.0, 8.0, 8.0), red, blue, (4.0, 4.0), -2.0);
        backend.fill_radial_gradient(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            red,
            blue,
            (f32::NAN, 4.0),
            4.0,
        );
        backend.fill_radial_gradient(
            Rect::new(f32::NAN, 0.0, 8.0, 8.0),
            red,
            blue,
            (4.0, 4.0),
            4.0,
        );
        backend.fill_radial_gradient(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            red,
            Color::rgba(0.0, 0.0, f32::INFINITY, 1.0),
            (4.0, 4.0),
            4.0,
        );
        backend.fill_conical_gradient(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            red,
            blue,
            (4.0, 4.0),
            f32::NAN,
        );
        backend.fill_conical_gradient(Rect::new(0.0, 0.0, 0.0, 8.0), red, blue, (4.0, 4.0), 0.0);
        backend.fill_conical_gradient(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            red,
            blue,
            (4.0, f32::INFINITY),
            0.0,
        );
        assert_eq!(backend.frame_hash(), before);
    }

    #[test]
    fn shadow_falloff_matches_hand_computed_linear_profile() {
        let mut backend = black_background(32, 32);
        backend.fill_shadow(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            4.0,
        );

        // 左边界 x=8 在 y=16 处是直边；blur=4 → 总带宽 8，覆盖率从边界
        // 0.5 线性衰减到外 4px 的 0、内 4px 的 1。像素中心为 x+0.5。
        assert_eq!(backend.pixel(12, 16), Some(WHITE));
        assert_eq!(backend.pixel(11, 16), Some(0xFFEF_EFEF));
        assert_eq!(backend.pixel(10, 16), Some(0xFFCF_CFCF));
        assert_eq!(backend.pixel(9, 16), Some(0xFFAF_AFAF));
        assert_eq!(backend.pixel(8, 16), Some(0xFF8F_8F8F));
        assert_eq!(backend.pixel(7, 16), Some(0xFF70_7070));
        assert_eq!(backend.pixel(6, 16), Some(0xFF50_5050));
        assert_eq!(backend.pixel(5, 16), Some(0xFF30_3030));
        assert_eq!(backend.pixel(4, 16), Some(0xFF10_1010));
        assert_eq!(backend.pixel(3, 16), Some(BLACK));

        // (7,7) 同时受 x/y 圆角距离影响，必须明显低于同 inset 的直边像素，
        // 防止实现把阴影误算成轴对齐矩形。
        assert_eq!(backend.pixel(7, 7), Some(0xFF34_3434));
    }

    #[test]
    fn shadow_offset_and_transform_scale_geometry() {
        let mut offset = black_background(32, 32);
        offset.fill_shadow(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (4.0, 0.0),
            2.0,
        );
        assert_eq!(offset.pixel(11, 16), Some(0xFF60_6060));
        assert_eq!(offset.pixel(10, 16), Some(0xFF20_2020));
        assert_eq!(offset.pixel(9, 16), Some(BLACK));
        assert_eq!(offset.pixel(8, 16), Some(BLACK));

        let mut scaled = black_background(32, 32);
        scaled.push_transform(Pos::new(0.0, 0.0), 2.0);
        scaled.fill_shadow(
            Rect::new(4.0, 4.0, 4.0, 4.0),
            Color::WHITE,
            1.0,
            (1.0, 0.0),
            2.0,
        );
        // rect→[8,8,8,8]；offset→2；shape 左边界 x=10；blur→4（softness 8）。
        assert_eq!(scaled.pixel(8, 12), Some(0xFF50_5050));
        assert_eq!(scaled.pixel(7, 12), Some(0xFF30_3030));
        assert_eq!(scaled.pixel(6, 12), Some(0xFF10_1010));
        assert_eq!(scaled.pixel(5, 12), Some(BLACK));
    }

    #[test]
    fn shadow_spread_expands_shape_and_scales_under_transform() {
        let mut backend = black_background(32, 32);
        backend.fill_shadow_with_spread(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            4.0,
            4.0,
        );
        // 原形状四边外扩 4px、半径 4→8：左边界由 x=8 移到 x=4。
        assert_eq!(backend.pixel(3, 16), Some(0xFF70_7070));
        assert_eq!(backend.pixel(4, 16), Some(0xFF8F_8F8F));
        assert_eq!(backend.pixel(2, 16), Some(0xFF50_5050));
        assert_eq!(backend.pixel(1, 16), Some(0xFF30_3030));
        assert_eq!(backend.pixel(0, 16), Some(0xFF10_1010));

        let mut collapsed = black_background(32, 32);
        collapsed.fill_shadow_with_spread(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            4.0,
            -8.0,
        );
        assert_eq!(collapsed.pixel(16, 16), Some(BLACK));

        let mut scaled = black_background(32, 32);
        scaled.push_transform(Pos::new(0.0, 0.0), 2.0);
        scaled.fill_shadow_with_spread(
            Rect::new(4.0, 4.0, 4.0, 4.0),
            Color::WHITE,
            1.0,
            (1.0, 0.0),
            2.0,
            1.0,
        );
        // rect→[8,8,8,8]；offset→2；spread→2；扩展形状左边界 x=8。
        assert_eq!(scaled.pixel(7, 12), Some(0xFF70_7070));
        assert_eq!(scaled.pixel(8, 12), Some(0xFF8F_8F8F));
    }

    #[test]
    fn shadow_clip_preserves_original_sdf_shape_and_rejects_invalid() {
        let mut backend = black_background(32, 32);
        backend.push_clip(Rect::new(10.0, 10.0, 4.0, 4.0));
        backend.fill_shadow(
            Rect::new(10.0, 10.0, 20.0, 20.0),
            Color::WHITE,
            8.0,
            (0.0, 0.0),
            2.0,
        );
        // (10,10) 在原始圆角之外（d≈2.61 > blur 2），覆盖率应为 0。
        // 若错误地把 SDF 重定基到 4×4 裁剪矩形，会被裁成新的圆角并产生明显覆盖。
        assert_eq!(backend.pixel(10, 10), Some(BLACK));
        assert_eq!(backend.pixel(14, 10), Some(BLACK));
        assert_eq!(backend.pixel(10, 14), Some(BLACK));

        let mut invalid = black_background(16, 16);
        let before = invalid.frame_hash();
        invalid.fill_shadow(
            Rect::new(f32::NAN, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
        );
        invalid.fill_shadow(
            Rect::new(0.0, 0.0, 0.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
        );
        invalid.fill_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgba(0.0, 0.0, 0.0, 0.0),
            2.0,
            (0.0, 0.0),
            2.0,
        );
        invalid.fill_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            f32::NAN,
            (0.0, 0.0),
            2.0,
        );
        invalid.fill_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (f32::INFINITY, 0.0),
            2.0,
        );
        invalid.fill_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            -1.0,
        );
        invalid.fill_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            f32::NAN,
        );
        invalid.fill_shadow_with_spread(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
            f32::NAN,
        );
        invalid.fill_shadow_with_spread(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
            -4.0,
        );
        assert_eq!(invalid.frame_hash(), before);
    }

    #[test]
    fn inner_shadow_falloff_matches_hand_computed_linear_profile() {
        let mut backend = black_background(32, 32);
        backend.fill_inner_shadow(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            4.0,
        );

        // 左边界 x=8 在 y=16 处是直边；blur=4 → softness=8。像素中心从边界
        // 向内 0.5px 起，覆盖率按 0.5 + d/8 线性衰减到 4px 处归零。
        assert_eq!(backend.pixel(8, 16), Some(0xFF70_7070));
        assert_eq!(backend.pixel(9, 16), Some(0xFF50_5050));
        assert_eq!(backend.pixel(10, 16), Some(0xFF30_3030));
        assert_eq!(backend.pixel(11, 16), Some(0xFF10_1010));
        assert_eq!(backend.pixel(12, 16), Some(BLACK));
        // 圆角内收：角点像素应被原形状 SDF 裁剪为 0，而非按轴对齐矩形铺满。
        assert_eq!(backend.pixel(8, 8), Some(BLACK));
        // 形状外像素不产生任何覆盖。
        assert_eq!(backend.pixel(7, 16), Some(BLACK));
    }

    #[test]
    fn inner_shadow_offset_clip_and_transform_scale_geometry() {
        let mut offset = black_background(32, 32);
        offset.fill_inner_shadow(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (4.0, 0.0),
            2.0,
        );
        // 平移 (+4,0) 后，左边界内侧 4px 完全落在平移形状之外；经过平移形状
        // 左边界后按 softness=4 线性衰减。y=16 处为直边。
        assert_eq!(offset.pixel(8, 16), Some(WHITE));
        assert_eq!(offset.pixel(9, 16), Some(WHITE));
        assert_eq!(offset.pixel(10, 16), Some(0xFFDF_DFDF));
        assert_eq!(offset.pixel(11, 16), Some(0xFF9F_9F9F));
        assert_eq!(offset.pixel(12, 16), Some(0xFF60_6060));
        assert_eq!(offset.pixel(13, 16), Some(0xFF20_2020));
        assert_eq!(offset.pixel(14, 16), Some(BLACK));

        let mut clipped = black_background(48, 48);
        clipped.push_clip(Rect::new(16.0, 16.0, 8.0, 8.0));
        clipped.fill_inner_shadow(
            Rect::new(8.0, 8.0, 32.0, 32.0),
            Color::WHITE,
            8.0,
            (0.0, 0.0),
            4.0,
        );
        // 裁剪只限制可见区域；像素 (16,20) 距离原形状边界约 8px，已超出
        // blur 衰减范围，必须保持为 0。若错误地把 SDF 重定基到 8×8 裁剪矩形，
        // 该点会被当成本地边界而出现明显覆盖。
        assert_eq!(clipped.pixel(16, 20), Some(BLACK));
        assert_eq!(clipped.pixel(15, 20), Some(BLACK));
        assert_eq!(clipped.pixel(23, 20), Some(BLACK));

        let mut scaled = black_background(24, 24);
        scaled.push_transform(Pos::new(0.0, 0.0), 2.0);
        scaled.push_opacity(0.5);
        scaled.fill_inner_shadow(
            Rect::new(4.0, 4.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (2.0, 0.0),
            2.0,
        );
        // rect→[8,8,16,16]；offset→4；radius→4；blur→4（softness 8）；
        // 透明度 0.5 在最终像素上相乘。
        assert_eq!(scaled.pixel(8, 12), Some(0xFF78_7878));
        assert_eq!(scaled.pixel(12, 12), Some(0xFF38_3838));
    }

    #[test]
    fn inner_shadow_spread_shrinks_the_hole_but_keeps_original_clip() {
        let mut backend = black_background(32, 32);
        backend.fill_inner_shadow_with_spread(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            4.0,
            4.0,
        );
        // 未阴影孔洞由 16×16 缩为 8×8（[12,12,8,8]），左边界移到 x=12。
        assert_eq!(backend.pixel(8, 16), Some(0xFFEF_EFEF));
        assert_eq!(backend.pixel(9, 16), Some(0xFFCF_CFCF));
        assert_eq!(backend.pixel(10, 16), Some(0xFFAF_AFAF));
        assert_eq!(backend.pixel(11, 16), Some(0xFF8F_8F8F));
        assert_eq!(backend.pixel(12, 16), Some(0xFF70_7070));
        assert_eq!(backend.pixel(8, 8), Some(BLACK));
        assert_eq!(backend.pixel(7, 16), Some(BLACK));

        let mut closed = black_background(32, 32);
        closed.fill_inner_shadow_with_spread(
            Rect::new(8.0, 8.0, 16.0, 16.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            4.0,
            8.0,
        );
        // spread=8 把孔洞完全收空：原形状内部为纯投影，外部圆角仍被裁剪。
        assert_eq!(closed.pixel(8, 16), Some(WHITE));
        assert_eq!(closed.pixel(15, 15), Some(WHITE));
        assert_eq!(closed.pixel(8, 8), Some(BLACK));
        assert_eq!(closed.pixel(7, 16), Some(BLACK));
    }

    #[test]
    fn inner_shadow_rejects_invalid_inputs() {
        let mut backend = black_background(16, 16);
        let before = backend.frame_hash();
        backend.fill_inner_shadow(
            Rect::new(f32::NAN, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 0.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::rgba(0.0, 0.0, 0.0, 0.0),
            2.0,
            (0.0, 0.0),
            2.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            f32::NAN,
            (0.0, 0.0),
            2.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (f32::INFINITY, 0.0),
            2.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            -1.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            f32::NAN,
        );
        backend.fill_inner_shadow_with_spread(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
            f32::INFINITY,
        );
        assert_eq!(backend.frame_hash(), before);
    }

    #[test]
    fn images_preserve_texels_and_apply_tint_and_clip() {
        let mut backend = black_background(8, 4);
        let texels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let texture = backend.upload_texture(2, 2, &texels);
        assert!(texture.is_valid());
        backend.draw_image(
            Rect::new(0.0, 0.0, 2.0, 2.0),
            texture,
            ImageStyle::default(),
        );
        assert_eq!(backend.pixel(0, 0), Some(RED));
        assert_eq!(backend.pixel(1, 0), Some(GREEN));
        assert_eq!(backend.pixel(0, 1), Some(BLUE));
        assert_eq!(backend.pixel(1, 1), Some(WHITE));

        backend.draw_image(
            Rect::new(2.0, 0.0, 2.0, 2.0),
            texture,
            ImageStyle {
                tint: Some(Color::rgb(1.0, 0.0, 0.0)),
                ..ImageStyle::default()
            },
        );
        assert_eq!(backend.pixel(2, 0), Some(RED));
        assert_eq!(backend.pixel(3, 0), Some(BLACK));
        assert_eq!(backend.pixel(2, 1), Some(BLACK));
        assert_eq!(backend.pixel(3, 1), Some(RED));

        backend.draw_image(
            Rect::new(4.0, 0.0, 2.0, 2.0),
            texture,
            ImageStyle {
                clip: Some(Rect::new(4.0, 0.0, 1.0, 1.0)),
                ..ImageStyle::default()
            },
        );
        assert_eq!(backend.pixel(4, 0), Some(RED));
        assert_eq!(backend.pixel(5, 0), Some(BLACK));
        assert_eq!(backend.pixel(4, 1), Some(BLACK));

        assert!(!backend.upload_texture(0, 1, &[]).is_valid());
        assert!(!backend
            .upload_texture(u32::MAX, u32::MAX, &[0; 4])
            .is_valid());
    }

    #[test]
    fn image_mips_match_gpu_chain_and_downsample_each_channel() {
        let mut texels = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let color = match (x < 2, y < 2) {
                    (true, true) => [255, 0, 0, 255],
                    (false, true) => [0, 255, 0, 255],
                    (true, false) => [0, 0, 255, 255],
                    (false, false) => [255, 255, 255, 255],
                };
                let index = (y * 4 + x) * 4;
                texels[index..index + 4].copy_from_slice(&color);
            }
        }

        let mut backend = black_background(8, 4);
        let texture = backend.upload_texture(4, 4, &texels);
        assert!(texture.is_valid());
        let levels = backend.mips.get(&texture).expect("4×4 图片应有 mip 链");
        assert_eq!(
            levels
                .iter()
                .map(|level| (level.width, level.height))
                .collect::<Vec<_>>(),
            vec![(2, 2), (1, 1)]
        );
        assert_eq!(
            levels[0].rgba,
            [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]
        );
        assert_eq!(levels[1].rgba, vec![128, 128, 128, 255]);

        backend.draw_image(
            Rect::new(0.0, 0.0, 2.0, 2.0),
            texture,
            ImageStyle::default(),
        );
        assert_eq!(backend.pixel(0, 0), Some(RED));
        assert_eq!(backend.pixel(1, 0), Some(GREEN));
        assert_eq!(backend.pixel(0, 1), Some(BLUE));
        assert_eq!(backend.pixel(1, 1), Some(WHITE));

        backend.draw_image(
            Rect::new(4.0, 0.0, 1.0, 1.0),
            texture,
            ImageStyle::default(),
        );
        assert_eq!(
            backend.pixel(4, 0),
            Some(0xFF80_8080),
            "1/4 缩放必须采样与 GPU 上传相同的 1×1 末级"
        );
    }

    #[test]
    fn begin_frame_resets_stacks_and_discards_font_dirty() {
        let mut backend = black_background(32, 32);
        backend.push_clip(Rect::new(0.0, 0.0, 2.0, 2.0));
        backend.push_transform(Pos::new(0.0, 0.0), 0.5);
        backend.push_opacity(0.25);
        let style = TextStyle::fg(Color::WHITE).size(16.0);
        let width = backend.draw_text(Pos::new(2.0, 2.0), "A", &style);
        assert!(width > 0.0);
        assert!(backend.font_pending_dirty() > 0, "首次光栅化应产生图集脏区");

        RenderCtx::begin_frame(&mut backend);
        assert_eq!(backend.font_frame(), 1);
        assert_eq!(backend.font_pending_dirty(), 0);
        backend.fill_rect(Rect::new(0.0, 0.0, 32.0, 32.0), Color::rgb(1.0, 1.0, 1.0));
        assert_eq!(backend.pixel(0, 0), Some(WHITE));
        assert_eq!(backend.pixel(31, 31), Some(WHITE));
    }

    #[test]
    fn text_rasterization_is_deterministic_and_respects_clip() {
        let style = TextStyle::fg(Color::WHITE).size(16.0);

        let mut reference_a = black_background(48, 24);
        let width_a = reference_a.draw_text(Pos::new(1.0, 2.0), "WW", &style);
        let mut reference_b = black_background(48, 24);
        let width_b = reference_b.draw_text(Pos::new(1.0, 2.0), "WW", &style);
        assert!(width_a > 0.0);
        assert_eq!(width_a, width_b);
        assert_eq!(
            reference_a.pixels(),
            reference_b.pixels(),
            "固定字体 fixture 的光栅结果必须可复现"
        );

        let mut clipped = black_background(48, 24);
        clipped.push_clip(Rect::new(0.0, 0.0, 12.0, 24.0));
        let width_clipped = clipped.draw_text(Pos::new(1.0, 2.0), "WW", &style);
        assert_eq!(width_clipped, width_a, "裁剪不改变文本推进宽度");

        let row_bytes = 48 * 4;
        for y in 0..24usize {
            let row = &reference_a.pixels()[y * row_bytes..(y + 1) * row_bytes];
            let clipped_row = &clipped.pixels()[y * row_bytes..(y + 1) * row_bytes];
            assert_eq!(&clipped_row[..12 * 4], &row[..12 * 4]);
            assert!(
                clipped_row[12 * 4..]
                    .chunks_exact(4)
                    .all(|px| px == [0, 0, 0, 255]),
                "裁剪区外不得出现墨迹 (y={y})"
            );
        }
        assert!(
            clipped.pixels().chunks_exact(4).any(|px| px[0] > 8),
            "裁剪区内必须有实际字形墨迹"
        );
    }

    #[test]
    fn soft_group_isolation_overlap_composites_once() {
        let mut backend = black_background(12, 4);

        assert!(backend.push_layer(Rect::new(0.0, 0.0, 10.0, 4.0), 0.5));
        backend.fill_rect(Rect::new(0.0, 0.0, 6.0, 4.0), Color::rgb(1.0, 0.0, 0.0));
        backend.fill_rect(Rect::new(4.0, 0.0, 6.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
        backend.pop_layer();

        // 组内红/蓝都完全不透明，重叠处蓝覆盖红；组只以 50% 合成到黑底一次。
        assert_eq!(backend.pixel(0, 0), Some(0xFF80_0000));
        assert_eq!(backend.pixel(9, 0), Some(0xFF00_0080));
        assert_eq!(
            backend.pixel(4, 0),
            Some(0xFF00_0080),
            "隔离层内蓝色应先覆盖红色，再整体以 50% 合成"
        );
        assert_ne!(
            backend.pixel(4, 0),
            Some(0xFF40_0080),
            "不得退化为逐图元 50% 红后再 50% 蓝"
        );
        assert_eq!(backend.pixel(10, 0), Some(BLACK), "layer bounds 外不得落墨");
        assert_eq!(backend.pixel(11, 3), Some(BLACK), "layer bounds 外不得落墨");
    }

    #[test]
    fn soft_nested_group_opacity_multiplies_layer_alpha() {
        let mut backend = black_background(8, 4);

        assert!(backend.push_layer(Rect::new(0.0, 0.0, 8.0, 4.0), 0.5));
        assert!(backend.push_layer(Rect::new(0.0, 0.0, 8.0, 4.0), 0.5));
        backend.fill_rect(Rect::new(0.0, 0.0, 8.0, 4.0), Color::rgb(1.0, 0.0, 0.0));
        backend.fill_rect(Rect::new(2.0, 0.0, 4.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
        backend.pop_layer();
        backend.pop_layer();

        // 子层 50% 进入父层，父层再 50% 进入黑底：最终 alpha 为 0.25。
        assert_eq!(backend.pixel(0, 0), Some(0xFF40_0000));
        assert_eq!(backend.pixel(3, 0), Some(0xFF00_0040));
        assert_eq!(backend.pixel(7, 3), Some(0xFF40_0000));
    }

    #[test]
    fn soft_translucent_primitives_composite_inside_layer_before_group_opacity() {
        let mut backend = black_background(4, 2);

        assert!(backend.push_layer(Rect::new(0.0, 0.0, 4.0, 2.0), 0.5));
        backend.fill_rect(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::rgba(1.0, 0.0, 0.0, 0.5),
        );
        backend.fill_rect(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::rgba(0.0, 0.0, 1.0, 0.5),
        );
        backend.pop_layer();

        // 手算：层内得到 straight-alpha 0xC05500AA；组 alpha 再乘 0.5 后
        // 以 straight-alpha source-over 合成到不透明黑底，得到 0xFF200040。
        assert_eq!(backend.pixel(0, 0), Some(0xFF20_0040));

        let mut per_primitive = black_background(4, 2);
        per_primitive.push_opacity(0.5);
        per_primitive.fill_rect(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::rgba(1.0, 0.0, 0.0, 0.5),
        );
        per_primitive.fill_rect(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::rgba(0.0, 0.0, 1.0, 0.5),
        );
        per_primitive.pop_opacity();
        assert_ne!(
            backend.pixel(0, 0),
            per_primitive.pixel(0, 0),
            "layer group opacity 必须区别于既有逐图元 opacity"
        );
    }

    #[test]
    fn soft_layer_bounds_intersect_clip_and_restore_state() {
        let mut backend = black_background(12, 4);
        let outer_clip = Rect::new(2.0, 0.0, 8.0, 4.0);

        backend.push_clip(outer_clip);
        assert!(backend.push_layer(Rect::new(4.0, 0.0, 4.0, 4.0), 0.5));
        backend.fill_rect(Rect::new(0.0, 0.0, 12.0, 4.0), Color::rgb(1.0, 0.0, 0.0));

        // 故意在 layer 内遗留状态：pop_layer 必须全部丢弃，只保留压栈前的 outer clip。
        backend.push_transform(Pos::new(0.0, 0.0), 0.5);
        backend.push_clip(Rect::new(2.0, 0.0, 4.0, 4.0));
        backend.push_opacity(0.25);
        backend.pop_layer();

        assert_eq!(backend.layer_depth(), 0);
        assert_eq!(backend.state.clips(), &[outer_clip]);
        assert!(backend.state.transforms().is_empty());
        assert_eq!(backend.state.opacity_depth(), 0);
        assert_eq!(
            backend.pixel(2, 0),
            Some(BLACK),
            "outer clip 允许但 layer bounds 不包含"
        );
        assert_eq!(backend.pixel(3, 0), Some(BLACK));
        assert_eq!(
            backend.pixel(4, 0),
            Some(0xFF80_0000),
            "layer/clip 交集从 x=4 开始"
        );
        assert_eq!(backend.pixel(7, 3), Some(0xFF80_0000));
        assert_eq!(backend.pixel(8, 0), Some(BLACK), "layer bounds 到 x=8 结束");

        backend.fill_rect(Rect::new(0.0, 0.0, 12.0, 4.0), Color::rgb(0.0, 1.0, 0.0));
        assert_eq!(backend.pixel(2, 0), Some(GREEN));
        assert_eq!(backend.pixel(3, 0), Some(GREEN));
        assert_eq!(backend.pixel(4, 0), Some(GREEN));
        assert_eq!(
            backend.pixel(9, 3),
            Some(GREEN),
            "遗留的 transform/clip/opacity 不得影响 layer 外绘制"
        );
        assert_eq!(backend.pixel(1, 0), Some(BLACK));
        assert_eq!(backend.pixel(10, 0), Some(BLACK));

        backend.pop_clip();
        backend.fill_rect(Rect::new(0.0, 0.0, 12.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
        assert_eq!(backend.pixel(0, 0), Some(BLUE));
        assert_eq!(backend.pixel(11, 3), Some(BLUE));
    }

    #[test]
    fn soft_layer_invalid_bounds_fail_closed_and_keep_outer_state() {
        let mut backend = black_background(8, 8);
        let invalid = [
            Rect::new(f32::NAN, 0.0, 4.0, 4.0),
            Rect::new(0.0, 0.0, f32::INFINITY, 4.0),
            Rect::new(0.0, 0.0, 0.0, 4.0),
            Rect::new(0.0, 0.0, -1.0, 4.0),
            Rect::new(-20.0, 0.0, 8.0, 8.0),
        ];

        for bounds in invalid {
            assert!(!backend.push_layer(bounds, 0.5));
            backend.fill_rect(Rect::new(0.0, 0.0, 8.0, 8.0), Color::rgb(1.0, 0.0, 0.0));
            backend.pop_layer();
            assert_eq!(backend.layer_depth(), 0);
            assert!(backend.state.clips().is_empty());
            assert!(backend.state.transforms().is_empty());
            assert_eq!(backend.state.opacity_depth(), 0);
            assert!(
                (0..8).all(|y| (0..8).all(|x| backend.pixel(x, y) == Some(BLACK))),
                "invalid bounds 必须丢弃全部 layer 内容: {bounds:?}"
            );
        }

        let outer_clip = Rect::new(0.0, 0.0, 2.0, 2.0);
        backend.push_clip(outer_clip);
        assert!(
            !backend.push_layer(Rect::new(4.0, 0.0, 4.0, 4.0), 0.5),
            "与当前 clip 交集为空的 layer 必须 fail closed"
        );
        backend.fill_rect(Rect::new(0.0, 0.0, 8.0, 8.0), Color::rgb(0.0, 1.0, 0.0));
        backend.pop_layer();
        assert_eq!(backend.state.clips(), &[outer_clip]);
        assert!(
            (0..8).all(|y| (0..8).all(|x| backend.pixel(x, y) == Some(BLACK))),
            "空交集 layer 不得绘制到父缓冲"
        );
        backend.pop_clip();
    }

    #[test]
    fn soft_layer_frame_matches_full_clear_after_tiled_clear_oracle() {
        fn paint_scene(backend: &mut SoftBackend) {
            assert!(backend.push_layer(Rect::new(2.0, 2.0, 10.0, 6.0), 0.5));
            backend.fill_rect(Rect::new(1.0, 1.0, 6.0, 8.0), Color::rgb(1.0, 0.0, 0.0));
            backend.fill_rect(Rect::new(6.0, 1.0, 6.0, 8.0), Color::rgb(0.0, 0.0, 1.0));
            backend.pop_layer();
        }

        let mut full_clear = backend(16, 12);
        full_clear.clear();
        paint_scene(&mut full_clear);

        let mut tiled_clear = backend(16, 12);
        tiled_clear.clear();
        tiled_clear.clear_rects(&[
            Rect::new(0.0, 0.0, 8.0, 6.0),
            Rect::new(8.0, 0.0, 8.0, 6.0),
            Rect::new(0.0, 6.0, 8.0, 6.0),
            Rect::new(8.0, 6.0, 8.0, 6.0),
        ]);
        paint_scene(&mut tiled_clear);

        assert_eq!(
            full_clear.frame_hash(),
            tiled_clear.frame_hash(),
            "当前参考实现不做 partial-dirty layer 特化，分块清屏后必须与整帧清屏逐像素一致"
        );
        assert_eq!(full_clear.pixels(), tiled_clear.pixels());
    }

    #[test]
    fn soft_layer_depth_limit_fails_closed_and_preserves_pairing() {
        let mut backend = black_background(4, 2);
        let bounds = Rect::new(0.0, 0.0, 4.0, 2.0);
        for depth in 0..MAX_LAYER_DEPTH {
            assert!(
                backend.push_layer(bounds, 1.0),
                "depth {depth} must be accepted"
            );
        }
        assert_eq!(backend.layer_depth(), MAX_LAYER_DEPTH);
        assert!(
            !backend.push_layer(bounds, 1.0),
            "layer beyond MAX_LAYER_DEPTH must be rejected"
        );
        assert_eq!(backend.layer_depth(), MAX_LAYER_DEPTH + 1);
        backend.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        backend.pop_layer();
        assert_eq!(backend.layer_depth(), MAX_LAYER_DEPTH);

        backend.fill_rect(bounds, Color::rgb(0.0, 0.0, 1.0));
        for _ in 0..MAX_LAYER_DEPTH {
            backend.pop_layer();
        }
        assert_eq!(backend.layer_depth(), 0);
        assert!(backend.state.clips().is_empty());
        assert!(backend.state.transforms().is_empty());
        assert_eq!(backend.state.opacity_depth(), 0);
        assert_eq!(
            backend.pixel(0, 0),
            Some(BLUE),
            "the rejected layer must not leak red into its parent layer"
        );
        assert_eq!(backend.pixel(3, 1), Some(BLUE));
    }

    #[test]
    fn soft_layer_opacity_is_clamped_and_non_finite_discards_content() {
        let mut backend = black_background(4, 2);
        let bounds = Rect::new(0.0, 0.0, 4.0, 2.0);

        assert!(backend.push_layer(bounds, 2.0));
        backend.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        backend.pop_layer();
        assert_eq!(backend.pixel(0, 0), Some(0xFFFF_0000));

        for opacity in [0.0, -0.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(backend.push_layer(bounds, opacity));
            backend.fill_rect(bounds, Color::rgb(0.0, 1.0, 0.0));
            backend.pop_layer();
            assert_eq!(
                backend.pixel(0, 0),
                Some(0xFFFF_0000),
                "opacity {opacity} must not change existing pixels"
            );
        }
    }

    #[test]
    fn soft_add_layer_distinguishes_premultiplied_add_from_normal_over() {
        let mut add = black_background(4, 2);
        add.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.25, 0.25, 0.25));
        assert!(add.push_layer_with_blend(Rect::new(0.0, 0.0, 4.0, 2.0), 1.0, BlendMode::Add));
        add.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.5, 0.1, 0.2));
        add.pop_layer();
        assert_eq!(add.pixel(0, 0), Some(0xFFC0_5A73));

        let mut normal = black_background(4, 2);
        normal.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.25, 0.25, 0.25));
        assert!(normal.push_layer(Rect::new(0.0, 0.0, 4.0, 2.0), 1.0));
        normal.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.5, 0.1, 0.2));
        normal.pop_layer();
        assert_eq!(normal.pixel(0, 0), Some(0xFF80_1A33));
        assert_ne!(add.pixel(0, 0), normal.pixel(0, 0));
    }

    #[test]
    fn soft_add_layer_isolates_overlaps_and_applies_group_opacity_once() {
        let mut backend = black_background(4, 2);
        backend.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.25, 0.25, 0.25));
        assert!(backend.push_layer_with_blend(Rect::new(0.0, 0.0, 4.0, 2.0), 0.5, BlendMode::Add));
        backend.fill_rect(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::rgba(1.0, 0.0, 0.0, 0.5),
        );
        backend.fill_rect(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::rgba(0.0, 0.0, 1.0, 0.5),
        );
        backend.pop_layer();
        // 层内直通像素 0xC05500AA -> 组 alpha 乘 0.5 -> 0x605500AA；
        // 以预乘 Add 叠加到 0xFF404040，得到 0xFF604080。
        assert_eq!(backend.pixel(0, 0), Some(0xFF60_4080));

        let mut zero = black_background(4, 2);
        zero.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.25, 0.25, 0.25));
        assert!(zero.push_layer_with_blend(Rect::new(0.0, 0.0, 4.0, 2.0), 0.0, BlendMode::Add));
        zero.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::WHITE);
        zero.pop_layer();
        assert_eq!(zero.pixel(0, 0), Some(0xFF40_4040));
    }

    #[test]
    fn soft_nested_add_and_normal_layers_preserve_parent_composition_order() {
        let mut backend = black_background(4, 2);
        let bounds = Rect::new(0.0, 0.0, 4.0, 2.0);
        assert!(backend.push_layer(bounds, 0.5));
        backend.fill_rect(bounds, Color::rgb(0.25, 0.25, 0.25));
        assert!(backend.push_layer_with_blend(bounds, 1.0, BlendMode::Add));
        backend.fill_rect(bounds, Color::rgb(0.5, 0.5, 0.5));
        backend.pop_layer();
        backend.pop_layer();
        // Add 在父层内得到 0xFFC0C0C0，父层再以 Normal 50% 合成到黑底。
        assert_eq!(backend.pixel(0, 0), Some(0xFF60_6060));
    }

    #[test]
    fn soft_add_layer_into_transparent_parent_respects_clip_and_opacity() {
        let mut backend = black_background(4, 2);
        let bounds = Rect::new(0.0, 0.0, 4.0, 2.0);
        assert!(backend.push_layer(bounds, 1.0));
        backend.push_clip(Rect::new(0.0, 0.0, 2.0, 2.0));
        assert!(backend.push_layer_with_blend(bounds, 0.5, BlendMode::Add));
        backend.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        backend.pop_layer();
        backend.pop_clip();
        backend.pop_layer();

        assert_eq!(backend.pixel(0, 0), Some(0xFF80_0000));
        assert_eq!(backend.pixel(1, 1), Some(0xFF80_0000));
        assert_eq!(backend.pixel(2, 0), Some(BLACK));
        assert_eq!(backend.pixel(3, 1), Some(BLACK));
    }

    #[test]
    fn soft_add_layer_invalid_bounds_and_depth_fail_closed() {
        let mut backend = black_background(4, 2);
        let bounds = Rect::new(0.0, 0.0, 4.0, 2.0);
        assert!(!backend.push_layer_with_blend(
            Rect::new(f32::NAN, 0.0, 4.0, 2.0),
            1.0,
            BlendMode::Add
        ));
        backend.fill_rect(bounds, Color::WHITE);
        backend.pop_layer();
        assert_eq!(backend.pixel(0, 0), Some(BLACK));

        for _ in 0..MAX_LAYER_DEPTH {
            assert!(backend.push_layer_with_blend(bounds, 1.0, BlendMode::Add));
        }
        assert!(!backend.push_layer_with_blend(bounds, 1.0, BlendMode::Add));
        backend.fill_rect(bounds, Color::WHITE);
        backend.pop_layer();
        for _ in 0..MAX_LAYER_DEPTH {
            backend.pop_layer();
        }
        assert_eq!(backend.layer_depth(), 0);
        assert_eq!(backend.pixel(0, 0), Some(BLACK));
    }

    #[test]
    fn soft_begin_frame_discards_unpaired_layers_and_restores_parent_buffer() {
        let mut backend = black_background(4, 2);
        assert!(backend.push_layer(Rect::new(0.0, 0.0, 4.0, 2.0), 1.0));
        backend.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(1.0, 0.0, 0.0));
        assert_eq!(backend.layer_depth(), 1);

        RenderCtx::begin_frame(&mut backend);

        assert_eq!(backend.layer_depth(), 0);
        assert!(backend.state.clips().is_empty());
        assert!(backend.state.transforms().is_empty());
        assert_eq!(backend.state.opacity_depth(), 0);
        assert_eq!(
            backend.pixel(0, 0),
            Some(BLACK),
            "an unpaired layer must be dropped without compositing"
        );
        backend.fill_rect(Rect::new(0.0, 0.0, 4.0, 2.0), Color::rgb(0.0, 1.0, 0.0));
        assert_eq!(backend.pixel(0, 0), Some(GREEN));
    }
}

#[cfg(test)]
mod layer_spec_tests {
    use y901_ui::image::TextureId;
    use y901_ui::{
        Affine2D, BlendMode, Color, LayerMask, LayerSpec, MaskMode, Pos, Rect, RenderCtx, Size,
    };

    use super::{blend, blend_add, premul_from_px, px_from_premul, SoftBackend, MAX_LAYER_DEPTH};

    const BLACK: u32 = 0xFF00_0000;
    const WHITE: u32 = 0xFFFF_FFFF;
    const RED: u32 = 0xFFFF_0000;
    const BLUE: u32 = 0xFF00_00FF;

    fn backend(width: u32, height: u32) -> SoftBackend {
        let (cw, ch) = crate::cell_metrics_for(15.0);
        let engine = crate::MyFontEngine::new(crate::test_fonts::latin(), 15.0, Size::new(cw, ch))
            .expect("fixture latin font");
        SoftBackend::new_headless(width, height, Box::new(engine), Size::new(cw, ch))
            .expect("headless soft backend")
    }

    fn black(width: u32, height: u32) -> SoftBackend {
        let mut backend = backend(width, height);
        backend.clear();
        backend.fill_rect(
            Rect::new(0.0, 0.0, width as f32, height as f32),
            Color::rgb(0.0, 0.0, 0.0),
        );
        backend
    }

    #[test]
    fn layer_mask_alpha_luminance_invert_and_missing_texture() {
        let bounds = Rect::new(0.0, 0.0, 4.0, 2.0);

        let mut alpha = black(4, 2);
        let texture = alpha.upload_texture(1, 1, &[255, 255, 255, 128]);
        assert!(texture.is_valid());
        let mask = LayerMask::new(texture, MaskMode::Alpha, false, bounds);
        assert!(alpha.push_layer_with_mask(bounds, 1.0, mask));
        alpha.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        alpha.pop_layer();
        assert_eq!(alpha.pixel(0, 0), Some(0xFF80_0000));

        let mut inverted = black(4, 2);
        let texture = inverted.upload_texture(1, 1, &[255, 255, 255, 128]);
        let mask = LayerMask::new(texture, MaskMode::Alpha, true, bounds);
        assert!(inverted.push_layer_with_mask(bounds, 1.0, mask));
        inverted.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        inverted.pop_layer();
        assert_eq!(inverted.pixel(0, 0), Some(0xFF7F_0000));

        let mut luminance = black(4, 2);
        let texture = luminance.upload_texture(1, 1, &[255, 255, 0, 255]);
        let mask = LayerMask::new(texture, MaskMode::Luminance, false, bounds);
        assert!(luminance.push_layer_with_mask(bounds, 1.0, mask));
        luminance.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        luminance.pop_layer();
        // 0.2126 + 0.7152 = 0.9278; 0.9278 * 255 = 236.6 -> 237 (0xED).
        assert_eq!(luminance.pixel(0, 0), Some(0xFFED_0000));

        let rect = Rect::new(0.0, 0.0, 2.0, 2.0);
        let mut outside = black(4, 2);
        let texture = outside.upload_texture(1, 1, &[255, 255, 255, 255]);
        let mask = LayerMask::new(texture, MaskMode::Alpha, false, rect);
        assert!(outside.push_layer_with_mask(bounds, 1.0, mask));
        outside.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        outside.pop_layer();
        assert_eq!(outside.pixel(0, 0), Some(RED));
        assert_eq!(outside.pixel(3, 0), Some(BLACK), "rect 外遮罩值为 0");

        let mut outside_inverted = black(4, 2);
        let texture = outside_inverted.upload_texture(1, 1, &[255, 255, 255, 255]);
        let mask = LayerMask::new(texture, MaskMode::Alpha, true, rect);
        assert!(outside_inverted.push_layer_with_mask(bounds, 1.0, mask));
        outside_inverted.fill_rect(bounds, Color::rgb(1.0, 0.0, 0.0));
        outside_inverted.pop_layer();
        assert_eq!(
            outside_inverted.pixel(0, 0),
            Some(BLACK),
            "rect 内 1 取反后为 0"
        );
        assert_eq!(
            outside_inverted.pixel(3, 0),
            Some(RED),
            "rect 外 0 取反后为 1"
        );

        let mut missing = black(4, 2);
        let mask = LayerMask::new(TextureId(9_999), MaskMode::Alpha, false, bounds);
        assert!(
            !missing.push_layer_spec(LayerSpec::new(bounds, 1.0).with_mask(mask)),
            "未上传的遮罩纹理必须 fail closed"
        );
        missing.fill_rect(bounds, Color::rgb(0.0, 1.0, 0.0));
        missing.pop_layer();
        assert_eq!(missing.pixel(0, 0), Some(BLACK));
    }

    #[test]
    fn layer_w3c_blend_modes_match_composite_oracle() {
        let modes = [
            BlendMode::Multiply,
            BlendMode::Screen,
            BlendMode::Overlay,
            BlendMode::Darken,
            BlendMode::Lighten,
            BlendMode::ColorDodge,
            BlendMode::ColorBurn,
            BlendMode::HardLight,
            BlendMode::SoftLight,
            BlendMode::Difference,
            BlendMode::Exclusion,
            BlendMode::Hue,
            BlendMode::Saturation,
            BlendMode::Color,
            BlendMode::Luminosity,
        ];
        let backdrop_px = 0xFF40_80C0;
        let source_px = 0xBFC8_6432;
        let bounds = Rect::new(0.0, 0.0, 2.0, 2.0);
        let mut outputs = std::collections::BTreeSet::new();
        for mode in modes {
            let mut backend = black(2, 2);
            backend.fill_rect(
                bounds,
                Color::rgb(64.0 / 255.0, 128.0 / 255.0, 192.0 / 255.0),
            );
            assert!(backend.push_layer_with_blend(bounds, 1.0, mode));
            backend.fill_rect(
                bounds,
                Color::rgba(200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0, 191.0 / 255.0),
            );
            backend.pop_layer();
            let expected = px_from_premul(crate::composite::composite_premultiplied(
                mode,
                premul_from_px(backdrop_px),
                premul_from_px(source_px),
            ));
            assert_eq!(
                backend.pixel(0, 0),
                Some(expected),
                "blend {mode:?} 必须走 W3C 合成路径"
            );
            outputs.insert(expected);
        }
        assert!(outputs.len() >= 10, "不同 W3C 模式不得退化为同一结果");

        for mode in [BlendMode::Normal, BlendMode::Add] {
            let mut backend = black(2, 2);
            backend.fill_rect(
                bounds,
                Color::rgb(64.0 / 255.0, 128.0 / 255.0, 192.0 / 255.0),
            );
            assert!(backend.push_layer_with_blend(bounds, 1.0, mode));
            backend.fill_rect(
                bounds,
                Color::rgba(200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0, 191.0 / 255.0),
            );
            backend.pop_layer();
            let expected = if mode == BlendMode::Add {
                blend_add(backdrop_px, source_px)
            } else {
                blend(backdrop_px, source_px)
            };
            assert_eq!(backend.pixel(0, 0), Some(expected));
        }
    }

    #[test]
    fn layer_affine_identity_translation_rotation_scale_and_singular() {
        let bounds = Rect::new(1.0, 1.0, 2.0, 2.0);

        let mut plain = black(8, 8);
        assert!(plain.push_layer(bounds, 1.0));
        plain.fill_rect(bounds, Color::WHITE);
        plain.pop_layer();
        let mut identity = black(8, 8);
        assert!(identity.push_layer_with_affine(bounds, Affine2D::IDENTITY, 1.0));
        identity.fill_rect(bounds, Color::WHITE);
        identity.pop_layer();
        assert_eq!(plain.pixels(), identity.pixels());

        let mut moved = black(8, 8);
        assert!(moved.push_layer_with_affine(bounds, Affine2D::translation(3.0, 2.0), 1.0));
        moved.fill_rect(bounds, Color::WHITE);
        moved.pop_layer();
        for y in 0..8u32 {
            for x in 0..8u32 {
                let inside = (4..6).contains(&x) && (3..5).contains(&y);
                assert_eq!(
                    moved.pixel(x, y),
                    Some(if inside { WHITE } else { BLACK }),
                    "translation ({x},{y})"
                );
            }
        }

        let big = Rect::new(2.0, 2.0, 4.0, 4.0);
        let mut scaled = black(8, 8);
        assert!(scaled.push_layer_with_affine(
            big,
            Affine2D::uniform_scale_about(Pos::new(4.0, 4.0), 0.5),
            1.0
        ));
        scaled.fill_rect(big, Color::WHITE);
        scaled.pop_layer();
        for y in 0..8u32 {
            for x in 0..8u32 {
                let inside = (3..5).contains(&x) && (3..5).contains(&y);
                assert_eq!(
                    scaled.pixel(x, y),
                    Some(if inside { WHITE } else { BLACK }),
                    "scale ({x},{y})"
                );
            }
        }

        let quad = Rect::new(0.0, 0.0, 4.0, 4.0);
        let mut rotated = black(8, 8);
        assert!(
            rotated.push_layer_spec(LayerSpec::new(quad, 1.0).with_transform(
                Affine2D::rotation_about(std::f32::consts::FRAC_PI_2, Pos::new(2.0, 2.0))
            ))
        );
        rotated.fill_rect(Rect::new(0.0, 0.0, 2.0, 4.0), Color::rgb(1.0, 0.0, 0.0));
        rotated.fill_rect(Rect::new(2.0, 0.0, 2.0, 4.0), Color::rgb(0.0, 0.0, 1.0));
        rotated.pop_layer();
        assert_eq!(rotated.pixel(1, 1), Some(RED));
        assert_eq!(rotated.pixel(1, 3), Some(BLUE));
        assert_eq!(rotated.pixel(0, 3), Some(BLUE));
        assert_eq!(rotated.pixel(6, 6), Some(BLACK));

        let mut singular = black(4, 4);
        assert!(!singular.push_layer_spec(
            LayerSpec::new(Rect::new(0.0, 0.0, 4.0, 4.0), 1.0)
                .with_transform(Affine2D::new(1.0, 0.0, 2.0, 0.0, 0.0, 0.0))
        ));
        singular.fill_rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::WHITE);
        singular.pop_layer();
        assert!(singular
            .pixels()
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255]));
    }

    #[test]
    fn layer_gaussian_blur_is_symmetric_and_conserves_energy() {
        let mut backend = backend(64, 32);
        assert!(backend.push_layer_spec(
            LayerSpec::new(Rect::new(4.0, 0.0, 56.0, 32.0), 1.0).with_gaussian_blur(3.0)
        ));
        backend.fill_rect(Rect::new(24.0, 8.0, 16.0, 16.0), Color::WHITE);
        backend.pop_layer();

        let mut alpha_sum = 0u64;
        for y in 0..32u32 {
            for x in 0..64u32 {
                let pixel = backend.pixel(x, y).expect("in bounds");
                alpha_sum += (pixel >> 24) as u64;
                assert_eq!(
                    pixel,
                    backend.pixel(63 - x, 31 - y).expect("mirror"),
                    "blur 必须关于中心对称 ({x},{y})"
                );
            }
        }
        assert!(
            (alpha_sum as i64 - 16 * 16 * 255).abs() <= 800,
            "subpixel blur 总 alpha 应近似守恒: {alpha_sum}"
        );
        let center = backend.pixel(31, 15).expect("center") >> 24;
        assert!(center >= 248, "中心应接近完全不透明: {center}");
        let near_edge = backend.pixel(22, 16).expect("edge") >> 24;
        assert!(
            (40..=140).contains(&near_edge),
            "边缘外应有衰减: {near_edge}"
        );
        assert_eq!(
            backend.pixel(8, 16),
            Some(0),
            "超过 3σ 的远处不应有模糊残留"
        );
    }

    #[test]
    fn gaussian_shadow_matches_layer_blur_and_sigma_zero_round_rect() {
        let color = Color::rgba(1.0, 0.5, 0.25, 0.75);
        let mut shadow = black(24, 24);
        shadow.fill_gaussian_shadow(Rect::new(4.0, 4.0, 16.0, 16.0), color, 4.0, (0.0, 0.0), 0.0);
        let mut plain = black(24, 24);
        plain.fill_round_rect(Rect::new(4.0, 4.0, 16.0, 16.0), color, 4.0);
        assert_eq!(
            shadow.pixels(),
            plain.pixels(),
            "sigma <= 0 必须退化为普通圆角填充"
        );

        let mut blurred = backend(48, 48);
        blurred.fill_gaussian_shadow(
            Rect::new(16.0, 16.0, 16.0, 16.0),
            Color::WHITE,
            0.0,
            (0.0, 0.0),
            3.0,
        );
        for y in 0..48u32 {
            for x in 0..48u32 {
                assert_eq!(
                    blurred.pixel(x, y),
                    blurred.pixel(47 - x, 47 - y),
                    "shadow 必须对称 ({x},{y})"
                );
            }
        }
        let center = blurred.pixel(23, 23).expect("center") >> 24;
        let edge = blurred.pixel(15, 23).expect("edge") >> 24;
        assert!(center >= 248, "shadow 中心 alpha={center}");
        assert!(
            edge > 0 && edge < center,
            "shadow 边界应部分覆盖: edge={edge}, center={center}"
        );
        assert_eq!(blurred.pixel(0, 0), Some(0));

        let rect = Rect::new(18.0, 18.0, 12.0, 12.0);
        let mut tight = backend(48, 48);
        tight.fill_gaussian_shadow(rect, Color::WHITE, 0.0, (0.0, 0.0), 1.0);
        let mut spread = backend(48, 48);
        spread.fill_gaussian_shadow_with_spread(rect, Color::WHITE, 0.0, (0.0, 0.0), 1.0, 4.0);
        assert_eq!(tight.pixel(13, 23).expect("tight") >> 24, 0);
        assert!(
            (spread.pixel(13, 23).expect("spread") >> 24) > 20,
            "正 spread 必须把投影轮廓向外扩展"
        );
    }

    #[test]
    fn layer_blur_defers_outer_clip_until_composite() {
        let mut backend = black(16, 16);
        backend.push_clip(Rect::new(8.0, 0.0, 8.0, 16.0));
        assert!(backend.push_layer_spec(
            LayerSpec::new(Rect::new(2.0, 2.0, 12.0, 12.0), 1.0).with_gaussian_blur(1.0)
        ));
        backend.fill_rect(Rect::new(2.0, 2.0, 12.0, 12.0), Color::WHITE);
        backend.pop_layer();
        backend.pop_clip();

        assert_eq!(
            backend.pixel(8, 8),
            Some(WHITE),
            "外层 clip 必须延后到合成阶段，不能在模糊前截断边缘"
        );
        assert_eq!(backend.pixel(7, 8), Some(BLACK));
        assert_eq!(backend.pixel(10, 8), Some(WHITE));
        for x in [14, 15] {
            let pixel = backend.pixel(x, 8).expect("in bounds");
            let halo = (pixel >> 16) & 0xff;
            assert!(
                halo > 0 && halo < 255,
                "原始 rect 外的光晕应在 clip 内可见: x={x}, pixel={pixel:#010x}"
            );
        }
    }

    #[test]
    fn layer_blur_halo_extends_outside_original_bounds() {
        let mut backend = backend(32, 32);
        let bounds = Rect::new(8.0, 8.0, 16.0, 16.0);
        assert!(backend.push_layer_spec(LayerSpec::new(bounds, 1.0).with_gaussian_blur(1.5)));
        backend.fill_rect(bounds, Color::WHITE);
        backend.pop_layer();

        assert_eq!(backend.pixel(16, 16), Some(WHITE));
        for (x, y) in [(24, 16), (25, 16), (16, 24), (16, 25), (7, 16), (16, 7)] {
            assert_ne!(
                backend.pixel(x, y).expect("in bounds"),
                0,
                "模糊光晕必须越过原始 rect: ({x},{y})"
            );
        }
        assert_eq!(backend.pixel(0, 0), Some(0));
        assert_eq!(
            backend.pixel(30, 16),
            Some(0),
            "超过 3σ 截断半径后不应再有光晕"
        );
    }

    #[test]
    fn layer_blur_halo_is_clipped_by_outer_clip_after_blur() {
        let mut backend = backend(32, 32);
        backend.push_clip(Rect::new(12.0, 0.0, 20.0, 32.0));
        let bounds = Rect::new(8.0, 8.0, 16.0, 16.0);
        assert!(backend.push_layer_spec(LayerSpec::new(bounds, 1.0).with_gaussian_blur(2.0)));
        backend.fill_rect(bounds, Color::WHITE);
        backend.pop_layer();
        backend.pop_clip();

        assert_eq!(
            backend.pixel(15, 16),
            Some(WHITE),
            "外层 clip 必须延后到合成阶段，不能先截断内容再模糊"
        );
        let halo = backend.pixel(25, 16).expect("clip 内原始 rect 外");
        assert!(
            halo != 0 && halo != WHITE,
            "clip 内的外扩光晕应可见: {halo:#010x}"
        );
        assert_eq!(backend.pixel(6, 16), Some(0), "clip 外的左侧光晕必须被裁掉");
        assert_eq!(
            backend.pixel(11, 16),
            Some(0),
            "clip 外的原始内容同样不能写入"
        );
        assert_eq!(
            backend.pixel(30, 16),
            Some(0),
            "clip 内超过 3σ 截断半径后不应有光晕"
        );
    }

    #[test]
    fn layer_blur_sigma_zero_does_not_expand_bounds() {
        let mut backend = backend(32, 32);
        let bounds = Rect::new(8.0, 8.0, 16.0, 16.0);
        assert!(backend.push_layer_spec(LayerSpec::new(bounds, 1.0).with_gaussian_blur(0.0)));
        backend.fill_rect(bounds, Color::WHITE);
        backend.pop_layer();

        assert_eq!(backend.pixel(16, 16), Some(WHITE));
        assert_eq!(backend.pixel(23, 16), Some(WHITE));
        assert_eq!(backend.pixel(24, 16), Some(0));
    }

    #[test]
    fn layer_spec_invalid_inputs_fail_closed_with_pairing() {
        let mut backend = black(8, 8);
        let bounds = Rect::new(0.0, 0.0, 8.0, 8.0);
        for spec in [
            LayerSpec::new(bounds, 1.0).with_gaussian_blur(-1.0),
            LayerSpec::new(bounds, 1.0).with_gaussian_blur(f32::NAN),
            LayerSpec::new(bounds, 1.0).with_gaussian_blur(f32::INFINITY),
            LayerSpec::new(bounds, 1.0).with_gaussian_blur(f32::MAX),
            LayerSpec::new(bounds, 1.0).with_transform(Affine2D::scale(0.0, 1.0)),
        ] {
            assert!(!backend.push_layer_spec(spec));
            backend.fill_rect(bounds, Color::WHITE);
            backend.pop_layer();
        }
        assert_eq!(backend.layer_depth(), 0);
        assert!(backend
            .pixels()
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255]));

        // 深度上限对带扩展能力的新规格同样生效且保持配对。
        for depth in 0..MAX_LAYER_DEPTH {
            assert!(backend.push_layer_spec(LayerSpec::new(bounds, 1.0).with_gaussian_blur(0.5)));
            assert_eq!(backend.layer_depth(), depth + 1);
        }
        assert!(!backend.push_layer_spec(LayerSpec::new(bounds, 1.0).with_gaussian_blur(0.5)));
        backend.fill_rect(bounds, Color::WHITE);
        backend.pop_layer();
        for _ in 0..MAX_LAYER_DEPTH {
            backend.pop_layer();
        }
        assert_eq!(backend.layer_depth(), 0);
        assert_eq!(backend.pixel(0, 0), Some(BLACK));
    }
}

#[cfg(test)]
mod resource_release_tests {
    use super::*;
    use crate::backend_font::{FaceSlot, FontCatalog, VariationKey};
    use y901_ui::{FontFamily, FontStyle, FontWeight};

    #[test]
    fn release_resources_frees_buffers_font_state_and_is_idempotent() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let engine = crate::MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cw, ch))
            .expect("engine");
        let mut backend =
            SoftBackend::new_headless(64, 32, Box::new(engine), Size::new(cw, ch)).expect("soft");
        let identity = backend.font_context().identity();
        let slot = std::sync::Arc::new(
            FaceSlot::from_bytes(
                identity,
                crate::test_fonts::latin(),
                0,
                VariationKey::empty(),
            )
            .expect("face slot"),
        );
        let mut builder = FontCatalog::builder(identity);
        builder
            .add_face(
                FontFamily::new("Y901 Release Test"),
                FontWeight::NORMAL,
                FontStyle::Normal,
                slot,
            )
            .expect("catalog face");
        let revision_before = backend
            .font_context()
            .replace_catalog(builder.build())
            .expect("publish catalog");

        assert_eq!(backend.pixels().len(), 64 * 32 * 4);
        assert!(backend.upload_texture(2, 2, &[255; 16]).is_valid());
        assert!(backend.font_engine_mut().glyph('A').is_some());
        assert!(!backend.font_engine().atlas().is_empty());
        assert!(!backend.font_context().catalog().is_empty());
        // 留下未配对的 layer，确认释放路径先恢复父缓冲再丢弃全部缓冲。
        assert!(backend.push_layer(Rect::new(0.0, 0.0, 32.0, 16.0), 0.5));

        backend.release_resources();

        assert_eq!(backend.width(), 0);
        assert_eq!(backend.height(), 0);
        assert!(backend.pixels().is_empty());
        assert!(backend.textures.is_empty());
        assert!(backend.mips.is_empty());
        assert!(backend.layers.is_empty());
        assert!(backend.grad_lut.is_empty());
        assert!(backend.font_engine().atlas().is_empty());
        assert_eq!(backend.font_engine().atlas_size(), 0);
        assert_eq!(backend.font_context().identity(), identity);
        assert!(backend.font_context().catalog().is_empty());
        assert!(
            backend.font_context().revision() >= revision_before,
            "释放不得让上下文 revision 倒退"
        );
        assert!(backend.state.clips().is_empty());
        assert!(backend.state.transforms().is_empty());
        assert_eq!(backend.state.opacity_depth(), 0);

        backend.release_resources();

        assert!(backend.pixels().is_empty());
        assert!(backend.textures.is_empty());
        assert!(backend.font_engine().atlas().is_empty());
        assert_eq!(backend.width(), 0);
    }
}
