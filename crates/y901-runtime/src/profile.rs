//! 帧时直方图（`Y901_PROFILE` 开关）。
//!
//! **为何单独一个模块**：之前只有 `avg` 与 `max` 两个数，看不出"
//! 尖刺是偏态还是一两次偶然"。这里保留最近 4096 帧的采样，
//! 每 2 秒给出 p50/p95/p99/max，并在 max 那一帧上附带归因信息。
//!
//! **零开销**：`run_loop` 里只有 `Option<FrameProfile>` 的一次 `if let`；
//! 环境变量未设时 `profiler == None`，**不分配、不计时、不计数**。
//!
//! **口径**：`us` 是**循环总耗时**（含空闲等待）。用 `presented` 字段区分空闲帧与呈现帧；
//! 空闲帧的 `us` 反映的是**等待时长**，不是渲染耗时。

use web_time::Instant;
use y901_ui::Json;

/// `Y901_PROFILE_JSON` / Web debug `profile` 的 schema 版本。
pub const PROFILE_SCHEMA_VERSION: u16 = 1;

/// 一帧的归因信息（只在 profile 开启时构造）。
///
/// **口径变更（2026-11-19）**：`us` 与 `present_ms` 现在只统计**本帧工作耗时**
/// （事件分发 → 布局 → 渲染 → after_present），不含 `wait_events` 的等待。
/// 因此本文件输出的 p50/p95 是**忙时延**，不能再与旧版本里
/// "循环周期（含等待、≈16ms）"的数字直接对比。
///
/// `present_ms` 曾经恒为 0（`last_frame_ms` 从未赋值），现在记录同一段工作耗时。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameMeta {
    /// 本帧是否有事件/布局工作。
    pub had_work: bool,
    /// 本帧是否重新布局。
    pub need_layout: bool,
    /// 本帧**工作**耗时（微秒）：`wait_events` 之后到 `after_present` 结束。
    ///
    /// 口径修正（A 阶段）：这里曾经叫 `present_ms`，记的却是整帧工作耗时，
    /// 名字与内容不符 —— 看到 6.9ms 会以为"Present 花了 6.9ms"，实际那是
    /// 事件分发 + 布局 + 渲染 + 钩子的总和。现在如实拆成两项。
    pub total_us: u64,
    /// 后端**真实上报**的上屏等价阶段耗时（微秒）；`None` = 该后端未接入统计。
    ///
    /// 具体阶段名见 [`Self::present_stage`]：原生通常是阻塞式
    /// `present_blocking`，X11 回退到含 Present 的 `upload`，Web 是
    /// `canvas_blit`。`None` 时不得用整帧耗时顶替。
    ///
    /// 为什么不回退成 `total_us`：那样 `present` 又会等于整帧工作耗时（旧的错误口径）。
    /// 宁可显示 `unavailable`，也不伪造。
    pub present_us: Option<u64>,
    /// 与 [`Self::present_us`] 对应的阶段名（`present_blocking` / `canvas_blit`）。
    ///
    /// 不同后端的“上屏等价阶段”不同；保留阶段名可以避免把 Web 的
    /// `canvas_blit` 冒充成原生 `present_blocking`。
    pub present_stage: Option<&'static str>,
    /// 本帧是否真正上屏（`Presented`）。
    pub presented: bool,
}

/// 环形缓冲 + 分位数报告。
#[derive(Clone, Debug)]
pub struct FrameProfile {
    samples: Vec<u32>,
    next: usize,
    filled: bool,
    /// 最大值及其归因（只保留当前 2 秒窗口内的）。
    max_us: u32,
    max_meta: FrameMeta,
    window_frames: u32,
    last_report: Instant,
    reporting: bool,
}

impl FrameProfile {
    /// 新建（预分配 4096 项，仅 profile 开启时一次）。
    pub fn new() -> Self {
        Self::with_reporting(true)
    }

    /// 新建一个只采样、不向 stderr 打印的 profile。
    ///
    /// Web debug 需要同一套分布字段，但浏览器里不能复用桌面每 2 秒的
    /// `eprintln!` 报告；面板取快照时再序列化。
    pub fn new_silent() -> Self {
        Self::with_reporting(false)
    }

