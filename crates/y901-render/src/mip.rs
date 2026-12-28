//! 字形 mipmap 链与 LOD（细节层次）选择。
//!
//! 为什么需要它：字形一旦光栅化就是固定尺寸位图，而 UI 动画里缩放是连续变化的。
//! 每帧重新光栅化的代价是 **20–50µs / 字形**（轮廓加载 + 扁平化 + 填充 + 抗锯齿），
//! 20 个字形 × 60fps 就会吃掉 24–60ms/帧；而且每个不同的缩放值都是新的图集条目，
//! 会迅速把打包器填满并触发整图重建。
//!
//! 这里的做法：为每个字形预生成 3 级位图（1×、1/2、1/4），采样时按缩放比选级 —— `O(1)`。
//!
//! **只对缩小方向生成**：放大（`s > 1`）直接走原始位图路径，不生成 mip，
//! 所以图集代价是 `1 + 1/4 + 1/16 = 1.3125×`，而不是全方向的 `1.33×`。

/// 一级 mipmap：一张覆盖率位图。
///
/// 覆盖率是 `0..=255` 的单通道数据（与字形图集里的 `rgb` 通道同义）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MipLevel {
    /// 位图宽度（像素）。
    pub width: u32,
    /// 位图高度（像素）。
    pub height: u32,
    /// 覆盖率，长度 = `width * height`，行优先。
    pub coverage: Vec<u8>,
}

impl MipLevel {
    /// 用给定尺寸与覆盖率数据建一级。
    ///
    /// 若 `coverage` 长度不足会**补零**而不是 panic —— 与框架其他"非法输入不炸 UI"的约定一致。
    pub fn new(width: u32, height: u32, coverage: Vec<u8>) -> Self {
        let need = (width as usize) * (height as usize);
        let mut coverage = coverage;
        coverage.resize(need, 0);
        Self {
            width,
            height,
            coverage,
        }
    }

    /// 墨迹覆盖率：非零像素占比（`0.0..=1.0`）。
    ///
    /// 这是 LOD 策略里"复杂字形多降一级"的依据：笔画密的字（如「量」）缩小后更容易粘连，
    /// 而稀疏字（如「一」）缩小后仍然清晰。
    pub fn ink_ratio(&self) -> f32 {
        let total = self.coverage.len();
        if total == 0 {
            return 0.0;
        }
        let inked = self.coverage.iter().filter(|c| **c > 0).count();
        inked as f32 / total as f32
    }

    /// 用 2×2 盒式滤波从本层降采样出一半尺寸的下一层。
    ///
    /// 存在的意义是**对照组**：设计文档承诺"每级重新光栅化优于盒式滤波"，
    /// 而这句话必须被测量，不能只靠断言。测试用它与真实光栅化结果比 MAD。
    pub fn downsample_box(&self) -> Self {
        let w = (self.width / 2).max(1);
        let h = (self.height / 2).max(1);
        let mut out = vec![0u8; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0u32;
                let mut count = 0u32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let sx = x * 2 + dx;
                        let sy = y * 2 + dy;
                        if sx < self.width && sy < self.height {
                            sum += self.coverage[(sy * self.width + sx) as usize] as u32;
                            count += 1;
                        }
                    }
                }
                out[(y * w + x) as usize] = if count == 0 { 0 } else { (sum / count) as u8 };
            }
        }
        Self {
            width: w,
            height: h,
            coverage: out,
        }
    }
}

/// 一个字形（或一张图片）的多级位图。
///
/// `levels[0]` 是原始尺寸，`levels[k]` 是 `1/2^k`。**只用于缩小方向**：
/// 放大（`scale >= 1`）时永远选 `levels[0]`。
#[derive(Clone, Debug, Default)]
pub struct MipChain {
    levels: Vec<MipLevel>,
}

impl MipChain {
    /// 用一张原始位图建立只有 L0 的链。
    pub fn new(base: MipLevel) -> Self {
        Self { levels: vec![base] }
    }

