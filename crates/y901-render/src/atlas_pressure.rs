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
/// v2 起字段名从 camelCase 改为 snake_case，并新增 `limits` 对象。
pub const ATLAS_PRESSURE_SCHEMA_VERSION: u16 = 2;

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
    }
}