    fn with_reporting(reporting: bool) -> Self {
        Self {
            samples: vec![0; 4096],
            next: 0,
            filled: false,
            max_us: 0,
            max_meta: FrameMeta::default(),
            window_frames: 0,
            last_report: Instant::now(),
            reporting,
        }
    }

    /// 记一帧；每 2 秒输出一次分布。
    pub fn record(&mut self, us: u64, meta: FrameMeta) {
        let us = us.min(u32::MAX as u64) as u32;
        self.samples[self.next] = us;
        self.next = (self.next + 1) % self.samples.len();
        if self.next == 0 {
            self.filled = true;
        }
        self.window_frames += 1;
        if us > self.max_us {
            self.max_us = us;
            self.max_meta = meta;
        }
        if self.reporting && self.last_report.elapsed().as_millis() >= 2000 {
            self.report();
        }
    }

    /// 当前窗口的分位数；没有样本时返回 `None`。
    fn quantiles(&self) -> Option<(usize, u32, u32, u32)> {
        let n = if self.filled {
            self.samples.len()
        } else {
            self.next
        };
        if n == 0 {
            return None;
        }
        let mut v: Vec<u32> = self.samples[..n].to_vec();
        v.sort_unstable();
        let pick = |q: f64| -> u32 {
            let idx = ((n as f64 - 1.0) * q).round() as usize;
            v[idx.min(n - 1)]
        };
        Some((n, pick(0.50), pick(0.95), pick(0.99)))
    }

    /// 导出与 `RenderStats` 字段命名一致的分布快照。
    ///
    /// 顶层与 `RenderStats` 一样使用 snake_case；`max_frame` 里的
    /// `total_frame` / `present_stage` 可以直接与 Web debug 的
    /// `renderStats.stages` 对照。没有当前窗口样本时，分位数与 max_frame
    /// 输出 `null`，不把“本轮没采到”写成 0。
    pub fn snapshot_json(&self) -> Json {
        let mut json = Json::obj()
            .set("schema_version", PROFILE_SCHEMA_VERSION)
            .set("samples", self.quantiles().map_or(0, |(n, ..)| n))
            .set("window_frames", self.window_frames);
        match self.quantiles() {
            Some((_, p50, p95, p99)) => {
                json = json
                    .set("p50_us", p50)
                    .set("p95_us", p95)
                    .set("p99_us", p99)
                    .set("max_us", self.max_us);
            }
            None => {
                json = json
                    .set("p50_us", Json::Null)
                    .set("p95_us", Json::Null)
                    .set("p99_us", Json::Null)
                    .set("max_us", Json::Null);
            }
        }

        let max_frame = if self.window_frames == 0 {
            Json::Null
        } else {
            let meta = self.max_meta;
            let mut frame = Json::obj()
                .set("had_work", meta.had_work)
                .set("need_layout", meta.need_layout)
                .set("presented", meta.presented)
                .set("total_frame", meta.total_us);
            match (meta.present_stage, meta.present_us) {
                (Some(stage), Some(us)) => {
                    frame = frame
                        .set("present_stage", stage)
                        .set("present_stage_us", us);
                }
                _ => {
                    frame = frame
                        .set("present_stage", Json::Null)
                        .set("present_stage_us", Json::Null)
                        .set(
                            "present_stage.unavailable",
                            "后端未上报可分离的上屏等价阶段",
                        );
                }
            }
            frame
        };
        json.set("max_frame", max_frame)
    }

