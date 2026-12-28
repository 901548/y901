//! 跨后端共享的图层合成数学与模式编码。
//!
//! 这里的 Rust 实现是 [`SoftBackend`](crate::SoftBackend) 的 CPU oracle，同时
//! 定义 GPU 后端着色器必须使用的稳定枚举编码。颜色混合公式遵循 W3C
//! Compositing and Blending Level 1；所有输入输出均为预乘 alpha，结果已经与
//! 背景按 Porter-Duff source-over 组合完毕。

use y901_ui::{BlendMode, LayerSpec, MaskMode, Rect};

/// 规范化 `BlendMode` 到着色器实例参数中的稳定整数编码。
///
/// 编码一旦公开给混合 ABI 就不再复用：
/// `0=Normal, 1=Add, 2=Multiply, 3=Screen, 4=Overlay, 5=Darken,
/// 6=Lighten, 7=ColorDodge, 8=ColorBurn, 9=HardLight, 10=SoftLight,
/// 11=Difference, 12=Exclusion, 13=Hue, 14=Saturation, 15=Color,
/// 16=Luminosity`。未知的 `#[non_exhaustive]` 未来值返回 `None`。
pub fn blend_mode_code(mode: BlendMode) -> Option<i32> {
    match mode {
        BlendMode::Normal => Some(0),
        BlendMode::Add => Some(1),
        BlendMode::Multiply => Some(2),
        BlendMode::Screen => Some(3),
        BlendMode::Overlay => Some(4),
        BlendMode::Darken => Some(5),
        BlendMode::Lighten => Some(6),
        BlendMode::ColorDodge => Some(7),
        BlendMode::ColorBurn => Some(8),
        BlendMode::HardLight => Some(9),
        BlendMode::SoftLight => Some(10),
        BlendMode::Difference => Some(11),
        BlendMode::Exclusion => Some(12),
        BlendMode::Hue => Some(13),
        BlendMode::Saturation => Some(14),
        BlendMode::Color => Some(15),
        BlendMode::Luminosity => Some(16),
        _ => None,
    }
}

/// 当前实现是否支持该混合模式。
///
/// `BlendMode` 为 `#[non_exhaustive]`；未来新增变体在旧后端中返回 `false`，
/// 从而由录制层 fail closed，而不是静默降级为 `Normal`。
pub fn blend_mode_supported(mode: BlendMode) -> bool {
    blend_mode_code(mode).is_some()
}

/// 规范化 `MaskMode` 到着色器参数编码。
pub fn mask_mode_code(mode: MaskMode) -> i32 {
    match mode {
        MaskMode::Alpha => 0,
        MaskMode::Luminance => 1,
    }
}

/// 规范化后的图层几何与组透明度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerGeometry {
    /// 图层内容录制与局部裁剪使用的边界。
    pub local_bounds: Rect,
    /// 最终合成到父目标时允许写入的设备像素边界。
    pub output_bounds: Rect,
    /// 归一化到 `[0, 1]` 的组透明度。
    pub opacity: f32,
}

/// 按高斯模糊的实际截断半径在源/局部空间外扩边界。
///
/// `sigma` 非法、输入边界为空或外扩结果非有限时返回 `None`，供几何计算与
/// Soft 后端共用同一口径，避免模糊光晕被原始边界截断。
pub(crate) fn expand_gaussian_blur_bounds(bounds: Rect, sigma: f32) -> Option<Rect> {
    let bounds = crate::render_state::finite_rect(bounds)?;
    if bounds.is_empty() {
        return None;
    }
    let radius = crate::gaussian::gaussian_truncation_radius(sigma)?;
    crate::render_state::finite_rect(Rect::new(
        bounds.x - radius,
        bounds.y - radius,
        bounds.w + radius * 2.0,
        bounds.h + radius * 2.0,
    ))
}

