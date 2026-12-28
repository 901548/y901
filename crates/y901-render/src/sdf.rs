//! 圆角矩形 SDF 覆盖率计算。
//!
//! 与 `crates/y901-backend-win32/src/backend/d3d11.rs` 的 `ps_main` 中 SDF 分支
//! **逐字对应**。改这里必须同步改那里（反之亦然），否则 D3D 与 Soft 的描边
//! 会出现肉眼可见的宽度偏差。
//!
//! 公式来源：标准圆角矩形有向距离场 + 1px 线性过渡覆盖率。
//! 无 `ddx`/`ddy`、无多采样，`softness` 固定 `1.0`——正因为如此，CPU 才能低成本复现。

/// 圆角矩形有向距离场。
///
/// - `p`：相对矩形**中心**的像素坐标（像素中心采样，即 `x + 0.5`）
/// - `half`：矩形半尺寸
/// - `r`：圆角半径（内部会 clamp 到 `min(half)`，与着色器一致）
///
/// 返回：`< 0` 在内部，`> 0` 在外部，单位 = 像素。
#[inline]
pub fn rounded_rect_distance(p: (f32, f32), half: (f32, f32), r: f32) -> f32 {
    // 对应 HLSL: float r = clamp(input.params.x, 0.0, min(half_size.x, half_size.y));
    let r = r.clamp(0.0, half.0.min(half.1));
    // 对应: float2 q = abs(p) - half_size + r;
    let qx = p.0.abs() - half.0 + r;
    let qy = p.1.abs() - half.1 + r;
    // 对应: float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    qx.max(qy).min(0.0) + (ox * ox + oy * oy).sqrt() - r
}

/// 描边覆盖率：`|d| <= width/2` 的环，1px 线性过渡。
///
/// 对应 HLSL：`saturate(0.5 - (abs(d) - w * 0.5) / soft)`。
/// `softness` 固定 `1.0`，保留参数只为与着色器参数位（`params.y`）对齐。
#[inline]
pub fn stroke_coverage(d: f32, width: f32, softness: f32) -> f32 {
    let soft = softness.max(0.001);
    (0.5 - (d.abs() - width * 0.5) / soft).clamp(0.0, 1.0)
}

/// 实心填充覆盖率：`saturate(0.5 - d / soft)`（着色器的非描边分支）。
#[inline]
pub fn fill_coverage(d: f32, softness: f32) -> f32 {
    let soft = softness.max(0.001);
    (0.5 - d / soft).clamp(0.0, 1.0)
}

/// 外阴影的线性衰减带宽：`max(2 * blur, 1)`。
///
/// 与 Soft 参考实现及 GLSL/HLSL 阴影分支共用同一口径。`blur == 0` 时保留
/// 1px 抗锯过渡，等价于普通 SDF 填充。
#[inline]
pub(crate) fn shadow_softness(blur: f32) -> f32 {
    (2.0 * blur.max(0.0)).max(1.0)
}

/// 计算外阴影在 `spread` 扩展后的半尺寸与圆角半径。
///
/// 原始半径先钳制到原始短边一半，再随 `spread` 同步增减并钳制到扩展后
/// 短边一半。扩展后任一维不大于 0（或输入非有限）时返回 `None`，调用方应
/// 按可视面积为 0 处理。与 GLSL/HLSL 阴影分支的几何计算保持一致。
#[inline]
pub(crate) fn outer_shadow_geometry(
    half: (f32, f32),
    radius: f32,
    spread: f32,
) -> Option<((f32, f32), f32)> {
    if !half.0.is_finite()
        || !half.1.is_finite()
        || half.0 <= 0.0
        || half.1 <= 0.0
        || !radius.is_finite()
        || !spread.is_finite()
    {
        return None;
    }
    let expanded = (half.0 + spread, half.1 + spread);
    if !expanded.0.is_finite() || !expanded.1.is_finite() || expanded.0 <= 0.0 || expanded.1 <= 0.0
    {
        return None;
    }
    let base_radius = radius.clamp(0.0, half.0.min(half.1));
    let expanded_radius = (base_radius + spread).clamp(0.0, expanded.0.min(expanded.1));
    Some((expanded, expanded_radius))
}

/// 计算内阴影投射孔洞在 `spread` 调整后的半尺寸与圆角半径。
///
/// 正 `spread` 缩小未阴影孔洞，负值扩大；原始半径随 `spread` 反向变化后再
/// 钳制。孔洞任一维不大于 0 时返回 `None`，表示孔洞为空、原形状内部全部
/// 处于投影中（falloff = 1），而不是“不绘制阴影”。与 GLSL/HLSL 一致。
#[inline]
pub(crate) fn inner_shadow_geometry(
    half: (f32, f32),
    radius: f32,
    spread: f32,
) -> Option<((f32, f32), f32)> {
    if !half.0.is_finite()
        || !half.1.is_finite()
        || half.0 <= 0.0
        || half.1 <= 0.0
        || !radius.is_finite()
        || !spread.is_finite()
    {
        return None;
    }
    let inset = (half.0 - spread, half.1 - spread);
    if !inset.0.is_finite() || !inset.1.is_finite() || inset.0 <= 0.0 || inset.1 <= 0.0 {
        return None;
    }
    let base_radius = radius.clamp(0.0, half.0.min(half.1));
    let inset_radius = (base_radius - spread).clamp(0.0, inset.0.min(inset.1));
    Some((inset, inset_radius))
}

