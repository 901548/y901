//! 图集压力回归的共享阈值与 JSON 字段契约。
//!
//! 这些值是 **128×128 压力夹具**的回归门限，不是运行时自适应上限，也不承诺
//! 适用于所有字号/图集尺寸。之所以放在库里而不是测试文件里：
//!
//! - `ATLAS_PRESSURE_JSON.limits` 的字段名必须与被断言的实测字段一一对应；
//! - Web debug 与原生 `native_debug` 输出需要引用同一组参考阈值；
//! - 改阈值时必须同时经过库测试、压力回归和文档检查，不能在测试里静默漂移。
//!
//! 字段统一使用 snake_case，与 `RenderStats` 的 JSON 命名一致。

use y901_ui::Json;

/// `ATLAS_PRESSURE_JSON` 的 schema 版本。
///
/// v3 新增上传证据：`take_dirty()` 批次数、`AtlasUpdate`/脏矩形数量、
/// 脏像素与上传字节数，以及热集零上传和整图重建帧的确定性预算。
pub const ATLAS_PRESSURE_SCHEMA_VERSION: u16 = 3;

/// 图集压力回归的参考阈值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasPressureLimits {
    /// 热集阶段允许的重光栅化矩形数（0 = 热字形不得被重画）。
    pub max_hot_phase_rerasterization_rects: usize,
    /// 冷压力后热集恢复时，单帧允许的重光栅化矩形数。
    pub max_after_cold_hot_recovery_rects_per_frame: usize,
    /// 单帧允许的 LRU 驱逐数。
    pub max_evictions_per_frame: usize,
    /// 单帧允许的图集脏区数。
    pub max_dirty_rects_per_frame: usize,
    /// 单帧允许的非空上传批次数。
    ///
    /// 一次 `take_dirty()` 只要返回 `reset = true` 或至少一个非空
    /// `AtlasUpdate`，就记作一个上传批次；空队列不计入。
    pub max_upload_batches_per_frame: usize,
    /// 单帧允许的图集上传字节数（RGBA，`w * h * 4`）。
    ///
    /// `reset = true` 时按整张图集计；否则按所有 `AtlasUpdate` 的面积和计。
    pub max_upload_bytes_per_frame: u64,
    /// 整个压力阶段允许的 `reset = true` 批次数。
    ///
    /// 当前夹具的整图重建走压缩搬移，只产生一条覆盖整张图集的脏矩形，
    /// 不会把 `reset_pending` 置位；因此正常压力阶段应为 0。
    pub max_reset_batches: usize,
    /// 整图重打包帧数在 `frames / 2` 之外额外允许的余量。
    pub full_atlas_dirty_frame_margin: usize,
}

impl AtlasPressureLimits {
    /// 导出统一字段；`limits` 与被断言的实测字段同名。
    pub fn to_json(self) -> Json {
        Json::obj()
            .set(
                "max_hot_phase_rerasterization_rects",
                self.max_hot_phase_rerasterization_rects,
            )
            .set(
                "max_after_cold_hot_recovery_rects_per_frame",
                self.max_after_cold_hot_recovery_rects_per_frame,
            )
            .set("max_evictions_per_frame", self.max_evictions_per_frame)
            .set("max_dirty_rects_per_frame", self.max_dirty_rects_per_frame)
            .set(
                "max_upload_batches_per_frame",
                self.max_upload_batches_per_frame,
            )
            .set(
                "max_upload_bytes_per_frame",
                self.max_upload_bytes_per_frame,
            )
            .set("max_reset_batches", self.max_reset_batches)
            .set(
                "full_atlas_dirty_frame_margin",
                self.full_atlas_dirty_frame_margin,
            )
    }
}

/// 当前压力夹具使用的阈值。
///
/// 数值来自 2026-12-06 本机定向实测：热集阶段与冷压力后恢复均为 0 脏区，
/// 单帧驱逐峰值 16，单帧脏区峰值 5。这里留固定余量，仍能抓住旧实现
/// “单次插入盲驱 64 个字形 / 整套热集约 32 槽反复重灌”的回退。
pub const LIMITS: AtlasPressureLimits = AtlasPressureLimits {
    max_hot_phase_rerasterization_rects: 0,
    max_after_cold_hot_recovery_rects_per_frame: 0,
    max_evictions_per_frame: 32,
    max_dirty_rects_per_frame: 16,
    max_upload_batches_per_frame: 1,
    max_upload_bytes_per_frame: 81_920,
    max_reset_batches: 0,
    full_atlas_dirty_frame_margin: 16,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_json_uses_the_same_names_as_the_measured_fields() {
        let json = LIMITS.to_json();
        for key in [
            "max_hot_phase_rerasterization_rects",
            "max_after_cold_hot_recovery_rects_per_frame",
            "max_evictions_per_frame",
            "max_dirty_rects_per_frame",
            "max_upload_batches_per_frame",
            "max_upload_bytes_per_frame",
            "max_reset_batches",
            "full_atlas_dirty_frame_margin",
        ] {
            assert!(
                json.get(key).and_then(Json::as_f64).is_some(),
                "limits 缺少字段 {key}: {}",
                json.dump()
            );
        }
        assert_eq!(
            json.get("max_evictions_per_frame").and_then(Json::as_f64),
            Some(32.0)
        );
        assert_eq!(
            json.get("max_upload_batches_per_frame")
                .and_then(Json::as_f64),
            Some(1.0)
        );
        assert_eq!(
            json.get("max_upload_bytes_per_frame")
                .and_then(Json::as_f64),
            Some(81_920.0)
        );
        assert_eq!(
            json.get("max_reset_batches").and_then(Json::as_f64),
            Some(0.0)
        );
    }
}