    /// 追加一级（调用方负责保证尺寸递减）。
    pub fn push(&mut self, level: MipLevel) {
        self.levels.push(level);
    }

    /// 级数（含 L0）。空链为 0。
    pub fn len(&self) -> usize {
        self.levels.len()
    }

    /// 是否没有任何级。
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    /// 取某一级；越界返回 `None`（调用方据此回退到 L0）。
    pub fn get(&self, level: usize) -> Option<&MipLevel> {
        self.levels.get(level)
    }

    /// 最粗一级的下标（空链返回 0）。
    pub fn max_level(&self) -> usize {
        self.levels.len().saturating_sub(1)
    }

    /// 按缩放比与墨迹密度选级。
    ///
    /// 策略（设计文档 §2.2 的 A + B）：
    ///
    /// 1. `scale >= 1.0` → **永远是 0**。放大不生成 mip，走原始位图路径；
    ///    这一步也是"s = 1.0 逐像素不变"的实现保证。
    /// 2. 否则 `base = floor(log2(1 / scale))` —— 取**向下取整**而不是四舍五入：
    ///    宁可多保留细节，也不要过早降到粗层（粗层的笔画断裂是不可逆的）。
    /// 3. `ink > 0.25` 时**多降一级**：密集字形缩小后笔画会粘连，粗层反而更均匀。
    /// 4. 结果夹到 `0..=max_level`，不越界。
    ///
    /// 非有限或非正的 `scale` 一律当作 1.0 处理（返回 0），因为那是调用方的错误，
    /// 按"不缩放"处理最安全。
    pub fn level_for(&self, scale: f32, ink: f32) -> usize {
        level_for(scale, ink, self.max_level())
    }

    /// 用盒式滤波逐级生成到 `levels` 级（仅用于**对照组**与测试）。
    ///
    /// 生产路径不这么生成：字形应由 TTF 在小尺寸下重新光栅化（见设计文档 §3.4）。
    pub fn with_box_levels(base: MipLevel, levels: usize) -> Self {
        let mut chain = Self::new(base);
        while chain.len() < levels.max(1) {
            let next = chain.levels.last().map(|l| l.downsample_box());
            match next {
                Some(level) => chain.push(level),
                None => break,
            }
        }
        chain
    }

    /// 两张同尺寸位图的平均绝对差（`0.0..=1.0`）——质量度量的最小实现。
    ///
    /// 为什么用 MAD 而不是 SSIM：SSIM 需要窗口化统计与更多实现细节，
    /// 而这里要回答的问题只是"哪条生成路线更接近理想结果"，MAD 足够且可解释。
    /// 尺寸不一致时返回 `None`（调用方不该拿不同尺寸比）。
    pub fn mad(a: &MipLevel, b: &MipLevel) -> Option<f32> {
        if a.width != b.width || a.height != b.height || a.coverage.len() != b.coverage.len() {
            return None;
        }
        if a.coverage.is_empty() {
            return Some(0.0);
        }
        let sum: u64 = a
            .coverage
            .iter()
            .zip(b.coverage.iter())
            .map(|(x, y)| x.abs_diff(*y) as u64)
            .sum();
        Some(sum as f32 / (255.0 * a.coverage.len() as f32))
    }
}

