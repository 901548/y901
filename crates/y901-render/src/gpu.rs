//! 平台无关的 GPU 场景记录层。
//!
//! 本模块把 `RenderCtx` 的绘制调用转换成与 D3D11 后端同布局的实例流，
//! 并负责字形图集脏区、图片纹理引用计数与按纹理切分批次。它不包含任何
//! OpenGL / WebGL / D3D 类型：WebGL2 与 X11 EGL 共用这一份场景语义。
//!
//! 文本度量与字形光栅化仍由 [`SoftBackend`] 持有的 [`FontEngine`] 完成。
//! [`GpuCanvas`] 只借用该引擎，因此同一棵树在 CPU 回退与 GPU 路径上的
//! 字体、字号、基线和换行结果来自同一份实现。

use std::collections::HashMap;
use std::sync::Arc;

use y901_ui::image::{ImageStyle, TextureId};
use y901_ui::theme::Theme;
use y901_ui::{
    Affine2D, BlendMode, Color, FontGeneration, FontMetrics, LayerMask, LayerSpec, Pos, Rect,
    RenderCtx, ShapedLineLayout, ShapedLineMetrics, Size, TextDirection, TextLayoutReportLookup,
    TextMetrics, TextRun, TextStyle, TypographyStyle,
};

#[cfg(feature = "shaping")]
use crate::backend_font::FontSelectionRequest;
use crate::font::{glyph_top, strike_through_y, DirtyRect, FontEngine};
use crate::render_state::RenderState;
#[cfg(feature = "shaping")]
use crate::soft::typography_font_request;
use crate::soft::{styled_legacy_render_style, SoftBackend};

/// WebGL2 / GLES3 共用的实例化场景顶点着色器。
///
/// 每个实例画 6 个顶点（两个三角形），实例数据是 6 个 `vec4`，共 96 字节。
pub const GLSL_SCENE_VERTEX: &str = r#"#version 300 es
layout(location = 0) in vec4 a_pos_size;
layout(location = 1) in vec4 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec4 a_color_end;
layout(location = 4) in vec4 a_gradient;
layout(location = 5) in vec4 a_params;

uniform vec2 u_viewport;

out vec2 v_uv;
out vec4 v_color;
out vec4 v_color_end;
out vec4 v_gradient;
out vec4 v_params;
out vec2 v_local;
out vec2 v_size;
out vec2 v_shape_local;
out vec2 v_shape_size;
out float v_solid;

const vec2 kCorners[6] = vec2[6](
    vec2(0.0, 0.0),
    vec2(1.0, 0.0),
    vec2(0.0, 1.0),
    vec2(1.0, 0.0),
    vec2(1.0, 1.0),
    vec2(0.0, 1.0)
);

void main() {
    vec2 corner = kCorners[gl_VertexID % 6];
    vec2 pixel = a_pos_size.xy + corner * a_pos_size.zw;
    vec2 ndc = vec2(
        pixel.x / u_viewport.x * 2.0 - 1.0,
        1.0 - pixel.y / u_viewport.y * 2.0
    );
    v_uv = a_uv.xy + corner * (a_uv.zw - a_uv.xy);
    v_color = a_color;
    v_color_end = a_color_end;
    v_gradient = a_gradient;
    v_params = a_params;
    v_local = corner;
    v_size = a_pos_size.zw;
    // 圆角图元把原始形状相对裁剪四边形的偏移与完整尺寸放在 a_uv。
    // SDF 必须使用完整形状坐标，不能把裁剪后的四边形重新当作形状本体，
    // 否则沿裁剪边会出现本不存在的圆角。
    bool shadow = a_gradient.z > 1.5 && a_gradient.z < 2.5;
    bool inner_shadow = a_gradient.z > 4.5 && a_gradient.z < 5.5;
    bool rounded = a_params.x > 0.0 || a_params.z > 0.0 || shadow || inner_shadow;
    v_shape_local = rounded
        ? corner * a_pos_size.zw + a_uv.xy
        : corner * a_pos_size.zw;
    v_shape_size = rounded ? a_uv.zw : a_pos_size.zw;
    v_solid = (rounded || (a_uv.x == a_uv.z && a_uv.y == a_uv.w)) ? 1.0 : 0.0;
    gl_Position = vec4(ndc, 0.0, 1.0);
}
"#;

/// WebGL2 / GLES3 共用的实例化场景片元着色器。
///
/// 纯色、SDF 圆角/描边、渐变、字形图集与图片纹理都在这里分支。
pub const GLSL_SCENE_FRAGMENT: &str = r#"#version 300 es
precision highp float;

uniform sampler2D u_atlas;
uniform sampler2D u_image;
uniform sampler2D u_backdrop;
uniform sampler2D u_mask;
uniform float u_gamma;
uniform int u_image_mode;

in vec2 v_uv;
in vec4 v_color;
in vec4 v_color_end;
in vec4 v_gradient;
in vec4 v_params;
in vec2 v_local;
in vec2 v_size;
in vec2 v_shape_local;
in vec2 v_shape_size;
in float v_solid;

out vec4 out_color;

float blend_luminosity(vec3 color) {
    return 0.3 * color.r + 0.59 * color.g + 0.11 * color.b;
}

float blend_saturation(vec3 color) {
    return max(color.r, max(color.g, color.b)) -
        min(color.r, min(color.g, color.b));
}

vec3 blend_clip_color(vec3 color) {
    float l = blend_luminosity(color);
    float n = min(color.r, min(color.g, color.b));
    float x = max(color.r, max(color.g, color.b));
    if (n < 0.0) {
        float denom = l - n;
        if (abs(denom) > 1e-7) {
            color = vec3(l) + (color - vec3(l)) * l / denom;
        }
    }
    if (x > 1.0) {
        float denom = x - l;
        if (abs(denom) > 1e-7) {
            color = vec3(l) + (color - vec3(l)) * (1.0 - l) / denom;
        }
    }
    return clamp(color, 0.0, 1.0);
}

vec3 blend_set_luminosity(vec3 color, float lum) {
    return blend_clip_color(color + vec3(lum - blend_luminosity(color)));
}

vec3 blend_set_saturation(vec3 color, float sat) {
    float mn = min(color.r, min(color.g, color.b));
    float mx = max(color.r, max(color.g, color.b));
    if (mx <= mn) {
        return vec3(0.0);
    }
    float md = max(min(color.r, color.g), min(max(color.r, color.g), color.b));
    float mid = (md - mn) * sat / (mx - mn);
    vec3 out_color = vec3(0.0);
    out_color.r = color.r == mx ? sat : (color.r == mn ? 0.0 : mid);
    out_color.g = color.g == mx ? sat : (color.g == mn ? 0.0 : mid);
    out_color.b = color.b == mx ? sat : (color.b == mn ? 0.0 : mid);
    return out_color;
}

float blend_channel(int mode, float cb, float cs) {
    float value = cs;
    if (mode == 2) {
        value = cb * cs;
    } else if (mode == 3) {
        value = cb + cs - cb * cs;
    } else if (mode == 4) {
        value = cb <= 0.5
            ? 2.0 * cb * cs
            : 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs);
    } else if (mode == 5) {
        value = min(cb, cs);
    } else if (mode == 6) {
        value = max(cb, cs);
    } else if (mode == 7) {
        if (cb <= 0.0) {
            value = 0.0;
        } else if (cs >= 1.0) {
            value = 1.0;
        } else {
            value = min(cb / (1.0 - cs), 1.0);
        }
    } else if (mode == 8) {
        if (cb >= 1.0) {
            value = 1.0;
        } else if (cs <= 0.0) {
            value = 0.0;
        } else {
            value = 1.0 - min((1.0 - cb) / cs, 1.0);
        }
    } else if (mode == 9) {
        value = cs <= 0.5
            ? 2.0 * cb * cs
            : 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs);
    } else if (mode == 10) {
        if (cs <= 0.5) {
            value = cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
        } else {
            float d = cb <= 0.25
                ? ((16.0 * cb - 12.0) * cb + 4.0) * cb
                : sqrt(cb);
            value = cb + (2.0 * cs - 1.0) * (d - cb);
        }
    } else if (mode == 11) {
        value = abs(cb - cs);
    } else if (mode == 12) {
        value = cb + cs - 2.0 * cb * cs;
    }
    return clamp(value, 0.0, 1.0);
}

vec3 blend_unpremultiplied(int mode, vec3 cb, vec3 cs) {
    if (mode == 1) {
        return clamp(cb + cs, 0.0, 1.0);
    }
    if (mode == 13) {
        return blend_set_luminosity(
            blend_set_saturation(cs, blend_saturation(cb)),
            blend_luminosity(cb)
        );
    }
    if (mode == 14) {
        return blend_set_luminosity(
            blend_set_saturation(cb, blend_saturation(cs)),
            blend_luminosity(cb)
        );
    }
    if (mode == 15) {
        return blend_set_luminosity(cs, blend_luminosity(cb));
    }
    if (mode == 16) {
        return blend_set_luminosity(cb, blend_luminosity(cs));
    }
    return vec3(
        blend_channel(mode, cb.r, cs.r),
        blend_channel(mode, cb.g, cs.g),
        blend_channel(mode, cb.b, cs.b)
    );
}

vec4 composite_premultiplied(int mode, vec4 dst, vec4 src) {
    dst = clamp(dst, 0.0, 1.0);
    src = clamp(src, 0.0, 1.0);
    float sa = src.a;
    if (sa <= 0.0) {
        return dst;
    }
    float da = dst.a;
    if (mode == 0) {
        float inv_sa = 1.0 - sa;
        return clamp(src + dst * inv_sa, 0.0, 1.0);
    }
    if (mode == 1) {
        return clamp(dst + src, 0.0, 1.0);
    }
    vec3 cs = src.rgb / sa;
    vec3 cb = da > 0.0 ? dst.rgb / da : vec3(0.0);
    vec3 blended = blend_unpremultiplied(mode, cb, cs);
    vec3 out_rgb = sa * (1.0 - da) * cs
        + sa * da * blended
        + (1.0 - sa) * da * cb;
    return vec4(clamp(out_rgb, 0.0, 1.0), clamp(sa + da * (1.0 - sa), 0.0, 1.0));
}

void main() {
    // mode 2 = composite a premultiplied offscreen layer. The source already
    // carries premultiplied RGB, so group opacity scales all four channels once.
    if (u_image_mode == 2) {
        out_color = texture(u_image, v_uv) * v_params.w;
        return;
    }
    // mode 4 = one separable 65-tap Gaussian pass over an offscreen target.
    // gradient = (dir_x, dir_y, sigma, step), uv = top-down target rect.
    if (u_image_mode == 4) {
        vec2 pixel = v_uv * u_viewport;
        vec2 dir = v_gradient.xy;
        float sigma = max(v_gradient.z, 1e-6);
        float step_px = v_gradient.w;
        vec4 accum = vec4(0.0);
        float weight_sum = 0.0;
        for (int tap = 0; tap < 65; ++tap) {
            float offset = (float(tap) - 32.0) * step_px;
            vec2 sample_pixel = pixel + dir * offset;
            vec2 sample_uv = vec2(
                sample_pixel.x / u_viewport.x,
                1.0 - sample_pixel.y / u_viewport.y
            );
            vec4 sample_color = vec4(0.0);
            if (all(greaterThanEqual(sample_uv, vec2(0.0))) &&
                all(lessThanEqual(sample_uv, vec2(1.0)))) {
                sample_color = texture(u_image, sample_uv);
            }
            float weight = exp(-0.5 * offset * offset / (sigma * sigma));
            accum += sample_color * weight;
            weight_sum += weight;
        }
        out_color = accum / max(weight_sum, 1e-12);
        return;
    }
    // mode 3 = full layer composite (mask, affine, W3C blend).
    // color = inverse linear matrix (a,b,c,d),
    // gradient = (tx, ty, blend_code, mask_mode), color_end = mask rect,
    // params = (unused, invert, unused, opacity).
    if (u_image_mode == 3) {
        vec2 pixel = v_uv * u_viewport;
        vec4 inv = v_color;
        vec2 local = vec2(
            inv.x * pixel.x + inv.z * pixel.y + v_gradient.x,
            inv.y * pixel.x + inv.w * pixel.y + v_gradient.y
        );
        vec2 layer_uv = vec2(
            local.x / u_viewport.x,
            1.0 - local.y / u_viewport.y
        );
        vec4 source = vec4(0.0);
        if (all(greaterThanEqual(layer_uv, vec2(0.0))) &&
            all(lessThanEqual(layer_uv, vec2(1.0)))) {
            source = texture(u_image, layer_uv);
        }
        source *= clamp(v_params.w, 0.0, 1.0);

        int mask_mode = int(floor(v_gradient.w + 0.5));
        if (mask_mode >= 0) {
            vec2 mask_uv = (pixel - v_color_end.xy) / v_color_end.zw;
            vec4 mask_sample = vec4(0.0);
            if (all(greaterThanEqual(mask_uv, vec2(0.0))) &&
                all(lessThanEqual(mask_uv, vec2(1.0)))) {
                mask_sample = clamp(texture(u_mask, mask_uv), 0.0, 1.0);
            }
            float mask_value = mask_sample.a;
            if (mask_mode == 1) {
                mask_value = dot(mask_sample.rgb, vec3(0.2126, 0.7152, 0.0722))
                    * mask_sample.a;
            }
            mask_value = clamp(mask_value, 0.0, 1.0);
            if (v_params.y > 0.5) {
                mask_value = 1.0 - mask_value;
            }
            source *= mask_value;
        }

        vec4 backdrop = texture(
            u_backdrop,
            vec2(pixel.x / u_viewport.x, 1.0 - pixel.y / u_viewport.y)
        );
        int blend_code = int(floor(v_gradient.z + 0.5));
        out_color = composite_premultiplied(blend_code, backdrop, source);
        return;
    }
    float sdf_cov = 1.0;
    if (v_params.x > 0.0 || v_params.z > 0.0 ||
        (v_gradient.z > 1.5 && v_gradient.z < 2.5) ||
        (v_gradient.z > 4.5 && v_gradient.z < 5.5)) {
        vec2 half_size = v_shape_size * 0.5;
        vec2 p = v_shape_local - half_size;
        float r = clamp(v_params.x, 0.0, min(half_size.x, half_size.y));
        float soft = max(v_params.y, 0.001);
        if (v_params.z > 0.0) {
            vec2 q = abs(p) - half_size + r;
            float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            float w = v_params.z;
            sdf_cov = clamp(0.5 - (abs(d) - w * 0.5) / soft, 0.0, 1.0);
        } else if (v_gradient.z > 4.5 && v_gradient.z < 5.5) {
            vec2 q = abs(p) - half_size + r;
            float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            float inside_cov = clamp(0.5 - d, 0.0, 1.0);
            float spread = v_gradient.w;
            vec2 hole_half = half_size - vec2(spread);
            if (hole_half.x > 0.0 && hole_half.y > 0.0) {
                float hole_r = clamp(r - spread, 0.0, min(hole_half.x, hole_half.y));
                vec2 ps = v_shape_local - v_gradient.xy - half_size;
                vec2 qs = abs(ps) - hole_half + hole_r;
                float sd = min(max(qs.x, qs.y), 0.0) + length(max(qs, 0.0)) - hole_r;
                sdf_cov = inside_cov * clamp(0.5 + sd / soft, 0.0, 1.0);
            } else {
                // 正 spread 把未阴影孔洞收紧为空：原形状内部全部进入投影。
                sdf_cov = inside_cov;
            }
        } else if (v_gradient.z > 1.5 && v_gradient.z < 2.5) {
            float spread = v_gradient.w;
            vec2 shadow_half = half_size + vec2(spread);
            if (shadow_half.x <= 0.0 || shadow_half.y <= 0.0) {
                discard;
            }
            float shadow_r = clamp(r + spread, 0.0, min(shadow_half.x, shadow_half.y));
            vec2 qs = abs(p) - shadow_half + shadow_r;
            float sd = min(max(qs.x, qs.y), 0.0) + length(max(qs, 0.0)) - shadow_r;
            sdf_cov = clamp(0.5 - sd / soft, 0.0, 1.0);
        } else {
            vec2 q = abs(p) - half_size + r;
            float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            sdf_cov = clamp(0.5 - d / soft, 0.0, 1.0);
        }
        if (sdf_cov <= 0.0) {
            discard;
        }
    }

    if (u_image_mode != 0) {
        vec4 tex = textureLod(u_image, v_uv, v_gradient.x);
        float a = v_color.a * tex.a;
        out_color = vec4(v_color.rgb * tex.rgb * a, a) * v_params.w;
        return;
    }
    if (v_gradient.z > 0.5 && v_gradient.z < 1.5) {
        vec2 px = v_local * v_size;
        float t = clamp(dot(px, v_gradient.xy) + v_gradient.w, 0.0, 1.0);
        vec4 c = mix(v_color, v_color_end, t);
        out_color = vec4(c.rgb * c.a, c.a) * sdf_cov * v_params.w;
        return;
    }
    if (v_gradient.z > 2.5 && v_gradient.z < 3.5) {
        vec2 px = v_local * v_size;
        float radius = max(v_gradient.w, 0.000001);
        float t = clamp(length(px - v_gradient.xy) / radius, 0.0, 1.0);
        vec4 c = mix(v_color, v_color_end, t);
        out_color = vec4(c.rgb * c.a, c.a) * sdf_cov * v_params.w;
        return;
    }
    if (v_gradient.z > 3.5 && v_gradient.z < 4.5) {
        vec2 px = v_local * v_size;
        vec2 d = px - v_gradient.xy;
        float t = 0.0;
        if (dot(d, d) > 1e-12) {
            t = fract((atan(d.y, d.x) - v_gradient.w) / 6.283185307179586);
        }
        vec4 c = mix(v_color, v_color_end, t);
        out_color = vec4(c.rgb * c.a, c.a) * sdf_cov * v_params.w;
        return;
    }
    if (v_solid > 0.5) {
        out_color = vec4(v_color.rgb * v_color.a, v_color.a) * sdf_cov * v_params.w;
        return;
    }
    vec3 cov = clamp(texture(u_atlas, v_uv).rgb, 0.0, 1.0);
    cov = pow(cov, vec3(u_gamma));
    float a = v_color.a * dot(cov, vec3(1.0 / 3.0));
    out_color = vec4(v_color.rgb * v_color.a * cov, a) * sdf_cov * v_params.w;
}
"#;

/// 一个 GPU 绘制实例（轴对齐四边形）。
///
/// 字段顺序与 D3D11 后端的 `Instance` 完全一致：96 字节 = 24 个 `f32`。
/// WebGL2 / GLES3 后端按 6 个 `vec4` 属性读取它。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuInstance {
    /// 左上角像素坐标。
    pub pos: [f32; 2],
    /// 像素尺寸。
    pub size: [f32; 2],
    /// 图集 UV 矩形 `[u0, v0, u1, v1]`；`xy == zw` 表示纯色/渐变。
    ///
    /// 对圆角/阴影图元，本字段私有约定为
    /// `[quad_left - shape_left, quad_top - shape_top, shape_width, shape_height]`，
    /// 使裁剪只缩小绘制四边形，不改变 SDF 所描述的原形状。
    pub uv_rect: [f32; 4],
    /// 主色（渐变起点、字形颜色）。
    pub color: [f32; 4],
    /// 渐变终点色。
    pub color_end: [f32; 4],
    /// `(a, b, mode, c)`：mode=0 纯色/字形；mode=1 线性渐变
    /// `(gx, gy, 1, bias)`；mode=2 线性衰减外阴影
    /// `(0, 0, 2, spread)`；mode=3 径向渐变
    /// `(center_x_local, center_y_local, 3, radius)`；mode=4 锥形渐变
    /// `(center_x_local, center_y_local, 4, start_angle)`；mode=5 线性衰减内阴影
    /// `(offset_x, offset_y, 5, spread)`，偏移以原形状局部设备像素为单位。
    /// 图片批次把离散 mip LOD 编码在 `gradient.x`，其余分量保持 0。
    /// 阴影的 `spread` 是设备像素下的投射形状扩展量；局部坐标以可见裁剪四边形
    /// 左上角为原点，使裁剪不改变原有渐变相位或 SDF 基准。
    pub gradient: [f32; 4],
    /// `(radius, softness, stroke_width, opacity)`；外/内阴影使用
    /// `stroke_width=0` 且 `softness=max(2*blur, 1)`。
    pub params: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<GpuInstance>() == 96);

/// 把连续实例直接暴露为 GLES3 / WebGL2 可上传的字节视图。
///
/// `GpuInstance` 是 `#[repr(C)]` 且只含 `f32`，编译期断言保证布局为 96 字节。
/// 返回的字节按主机端字节序排列，与 `glBufferData` / `bufferData` 的原生浮点
/// 布局一致；本函数不复制、不分配。
pub fn instances_as_bytes(instances: &[GpuInstance]) -> &[u8] {
    // SAFETY: `GpuInstance` 的字段全是已初始化的 `f32`，没有引用、指针或无效位模式；
    // `repr(C)` + 96 字节断言保证切片是连续的 24 个 `f32`。`u8` 对齐要求为 1，
    // 因此从实例切片起始地址按字节读取整个切片是合法的，且返回生命周期受入参约束。
    unsafe {
        core::slice::from_raw_parts(
            instances.as_ptr().cast::<u8>(),
            core::mem::size_of_val(instances),
        )
    }
}

impl GpuInstance {
    /// 纯色或字形实例。
    pub fn solid(pos: [f32; 2], size: [f32; 2], uv_rect: [f32; 4], color: [f32; 4]) -> Self {
        Self {
            pos,
            size,
            uv_rect,
            color,
            color_end: color,
            gradient: [0.0, 0.0, 0.0, 0.0],
            params: [0.0, 1.0, 0.0, 1.0],
        }
    }

    /// 圆角矩形实例。
    pub fn round_rect(pos: [f32; 2], size: [f32; 2], color: [f32; 4], radius: f32) -> Self {
        Self::round_rect_with_bounds(pos, size, pos, size, color, radius)
    }