/// 外阴影覆盖率：`fill_coverage(d, shadow_softness(blur))`。
///
/// `d` 是平移后圆角矩形形状的有向距离（内部为负、外部为正）。形状边界处
/// 覆盖率为 `0.5`，向外 `blur` 像素降到 `0`，向内 `blur` 像素升到 `1`。
#[inline]
pub(crate) fn shadow_coverage(d: f32, blur: f32) -> f32 {
    fill_coverage(d, shadow_softness(blur))
}

/// 内阴影覆盖率。
///
/// `inside_d` 是**原始**圆角矩形形状的有向距离（内部为负），用于把内阴影
/// 裁剪在形状内部并保留 1px 抗锯边；`shifted_d` 是同一形状按 `offset` 平移
/// 后的有向距离。令 `softness = max(2 * blur, 1)`，则
/// `coverage = clamp(0.5 - inside_d, 0, 1) * clamp(0.5 + shifted_d / softness, 0, 1)`。
/// 第一项在原形状边界处为 `0.5`、向内 0.5px 起为 `1`；第二项在平移形状边界
/// 处为 `0.5`，向其内部 `blur` 像素线性降到 `0`，向外 `blur` 像素升到 `1`。
/// `blur == 0` 仍保留 1px 抗锯过渡；未平移且未模糊时除抗锯边外没有内阴影面积。
#[inline]
pub(crate) fn inner_shadow_coverage(inside_d: f32, shifted_d: f32, blur: f32) -> f32 {
    let inside = fill_coverage(inside_d, 1.0);
    let falloff = (0.5 + shifted_d / shadow_softness(blur)).clamp(0.0, 1.0);
    inside * falloff
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF: (f32, f32) = (50.0, 25.0);
    const R: f32 = 8.0;

    #[test]
    fn center_is_inside() {
        let d = rounded_rect_distance((0.0, 0.0), HALF, R);
        assert!(d < 0.0, "中心必须在内部，d={d}");
    }

    #[test]
    fn far_corner_is_outside() {
        // 右上方，远离圆角
        let d = rounded_rect_distance((HALF.0 + 10.0, HALF.1 + 10.0), HALF, R);
        assert!(d > 0.0, "角外必须在外部，d={d}");
    }

    #[test]
    fn straight_edge_is_near_zero() {
        // 上边中点（不涉及圆角）
        let d = rounded_rect_distance((0.0, -HALF.1), HALF, R);
        assert!(d.abs() < 0.01, "直边上 d 应 ≈ 0，实测 {d}");
    }

    #[test]
    fn corner_arc_point_is_near_zero() {
        // 右上方圆心位置：(half.0 - r, -(half.1 - r))，再沿 45° 外推 r
        let (cx, cy) = (HALF.0 - R, -(HALF.1 - R));
        let k = R / std::f32::consts::SQRT_2;
        let d = rounded_rect_distance((cx + k, cy - k), HALF, R);
        assert!(d.abs() < 0.05, "圆弧上 d 应 ≈ 0，实测 {d}");
    }

    #[test]
    fn stroke_coverage_hits_half_at_the_band_edge() {
        // 环的边缘是 |d| = w/2；w=2 时 d=1.0 → cov = 0.5
        let cov = stroke_coverage(1.0, 2.0, 1.0);
        assert!(
            (cov - 0.5).abs() < 1e-6,
            "|d|=w/2 时 cov 应为 0.5，实测 {cov}"
        );
    }

    #[test]
    fn stroke_coverage_is_opaque_at_the_band_center() {
        // d = 0 是线宽的中心线 → 完全不透明
        let cov = stroke_coverage(0.0, 2.0, 1.0);
        assert!((cov - 1.0).abs() < 1e-6, "线中心 cov 应为 1，实测 {cov}");
    }

    #[test]
    fn stroke_coverage_is_full_inside_band() {
        // width=2 → 环半宽 1；d=0.5 在环内 → cov = 1
        let cov = stroke_coverage(0.5, 2.0, 1.0);
        assert!(
            (cov - 1.0).abs() < 1e-6,
            "d=0.5,width=2 时 cov 应为 1，实测 {cov}"
        );
    }

    #[test]
    fn stroke_coverage_is_zero_outside_band() {
        // d=1.5 > width/2 + 0.5 → cov = 0
        let cov = stroke_coverage(1.5, 2.0, 1.0);
        assert_eq!(cov, 0.0, "d=1.5,width=2 时应完全在环外");
    }

    #[test]
    fn fill_coverage_matches_shader_branch() {
        assert!((fill_coverage(0.0, 1.0) - 0.5).abs() < 1e-6);
        assert_eq!(fill_coverage(0.6, 1.0), 0.0);
        assert_eq!(fill_coverage(-0.6, 1.0), 1.0);
    }

    #[test]
    fn shadow_coverage_is_a_linear_outward_decay() {
        // blur=8 → 总带宽 16：边界 0.5，向外 4px 为 0.25，向外 8px 为 0；
        // 向内 8px 为 1。
        assert!((shadow_coverage(0.0, 8.0) - 0.5).abs() < 1e-6);
        assert!((shadow_coverage(4.0, 8.0) - 0.25).abs() < 1e-6);
        assert_eq!(shadow_coverage(8.0, 8.0), 0.0);
        assert!((shadow_coverage(-4.0, 8.0) - 0.75).abs() < 1e-6);
        assert_eq!(shadow_coverage(-8.0, 8.0), 1.0);
    }

    #[test]
    fn zero_blur_shadow_keeps_the_one_pixel_antialias_band() {
        assert_eq!(shadow_softness(0.0), 1.0);
        assert!((shadow_coverage(0.0, 0.0) - 0.5).abs() < 1e-6);
        assert_eq!(shadow_coverage(0.5, 0.0), 0.0);
        assert_eq!(shadow_coverage(-0.5, 0.0), 1.0);
        assert_eq!(shadow_softness(-3.0), 1.0);
    }

    #[test]
    fn outer_shadow_geometry_applies_and_clamps_spread() {
        assert_eq!(outer_shadow_geometry(HALF, R, 0.0), Some((HALF, R)));
        assert_eq!(
            outer_shadow_geometry(HALF, R, 4.0),
            Some(((54.0, 29.0), 12.0))
        );
        // 原始半径先钳制到短边一半 25，spread=10 后半径再钳制到扩展短边 35。
        assert_eq!(
            outer_shadow_geometry(HALF, 100.0, 10.0),
            Some(((60.0, 35.0), 35.0))
        );
        // 负 spread 收缩形状；半径最终不为负。
        assert_eq!(
            outer_shadow_geometry(HALF, 2.0, -10.0),
            Some(((40.0, 15.0), 0.0))
        );
        assert_eq!(outer_shadow_geometry(HALF, R, -25.0), None);
        assert_eq!(outer_shadow_geometry(HALF, R, f32::NAN), None);
    }

    #[test]
    fn inner_shadow_geometry_shrinks_or_grows_the_hole() {
        assert_eq!(inner_shadow_geometry(HALF, R, 0.0), Some((HALF, R)));
        assert_eq!(
            inner_shadow_geometry(HALF, R, 4.0),
            Some(((46.0, 21.0), 4.0))
        );
        // 负 spread 扩大孔洞，圆角同步扩大并钳制到新短边一半。
        assert_eq!(
            inner_shadow_geometry(HALF, 8.0, -30.0),
            Some(((80.0, 55.0), 38.0))
        );
        // 孔洞收空是合法状态：调用方应把 falloff 视为 1，而非不绘制。
        assert_eq!(inner_shadow_geometry(HALF, R, 25.0), None);
        assert_eq!(inner_shadow_geometry(HALF, R, f32::INFINITY), None);
    }

    #[test]
    fn inner_shadow_coverage_clips_to_shape_and_decays_inward() {
        // 8px blur → 总带宽 16：原形状外为 0；平移边界处为 0.5，向平移形状
        // 内部 8px 降到 0，向外 8px 升到 1。
        assert_eq!(inner_shadow_coverage(0.5, 0.0, 8.0), 0.0);
        assert!((inner_shadow_coverage(-0.5, 0.0, 8.0) - 0.5).abs() < 1e-6);
        assert!((inner_shadow_coverage(-0.5, -4.0, 8.0) - 0.25).abs() < 1e-6);
        assert_eq!(inner_shadow_coverage(-0.5, -8.0, 8.0), 0.0);
        assert_eq!(inner_shadow_coverage(-0.5, 8.0, 8.0), 1.0);
        assert!(
            (inner_shadow_coverage(-0.5, -0.5, 8.0) - (0.5 - 0.5 / 16.0)).abs() < 1e-6,
            "未平移时边界内侧半像素应按 1px 抗锯带衰减"
        );
    }

    #[test]
    fn zero_blur_inner_shadow_keeps_the_one_pixel_antialias_band() {
        // 未平移：1px 抗锯带在边界处半覆盖，向内 0.5px 即归零。
        assert_eq!(inner_shadow_coverage(-0.5, -0.5, 0.0), 0.0);
        assert!((inner_shadow_coverage(-0.25, -0.25, 0.0) - 0.75 * 0.25).abs() < 1e-6);
        assert_eq!(inner_shadow_coverage(0.5, -0.5, 0.0), 0.0);
        // 平移后：平移形状边界外立即达到全覆盖，边界处仍有 1px 过渡。
        assert!((inner_shadow_coverage(-0.5, 0.0, 0.0) - 0.5).abs() < 1e-6);
        assert_eq!(inner_shadow_coverage(-0.5, 0.5, 0.0), 1.0);
        assert_eq!(inner_shadow_coverage(-0.5, 1.0, 0.0), 1.0);
    }
}