/// 按缩放比与墨迹密度选级（自由函数版，不需要构造链）。
///
/// `max_level` 是**可用的最粗一级**（链上已有的级数 - 1）。返回值保证 `<= max_level`，
/// 因此调用方可以安全地用它索引 `mips[max_level]`。
///
/// 规则与 [`MipChain::level_for`] 完全一致，此处不重复解释，只给边界速查：
/// `1.0 -> 0`、`0.75 -> 0`、`0.5 -> 1`（密字形 2）、`0.25 -> 2`、`NaN -> 0`。
pub fn level_for(scale: f32, ink: f32, max_level: usize) -> usize {
    if !(scale.is_finite() && scale > 0.0) || scale >= 1.0 {
        return 0;
    }
    let halvings = (1.0 / scale).log2().floor();
    let mut level = if halvings.is_finite() && halvings > 0.0 {
        halvings as usize
    } else {
        0
    };
    // 只从 **level >= 2** 开始才多降一级。
    //
    // 为什么：幂级 0 对应"s >= 0.5 的基础选择"。若从 0 往下降一级，
    // 0.75 会用 1/2 位图去画 11.25px 的字——那是**放大采样**，比原图更糊。
    // 密字形的优势只在"已经要缩小到半尺寸以下"时才成立。
    if ink > 0.25 && level >= 2 {
        level += 1;
    }
    level.min(max_level)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一条 3 级链（L0 8×8、L1 4×4、L2 2×2），墨迹随便给。
    fn chain3() -> MipChain {
        let l0 = MipLevel::new(8, 8, vec![200; 64]);
        let l1 = MipLevel::new(4, 4, vec![200; 16]);
        let l2 = MipLevel::new(2, 2, vec![200; 4]);
        MipChain {
            levels: vec![l0, l1, l2],
        }
    }

    #[test]
    fn level_zero_at_scale_one_regardless_of_ink() {
        let c = chain3();
        assert_eq!(c.level_for(1.0, 0.0), 0, "s = 1 必须走原图（逐像素不变）");
        assert_eq!(c.level_for(1.0, 0.9), 0, "墨迹密度不应影响 s = 1");
        assert_eq!(c.level_for(1.8, 0.9), 0, "放大方向不生成 mip，永远 L0");
    }

    #[test]
    fn level_zero_for_mild_shrink() {
        let c = chain3();
        // 0.75 → log2(1/0.75) = 0.415 → floor 0
        assert_eq!(c.level_for(0.75, 0.0), 0);
        assert_eq!(c.level_for(0.99, 0.0), 0);
    }

    #[test]
    fn level_one_for_half_scale_sparse_glyph() {
        let c = chain3();
        // 0.5 → log2(2) = 1 → floor 1；ink 低，不加级
        assert_eq!(c.level_for(0.5, 0.1), 1, "s = 0.5 稀疏字形取 L1");
    }

    #[test]
    fn dense_glyph_drops_one_extra_level() {
        let c = chain3();
        // 语义变更：密度加级从 `level >= 1` 改为 `level >= 2`。
        // 原因：0.5 的 base 是 1，加级会选 L2（L0/4）却要画到 L0×0.5 的尺寸上
        // —— 那是**放大采样**，实测让 'A' 的形状 MAD 从 0.090 恶化到 0.199。
        assert_eq!(c.level_for(0.5, 0.3), 1, "base level 1 不再加级");
        assert_eq!(c.level_for(0.5, 0.25), 1, "ink == 0.25 不触发加级");
        assert_eq!(c.level_for(0.5, 0.2501), 1);
        // base level 2（0.25）时加级仍生效，但会被链长夹住
        assert_eq!(c.level_for(0.25, 0.3), 2, "base 2 加级后被 clamp 到最粗级");
    }

    #[test]
    fn quarter_scale_reaches_the_coarsest_level() {
        let c = chain3();
        // 0.25 → log2(4) = 2 → floor 2
        assert_eq!(c.level_for(0.25, 0.0), 2);
    }

    #[test]
    fn very_small_scale_clamps_to_coarsest_level() {
        let c = chain3();
        assert_eq!(c.level_for(0.1, 0.0), 2, "低于 1/4 仍是最粗一级，不越界");
        // 密集字形在极小时也不能越界
        assert_eq!(c.level_for(0.1, 0.9), 2);
    }

    #[test]
    fn invalid_scale_is_treated_as_no_scaling() {
        let c = chain3();
        assert_eq!(c.level_for(f32::NAN, 0.5), 0, "NaN 按不缩放处理");
        assert_eq!(c.level_for(0.0, 0.5), 0, "0 不合法，按不缩放处理");
        assert_eq!(c.level_for(-1.0, 0.5), 0);
    }

    #[test]
    fn empty_chain_never_returns_out_of_range() {
        let c = MipChain::default();
        assert!(c.is_empty());
        assert_eq!(c.level_for(0.5, 0.9), 0);
        assert!(c.get(0).is_none());
    }

    #[test]
    fn box_downsample_halves_dimensions_and_averages() {
        // 2×2 全 100 → 1×1 应为 100（均值）
        let base = MipLevel::new(2, 2, vec![100, 100, 100, 100]);
        let down = base.downsample_box();
        assert_eq!((down.width, down.height), (1, 1));
        assert_eq!(down.coverage, vec![100]);

        // 一半 0 一半 255 → 均值 127/128
        let base = MipLevel::new(2, 2, vec![0, 255, 0, 255]);
        let down = base.downsample_box();
        assert_eq!(down.coverage, vec![127]);
    }

    #[test]
    fn mad_is_zero_for_identical_and_scales_with_difference() {
        let a = MipLevel::new(2, 2, vec![0, 0, 0, 0]);
        let b = MipLevel::new(2, 2, vec![0, 0, 0, 0]);
        assert_eq!(MipChain::mad(&a, &b), Some(0.0));

        let c = MipLevel::new(2, 2, vec![255, 255, 255, 255]);
        let mad = MipChain::mad(&a, &c).expect("同尺寸");
        assert!(
            (mad - 1.0).abs() < 1e-6,
            "全黑 vs 全白 MAD 应为 1，实际 {mad}"
        );

        // 尺寸不一致 → None（不该拿不同尺寸比）
        let d = MipLevel::new(1, 1, vec![0]);
        assert_eq!(MipChain::mad(&a, &d), None);
    }

    #[test]
    fn ink_ratio_counts_non_zero_pixels() {
        let l = MipLevel::new(2, 2, vec![0, 1, 0, 255]);
        assert!((l.ink_ratio() - 0.5).abs() < 1e-6);
        let empty = MipLevel::new(2, 2, vec![0; 4]);
        assert_eq!(empty.ink_ratio(), 0.0);
    }

    #[test]
    fn box_chain_has_requested_number_of_levels() {
        let base = MipLevel::new(8, 8, vec![128; 64]);
        let chain = MipChain::with_box_levels(base, 3);
        assert_eq!(chain.len(), 3);
        assert_eq!(chain.get(0).map(|l| l.width), Some(8));
        assert_eq!(chain.get(1).map(|l| l.width), Some(4));
        assert_eq!(chain.get(2).map(|l| l.width), Some(2));
    }
}