    /// 圆角填充：`pos/size` 是裁剪后的可见四边形，`shape_pos/shape_size`
    /// 是 SDF 的原始形状边界。
    fn round_rect_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        radius: f32,
    ) -> Self {
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, r > 0.0);
        let mut inst = Self::solid(pos, size, uv, color);
        inst.params = [r, 1.0, 0.0, 1.0];
        inst
    }

    /// 圆角 + 线性渐变实例。
    pub fn gradient_round_rect(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
        radius: f32,
    ) -> Self {
        Self::gradient_round_rect_with_bounds(pos, size, pos, size, from, to, dir, radius)
    }

    /// 圆角渐变：绘制四边形与 SDF/渐变基准形状分开，便于裁剪。
    #[allow(clippy::too_many_arguments)]
    fn gradient_round_rect_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
        radius: f32,
    ) -> Self {
        let mut inst =
            Self::gradient_rect_with_basis(pos, size, shape_pos, shape_size, from, to, dir);
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        inst.uv_rect = shape_metadata(pos, shape_pos, shape_size, r > 0.0);
        inst.params = [r, 1.0, 0.0, 1.0];
        inst
    }

    /// 圆角描边实例。
    pub fn round_stroke(
        pos: [f32; 2],
        size: [f32; 2],
        color: [f32; 4],
        width: f32,
        radius: f32,
    ) -> Self {
        Self::round_stroke_with_bounds(pos, size, pos, size, color, width, radius)
    }

    fn round_stroke_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        width: f32,
        radius: f32,
    ) -> Self {
        let width = width.max(0.0);
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, r > 0.0 || width > 0.0);
        let mut inst = Self::solid(pos, size, uv, color);
        inst.params = [r, 1.0, width, 1.0];
        inst
    }

    /// 线性衰减外阴影实例：`pos/size` 是裁剪后的可见四边形，
    /// `shape_pos/shape_size` 是平移后的原始圆角矩形 SDF 形状。
    #[allow(clippy::too_many_arguments)]
    fn shadow_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        radius: f32,
        softness: f32,
        spread: f32,
    ) -> Self {
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, true);
        Self {
            pos,
            size,
            uv_rect: uv,
            color,
            color_end: color,
            gradient: [0.0, 0.0, 2.0, spread],
            params: [r, softness.max(0.001), 0.0, 1.0],
        }
    }

    /// 线性衰减内阴影实例：`pos/size` 是裁剪后的可见四边形，
    /// `shape_pos/shape_size` 是原圆角矩形 SDF 形状；`offset` 是投射形状相对
    /// 原形状的局部设备像素平移，编码在 `gradient.xy` 中。
    #[allow(clippy::too_many_arguments)]
    fn inner_shadow_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        radius: f32,
        offset: [f32; 2],
        softness: f32,
        spread: f32,
    ) -> Self {
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, true);
        Self {
            pos,
            size,
            uv_rect: uv,
            color,
            color_end: color,
            gradient: [offset[0], offset[1], 5.0, spread],
            params: [r, softness.max(0.001), 0.0, 1.0],
        }
    }

    /// 线性渐变实例。
    pub fn gradient_rect(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
    ) -> Self {
        Self::gradient_rect_with_basis(pos, size, pos, size, from, to, dir)
    }

    fn gradient_rect_with_basis(
        pos: [f32; 2],
        size: [f32; 2],
        basis_pos: [f32; 2],
        basis_size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
    ) -> Self {
        let len2 = dir[0] * dir[0] + dir[1] * dir[1];
        if len2 <= f32::EPSILON
            || size[0] <= 0.0
            || size[1] <= 0.0
            || basis_size[0] <= 0.0
            || basis_size[1] <= 0.0
        {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        let mut t_min = f32::MAX;
        let mut t_max = f32::MIN;
        for (cx, cy) in [
            (0.0, 0.0),
            (basis_size[0], 0.0),
            (0.0, basis_size[1]),
            (basis_size[0], basis_size[1]),
        ] {
            let t = (cx * dir[0] + cy * dir[1]) / len2;
            t_min = t_min.min(t);
            t_max = t_max.max(t);
        }
        let span = t_max - t_min;
        if span <= f32::EPSILON {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        let gx = dir[0] / (len2 * span);
        let gy = dir[1] / (len2 * span);
        let offset_x = pos[0] - basis_pos[0];
        let offset_y = pos[1] - basis_pos[1];
        Self {
            pos,
            size,
            uv_rect: [0.0; 4],
            color: from,
            color_end: to,
            gradient: [gx, gy, 1.0, offset_x * gx + offset_y * gy - t_min / span],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }

    /// 径向渐变实例：`center` 是设备空间的原始圆心，编码时转换为相对可见
    /// 裁剪四边形左上角的局部坐标，保证裁剪后相位不变。
    fn radial_gradient(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        center: [f32; 2],
        radius: f32,
    ) -> Self {
        let local = [center[0] - pos[0], center[1] - pos[1]];
        if size[0] <= 0.0
            || size[1] <= 0.0
            || !pos.iter().all(|value| value.is_finite())
            || !size.iter().all(|value| value.is_finite())
            || !center.iter().all(|value| value.is_finite())
            || !local.iter().all(|value| value.is_finite())
            || !radius.is_finite()
            || radius <= 0.0
        {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        Self {
            pos,
            size,
            uv_rect: [0.0; 4],
            color: from,
            color_end: to,
            gradient: [local[0], local[1], 3.0, radius],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }

    /// 锥形渐变实例：`center` 是设备空间的原始圆心，`start_angle` 为弧度并
    /// 规范化到 `[0, 2π)`；圆心同样相对可见裁剪四边形编码。
    fn conical_gradient(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        center: [f32; 2],
        start_angle: f32,
    ) -> Self {
        let local = [center[0] - pos[0], center[1] - pos[1]];
        if size[0] <= 0.0
            || size[1] <= 0.0
            || !pos.iter().all(|value| value.is_finite())
            || !size.iter().all(|value| value.is_finite())
            || !center.iter().all(|value| value.is_finite())
            || !local.iter().all(|value| value.is_finite())
            || !start_angle.is_finite()
        {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        Self {
            pos,
            size,
            uv_rect: [0.0; 4],
            color: from,
            color_end: to,
            gradient: [
                local[0],
                local[1],
                4.0,
                start_angle.rem_euclid(std::f32::consts::TAU),
            ],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }
}

/// 圆角 SDF 的私有形状元数据，占用非纹理图元的 `uv_rect` 槽。
fn shape_metadata(
    quad_pos: [f32; 2],
    shape_pos: [f32; 2],
    shape_size: [f32; 2],
    enabled: bool,
) -> [f32; 4] {
    if enabled {
        [
            quad_pos[0] - shape_pos[0],
            quad_pos[1] - shape_pos[1],
            shape_size[0],
            shape_size[1],
        ]
    } else {
        [0.0; 4]
    }
}

fn finite_gradient_rect(rect: Rect) -> bool {
    crate::render_state::finite_rect(rect).is_some_and(|rect| rect.w > 0.0 && rect.h > 0.0)
}

fn finite_gradient_color(color: Color) -> bool {
    color.r.is_finite() && color.g.is_finite() && color.b.is_finite() && color.a.is_finite()
}

/// 图集脏矩形（像素坐标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasUpdate {
    /// 左上角 X。
    pub x: u32,
    /// 左上角 Y。
    pub y: u32,
    /// 宽。
    pub w: u32,
    /// 高。
    pub h: u32,
}

impl AtlasUpdate {
    fn from_dirty(d: DirtyRect) -> Self {
        Self {
            x: d.x,
            y: d.y,
            w: d.width,
            h: d.height,
        }
    }

    /// 脏区是否非空且完全落在 `atlas_size × atlas_size` 内。
    ///
    /// 字体引擎的脏区理论上天然合法，但 GPU 上传会直接把它变成
    /// `texSubImage2D` 的偏移/尺寸；跨后端统一在这里做边界判定，
    /// 避免某个后端的越界或 0 尺寸更新污染 GL/D3D 状态。
    pub fn is_in_bounds(self, atlas_size: u32) -> bool {
        self.w > 0
            && self.h > 0
            && self.x < atlas_size
            && self.y < atlas_size
            && self
                .x
                .checked_add(self.w)
                .is_some_and(|right| right <= atlas_size)
            && self
                .y
                .checked_add(self.h)
                .is_some_and(|bottom| bottom <= atlas_size)
    }
}

/// 一帧的字形图集增量快照。
///
/// **唯一生产入口**是 [`AtlasDelta::commit`]：它从 `FontEngine` 消耗一次脏区，
/// 过滤非法矩形，并把"覆盖整张图集"归一化为 `reset = true`。
/// 后端不得再调用 `take_dirty()`，也不得重新排序、合并或过滤已经提交的矩形。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AtlasDelta {
    /// 图集边长（像素）。
    pub size: u32,
    /// 是否整张重建；为 `true` 时必须忽略 `updates`。
    pub reset: bool,
    /// 本帧需要上传的脏矩形，顺序与字体引擎产出顺序一致。
    pub updates: Vec<AtlasUpdate>,
}

impl AtlasDelta {
    /// 从字体引擎提交本帧图集增量。
    ///
    /// 这是**唯一**允许调用 [`FontEngine::take_dirty`] 的入口。调用一次后，
    /// 同一引擎的脏区队列即为空；下一帧必须重新光栅化才会产生新脏区。
    pub fn commit(font: &mut dyn FontEngine) -> Self {
        let (reset, dirty) = font.take_dirty();
        let size = font.atlas_size();
        Self::from_parts(
            size,
            reset,
            dirty.into_iter().map(AtlasUpdate::from_dirty).collect(),
        )
    }

    /// 从已有矩形构造并归一化。
    ///
    /// 规则：
    /// - `reset = true` 时清空 `updates`；
    /// - 过滤零尺寸、越界和 `u32::MAX` 溢出的矩形；
    /// - 唯一一条覆盖整张图集的矩形归一化为 `reset = true`；
    /// - 其余情况保留原有顺序。
    pub fn from_parts(size: u32, reset: bool, mut updates: Vec<AtlasUpdate>) -> Self {
        if reset {
            updates.clear();
        } else {
            updates.retain(|update| update.is_in_bounds(size));
            if updates.len() == 1 {
                let only = updates[0];
                if only.x == 0 && only.y == 0 && only.w == size && only.h == size {
                    return Self {
                        size,
                        reset: true,
                        updates: Vec::new(),
                    };
                }
            }
        }
        Self {
            size,
            reset,
            updates,
        }
    }
}

/// 本帧新建或需要重新上传的图片纹理。
#[derive(Clone, Debug)]
pub struct ImageUpload {
    /// 后端分配的稳定纹理 id（从 1 开始）。
    pub id: u64,
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
    /// RGBA8 像素。`Arc` 让上传记录与场景内部存储共享，不复制图像。
    pub rgba: Arc<[u8]>,
}

/// 一帧的 GPU 元数据，由 [`GpuScene::finish`] 产出。
#[derive(Clone, Debug, Default)]
pub struct GpuFrameMeta {
    /// 图集边长（像素）。
    pub atlas_size: u32,
    /// 图集是否整张重建（字体切换 / 上下文恢复）。
    pub atlas_reset: bool,
    /// 本帧需要上传的图集脏区。
    pub atlas_updates: Vec<AtlasUpdate>,
    /// 本帧新建或需要重传的图片纹理。
    pub image_uploads: Vec<ImageUpload>,
    /// 本帧释放的图片纹理 id。
    pub released_images: Vec<u64>,
    /// 本帧实例数（诊断）。
    pub instance_count: usize,
}

/// 按纹理切分后的绘制批次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuBatch {
    /// 起始实例下标。
    pub start: u32,
    /// 实例数量。
    pub count: u32,
    /// `None` = 字形图集；`Some(id)` = 图片纹理。
    pub image: Option<u64>,
}

/// 一个有效离屏图层在实例流中的区间与合成参数。
///
/// `bounds` 已在录制时与视口和当前裁剪链求交，单位是设备像素，不随
/// `push_transform` 缩放。`opacity` 已规整到 `[0, 1]`，只在图层合成到父层时
/// 作用一次；`depth` 从 0 开始表示嵌套深度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuLayer {
    /// 图层实例区间起点（含）。
    pub start: u32,
    /// 图层实例区间终点（不含）。
    pub end: u32,
    /// 与视口和当前 clip 求交后的有效设备像素边界。
    pub bounds: Rect,
    /// 组透明度。
    pub opacity: f32,
    /// 从零开始的嵌套深度。
    pub depth: u16,
}

/// 离屏图层弹栈时使用的完整合成参数。
///
/// 不含组透明度：透明度仍保存在 [`GpuLayer::opacity`]，避免与图层区间和
/// 深度信息重复。`output_bounds` 是父目标设备像素下最终允许写入的边界，
/// 已经过当前裁剪链；`mask.rect` 同样使用父目标设备像素坐标。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuLayerComposite {
    /// 合成到父目标时使用的 W3C 混合模式。
    pub blend: BlendMode,
    /// 可选遮罩；其纹理必须已经存在于当前场景的图片纹理表中。
    pub mask: Option<LayerMask>,
    /// 可选仿射变换，将图层局部设备坐标映射到父设备坐标。
    pub transform: Option<Affine2D>,
    /// 最终合成到父目标时允许写入的设备像素边界。
    pub output_bounds: Rect,
    /// 合成前在图层局部空间中执行的 σ 高斯模糊；`0.0` 表示不模糊。
    pub blur: f32,
}

impl GpuLayerComposite {
    fn legacy_normal(layer: &GpuLayer) -> Self {
        Self {
            blend: BlendMode::Normal,
            mask: None,
            transform: None,
            output_bounds: layer.bounds,
            blur: 0.0,
        }
    }
}

/// GPU 后端执行图层隔离所需的顺序绘制指令。
///
/// 指令流保证 `BeginLayer`/`EndLayer` 严格嵌套；`Draw` 批次的区间不会跨越
/// 图层边界。没有图层时，`Draw` 与既有 `batches_iter()` 的批次一一对应。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GpuRenderOp {
    /// 绑定该层离屏目标，按透明清屏并开始录制。
    BeginLayer(GpuLayer),
    /// 将给定实例批次画到当前目标。
    Draw(GpuBatch),
    /// 将栈顶图层按组透明度和 `Normal` 模式合成回父目标。
    EndLayer(GpuLayer),
    /// 将栈顶图层按组透明度和指定混合模式合成回父目标。
    ///
    /// `Normal` 仍使用 [`GpuRenderOp::EndLayer`]；该变体用于 `Add` 等非默认
    /// 模式。层隔离、实例区间和区间闭合规则与 `EndLayer` 相同。
    EndLayerWithBlend(GpuLayer, BlendMode),
    /// 将栈顶图层按遮罩、仿射、模糊、完整 W3C 混合模式合成回父目标。
    ///
    /// 无扩展能力且为 `Normal`/`Add` 的图层继续使用 [`GpuRenderOp::EndLayer`]
    /// 或 [`GpuRenderOp::EndLayerWithBlend`] 的既有快路径；只有真正需要通用
    /// 合成时才使用本变体。
    EndLayerWithComposite(GpuLayer, GpuLayerComposite),
}

/// 把实例批次与嵌套图层区间整理成可顺序执行的绘制指令。
///
/// `layers` 必须来自合法录制：区间不交叉、按 LIFO 嵌套，且 `start < end`。
/// 函数仍会收敛越界区间并填充批次空洞，以便后端与测试安全处理边界输入。
pub fn plan_gpu_render_ops(
    instance_count: usize,
    batches: &[GpuBatch],
    layers: &[GpuLayer],
) -> Vec<GpuRenderOp> {
    plan_gpu_render_ops_impl(instance_count, batches, layers, &[])
}

fn plan_gpu_render_ops_impl(
    instance_count: usize,
    batches: &[GpuBatch],
    layers: &[GpuLayer],
    composites: &[GpuLayerComposite],
) -> Vec<GpuRenderOp> {
    if instance_count == 0 {
        return Vec::new();
    }
    let instance_count_u32 = instance_count.min(u32::MAX as usize) as u32;

    // 归一化基础批次，保证 0..instance_count 的每个实例都恰好属于一个区间。
    let mut base_batches = Vec::new();
    if batches.is_empty() {
        base_batches.push(GpuBatch {
            start: 0,
            count: instance_count_u32,
            image: None,
        });
    } else {
        let mut cursor = 0usize;
        for batch in batches {
            let start = (batch.start as usize).min(instance_count);
            let end = start
                .saturating_add(batch.count as usize)
                .min(instance_count);
            if start > cursor {
                base_batches.push(GpuBatch {
                    start: cursor as u32,
                    count: (start - cursor) as u32,
                    image: None,
                });
            }
            if end > start {
                base_batches.push(GpuBatch {
                    start: start as u32,
                    count: (end - start) as u32,
                    image: batch.image,
                });
            }
            cursor = cursor.max(end);
        }
        if cursor < instance_count {
            base_batches.push(GpuBatch {
                start: cursor as u32,
                count: (instance_count - cursor) as u32,
                image: None,
            });
        }
    }

    let mut spans = Vec::with_capacity(layers.len());
    let mut span_composites = Vec::with_capacity(layers.len());
    for (index, layer) in layers.iter().enumerate() {
        let start = (layer.start as usize).min(instance_count);
        let end = (layer.end as usize).min(instance_count);
        if start < end {
            spans.push(GpuLayer {
                start: start as u32,
                end: end as u32,
                bounds: layer.bounds,
                opacity: layer.opacity,
                depth: layer.depth,
            });
            span_composites.push(
                composites
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| GpuLayerComposite::legacy_normal(layer)),
            );
        }
    }
    if spans.is_empty() {
        return base_batches.into_iter().map(GpuRenderOp::Draw).collect();
    }

    // 同一位置开始：外层（depth 小）先开始；同一位置结束：内层（depth 大）先结束。
    let mut starts: Vec<usize> = (0..spans.len()).collect();
    starts.sort_by_key(|&index| (spans[index].start, spans[index].depth, index));
    let mut ends = starts.clone();
    ends.sort_by_key(|&index| {
        (
            spans[index].end,
            std::cmp::Reverse(spans[index].depth),
            std::cmp::Reverse(index),
        )
    });

    let mut ops = Vec::with_capacity(base_batches.len() + spans.len() * 2);
    let mut batch_index = 0usize;
    let mut start_index = 0usize;
    let mut end_index = 0usize;
    let mut cursor = 0usize;
    let end_op = |span_index: usize| {
        let layer = spans[span_index];
        let composite = span_composites[span_index];
        let legacy_fast = composite.mask.is_none()
            && composite.transform.is_none()
            && composite.blur == 0.0
            && composite.output_bounds == layer.bounds;
        if !legacy_fast {
            GpuRenderOp::EndLayerWithComposite(layer, composite)
        } else {
            match composite.blend {
                BlendMode::Normal => GpuRenderOp::EndLayer(layer),
                BlendMode::Add => GpuRenderOp::EndLayerWithBlend(layer, composite.blend),
                _ => GpuRenderOp::EndLayerWithComposite(layer, composite),
            }
        }
    };

    while cursor < instance_count {
        while end_index < ends.len() && spans[ends[end_index]].end as usize == cursor {
            ops.push(end_op(ends[end_index]));
            end_index += 1;
        }
        while start_index < starts.len() && spans[starts[start_index]].start as usize == cursor {
            ops.push(GpuRenderOp::BeginLayer(spans[starts[start_index]]));
            start_index += 1;
        }
        while batch_index < base_batches.len() {
            let batch = base_batches[batch_index];
            let end = batch.start as usize + batch.count as usize;
            if end > cursor {
                break;
            }
            batch_index += 1;
        }
        let batch = base_batches.get(batch_index).copied();
        let batch_end = batch
            .map(|batch| (batch.start as usize + batch.count as usize).min(instance_count))
            .unwrap_or(instance_count);
        let next_start = starts
            .get(start_index)
            .map(|&index| spans[index].start as usize)
            .unwrap_or(instance_count);
        let next_end = ends
            .get(end_index)
            .map(|&index| spans[index].end as usize)
            .unwrap_or(instance_count);
        let next = [batch_end, next_start, next_end]
            .into_iter()
            .filter(|&position| position > cursor)
            .min()
            .unwrap_or(instance_count);
        let count = (next - cursor).min(u32::MAX as usize) as u32;
        if count > 0 {
            let image = batch.and_then(|batch| batch.image);
            let draw = GpuBatch {
                start: cursor as u32,
                count,
                image,
            };
            if let Some(GpuRenderOp::Draw(previous)) = ops.last_mut() {
                if previous.image == image
                    && previous.start.saturating_add(previous.count) == draw.start
                {
                    previous.count = previous.count.saturating_add(draw.count);
                } else {
                    ops.push(GpuRenderOp::Draw(draw));
                }
            } else {
                ops.push(GpuRenderOp::Draw(draw));
            }
        }
        cursor = next;
    }

    while end_index < ends.len() {
        ops.push(end_op(ends[end_index]));
        end_index += 1;
    }
    ops
}

/// 在 [`plan_gpu_render_ops`] 的基础上为每层附加合成混合模式。
///
/// `blend_modes` 与 `layers` 按下标一一对应（即 [`GpuScene::layers`] 的记录
/// 顺序）。`Normal` 仍生成 [`GpuRenderOp::EndLayer`]；非 `Normal` 生成
/// [`GpuRenderOp::EndLayerWithBlend`]。缺少对应项的层按 `Normal` 处理，保证
/// 旧调用方的指令流不因尾随缺省而中断。
pub fn plan_gpu_render_ops_with_blends(
    instance_count: usize,
    batches: &[GpuBatch],
    layers: &[GpuLayer],
    blend_modes: &[BlendMode],
) -> Vec<GpuRenderOp> {
    let composites: Vec<_> = layers
        .iter()
        .enumerate()
        .map(|(index, layer)| GpuLayerComposite {
            blend: blend_modes.get(index).copied().unwrap_or(BlendMode::Normal),
            mask: None,
            transform: None,
            output_bounds: layer.bounds,
            blur: 0.0,
        })
        .collect();
    plan_gpu_render_ops_impl(instance_count, batches, layers, &composites)
}

/// 在 [`plan_gpu_render_ops`] 的基础上为每层附加完整合成参数。
///
/// `composites` 与 `layers` 按下标一一对应（即 [`GpuScene::layers`] 的记录
/// 顺序）。缺少对应项的层按无遮罩、无变换、无模糊的 `Normal` 处理。普通图层
/// 继续使用旧 `EndLayer`/`EndLayerWithBlend`，仅扩展合成或完整 W3C 模式生成
/// [`GpuRenderOp::EndLayerWithComposite`]。
pub fn plan_gpu_render_ops_with_composites(
    instance_count: usize,
    batches: &[GpuBatch],
    layers: &[GpuLayer],
    composites: &[GpuLayerComposite],
) -> Vec<GpuRenderOp> {
    plan_gpu_render_ops_impl(instance_count, batches, layers, composites)
}

struct ImageTexture {
    width: u32,
    height: u32,
    rgba: Arc<[u8]>,
    refs: u32,
}

const MAX_LAYER_DEPTH: usize = 8;

fn layer_rect_bounds_valid(bounds: Rect, width: f32, height: f32) -> bool {
    let right = bounds.x + bounds.w;
    let bottom = bounds.y + bounds.h;
    bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.w.is_finite()
        && bounds.h.is_finite()
        && bounds.w > 0.0
        && bounds.h > 0.0
        && right.is_finite()
        && bottom.is_finite()
        && bounds.x >= -0.001
        && bounds.y >= -0.001
        && right <= width + 0.001
        && bottom <= height + 0.001
}

fn layer_composite_valid(composite: &GpuLayerComposite, width: f32, height: f32) -> bool {
    crate::composite::blend_mode_code(composite.blend).is_some()
        && layer_rect_bounds_valid(composite.output_bounds, width, height)
        && composite.blur.is_finite()
        && composite.blur >= 0.0
        && (composite.blur == 0.0 || crate::gaussian::gaussian_kernel(composite.blur).is_some())
        && composite
            .transform
            .is_none_or(|transform| transform.is_finite() && transform.inverse().is_some())
        && composite.mask.is_none_or(|mask| mask.is_valid())
}

