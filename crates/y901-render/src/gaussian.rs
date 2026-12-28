//! 可分离高斯模糊的跨后端采样契约。
//!
//! Soft CPU oracle 与 D3D11/WebGL2/GLES3 着色器共用同一参数化：把核截断到
//! `±3σ`，在区间内等距采样 `2 × 32 + 1 = 65` 个点，并对权重归一化。固定
//! 采样点数把任意 σ 的 GPU 循环上界固定下来，同时让大小 σ 的离散化规则不再
//! 因后端而异。

/// 高斯核单侧采样数；总采样点为 `2 * 32 + 1 = 65`。
pub const GAUSSIAN_SAMPLES_PER_SIDE: usize = 32;
/// 高斯核总采样点数。
pub const GAUSSIAN_TAP_COUNT: usize = GAUSSIAN_SAMPLES_PER_SIDE * 2 + 1;
/// 高斯核截断半径（单位：σ）。
pub const GAUSSIAN_TRUNCATION_SIGMAS: f32 = 3.0;

/// 给定标准差对应的实际截断半径（以图层局部设备像素计）。
///
/// 半径按 `ceil(3σ)` 计算且至少为 1；`sigma` 非有限、非正或半径溢出为
/// 无穷时返回 `None`，与 [`gaussian_kernel`] 共用同一 fail-closed 口径。
pub(crate) fn gaussian_truncation_radius(sigma: f32) -> Option<f32> {
    if !sigma.is_finite() || sigma <= 0.0 {
        return None;
    }
    let radius = (GAUSSIAN_TRUNCATION_SIGMAS * sigma).ceil().max(1.0);
    radius.is_finite().then_some(radius)
}

/// 归一化的一维高斯核。
#[derive(Clone, Debug, PartialEq)]
pub struct GaussianKernel {
    /// 相邻采样点之间的像素间距（以图层局部设备像素计）。
    pub step: f32,
    /// 65 个归一化权重，索引 0 对应 `-32 * step`，索引 32 对应 0。
    pub weights: [f32; GAUSSIAN_TAP_COUNT],
}

/// 为给定标准差 `sigma` 构建跨后端一致的截断高斯核。
///
/// `sigma` 非有限或 `<= 0` 时返回 `None`（无模糊）。有效输入先用
/// `radius = ceil(3σ)` 确定截断半径，再令 `step = radius / 32`，保证最外侧
/// 采样正好落在 ±3σ 附近；所有 `exp` 权重按总和归一化，避免亮度随 σ 漂移。
pub fn gaussian_kernel(sigma: f32) -> Option<GaussianKernel> {
    let radius = gaussian_truncation_radius(sigma)?;
    let step = radius / GAUSSIAN_SAMPLES_PER_SIDE as f32;
    let mut weights = [0.0f32; GAUSSIAN_TAP_COUNT];
    let mut sum = 0.0f32;
    for (index, weight) in weights.iter_mut().enumerate() {
        let offset = (index as f32 - GAUSSIAN_SAMPLES_PER_SIDE as f32) * step;
        let value = (-0.5 * (offset * offset) / (sigma * sigma)).exp();
        *weight = value;
        sum += value;
    }
    if !sum.is_finite() || sum <= 0.0 {
        return None;
    }
    for weight in &mut weights {
        *weight /= sum;
    }
    Some(GaussianKernel { step, weights })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_is_normalised_and_symmetric() {
        for sigma in [0.25f32, 1.0, 4.5, 32.0] {
            let kernel = gaussian_kernel(sigma).expect("有效 sigma");
            let sum: f32 = kernel.weights.iter().sum();
            assert!((sum - 1.0).abs() < 1e-5, "sigma={sigma}, sum={sum}");
            for index in 0..GAUSSIAN_TAP_COUNT {
                let mirrored = GAUSSIAN_TAP_COUNT - 1 - index;
                assert!(
                    (kernel.weights[index] - kernel.weights[mirrored]).abs() < 1e-7,
                    "sigma={sigma}, index={index}"
                );
            }
            assert!(kernel.weights[GAUSSIAN_SAMPLES_PER_SIDE] > kernel.weights[0]);
        }
    }

    #[test]
    fn kernel_radius_covers_three_sigma_and_rejects_invalid_inputs() {
        let kernel = gaussian_kernel(2.0).expect("sigma=2");
        let edge_offset = GAUSSIAN_SAMPLES_PER_SIDE as f32 * kernel.step;
        assert!(edge_offset >= 6.0);
        assert!(edge_offset < 6.0 + kernel.step + 1e-6);
        assert_eq!(gaussian_truncation_radius(0.1), Some(1.0));
        assert_eq!(gaussian_truncation_radius(1.0), Some(3.0));
        assert_eq!(gaussian_truncation_radius(2.0), Some(6.0));
        assert_eq!(gaussian_truncation_radius(2.1), Some(7.0));
        assert_eq!(gaussian_truncation_radius(0.0), None);
        assert_eq!(gaussian_truncation_radius(-1.0), None);
        assert_eq!(gaussian_truncation_radius(f32::NAN), None);
        assert_eq!(gaussian_truncation_radius(f32::INFINITY), None);
        assert_eq!(gaussian_truncation_radius(f32::MAX), None);
        assert!(gaussian_kernel(0.0).is_none());
        assert!(gaussian_kernel(-1.0).is_none());
        assert!(gaussian_kernel(f32::NAN).is_none());
        assert!(gaussian_kernel(f32::INFINITY).is_none());
    }
}