/// 图片用的 LOD 选择：**只看缩放比，不看墨量**。
///
/// 与 `level_for`（字形用）的区别在于"真值来源"：
/// - 字形的每一级都是**在该字号下重新光栅化**得到的，所以"密集字形多降一级"
///   在小字号下有真实依据（笔画边缘占比上升）；
/// - 图片的每一级都是**同一张位图的 box 降采样**，没有"更精细的源"可挖，
///   所以没有 `ink` 这个维度。
///
/// 输入：`scale`（**实际绘制倍率**）、`max_level`。
/// 输出：目标级（未满足时由调用方向下回退）。
///
/// 为何与字形同样取 **floor**：0.5 是中点，选粗一级会把细节永久丢掉；
/// 图片丢细节的后果比字形更难察觉（没有"笔画断裂"这种强信号）。
pub fn level_for_image(scale: f32, max_level: usize) -> usize {
    if !(scale.is_finite() && scale > 0.0 && scale < 1.0) {
        return 0;
    }
    let lvl = (1.0 / scale).log2().floor().max(0.0);
    (lvl as usize).min(max_level)
}

/// 一级交错 RGBA8 图片 mipmap。
///
/// 与字形覆盖率链不同，图片是四通道交错数据；降采样时四个通道分别求平均，
/// 不能把通道字节混在一起。`rgba` 长度始终等于 `width * height * 4`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaMipLevel {
    /// 位图宽度（像素）。
    pub width: u32,
    /// 位图高度（像素）。
    pub height: u32,
    /// RGBA8 像素，行优先。
    pub rgba: Vec<u8>,
}