/// 校验 GPU 图层指令流，供各后端在修改任何渲染目标之前统一 fail closed。
///
/// 成功时返回执行该指令流所需的离屏图层目标数量。`mask_available` 用于确认
/// 通用合成引用的遮罩纹理已经在当前后端就绪；只有带遮罩的
/// [`GpuRenderOp::EndLayerWithComposite`] 会查询它。
#[doc(hidden)]
pub fn validate_gpu_layer_ops(
    instance_count: usize,
    ops: &[GpuRenderOp],
    width: f32,
    height: f32,
    mask_available: impl Fn(u64) -> bool,
) -> Result<usize, &'static str> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err("视口尺寸无效");
    }
    if ops.is_empty() {
        return if instance_count == 0 {
            Ok(0)
        } else {
            Err("绘制指令未覆盖全部实例")
        };
    }

    let mut active: Vec<GpuLayer> = Vec::with_capacity(MAX_LAYER_DEPTH);
    let mut cursor = 0usize;
    let mut max_depth = 0usize;
    for op in ops {
        match *op {
            GpuRenderOp::BeginLayer(layer) => {
                let depth = usize::from(layer.depth);
                if depth >= MAX_LAYER_DEPTH {
                    return Err("图层深度超过上限");
                }
                if depth != active.len() {
                    return Err("图层开始深度与嵌套栈不一致");
                }
                if !layer_rect_bounds_valid(layer.bounds, width, height) {
                    return Err("图层边界无效或越出视口");
                }
                let start = layer.start as usize;
                let end = layer.end as usize;
                if start < cursor || start >= end || end > instance_count {
                    return Err("图层实例区间越界或顺序错误");
                }
                if let Some(parent) = active.last() {
                    if start < parent.start as usize || end > parent.end as usize {
                        return Err("图层区间未严格嵌套");
                    }
                }
                max_depth = max_depth.max(depth + 1);
                active.push(layer);
            }
            GpuRenderOp::Draw(batch) => {
                if batch.count == 0 {
                    continue;
                }
                let start = batch.start as usize;
                let end = start
                    .checked_add(batch.count as usize)
                    .ok_or("绘制批次越界")?;
                if start != cursor || end > instance_count {
                    return Err("绘制批次未连续覆盖实例流");
                }
                cursor = end;
            }
            GpuRenderOp::EndLayer(layer) => {
                validate_gpu_layer_end(&mut active, layer, cursor)?;
            }
            GpuRenderOp::EndLayerWithBlend(layer, blend) => {
                if !matches!(blend, BlendMode::Normal | BlendMode::Add) {
                    return Err("图层混合模式不受支持");
                }
                validate_gpu_layer_end(&mut active, layer, cursor)?;
            }
            GpuRenderOp::EndLayerWithComposite(layer, composite) => {
                if !layer_composite_valid(&composite, width, height) {
                    return Err("图层通用合成参数无效");
                }
                if let Some(mask) = composite.mask {
                    if !mask_available(mask.texture.0) {
                        return Err("图层遮罩纹理缺失");
                    }
                }
                validate_gpu_layer_end(&mut active, layer, cursor)?;
            }
        }
    }
    if !active.is_empty() {
        return Err("图层指令在帧末仍未闭合");
    }
    if cursor != instance_count {
        return Err("绘制指令未覆盖全部实例");
    }
    Ok(max_depth)
}

fn validate_gpu_layer_end(
    active: &mut Vec<GpuLayer>,
    layer: GpuLayer,
    cursor: usize,
) -> Result<(), &'static str> {
    let Some(opened) = active.pop() else {
        return Err("图层结束指令缺少开始指令");
    };
    if opened != layer {
        return Err("图层结束指令与栈顶不匹配");
    }
    if cursor != layer.end as usize {
        return Err("图层结束位置与已绘制实例不一致");
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct PendingLayer {
    start: usize,
    clip_depth: usize,
    transform_depth: usize,
    opacity_depth: usize,
    local_bounds: Rect,
    opacity: f32,
    composite: GpuLayerComposite,
    depth: u16,
    valid: bool,
}

/// GPU 场景状态：实例流、图集脏区、图片纹理与裁剪/变换/透明度栈。
pub struct GpuScene {
    viewport: Size,
    instances: Vec<GpuInstance>,
    image_marks: Vec<(usize, usize, u64)>,
    images: HashMap<u64, ImageTexture>,
    next_texture: u64,
    pending_uploads: Vec<u64>,
    pending_releases: Vec<u64>,
    force_reupload: bool,
    state: RenderState,
    layers: Vec<GpuLayer>,
    layer_composites: Vec<GpuLayerComposite>,
    layer_stack: Vec<PendingLayer>,
    suppressed_layers: usize,
    clear_color: Color,
    frame: u64,
}

impl GpuScene {
    /// 新建空场景。默认主题与软后端一致（`DARK`）。
    pub fn new(theme: Option<Theme>) -> Self {
        Self {
            viewport: Size::new(0.0, 0.0),
            instances: Vec::new(),
            image_marks: Vec::new(),
            images: HashMap::new(),
            next_texture: 0,
            pending_uploads: Vec::new(),
            pending_releases: Vec::new(),
            force_reupload: false,
            state: RenderState::new(theme.unwrap_or(Theme::DARK)),
            layers: Vec::new(),
            layer_composites: Vec::new(),
            layer_stack: Vec::new(),
            suppressed_layers: 0,
            clear_color: Color::rgba(0.02, 0.02, 0.03, 1.0),
            frame: 0,
        }
    }

    /// 设置逻辑视口尺寸（设备像素）。平台层每次布局后调用。
    pub fn set_viewport(&mut self, width: u32, height: u32) {
        self.viewport = Size::new(width.max(1) as f32, height.max(1) as f32);
    }

    /// 当前视口。
    pub fn viewport(&self) -> Size {
        self.viewport
    }

    /// 清屏色。与 `SoftBackend` 的固定清屏色保持一致。
    pub fn clear_color(&self) -> Color {
        self.clear_color
    }

    /// 当前主题。
    pub fn theme(&self) -> &Theme {
        self.state.theme()
    }

    /// 切换主题。
    pub fn set_theme(&mut self, theme: Theme) {
        self.state.set_theme(theme);
    }

    /// 本帧实例。
    pub fn instances(&self) -> &[GpuInstance] {
        &self.instances
    }

    /// 本帧已完成录制的有效图层区间。
    pub fn layers(&self) -> &[GpuLayer] {
        &self.layers
    }

    /// 本帧已完成录制的图层合成参数，与 [`Self::layers`] 按下标对应。
    pub fn layer_composites(&self) -> &[GpuLayerComposite] {
        &self.layer_composites
    }

    /// 本帧是否录入了任何有效图层。
    pub fn has_layers(&self) -> bool {
        !self.layers.is_empty()
    }

    /// 把本帧实例与图层整理为顺序绘制指令。
    ///
    /// 没有图层时可直接使用 `batches_iter()` 的无分配快路径；需要执行图层
    /// 隔离的后端应使用本方法产出的指令流。
    pub fn render_ops(&self) -> Vec<GpuRenderOp> {
        plan_gpu_render_ops_with_composites(
            self.instances.len(),
            &self.batches(),
            &self.layers,
            &self.layer_composites,
        )
    }

    /// 按图片纹理切分的绘制批次；调用方必须按顺序提交，不能重排。
    pub fn batches(&self) -> Vec<GpuBatch> {
        self.batches_iter().collect()
    }

    /// 与 [`Self::batches`] 语义相同，但不分配批次 `Vec`。
    ///
    /// 后端每帧都要遍历批次；列表页/图片页的批次数量可能随图片数量增长，
    /// 热路径不应为了这段只读序列额外分配。顺序仍是严格的实例提交顺序：
    /// 图集 gap → 图片批次 → 图集 gap …
    pub fn batches_iter(&self) -> impl Iterator<Item = GpuBatch> + '_ {
        let marks = &self.image_marks;
        let instance_count = self.instances.len();
        let mut cursor = 0usize;
        let mut mark_index = 0usize;
        std::iter::from_fn(move || {
            while mark_index < marks.len() {
                let (start, count, id) = marks[mark_index];
                if start > cursor {
                    let batch = GpuBatch {
                        start: cursor as u32,
                        count: (start - cursor) as u32,
                        image: None,
                    };
                    cursor = start;
                    return Some(batch);
                }
                mark_index += 1;
                let end = start.saturating_add(count).max(cursor);
                cursor = end;
                if count > 0 {
                    return Some(GpuBatch {
                        start: start as u32,
                        count: count as u32,
                        image: Some(id),
                    });
                }
            }
            if cursor < instance_count {
                let batch = GpuBatch {
                    start: cursor as u32,
                    count: (instance_count - cursor) as u32,
                    image: None,
                };
                cursor = instance_count;
                return Some(batch);
            }
            None
        })
    }

    /// 某个批次对应的实例切片。
    ///
    /// GLES3 / WebGL2 的 `drawArraysInstanced` 没有 D3D11 的 `StartInstance`
    /// 参数；后端必须先把该批次实例上传到 buffer 起点，再按切片长度绘制。
    /// 这里统一做边界收敛，避免后端自行算 `start + count` 时越界。
    pub fn batch_instances(&self, batch: GpuBatch) -> &[GpuInstance] {
        let start = batch.start as usize;
        let end = start
            .saturating_add(batch.count as usize)
            .min(self.instances.len());
        self.instances.get(start..end).unwrap_or(&[])
    }

    /// 某张图片纹理的尺寸与 RGBA 像素。
    pub fn image(&self, id: u64) -> Option<(u32, u32, &[u8])> {
        self.images
            .get(&id)
            .map(|t| (t.width, t.height, t.rgba.as_ref()))
    }

    /// 所有仍存活的图片 id。
    pub fn live_images(&self) -> Vec<u64> {
        self.images.keys().copied().collect()
    }

    /// 请求下一帧重新上传全部图片纹理（GPU 上下文恢复后调用）。
    pub fn request_image_reupload_all(&mut self) {
        self.force_reupload = true;
    }

    /// 开始一帧：清空实例、清空逐帧状态栈，并压入视口基座裁剪。
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.instances.clear();
        self.image_marks.clear();
        self.layers.clear();
        self.layer_composites.clear();
        self.layer_stack.clear();
        self.suppressed_layers = 0;
        self.state.clear_frame_stacks();
        self.state
            .push_clip(Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h));
    }

    fn push_instance(&mut self, mut inst: GpuInstance) {
        if self.suppressed_layers > 0 {
            return;
        }
        inst.params[3] = self.state.current_opacity();
        self.instances.push(inst);
    }

    fn push_image_instance(&mut self, inst: GpuInstance, image: u64) {
        if self.suppressed_layers > 0 {
            return;
        }
        let start = self.instances.len();
        self.push_instance(inst);
        if let Some(last) = self.image_marks.last_mut() {
            if last.0 + last.1 == start && last.2 == image {
                last.1 += 1;
                return;
            }
        }
        self.image_marks.push((start, 1, image));
    }

    /// 把裁剪/变换/透明度栈恢复到压入图层前捕获的深度。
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

    /// 压入离屏图层；invalid/过深时仍压入占位栈并丢弃后续实例。
    fn push_layer(&mut self, bounds: Rect, opacity: f32) -> bool {
        self.push_layer_spec(LayerSpec::new(bounds, opacity))
    }

    fn push_layer_with_blend(&mut self, bounds: Rect, opacity: f32, blend: BlendMode) -> bool {
        self.push_layer_spec(LayerSpec::new(bounds, opacity).with_blend(blend))
    }

    fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
        let clip_depth = self.state.clips().len();
        let transform_depth = self.state.transforms().len();
        let opacity_depth = self.state.opacity_depth();
        let depth = self.layer_stack.len().min(u16::MAX as usize) as u16;
        let mask_ready = match spec.mask {
            Some(mask) => self
                .images
                .get(&mask.texture.0)
                .is_some_and(|texture| texture.width > 0 && texture.height > 0),
            None => true,
        };
        let viewport = Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h);
        let geometry = if mask_ready && self.layer_stack.len() < MAX_LAYER_DEPTH {
            crate::composite::layer_geometry(&spec, viewport, self.state.current_clip())
        } else {
            None
        };
        let Some(geometry) = geometry else {
            self.state.push_clip(Rect::ZERO);
            self.layer_stack.push(PendingLayer {
                start: self.instances.len(),
                clip_depth,
                transform_depth,
                opacity_depth,
                local_bounds: Rect::ZERO,
                opacity: 0.0,
                composite: GpuLayerComposite {
                    blend: BlendMode::Normal,
                    mask: None,
                    transform: None,
                    output_bounds: Rect::ZERO,
                    blur: 0.0,
                },
                depth,
                valid: false,
            });
            self.suppressed_layers = self.suppressed_layers.saturating_add(1);
            return false;
        };

        self.state.push_clip(geometry.local_bounds);
        self.layer_stack.push(PendingLayer {
            start: self.instances.len(),
            clip_depth,
            transform_depth,
            opacity_depth,
            local_bounds: geometry.local_bounds,
            opacity: geometry.opacity,
            composite: GpuLayerComposite {
                blend: spec.blend,
                mask: spec.mask,
                transform: spec.transform,
                output_bounds: geometry.output_bounds,
                blur: spec.gaussian_blur,
            },
            depth,
            valid: true,
        });
        true
    }

    /// 弹出顶层图层并记录有效区间；状态栈恢复到压栈前深度。
    fn pop_layer(&mut self) {
        let Some(frame) = self.layer_stack.pop() else {
            return;
        };
        let end = self.instances.len();
        if !frame.valid {
            self.suppressed_layers = self.suppressed_layers.saturating_sub(1);
        }
        self.restore_layer_state(frame.clip_depth, frame.transform_depth, frame.opacity_depth);
        if frame.valid && end > frame.start {
            self.layers.push(GpuLayer {
                start: frame.start as u32,
                end: end as u32,
                bounds: frame.local_bounds,
                opacity: frame.opacity,
                depth: frame.depth,
            });
            self.layer_composites.push(frame.composite);
        }
    }

    /// 丢弃帧末仍未配对的图层内容，避免根层错误提交半成品。
    fn discard_unfinished_layers(&mut self) {
        if self.layer_stack.is_empty() {
            return;
        }
        let cutoff = self
            .layer_stack
            .iter()
            .map(|frame| frame.start)
            .min()
            .unwrap_or(self.instances.len());
        self.instances.truncate(cutoff);
        self.image_marks.retain_mut(|(start, count, _)| {
            if *start >= cutoff {
                return false;
            }
            *count = (*count).min(cutoff - *start);
            *count > 0
        });
        self.layers.retain(|layer| (layer.end as usize) <= cutoff);
        self.layer_composites.truncate(self.layers.len());
        while let Some(frame) = self.layer_stack.pop() {
            if !frame.valid {
                self.suppressed_layers = self.suppressed_layers.saturating_sub(1);
            }
            self.restore_layer_state(frame.clip_depth, frame.transform_depth, frame.opacity_depth);
        }
    }

    fn upload_texture(&mut self, width: u32, height: u32, rgba: &[u8]) -> TextureId {
        let Some(need) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return TextureId::INVALID;
        };
        if width == 0 || height == 0 || rgba.len() < need {
            return TextureId::INVALID;
        }
        self.next_texture += 1;
        let id = self.next_texture;
        let bytes: Arc<[u8]> = Arc::from(&rgba[..need]);
        self.images.insert(
            id,
            ImageTexture {
                width,
                height,
                rgba: Arc::clone(&bytes),
                refs: 1,
            },
        );
        self.pending_uploads.push(id);
        TextureId(id)
    }

    fn retain_texture(&mut self, id: TextureId) {
        if let Some(tex) = self.images.get_mut(&id.0) {
            tex.refs = tex.refs.saturating_add(1);
        }
    }

    fn release_texture(&mut self, id: TextureId) {
        let free = match self.images.get_mut(&id.0) {
            Some(tex) => {
                tex.refs = tex.refs.saturating_sub(1);
                tex.refs == 0
            }
            None => false,
        };
        if free {
            self.images.remove(&id.0);
            self.pending_uploads.retain(|upload| *upload != id.0);
            self.pending_releases.push(id.0);
        }
    }

    /// 结束一帧：取走字体图集脏区、图片上传/释放事件。
    ///
    /// `font` 必须是本帧 [`GpuCanvas`] 使用的同一个 `FontEngine`。
    pub fn finish(&mut self, font: &mut dyn FontEngine) -> GpuFrameMeta {
        self.discard_unfinished_layers();
        let atlas = AtlasDelta::commit(font);

        if self.force_reupload {
            self.pending_uploads.extend(self.images.keys().copied());
            self.pending_uploads.sort_unstable();
            self.pending_uploads.dedup();
            self.force_reupload = false;
        }
        let image_uploads = self
            .pending_uploads
            .drain(..)
            .filter_map(|id| {
                self.images.get(&id).map(|tex| ImageUpload {
                    id,
                    width: tex.width,
                    height: tex.height,
                    rgba: Arc::clone(&tex.rgba),
                })
            })
            .collect();
        let released_images = self.pending_releases.drain(..).collect();

        GpuFrameMeta {
            atlas_size: atlas.size,
            atlas_reset: atlas.reset,
            atlas_updates: atlas.updates,
            image_uploads,
            released_images,
            instance_count: self.instances.len(),
        }
    }

    /// 当前场景帧号（诊断）。
    pub fn frame(&self) -> u64 {
        self.frame
    }
}

/// `RenderCtx` 的 GPU 实现：记录实例流，字形由 `soft` 持有的引擎光栅化。
pub struct GpuCanvas<'a> {
    soft: &'a mut SoftBackend,
    scene: &'a mut GpuScene,
}

/// 一次按字号绘制所需的完整参数（避免热路径函数参数过多）。
#[derive(Clone, Copy)]
struct SizedGlyph<'a> {
    x: f32,
    y: f32,
    span: f32,
    ch: char,
    style: &'a TextStyle,
    px: f32,
    ascent: f32,
    cell_w: f32,
}

impl<'a> GpuCanvas<'a> {
    /// 借用字体/度量提供者与场景状态。
    pub fn new(soft: &'a mut SoftBackend, scene: &'a mut GpuScene) -> Self {
        Self { soft, scene }
    }

    fn current_scale(&self) -> f32 {
        self.scene.state.current_scale()
    }

    fn map_point(&self, p: Pos) -> Pos {
        let mut x = p.x;
        let mut y = p.y;
        for (o, s) in self.scene.state.transforms().iter().rev() {
            x = o.x + (x - o.x) * s;
            y = o.y + (y - o.y) * s;
        }
        Pos::new(x, y)
    }

    fn map_rect(&self, r: Rect) -> Rect {
        if self.scene.state.transforms_empty() {
            return r;
        }
        let a = self.map_point(Pos::new(r.x, r.y));
        let b = self.map_point(Pos::new(r.right(), r.bottom()));
        Rect::new(a.x, a.y, (b.x - a.x).max(0.0), (b.y - a.y).max(0.0))
    }

    fn clip_rect(&self, rect: Rect) -> Rect {
        let Some(rect) = crate::render_state::finite_rect(rect) else {
            return Rect::ZERO;
        };
        let viewport = Rect::new(0.0, 0.0, self.scene.viewport.w, self.scene.viewport.h);
        let mut out = rect.intersect(viewport);
        if let Some(clip) = self.scene.state.current_clip() {
            out = out.intersect(clip);
        }
        out
    }

    fn fill_rect_device(&mut self, rect: Rect, color: Color) {
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene.push_instance(GpuInstance::solid(
            [r.x, r.y],
            [r.w, r.h],
            [0.0; 4],
            [color.r, color.g, color.b, color.a],
        ));
    }

    fn push_round_rect_device(&mut self, rect: Rect, color: Color, radius: f32) {
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let radius = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if radius <= 0.5 {
            self.fill_rect_device(rect, color);
            return;
        }
        self.scene
            .push_instance(GpuInstance::round_rect_with_bounds(
                [r.x, r.y],
                [r.w, r.h],
                [rect.x, rect.y],
                [rect.w, rect.h],
                [color.r, color.g, color.b, color.a],
                radius,
            ));
    }

    fn push_glyph_sized(&mut self, glyph: SizedGlyph<'_>) {
        let SizedGlyph {
            x,
            y,
            span,
            ch,
            style,
            px,
            ascent,
            cell_w,
        } = glyph;
        let atlas_size = self.soft.font_atlas().1 as f32;
        if atlas_size <= 0.0 {
            return;
        }
        let picked = match self.soft.font_engine_mut().glyph_at_size(ch, px) {
            Some(g) if g.width > 0 && g.height > 0 => Some((
                g.width,
                g.height,
                g.bearing_x,
                g.bearing_y,
                g.atlas_x,
                g.atlas_y,
                g.advance,
            )),
            _ => None,
        };
        let Some((gw, gh, gbx, gby, gax, gay, gadv)) = picked else {
            return;
        };
        let offset_x = glyph_offset(span, cell_w, gadv, self.soft.proportional_text());
        let top = glyph_top(y, ascent, gby as f32, gh as f32);
        // `draw_text_sized` 已经把 origin 映射到设备坐标；这里不能再映射一次，
        // 否则缩放动画下文本会按 `p → o + (p−o)·s²` 偏移。
        let pos = snap_glyph_pos(Pos::new(x + offset_x + gbx as f32, top));
        let size = [gw as f32, gh as f32];
        let uv = [
            gax as f32 / atlas_size,
            gay as f32 / atlas_size,
            (gax + gw) as f32 / atlas_size,
            (gay + gh) as f32 / atlas_size,
        ];
        let rgba = [style.fg.r, style.fg.g, style.fg.b, style.fg.a];
        let Some(clip) = self.scene.state.current_clip() else {
            return;
        };
        self.push_clipped_glyph_instances(pos, size, uv, rgba, style.bold, clip);
    }

    fn push_glyph(&mut self, x: f32, y: f32, span: f32, ch: char, color: Color, bold: bool) {
        let atlas_size = self.soft.font_atlas().1 as f32;
        if atlas_size <= 0.0 {
            return;
        }
        let ascent = self.soft.text_ascent();
        let scale = self.current_scale();
        let Some(sel) = self.soft.font_engine_mut().glyph_at_scale(ch, scale) else {
            return;
        };
        if sel.w == 0 || sel.h == 0 {
            return;
        }

        let k = scale.max(1e-6);
        let offset_x = glyph_offset(
            span,
            self.soft.cell_size().w,
            sel.advance,
            self.soft.proportional_text(),
        );
        let slot_h = sel.slot.height.max(1) as f32;
        let level_k = sel.h as f32 / slot_h;
        let bear_x_l0 = sel.slot.bearing_x * level_k;
        let bear_y_l0 = sel.slot.bearing_y * level_k;
        // 调用方传入的已经是映射后的设备坐标（见 `draw_text`）。
        let origin = Pos::new(x, y);
        let target = [
            (sel.w as f32 * k).round().max(1.0),
            (sel.h as f32 * k).round().max(1.0),
        ];
        let slot_size = [sel.slot.width as f32, sel.slot.height as f32];
        let one_to_one = sel.level > 0
            && (slot_size[0] - target[0]).abs() <= 1.0
            && (slot_size[1] - target[1]).abs() <= 1.0;
        let (size, bear_x_final, bear_y_final) = if one_to_one {
            (slot_size, sel.slot.bearing_x, sel.slot.bearing_y)
        } else {
            (target, bear_x_l0 * k, bear_y_l0 * k)
        };
        let top = glyph_top(origin.y, ascent * k, bear_y_final, size[1]);
        let pos = snap_glyph_pos(Pos::new(origin.x + (offset_x + bear_x_final) * k, top));
        let uv = [
            sel.slot.atlas_x as f32 / atlas_size,
            sel.slot.atlas_y as f32 / atlas_size,
            (sel.slot.atlas_x + sel.slot.width) as f32 / atlas_size,
            (sel.slot.atlas_y + sel.slot.height) as f32 / atlas_size,
        ];
        let rgba = [color.r, color.g, color.b, color.a];
        let Some(clip) = self.scene.state.current_clip() else {
            return;
        };
        self.push_clipped_glyph_instances(pos, size, uv, rgba, bold, clip);
    }