    /// 输出 p50/p95/p99/max + max 帧归因，然后清空窗口计数。
    fn report(&mut self) {
        let Some((n, p50, p95, p99)) = self.quantiles() else {
            self.last_report = Instant::now();
            return;
        };
        let m = self.max_meta;
        // **口径修正**：`frame_us` 是整帧工作耗时（不含 `wait_events`），
        // `present_stage` 只有后端真实上报时才有值；未接入时打印
        // `unavailable` —— 不再用整帧耗时冒充 Present。
        let present = match (m.present_stage, m.present_us) {
            (Some(stage), Some(us)) => format!("present_stage={stage} present_stage_us={us}"),
            _ => "present_stage=unavailable".to_string(),
        };
        eprintln!(
            "[profile] n={} frames/2s={} p50={}us p95={}us p99={}us max={}us | max-frame: had_work={} need_layout={} presented={} total_frame={} {present}",
            n,
            self.window_frames,
            p50,
            p95,
            p99,
            self.max_us,
            m.had_work,
            m.need_layout,
            m.presented,
            m.total_us,
        );
        // 机器读取用同一份 `snapshot_json`；字段名与 Web debug 的
        // `renderStats` / `profile` 对齐，避免人类文本和 JSON 两套口径。
        eprintln!("Y901_PROFILE_JSON={}", self.snapshot_json().dump());
        self.window_frames = 0;
        self.max_us = 0;
        self.max_meta = FrameMeta::default();
        self.last_report = Instant::now();
    }
}

impl Default for FrameProfile {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(total_us: u64, present_us: Option<u64>, stage: Option<&'static str>) -> FrameMeta {
        FrameMeta {
            had_work: true,
            need_layout: true,
            total_us,
            present_us,
            present_stage: stage,
            presented: true,
        }
    }

    #[test]
    fn snapshot_uses_render_stats_field_names_and_null_for_missing_samples() {
        let mut profile = FrameProfile::new_silent();
        let empty = profile.snapshot_json();
        assert_eq!(
            empty.get("schema_version").and_then(Json::as_f64),
            Some(1.0)
        );
        assert_eq!(empty.get("samples").and_then(Json::as_f64), Some(0.0));
        assert_eq!(empty.get("p50_us"), Some(&Json::Null));
        assert_eq!(empty.get("max_frame"), Some(&Json::Null));

        profile.record(100, meta(100, Some(7), Some("present_blocking")));
        profile.record(300, meta(300, Some(9), Some("present_blocking")));
        profile.record(200, meta(200, None, None));

        let json = profile.snapshot_json();
        assert_eq!(json.get("samples").and_then(Json::as_f64), Some(3.0));
        assert_eq!(json.get("window_frames").and_then(Json::as_f64), Some(3.0));
        assert_eq!(json.get("p50_us").and_then(Json::as_f64), Some(200.0));
        assert_eq!(json.get("max_us").and_then(Json::as_f64), Some(300.0));

        let max = json.get("max_frame").expect("max_frame");
        assert_eq!(max.get("total_frame").and_then(Json::as_f64), Some(300.0));
        assert_eq!(
            max.get("present_stage").and_then(Json::as_str),
            Some("present_blocking")
        );
        assert_eq!(
            max.get("present_stage_us").and_then(Json::as_f64),
            Some(9.0)
        );
        assert!(max.get("present_stage.unavailable").is_none());
    }

    #[test]
    fn snapshot_marks_missing_present_stage_instead_of_writing_zero() {
        let mut profile = FrameProfile::new_silent();
        profile.record(120, meta(120, None, None));
        let max = profile.snapshot_json().get("max_frame").cloned();
        let Some(Json::Obj(_)) = max else {
            panic!("必须有 max_frame");
        };
        let max = max.expect("max_frame");
        assert_eq!(max.get("present_stage"), Some(&Json::Null));
        assert_eq!(max.get("present_stage_us"), Some(&Json::Null));
        assert!(
            max.get("present_stage.unavailable")
                .and_then(Json::as_str)
                .is_some_and(|reason| !reason.is_empty()),
            "不可用必须带原因"
        );
    }

    #[test]
    fn silent_profile_does_not_reset_its_window_on_report_threshold() {
        let mut profile = FrameProfile::new_silent();
        profile.record(10, meta(10, None, None));
        profile.last_report = Instant::now() - std::time::Duration::from_secs(3);
        profile.record(20, meta(20, None, None));
        assert_eq!(
            profile
                .snapshot_json()
                .get("window_frames")
                .and_then(Json::as_f64),
            Some(2.0),
            "静默 profile 只能在取快照时读取，不能按桌面报告周期清空窗口"
        );
    }
}