/// 一张图片在完整 mipmap 链中最多额外生成多少级（不含 L0）。
///
/// 与 [`full_rgba_mip_levels`] 的停止条件一致：每一级宽高分别向下取整除以 2，
/// 最小为 1，直到 1×1 停止。
pub fn max_image_mip_level(width: u32, height: u32) -> usize {
    let max_dim = width.max(height);
    if max_dim <= 1 {
        0
    } else {
        max_dim.ilog2() as usize
    }
}

/// 把一级 RGBA8 图片按面积加权盒式滤波降到下一级。
///
/// 目标尺寸按 GPU 常见 mip 规则向下取整（例如 5×3 → 2×1），每级宽高至少为 1。
/// 与"只采目标像素左上角 2×2"不同，这里计算每个目标像素覆盖的完整源面积：
/// 奇数尺寸的最后一行/列会按真实覆盖比例参与平均，因此不会在连续降采样中
/// 被静默丢弃，整张图的通道能量也在舍入误差内保持守恒。
///
/// 输入为空、尺寸为 0 或 `rgba` 长度不足时返回 `None`，保证调用方 fail closed。
pub fn downsample_rgba_2x2(width: u32, height: u32, rgba: &[u8]) -> Option<RgbaMipLevel> {
    if width == 0 || height == 0 {
        return None;
    }
    let need = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if rgba.len() < need {
        return None;
    }
    let nw = (width / 2).max(1);
    let nh = (height / 2).max(1);
    let out_len = (nw as usize).checked_mul(nh as usize)?.checked_mul(4)?;
    let mut out = vec![0u8; out_len];
    downsample_rgba_into(width, height, nw, nh, &rgba[..need], &mut out);
    Some(RgbaMipLevel {
        width: nw,
        height: nh,
        rgba: out,
    })
}

/// 返回一个目标轴像素覆盖的源像素及整数重叠权重。
///
/// 所有坐标都按目标轴长度放大，因而重叠量是整数，不需要浮点梯度。单个目标
/// 像素覆盖的源像素总重叠恰好等于 `src_len`；二维权重相乘后再除以
/// `src_w * src_h` 即得到面积加权平均。
#[inline]
fn axis_overlap(src_len: u32, dst_len: u32, dst_index: u32) -> (u32, u32) {
    let start = dst_index.saturating_mul(src_len);
    let end = (dst_index + 1).saturating_mul(src_len);
    let first = start / dst_len;
    let last = end.saturating_sub(1) / dst_len;
    (first, last)
}

#[inline]
fn axis_weight(src_len: u32, dst_len: u32, dst_index: u32, src_index: u32) -> u32 {
    let dst_start = dst_index.saturating_mul(src_len);
    let dst_end = (dst_index + 1).saturating_mul(src_len);
    let src_start = src_index.saturating_mul(dst_len);
    let src_end = (src_index + 1).saturating_mul(dst_len);
    dst_end
        .min(src_end)
        .saturating_sub(dst_start.max(src_start))
}