    fn push_clipped_glyph_instances(
        &mut self,
        pos: Pos,
        size: [f32; 2],
        uv: [f32; 4],
        color: [f32; 4],
        bold: bool,
        clip: Rect,
    ) {
        if let Some(quad) = clip_quad(pos, size, uv, clip) {
            self.scene.push_instance(GpuInstance {
                pos: [quad.pos.x, quad.pos.y],
                size: quad.size,
                uv_rect: quad.uv,
                color,
                ..Default::default()
            });
        }
        if bold {
            let shifted = Pos::new(pos.x + 1.0, pos.y);
            if let Some(quad) = clip_quad(shifted, size, uv, clip) {
                self.scene.push_instance(GpuInstance {
                    pos: [quad.pos.x, quad.pos.y],
                    size: quad.size,
                    uv_rect: quad.uv,
                    color,
                    ..Default::default()
                });
            }
        }
    }

    fn draw_text_sized(&mut self, origin: Pos, text: &str, style: &TextStyle, px: f32) -> f32 {
        let origin = self.map_point(origin);
        let scale = self.current_scale();
        let px_final = crate::font::physical_text_px(
            Some(px),
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            scale,
        );
        let (cell_w, cell_h) = crate::font::cell_metrics_for(px_final);
        let ascent = crate::font::ascent_at_size(
            self.soft.text_ascent(),
            self.soft.text_size_px(),
            px_final,
        );
        let visible_end = text.trim_end().len();
        let mut pen_x = origin.x;
        let start = pen_x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            let adv = self.soft.text_advance_for(ch, px_final, cell_w);
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, adv, cell_h), style.bg);
            }
            if ch != ' ' {
                self.push_glyph_sized(SizedGlyph {
                    x: pen_x,
                    y: origin.y,
                    span: adv / cell_w.max(1e-6),
                    ch,
                    style,
                    px: px_final,
                    ascent,
                    cell_w,
                });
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

    #[cfg(feature = "shaping")]
    #[allow(dead_code)]
    fn build_shaped_layout(
        &self,
        text: &str,
        px: f32,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.build_shaped_layout_directional(text, px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_directional(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.soft
            .shaped_layout_for_gpu_directional(text, px, direction)
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_with_runs(
        &self,
        text: &str,
        px: f32,
        runs: &[TextRun],
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.soft.shaped_layout_for_gpu_with_runs(text, px, runs)
    }

    /// styled shaped 绘制入口。
    ///
    /// `None` 表示当前引擎没有请求级选面能力，调用方应转交 legacy 绘制；
    /// 请求级选面生效后，布局/face 失败必须 fail closed 为 `Some(0.0)`。
    #[cfg(feature = "shaping")]
    #[allow(clippy::too_many_arguments)]
    fn draw_shaped_text_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        direction: TextDirection,
        runs: Option<&[TextRun]>,
        baseline_offset: Option<f32>,
    ) -> Option<f32> {
        if !self.soft.styled_selection_supported() {
            return None;
        }
        if text.is_empty() {
            return Some(0.0);
        }
        let request = typography_font_request(typography);
        let px_final = crate::font::physical_text_px(
            typography.size(),
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            self.current_scale(),
        );
        let layout = match runs {
            Some(runs) => {
                let Some(layout) = self
                    .soft
                    .shaped_layout_for_gpu_with_runs_styled(text, px_final, runs, &request)
                else {
                    return Some(0.0);
                };
                layout
            }
            None => {
                let Some(layout) = self
                    .soft
                    .shaped_layout_for_gpu_directional_styled(text, px_final, direction, &request)
                else {
                    return Some(0.0);
                };
                layout
            }
        };
        Some(self.paint_shaped_layout_with(
            origin,
            text,
            style,
            px_final,
            &layout,
            Some(&request),
            baseline_offset,
        ))
    }

    #[cfg(feature = "shaping")]
    fn draw_text_shaped(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        style_px: Option<f32>,
    ) -> Option<f32> {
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
    ) -> Option<f32> {
        let scale = self.current_scale();
        let px_final = crate::font::physical_text_px(
            style_px,
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            scale,
        );
        let layout = match self.build_shaped_layout_directional(text, px_final, direction) {
            Some(layout) => layout,
            None if self.soft.shaping_fail_closed() => return Some(0.0),
            None => return None,
        };
        Some(self.paint_shaped_layout(origin, text, style, px_final, &layout))
    }

    #[cfg(feature = "shaping")]
    fn draw_text_runs_shaped(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<f32> {
        let strict = self.soft.shaping_fail_closed();
        if text.is_empty() || runs.is_empty() {
            return strict.then_some(0.0);
        }
        if runs.iter().any(|run| text.get(run.range.clone()).is_none()) {
            return strict.then_some(0.0);
        }
        let scale = self.current_scale();
        let px_final = crate::font::physical_text_px(
            style.size,
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            scale,
        );
        if let Some(layout) = self.build_shaped_layout_with_runs(text, px_final, runs) {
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
        origin: Pos,
        text: &str,
        style: &TextStyle,
        px_final: f32,
        layout: &crate::text::ShapedLayout,
    ) -> f32 {
        self.paint_shaped_layout_with(origin, text, style, px_final, layout, None, None)
    }

    #[cfg(feature = "shaping")]
    #[allow(clippy::too_many_arguments)]
    fn paint_shaped_layout_with(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        px_final: f32,
        layout: &crate::text::ShapedLayout,
        request: Option<&FontSelectionRequest>,
        baseline_offset: Option<f32>,
    ) -> f32 {
        let origin = self.map_point(origin);
        let (cell_w, cell_h) = crate::font::cell_metrics_for(px_final);
        let ascent = baseline_offset
            .filter(|offset| offset.is_finite())
            .map(|offset| (offset * self.current_scale()).max(0.0))
            .or_else(|| {
                request.and_then(|request| {
                    self.soft
                        .font_engine()
                        .primary_font_metrics_styled(request, px_final)
                        .map(|metrics| metrics.ascent())
                })
            })
            .unwrap_or_else(|| {
                crate::font::ascent_at_size(
                    self.soft.text_ascent(),
                    self.soft.text_size_px(),
                    px_final,
                )
            });
        let width = layout.width;
        let box_w = width.max(cell_w);
        if style.bg.a > 0.0 {
            self.fill_rect_device(Rect::new(origin.x, origin.y, box_w, cell_h), style.bg);
        }
        if style.underline {
            let decoration_w = layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(origin.x, origin.y + cell_h - 2.0, decoration_w, 1.0),
                    style.fg,
                );
            }
        }
        if style.strike_through {
            let decoration_w = layout.decoration_width(text);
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
        let atlas_size = self.soft.font_atlas().1 as f32;
        if atlas_size <= 0.0 {
            return width;
        }
        for g in &layout.glyphs {
            let key = crate::text::GlyphKey::new(g.face, g.glyph);
            let glyph = match request {
                Some(request) => self
                    .soft
                    .font_engine_mut()
                    .glyph_keyed_at_styled(request, key, 0, px_final),
                None => self.soft.font_engine_mut().glyph_keyed_at(key, 0, px_final),
            };
            let picked = glyph.and_then(|gi| {
                (gi.width > 0 && gi.height > 0).then_some((
                    gi.width,
                    gi.height,
                    gi.bearing_x,
                    gi.bearing_y,
                    gi.atlas_x,
                    gi.atlas_y,
                ))
            });
            let Some((gw, gh, gbx, gby, gax, gay)) = picked else {
                continue;
            };
            let pos = Pos::new(
                (origin.x + g.x + gbx as f32).floor(),
                glyph_top(origin.y + g.y, ascent, gby as f32, gh as f32),
            );
            let size = [gw as f32, gh as f32];
            let uv = [
                gax as f32 / atlas_size,
                gay as f32 / atlas_size,
                (gax + gw) as f32 / atlas_size,
                (gay + gh) as f32 / atlas_size,
            ];
            let Some(clip) = self.scene.state.current_clip() else {
                continue;
            };
            self.push_clipped_glyph_instances(
                pos,
                size,
                uv,
                [style.fg.r, style.fg.g, style.fg.b, style.fg.a],
                style.bold,
                clip,
            );
        }
        width
    }
}

impl TextMetrics for GpuCanvas<'_> {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.soft.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.soft.shaped_line(text, style)
    }

    fn shaped_line_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        self.soft.shaped_line_directional(text, style, direction)
    }

    fn shaped_line_full(&self, text: &str, style: &TextStyle) -> Option<ShapedLineLayout> {
        self.soft.shaped_line_full(text, style)
    }

    fn shaped_line_full_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        self.soft
            .shaped_line_full_directional(text, style, direction)
    }

    fn shaped_layout_report_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> TextLayoutReportLookup {
        self.soft
            .shaped_layout_report_directional(text, style, direction)
    }

    fn shaped_line_full_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        self.soft.shaped_line_full_with_runs(text, style, runs)
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        self.soft.caret_x(text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        self.soft.caret_offset(text, x, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        self.soft.line_height(style)
    }

    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        self.soft.baseline_offset(style)
    }

    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        self.soft.ink_bounds(style)
    }

    fn theme_tokens(&self) -> y901_ui::theme::ThemeTokens {
        *self.scene.theme().tokens()
    }

    fn scale(&self) -> f32 {
        self.soft.scale()
    }

    fn font_revision(&self) -> u64 {
        self.soft.font_revision()
    }

    fn font_generation(&self) -> FontGeneration {
        self.soft.font_generation()
    }

    fn shaping_fail_closed(&self) -> bool {
        self.soft.shaping_fail_closed()
    }

    fn font_metrics(&self, style: &TextStyle) -> FontMetrics {
        self.soft.font_metrics(style)
    }

    fn line_font_metrics(&self, text: &str, style: &TextStyle) -> FontMetrics {
        self.soft.line_font_metrics(text, style)
    }

    fn line_font_metrics_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        self.soft
            .line_font_metrics_directional(text, style, direction)
    }

    fn line_font_metrics_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        self.soft.line_font_metrics_with_runs(text, style, runs)
    }

    fn styled_metrics_supported(&self) -> bool {
        self.soft.styled_metrics_supported()
    }

    fn measure_text_styled(&self, text: &str, style: &TypographyStyle) -> Size {
        self.soft.measure_text_styled(text, style)
    }

    fn shaped_line_styled(&self, text: &str, style: &TypographyStyle) -> Option<ShapedLineMetrics> {
        self.soft.shaped_line_styled(text, style)
    }

    fn shaped_line_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        self.soft
            .shaped_line_directional_styled(text, style, direction)
    }

    fn shaped_line_full_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        self.soft
            .shaped_line_full_directional_styled(text, style, direction)
    }

    fn shaped_line_full_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        self.soft
            .shaped_line_full_with_runs_styled(text, style, runs)
    }

    fn shaped_layout_report_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> TextLayoutReportLookup {
        self.soft
            .shaped_layout_report_directional_styled(text, style, direction)
    }

    fn caret_x_styled(&self, text: &str, offset: usize, style: &TypographyStyle) -> f32 {
        self.soft.caret_x_styled(text, offset, style)
    }

    fn caret_offset_styled(&self, text: &str, x: f32, style: &TypographyStyle) -> usize {
        self.soft.caret_offset_styled(text, x, style)
    }

    fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
        self.soft.line_height_styled(style)
    }

    fn baseline_offset_styled(&self, style: &TypographyStyle) -> f32 {
        self.soft.baseline_offset_styled(style)
    }

    fn ink_bounds_styled(&self, style: &TypographyStyle) -> (f32, f32) {
        self.soft.ink_bounds_styled(style)
    }

    fn font_metrics_styled(&self, style: &TypographyStyle) -> FontMetrics {
        self.soft.font_metrics_styled(style)
    }

    fn line_font_metrics_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        self.soft
            .line_font_metrics_directional_styled(text, style, direction)
    }

    fn line_font_metrics_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        self.soft
            .line_font_metrics_with_runs_styled(text, style, runs)
    }
}

impl RenderCtx for GpuCanvas<'_> {
    fn begin_frame(&mut self) {
        self.scene
            .set_viewport(self.soft.width(), self.soft.height());
        self.scene.begin_frame();
        self.soft.begin_text_frame();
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

    fn animation(&self, key: u64) -> f32 {
        self.scene.state.animation(key)
    }

    fn set_animations(&mut self, snapshot: &y901_ui::animation::AnimSnapshot) {
        self.scene.state.set_animations(snapshot);
    }

    fn push_transform(&mut self, origin: Pos, scale: f32) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        self.scene.state.push_transform(origin, scale);
    }

    fn pop_transform(&mut self) {
        self.scene.state.pop_transform();
    }

    fn upload_texture(&mut self, width: u32, height: u32, rgba: &[u8]) -> TextureId {
        self.scene.upload_texture(width, height, rgba)
    }

    fn draw_image(&mut self, rect: Rect, texture: TextureId, style: ImageStyle) {
        if !texture.is_valid() {
            return;
        }
        let Some((tw, th, _)) = self.scene.image(texture.0) else {
            return;
        };
        let rect = self.map_rect(rect);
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
        let area = match style.clip {
            Some(clip) => {
                let Some(clip) = crate::render_state::finite_rect(clip) else {
                    return;
                };
                dst.intersect(clip)
            }
            None => dst,
        };
        let area = self.clip_rect(area);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let sx0 = src.x + (area.x - dst.x) / dst.w * src.w;
        let sy0 = src.y + (area.y - dst.y) / dst.h * src.h;
        let sx1 = sx0 + area.w / dst.w * src.w;
        let sy1 = sy0 + area.h / dst.h * src.h;
        let (fw, fh) = (tw.max(1) as f32, th.max(1) as f32);
        let uv = [sx0 / fw, sy0 / fh, sx1 / fw, sy1 / fh];
        let tint = style.tint.unwrap_or(Color::WHITE);
        let draw_scale = (dst.w / src.w).min(dst.h / src.h);
        let max_level = crate::mip::max_image_mip_level(tw, th);
        let lod = crate::mip::level_for_image(draw_scale, max_level);
        let mut instance = GpuInstance::solid(
            [area.x, area.y],
            [area.w, area.h],
            uv,
            [tint.r, tint.g, tint.b, tint.a],
        );
        instance.gradient[0] = lod as f32;
        self.scene.push_image_instance(instance, texture.0);
    }

    fn retain_texture(&mut self, id: TextureId) {
        if id.is_valid() {
            self.scene.retain_texture(id);
        }
    }

    fn release_texture(&mut self, id: TextureId) {
        if id.is_valid() {
            self.scene.release_texture(id);
        }
    }

    fn is_hovered(&self, id: &str) -> bool {
        self.scene.state.is_hovered(id)
    }

    fn set_hovered(&mut self, id: Option<&str>) {
        self.scene.state.set_hovered(id);
    }

    fn background_color(&self) -> Color {
        self.scene.state.background_color()
    }

    fn size(&self) -> Size {
        self.scene.viewport
    }

    fn theme(&self) -> &Theme {
        self.scene.theme()
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        let rect = self.map_rect(rect);
        self.fill_rect_device(rect, color);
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
        #[cfg(feature = "shaping")]
        if crate::text::needs_shaping(text) {
            let px = style.size.filter(|p| p.is_finite() && *p > 0.0);
            if let Some(width) = self.draw_text_shaped(origin, text, style, px) {
                return width;
            }
        }
        if let Some(px) = style.size {
            if px.is_finite() && px > 0.0 {
                return self.draw_text_sized(origin, text, style, px);
            }
        }
        let origin = self.map_point(origin);
        let scale = self.current_scale();
        let decoration = crate::font::legacy_text_geometry(self.soft.cell_size().h, scale);
        let cell_w = self.soft.cell_size().w;
        let base_px = self.soft.text_size_px();
        let visible_end = text.trim_end().len();
        let mut pen_x = origin.x;
        let start = pen_x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            let span = self.soft.text_cell_span(ch) as f32;
            let adv = self.soft.text_advance_for(ch, base_px, cell_w) * scale;
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, adv, decoration.cell_h), style.bg);
            }
            if ch != ' ' {
                self.push_glyph(pen_x, origin.y, span, ch, style.fg, style.bold);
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
            if let Some(width) =
                self.draw_text_shaped_directional(origin, text, style, px, direction)
            {
                return width;
            }
        }
        self.draw_text(origin, text, style)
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

    fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        let rect = self.map_rect(rect);
        let radius = if self.scene.state.transforms_empty() {
            radius
        } else {
            radius * self.current_scale()
        };
        let Some(r) = (!rect.is_empty()).then(|| self.clip_rect(rect)) else {
            return;
        };
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        if radius <= 0.5 {
            self.fill_rect_device(r, color);
            return;
        }
        self.scene
            .push_instance(GpuInstance::round_rect_with_bounds(
                [r.x, r.y],
                [r.w, r.h],
                [rect.x, rect.y],
                [rect.w, rect.h],
                [color.r, color.g, color.b, color.a],
                radius,
            ));
    }

    fn fill_gradient_round_rect(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
        radius: f32,
    ) {
        let rect = self.map_rect(rect);
        let radius = if self.scene.state.transforms_empty() {
            radius
        } else {
            radius * self.current_scale()
        };
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        if radius <= 0.5 {
            self.scene
                .push_instance(GpuInstance::gradient_rect_with_basis(
                    [r.x, r.y],
                    [r.w, r.h],
                    [rect.x, rect.y],
                    [rect.w, rect.h],
                    [from.r, from.g, from.b, from.a],
                    [to.r, to.g, to.b, to.a],
                    [dir.0, dir.1],
                ));
            return;
        }
        let inst = GpuInstance::gradient_round_rect_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [from.r, from.g, from.b, from.a],
            [to.r, to.g, to.b, to.a],
            [dir.0, dir.1],
            radius,
        );
        self.scene.push_instance(inst);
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
        let scale = self.current_scale();
        let shape_pos = [rect.x + offset.0 * scale, rect.y + offset.1 * scale];
        let shape_size = [rect.w, rect.h];
        let radius = radius.max(0.0) * scale;
        let blur = blur * scale;
        let spread = spread * scale;
        let expansion = blur + 1.0;
        let center = [
            shape_pos[0] + shape_size[0] * 0.5,
            shape_pos[1] + shape_size[1] * 0.5,
        ];
        let Some((shadow_half, _)) = crate::sdf::outer_shadow_geometry(
            (shape_size[0] * 0.5, shape_size[1] * 0.5),
            radius,
            spread,
        ) else {
            return;
        };
        let visible = Rect::new(
            center[0] - shadow_half.0 - expansion,
            center[1] - shadow_half.1 - expansion,
            2.0 * (shadow_half.0 + expansion),
            2.0 * (shadow_half.1 + expansion),
        );
        if !visible.x.is_finite()
            || !visible.y.is_finite()
            || !visible.w.is_finite()
            || !visible.h.is_finite()
            || !radius.is_finite()
            || !blur.is_finite()
        {
            return;
        }
        let r = self.clip_rect(visible);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let instance = GpuInstance::shadow_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            shape_pos,
            shape_size,
            [color.r, color.g, color.b, color.a],
            radius,
            crate::sdf::shadow_softness(blur),
            spread,
        );
        self.scene.push_instance(instance);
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
        let scale = self.current_scale();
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
            self.push_round_rect_device(shape, color, shape_radius);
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
        if !self.scene.push_layer_spec(spec) {
            self.scene.pop_layer();
            return;
        }
        self.push_round_rect_device(shape, color, shape_radius);
        self.scene.pop_layer();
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
        if !finite_gradient_rect(rect)
            || !finite_gradient_color(color)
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
        let scale = self.current_scale();
        let radius = radius.max(0.0) * scale;
        let blur = blur * scale;
        let offset = [offset.0 * scale, offset.1 * scale];
        let spread = spread * scale;
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !radius.is_finite()
            || !blur.is_finite()
            || !spread.is_finite()
            || !offset[0].is_finite()
            || !offset[1].is_finite()
        {
            return;
        }
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let instance = GpuInstance::inner_shadow_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [color.r, color.g, color.b, color.a],
            radius,
            offset,
            crate::sdf::shadow_softness(blur),
            spread,
        );
        self.scene.push_instance(instance);
    }

    fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
        if width <= 0.0 {
            return;
        }
        let rect = self.map_rect(rect);
        let (radius, width) = if self.scene.state.transforms_empty() {
            (radius, width)
        } else {
            let s = self.current_scale();
            (radius * s, width * s)
        };
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene
            .push_instance(GpuInstance::round_stroke_with_bounds(
                [r.x, r.y],
                [r.w, r.h],
                [rect.x, rect.y],
                [rect.w, rect.h],
                [color.r, color.g, color.b, color.a],
                width,
                radius,
            ));
    }

    fn fill_gradient_rect_dir(&mut self, rect: Rect, from: Color, to: Color, dir: (f32, f32)) {
        let rect = self.map_rect(rect);
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene
            .push_instance(GpuInstance::gradient_rect_with_basis(
                [r.x, r.y],
                [r.w, r.h],
                [rect.x, rect.y],
                [rect.w, rect.h],
                [from.r, from.g, from.b, from.a],
                [to.r, to.g, to.b, to.a],
                [dir.0, dir.1],
            ));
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
        let radius = radius * self.current_scale();
        if !finite_gradient_rect(rect)
            || !center.x.is_finite()
            || !center.y.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
        {
            return;
        }
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene.push_instance(GpuInstance::radial_gradient(
            [r.x, r.y],
            [r.w, r.h],
            [from.r, from.g, from.b, from.a],
            [to.r, to.g, to.b, to.a],
            [center.x, center.y],
            radius,
        ));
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
        if !finite_gradient_rect(rect) || !center.x.is_finite() || !center.y.is_finite() {
            return;
        }
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene.push_instance(GpuInstance::conical_gradient(
            [r.x, r.y],
            [r.w, r.h],
            [from.r, from.g, from.b, from.a],
            [to.r, to.g, to.b, to.a],
            [center.x, center.y],
            start_angle,
        ));
    }

    fn push_opacity(&mut self, opacity: f32) {
        self.scene.state.push_opacity(opacity);
    }

    fn pop_opacity(&mut self) {
        self.scene.state.pop_opacity();
    }

    fn push_clip(&mut self, rect: Rect) {
        let rect = crate::render_state::finite_rect(rect).unwrap_or(Rect::ZERO);
        let clipped = match self.scene.state.current_clip() {
            Some(outer) => rect.intersect(outer),
            None => rect,
        };
        self.scene.state.push_clip(clipped);
    }

    fn pop_clip(&mut self) {
        self.scene.state.pop_clip();
    }

    fn push_layer(&mut self, bounds: Rect, opacity: f32) -> bool {
        self.scene.push_layer(bounds, opacity)
    }

    fn push_layer_with_blend(&mut self, bounds: Rect, opacity: f32, mode: BlendMode) -> bool {
        self.scene.push_layer_with_blend(bounds, opacity, mode)
    }

    fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
        self.scene.push_layer_spec(spec)
    }

    fn pop_layer(&mut self) {
        self.scene.pop_layer();
    }
}