/// 校验 [`LayerSpec`] 并计算图层局部/输出边界。
///
/// 普通图层与旧行为一致：`bounds` 先与视口和当前 `clip` 求交，局部边界即
/// 输出边界。启用遮罩、仿射或高斯模糊时，录制阶段只按视口裁剪 `bounds`，
/// 让内容完整进入离屏缓冲；外层 `clip` 只在最终合成时作用于输出边界，避免
/// 先截断再模糊/旋转导致边缘缺失。
///
/// 所有后端的离屏图层目标都是**视口等大**的，因此本地录制区始终被限制在
/// `bounds ∩ viewport`；变换只作用于这段真正被录制的内容。高斯模糊会在
/// 局部/源空间把边界按核截断半径 `ceil(3σ)`（至少 1 像素）外扩，再应用变换
/// 并与视口和 `clip` 求交，使光晕进入 `output_bounds` 且仍受视口/外层裁剪
/// 约束。任一输入非有限、空矩形、混合模式未知、遮罩无效、模糊 σ 非法或
/// 仿射奇异时返回 `None`（fail closed）。
pub fn layer_geometry(
    spec: &LayerSpec,
    viewport: Rect,
    clip: Option<Rect>,
) -> Option<LayerGeometry> {
    let viewport = crate::render_state::finite_rect(viewport)?;
    let bounds = crate::render_state::finite_rect(spec.bounds)?;
    if viewport.is_empty() || bounds.is_empty() || !blend_mode_supported(spec.blend) {
        return None;
    }
    if !spec.gaussian_blur.is_finite() || spec.gaussian_blur < 0.0 {
        return None;
    }
    if let Some(mask) = spec.mask {
        if !mask.is_valid() {
            return None;
        }
    }
    let clip = match clip {
        Some(clip) => Some(crate::render_state::finite_rect(clip)?),
        None => None,
    };
    let transform = match spec.transform {
        Some(transform) if transform.is_finite() && transform.inverse().is_some() => {
            Some(transform)
        }
        Some(_) => return None,
        None => None,
    };
    let extended = spec.mask.is_some() || transform.is_some() || spec.gaussian_blur > 0.0;

    let mut local_bounds = bounds.intersect(viewport);
    if !extended {
        if let Some(clip) = clip {
            local_bounds = local_bounds.intersect(clip);
        }
    }
    if local_bounds.is_empty() {
        return None;
    }

    let source_bounds = if spec.gaussian_blur > 0.0 {
        expand_gaussian_blur_bounds(local_bounds, spec.gaussian_blur)?
    } else {
        local_bounds
    };

    let mut output_bounds = match transform {
        Some(transform) => transform.transform_rect_bounds(source_bounds)?,
        None => source_bounds,
    }
    .intersect(viewport);
    if let Some(clip) = clip {
        output_bounds = output_bounds.intersect(clip);
    }
    if output_bounds.is_empty() {
        return None;
    }

    let opacity = if spec.opacity.is_finite() {
        spec.opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(LayerGeometry {
        local_bounds,
        output_bounds,
        opacity,
    })
}

/// 从一张直通 alpha 遮罩采样值计算最终遮罩系数。
///
/// `rgba` 必须为直通（非预乘）RGBA，各通道 `[0, 1]`。Alpha 模式直接取 alpha；
/// Luminance 模式使用 `0.2126 R + 0.7152 G + 0.0722 B` 并乘以 alpha。结果先
/// 钳制到 `[0, 1]`，再按 `invert` 取反。
pub fn mask_factor(mode: MaskMode, rgba: [f32; 4], invert: bool) -> f32 {
    let alpha = if rgba[3].is_finite() {
        rgba[3].clamp(0.0, 1.0)
    } else {
        0.0
    };
    let channel = |value: f32| {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let value = match mode {
        MaskMode::Alpha => alpha,
        MaskMode::Luminance => {
            (0.2126 * channel(rgba[0]) + 0.7152 * channel(rgba[1]) + 0.0722 * channel(rgba[2]))
                * alpha
        }
    }
    .clamp(0.0, 1.0);
    if invert {
        1.0 - value
    } else {
        value
    }
}

/// 计算单个通道的 W3C 颜色混合函数 `B(Cb, Cs)`。
///
/// 输入输出均为非预乘（straight）颜色分量，范围为 `[0, 1]`。`mode` 必须是
/// 可分离 W3C 模式之一；非可分离模式调用方应使用 [`blend_unpremultiplied`]。
pub fn blend_channel(blend: BlendMode, backdrop: f32, source: f32) -> f32 {
    let cb = backdrop.clamp(0.0, 1.0);
    let cs = source.clamp(0.0, 1.0);
    let value = match blend {
        BlendMode::Normal => cs,
        BlendMode::Multiply => cb * cs,
        BlendMode::Screen => cb + cs - cb * cs,
        BlendMode::Overlay => {
            if cb <= 0.5 {
                2.0 * cb * cs
            } else {
                1.0 - 2.0 * (1.0 - cb) * (1.0 - cs)
            }
        }
        BlendMode::Darken => cb.min(cs),
        BlendMode::Lighten => cb.max(cs),
        BlendMode::ColorDodge => {
            if cb <= 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }
        BlendMode::ColorBurn => {
            if cb >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }
        BlendMode::HardLight => {
            if cs <= 0.5 {
                2.0 * cb * cs
            } else {
                1.0 - 2.0 * (1.0 - cb) * (1.0 - cs)
            }
        }
        BlendMode::SoftLight => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 {
                    ((16.0 * cb - 12.0) * cb + 4.0) * cb
                } else {
                    cb.sqrt()
                };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        BlendMode::Difference => (cb - cs).abs(),
        BlendMode::Exclusion => cb + cs - 2.0 * cb * cs,
        // Add 是预乘扩展模式，不走颜色混合；非可分离模式见 blend_unpremultiplied。
        BlendMode::Add => cs,
        BlendMode::Hue | BlendMode::Saturation | BlendMode::Color | BlendMode::Luminosity => cs,
        _ => cs,
    };
    value.clamp(0.0, 1.0)
}

/// W3C 相对亮度（未做 gamma 转换的线性定义）。
fn luminosity(color: [f32; 3]) -> f32 {
    0.3 * color[0] + 0.59 * color[1] + 0.11 * color[2]
}

/// 饱和度 = 最大通道减最小通道。
fn saturation(color: [f32; 3]) -> f32 {
    color[0].max(color[1]).max(color[2]) - color[0].min(color[1]).min(color[2])
}

/// W3C `ClipColor`：把因亮度平移越界的颜色按同一亮度比例压回立方体。
fn clip_color(mut color: [f32; 3]) -> [f32; 3] {
    let l = luminosity(color);
    let n = color[0].min(color[1]).min(color[2]);
    let x = color[0].max(color[1]).max(color[2]);
    if n < 0.0 {
        let denom = l - n;
        if denom.abs() > 1e-12 {
            for channel in &mut color {
                *channel = l + (*channel - l) * l / denom;
            }
        }
    }
    if x > 1.0 {
        let denom = x - l;
        if denom.abs() > 1e-12 {
            for channel in &mut color {
                *channel = l + (*channel - l) * (1.0 - l) / denom;
            }
        }
    }
    [
        color[0].clamp(0.0, 1.0),
        color[1].clamp(0.0, 1.0),
        color[2].clamp(0.0, 1.0),
    ]
}

/// W3C `SetLum`：保持色相与饱和度，把相对亮度设置为 `lum`。
fn set_luminosity(color: [f32; 3], lum: f32) -> [f32; 3] {
    let delta = lum - luminosity(color);
    clip_color([color[0] + delta, color[1] + delta, color[2] + delta])
}

/// W3C `SetSat`：保持 hue 排序，把饱和度设置为 `sat`。
fn set_saturation(mut color: [f32; 3], sat: f32) -> [f32; 3] {
    let mut indices = [0usize, 1, 2];
    indices.sort_by(|&left, &right| {
        color[left]
            .partial_cmp(&color[right])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let [min, mid, max] = indices;
    if color[max] > color[min] {
        color[mid] = (color[mid] - color[min]) * sat / (color[max] - color[min]);
        color[max] = sat;
    } else {
        color[mid] = 0.0;
        color[max] = 0.0;
    }
    color[min] = 0.0;
    color
}

/// 计算非预乘颜色的完整 W3C 混合结果。
///
/// `backdrop`（`Cb`）与 `source`（`Cs`）均为 straight RGB。对 `Add` 返回
/// 逐通道钳制相加（Y901 扩展语义），其余模式返回 W3C Level 1 定义。
pub fn blend_unpremultiplied(blend: BlendMode, backdrop: [f32; 3], source: [f32; 3]) -> [f32; 3] {
    match blend {
        BlendMode::Add => [
            (backdrop[0] + source[0]).clamp(0.0, 1.0),
            (backdrop[1] + source[1]).clamp(0.0, 1.0),
            (backdrop[2] + source[2]).clamp(0.0, 1.0),
        ],
        BlendMode::Hue => {
            let hue = set_saturation(source, saturation(backdrop));
            set_luminosity(hue, luminosity(backdrop))
        }
        BlendMode::Saturation => {
            let sat = set_saturation(backdrop, saturation(source));
            set_luminosity(sat, luminosity(backdrop))
        }
        BlendMode::Color => set_luminosity(source, luminosity(backdrop)),
        BlendMode::Luminosity => set_luminosity(backdrop, luminosity(source)),
        BlendMode::Normal
        | BlendMode::Multiply
        | BlendMode::Screen
        | BlendMode::Overlay
        | BlendMode::Darken
        | BlendMode::Lighten
        | BlendMode::ColorDodge
        | BlendMode::ColorBurn
        | BlendMode::HardLight
        | BlendMode::SoftLight
        | BlendMode::Difference
        | BlendMode::Exclusion => [
            blend_channel(blend, backdrop[0], source[0]),
            blend_channel(blend, backdrop[1], source[1]),
            blend_channel(blend, backdrop[2], source[2]),
        ],
        _ => source,
    }
}

/// 把预乘 alpha 的 `source` 图层按 `blend` 合成到预乘 `backdrop` 上。
///
/// 返回已经与 backdrop 组合后的完整预乘结果（不是仅混合颜色）。`Normal` 与
/// `Add` 保持与既有后端完全相同的代数语义；其余模式严格按 W3C：
///
/// ```text
/// Co = αs(1-αb)Cs + αsαb B(Cb,Cs) + (1-αs)αb Cb
/// αo = αs + αb(1-αs)
/// ```
pub fn composite_premultiplied(blend: BlendMode, backdrop: [f32; 4], source: [f32; 4]) -> [f32; 4] {
    let mut dst = [0.0f32; 4];
    let mut src = [0.0f32; 4];
    for index in 0..4 {
        dst[index] = if backdrop[index].is_finite() {
            backdrop[index].clamp(0.0, 1.0)
        } else {
            0.0
        };
        src[index] = if source[index].is_finite() {
            source[index].clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    let sa = src[3];
    if sa <= 0.0 {
        return dst;
    }
    let da = dst[3];

    match blend {
        BlendMode::Normal => {
            let inv_sa = 1.0 - sa;
            return [
                (src[0] + dst[0] * inv_sa).clamp(0.0, 1.0),
                (src[1] + dst[1] * inv_sa).clamp(0.0, 1.0),
                (src[2] + dst[2] * inv_sa).clamp(0.0, 1.0),
                (sa + da * inv_sa).clamp(0.0, 1.0),
            ];
        }
        BlendMode::Add => {
            return [
                (dst[0] + src[0]).clamp(0.0, 1.0),
                (dst[1] + src[1]).clamp(0.0, 1.0),
                (dst[2] + src[2]).clamp(0.0, 1.0),
                (dst[3] + src[3]).clamp(0.0, 1.0),
            ];
        }
        _ => {}
    }

    let cs = [src[0] / sa, src[1] / sa, src[2] / sa];
    let cb = if da > 0.0 {
        [dst[0] / da, dst[1] / da, dst[2] / da]
    } else {
        [0.0; 3]
    };
    let blended = blend_unpremultiplied(blend, cb, cs);
    let mut out = [0.0f32; 4];
    for channel in 0..3 {
        out[channel] = (sa * (1.0 - da) * cs[channel]
            + sa * da * blended[channel]
            + (1.0 - sa) * da * cb[channel])
            .clamp(0.0, 1.0);
    }
    out[3] = (sa + da * (1.0 - sa)).clamp(0.0, 1.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::Affine2D;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    fn assert_rgb(actual: [f32; 3], expected: [f32; 3]) {
        for channel in 0..3 {
            assert!(
                close(actual[channel], expected[channel]),
                "channel {channel}: actual {actual:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn blend_mode_codes_are_unique_and_supported() {
        let modes = [
            BlendMode::Normal,
            BlendMode::Add,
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
        for (index, mode) in modes.into_iter().enumerate() {
            assert_eq!(blend_mode_code(mode), Some(index as i32));
            assert!(blend_mode_supported(mode));
        }
    }

    #[test]
    fn separable_modes_follow_w3c_reference_formulas() {
        assert!(close(blend_channel(BlendMode::Multiply, 0.4, 0.5), 0.2));
        assert!(close(blend_channel(BlendMode::Screen, 0.4, 0.5), 0.7));
        assert!(close(blend_channel(BlendMode::Overlay, 0.25, 0.5), 0.25));
        assert!(close(blend_channel(BlendMode::Overlay, 0.75, 0.5), 0.75));
        assert_eq!(blend_channel(BlendMode::Darken, 0.3, 0.8), 0.3);
        assert_eq!(blend_channel(BlendMode::Lighten, 0.3, 0.8), 0.8);
        assert!(close(blend_channel(BlendMode::ColorDodge, 0.25, 0.5), 0.5));
        assert_eq!(blend_channel(BlendMode::ColorDodge, 0.0, 0.5), 0.0);
        assert_eq!(blend_channel(BlendMode::ColorDodge, 0.25, 1.0), 1.0);
        assert!(close(blend_channel(BlendMode::ColorBurn, 0.75, 0.5), 0.5));
        assert_eq!(blend_channel(BlendMode::ColorBurn, 1.0, 0.5), 1.0);
        assert_eq!(blend_channel(BlendMode::ColorBurn, 0.25, 0.0), 0.0);
        assert!(close(blend_channel(BlendMode::HardLight, 0.25, 0.5), 0.25));
        assert!(close(
            blend_channel(BlendMode::HardLight, 0.25, 0.75),
            1.0 - 2.0 * 0.75 * 0.25
        ));
        assert!(close(blend_channel(BlendMode::SoftLight, 0.5, 0.5), 0.5));
        assert!(close(blend_channel(BlendMode::Difference, 0.2, 0.7), 0.5));
        assert!(close(blend_channel(BlendMode::Exclusion, 0.25, 0.5), 0.5));
    }

    #[test]
    fn nonseparable_modes_preserve_required_luminosity_and_saturation() {
        let backdrop = [0.2, 0.4, 0.8];
        let source = [0.9, 0.1, 0.2];
        let hue = blend_unpremultiplied(BlendMode::Hue, backdrop, source);
        let saturation_mode = blend_unpremultiplied(BlendMode::Saturation, backdrop, source);
        let color = blend_unpremultiplied(BlendMode::Color, backdrop, source);
        let luminosity_mode = blend_unpremultiplied(BlendMode::Luminosity, backdrop, source);
        assert!(close(luminosity(hue), luminosity(backdrop)));
        assert!(close(luminosity(saturation_mode), luminosity(backdrop)));
        assert!(close(luminosity(color), luminosity(backdrop)));
        assert!(close(luminosity(luminosity_mode), luminosity(source)));
        assert!(close(saturation(saturation_mode), saturation(source)));
        assert!(close(saturation(color), saturation(source)));
        for rgb in [hue, saturation_mode, color, luminosity_mode] {
            assert!(rgb.iter().all(|channel| (0.0..=1.0).contains(channel)));
        }
    }

    #[test]
    fn premultiplied_composite_combines_blend_and_source_over() {
        let backdrop = [0.2f32, 0.4, 0.6, 1.0];
        let source = [0.25f32, 0.25, 0.25, 0.5];
        let out = composite_premultiplied(BlendMode::Multiply, backdrop, source);
        // 不透明背景上的 50% 灰色（straight = 0.5）Multiply：
        // B = [0.1, 0.2, 0.3]，再与背景各占一半 → [0.15, 0.3, 0.45]。
        assert_rgb([out[0], out[1], out[2]], [0.15, 0.3, 0.45]);
        assert!(close(out[3], 1.0));
    }

    #[test]
    fn blend_has_no_effect_over_transparent_backdrop() {
        for mode in [
            BlendMode::Multiply,
            BlendMode::Difference,
            BlendMode::Color,
            BlendMode::Luminosity,
        ] {
            let source = [0.2f32, 0.4, 0.8, 0.5];
            let out = composite_premultiplied(mode, [0.0; 4], source);
            assert_rgb([out[0], out[1], out[2]], [0.2, 0.4, 0.8]);
            assert!(close(out[3], 0.5));
        }
    }

    #[test]
    fn normal_and_add_keep_legacy_premultiplied_semantics() {
        let dst = [0.5f32, 0.25, 0.125, 0.5];
        let src = [0.25f32, 0.25, 0.125, 0.5];
        let normal = composite_premultiplied(BlendMode::Normal, dst, src);
        assert!(close(normal[0], 0.5));
        assert!(close(normal[1], 0.375));
        assert!(close(normal[2], 0.1875));
        assert!(close(normal[3], 0.75));
        let add = composite_premultiplied(BlendMode::Add, dst, src);
        assert_rgb([add[0], add[1], add[2]], [0.75, 0.5, 0.25]);
        assert_eq!(add[3], 1.0);
    }

    #[test]
    fn mask_factor_supports_alpha_luminance_and_invert() {
        let rgba = [0.5, 0.25, 0.75, 0.8];
        assert!(close(mask_factor(MaskMode::Alpha, rgba, false), 0.8));
        assert!(close(mask_factor(MaskMode::Alpha, rgba, true), 0.2));
        let luminance = 0.2126 * 0.5 + 0.7152 * 0.25 + 0.0722 * 0.75;
        assert!(close(
            mask_factor(MaskMode::Luminance, rgba, false),
            luminance * 0.8
        ));
        assert!(close(
            mask_factor(MaskMode::Luminance, rgba, true),
            1.0 - luminance * 0.8
        ));
        assert_eq!(
            mask_factor(MaskMode::Alpha, [0.0, 0.0, 0.0, 0.0], false),
            0.0
        );
        assert_eq!(mask_mode_code(MaskMode::Alpha), 0);
        assert_eq!(mask_mode_code(MaskMode::Luminance), 1);
    }

    #[test]
    fn layer_geometry_clips_plain_layers_but_defers_outer_clip_for_blur() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let clip = Some(Rect::new(0.0, 0.0, 50.0, 50.0));
        let plain = LayerSpec::new(Rect::new(10.0, 10.0, 80.0, 80.0), 0.5);
        let plain_geometry = layer_geometry(&plain, viewport, clip).expect("普通图层");
        assert_eq!(
            plain_geometry.local_bounds,
            Rect::new(10.0, 10.0, 40.0, 40.0)
        );
        assert_eq!(plain_geometry.output_bounds, plain_geometry.local_bounds);

        let blurred =
            LayerSpec::new(Rect::new(10.0, 10.0, 80.0, 80.0), 0.5).with_gaussian_blur(4.0);
        let blurred_geometry = layer_geometry(&blurred, viewport, clip).expect("模糊图层");
        assert_eq!(
            blurred_geometry.local_bounds,
            Rect::new(10.0, 10.0, 80.0, 80.0),
            "模糊前不能截掉 clip 外侧的形状"
        );
        assert_eq!(
            blurred_geometry.output_bounds,
            Rect::new(0.0, 0.0, 50.0, 50.0),
            "模糊光晕按 3σ 半径外扩后，仍受视口与外层 clip 约束"
        );
    }

    #[test]
    fn layer_geometry_blur_expansion_is_clamped_to_viewport_and_clip() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let bounds = Rect::new(82.0, 80.0, 18.0, 20.0);
        let spec = LayerSpec::new(bounds, 1.0).with_gaussian_blur(2.0);
        let geometry = layer_geometry(&spec, viewport, None).expect("模糊图层");
        assert_eq!(geometry.local_bounds, bounds);
        assert_eq!(
            geometry.output_bounds,
            Rect::new(76.0, 74.0, 24.0, 26.0),
            "局部外扩 (76..106, 74..106) 必须被视口裁到 (76..100, 74..100)"
        );

        let clipped = layer_geometry(&spec, viewport, Some(Rect::new(80.0, 0.0, 10.0, 100.0)))
            .expect("裁剪后的模糊图层");
        assert_eq!(clipped.local_bounds, bounds);
        assert_eq!(
            clipped.output_bounds,
            Rect::new(80.0, 74.0, 10.0, 26.0),
            "外层 clip 只作用于最终输出边界"
        );
        assert!(
            layer_geometry(&spec, viewport, Some(Rect::new(0.0, 0.0, 10.0, 10.0))).is_none(),
            "外扩后仍与 clip 不相交时必须 fail closed"
        );
    }

    #[test]
    fn layer_geometry_blur_expands_source_bounds_before_transform() {
        let viewport = Rect::new(0.0, 0.0, 200.0, 200.0);
        let bounds = Rect::new(40.0, 30.0, 20.0, 20.0);
        let spec = LayerSpec::new(bounds, 1.0)
            .with_transform(Affine2D::scale(2.0, 2.0))
            .with_gaussian_blur(2.5);
        let geometry = layer_geometry(&spec, viewport, None).expect("缩放模糊图层");
        assert_eq!(
            geometry.local_bounds, bounds,
            "模糊只能在输出侧外扩，不能扩大图层内容录制区"
        );
        // radius = ceil(3 * 2.5) = 8：先局部外扩 (32,22,36,36)，再 2x 缩放。
        assert_eq!(geometry.output_bounds, Rect::new(64.0, 44.0, 72.0, 72.0));
    }

    #[test]
    fn layer_geometry_does_not_expand_for_zero_or_invalid_blur() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let bounds = Rect::new(10.0, 10.0, 30.0, 20.0);
        let zero = LayerSpec::new(bounds, 1.0).with_gaussian_blur(0.0);
        let geometry = layer_geometry(&zero, viewport, None).expect("无模糊图层");
        assert_eq!(geometry.local_bounds, bounds);
        assert_eq!(geometry.output_bounds, bounds);

        let clip = Some(Rect::new(20.0, 15.0, 40.0, 40.0));
        let clipped = layer_geometry(&zero, viewport, clip).expect("无模糊裁剪图层");
        assert_eq!(clipped.local_bounds, Rect::new(20.0, 15.0, 20.0, 15.0));
        assert_eq!(clipped.output_bounds, clipped.local_bounds);

        let tiny = LayerSpec::new(bounds, 1.0).with_gaussian_blur(0.01);
        let tiny_geometry = layer_geometry(&tiny, viewport, None).expect("最小截断半径");
        assert_eq!(
            tiny_geometry.output_bounds,
            Rect::new(9.0, 9.0, 32.0, 22.0),
            "有效 σ 的截断半径至少为 1 像素"
        );

        for sigma in [-0.1, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            let invalid = LayerSpec::new(bounds, 1.0).with_gaussian_blur(sigma);
            assert!(
                layer_geometry(&invalid, viewport, None).is_none(),
                "sigma={sigma} 必须 fail closed"
            );
        }
    }

    #[test]
    fn layer_geometry_rotates_output_aabb_and_rejects_invalid_specs() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let transform =
            Affine2D::rotation_about(std::f32::consts::FRAC_PI_2, y901_ui::Pos::new(50.0, 50.0));
        let spec = LayerSpec::new(Rect::new(40.0, 20.0, 20.0, 60.0), 1.0).with_transform(transform);
        let geometry = layer_geometry(&spec, viewport, None).expect("旋转图层");
        assert_eq!(geometry.local_bounds, Rect::new(40.0, 20.0, 20.0, 60.0));
        assert!((geometry.output_bounds.x - 20.0).abs() < 1e-4);
        assert!((geometry.output_bounds.y - 40.0).abs() < 1e-4);
        assert!((geometry.output_bounds.w - 60.0).abs() < 1e-4);
        assert!((geometry.output_bounds.h - 20.0).abs() < 1e-4);

        assert!(layer_geometry(
            &LayerSpec::new(Rect::new(0.0, 0.0, 10.0, 10.0), 1.0)
                .with_transform(Affine2D::scale(0.0, 1.0)),
            viewport,
            None
        )
        .is_none());
        assert!(layer_geometry(
            &LayerSpec::new(Rect::new(0.0, 0.0, 10.0, 10.0), 1.0).with_gaussian_blur(-1.0),
            viewport,
            None
        )
        .is_none());
    }

    #[test]
    fn layer_geometry_transforms_only_the_recorded_viewport_local_region() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let spec = LayerSpec::new(Rect::new(-20.0, 0.0, 80.0, 40.0), 1.0)
            .with_transform(Affine2D::translation(50.0, 0.0));
        let geometry = layer_geometry(&spec, viewport, None).expect("部分越界的平移图层");
        assert_eq!(
            geometry.local_bounds,
            Rect::new(0.0, 0.0, 60.0, 40.0),
            "离屏图层目标与视口等大，本地录制区必须裁到视口内"
        );
        assert_eq!(
            geometry.output_bounds,
            Rect::new(50.0, 0.0, 50.0, 40.0),
            "output_bounds 只能覆盖变换后真正被录制的本地内容，不能包含视口外的源像素"
        );

        let clipped = layer_geometry(&spec, viewport, Some(Rect::new(60.0, 10.0, 30.0, 20.0)))
            .expect("外层裁剪只作用于输出边界");
        assert_eq!(
            clipped.local_bounds,
            Rect::new(0.0, 0.0, 60.0, 40.0),
            "扩展图层的本地录制区不先与外层 clip 求交"
        );
        assert_eq!(clipped.output_bounds, Rect::new(60.0, 10.0, 30.0, 20.0));

        let outside = LayerSpec::new(Rect::new(-50.0, 0.0, 40.0, 40.0), 1.0)
            .with_transform(Affine2D::translation(100.0, 0.0));
        assert!(
            layer_geometry(&outside, viewport, None).is_none(),
            "完全位于视口外的本地内容不会被任何视口等大图层目标录制，必须 fail closed"
        );
    }
}