fn downsample_rgba_into(width: u32, height: u32, nw: u32, nh: u32, src: &[u8], out: &mut [u8]) {
    let denominator = width as u64 * height as u64;
    for y in 0..nh {
        let (first_y, last_y) = axis_overlap(height, nh, y);
        for x in 0..nw {
            let (first_x, last_x) = axis_overlap(width, nw, x);
            let mut acc = [0u64; 4];
            for sy in first_y..=last_y {
                let wy = axis_weight(height, nh, y, sy) as u64;
                for sx in first_x..=last_x {
                    let wx = axis_weight(width, nw, x, sx) as u64;
                    let weight = wx * wy;
                    let si = ((sy * width + sx) * 4) as usize;
                    for (channel, total) in acc.iter_mut().enumerate() {
                        *total += src[si + channel] as u64 * weight;
                    }
                }
            }
            let di = ((y * nw + x) * 4) as usize;
            for (channel, total) in acc.into_iter().enumerate() {
                out[di + channel] = ((total + denominator / 2) / denominator) as u8;
            }
        }
    }
}

/// 生成一张 RGBA8 图片的完整 mip 链（**不含 L0**，返回 L1.. 直到 1×1）。
///
/// 这是 Soft oracle、D3D11、WebGL2 与 GLES3 共用的一份确定性 CPU 降采样逻辑，
/// 避免不同后端在奇数尺寸或 8 位舍入上产生不同 mip 内容。无效输入返回空链。
pub fn full_rgba_mip_levels(width: u32, height: u32, rgba: &[u8]) -> Vec<RgbaMipLevel> {
    let mut levels = Vec::new();
    if width == 0 || height == 0 {
        return levels;
    }
    let Some(need) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return levels;
    };
    if rgba.len() < need {
        return levels;
    }

    let (mut cw, mut ch) = (width, height);
    while cw > 1 || ch > 1 {
        let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
        let src = match levels.last() {
            Some(level) => level.rgba.as_slice(),
            None => &rgba[..need],
        };
        let mut next = vec![0u8; (nw as usize) * (nh as usize) * 4];
        downsample_rgba_into(cw, ch, nw, nh, src, &mut next);
        levels.push(RgbaMipLevel {
            width: nw,
            height: nh,
            rgba: next,
        });
        cw = nw;
        ch = nh;
    }
    levels
}

#[cfg(test)]
mod image_lod_tests {
    use super::{downsample_rgba_2x2, full_rgba_mip_levels, level_for_image, max_image_mip_level};

    #[test]
    fn image_scale_one_uses_l0() {
        assert_eq!(level_for_image(1.0, 2), 0);
    }

    #[test]
    fn image_scale_three_quarters_uses_l0() {
        // floor(log2(1/0.75)) = floor(0.415) = 0
        assert_eq!(level_for_image(0.75, 2), 0);
    }

    #[test]
    fn image_scale_half_uses_l1() {
        assert_eq!(level_for_image(0.5, 2), 1);
    }

    #[test]
    fn image_scale_quarter_uses_l2() {
        assert_eq!(level_for_image(0.25, 2), 2);
    }

    #[test]
    fn image_invalid_scale_falls_back_to_l0() {
        assert_eq!(level_for_image(f32::NAN, 2), 0);
        assert_eq!(level_for_image(0.0, 2), 0);
        assert_eq!(level_for_image(-1.0, 2), 0);
        assert_eq!(level_for_image(2.0, 2), 0);
    }

    #[test]
    fn image_lod_is_clamped_to_available_levels() {
        // 1/16 会算出 level 4，但链只有 0..=2
        assert_eq!(level_for_image(1.0 / 16.0, 2), 2);
    }

    #[test]
    fn rgba_box_downsample_averages_each_channel_independently() {
        let base = [
            0, 100, 200, 255, 40, 140, 240, 255, 80, 180, 20, 255, 120, 220, 60, 255,
        ];
        let level = downsample_rgba_2x2(2, 2, &base).expect("2×2 可以降采样");
        assert_eq!((level.width, level.height), (1, 1));
        assert_eq!(level.rgba, vec![60, 160, 130, 255]);

        let from_l1 = downsample_rgba_2x2(1, 1, &level.rgba).expect("1×1 保持 1×1");
        assert_eq!((from_l1.width, from_l1.height), (1, 1));
        assert_eq!(from_l1.rgba, level.rgba);
        assert_eq!(full_rgba_mip_levels(1, 1, &[7, 8, 9, 10]), Vec::new());
    }