#[derive(Debug)]
struct ClippedQuad {
    pos: Pos,
    size: [f32; 2],
    uv: [f32; 4],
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

fn clip_quad(pos: Pos, size: [f32; 2], uv: [f32; 4], clip: Rect) -> Option<ClippedQuad> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !size[0].is_finite()
        || !size[1].is_finite()
        || uv.iter().any(|value| !value.is_finite())
        || crate::render_state::finite_rect(clip).is_none()
        || size[0] <= 0.0
        || size[1] <= 0.0
    {
        return None;
    }
    let quad = Rect::new(pos.x, pos.y, size[0], size[1]);
    // 绝大多数字形在视口/脏区内：完全包含时 UV 不需要重映射，
    // 直接返回原四边形可省掉两次除法和四次插值。
    if clip.contains_rect(quad) {
        return Some(ClippedQuad { pos, size, uv });
    }
    let inter = quad.intersect(clip);
    if inter.is_empty() {
        return None;
    }
    let sx = inter.w / quad.w;
    let sy = inter.h / quad.h;
    let du = uv[2] - uv[0];
    let dv = uv[3] - uv[1];
    let ox = (inter.x - quad.x) / quad.w;
    let oy = (inter.y - quad.y) / quad.h;
    Some(ClippedQuad {
        pos: Pos::new(inter.x, inter.y),
        size: [inter.w, inter.h],
        uv: [
            uv[0] + du * ox,
            uv[1] + dv * oy,
            uv[0] + du * (ox + sx),
            uv[1] + dv * (oy + sy),
        ],
    })
}

fn snap_glyph_pos(p: Pos) -> Pos {
    Pos::new(p.x.round(), p.y.round())
}