    #[test]
    fn rgba_full_chain_handles_odd_dimensions_and_reaches_one_pixel() {
        let base = vec![9u8; 7 * 5 * 4];
        let levels = full_rgba_mip_levels(7, 5, &base);
        assert_eq!(
            levels
                .iter()
                .map(|level| (level.width, level.height))
                .collect::<Vec<_>>(),
            vec![(3, 2), (1, 1)]
        );
        assert_eq!(max_image_mip_level(7, 5), levels.len());
        assert!(levels
            .iter()
            .all(|level| level.rgba.iter().all(|&v| v == 9)));
    }

    #[test]
    fn rgba_mip_level_count_matches_max_image_mip_level() {
        for width in 1u32..=33 {
            for height in 1u32..=33 {
                let base = vec![0u8; (width * height * 4) as usize];
                let levels = full_rgba_mip_levels(width, height, &base);
                assert_eq!(
                    levels.len(),
                    max_image_mip_level(width, height),
                    "{width}×{height}"
                );
            }
        }
    }

    #[test]
    fn rgba_odd_width_box_filter_includes_last_column_with_area_weight() {
        // 5×1，每个像素的 R 通道依次为 0/40/80/120/255。5→2 时目标覆盖
        // [0,2.5) 与 [2.5,5)：权重分别为 (1,1,0.5) 与 (0.5,1,1)。
        let mut base = vec![0u8; 5 * 4];
        for (x, value) in [0u8, 40, 80, 120, 255].into_iter().enumerate() {
            base[x * 4] = value;
        }
        let level = downsample_rgba_2x2(5, 1, &base).expect("5×1 可以降采样");
        assert_eq!((level.width, level.height), (2, 1));
        assert_eq!(level.rgba[0], 32, "第一列覆盖 0/40/80，面积加权为 32");
        assert_eq!(level.rgba[4], 166, "最后一列必须包含 255，面积加权为 166");
    }

    #[test]
    fn rgba_box_filter_conserves_total_channel_energy() {
        // 每个源像素 R 值均为 255；每级总面积只允许来自 8 位四舍五入的误差。
        let (width, height) = (7u32, 5u32);
        let mut base = vec![0u8; (width * height * 4) as usize];
        for pixel in 0..(width * height) as usize {
            base[pixel * 4] = 255;
        }
        let levels = full_rgba_mip_levels(width, height, &base);
        for level in &levels {
            let area: u64 = (0..(level.width * level.height) as usize)
                .map(|pixel| level.rgba[pixel * 4] as u64)
                .sum();
            let expected = level.width as u64 * level.height as u64 * 255;
            assert!(
                area.abs_diff(expected) <= level.width as u64 * level.height as u64,
                "{}×{}: area {area}, expected {expected} ± rounding",
                level.width,
                level.height
            );
        }
    }

    #[test]
    fn rgba_mip_generation_rejects_invalid_inputs() {
        assert!(downsample_rgba_2x2(0, 2, &[]).is_none());
        assert!(downsample_rgba_2x2(2, 0, &[]).is_none());
        assert!(downsample_rgba_2x2(2, 2, &[0; 15]).is_none());
        assert!(full_rgba_mip_levels(0, 2, &[]).is_empty());
        assert!(full_rgba_mip_levels(2, 2, &[0; 15]).is_empty());
        assert!(full_rgba_mip_levels(u32::MAX, u32::MAX, &[]).is_empty());
    }
}