fn glyph_offset(span: f32, cell_w: f32, advance: f32, proportional: bool) -> f32 {
    if proportional {
        // CPU 比例字体的字形直接落在 pen 位置；GPU 不能再把窄字在格子里居中，
        // 否则同一行越往后横向偏移越大。
        0.0
    } else {
        (span * cell_w - advance) * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{image::TextureId, BlendMode, MaskMode};

    struct EmptyFont;

    impl FontEngine for EmptyFont {
        fn glyph(&mut self, _ch: char) -> Option<&crate::GlyphInfo> {
            None
        }
        fn cell_span(&self, _ch: char) -> u32 {
            1
        }
        fn atlas(&self) -> &[u8] {
            &[]
        }
        fn atlas_size(&self) -> u32 {
            0
        }
        fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
            (false, Vec::new())
        }
        fn begin_frame(&mut self) {}
        fn ascent(&self) -> f32 {
            12.0
        }
        fn cell_width(&self) -> f32 {
            8.0
        }
        fn cell_height(&self) -> f32 {
            16.0
        }
    }

    struct GlyphFont {
        atlas: Vec<u8>,
        glyph: crate::font::GlyphInfo,
    }

    impl GlyphFont {
        fn new() -> Self {
            Self {
                atlas: vec![255; 64 * 64 * 4],
                glyph: crate::font::GlyphInfo {
                    width: 8,
                    height: 8,
                    bearing_x: 0,
                    bearing_y: 0,
                    advance: 8.0,
                    atlas_x: 0,
                    atlas_y: 0,
                    last_used: 0,
                    ink: 1.0,
                    mips: [None; 3],
                },
            }
        }
    }

    impl FontEngine for GlyphFont {
        fn glyph(&mut self, _ch: char) -> Option<&crate::GlyphInfo> {
            Some(&self.glyph)
        }
        fn glyph_keyed(
            &mut self,
            _key: crate::text::GlyphKey,
            _phase: u8,
        ) -> Option<&crate::GlyphInfo> {
            Some(&self.glyph)
        }
        fn cell_span(&self, _ch: char) -> u32 {
            1
        }
        fn atlas(&self) -> &[u8] {
            &self.atlas
        }
        fn atlas_size(&self) -> u32 {
            64
        }
        fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
            (false, Vec::new())
        }
        fn begin_frame(&mut self) {}
        fn ascent(&self) -> f32 {
            12.0
        }
        fn cell_width(&self) -> f32 {
            8.0
        }
        fn cell_height(&self) -> f32 {
            16.0
        }
    }

    fn canvas() -> (SoftBackend, GpuScene) {
        let soft = SoftBackend::new(320, 200, Box::new(EmptyFont), Size::new(8.0, 16.0), None)
            .expect("soft");
        (soft, GpuScene::new(None))
    }

    fn glyph_canvas() -> (SoftBackend, GpuScene) {
        let soft =
            SoftBackend::new_headless(320, 200, Box::new(GlyphFont::new()), Size::new(8.0, 16.0))
                .expect("soft");
        (soft, GpuScene::new(None))
    }

    #[cfg(feature = "shaping")]
    fn failing_shaping_canvas() -> (SoftBackend, GpuScene) {
        let cell = Size::new(8.0, 16.0);
        let engine =
            crate::MyFontEngine::new(crate::test_fonts::latin(), 16.0, cell).expect("engine");
        let soft = SoftBackend::new_headless(
            240,
            48,
            Box::new(crate::test_fonts::FailingShapingEngine::new(engine)),
            cell,
        )
        .expect("soft");
        let mut scene = GpuScene::new(None);
        scene.set_viewport(240, 48);
        (soft, scene)
    }

    #[cfg(feature = "shaping")]
    fn locale_canvas() -> (SoftBackend, GpuScene) {
        use crate::backend_font::{
            FaceSlot, FontCatalog, FontContext, FontSelectionRequest, VariationKey,
        };
        use y901_ui::{FontFamily, FontStyle, FontWeight};

        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let context = FontContext::new().expect("locale font context");
        let slot = Arc::new(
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
        let soft =
            SoftBackend::new_with_font_context(240, 40, Box::new(engine), cell, None, context)
                .expect("locale soft backend");
        let mut scene = GpuScene::new(None);
        scene.set_viewport(240, 40);
        (soft, scene)
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_canvas_preserves_styled_language_glyph_identity_and_paints() {
        use y901_ui::FontLanguage;

        let (mut soft, mut scene) = locale_canvas();
        let neutral = TypographyStyle::new("Y901 Locale Test").with_size(16.0);
        let turkish = neutral
            .clone()
            .with_language(FontLanguage::parse("tr").expect("Turkish language tag"));
        let runs = [TextRun {
            range: 0..1,
            direction: TextDirection::Ltr,
        }];
        let fg = Color::rgba(0.25, 0.5, 0.75, 1.0);
        let text_style = TextStyle::fg(fg);

        {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            assert!(TextMetrics::styled_metrics_supported(&canvas));

            let neutral_layout = TextMetrics::shaped_line_full_directional_styled(
                &canvas,
                "a",
                &neutral,
                TextDirection::Auto,
            )
            .expect("neutral GPU styled layout");
            let turkish_layout = TextMetrics::shaped_line_full_directional_styled(
                &canvas,
                "a",
                &turkish,
                TextDirection::Auto,
            )
            .expect("Turkish GPU styled layout");
            assert_eq!(neutral_layout.glyphs.len(), 1);
            assert_eq!(turkish_layout.glyphs.len(), 1);
            assert_eq!(neutral_layout.glyphs[0].glyph, 1);
            assert_eq!(turkish_layout.glyphs[0].glyph, 2);

            let (turkish_runs, _) =
                TextMetrics::shaped_line_full_with_runs_styled(&canvas, "a", &turkish, &runs)
                    .expect("Turkish runs layout");
            assert_eq!(turkish_runs.glyphs.len(), 1);
            assert_eq!(turkish_runs.glyphs[0].face, 0);
            assert_eq!(turkish_runs.glyphs[0].glyph, 2);

            canvas.begin_frame();
            let width = canvas.draw_text_line_styled(
                Pos::new(8.0, 4.0),
                12.0,
                "a",
                &text_style,
                &turkish,
                &runs,
                TextDirection::Ltr,
            );
            assert!(width > 0.0, "styled draw must report a positive advance");
        }

        let instances = scene.instances();
        assert!(
            !instances.is_empty(),
            "styled text must submit at least one glyph instance"
        );
        for instance in instances {
            assert_eq!(instance.color, [0.25, 0.5, 0.75, 1.0]);
            assert!(instance.pos.iter().all(|value| value.is_finite()));
            assert!(instance.size.iter().all(|value| value.is_finite()));
            assert!(instance.size[0] > 0.0 && instance.size[1] > 0.0);
            assert!(
                instance.uv_rect[2] > instance.uv_rect[0]
                    && instance.uv_rect[3] > instance.uv_rect[1],
                "glyph instances must sample a non-empty atlas region"
            );
        }
    }

    #[test]
    fn instance_layout_matches_d3d11() {
        assert_eq!(core::mem::size_of::<GpuInstance>(), 96);
        assert_eq!(core::mem::offset_of!(GpuInstance, pos), 0);
        assert_eq!(core::mem::offset_of!(GpuInstance, uv_rect), 16);
        assert_eq!(core::mem::offset_of!(GpuInstance, gradient), 64);
        assert_eq!(core::mem::offset_of!(GpuInstance, params), 80);

        let instance = GpuInstance::solid(
            [1.5, 2.25],
            [3.0, 4.0],
            [0.0, 0.1, 0.2, 0.3],
            [0.4, 0.5, 0.6, 0.7],
        );
        let bytes = instances_as_bytes(core::slice::from_ref(&instance));
        assert_eq!(
            bytes.as_ptr(),
            (&instance as *const GpuInstance).cast::<u8>(),
            "必须直接借用实例内存，不能复制到临时缓冲"
        );
        let floats: Vec<f32> = instance
            .pos
            .into_iter()
            .chain(instance.size)
            .chain(instance.uv_rect)
            .chain(instance.color)
            .chain(instance.color_end)
            .chain(instance.gradient)
            .chain(instance.params)
            .collect();
        assert_eq!(bytes.len(), 96);
        assert_eq!(bytes.len(), floats.len() * core::mem::size_of::<f32>());
        for (chunk, value) in bytes.chunks_exact(4).zip(floats) {
            assert_eq!(
                chunk,
                &value.to_ne_bytes(),
                "字节视图必须与 GpuInstance 的字段顺序完全一致"
            );
        }
        assert!(instances_as_bytes(&[]).is_empty());
    }

    fn validation_layer(start: u32, end: u32, depth: u16, bounds: Rect) -> GpuLayer {
        GpuLayer {
            start,
            end,
            bounds,
            opacity: 0.75,
            depth,
        }
    }

    fn valid_layer_validation_ops() -> Vec<GpuRenderOp> {
        let outer = validation_layer(1, 4, 0, Rect::new(10.0, 10.0, 100.0, 100.0));
        let inner = validation_layer(2, 3, 1, Rect::new(50.0, 50.0, 60.0, 60.0));
        vec![
            GpuRenderOp::Draw(GpuBatch {
                start: 0,
                count: 1,
                image: None,
            }),
            GpuRenderOp::BeginLayer(outer),
            GpuRenderOp::Draw(GpuBatch {
                start: 1,
                count: 1,
                image: None,
            }),
            GpuRenderOp::BeginLayer(inner),
            GpuRenderOp::Draw(GpuBatch {
                start: 2,
                count: 1,
                image: None,
            }),
            GpuRenderOp::EndLayer(inner),
            GpuRenderOp::Draw(GpuBatch {
                start: 3,
                count: 1,
                image: None,
            }),
            GpuRenderOp::EndLayer(outer),
        ]
    }

    #[test]
    fn shared_layer_validation_accepts_nested_ops_and_rejects_malformed_streams() {
        let ops = valid_layer_validation_ops();
        assert_eq!(
            validate_gpu_layer_ops(4, &ops, 320.0, 200.0, |_| true),
            Ok(2)
        );
        assert_eq!(
            validate_gpu_layer_ops(0, &[], 320.0, 200.0, |_| true),
            Ok(0)
        );
        assert_eq!(
            validate_gpu_layer_ops(1, &[], 320.0, 200.0, |_| true),
            Err("绘制指令未覆盖全部实例")
        );
        assert_eq!(
            validate_gpu_layer_ops(4, &ops, f32::NAN, 200.0, |_| true),
            Err("视口尺寸无效")
        );

        let mut bad_depth = ops.clone();
        bad_depth[1] = GpuRenderOp::BeginLayer(validation_layer(
            1,
            4,
            1,
            Rect::new(10.0, 10.0, 100.0, 100.0),
        ));
        assert_eq!(
            validate_gpu_layer_ops(4, &bad_depth, 320.0, 200.0, |_| true),
            Err("图层开始深度与嵌套栈不一致")
        );

        let missing_end = &ops[..ops.len() - 1];
        assert_eq!(
            validate_gpu_layer_ops(4, missing_end, 320.0, 200.0, |_| true),
            Err("图层指令在帧末仍未闭合")
        );

        let mut mismatched_end = ops.clone();
        mismatched_end[5] = GpuRenderOp::EndLayer(validation_layer(
            1,
            4,
            0,
            Rect::new(10.0, 10.0, 100.0, 100.0),
        ));
        assert_eq!(
            validate_gpu_layer_ops(4, &mismatched_end, 320.0, 200.0, |_| true),
            Err("图层结束指令与栈顶不匹配")
        );

        let mut outside = ops.clone();
        outside[1] =
            GpuRenderOp::BeginLayer(validation_layer(1, 4, 0, Rect::new(310.0, 0.0, 20.0, 10.0)));
        assert_eq!(
            validate_gpu_layer_ops(4, &outside, 320.0, 200.0, |_| true),
            Err("图层边界无效或越出视口")
        );

        let gap = vec![GpuRenderOp::Draw(GpuBatch {
            start: 1,
            count: 1,
            image: None,
        })];
        assert_eq!(
            validate_gpu_layer_ops(2, &gap, 320.0, 200.0, |_| true),
            Err("绘制批次未连续覆盖实例流")
        );

        let too_deep = vec![GpuRenderOp::BeginLayer(validation_layer(
            0,
            1,
            MAX_LAYER_DEPTH as u16,
            Rect::new(0.0, 0.0, 10.0, 10.0),
        ))];
        assert_eq!(
            validate_gpu_layer_ops(1, &too_deep, 320.0, 200.0, |_| true),
            Err("图层深度超过上限")
        );
    }

    #[test]
    fn shared_layer_validation_checks_composites_masks_and_blur_before_draw() {
        let layer = validation_layer(2, 3, 1, Rect::new(50.0, 50.0, 60.0, 60.0));
        let valid = GpuLayerComposite {
            blend: BlendMode::Screen,
            mask: None,
            transform: None,
            output_bounds: Rect::new(50.0, 50.0, 60.0, 60.0),
            blur: 2.0,
        };
        let mut ops = valid_layer_validation_ops();
        ops[5] = GpuRenderOp::EndLayerWithComposite(layer, valid);
        assert_eq!(
            validate_gpu_layer_ops(4, &ops, 320.0, 200.0, |_| true),
            Ok(2)
        );

        let masked = GpuLayerComposite {
            mask: Some(LayerMask::new(
                TextureId(7),
                MaskMode::Luminance,
                false,
                Rect::new(50.0, 50.0, 20.0, 20.0),
            )),
            ..valid
        };
        ops[5] = GpuRenderOp::EndLayerWithComposite(layer, masked);
        assert_eq!(
            validate_gpu_layer_ops(4, &ops, 320.0, 200.0, |_| false),
            Err("图层遮罩纹理缺失")
        );
        assert_eq!(
            validate_gpu_layer_ops(4, &ops, 320.0, 200.0, |id| id == 7),
            Ok(2)
        );

        let bad_composites = [
            GpuLayerComposite {
                blur: f32::NAN,
                ..valid
            },
            GpuLayerComposite {
                blur: f32::MAX,
                ..valid
            },
            GpuLayerComposite {
                transform: Some(Affine2D::scale(0.0, 1.0)),
                ..valid
            },
            GpuLayerComposite {
                output_bounds: Rect::new(320.0, 0.0, 10.0, 10.0),
                ..valid
            },
            GpuLayerComposite {
                mask: Some(LayerMask::new(
                    TextureId(7),
                    MaskMode::Alpha,
                    false,
                    Rect::ZERO,
                )),
                ..valid
            },
        ];
        for bad in bad_composites {
            ops[5] = GpuRenderOp::EndLayerWithComposite(layer, bad);
            assert_eq!(
                validate_gpu_layer_ops(4, &ops, 320.0, 200.0, |_| true),
                Err("图层通用合成参数无效")
            );
        }

        let mut unsupported_blend = valid_layer_validation_ops();
        unsupported_blend[5] = GpuRenderOp::EndLayerWithBlend(layer, BlendMode::Multiply);
        assert_eq!(
            validate_gpu_layer_ops(4, &unsupported_blend, 320.0, 200.0, |_| true),
            Err("图层混合模式不受支持")
        );
    }

    #[test]
    fn opacity_is_baked_into_every_instance() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_opacity(0.5);
            c.fill_rect(Rect::new(1.0, 2.0, 3.0, 4.0), Color::WHITE);
            c.push_opacity(0.5);
            c.fill_rect(Rect::new(5.0, 6.0, 7.0, 8.0), Color::rgb(1.0, 0.0, 0.0));
        }
        assert_eq!(scene.instances().len(), 2);
        assert_eq!(scene.instances()[0].params[3], 0.5);
        assert_eq!(scene.instances()[1].params[3], 0.25);
    }

    #[test]
    fn nested_clips_intersect_and_non_finite_inputs_fail_closed() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0));
            c.push_clip(Rect::new(25.0, 10.0, 50.0, 100.0));
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
            c.pop_clip();
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);

            c.push_clip(Rect::new(f32::NAN, 0.0, 10.0, 10.0));
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
            c.pop_clip();
            c.fill_rect(Rect::new(f32::NAN, 0.0, 100.0, 100.0), Color::WHITE);
            c.fill_rect(Rect::new(0.0, 0.0, f32::INFINITY, 100.0), Color::WHITE);

            c.push_opacity(f32::NAN);
            c.fill_rect(Rect::new(1.0, 2.0, 3.0, 4.0), Color::WHITE);
        }
        let instances = scene.instances();
        assert_eq!(
            instances.len(),
            3,
            "只允许嵌套裁剪、外层裁剪与 NaN 透明度实例；NaN 裁剪/矩形必须丢弃"
        );
        assert_eq!(instances[0].pos, [25.0, 10.0]);
        assert_eq!(instances[0].size, [25.0, 40.0]);
        assert_eq!(instances[1].pos, [0.0, 0.0]);
        assert_eq!(instances[1].size, [50.0, 50.0]);
        assert_eq!(instances[2].pos, [1.0, 2.0]);
        assert_eq!(instances[2].size, [3.0, 4.0]);
        assert_eq!(
            instances[2].params[3], 0.0,
            "NaN 透明度必须 fail closed 为 0"
        );
        assert!(
            instances[2].params.iter().all(|value| value.is_finite()),
            "发出的实例参数不得包含 NaN/无穷"
        );
    }

    #[test]
    fn gpu_canvas_layers_record_group_interval_and_restore_unbalanced_state() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(0.0, 0.0, 320.0, 200.0));
            c.push_transform(Pos::new(0.0, 0.0), 2.0);
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);

            assert!(c.push_layer(Rect::new(5.0, 6.0, 200.0, 100.0), 0.5));
            c.push_opacity(0.25);
            c.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0));
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::rgb(1.0, 0.0, 0.0));

            c.pop_layer();
            assert_eq!(c.scene.state.clips().len(), 2);
            assert_eq!(c.scene.state.transforms().len(), 1);
            assert_eq!(c.scene.state.opacity_depth(), 0);
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            c.pop_transform();
            c.pop_clip();
        }

        assert_eq!(scene.instances().len(), 3);
        assert_eq!(scene.instances()[0].params[3], 1.0);
        assert_eq!(
            scene.instances()[1].params[3],
            0.25,
            "layer opacity 只能在合成阶段乘一次，不能烘焙进实例"
        );
        assert_eq!(
            scene.instances()[2].params[3],
            1.0,
            "pop_layer 必须恢复图层内部遗留的透明度/裁剪/变换"
        );
        assert_eq!(
            scene.layers(),
            &[GpuLayer {
                start: 1,
                end: 2,
                bounds: Rect::new(5.0, 6.0, 200.0, 100.0),
                opacity: 0.5,
                depth: 0,
            }],
            "图层边界按设备像素计算，不随 transform 缩放"
        );
        assert_eq!(
            scene.render_ops(),
            vec![
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(GpuLayer {
                    start: 1,
                    end: 2,
                    bounds: Rect::new(5.0, 6.0, 200.0, 100.0),
                    opacity: 0.5,
                    depth: 0,
                }),
                GpuRenderOp::Draw(GpuBatch {
                    start: 1,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(GpuLayer {
                    start: 1,
                    end: 2,
                    bounds: Rect::new(5.0, 6.0, 200.0, 100.0),
                    opacity: 0.5,
                    depth: 0,
                }),
                GpuRenderOp::Draw(GpuBatch {
                    start: 2,
                    count: 1,
                    image: None,
                }),
            ]
        );
    }

    #[test]
    fn nested_gpu_layers_intersect_bounds_and_preserve_lifo_depth() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), Color::WHITE);
            assert!(c.push_layer(Rect::new(10.0, 10.0, 100.0, 100.0), 0.8));
            c.fill_rect(Rect::new(10.0, 10.0, 5.0, 5.0), Color::WHITE);
            assert!(c.push_layer(Rect::new(50.0, 50.0, 100.0, 100.0), 0.5));
            c.fill_rect(Rect::new(50.0, 50.0, 5.0, 5.0), Color::WHITE);
            c.pop_layer();
            c.fill_rect(Rect::new(10.0, 10.0, 5.0, 5.0), Color::WHITE);
            c.pop_layer();
        }

        let outer = GpuLayer {
            start: 1,
            end: 4,
            bounds: Rect::new(10.0, 10.0, 100.0, 100.0),
            opacity: 0.8,
            depth: 0,
        };
        let inner = GpuLayer {
            start: 2,
            end: 3,
            bounds: Rect::new(50.0, 50.0, 60.0, 60.0),
            opacity: 0.5,
            depth: 1,
        };
        assert_eq!(scene.instances().len(), 4);
        assert_eq!(scene.instances()[1].params[3], 1.0);
        assert_eq!(scene.instances()[2].params[3], 1.0);
        assert_eq!(scene.instances()[3].params[3], 1.0);
        assert!(scene.layers().contains(&outer));
        assert!(scene.layers().contains(&inner));
        assert_eq!(
            scene.render_ops(),
            vec![
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(outer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 1,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(inner),
                GpuRenderOp::Draw(GpuBatch {
                    start: 2,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(inner),
                GpuRenderOp::Draw(GpuBatch {
                    start: 3,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(outer),
            ]
        );
    }

    #[test]
    fn invalid_and_too_deep_gpu_layers_fail_closed_but_stay_paired() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            let base_clips = c.scene.state.clips().to_vec();

            assert!(!c.push_layer(Rect::new(f32::NAN, 0.0, 10.0, 10.0), 0.5));
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            assert_eq!(c.scene.state.clips().len(), base_clips.len() + 1);
            c.pop_layer();
            assert_eq!(c.scene.state.clips(), base_clips.as_slice());

            assert!(!c.push_layer(Rect::ZERO, 0.5));
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            c.pop_layer();

            assert!(!c.push_layer(Rect::new(400.0, 400.0, 10.0, 10.0), 0.5));
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            c.pop_layer();

            assert!(c.scene.instances().is_empty());
            assert!(!c.scene.has_layers());

            for depth in 0..MAX_LAYER_DEPTH {
                assert!(c.push_layer(Rect::new(0.0, 0.0, 320.0, 200.0), 1.0));
                c.fill_rect(Rect::new(depth as f32, 0.0, 1.0, 1.0), Color::WHITE);
            }
            assert!(
                !c.push_layer(Rect::new(0.0, 0.0, 320.0, 200.0), 1.0),
                "超过上限的图层必须返回 false"
            );
            c.fill_rect(Rect::new(8.0, 0.0, 1.0, 1.0), Color::WHITE);
            c.pop_layer();
            assert_eq!(c.scene.instances().len(), MAX_LAYER_DEPTH);
            c.fill_rect(Rect::new(9.0, 0.0, 1.0, 1.0), Color::WHITE);
            for _ in 0..MAX_LAYER_DEPTH {
                c.pop_layer();
            }
            assert_eq!(c.scene.instances().len(), MAX_LAYER_DEPTH + 1);
            assert_eq!(c.scene.layers().len(), MAX_LAYER_DEPTH);
            assert_eq!(c.scene.state.clips(), base_clips.as_slice());
        }
        assert_eq!(scene.instances().len(), MAX_LAYER_DEPTH + 1);
        assert!(!scene.instances().is_empty());
    }

    #[test]
    fn gpu_layer_opacity_is_clamped_and_non_finite_fails_closed() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            for opacity in [1.5, -0.25, f32::NAN, f32::INFINITY] {
                assert!(c.push_layer(Rect::new(0.0, 0.0, 10.0, 10.0), opacity));
                c.fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), Color::WHITE);
                c.pop_layer();
            }
        }
        let opacities: Vec<f32> = scene.layers().iter().map(|layer| layer.opacity).collect();
        assert_eq!(opacities, vec![1.0, 0.0, 0.0, 0.0]);
        assert_eq!(scene.instances().len(), 4);
    }

    #[test]
    fn finish_discards_instances_and_completed_children_of_unclosed_layers() {
        let mut scene = GpuScene::new(None);
        scene.set_viewport(320, 200);
        scene.begin_frame();
        scene.push_instance(GpuInstance::solid(
            [0.0, 0.0],
            [5.0, 5.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
        ));
        assert!(scene.push_layer(Rect::new(0.0, 0.0, 100.0, 100.0), 0.5));
        scene.push_instance(GpuInstance::solid(
            [10.0, 10.0],
            [5.0, 5.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
        ));
        assert!(scene.push_layer(Rect::new(0.0, 0.0, 50.0, 50.0), 0.5));
        scene.push_instance(GpuInstance::solid(
            [20.0, 20.0],
            [5.0, 5.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
        ));
        scene.pop_layer();
        assert_eq!(scene.layers().len(), 1);

        let mut font = EmptyFont;
        let meta = scene.finish(&mut font);
        assert_eq!(meta.instance_count, 1);
        assert_eq!(scene.instances().len(), 1);
        assert_eq!(scene.instances()[0].pos, [0.0, 0.0]);
        assert!(scene.layers().is_empty());
        assert_eq!(scene.state.clips().len(), 1);
        assert_eq!(scene.state.transforms().len(), 0);
        assert_eq!(scene.state.opacity_depth(), 0);
    }

    #[test]
    fn render_op_planner_splits_image_batches_at_nested_layer_boundaries() {
        let batches = [
            GpuBatch {
                start: 0,
                count: 3,
                image: None,
            },
            GpuBatch {
                start: 3,
                count: 1,
                image: Some(9),
            },
            GpuBatch {
                start: 4,
                count: 1,
                image: None,
            },
        ];
        let outer = GpuLayer {
            start: 1,
            end: 4,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 0.75,
            depth: 0,
        };
        let inner = GpuLayer {
            start: 2,
            end: 3,
            bounds: Rect::new(0.0, 0.0, 50.0, 50.0),
            opacity: 0.5,
            depth: 1,
        };
        assert_eq!(
            plan_gpu_render_ops(5, &batches, &[inner, outer]),
            vec![
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(outer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 1,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(inner),
                GpuRenderOp::Draw(GpuBatch {
                    start: 2,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(inner),
                GpuRenderOp::Draw(GpuBatch {
                    start: 3,
                    count: 1,
                    image: Some(9),
                }),
                GpuRenderOp::EndLayer(outer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 4,
                    count: 1,
                    image: None,
                }),
            ]
        );
    }

    #[test]
    fn render_op_planner_orders_shared_layer_endpoints_and_keeps_fast_path_batches() {
        let batches = [
            GpuBatch {
                start: 0,
                count: 1,
                image: None,
            },
            GpuBatch {
                start: 1,
                count: 1,
                image: Some(7),
            },
        ];
        assert_eq!(
            plan_gpu_render_ops(2, &batches, &[]),
            batches
                .iter()
                .copied()
                .map(GpuRenderOp::Draw)
                .collect::<Vec<_>>(),
            "无图层时指令流必须保持既有批次边界与顺序"
        );

        let outer = GpuLayer {
            start: 0,
            end: 2,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 1.0,
            depth: 0,
        };
        let inner = GpuLayer {
            start: 0,
            end: 2,
            bounds: Rect::new(0.0, 0.0, 50.0, 50.0),
            opacity: 0.5,
            depth: 1,
        };
        assert_eq!(
            plan_gpu_render_ops(2, &batches, &[inner, outer]),
            vec![
                GpuRenderOp::BeginLayer(outer),
                GpuRenderOp::BeginLayer(inner),
                GpuRenderOp::Draw(batches[0]),
                GpuRenderOp::Draw(batches[1]),
                GpuRenderOp::EndLayer(inner),
                GpuRenderOp::EndLayer(outer),
            ]
        );
        assert_eq!(
            plan_gpu_render_ops(
                2,
                &batches,
                &[GpuLayer {
                    start: 2,
                    end: 2,
                    ..outer
                }]
            ),
            batches
                .iter()
                .copied()
                .map(GpuRenderOp::Draw)
                .collect::<Vec<_>>(),
            "空区间图层必须被忽略"
        );
    }

    #[test]
    fn render_op_planner_reuses_depth_for_sibling_layers_in_end_before_start_order() {
        let batches = [GpuBatch {
            start: 0,
            count: 3,
            image: None,
        }];
        let first = GpuLayer {
            start: 1,
            end: 2,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 0.75,
            depth: 0,
        };
        let second = GpuLayer {
            start: 2,
            end: 3,
            bounds: Rect::new(10.0, 20.0, 50.0, 40.0),
            opacity: 0.25,
            depth: 0,
        };

        assert_eq!(
            plan_gpu_render_ops(3, &batches, &[second, first]),
            vec![
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(first),
                GpuRenderOp::Draw(GpuBatch {
                    start: 1,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(first),
                GpuRenderOp::BeginLayer(second),
                GpuRenderOp::Draw(GpuBatch {
                    start: 2,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(second),
            ],
            "相邻兄弟层必须共用 depth=0，并在开始下一层前结束上一层"
        );
    }

    #[test]
    fn render_op_planner_attaches_blends_in_layer_recording_order() {
        let outer = GpuLayer {
            start: 0,
            end: 4,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 1.0,
            depth: 0,
        };
        let inner = GpuLayer {
            start: 1,
            end: 3,
            bounds: Rect::new(10.0, 10.0, 50.0, 50.0),
            opacity: 0.5,
            depth: 1,
        };
        assert_eq!(
            plan_gpu_render_ops_with_blends(
                5,
                &[GpuBatch {
                    start: 0,
                    count: 5,
                    image: None,
                }],
                &[inner, outer],
                &[BlendMode::Add, BlendMode::Normal],
            ),
            vec![
                GpuRenderOp::BeginLayer(outer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::BeginLayer(inner),
                GpuRenderOp::Draw(GpuBatch {
                    start: 1,
                    count: 2,
                    image: None,
                }),
                GpuRenderOp::EndLayerWithBlend(inner, BlendMode::Add),
                GpuRenderOp::Draw(GpuBatch {
                    start: 3,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(outer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 4,
                    count: 1,
                    image: None,
                }),
            ],
            "Normal 必须保持 EndLayer，只有非默认模式切换为 EndLayerWithBlend"
        );
    }

    #[test]
    fn render_op_planner_defaults_missing_blend_entries_to_normal() {
        let layer = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 0.5,
            depth: 0,
        };
        assert_eq!(
            plan_gpu_render_ops_with_blends(1, &[], &[layer], &[]),
            vec![
                GpuRenderOp::BeginLayer(layer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayer(layer),
            ]
        );
    }

    #[test]
    fn render_op_planner_skips_blend_entries_for_empty_layers() {
        let empty = GpuLayer {
            start: 0,
            end: 0,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 1.0,
            depth: 0,
        };
        let valid = GpuLayer {
            start: 0,
            end: 1,
            ..empty
        };
        assert_eq!(
            plan_gpu_render_ops_with_blends(
                1,
                &[],
                &[empty, valid],
                &[BlendMode::Normal, BlendMode::Add],
            ),
            vec![
                GpuRenderOp::BeginLayer(valid),
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayerWithBlend(valid, BlendMode::Add),
            ],
            "空区间图层被忽略时，其混合模式条目也必须一并跳过"
        );
    }

    #[test]
    fn gpu_canvas_records_add_layer_composite_mode() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            assert!(c.push_layer_with_blend(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                0.5,
                BlendMode::Add,
            ));
            c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            c.pop_layer();
        }
        assert_eq!(
            scene.render_ops().last(),
            Some(&GpuRenderOp::EndLayerWithBlend(
                GpuLayer {
                    start: 0,
                    end: 1,
                    bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
                    opacity: 0.5,
                    depth: 0,
                },
                BlendMode::Add,
            ))
        );
    }

    #[test]
    fn gpu_canvas_records_full_layer_composite_and_clips_output_only() {
        use y901_ui::MaskMode;

        let (mut soft, mut scene) = canvas();
        let mask = scene.upload_texture(2, 2, &[255; 16]);
        let mask = LayerMask::new(
            mask,
            MaskMode::Luminance,
            true,
            Rect::new(10.0, 5.0, 80.0, 50.0),
        );
        let transform = Affine2D::translation(5.0, 10.0);
        let spec = LayerSpec::new(Rect::new(20.0, 10.0, 60.0, 40.0), 0.75)
            .with_blend(BlendMode::Multiply)
            .with_mask(mask)
            .with_transform(transform)
            .with_gaussian_blur(2.5);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(30.0, 20.0, 40.0, 20.0));
            assert!(c.push_layer_spec(spec));
            c.fill_rect(Rect::new(20.0, 10.0, 60.0, 40.0), Color::WHITE);
            c.pop_layer();
            c.pop_clip();
        }

        assert_eq!(scene.instances().len(), 1);
        assert_eq!(scene.instances()[0].pos, [20.0, 10.0]);
        assert_eq!(
            scene.instances()[0].size,
            [60.0, 40.0],
            "扩展图层必须在局部边界内完整录制，不能先被外层裁剪截断"
        );
        let layer = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(20.0, 10.0, 60.0, 40.0),
            opacity: 0.75,
            depth: 0,
        };
        assert_eq!(scene.layers(), &[layer]);
        let composite = GpuLayerComposite {
            blend: BlendMode::Multiply,
            mask: Some(mask),
            transform: Some(transform),
            output_bounds: Rect::new(30.0, 20.0, 40.0, 20.0),
            blur: 2.5,
        };
        assert_eq!(scene.layer_composites(), &[composite]);
        assert_eq!(
            scene.render_ops().last(),
            Some(&GpuRenderOp::EndLayerWithComposite(layer, composite)),
            "完整图层参数必须进入通用合成弹栈指令"
        );
    }

    #[test]
    fn gpu_canvas_blur_expands_output_bounds_in_local_space_and_clips() {
        let (mut soft, mut scene) = canvas();
        let bounds = Rect::new(50.0, 50.0, 40.0, 40.0);
        let transform = Affine2D::scale(2.0, 2.0);
        let spec = LayerSpec::new(bounds, 1.0)
            .with_transform(transform)
            .with_gaussian_blur(2.0);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(90.0, 90.0, 100.0, 100.0));
            assert!(c.push_layer_spec(spec));
            c.fill_rect(bounds, Color::WHITE);
            c.pop_layer();
            c.pop_clip();
        }

        assert_eq!(scene.instances().len(), 1);
        assert_eq!(scene.instances()[0].pos, [50.0, 50.0]);
        assert_eq!(scene.instances()[0].size, [40.0, 40.0]);
        let layer = GpuLayer {
            start: 0,
            end: 1,
            bounds,
            opacity: 1.0,
            depth: 0,
        };
        assert_eq!(scene.layers(), &[layer]);
        let composite = GpuLayerComposite {
            blend: BlendMode::Normal,
            mask: None,
            transform: Some(transform),
            output_bounds: Rect::new(90.0, 90.0, 100.0, 100.0),
            blur: 2.0,
        };
        assert_eq!(scene.layer_composites(), &[composite]);
        assert_eq!(
            scene.render_ops().last(),
            Some(&GpuRenderOp::EndLayerWithComposite(layer, composite))
        );
    }

    #[test]
    fn gpu_canvas_blur_output_bounds_clamp_to_viewport_without_zero_expansion() {
        let (mut soft, mut scene) = canvas();
        let edge_bounds = Rect::new(290.0, 170.0, 40.0, 40.0);
        let zero_bounds = Rect::new(20.0, 20.0, 30.0, 30.0);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            assert!(c.push_layer_spec(LayerSpec::new(edge_bounds, 1.0).with_gaussian_blur(2.0)));
            c.fill_rect(edge_bounds, Color::WHITE);
            c.pop_layer();
            assert!(c.push_layer_spec(LayerSpec::new(zero_bounds, 1.0).with_gaussian_blur(0.0)));
            c.fill_rect(zero_bounds, Color::WHITE);
            c.pop_layer();
            assert!(
                !c.push_layer_spec(LayerSpec::new(zero_bounds, 1.0).with_gaussian_blur(f32::NAN))
            );
            c.pop_layer();
        }

        assert_eq!(scene.layers().len(), 2);
        assert_eq!(
            scene.layers()[0].bounds,
            Rect::new(290.0, 170.0, 30.0, 30.0),
            "局部录制区仍是 bounds ∩ viewport"
        );
        assert_eq!(
            scene.layer_composites()[0].output_bounds,
            Rect::new(284.0, 164.0, 36.0, 36.0),
            "局部外扩 6px 后必须被视口裁回"
        );
        assert_eq!(scene.layers()[1].bounds, zero_bounds);
        assert_eq!(
            scene.layer_composites()[1].output_bounds,
            zero_bounds,
            "sigma=0 不得外扩输出边界"
        );
    }

    #[test]
    fn gpu_canvas_fails_closed_for_missing_mask_and_keeps_layer_pairing() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(10.0, 10.0, 20.0, 20.0));
            assert!(c.push_layer(Rect::new(0.0, 0.0, 100.0, 100.0), 0.5));
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
            assert!(!c.push_layer_spec(
                LayerSpec::new(Rect::new(0.0, 0.0, 100.0, 100.0), 1.0).with_mask(LayerMask::new(
                    TextureId(999),
                    MaskMode::Alpha,
                    false,
                    Rect::new(0.0, 0.0, 100.0, 100.0),
                ))
            ));
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
            c.pop_layer();
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
            c.pop_layer();
            c.pop_clip();
        }

        let instances = scene.instances();
        assert_eq!(
            instances.len(),
            2,
            "缺失遮罩的嵌套层内容必须被抑制，且不能破坏父子层的压栈配对"
        );
        for instance in instances {
            assert_eq!(instance.pos, [10.0, 10.0]);
            assert_eq!(instance.size, [20.0, 20.0]);
        }
        let layer = GpuLayer {
            start: 0,
            end: 2,
            bounds: Rect::new(10.0, 10.0, 20.0, 20.0),
            opacity: 0.5,
            depth: 0,
        };
        assert_eq!(scene.layers(), &[layer]);
        assert_eq!(
            scene.render_ops(),
            vec![
                GpuRenderOp::BeginLayer(layer),
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 2,
                    image: None,
                }),
                GpuRenderOp::EndLayer(layer),
            ]
        );
    }

    #[test]
    fn clips_rectangles_before_emitting() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(10.0, 10.0, 20.0, 20.0));
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
        }
        let i = scene.instances()[0];
        assert_eq!(i.pos, [10.0, 10.0]);
        assert_eq!(i.size, [20.0, 20.0]);
    }

    #[test]
    fn stroke_rect_emits_non_overlapping_bands() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.stroke_rect(
                Rect::new(2.0, 2.0, 10.0, 10.0),
                Color::rgba(1.0, 1.0, 1.0, 0.5),
                2.0,
            );
        }
        let geometry = scene
            .instances()
            .iter()
            .map(|instance| (instance.pos, instance.size))
            .collect::<Vec<_>>();
        assert_eq!(
            geometry,
            vec![
                ([2.0, 2.0], [10.0, 2.0]),
                ([2.0, 4.0], [2.0, 6.0]),
                ([10.0, 4.0], [2.0, 6.0]),
                ([2.0, 10.0], [10.0, 2.0]),
            ]
        );

        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.stroke_rect(
                Rect::new(0.0, 0.0, 8.0, 8.0),
                Color::rgba(1.0, 1.0, 1.0, 0.5),
                20.0,
            );
        }
        let geometry = scene
            .instances()
            .iter()
            .map(|instance| (instance.pos, instance.size))
            .collect::<Vec<_>>();
        assert_eq!(
            geometry,
            vec![([0.0, 0.0], [8.0, 4.0]), ([0.0, 4.0], [8.0, 4.0])],
            "oversized strokes fill the rect exactly once"
        );
    }

    #[test]
    fn gradient_instance_normalises_along_rect() {
        let i = GpuInstance::gradient_rect(
            [0.0, 0.0],
            [100.0, 10.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 0.0],
        );
        assert_eq!(i.gradient[2], 1.0);
        assert!((i.gradient[0] - 0.01).abs() < 1e-6);
        assert_eq!(i.gradient[3], 0.0);
    }

    #[test]
    fn clipped_gradient_preserves_basis_phase() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(50.0, 0.0, 50.0, 100.0));
            c.fill_gradient_rect_dir(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                Color::rgb(0.0, 0.0, 0.0),
                Color::rgb(1.0, 1.0, 1.0),
                (1.0, 0.0),
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [50.0, 0.0]);
        assert_eq!(inst.size, [50.0, 100.0]);
        assert!((inst.gradient[0] - 0.01).abs() < 1e-6);
        assert!((inst.gradient[3] - 0.5).abs() < 1e-6);
        let visible_left_t = 0.0 * inst.gradient[0] + 0.0 * inst.gradient[1] + inst.gradient[3];
        let visible_right_t = 50.0 * inst.gradient[0] + inst.gradient[3];
        assert!((visible_left_t - 0.5).abs() < 1e-6);
        assert!((visible_right_t - 1.0).abs() < 1e-6);
    }

    #[test]
    fn diagonal_clipped_gradient_offsets_both_axes() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(25.0, 50.0, 25.0, 25.0));
            c.fill_gradient_rect_dir(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                Color::BLACK,
                Color::WHITE,
                (1.0, 1.0),
            );
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [25.0, 50.0]);
        assert_eq!(inst.size, [25.0, 25.0]);
        assert!((inst.gradient[0] - 0.005).abs() < 1e-6);
        assert!((inst.gradient[1] - 0.005).abs() < 1e-6);
        let origin_t = inst.gradient[3];
        assert!((origin_t - 0.375).abs() < 1e-6);
        let far_t = 25.0 * inst.gradient[0] + 25.0 * inst.gradient[1] + inst.gradient[3];
        assert!((far_t - 0.625).abs() < 1e-6);
    }

    fn shader_radial_t(instance: &GpuInstance, x: f32, y: f32) -> f32 {
        let px = [x - instance.pos[0], y - instance.pos[1]];
        ((px[0] - instance.gradient[0]).hypot(px[1] - instance.gradient[1])
            / instance.gradient[3].max(0.000001))
        .clamp(0.0, 1.0)
    }

    fn shader_conical_t(instance: &GpuInstance, x: f32, y: f32) -> f32 {
        let px = [x - instance.pos[0], y - instance.pos[1]];
        let d = [px[0] - instance.gradient[0], px[1] - instance.gradient[1]];
        if d[0] * d[0] + d[1] * d[1] <= 1e-12 {
            return 0.0;
        }
        let tau = std::f32::consts::TAU;
        (d[1].atan2(d[0]) - instance.gradient[3]).rem_euclid(tau) / tau
    }

    #[test]
    fn clipped_radial_and_conical_gradients_preserve_original_center() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(8.0, 4.0, 8.0, 16.0));
            c.fill_radial_gradient(
                Rect::new(4.0, 4.0, 16.0, 16.0),
                Color::rgb(1.0, 0.0, 0.0),
                Color::rgb(0.0, 0.0, 1.0),
                (12.5, 12.5),
                8.0,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let radial = scene.instances()[0];
        assert_eq!(radial.pos, [8.0, 4.0]);
        assert_eq!(radial.size, [8.0, 16.0]);
        assert_eq!(radial.uv_rect, [0.0; 4]);
        assert_eq!(radial.gradient, [4.5, 8.5, 3.0, 8.0]);
        assert_eq!(radial.params, [0.0, 1.0, 0.0, 1.0]);
        assert!((shader_radial_t(&radial, 8.5, 12.5) - 0.5).abs() < 1e-6);
        assert_eq!(shader_radial_t(&radial, 12.5, 12.5), 0.0);

        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(12.0, 4.0, 8.0, 16.0));
            c.fill_conical_gradient(
                Rect::new(4.0, 4.0, 16.0, 16.0),
                Color::rgb(1.0, 0.0, 0.0),
                Color::rgb(0.0, 0.0, 1.0),
                (12.5, 12.5),
                -std::f32::consts::FRAC_PI_2,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let conical = scene.instances()[0];
        assert_eq!(conical.pos, [12.0, 4.0]);
        assert_eq!(conical.size, [8.0, 16.0]);
        assert_eq!(conical.uv_rect, [0.0; 4]);
        assert_eq!(conical.gradient[0], 0.5);
        assert_eq!(conical.gradient[1], 8.5);
        assert_eq!(conical.gradient[2], 4.0);
        assert!((conical.gradient[3] - 3.0 * std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert_eq!(shader_conical_t(&conical, 12.5, 12.5), 0.0);
        assert!((shader_conical_t(&conical, 16.5, 12.5) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn radial_and_conical_gradients_scale_with_transform_and_bake_opacity() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(10.0, 10.0), 2.0);
            c.push_opacity(0.5);
            c.fill_radial_gradient(
                Rect::new(5.0, 5.0, 10.0, 10.0),
                Color::WHITE,
                Color::BLACK,
                (10.0, 15.0),
                6.0,
            );
            c.fill_conical_gradient(
                Rect::new(5.0, 5.0, 10.0, 10.0),
                Color::WHITE,
                Color::BLACK,
                (10.0, 15.0),
                std::f32::consts::FRAC_PI_2,
            );
        }
        assert_eq!(scene.instances().len(), 2);
        let radial = scene.instances()[0];
        assert_eq!(radial.pos, [0.0, 0.0]);
        assert_eq!(radial.size, [20.0, 20.0]);
        assert_eq!(radial.gradient, [10.0, 20.0, 3.0, 12.0]);
        assert_eq!(radial.params[3], 0.5);
        let conical = scene.instances()[1];
        assert_eq!(conical.pos, [0.0, 0.0]);
        assert_eq!(conical.size, [20.0, 20.0]);
        assert_eq!(
            conical.gradient,
            [10.0, 20.0, 4.0, std::f32::consts::FRAC_PI_2]
        );
        assert_eq!(conical.params[3], 0.5);
    }

    #[test]
    fn radial_and_conical_gradients_reject_invalid_inputs() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            let red = Color::rgb(1.0, 0.0, 0.0);
            let blue = Color::rgb(0.0, 0.0, 1.0);
            c.fill_radial_gradient(Rect::new(0.0, 0.0, 8.0, 8.0), red, blue, (4.0, 4.0), 0.0);
            c.fill_radial_gradient(Rect::new(0.0, 0.0, 8.0, 8.0), red, blue, (4.0, 4.0), -1.0);
            c.fill_radial_gradient(
                Rect::new(0.0, 0.0, 8.0, 8.0),
                red,
                blue,
                (f32::NAN, 4.0),
                4.0,
            );
            c.fill_radial_gradient(
                Rect::new(f32::NAN, 0.0, 8.0, 8.0),
                red,
                blue,
                (4.0, 4.0),
                4.0,
            );
            c.fill_radial_gradient(
                Rect::new(0.0, 0.0, 8.0, 8.0),
                Color::rgba(0.0, 0.0, f32::INFINITY, 1.0),
                blue,
                (4.0, 4.0),
                4.0,
            );
            c.fill_conical_gradient(
                Rect::new(0.0, 0.0, 8.0, 8.0),
                red,
                blue,
                (4.0, 4.0),
                f32::NAN,
            );
            c.fill_conical_gradient(Rect::new(0.0, 0.0, 0.0, 8.0), red, blue, (4.0, 4.0), 0.0);
            c.fill_conical_gradient(
                Rect::new(0.0, 0.0, 8.0, 8.0),
                red,
                blue,
                (4.0, f32::INFINITY),
                0.0,
            );
        }
        assert!(scene.instances().is_empty());
    }

    #[test]
    fn clipped_gradient_round_rect_keeps_basis_and_radius() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(50.0, 0.0, 50.0, 100.0));
            c.fill_gradient_round_rect(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                Color::BLACK,
                Color::WHITE,
                (1.0, 0.0),
                12.0,
            );
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [50.0, 0.0]);
        assert_eq!(inst.size, [50.0, 100.0]);
        assert!((inst.gradient[0] - 0.01).abs() < 1e-6);
        assert!((inst.gradient[3] - 0.5).abs() < 1e-6);
        assert_eq!(inst.params[0], 12.0);
        assert_eq!(inst.uv_rect, [50.0, 0.0, 100.0, 100.0]);
    }

    fn shader_shadow_coverage(instance: &GpuInstance, x: f32, y: f32) -> f32 {
        let base_half = [instance.uv_rect[2] * 0.5, instance.uv_rect[3] * 0.5];
        let spread = instance.gradient[3];
        let half = [base_half[0] + spread, base_half[1] + spread];
        if half[0] <= 0.0 || half[1] <= 0.0 {
            return 0.0;
        }
        let p = [
            x - instance.pos[0] + instance.uv_rect[0] - base_half[0],
            y - instance.pos[1] + instance.uv_rect[1] - base_half[1],
        ];
        let radius = instance.params[0].clamp(0.0, base_half[0].min(base_half[1]));
        let shadow_radius = (radius + spread).clamp(0.0, half[0].min(half[1]));
        let q = [
            p[0].abs() - half[0] + shadow_radius,
            p[1].abs() - half[1] + shadow_radius,
        ];
        let distance = q[0].max(q[1]).min(0.0) + q[0].max(0.0).hypot(q[1].max(0.0)) - shadow_radius;
        (0.5 - distance / instance.params[1].max(0.001)).clamp(0.0, 1.0)
    }

    #[test]
    fn shadow_instance_encodes_clipped_sdf_shape_and_linear_falloff() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(30.0, 10.0, 40.0, 60.0));
            c.fill_shadow(
                Rect::new(10.0, 10.0, 100.0, 60.0),
                Color::rgba(0.0, 0.0, 0.0, 0.5),
                20.0,
                (4.0, 6.0),
                8.0,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [30.0, 10.0]);
        assert_eq!(inst.size, [40.0, 60.0]);
        assert_eq!(inst.uv_rect, [16.0, -6.0, 100.0, 60.0]);
        assert_eq!(inst.color, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(inst.gradient, [0.0, 0.0, 2.0, 0.0]);
        assert_eq!(inst.params, [20.0, 16.0, 0.0, 1.0]);

        // 裁剪只缩小可见四边形：SDF 仍以平移后的原形状 [14,16,100,60] 为准。
        let clipped_inside = shader_shadow_coverage(&inst, 30.0, 46.0);
        assert!(
            (clipped_inside - 1.0).abs() < 1e-6,
            "可见裁剪边内侧应仍由完整形状覆盖，实际 {clipped_inside}"
        );
        let clipped_top_outside = shader_shadow_coverage(&inst, 64.0, 10.0);
        assert!(
            (clipped_top_outside - 0.125).abs() < 1e-6,
            "形状上边界外 6px 应得到线性衰减 0.125，实际 {clipped_top_outside}"
        );
        let shape_boundary = shader_shadow_coverage(&inst, 14.0, 46.0);
        assert!((shape_boundary - 0.5).abs() < 1e-6);
        let outward_quarter = shader_shadow_coverage(&inst, 10.0, 46.0);
        assert!((outward_quarter - 0.25).abs() < 1e-6);
        assert_eq!(shader_shadow_coverage(&inst, 6.0, 46.0), 0.0);
        assert_eq!(shader_shadow_coverage(&inst, 64.0, 46.0), 1.0);
    }

    #[test]
    fn shadow_scales_offset_radius_blur_and_opacity() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(10.0, 10.0), 2.0);
            c.push_opacity(0.5);
            c.fill_shadow(
                Rect::new(15.0, 15.0, 10.0, 10.0),
                Color::WHITE,
                5.0,
                (3.0, 4.0),
                4.0,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        // rect→[20,20,20,20]；offset*2→(6,8)；radius→10；blur→8；
        // visible = shape [26,28,20,20] 向外扩 9。
        assert_eq!(inst.pos, [17.0, 19.0]);
        assert_eq!(inst.size, [38.0, 38.0]);
        assert_eq!(inst.uv_rect, [-9.0, -9.0, 20.0, 20.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
        assert_eq!(inst.gradient, [0.0, 0.0, 2.0, 0.0]);
    }

    #[test]
    fn shadow_spread_encodes_device_pixels_and_expands_visible_bounds() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(10.0, 10.0), 2.0);
            c.push_opacity(0.5);
            c.fill_shadow_with_spread(
                Rect::new(15.0, 15.0, 10.0, 10.0),
                Color::WHITE,
                5.0,
                (3.0, 4.0),
                4.0,
                2.0,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        // rect→[20,20,20,20]；offset*2→(6,8)；radius→10；blur→8；
        // spread→4；扩展后半尺寸 14、可见外扩 9，因此 [13,15,46,46]。
        assert_eq!(inst.pos, [13.0, 15.0]);
        assert_eq!(inst.size, [46.0, 46.0]);
        assert_eq!(inst.uv_rect, [-13.0, -13.0, 20.0, 20.0]);
        assert_eq!(inst.gradient, [0.0, 0.0, 2.0, 4.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
    }

    #[test]
    fn shadow_spread_changes_sdf_extent_without_rebasing_clip() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_shadow_with_spread(
                Rect::new(10.0, 10.0, 100.0, 60.0),
                Color::BLACK,
                20.0,
                (4.0, 6.0),
                8.0,
                5.0,
            );
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [0.0, 2.0]);
        assert_eq!(inst.size, [128.0, 88.0]);
        assert_eq!(inst.uv_rect, [-14.0, -14.0, 100.0, 60.0]);
        assert_eq!(inst.gradient, [0.0, 0.0, 2.0, 5.0]);

        // 平移形状 [14,16,100,60] 四周扩 5px：左边界 x=9，y=46。
        assert!((shader_shadow_coverage(&inst, 9.0, 46.0) - 0.5).abs() < 1e-6);
        assert!((shader_shadow_coverage(&inst, 5.0, 46.0) - 0.25).abs() < 1e-6);
        assert_eq!(shader_shadow_coverage(&inst, 1.0, 46.0), 0.0);
        assert!(GLSL_SCENE_FRAGMENT.contains("float spread = v_gradient.w;"));
        assert!(GLSL_SCENE_FRAGMENT.contains("vec2 hole_half = half_size - vec2(spread);"));
        assert!(GLSL_SCENE_FRAGMENT.contains("float shadow_r = clamp(r + spread"));
    }

    #[test]
    fn shadow_rejects_invalid_or_invisible_inputs() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_shadow(
                Rect::new(f32::NAN, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
            );
            c.fill_shadow(
                Rect::new(0.0, 0.0, 0.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
            );
            c.fill_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::rgba(0.0, 0.0, 0.0, 0.0),
                2.0,
                (0.0, 0.0),
                4.0,
            );
            c.fill_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                f32::NAN,
                (0.0, 0.0),
                4.0,
            );
            c.fill_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (f32::INFINITY, 0.0),
                4.0,
            );
            c.fill_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                -1.0,
            );
            c.fill_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                f32::NAN,
            );
            c.fill_shadow_with_spread(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
                f32::NAN,
            );
            c.fill_shadow_with_spread(
                Rect::new(0.0, 0.0, 8.0, 8.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
                -4.0,
            );
        }
        assert!(scene.instances().is_empty());
    }

    fn shader_inner_shadow_coverage(instance: &GpuInstance, x: f32, y: f32) -> f32 {
        let half = [instance.uv_rect[2] * 0.5, instance.uv_rect[3] * 0.5];
        let local = [
            x - instance.pos[0] + instance.uv_rect[0],
            y - instance.pos[1] + instance.uv_rect[1],
        ];
        let radius = instance.params[0].clamp(0.0, half[0].min(half[1]));
        let sdf = |px: f32, py: f32, sdf_half: [f32; 2], sdf_radius: f32| {
            let qx = px.abs() - sdf_half[0] + sdf_radius;
            let qy = py.abs() - sdf_half[1] + sdf_radius;
            qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - sdf_radius
        };
        let inside =
            (0.5 - sdf(local[0] - half[0], local[1] - half[1], half, radius)).clamp(0.0, 1.0);
        let spread = instance.gradient[3];
        let hole_half = [half[0] - spread, half[1] - spread];
        if hole_half[0] <= 0.0 || hole_half[1] <= 0.0 {
            return inside;
        }
        let hole_radius = (radius - spread).clamp(0.0, hole_half[0].min(hole_half[1]));
        let shifted = sdf(
            local[0] - instance.gradient[0] - half[0],
            local[1] - instance.gradient[1] - half[1],
            hole_half,
            hole_radius,
        );
        inside * (0.5 + shifted / instance.params[1].max(0.001)).clamp(0.0, 1.0)
    }

    #[test]
    fn inner_shadow_instance_encodes_clipped_shape_shift_and_inner_falloff() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(30.0, 10.0, 40.0, 60.0));
            c.fill_inner_shadow(
                Rect::new(10.0, 10.0, 100.0, 60.0),
                Color::rgba(0.0, 0.0, 0.0, 0.5),
                20.0,
                (8.0, 0.0),
                8.0,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [30.0, 10.0]);
        assert_eq!(inst.size, [40.0, 60.0]);
        assert_eq!(inst.uv_rect, [20.0, 0.0, 100.0, 60.0]);
        assert_eq!(inst.color, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(inst.gradient, [8.0, 0.0, 5.0, 0.0]);
        assert_eq!(inst.params, [20.0, 16.0, 0.0, 1.0]);

        // 裁剪(30,10)处位于原形状内部、但距原形状边界约 20px：正确路径覆盖率为 0。
        // 若错误地把 SDF 重定基到 40×60 裁剪矩形，该点会被当成新边界并产生覆盖。
        let clipped_interior = shader_inner_shadow_coverage(&inst, 30.5, 40.0);
        assert_eq!(clipped_interior, 0.0);

        // 可见裁剪左上角在平移形状的左圆角外，d1≈0.8926：覆盖率
        // = clamp(0.5 - d0) * clamp(0.5 + d1 / 16) ≈ 0.5558。
        let shifted_corner = shader_inner_shadow_coverage(&inst, 30.5, 10.5);
        assert!(
            (shifted_corner - 0.555_786).abs() < 1e-5,
            "平移形状圆角外应按线性内衰减得到 0.555786，实际 {shifted_corner}"
        );

        // 顶边直边处 d0 = d1 = -0.5：0.5 + (-0.5 / 16) = 0.46875。
        let edge_inside = shader_inner_shadow_coverage(&inst, 64.0, 10.5);
        assert!(
            (edge_inside - 0.46875).abs() < 1e-6,
            "平移不改变平行直边的内衰减，实际 {edge_inside}"
        );
    }

    #[test]
    fn inner_shadow_scales_offset_radius_blur_and_opacity() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(10.0, 10.0), 2.0);
            c.push_opacity(0.5);
            c.fill_inner_shadow(
                Rect::new(15.0, 15.0, 10.0, 10.0),
                Color::WHITE,
                5.0,
                (3.0, 4.0),
                4.0,
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        // rect→[20,20,20,20]；offset*2→(6,8)；radius→10；blur→8（softness 16）。
        // 内阴影只绘制在原形状内部，因此可见四边形不向外扩张。
        assert_eq!(inst.pos, [20.0, 20.0]);
        assert_eq!(inst.size, [20.0, 20.0]);
        assert_eq!(inst.uv_rect, [0.0, 0.0, 20.0, 20.0]);
        assert_eq!(inst.gradient, [6.0, 8.0, 5.0, 0.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
    }

    #[test]
    fn inner_shadow_spread_encodes_and_closes_the_hole() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(10.0, 10.0), 2.0);
            c.push_opacity(0.5);
            c.fill_inner_shadow_with_spread(
                Rect::new(15.0, 15.0, 10.0, 10.0),
                Color::WHITE,
                5.0,
                (3.0, 4.0),
                4.0,
                2.0,
            );
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [20.0, 20.0]);
        assert_eq!(inst.size, [20.0, 20.0]);
        assert_eq!(inst.uv_rect, [0.0, 0.0, 20.0, 20.0]);
        assert_eq!(inst.gradient, [6.0, 8.0, 5.0, 4.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);

        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_inner_shadow_with_spread(
                Rect::new(10.0, 10.0, 100.0, 60.0),
                Color::BLACK,
                20.0,
                (8.0, 0.0),
                8.0,
                10.0,
            );
        }
        let inst = scene.instances()[0];
        // spread=10 将 100×60 孔洞缩为 80×40，并把左边界从 x=18 推到 x=28。
        assert!((shader_inner_shadow_coverage(&inst, 30.5, 40.0) - 0.34375).abs() < 1e-5);
        // 原形状左上角仍由原始 SDF 裁剪，不能被扩大的阴影带填满。
        assert_eq!(shader_inner_shadow_coverage(&inst, 10.0, 10.0), 0.0);

        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_inner_shadow_with_spread(
                Rect::new(10.0, 10.0, 20.0, 20.0),
                Color::BLACK,
                4.0,
                (0.0, 0.0),
                4.0,
                10.0,
            );
        }
        let inst = scene.instances()[0];
        let inside = (0.5 - (-0.25) / 1.0_f32).clamp(0.0, 1.0);
        // 孔洞为空时 falloff 固定为 1，只保留原形状内部覆盖率。
        assert!((shader_inner_shadow_coverage(&inst, 10.25, 20.0) - inside).abs() < 1e-6);
    }

    #[test]
    fn inner_shadow_rejects_invalid_or_invisible_inputs() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_inner_shadow(
                Rect::new(f32::NAN, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
            );
            c.fill_inner_shadow(
                Rect::new(0.0, 0.0, 0.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
            );
            c.fill_inner_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::rgba(0.0, 0.0, 0.0, 0.0),
                2.0,
                (0.0, 0.0),
                4.0,
            );
            c.fill_inner_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                f32::NAN,
                (0.0, 0.0),
                4.0,
            );
            c.fill_inner_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (f32::INFINITY, 0.0),
                4.0,
            );
            c.fill_inner_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                -1.0,
            );
            c.fill_inner_shadow(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                f32::NAN,
            );
            c.fill_inner_shadow_with_spread(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                Color::WHITE,
                2.0,
                (0.0, 0.0),
                4.0,
                f32::INFINITY,
            );
        }
        assert!(scene.instances().is_empty());
    }

    fn shader_round_coverage(instance: &GpuInstance, x: f32, y: f32) -> f32 {
        let rounded = instance.params[0] > 0.0 || instance.params[2] > 0.0;
        if !rounded {
            return 1.0;
        }
        let half = [instance.uv_rect[2] * 0.5, instance.uv_rect[3] * 0.5];
        let p = [
            x - instance.pos[0] + instance.uv_rect[0] - half[0],
            y - instance.pos[1] + instance.uv_rect[1] - half[1],
        ];
        let radius = instance.params[0].clamp(0.0, half[0].min(half[1]));
        let q = [p[0].abs() - half[0] + radius, p[1].abs() - half[1] + radius];
        let distance = q[0].max(q[1]).min(0.0) + q[0].max(0.0).hypot(q[1].max(0.0)) - radius;
        if instance.params[2] > 0.0 {
            let width = instance.params[2];
            (0.5 - (distance.abs() - width * 0.5) / instance.params[1].max(0.001)).clamp(0.0, 1.0)
        } else {
            (0.5 - distance / instance.params[1].max(0.001)).clamp(0.0, 1.0)
        }
    }

    #[test]
    fn clipped_round_fill_preserves_original_sdf_geometry() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(30.0, 10.0, 40.0, 60.0));
            c.fill_round_rect(Rect::new(10.0, 10.0, 100.0, 60.0), Color::WHITE, 20.0);
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [30.0, 10.0]);
        assert_eq!(inst.size, [40.0, 60.0]);
        assert_eq!(inst.uv_rect, [20.0, 0.0, 100.0, 60.0]);
        assert_eq!(inst.params[0], 20.0);

        let visible_top_left = shader_round_coverage(&inst, 34.1, 14.1);
        assert!(
            visible_top_left > 0.99,
            "完整形状内部的裁剪点必须被填充，实际覆盖率 {visible_top_left}"
        );
        let wrongly_rebased =
            GpuInstance::round_rect([30.0, 10.0], [40.0, 60.0], [1.0, 1.0, 1.0, 1.0], 20.0);
        assert!(
            shader_round_coverage(&wrongly_rebased, 34.1, 14.1) < 0.01,
            "回归用例必须能区分“按裁剪矩形重算圆角”的错误实现"
        );
    }

    #[test]
    fn clipped_round_stroke_preserves_original_sdf_geometry() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(50.0, 20.0, 50.0, 40.0));
            c.stroke_round_rect(Rect::new(0.0, 0.0, 100.0, 80.0), Color::WHITE, 4.0, 16.0);
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [50.0, 20.0]);
        assert_eq!(inst.size, [50.0, 40.0]);
        assert_eq!(inst.uv_rect, [50.0, 20.0, 100.0, 80.0]);
        assert_eq!(inst.params[0], 16.0);
        assert_eq!(inst.params[2], 4.0);
    }

    #[test]
    fn texture_refcount_and_release_are_tracked() {
        let mut scene = GpuScene::new(None);
        let id = scene.upload_texture(2, 2, &[255; 16]);
        assert!(id.is_valid());
        scene.retain_texture(id);
        scene.release_texture(id);
        assert!(scene.image(id.0).is_some());
        scene.release_texture(id);
        assert!(scene.image(id.0).is_none());
        let mut font = EmptyFont;
        let meta = scene.finish(&mut font);
        assert_eq!(meta.released_images, vec![id.0]);
    }

    #[test]
    fn upload_then_release_within_frame_cancels_upload_and_is_idempotent() {
        let mut scene = GpuScene::new(None);
        let id = scene.upload_texture(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        scene.release_texture(id);
        scene.release_texture(id);

        let mut font = EmptyFont;
        let meta = scene.finish(&mut font);
        assert!(
            meta.image_uploads.is_empty(),
            "同帧上传后又释放的图片不得出现在上传列表"
        );
        assert_eq!(
            meta.released_images,
            vec![id.0],
            "重复释放同一个 id 只能报告一次事件"
        );

        let next = scene.finish(&mut font);
        assert!(next.image_uploads.is_empty());
        assert!(
            next.released_images.is_empty(),
            "finish 必须消费释放事件，不能跨帧重复交付"
        );
    }

    #[test]
    fn request_image_reupload_all_emits_exact_sorted_live_set_once() {
        let mut scene = GpuScene::new(None);
        let first = scene.upload_texture(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        let removed = scene.upload_texture(1, 2, &[9, 10, 11, 12, 13, 14, 15, 16]);
        let third = scene.upload_texture(1, 1, &[17, 18, 19, 20]);
        assert_eq!((first.0, removed.0, third.0), (1, 2, 3));
        scene.release_texture(removed);

        scene.request_image_reupload_all();
        scene.request_image_reupload_all();
        let mut font = EmptyFont;
        let meta = scene.finish(&mut font);
        assert_eq!(
            meta.image_uploads
                .iter()
                .map(|upload| upload.id)
                .collect::<Vec<_>>(),
            vec![first.0, third.0],
            "全量重传必须只包含当前存活 id，按升序去重，且不含已释放 id"
        );
        assert_eq!(
            (
                meta.image_uploads[0].width,
                meta.image_uploads[0].height,
                meta.image_uploads[0].rgba.as_ref(),
            ),
            (2, 1, &[1, 2, 3, 4, 5, 6, 7, 8][..])
        );
        assert_eq!(
            (
                meta.image_uploads[1].width,
                meta.image_uploads[1].height,
                meta.image_uploads[1].rgba.as_ref(),
            ),
            (1, 1, &[17, 18, 19, 20][..])
        );
        assert_eq!(meta.released_images, vec![removed.0]);

        let next = scene.finish(&mut font);
        assert!(
            next.image_uploads.is_empty() && next.released_images.is_empty(),
            "连续 finish 不得重复产出上传或释放事件"
        );

        let fourth = scene.upload_texture(1, 1, &[21, 22, 23, 24]);
        assert_eq!(
            fourth.0, 4,
            "上下文重建前后 TextureId 必须继续单调递增，不能复位造成别名"
        );
    }

    #[test]
    fn image_batches_preserve_submission_order() {
        let (mut soft, mut scene) = canvas();
        let id = scene.upload_texture(1, 1, &[1, 2, 3, 4]);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            c.draw_image(Rect::new(1.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
            c.fill_rect(Rect::new(2.0, 0.0, 1.0, 1.0), Color::rgb(1.0, 0.0, 0.0));
        }
        let batches = scene.batches();
        assert_eq!(
            scene.batches_iter().collect::<Vec<_>>(),
            batches,
            "无分配迭代器必须与 Vec 版本产生完全相同的有序批次"
        );
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].image, None);
        assert_eq!(batches[1].image, Some(id.0));
        assert_eq!(batches[2].image, None);
        for batch in &batches {
            assert_eq!(
                scene.batch_instances(*batch).len(),
                batch.count as usize,
                "批次切片长度必须与 count 一致"
            );
        }
        assert_eq!(scene.batch_instances(batches[1])[0].pos[0], 1.0);
        assert_eq!(
            batches.iter().map(|b| b.count).sum::<u32>(),
            scene.instances().len() as u32
        );
    }

    #[test]
    fn adjacent_images_with_the_same_texture_share_one_batch() {
        let (mut soft, mut scene) = canvas();
        let id = scene.upload_texture(1, 1, &[1, 2, 3, 4]);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.draw_image(Rect::new(0.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
            c.draw_image(Rect::new(1.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
        }
        let batches = scene.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].image, Some(id.0));
        assert_eq!(scene.batch_instances(batches[0]).len(), 2);
    }

    #[test]
    fn image_instances_encode_shared_discrete_mip_lod() {
        let (mut soft, mut scene) = canvas();
        let id = scene.upload_texture(4, 4, &[255; 64]);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.draw_image(Rect::new(0.0, 0.0, 8.0, 8.0), id, ImageStyle::default());
            c.draw_image(Rect::new(0.0, 0.0, 4.0, 4.0), id, ImageStyle::default());
            c.draw_image(Rect::new(0.0, 0.0, 2.0, 2.0), id, ImageStyle::default());
            c.draw_image(Rect::new(0.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
        }
        let lods: Vec<f32> = scene
            .instances()
            .iter()
            .map(|instance| instance.gradient[0])
            .collect();
        assert_eq!(
            lods,
            vec![0.0, 0.0, 1.0, 2.0],
            "图片 LOD 必须与 Soft 使用同一离散规则并钳制到完整链末级"
        );
        assert_eq!(crate::mip::max_image_mip_level(4, 4), 2);
    }

    #[test]
    fn image_shader_uses_explicit_lod_while_layers_keep_direct_sampling() {
        assert!(GLSL_SCENE_FRAGMENT.contains("vec4 tex = textureLod(u_image, v_uv, v_gradient.x);"));
        assert!(GLSL_SCENE_FRAGMENT.contains("out_color = texture(u_image, v_uv) * v_params.w;"));
    }

    fn first_glyph_x(style: &TextStyle) -> f32 {
        let (mut soft, mut scene) = glyph_canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(0.0, 0.0), 0.8);
            c.draw_text(Pos::new(100.0, 60.0), "M", style);
            c.pop_transform();
        }
        scene.instances().first().expect("应产生字形实例").pos[0]
    }

    #[test]
    fn sized_text_transform_is_not_applied_twice() {
        let x = first_glyph_x(&TextStyle::default().size(16.0));
        assert!(
            (x - 80.0).abs() <= 1.0,
            "显式字号文本应落在设备坐标 x≈80，实际 {x}"
        );
    }

    #[test]
    fn cell_text_transform_is_not_applied_twice() {
        let x = first_glyph_x(&TextStyle::default());
        assert!(
            (x - 80.0).abs() <= 1.0,
            "cell 文本应落在设备坐标 x≈80，实际 {x}"
        );
    }

    #[test]
    fn legacy_scaled_text_scales_background_and_decorations_with_glyphs() {
        let (mut soft, mut scene) = glyph_canvas();
        let bg = Color::rgba(0.2, 0.4, 0.6, 1.0);
        let fg = Color::rgba(1.0, 1.0, 1.0, 1.0);
        let style = TextStyle::fg(fg).with_bg(bg).underline().strike_through();
        {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.push_transform(Pos::new(0.0, 0.0), 2.0);
            canvas.draw_text(Pos::new(10.0, 5.0), "a", &style);
            canvas.pop_transform();
        }

        let instances = scene.instances();
        let background = instances
            .iter()
            .find(|instance| instance.uv_rect == [0.0; 4] && instance.color == [0.2, 0.4, 0.6, 1.0])
            .expect("scaled background instance");
        assert_eq!(background.pos, [20.0, 10.0]);
        assert_eq!(background.size, [16.0, 32.0]);

        let decorations: Vec<_> = instances
            .iter()
            .filter(|instance| instance.uv_rect == [0.0; 4] && instance.color == [1.0; 4])
            .collect();
        assert_eq!(decorations.len(), 2, "应有下划线与删除线两条实心矩形");
        assert_eq!(decorations[0].pos, [20.0, 38.0], "下划线随 2× 变换缩放");
        assert_eq!(decorations[0].size, [16.0, 2.0]);
        assert_eq!(decorations[1].pos, [20.0, 26.0], "删除线随 2× 变换缩放");
        assert_eq!(decorations[1].size, [16.0, 2.0]);
    }

    fn assert_bold_shifted_pass_is_reclipped(instances: &[GpuInstance]) {
        assert_eq!(
            instances.len(),
            2,
            "裁剪后的粗体字形必须保留正文与右移 1px 的第二遍"
        );
        let first = instances[0];
        let bold = instances[1];
        assert_eq!(first.pos, [10.0, 24.0]);
        assert_eq!(first.size, [4.0, 8.0]);
        assert_eq!(bold.pos, [11.0, 24.0]);
        assert_eq!(
            bold.size,
            [3.0, 8.0],
            "第二遍必须从右移后的原始 quad 重新裁剪到右边界"
        );
        let close = |a: f32, b: f32| (a - b).abs() <= 1e-6;
        let expected_first_uv = [0.0, 0.0, 0.0625, 0.125];
        let expected_bold_uv = [0.0, 0.0, 0.046875, 0.125];
        assert!(
            first
                .uv_rect
                .iter()
                .zip(expected_first_uv)
                .all(|(actual, expected)| close(*actual, expected)),
            "正文裁剪后的 UV 不正确: {:?}",
            first.uv_rect
        );
        assert!(
            bold.uv_rect
                .iter()
                .zip(expected_bold_uv)
                .all(|(actual, expected)| close(*actual, expected)),
            "右移第二遍的 UV 必须按原始字形局部坐标重新映射: {:?}",
            bold.uv_rect
        );
    }

    #[test]
    fn bold_legacy_and_sized_glyphs_reclip_the_shifted_pass() {
        let clip = Rect::new(0.0, 0.0, 14.0, 100.0);
        for (label, style) in [
            ("legacy", TextStyle::default().bold()),
            ("sized", TextStyle::default().size(16.0).bold()),
        ] {
            let (mut soft, mut scene) = glyph_canvas();
            {
                let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
                canvas.begin_frame();
                canvas.push_clip(clip);
                canvas.draw_text(Pos::new(10.0, 20.0), "M", &style);
                canvas.pop_clip();
            }
            assert!(
                scene
                    .instances()
                    .iter()
                    .all(|instance| instance.pos[0] + instance.size[0] <= clip.right() + 1e-6),
                "{label} 粗体第二遍越过裁剪右边界: {:?}",
                scene.instances()
            );
            assert_bold_shifted_pass_is_reclipped(scene.instances());
        }

        let (mut soft, mut scene) = glyph_canvas();
        {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.push_clip(Rect::new(100.0, 100.0, 20.0, 20.0));
            canvas.draw_text(
                Pos::new(10.0, 20.0),
                "M",
                &TextStyle::default().size(16.0).bold(),
            );
            canvas.pop_clip();
        }
        assert!(
            scene.instances().is_empty(),
            "正文与右移第二遍都完全越界时必须跳过"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn shaped_bold_glyph_reclips_the_shifted_pass() {
        let style = TextStyle::default().bold();
        let layout = crate::text::ShapedLayout {
            glyphs: vec![crate::text::LaidGlyph {
                face: 0,
                glyph: 1,
                x: 0.0,
                y: 0.0,
                cluster: 0,
            }],
            width: 8.0,
            carets: Vec::new(),
        };
        let (mut soft, mut scene) = glyph_canvas();
        {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.push_clip(Rect::new(0.0, 0.0, 14.0, 100.0));
            canvas.paint_shaped_layout(Pos::new(10.0, 20.0), "M", &style, 16.0, &layout);
            canvas.pop_clip();
        }
        assert_bold_shifted_pass_is_reclipped(scene.instances());
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn shaped_draw_width_matches_soft_measure() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let style = TextStyle::default().size(16.0);

        for text in ["hello שלום", "שלום مرحبا", "abc中文مرحبا"] {
            let measured = soft.measure_text(text, &style).w;
            let drawn = {
                let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
                canvas.begin_frame();
                canvas.draw_text(Pos::new(8.0, 8.0), text, &style)
            };
            assert!(
                (measured - drawn).abs() < 0.5,
                "{text}: GPU shaped 绘制宽度 {drawn} 与 Soft 度量 {measured} 不一致"
            );
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_shaped_layout_reuses_soft_cache() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let canvas = GpuCanvas::new(&mut soft, &mut scene);

        let first = canvas
            .build_shaped_layout("hello שלום", 16.0)
            .expect("首次 shaping");
        let second = canvas
            .build_shaped_layout("hello שלום", 16.0)
            .expect("缓存命中");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "GPU shaped 文本必须复用 Soft 的布局缓存，而不是每帧重新 shaping"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_canvas_forwards_structured_shaped_layout_reports() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let canvas = GpuCanvas::new(&mut soft, &mut scene);
        let style = TextStyle::default().size(16.0);
        let text = "e\u{301}x";

        let first = TextMetrics::shaped_layout_report_directional(
            &canvas,
            text,
            &style,
            TextDirection::Auto,
        );
        let TextLayoutReportLookup::Available(first_report) = first else {
            panic!("GpuCanvas must forward the soft backend's shaping report");
        };
        assert_eq!(first_report.text_len, text.len());
        assert_eq!(
            first_report
                .graphemes
                .iter()
                .map(|grapheme| (grapheme.ordinal, grapheme.source_range.clone()))
                .collect::<Vec<_>>(),
            vec![(0, 0..3), (1, 3..4)]
        );
        assert_eq!(first_report.fragments.len(), 1);
        assert!(!first_report.associations.is_empty());

        let second = TextMetrics::shaped_layout_report_directional(
            &canvas,
            text,
            &style,
            TextDirection::Auto,
        );
        let TextLayoutReportLookup::Available(second_report) = second else {
            panic!("GpuCanvas report must remain available on cache hit");
        };
        assert!(
            Arc::ptr_eq(&first_report, &second_report),
            "cache hits must share the same immutable report allocation"
        );

        let ltr = TextMetrics::shaped_layout_report_directional(
            &canvas,
            "()",
            &style,
            TextDirection::Ltr,
        );
        let TextLayoutReportLookup::Available(ltr_report) = ltr else {
            panic!("explicit LTR report must be forwarded");
        };
        let rtl = TextMetrics::shaped_layout_report_directional(
            &canvas,
            "()",
            &style,
            TextDirection::Rtl,
        );
        let TextLayoutReportLookup::Available(rtl_report) = rtl else {
            panic!("explicit RTL report must be forwarded");
        };
        assert!(!Arc::ptr_eq(&ltr_report, &rtl_report));
        assert!(ltr_report.fragments.iter().all(|fragment| !fragment.rtl));
        assert!(rtl_report.fragments.iter().all(|fragment| fragment.rtl));
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_directional_layout_isolated_for_neutral_punctuation() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let canvas = GpuCanvas::new(&mut soft, &mut scene);

        let ltr = canvas
            .build_shaped_layout_directional("()", 16.0, TextDirection::Ltr)
            .expect("显式 LTR");
        let rtl = canvas
            .build_shaped_layout_directional("()", 16.0, TextDirection::Rtl)
            .expect("显式 RTL");
        assert!(!std::sync::Arc::ptr_eq(&ltr, &rtl));
        assert!(
            ltr.carets.windows(2).all(|pair| pair[0].x <= pair[1].x),
            "GPU LTR 布局光标应递增：{:?}",
            ltr.carets
        );
        assert!(
            rtl.carets.windows(2).all(|pair| pair[0].x >= pair[1].x),
            "GPU RTL 布局光标应递减：{:?}",
            rtl.carets
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_shaped_layout_misses_after_soft_set_font() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let text = "hello שלום";

        let first = {
            let canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas
                .build_shaped_layout(text, 16.0)
                .expect("首次 GPU shaping")
        };

        let replacement = crate::MyFontEngine::new(crate::test_fonts::latin_mono(), 16.0, cell)
            .expect("replacement engine");
        soft.set_font(Box::new(replacement), cell);

        let second = {
            let canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas
                .build_shaped_layout(text, 16.0)
                .expect("换字体后重新 GPU shaping")
        };
        assert!(
            !std::sync::Arc::ptr_eq(&first, &second),
            "SoftBackend::set_font 后 GPU shaped 路径不能再命中旧布局"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn strict_shaping_failure_does_not_emit_gpu_instances() {
        let mut style = TextStyle::default().size(16.0);
        style.fg = Color::rgb(1.0, 1.0, 1.0);
        let origin = Pos::new(4.0, 4.0);
        let text = "e\u{301}x";

        let (mut soft, mut scene) = failing_shaping_canvas();
        assert!(TextMetrics::shaping_fail_closed(&soft));
        {
            let canvas = GpuCanvas::new(&mut soft, &mut scene);
            assert_eq!(TextMetrics::measure_text(&canvas, text, &style).w, 0.0);
            assert_eq!(TextMetrics::caret_x(&canvas, text, text.len(), &style), 0.0);
            assert_eq!(TextMetrics::caret_offset(&canvas, text, 20.0, &style), 0);
            assert!(canvas.build_shaped_layout(text, 16.0).is_none());
            assert!(canvas
                .build_shaped_layout_directional(text, 16.0, TextDirection::Ltr)
                .is_none());
            let runs = [TextRun {
                range: 0..text.len(),
                direction: TextDirection::Ltr,
            }];
            assert!(canvas
                .build_shaped_layout_with_runs(text, 16.0, &runs)
                .is_none());
        }

        let (mut soft, mut scene) = failing_shaping_canvas();
        let drawn = {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.draw_text(origin, text, &style)
        };
        assert_eq!(drawn, 0.0);
        assert!(
            scene.instances().is_empty(),
            "Auto shaping 失败不得回退并发出 GPU 字形实例"
        );

        let (mut soft, mut scene) = failing_shaping_canvas();
        let drawn = {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.draw_text_directional(origin, "abc", &style, TextDirection::Ltr)
        };
        assert_eq!(drawn, 0.0);
        assert!(
            scene.instances().is_empty(),
            "显式方向 shaping 失败不得回退并发出 GPU 字形实例"
        );

        let (mut soft, mut scene) = failing_shaping_canvas();
        let runs = [TextRun {
            range: 0..text.len(),
            direction: TextDirection::Ltr,
        }];
        let drawn = {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.draw_text_runs(origin, text, &style, &runs)
        };
        assert_eq!(drawn, 0.0);
        assert!(
            scene.instances().is_empty(),
            "完整 runs shaping 失败不得逐 run 回退并发出 GPU 字形实例"
        );
    }

    struct DirtyFont {
        size: u32,
        reset: bool,
        dirty: Vec<DirtyRect>,
    }

    impl DirtyFont {
        fn new(size: u32, reset: bool, dirty: Vec<DirtyRect>) -> Self {
            Self { size, reset, dirty }
        }
    }

    impl FontEngine for DirtyFont {
        fn glyph(&mut self, _ch: char) -> Option<&crate::GlyphInfo> {
            None
        }
        fn cell_span(&self, _ch: char) -> u32 {
            1
        }
        fn atlas(&self) -> &[u8] {
            &[]
        }
        fn atlas_size(&self) -> u32 {
            self.size
        }
        fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
            (self.reset, std::mem::take(&mut self.dirty))
        }
        fn begin_frame(&mut self) {}
        fn ascent(&self) -> f32 {
            12.0
        }
        fn cell_width(&self) -> f32 {
            8.0
        }
        fn cell_height(&self) -> f32 {
            16.0
        }
    }

    #[test]
    fn finish_reports_atlas_dirty_once_and_resets_pending_state() {
        let mut scene = GpuScene::new(None);
        let mut font = DirtyFont::new(
            16,
            false,
            vec![DirtyRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }],
        );
        let meta = scene.finish(&mut font);
        assert!(!meta.atlas_reset);
        assert_eq!(meta.atlas_size, 16);
        assert_eq!(
            meta.atlas_updates,
            vec![AtlasUpdate {
                x: 1,
                y: 2,
                w: 3,
                h: 4,
            }]
        );
        let meta = scene.finish(&mut font);
        assert_eq!(
            meta.atlas_updates.len(),
            0,
            "脏区是消耗式协议，只能提交一次"
        );
    }

    #[test]
    fn atlas_delta_reset_discards_updates() {
        let mut font = DirtyFont::new(
            16,
            true,
            vec![DirtyRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }],
        );
        let delta = AtlasDelta::commit(&mut font);
        assert!(delta.reset);
        assert_eq!(delta.size, 16);
        assert!(delta.updates.is_empty(), "reset 帧的上传矩形必须为空");
    }

    #[test]
    fn atlas_delta_normalizes_full_rect_and_filters_invalid_rects() {
        let full = AtlasUpdate {
            x: 0,
            y: 0,
            w: 16,
            h: 16,
        };
        let delta = AtlasDelta::from_parts(16, false, vec![full]);
        assert!(delta.reset, "整张图集矩形必须归一化为 reset");
        assert!(delta.updates.is_empty());

        let valid = AtlasUpdate {
            x: 1,
            y: 2,
            w: 3,
            h: 4,
        };
        let delta = AtlasDelta::from_parts(
            16,
            false,
            vec![
                valid,
                AtlasUpdate { w: 0, ..valid },
                AtlasUpdate { x: 14, ..valid },
                AtlasUpdate {
                    x: u32::MAX,
                    ..valid
                },
            ],
        );
        assert!(!delta.reset);
        assert_eq!(delta.updates, vec![valid], "非法矩形必须在 producer 侧过滤");
    }

    #[test]
    fn invalid_texture_upload_is_rejected() {
        let mut scene = GpuScene::new(None);
        assert_eq!(scene.upload_texture(0, 1, &[]), TextureId::INVALID);
        assert_eq!(scene.upload_texture(2, 2, &[0; 3]), TextureId::INVALID);
    }

    #[test]
    fn atlas_updates_must_be_non_empty_and_in_bounds() {
        let ok = AtlasUpdate {
            x: 2,
            y: 3,
            w: 4,
            h: 5,
        };
        assert!(ok.is_in_bounds(16));
        assert!(!AtlasUpdate { w: 0, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { h: 0, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { x: 16, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { x: 13, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { x: u32::MAX, ..ok }.is_in_bounds(16));
    }

    fn clip_quad_reference(
        pos: Pos,
        size: [f32; 2],
        uv: [f32; 4],
        clip: Rect,
    ) -> Option<ClippedQuad> {
        if size[0] <= 0.0 || size[1] <= 0.0 {
            return None;
        }
        let quad = Rect::new(pos.x, pos.y, size[0], size[1]);
        let inter = quad.intersect(clip);
        if inter.is_empty() {
            return None;
        }
        let sx = inter.w / quad.w;
        let sy = inter.h / quad.h;
        let du = uv[2] - uv[0];
        let dv = uv[3] - uv[1];
        let ox = (inter.x - quad.x) / quad.w;
        let oy = (inter.y - quad.y) / quad.h;
        Some(ClippedQuad {
            pos: Pos::new(inter.x, inter.y),
            size: [inter.w, inter.h],
            uv: [
                uv[0] + du * ox,
                uv[1] + dv * oy,
                uv[0] + du * (ox + sx),
                uv[1] + dv * (oy + sy),
            ],
        })
    }

    fn assert_quad_close(actual: ClippedQuad, expected: ClippedQuad, context: &str) {
        let close = |a: f32, b: f32| (a - b).abs() <= 1e-5;
        assert!(
            close(actual.pos.x, expected.pos.x)
                && close(actual.pos.y, expected.pos.y)
                && close(actual.size[0], expected.size[0])
                && close(actual.size[1], expected.size[1])
                && actual
                    .uv
                    .iter()
                    .zip(expected.uv.iter())
                    .all(|(a, b)| close(*a, *b)),
            "{context}: 快路径与参考实现不一致\nactual={actual:?}\nexpected={expected:?}"
        );
    }

    #[test]
    fn clip_quad_fully_contained_is_identity() {
        let pos = Pos::new(8.0, 12.0);
        let size = [4.0, 6.0];
        let uv = [0.125, 0.25, 0.375, 0.5];
        let quad = clip_quad(pos, size, uv, Rect::new(0.0, 0.0, 100.0, 100.0))
            .expect("完全包含的字形必须保留");

        assert_eq!(quad.pos, pos);
        assert_eq!(quad.size, size);
        assert_eq!(quad.uv, uv);
    }

    #[test]
    fn clip_quad_partial_overlap_matches_reference() {
        let cases = [
            (
                Pos::new(90.0, 10.0),
                [20.0, 6.0],
                [0.1, 0.2, 0.3, 0.4],
                Rect::new(0.0, 0.0, 100.0, 100.0),
            ),
            (
                Pos::new(-4.0, 20.0),
                [10.0, 8.0],
                [0.0, 0.0, 1.0, 1.0],
                Rect::new(0.0, 0.0, 100.0, 100.0),
            ),
            (
                Pos::new(30.0, 30.0),
                [10.0, 10.0],
                [0.25, 0.25, 0.75, 0.75],
                Rect::new(35.0, 35.0, 1.0, 1.0),
            ),
        ];
        for (index, (pos, size, uv, clip)) in cases.into_iter().enumerate() {
            let fast = clip_quad(pos, size, uv, clip);
            let reference = clip_quad_reference(pos, size, uv, clip);
            match (fast, reference) {
                (Some(fast), Some(reference)) => {
                    assert_quad_close(fast, reference, &format!("partial case {index}"));
                }
                (None, None) => {}
                other => panic!("partial case {index}: 快路径/参考实现返回不一致: {other:?}"),
            }
        }
    }

    #[test]
    fn clip_quad_outside_is_none() {
        for pos in [
            Pos::new(-20.0, 10.0),
            Pos::new(100.0, 10.0),
            Pos::new(10.0, -20.0),
            Pos::new(10.0, 100.0),
        ] {
            assert!(
                clip_quad(
                    pos,
                    [8.0, 8.0],
                    [0.0, 0.0, 1.0, 1.0],
                    Rect::new(0.0, 0.0, 100.0, 100.0)
                )
                .is_none(),
                "完全在裁剪框外的字形必须被丢弃：{pos:?}"
            );
        }
    }

    #[test]
    fn clip_quad_rejects_non_finite_inputs() {
        let clip = Rect::new(0.0, 0.0, 100.0, 100.0);
        let uv = [0.0, 0.0, 1.0, 1.0];
        assert!(clip_quad(Pos::new(f32::NAN, 0.0), [8.0, 8.0], uv, clip).is_none());
        assert!(clip_quad(Pos::new(0.0, 0.0), [f32::INFINITY, 8.0], uv, clip).is_none());
        assert!(clip_quad(
            Pos::new(0.0, 0.0),
            [8.0, 8.0],
            uv,
            Rect::new(f32::NAN, 0.0, 100.0, 100.0)
        )
        .is_none());
        assert!(clip_quad(
            Pos::new(0.0, 0.0),
            [8.0, 8.0],
            [0.0, f32::NAN, 1.0, 1.0],
            clip
        )
        .is_none());
    }

    #[test]
    fn clip_quad_grid_matches_reference() {
        let positions = [-12.0_f32, 0.0, 8.0, 48.0, 92.0, 100.0, 120.0];
        let sizes = [0.0_f32, 1.0, 4.0, 16.0];
        let clips = [
            Rect::new(0.0, 0.0, 100.0, 100.0),
            Rect::new(10.0, 20.0, 30.0, 40.0),
            Rect::new(-5.0, -5.0, 20.0, 200.0),
        ];
        for &x in &positions {
            for &y in &[positions[0], positions[2], positions[5]] {
                for &w in &sizes {
                    for &h in &[sizes[0], sizes[1], sizes[3]] {
                        for clip in clips {
                            let fast =
                                clip_quad(Pos::new(x, y), [w, h], [0.0, 0.0, 1.0, 1.0], clip);
                            let reference = clip_quad_reference(
                                Pos::new(x, y),
                                [w, h],
                                [0.0, 0.0, 1.0, 1.0],
                                clip,
                            );
                            match (fast, reference) {
                                (Some(fast), Some(reference)) => assert_quad_close(
                                    fast,
                                    reference,
                                    &format!("grid x={x} y={y} w={w} h={h} clip={clip:?}"),
                                ),
                                (None, None) => {}
                                other => {
                                    panic!("grid x={x} y={y} w={w} h={h} clip={clip:?}: {other:?}")
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