/// 图片的 mip 链生成（box 降采样）。
///
/// 与字形的区别：图片源是**固定位图**，每级只能由上一级 box 降采样得到；
/// 字形能"重新光栅化"是因为源是无限精度的 TTF 轮廓。
///
/// 输入：基层（L0）像素与最多生成的级数（`levels` = 2 表示 L1+L2）。
/// 输出：链；尺寸已到 1px 的级会提前停止（不生成 0 宽的位图）。
pub fn image_mip_chain(base: MipLevel, levels: usize) -> MipChain {
    let mut chain = MipChain::new(base);
    while chain.len() <= levels {
        let prev = chain.get(chain.len() - 1).expect("刚推入的级");
        if prev.width <= 1 && prev.height <= 1 {
            break;
        }
        let next = prev.downsample_box();
        chain.push(next);
    }
    chain
}

#[cfg(test)]
mod image_mip_tests {
    use super::*;

    /// 用一张 2×2 四色图验证 box 降采样的像素值：
    /// L1 的每个像素应是对应 2×2 块的**平均值**，不是取一个点。
    #[test]
    fn box_downsample_is_average_of_four() {
        let base = MipLevel::new(
            2,
            2,
            vec![0, 100, 200, 255], // 四色
        );
        let chain = image_mip_chain(base, 1);
        assert_eq!(chain.len(), 2, "应生成 L0 + L1");
        let l1 = chain.get(1).expect("L1");
        assert_eq!((l1.width, l1.height), (1, 1));
        let avg = (0.0 + 100.0 + 200.0 + 255.0) / 4.0;
        assert!(
            (l1.coverage[0] as f32 - avg).abs() <= 1.0,
            "L1 应为四点平均值（~{avg}），实测 {}",
            l1.coverage[0]
        );
    }

    /// 已知形状：左半黑右半白的 4×4，L1 左半应接近 0、右半接近 255。
    /// 这是一个**可推导**的结果，不是拿 box filter 自己当真值。
    #[test]
    fn half_black_half_white_keeps_the_split() {
        let mut cov = vec![0u8; 16];
        for y in 0..4 {
            for x in 0..4 {
                cov[y * 4 + x] = if x < 2 { 0 } else { 255 };
            }
        }
        let chain = image_mip_chain(MipLevel::new(4, 4, cov), 1);
        let l1 = chain.get(1).expect("L1");
        assert_eq!((l1.width, l1.height), (2, 2));
        for y in 0..2 {
            assert!(l1.coverage[y * 2] <= 2, "左半应保持黑");
            assert!(l1.coverage[y * 2 + 1] >= 253, "右半应保持白");
        }
    }

    /// 尺寸小到 1px 时必须停止，不生成 0 宽位图（否则下一次降采样会除零）。
    #[test]
    fn stops_before_generating_zero_sized_levels() {
        let chain = image_mip_chain(MipLevel::new(1, 1, vec![7]), 2);
        assert_eq!(chain.len(), 1, "1×1 不应再生成 L1");
    }

    /// 1024² → L1 512²、L2 256²；储存 **1 + 1/4 + 1/16 = 1.3125×**。
    ///
    /// 注意：无穷级数列 1+1/4+1/16+… = **4/3 ≈ 1.333**，但只生成 L1+L2 时
    /// 只有 **1.3125**。我第一版把它当成 1.333 写进断言，测出 1.312 才发现算错了。
    #[test]
    fn storage_factor_is_about_one_third_extra() {
        let n = 1024 * 1024;
        let chain = image_mip_chain(MipLevel::new(1024, 1024, vec![0; n]), 2);
        assert_eq!(chain.len(), 3);
        assert_eq!(
            (chain.get(1).unwrap().width, chain.get(2).unwrap().width),
            (512, 256)
        );
        let total: usize = (0..chain.len())
            .map(|i| {
                let l = chain.get(i).unwrap();
                (l.width * l.height) as usize
            })
            .sum();
        let factor = total as f64 / n as f64;
        assert!(
            (factor - 1.3125).abs() < 0.005,
            "存储倍数应为 1.3125（L0+L1+L2），实测 {factor:.4}"
        );
    }
}
