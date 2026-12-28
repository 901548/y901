//! D3D11 后端：`y901_ui::RenderCtx` + `TextMetrics` 的唯一实现。
//!
//! 这一层是框架与 GPU 之间唯一的桥：
//! - `fill_rect` / `draw_text` → 追加到实例数组（每帧上传一次；按纹理批次提交
//!   `DrawInstanced`，多脏区不会重复提交整段实例流）
//! - DirectWrite 字形 → 图集纹理，增量上传
//!
//! 框架和组件都看不到 D3D11 类型，只看到 `RenderCtx`。

// 诊断 API：`pub mod d3d11`：内部模块对外可见仅为测试访问 `Gfx` 诊断接口
// 归类：内部模块 —— d3d11 仅供 backend 内部使用，不对外导出
#[allow(dead_code)] // Atlas/Placement 是给多页图集预留的 API，暂由 SkylinePacker 先行使用
pub mod d3d11;
pub mod font;

use windows_sys::Win32::Foundation::HWND;

use y901_runtime::render_stats::{BackendKind, RenderStats, StageId, StageTimes};
use y901_ui::{
    BlendMode, Color, FontGeneration, FontMetrics, LayerSpec, Pos, Rect, RenderCtx, Size,
    TextDirection, TextMetrics, TextRun, TextStyle, TypographyStyle,
};
// 字形顶部公式只有一份实现（软/硬后端共用，防止两边漂移）
use y901_render::backend_font::FontContext;
#[cfg(feature = "shaping")]
use y901_render::backend_font::FontSelectionRequest;
use y901_render::font::glyph_top;
use y901_render::gpu::{
    plan_gpu_render_ops_with_composites, AtlasDelta, AtlasUpdate, GpuBatch, GpuLayer,
    GpuLayerComposite, GpuRenderOp,
};

use d3d11::{Batch, Gfx, Instance};
use font::TextEngine;

/// `Y901_NO_IMAGE_BATCH` 是否设置（进程级缓存）。
///
/// 这个开关在 `build_batches` 里**每帧**读取；与 `Y901_DEBUG_BATCHES` /
/// `Y901_GAMMA` 同属启动时决定的诊断开关，缓存后语义不变，热路径不再拿环境块锁。
fn image_batching_disabled() -> bool {
    static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DISABLED.get_or_init(|| std::env::var_os("Y901_NO_IMAGE_BATCH").is_some())
}

/// 单元格尺寸不再有常量：它由字号推出（`cell_metrics_for`），
/// 存在 `D3dBackend::cell` 里，随 `set_font` 更新。
/// 16px 时是 8×16（与历史行为一致，由 `cell_metrics_for` 的测试固化）。
/// 默认字体尺寸（逻辑像素）。真实值来自 `Options.font`，这里只作为文档与默认值来源。
///
/// **字号是全局的**：文本引擎只用一个字号，不支持同一文档内不同字号（富文本）。
/// 若将来需要富文本，再给 `TextStyle` 加 `font_size` 字段并让 `measure_text` 读它。
const FONT_SIZE: f32 = 16.0;
/// 图集未同步的警告只打一次（避免每帧刷屏，同时 release 也有提示）。
static ATLAS_WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 默认字体族（与 `FontConfig::default()` 保持一致）。
const FONT_FAMILY: &str = "NSimSun";

/// 默认字体配置的唯一来源：常量与 `FontConfig::default()` 必须一致。
///
/// 用 `debug_assert` 固化，避免两处各改一半。
fn default_font_config() -> y901_runtime::FontConfig {
    let cfg = y901_runtime::FontConfig::default();
    debug_assert_eq!(cfg.family(), FONT_FAMILY, "默认族名不一致");
    debug_assert_eq!(cfg.size(), FONT_SIZE, "默认字号不一致");
    cfg
}

// ---------------------------------------------------------------------------
// 分阶段统计的累计器（后端私有）
// ---------------------------------------------------------------------------
//
// 为什么需要「累计器」而不是直接 `StageTimes::set`：设备丢失时 `present` 会
// 重建设备并**再跑一次** `render_batched`（`present` 里那两处调用），于是本帧的
// submit / present 各有两个**不连续**区间。`StageTimes::set` 是覆盖写，
// 第二次会吃掉第一次 —— 必须先在本地累加，帧末一次写入。
//
// **`Option` 的三态语义（不得用 `> ZERO` 推断）**：
// - `None`          —— 本帧**从未执行**该阶段（保持未测量，`stage()` 给 Unavailable）；
// - `Some(ZERO)`    —— 执行了，但计时粒度内为 0（**合法测量值**）；
// - `Some(d)`, d>0  —— 执行了，耗时 d。

/// 单阶段累计器。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Acc(Option<std::time::Duration>);

impl Acc {
    /// 累加一段区间。`d` 允许为 0（时钟粒度），也允许被多次累加（重试路径）。
    #[inline]
    pub(crate) fn add(&mut self, d: std::time::Duration) {
        self.0 = Some(self.0.map_or(d, |s| s + d));
    }

    /// 是否执行过（用于断言/统计，不用于决定"要不要写 0"）。
    #[inline]
    pub(crate) fn seen(self) -> bool {
        self.0.is_some()
    }

    /// 帧末写入：**执行过就写（即使为 0）**；没执行过保持 `None`。
    #[inline]
    pub(crate) fn flush(self, times: &mut StageTimes, id: StageId) {
        if let Some(sum) = self.0 {
            times.set(id, sum);
        }
    }
}

/// 一次 GPU render attempt 的只读快照。
///
/// 设备丢失时，被淘汰 attempt 的 timestamp 结果必须回滚；`upload` /
/// `submit` / `present` 的跨尝试累计以及各种计数器**不在**此快照内。
#[derive(Clone, Copy, Debug)]
pub(crate) struct GpuAttemptSnapshot {
    gpu_execute: Acc,
    gpu_failed: bool,
}

/// 一帧的后端累计器（`BackendAcc::default()` 即"本帧什么都没执行"）。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BackendAcc {
    /// 图集上传（`sync_atlas` + 设备重建后的全量重传，可能 2 段）。
    pub(crate) upload: Acc,
    /// CPU 提交（`build_batches` + `render_batched` 到 present 之前；重试时 2 段）。
    pub(crate) submit: Acc,
    /// GPU 执行（D3D11 timestamp query；与 CPU 提交**在时间上重叠**，不能相加）。
    pub(crate) gpu_execute: Acc,
    /// `Present` 的 CPU 同步阻塞（重试时 2 段）。
    pub(crate) present: Acc,
    /// GPU 查询创建/读取失败。失败帧不写 0，而是由 `flush_into` 写
    /// `frame_unavailable` 解释"本帧为什么没有可信的 GPU 时间"。
    pub(crate) gpu_failed: bool,
    /// 本帧实际提交的实例数（受 `INSTANCE_CAPACITY` 截断）。
    pub(crate) drawn: Option<u32>,
    /// 本帧批次数。
    pub(crate) batch_count: Option<u32>,
    /// 本帧上传的图集字节数。
    pub(crate) atlas_bytes: u64,
}

impl BackendAcc {
    /// 捕获一次 render attempt 前的 GPU 状态。
    ///
    /// 只覆盖 `gpu_execute` / `gpu_failed`；其余阶段与计数器保持跨尝试累计。
    #[must_use]
    pub(crate) fn snapshot_gpu_attempt(&self) -> GpuAttemptSnapshot {
        GpuAttemptSnapshot {
            gpu_execute: self.gpu_execute,
            gpu_failed: self.gpu_failed,
        }
    }

    /// 丢弃被淘汰 attempt 的 GPU 结果，恢复到快照时刻。
    ///
    /// **只回滚 GPU 两字段**：`upload` / `submit` / `present` / `drawn` /
    /// `batch_count` / `atlas_bytes` 都保留，继续按既有重试契约累计。
    pub(crate) fn rollback_gpu_attempt(&mut self, snapshot: GpuAttemptSnapshot) {
        self.gpu_execute = snapshot.gpu_execute;
        self.gpu_failed = snapshot.gpu_failed;
    }

    /// 把累计器写进 `RenderStats`（帧末、`take_render_stats` 之前调用一次）。
    pub(crate) fn flush_into(&self, stats: &mut RenderStats) {
        self.upload.flush(&mut stats.stages, StageId::Upload);
        self.submit.flush(&mut stats.stages, StageId::BackendSubmit);
        self.gpu_execute
            .flush(&mut stats.stages, StageId::GpuExecute);
        self.present
            .flush(&mut stats.stages, StageId::PresentBlocking);
        if !self.gpu_execute.seen() && self.gpu_failed {
            // **失败不能伪装成 0**：用本帧临时不可用解释，而不是留一个模糊的
            // “本帧未经过该阶段”（render 明明走了 GPU 路径，只是计时失败）。
            stats.frame_unavailable = GPU_TIMER_UNAVAILABLE;
        }
        if let Some(n) = self.drawn {
            stats.counters.instance_drawn = n;
        }
        if let Some(n) = self.batch_count {
            stats.counters.batch_count = n;
        }
        stats.counters.atlas_upload_bytes = self.atlas_bytes;
    }
}

/// D3D11 GPU timestamp 查询不可用时的本帧原因。
///
/// 用静态切片是因为 `RenderStats::frame_unavailable` 是 `&'static [...]`：
/// 统计交付不分配，失败路径也不能为了拼字符串分配。
const GPU_TIMER_UNAVAILABLE: &[(StageId, &str)] = &[(
    StageId::GpuExecute,
    "D3D11 timestamp 查询不可用（创建/GetData 失败或 GPU 时钟不连续），本帧不伪造执行耗时",
)];

// ---------------------------------------------------------------------------
// shaping（feature `shaping`）
// ---------------------------------------------------------------------------

/// shaped 行布局缓存槽数。与 SoftBackend 一样做直映射缓存，避免每帧重复付出
/// rustybuzz 的成本；缓存键由文本、最终物理字号、方向、`FontGeneration` 与
/// 引擎的 `ShapingIdentity` 共同决定（颜色/主题不进入该键）。
#[cfg(feature = "shaping")]
const SHAPED_LAYOUT_SLOTS: usize = 64;

#[cfg(feature = "shaping")]
const SHAPED_LAYOUT_CACHE_MAX_BYTES: usize = y901_render::text::SHAPED_LAYOUT_CACHE_MAX_BYTES;

#[cfg(feature = "shaping")]
const SHAPED_LAYOUT_CACHE_ENTRY_MAX_BYTES: usize =
    y901_render::text::SHAPED_LAYOUT_CACHE_ENTRY_MAX_BYTES;

#[cfg(feature = "shaping")]
struct CachedShapedLayout {
    text: String,
    px_key: u32,
    direction: TextDirection,
    runs: Option<Vec<y901_render::text::ShapingRun>>,
    generation: FontGeneration,
    shaping_identity: y901_render::font::ShapingIdentity,
    request: Option<FontSelectionRequest>,
    layout: std::sync::Arc<y901_render::text::ShapedLayout>,
    visual_carets: Vec<y901_ui::VisualCaretStop>,
    #[allow(dead_code)]
    diagnostics: Vec<y901_render::text::MissingGlyphDiagnostic>,
    #[allow(dead_code)]
    diagnostics_dropped: usize,
    #[allow(dead_code)]
    ownership_completeness: y901_render::text::OwnershipCompleteness,
    #[allow(dead_code)]
    association_completeness: y901_render::text::AssociationCompleteness,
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
                    .saturating_mul(std::mem::size_of::<y901_render::text::ShapingRun>()),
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
            )
            .saturating_add(
                self.diagnostics
                    .capacity()
                    .saturating_mul(
                        std::mem::size_of::<y901_render::text::MissingGlyphDiagnostic>(),
                    ),
            );
        for diagnostic in &self.diagnostics {
            bytes = bytes.saturating_add(diagnostic.retained_payload_bytes());
        }
        if let Some(report) = &self.report {
            bytes = bytes.saturating_add(report.retained_bytes());
        }
        bytes
    }
}

#[cfg(feature = "shaping")]
struct ShapedLayoutCache {
    slots: std::sync::Mutex<Vec<Option<std::sync::Arc<CachedShapedLayout>>>>,
    clock: std::sync::atomic::AtomicU64,
}

#[cfg(feature = "shaping")]
impl ShapedLayoutCache {
    fn new() -> Self {
        Self {
            slots: std::sync::Mutex::new((0..SHAPED_LAYOUT_SLOTS).map(|_| None).collect()),
            clock: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn clear(&self) {
        self.slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fill(None);
        self.clock.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    fn next_tick(&self) -> u64 {
        self.clock
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1)
    }

    fn insert_shaped_layout(
        cache: &mut [Option<std::sync::Arc<CachedShapedLayout>>],
        slot: usize,
        entry: std::sync::Arc<CachedShapedLayout>,
    ) -> bool {
        Self::insert_shaped_layout_with_budget(
            cache,
            slot,
            entry,
            SHAPED_LAYOUT_CACHE_ENTRY_MAX_BYTES,
            SHAPED_LAYOUT_CACHE_MAX_BYTES,
        )
    }

    fn insert_shaped_layout_with_budget(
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

    fn find(
        &self,
        matches: &impl Fn(&CachedShapedLayout) -> bool,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let cache = self
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = cache.iter().flatten().find(|entry| matches(entry))?;
        entry.touch(self.next_tick());
        Some(std::sync::Arc::clone(entry))
    }

    fn commit(
        &self,
        slot: usize,
        matches: &impl Fn(&CachedShapedLayout) -> bool,
        entry: std::sync::Arc<CachedShapedLayout>,
    ) -> std::sync::Arc<CachedShapedLayout> {
        let mut cache = self
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = cache.iter().flatten().find(|entry| matches(entry)) {
            existing.touch(self.next_tick());
            return std::sync::Arc::clone(existing);
        }
        entry.touch(self.next_tick());
        Self::insert_shaped_layout(&mut cache, slot, std::sync::Arc::clone(&entry));
        entry
    }

    fn get_or_build(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        generation: FontGeneration,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        self.get_or_build_directional(engine, text, px, TextDirection::Auto, generation)
    }

    fn get_or_build_directional(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        direction: TextDirection,
        generation: FontGeneration,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let shaping_identity = engine.shaping_identity();
        self.get_or_build_directional_with_identity(
            engine,
            text,
            px,
            direction,
            generation,
            shaping_identity,
        )
    }

    fn get_or_build_directional_with_identity(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        direction: TextDirection,
        generation: FontGeneration,
        shaping_identity: y901_render::font::ShapingIdentity,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let px = px.max(1.0);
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
        if let Some(entry) = self.find(&matches) {
            return Some(entry);
        }

        let report = build_shaped_layout_report_directional(engine, text, px, direction)?;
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
            diagnostics: report.diagnostics,
            diagnostics_dropped: report.diagnostics_dropped,
            ownership_completeness: report.ownership_completeness,
            association_completeness: report.association_completeness,
            report: report.report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit(slot, &matches, entry))
    }

    fn get_or_build_with_runs(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        runs: &[y901_render::text::ShapingRun],
        generation: FontGeneration,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let shaping_identity = engine.shaping_identity();
        self.get_or_build_with_runs_and_identity(
            engine,
            text,
            px,
            runs,
            generation,
            shaping_identity,
        )
    }

    fn get_or_build_with_runs_and_identity(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        runs: &[y901_render::text::ShapingRun],
        generation: FontGeneration,
        shaping_identity: y901_render::font::ShapingIdentity,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        if text.is_empty() || runs.is_empty() {
            return None;
        }
        let px = px.max(1.0);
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
        if let Some(entry) = self.find(&matches) {
            return Some(entry);
        }

        let report = build_shaped_layout_report_with_runs(engine, text, px, runs)?;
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
            diagnostics: report.diagnostics,
            diagnostics_dropped: report.diagnostics_dropped,
            ownership_completeness: report.ownership_completeness,
            association_completeness: report.association_completeness,
            report: report.report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit(slot, &matches, entry))
    }

    fn get_or_build_directional_styled(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        direction: TextDirection,
        generation: FontGeneration,
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let shaping_identity = engine.shaping_identity_styled(request);
        self.get_or_build_directional_styled_with_identity(
            engine,
            text,
            px,
            direction,
            generation,
            shaping_identity,
            request,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_build_directional_styled_with_identity(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        direction: TextDirection,
        generation: FontGeneration,
        shaping_identity: y901_render::font::ShapingIdentity,
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        let px = px.max(1.0);
        let px_key = px.to_bits();
        let slot = shaped_layout_slot(text, px_key, direction, None, generation, shaping_identity);
        let matches = |entry: &CachedShapedLayout| {
            entry.px_key == px_key
                && entry.direction == direction
                && entry.runs.is_none()
                && entry.generation == generation
                && entry.shaping_identity == shaping_identity
                && entry.request.as_ref() == Some(request)
                && entry.text == text
        };
        if let Some(entry) = self.find(&matches) {
            return Some(entry);
        }

        let report =
            build_shaped_layout_report_directional_styled(engine, text, px, direction, request)?;
        let entry = std::sync::Arc::new(CachedShapedLayout {
            text: text.to_owned(),
            px_key,
            direction,
            runs: None,
            generation,
            shaping_identity,
            request: Some(request.clone()),
            layout: std::sync::Arc::new(report.layout),
            visual_carets: Vec::new(),
            diagnostics: report.diagnostics,
            diagnostics_dropped: report.diagnostics_dropped,
            ownership_completeness: report.ownership_completeness,
            association_completeness: report.association_completeness,
            report: report.report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit(slot, &matches, entry))
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_build_with_runs_styled(
        &self,
        engine: &dyn crate::backend::font::FontEngine,
        text: &str,
        px: f32,
        runs: &[y901_render::text::ShapingRun],
        generation: FontGeneration,
        request: &FontSelectionRequest,
    ) -> Option<std::sync::Arc<CachedShapedLayout>> {
        if text.is_empty() || runs.is_empty() {
            return None;
        }
        let shaping_identity = engine.shaping_identity_styled(request);
        let px = px.max(1.0);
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
                && entry.request.as_ref() == Some(request)
                && entry.text == text
        };
        if let Some(entry) = self.find(&matches) {
            return Some(entry);
        }

        let report = build_shaped_layout_report_with_runs_styled(engine, text, px, runs, request)?;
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
            request: Some(request.clone()),
            layout: std::sync::Arc::new(report.layout),
            visual_carets,
            diagnostics: report.diagnostics,
            diagnostics_dropped: report.diagnostics_dropped,
            ownership_completeness: report.ownership_completeness,
            association_completeness: report.association_completeness,
            report: report.report,
            last_used: std::sync::atomic::AtomicU64::new(0),
        });
        Some(self.commit(slot, &matches, entry))
    }
}

#[cfg(feature = "shaping")]
fn shaped_layout_slot(
    text: &str,
    px_key: u32,
    direction: TextDirection,
    runs: Option<&[y901_render::text::ShapingRun]>,
    generation: FontGeneration,
    shaping_identity: y901_render::font::ShapingIdentity,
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
fn ui_runs_to_shaping_runs(
    text: &str,
    runs: &[TextRun],
) -> Option<Vec<y901_render::text::ShapingRun>> {
    if text.is_empty() || runs.is_empty() {
        return None;
    }
    runs.iter()
        .map(|run| {
            let slice = text.get(run.range.clone())?;
            let rtl = match run.direction {
                TextDirection::Ltr => false,
                TextDirection::Rtl => true,
                TextDirection::Auto => y901_render::text::paragraph_level(slice),
            };
            Some(y901_render::text::ShapingRun {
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

#[cfg(feature = "shaping")]
fn cached_shaped_ui_layout(
    entry: &CachedShapedLayout,
) -> (y901_ui::ShapedLineLayout, Vec<y901_ui::VisualCaretStop>) {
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
        .map(|glyph| y901_ui::TextGlyph {
            offset: glyph.cluster,
            face: glyph.face,
            glyph: glyph.glyph,
            x: glyph.x,
            y: glyph.y,
        })
        .collect();
    (
        y901_ui::ShapedLineLayout {
            width: entry.layout.width,
            carets,
            glyphs,
        },
        entry.visual_carets.clone(),
    )
}

#[cfg(feature = "shaping")]
fn shaped_line_metrics_from_cached(entry: &CachedShapedLayout) -> y901_ui::ShapedLineMetrics {
    y901_ui::ShapedLineMetrics {
        width: entry.layout.width,
        carets: entry
            .layout
            .carets
            .iter()
            .map(|caret| y901_ui::TextCaret {
                offset: caret.byte,
                x: caret.x,
            })
            .collect(),
    }
}

#[cfg(feature = "shaping")]
#[allow(dead_code)]
fn build_shaped_layout(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    px: f32,
) -> Option<y901_render::text::ShapedLayout> {
    build_shaped_layout_directional(engine, text, px, TextDirection::Auto)
}

#[cfg(feature = "shaping")]
fn build_shaped_layout_directional(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    px: f32,
    direction: TextDirection,
) -> Option<y901_render::text::ShapedLayout> {
    build_shaped_layout_report_directional(engine, text, px, direction).map(|report| report.layout)
}

#[cfg(feature = "shaping")]
fn build_shaped_layout_report_directional(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    px: f32,
    direction: TextDirection,
) -> Option<y901_render::text::ShapedLayoutReport> {
    // 这个构造函数是底层能力，不对文本做 `needs_shaping` 预判。兼容的
    // `shaped_line` / `caret_*` 入口会自行 gate；而 full-shaping 入口必须
    // 对 Latin 也强制 shaping，才能拿到与绘制一致的 kerning/ligature 行盒。
    // 若在这里再次 gate，`shaped_line_full_directional(.., Auto)` 会对纯
    // Latin 返回 None，与 SoftBackend 的行为分叉。
    if engine.font_context_identity().is_some() {
        return y901_render::text::shape_text_by_cluster_with_direction_and_resolution_at(
            text,
            px.max(1.0),
            direction,
            |range, _cluster| engine.resolve_cluster_in_text_directional(text, direction, range),
            |face| engine.shaping_face(face),
        );
    }
    y901_render::text::shape_text_by_cluster_with_direction_and_faces(
        text,
        px.max(1.0),
        direction,
        |cluster| engine.face_for_cluster(cluster),
        |face| engine.shaping_face(face),
    )
    .map(|layout| y901_render::text::ShapedLayoutReport {
        layout,
        diagnostics: Vec::new(),
        diagnostics_dropped: 0,
        ownership_completeness: y901_render::text::OwnershipCompleteness::Unavailable,
        association_completeness: y901_render::text::AssociationCompleteness::Unavailable,
        report: None,
    })
}

#[cfg(feature = "shaping")]
fn build_shaped_layout_report_with_runs(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    px: f32,
    runs: &[y901_render::text::ShapingRun],
) -> Option<y901_render::text::ShapedRunsReport> {
    if engine.font_context_identity().is_some() {
        return y901_render::text::shape_text_by_cluster_with_runs_and_resolution_at(
            text,
            px.max(1.0),
            runs,
            |range, _cluster| engine.resolve_cluster_in_text_with_runs(text, runs, range),
            |face| engine.shaping_face(face),
        );
    }
    y901_render::text::shape_text_by_cluster_with_runs_and_faces(
        text,
        px.max(1.0),
        runs,
        |cluster| engine.face_for_cluster(cluster),
        |face| engine.shaping_face(face),
    )
}

#[cfg(feature = "shaping")]
fn build_shaped_layout_report_directional_styled(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    px: f32,
    direction: TextDirection,
    request: &FontSelectionRequest,
) -> Option<y901_render::text::ShapedLayoutReport> {
    y901_render::text::shape_text_by_cluster_with_direction_and_resolution_at(
        text,
        px.max(1.0),
        direction,
        |range, _cluster| {
            engine.resolve_cluster_in_text_directional_styled(request, text, direction, range)
        },
        |face| engine.shaping_face_styled(request, face),
    )
}

#[cfg(feature = "shaping")]
fn build_shaped_layout_report_with_runs_styled(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    px: f32,
    runs: &[y901_render::text::ShapingRun],
    request: &FontSelectionRequest,
) -> Option<y901_render::text::ShapedRunsReport> {
    y901_render::text::shape_text_by_cluster_with_runs_and_resolution_at(
        text,
        px.max(1.0),
        runs,
        |range, _cluster| {
            engine.resolve_cluster_in_text_with_runs_styled(request, text, runs, range)
        },
        |face| engine.shaping_face_styled(request, face),
    )
}

/// 文本最终物理字号。
///
/// `TextStyle::size` 是逻辑像素，需要乘 DPI；没有显式字号时引擎本身已经按
/// 物理字号构造（Windows 的 `FontConfig` 在窗口层乘过 DPI），不能再乘一次。
#[cfg(feature = "shaping")]
fn shaped_px(
    engine: &dyn crate::backend::font::FontEngine,
    style_px: Option<f32>,
    dpi_scale: f32,
    transform_scale: f32,
) -> f32 {
    y901_render::physical_text_px(style_px, engine.size_px(), dpi_scale, transform_scale)
}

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

fn styled_legacy_render_style(style: &TextStyle, typography: &TypographyStyle) -> TextStyle {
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
fn styled_font_request(style: &TypographyStyle) -> FontSelectionRequest {
    FontSelectionRequest::new(style.family().clone(), style.weight(), style.style())
        .with_stretch(style.stretch())
        .with_fallback(style.fallback().clone())
        .with_language(style.language().cloned())
}

#[cfg(feature = "shaping")]
fn styled_request_or_legacy(
    engine: &dyn crate::backend::font::FontEngine,
    style: &TypographyStyle,
) -> Option<FontSelectionRequest> {
    engine
        .styled_font_selection_supported()
        .then(|| styled_font_request(style))
}

#[cfg(feature = "shaping")]
fn styled_physical_px(
    engine: &dyn crate::backend::font::FontEngine,
    style: &TypographyStyle,
    dpi_scale: f32,
) -> f32 {
    y901_render::physical_text_px(style.size(), engine.size_px(), dpi_scale, 1.0)
}

fn styled_cell(style: &TypographyStyle, dpi_scale: f32, fallback: Size) -> Size {
    match style.size() {
        Some(px) if px.is_finite() && px > 0.0 => {
            let (w, h) = y901_render::cell_metrics_for(px * dpi_scale);
            Size::new(w, h)
        }
        _ => fallback,
    }
}

#[cfg(feature = "shaping")]
fn shaping_metrics_must_fail_closed(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
) -> bool {
    engine.font_context_identity().is_some() && y901_render::text::needs_shaping(text)
}

#[cfg(feature = "shaping")]
fn shaped_line_size(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    style: &TextStyle,
    dpi_scale: f32,
    line_h: f32,
    generation: FontGeneration,
) -> Option<Size> {
    if !y901_render::text::needs_shaping(text) {
        return None;
    }
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    cache
        .get_or_build(engine, text, px, generation)
        .map(|entry| Size::new(entry.layout.width, line_h))
}

#[cfg(feature = "shaping")]
fn shaped_line_metrics_for(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    style: &TextStyle,
    dpi_scale: f32,
    generation: FontGeneration,
) -> Option<y901_ui::ShapedLineMetrics> {
    shaped_line_metrics_for_directional(
        engine,
        cache,
        text,
        style,
        dpi_scale,
        TextDirection::Auto,
        generation,
    )
}

#[cfg(feature = "shaping")]
fn shaped_line_metrics_for_directional(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    style: &TextStyle,
    dpi_scale: f32,
    direction: TextDirection,
    generation: FontGeneration,
) -> Option<y901_ui::ShapedLineMetrics> {
    if direction == TextDirection::Auto && !y901_render::text::needs_shaping(text) {
        return None;
    }
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    cache
        .get_or_build_directional(engine, text, px, direction, generation)
        .map(|entry| y901_ui::ShapedLineMetrics {
            width: entry.layout.width,
            carets: entry
                .layout
                .carets
                .iter()
                .map(|caret| y901_ui::TextCaret {
                    offset: caret.byte,
                    x: caret.x,
                })
                .collect(),
        })
}

#[cfg(feature = "shaping")]
fn shaped_line_full_for_directional(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    style: &TextStyle,
    dpi_scale: f32,
    direction: TextDirection,
    generation: FontGeneration,
) -> Option<y901_ui::ShapedLineLayout> {
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    cache
        .get_or_build_directional(engine, text, px, direction, generation)
        .map(|entry| cached_shaped_ui_layout(&entry).0)
}

#[cfg(feature = "shaping")]
fn shaped_layout_report_for_directional(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    style: &TextStyle,
    dpi_scale: f32,
    direction: TextDirection,
    generation: FontGeneration,
) -> y901_ui::TextLayoutReportLookup {
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    if let Some(entry) = cache.get_or_build_directional(engine, text, px, direction, generation) {
        if let Some(report) = &entry.report {
            return y901_ui::TextLayoutReportLookup::Available(std::sync::Arc::clone(report));
        }
    }
    y901_ui::TextLayoutReportLookup::Unavailable
}

#[cfg(feature = "shaping")]
fn shaped_line_full_for_runs(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    style: &TextStyle,
    dpi_scale: f32,
    runs: &[TextRun],
    generation: FontGeneration,
) -> Option<(y901_ui::ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
    let shaping_runs = ui_runs_to_shaping_runs(text, runs)?;
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    let entry = cache.get_or_build_with_runs(engine, text, px, &shaping_runs, generation)?;
    Some(cached_shaped_ui_layout(&entry))
}

#[cfg(feature = "shaping")]
fn shaped_caret_x_for(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    offset: usize,
    style: &TextStyle,
    dpi_scale: f32,
    generation: FontGeneration,
) -> Option<f32> {
    if !y901_render::text::needs_shaping(text) {
        return None;
    }
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    cache
        .get_or_build(engine, text, px, generation)
        .map(|entry| entry.layout.caret_x(offset))
}

#[cfg(feature = "shaping")]
fn shaped_caret_offset_for(
    engine: &dyn crate::backend::font::FontEngine,
    cache: &ShapedLayoutCache,
    text: &str,
    x: f32,
    style: &TextStyle,
    dpi_scale: f32,
    generation: FontGeneration,
) -> Option<usize> {
    if !y901_render::text::needs_shaping(text) {
        return None;
    }
    let px = shaped_px(engine, style.size, dpi_scale, 1.0);
    cache
        .get_or_build(engine, text, px, generation)
        .map(|entry| entry.layout.caret_offset(x))
}

#[cfg(feature = "shaping")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShapingEngineStatus {
    /// 自研引擎已启用，复杂文本会走 shaped 路径。
    SelfEngine,
    /// 调用方显式选择 `Y901_FONT=legacy`，属于预期内的兼容路径。
    LegacyExplicit,
}

#[cfg(feature = "shaping")]
impl ShapingEngineStatus {
    fn is_active(self) -> bool {
        matches!(self, Self::SelfEngine)
    }

    fn name(self) -> &'static str {
        match self {
            Self::SelfEngine => "self",
            Self::LegacyExplicit => "legacy",
        }
    }
}

#[cfg(feature = "shaping")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShapingEngineRoute {
    SelfEngine,
    ExplicitLegacy,
}

#[cfg(feature = "shaping")]
fn shaping_engine_route(requested: Option<&str>) -> ShapingEngineRoute {
    if requested == Some("legacy") {
        ShapingEngineRoute::ExplicitLegacy
    } else {
        ShapingEngineRoute::SelfEngine
    }
}

#[cfg(feature = "shaping")]
struct CreatedShapingEngine {
    engine: Box<dyn crate::backend::font::FontEngine>,
    status: ShapingEngineStatus,
}

#[cfg(feature = "shaping")]
fn create_shaping_engine(
    font: &y901_runtime::FontConfig,
    cell_w: f32,
    cell_h: f32,
    font_context: &FontContext,
    refresh_catalog: bool,
) -> Result<CreatedShapingEngine, String> {
    let requested = std::env::var("Y901_FONT").ok();
    match shaping_engine_route(requested.as_deref()) {
        ShapingEngineRoute::ExplicitLegacy => {
            eprintln!(
                "[y901] shaping feature 已启用，但 Y901_FONT=legacy 显式选择 DirectWrite；\
                 复杂文本仍走逐字符兼容路径"
            );
            Ok(CreatedShapingEngine {
                engine: Box::new(TextEngine::new(font.family(), font.size(), cell_w, cell_h)?),
                status: ShapingEngineStatus::LegacyExplicit,
            })
        }
        ShapingEngineRoute::SelfEngine => {
            let built = crate::backend::font::build_self_font_engine(
                font_context,
                font.family(),
                font.size(),
                Size::new(cell_w, cell_h),
                refresh_catalog,
            )
            .map_err(|error| {
                format!("shaping 自研引擎初始化失败，拒绝自动降级到 DirectWrite：{error}")
            })?;
            eprintln!(
                "[y901] 字形引擎：自研 MyFontEngine（feature shaping；\
                 Y901_FONT={:?}，字体 {}，来源 {}，回退面 {}）",
                requested,
                font.family(),
                built.source.name(),
                built.engine.fallback_count()
            );
            Ok(CreatedShapingEngine {
                engine: Box::new(built.engine),
                status: ShapingEngineStatus::SelfEngine,
            })
        }
    }
}

pub(crate) const MAX_LAYER_DEPTH: usize = 8;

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

/// D3D11 渲染后端：持有设备、交换链与实例缓冲；它不认识 UI 树，只认实例。
pub struct D3dBackend {
    /// D3D11 设备与交换链。设备丢失后由 `Gfx::rebuild` 重建，因此这里是可重建的唯一入口。
    // **收紧为 crate 内可见**：`Gfx` 是设备/交换链的实现细节，框架使用者不应直接持有它
    // （全仓唯一访问者都在本 crate 内，含下面的单元测试）。
    pub(crate) gfx: Gfx,
    text: Box<dyn crate::backend::font::FontEngine>,
    instances: Vec<Instance>,
    viewport: Size,
    /// 剪辀栈 / 变换栈 / 悬停 / 主题 / 动画：与 SoftBackend 共用。
    state: y901_render::render_state::RenderState,
    /// 窗口句柄：`RenderBackend::present` 无参，必须记住它。
    hwnd: HWND,
    /// 当前尺寸：trait 的 `present` 无参，必须记住它。
    size: (u32, u32),
    /// 上一次 `present` 是否被遮挡（D3D11 只能从 `Present` 返回值得知）。
    last_occluded: bool,
    /// **窗口级 DPI 缩放**（96 = 100%），由 `window.rs` 在创建后注入。
    ///
    /// 为何不在此调 `GetDpiForSystem`：实测本机系统 DPI=96 而窗口 DPI=120，
    /// PMv2 进程下两者**可以不同**，用系统 DPI 会静默错位。
    dpi_scale: f32,
    /// 渲染主题（启动时由 Options.theme 注入，None 时用 DARK）。
    /// 动画快照（每帧由 `UiTree::render` 通过 `set_animations` 推入）。
    ///
    /// 缺它的话 `RenderCtx::animation` 只能恒返回 1.0，
    /// 于是 Popup 打开动画在 D3D 上“直接到位”而不渐变。
    /// 图片实例的位置记录：`(start, count, texture_id)`。
    ///
    /// 为什么用"记录区间"而不是逐实例标记：图集实例的顺序就是 Z 序，
    /// 只需在帧末把这些区间与中间的图集段交替排开即可，实例数组本身不动。
    image_marks: Vec<(usize, usize, u64)>,
    /// 复杂文本 shaped 行布局缓存（feature `shaping`）。
    #[cfg(feature = "shaping")]
    shaped_layouts: ShapedLayoutCache,
    /// shaped 路径实际使用的引擎状态；默认自研，显式 legacy opt-in 可查询。
    #[cfg(feature = "shaping")]
    shaping_status: ShapingEngineStatus,
    /// 本帧批次规划结果；跨帧复用容量，避免含图片页面每帧分配 `Vec<Batch>`。
    ///
    /// `image_marks` 每帧由绘制阶段重建，批次仍必须每帧重算；
    /// 复用的是底层缓冲，顺序与内容每次都完整覆盖（见 `plan_batches`）。
    batches: Vec<Batch>,
    /// 本帧已完成录制的有效离屏图层。
    layers: Vec<GpuLayer>,
    layer_composites: Vec<GpuLayerComposite>,
    layer_stack: Vec<PendingLayer>,
    suppressed_layers: usize,
    /// `Gfx` 提交时使用的顺序图层指令（无图层时保持为空）。
    layer_ops: Vec<GpuRenderOp>,
    /// 当前单元格尺寸（由字号推出；set_font 会更新它）。
    ///
    /// **必须与 TextEngine 使用的 cell 尺寸一致**：measure_text/line_height/glyph_offset/draw_text 都读它。
    cell: Size,
    /// 字体内容版本；`set_font` 成功替换引擎后递增，供上层布局缓存失效。
    font_revision: u64,
    /// 字体上下文身份与 revision（T1）：真实 `FontGeneration` 的来源。
    font_context: FontContext,
    /// 变换栈。第 1 步只建空栈：所有出图路径都过 `map_pos`/`map_size`，
    /// 但**栈为空时纯透传**——先证明恒等（像素哈希不变），再接真变换。
    /// **分阶段统计**（`Y901_RENDER_STATS` 开启且本帧有渲染时才有值）。
    ///
    /// `None` = 统计关闭 / 本帧未产生统计。每帧由 `stats_begin_frame` 重置，
    /// 由 `take_render_stats` 取走（取走语义 ⇒ 每帧最多消费一次）。
    stats: Option<RenderStats>,
    /// 本帧的后端私有累计器（设备丢失重试时可能有多段）。
    acc: BackendAcc,
    /// 后端统计的帧号（仅用于 JSON 可读性，Runtime 侧另有自己的帧号）。
    stats_frame: u64,
    /// runtime 调试入口设置的按需采样覆盖位；与 `Y901_RENDER_STATS` 取 OR。
    stats_forced: bool,
    /// 仅测试：每次 `present` 前记下的 `sync_interval`。
    #[cfg(test)]
    pub present_sync_log: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
}

/// 根据已提交的图集增量生成上传计划。
///
/// 纯函数：不碰 GPU、不再读字体引擎。测试用同一份 [`AtlasDelta`] 与
/// `RecordingBackend` 对拍，避免"D3D11 自己取脏区，mock 观察不到"。
#[derive(Clone, Debug, PartialEq, Eq)]
struct AtlasUploadPlan {
    /// `true` = 整张图集重传，`rects` 必为空。
    full: bool,
    /// 局部上传矩形，顺序与 [`AtlasDelta::updates`] 一致。
    rects: Vec<(u32, u32, u32, u32)>,
}

fn plan_atlas_upload(delta: &AtlasDelta) -> Result<Option<AtlasUploadPlan>, String> {
    if delta.reset {
        return Ok(Some(AtlasUploadPlan {
            full: true,
            rects: Vec::new(),
        }));
    }
    if delta.updates.is_empty() {
        return Ok(None);
    }
    let mut rects = Vec::with_capacity(delta.updates.len());
    for update in &delta.updates {
        if !update.is_in_bounds(delta.size) {
            return Err(format!(
                "图集脏区越界：({}, {}, {}, {})，图集 {}×{}",
                update.x, update.y, update.w, update.h, delta.size, delta.size
            ));
        }
        rects.push((update.x, update.y, update.w, update.h));
    }
    Ok(Some(AtlasUploadPlan { full: false, rects }))
}

/// 把 runtime `Frame` 的图集字段转换成 D3D11 消费的增量类型。
///
/// `Frame.atlas_size = 0` 表示调用方未声明尺寸；此时回退到字体引擎当前尺寸。
fn frame_atlas_delta(
    frame: &y901_runtime::gfx::Frame,
    provider_size: u32,
) -> Result<AtlasDelta, String> {
    let atlas_size = if frame.atlas_size == 0 {
        provider_size
    } else {
        frame.atlas_size
    };
    if atlas_size != provider_size {
        return Err(format!(
            "Frame 图集尺寸 {atlas_size} 与字体引擎 {provider_size} 不一致"
        ));
    }
    Ok(AtlasDelta::from_parts(
        atlas_size,
        frame.atlas_reset,
        frame
            .atlas_updates
            .iter()
            .map(|update| AtlasUpdate {
                x: update.x,
                y: update.y,
                w: update.w,
                h: update.h,
            })
            .collect(),
    ))
}

#[cfg(feature = "shaping")]
struct StyledShapedDraw<'a> {
    origin: Pos,
    text: &'a str,
    style: &'a TextStyle,
    typography: &'a TypographyStyle,
    direction: TextDirection,
    runs: Option<&'a [TextRun]>,
    baseline_offset: Option<f32>,
}

impl D3dBackend {
    /// 初始化 D3D11 设备、交换链与 DirectWrite 文本引擎。
    ///
    /// # Safety
    ///
    /// 调用者必须保证：
    /// - `hwnd` 是有效且未销毁的窗口句柄，且调用期间不会被其它线程销毁；
    /// - 调用发生在拥有该窗口的线程上；
    /// - `width`、`height` 均大于 0。
    ///
    /// 违反会导致：交换链绑定到悬垂 HWND，`Present` 时访问已释放的窗口内存
    /// （未定义行为）；DirectWrite 一侧失败则返回 `Err`，可恢复。
    pub unsafe fn new(
        hwnd: HWND,
        width: u32,
        height: u32,
        theme: y901_ui::theme::Theme,
        font: &y901_runtime::FontConfig,
    ) -> Result<Self, String> {
        // 逐字节核对 CPU 实例布局与 GPU InputLayout：错一个字节整屏都是乱码。
        d3d11::verify_instance_layout()?;

        let gfx = Gfx::new(hwnd, width, height)?;
        let image_marks: Vec<(usize, usize, u64)> = Vec::new();
        // 字号是全局的（不支持富文本）：cell 尺寸由字号推出，见 cell_metrics_for。
        let (cell_w, cell_h) = crate::backend::font::cell_metrics_for(font.size());
        let font_context = crate::backend::font::new_font_context()?;
        #[cfg(feature = "shaping")]
        let (text, engine_name, shaping_status) = {
            let created = create_shaping_engine(font, cell_w, cell_h, &font_context, true)?;
            (created.engine, created.status.name(), created.status)
        };
        #[cfg(not(feature = "shaping"))]
        let (text, engine_name) = {
            // 字形引擎选择：`Y901_FONT=self` 用自研，否则 DirectWrite（默认）。
            // 失败就**自动回退**到 DirectWrite，绝不让应用起不来。
            let want_self = std::env::var("Y901_FONT")
                .map(|v| v == "self")
                .unwrap_or(false);
            let (text, engine_name): (Box<dyn crate::backend::font::FontEngine>, &str) =
                if want_self {
                    match crate::backend::font::build_self_font_engine(
                        &font_context,
                        font.family(),
                        font.size(),
                        Size::new(cell_w, cell_h),
                        true,
                    ) {
                        Ok(built) => {
                            eprintln!(
                                "[y901] 字形引擎：自研 MyFontEngine（ttf-parser + CPU 光栅化），\
                                 来源 {}，回退面 {}",
                                built.source.name(),
                                built.engine.fallback_count()
                            );
                            (Box::new(built.engine), "self")
                        }
                        Err(err) => {
                            eprintln!("[y901] 自研引擎初始化失败（{err}），回退 DirectWrite");
                            (
                                Box::new(TextEngine::new(
                                    font.family(),
                                    font.size(),
                                    cell_w,
                                    cell_h,
                                )?),
                                "legacy",
                            )
                        }
                    }
                } else {
                    (
                        Box::new(TextEngine::new(font.family(), font.size(), cell_w, cell_h)?),
                        "legacy",
                    )
                };
            (text, engine_name)
        };
        let mut text = text;
        text.rebind_font_context(font_context.identity())
            .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
        eprintln!(
            "[y901] backend ready: engine={engine_name} ascent={:.2} atlas={}",
            text.ascent(),
            text.atlas_size()
        );

        let mut backend = Self {
            #[cfg(test)]
            present_sync_log: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            gfx,
            image_marks,
            #[cfg(feature = "shaping")]
            shaped_layouts: ShapedLayoutCache::new(),
            #[cfg(feature = "shaping")]
            shaping_status,
            batches: Vec::new(),
            layers: Vec::new(),
            layer_composites: Vec::new(),
            layer_stack: Vec::new(),
            suppressed_layers: 0,
            layer_ops: Vec::new(),
            text,
            instances: Vec::with_capacity(4096),
            viewport: Size::new(width as f32, height as f32),
            hwnd,
            size: (width, height),
            last_occluded: false,
            state: y901_render::render_state::RenderState::new(theme),
            cell: Size::new(cell_w, cell_h),
            font_revision: 0,
            font_context,
            dpi_scale: 1.0,
            stats: None,
            acc: BackendAcc::default(),
            stats_frame: 0,
            stats_forced: false,
        };
        let delta = AtlasDelta::commit(backend.text.as_mut());
        let _ = backend.sync_atlas(&delta)?;
        Ok(backend)
    }

    /// 入队一个实例，并在这里统一写入**当前不透明度**到 `params.w`。
    ///
    /// 为何在入队处统一处理：六类构造点各自写一遍容易漏（已有
    /// `stroke_round_rect` 漏 `map_rect` 的教训）；同时避开了 gradient 的
    /// `color_end` 问题——不提前乘 alpha，而在 shader 的**最终输出**上乘一次。
    fn push_instance(&mut self, mut inst: Instance) {
        if self.suppressed_layers > 0 {
            return;
        }
        inst.params[3] = self.state.current_opacity();
        self.instances.push(inst);
    }

    /// 入队一个实例，使用调用方已经取好的当前不透明度。
    ///
    /// 同一次 `draw_text` 内不会 push/pop 不透明度，逐字形重新求积只是重复工作。
    #[inline]
    fn push_instance_with_opacity(&mut self, mut inst: Instance, opacity: f32) {
        if self.suppressed_layers > 0 {
            return;
        }
        inst.params[3] = opacity;
        self.instances.push(inst);
    }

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

    fn push_layer_spec_impl(&mut self, spec: LayerSpec) -> bool {
        let clip_depth = self.state.clips().len();
        let transform_depth = self.state.transforms().len();
        let opacity_depth = self.state.opacity_depth();
        let depth = self.layer_stack.len().min(u16::MAX as usize) as u16;
        let mask_ready = match spec.mask {
            Some(mask) => self
                .gfx
                .image(mask.texture.0)
                .is_some_and(|(_, width, height)| width > 0 && height > 0),
            None => true,
        };
        let viewport = Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h);
        let geometry = if mask_ready && self.layer_stack.len() < MAX_LAYER_DEPTH {
            y901_render::composite::layer_geometry(&spec, viewport, self.state.current_clip())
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

    fn pop_layer_impl(&mut self) {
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

    /// 运行时切换主题：只改字段，**不碰图集**。
    ///
    /// 输入：新主题（`Theme` 是 `Copy`，开销可忽略）。
    /// 返回：`Ok(())`；当前实现不会失败（保留 `Result` 是为了将来"主题影响图集"时
    /// 不改签名）。
    /// 副作用：`theme()` 立即返回新值；**需要调用方触发全量重绘**（颜色变了）——
    /// 后端不认识 `UiTree`，由 runtime 调 `tree.invalidate_all()`。
    ///
    /// 说明：主题只含颜色，不含字形信息，因此**不需要重建图集**。
    /// 设置 **窗口级 DPI 缩放比**（物理 / 逻辑），由 `window.rs` 在窗口创建后调用。
    pub fn set_dpi_scale(&mut self, scale: f32) {
        self.dpi_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        #[cfg(feature = "shaping")]
        self.shaped_layouts.clear();
    }

    /// 切换主题（重建后需重传字形图集与清屏色）。
    pub fn set_theme(&mut self, theme: y901_ui::theme::Theme) -> Result<(), String> {
        self.state.set_theme(theme);
        Ok(())
    }

    /// 运行时切换字体：重建文本引擎，换字体族与字号。
    ///
    /// 输入：新字体配置（`family` + `size`）。
    /// 返回：`Ok(())` = 已切换；`Err(msg)` = 新引擎创建失败。
    /// 副作用（成功时）：`self.text` 换成新引擎（其图集为空、`reset_pending = true`，
    /// 下一帧全量重传）、`self.cell` 更新为新字号推出的尺寸。
    /// **需要调用方**：`tree.invalidate_all()` + `mark_layout_dirty` + 重排
    /// （cell 尺寸变了，所有排版都得重算）。
    ///
    /// **失败时保持旧引擎，不破坏当前渲染状态**——顺序是"先建新的，成功后才换"，
    /// 绝不出现"新引擎建失败但图集已清空"的中间态（那会整屏缺字）。
    #[cfg(not(feature = "shaping"))]
    pub fn set_font(&mut self, font: &y901_runtime::FontConfig) -> Result<(), String> {
        self.set_font_impl(font, true)
    }

    /// DPI/scale 变化触发的字体引擎重建；不递增 `FontContextRevision`。
    #[cfg(not(feature = "shaping"))]
    pub(crate) fn set_font_for_scale(
        &mut self,
        font: &y901_runtime::FontConfig,
    ) -> Result<(), String> {
        self.set_font_impl(font, false)
    }

    #[cfg(not(feature = "shaping"))]
    fn set_font_impl(
        &mut self,
        font: &y901_runtime::FontConfig,
        context_changed: bool,
    ) -> Result<(), String> {
        let (cell_w, cell_h) = crate::backend::font::cell_metrics_for(font.size());
        // 1) 先创建新引擎：这一步失败就直接返回，旧引擎与旧 cell 尺寸原封不动
        let mut text: Box<dyn crate::backend::font::FontEngine> =
            Box::new(TextEngine::new(font.family(), font.size(), cell_w, cell_h)?);
        text.rebind_font_context(self.font_context.identity())
            .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
        // 2) 成功后才替换（新引擎的 reset_pending = true → 图集整张重传）
        self.text = text;
        self.cell = Size::new(cell_w, cell_h);
        self.font_revision = self.font_revision.wrapping_add(1);
        if context_changed {
            self.note_font_content_changed();
        }
        Ok(())
    }

    /// 运行时切换字体（feature `shaping`）。
    ///
    /// 与默认路径一样先建新引擎、成功后再替换。显式 `Y901_FONT=legacy` 可以切换；
    /// 自研引擎创建失败时返回 `Err` 并保留旧引擎，不自动降级到 DirectWrite。
    /// 替换成功后清空 shaped 布局缓存，防止旧字体的光标/推进继续命中。
    #[cfg(feature = "shaping")]
    pub fn set_font(&mut self, font: &y901_runtime::FontConfig) -> Result<(), String> {
        self.set_font_impl(font, true)
    }

    /// DPI/scale 变化触发的字体引擎重建；不递增 `FontContextRevision`。
    #[cfg(feature = "shaping")]
    pub(crate) fn set_font_for_scale(
        &mut self,
        font: &y901_runtime::FontConfig,
    ) -> Result<(), String> {
        self.set_font_impl(font, false)
    }

    #[cfg(feature = "shaping")]
    fn set_font_impl(
        &mut self,
        font: &y901_runtime::FontConfig,
        context_changed: bool,
    ) -> Result<(), String> {
        let (cell_w, cell_h) = crate::backend::font::cell_metrics_for(font.size());
        let revision_before = self.font_context.revision();
        let created =
            create_shaping_engine(font, cell_w, cell_h, &self.font_context, context_changed)?;
        let mut engine = created.engine;
        engine
            .rebind_font_context(self.font_context.identity())
            .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
        self.text = engine;
        self.shaping_status = created.status;
        self.cell = Size::new(cell_w, cell_h);
        self.font_revision = self.font_revision.wrapping_add(1);
        self.shaped_layouts.clear();
        if context_changed && self.font_context.revision() == revision_before {
            self.note_font_content_changed();
        }
        Ok(())
    }

    /// 字体资源集合发生变化时递增上下文 revision。
    ///
    /// revision 空间耗尽时轮换上下文身份，确保旧 generation 永不命中；
    /// 同时保持 legacy `font_revision` 的既有行为。
    fn note_font_content_changed(&mut self) {
        if self.font_context.bump_revision().is_err() {
            self.font_context = FontContext::new().expect("font context identity exhausted");
            if let Err(error) = self.text.rebind_font_context(self.font_context.identity()) {
                eprintln!("[y901] 字体上下文轮换后重绑失败：{error}");
            }
        }
    }

    /// 当前字体上下文（身份、revision 与上下文级策略）。
    pub fn font_context(&self) -> &FontContext {
        &self.font_context
    }

    /// 当前 D3D11 直通路径是否真正启用 shaped 文本。
    ///
    /// 显式 `Y901_FONT=legacy` 返回 `false`；当前引擎可通过
    /// [`Self::shaping_engine_name`] 查看。
    #[cfg(feature = "shaping")]
    pub fn shaping_active(&self) -> bool {
        self.shaping_status.is_active()
    }

    /// 当前 shaped 路径选择的引擎名：`self` / `legacy`。
    #[cfg(feature = "shaping")]
    pub fn shaping_engine_name(&self) -> &'static str {
        self.shaping_status.name()
    }

    /// 每帧开始：清空实例数组，并推进图集帧号（LRU 用）。
    pub fn begin(&mut self) {
        self.instances.clear();
        self.image_marks.clear();
        self.layers.clear();
        self.layer_composites.clear();
        self.layer_stack.clear();
        self.layer_ops.clear();
        self.suppressed_layers = 0;
        // **基座裁剪 = 客户区**：之后所有 fill_rect / 字形都必须落在窗口内。
        // 少了这一层，组件只要把内容画到负坐标（例如终端多算了一行），
        // 就会画到窗口标题栏缝隙里。
        self.state.clear_frame_stacks();
        self.state
            .push_clip(Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h));
        self.text.begin_frame();
    }

    // ---- 分阶段统计（A 阶段；`pub(crate)`，不是公开面）----

    /// 每帧开始：清空累计器；统计开启时复用/新建统计对象，关闭时**清空且不分配**。
    ///
    /// 关闭时只做一次 `Option` 赋值（不读时钟、不分配）；`enabled()` 内部是
    /// `OnceLock`，所以这里每帧的代价是一次原子读 + 一次分支。
    pub(crate) fn stats_begin_frame(&mut self) {
        self.acc = BackendAcc::default();
        if self.stats_forced || y901_runtime::render_stats::enabled() {
            self.stats_frame = self.stats_frame.wrapping_add(1);
            match self.stats.as_mut() {
                // 复用上一帧的对象（零分配），并清掉上一帧的阶段/计数器。
                Some(s) => s.reset_for_next_frame(self.stats_frame),
                None => self.stats = Some(RenderStats::new(self.stats_frame, BackendKind::D3d11)),
            }
        } else {
            // 关闭统计：连对象都不留（`take_render_stats` 因此返回 `None`）。
            self.stats = None;
        }
    }

    /// runtime 调试入口的按需采样覆盖位。
    ///
    /// 只影响当前窗口；不修改 `Y901_RENDER_STATS` 的进程级缓存。
    pub(crate) fn set_stats_forced(&mut self, forced: bool) {
        self.stats_forced = forced;
    }

    /// 打点起点；**统计关闭时返回 `None` 且不读时钟**。
    #[inline]
    pub(crate) fn stats_mark(&self) -> Option<std::time::Instant> {
        if self.stats.is_some() {
            Some(std::time::Instant::now())
        } else {
            None
        }
    }

    /// 记录**单区间**阶段（`render_prepare` / `command_gen`）。
    ///
    /// 只有这两个阶段走单区间；`upload` / `backend_submit` / `present_blocking`
    /// 可能有多段（设备丢失重试），走 [`BackendAcc`] 累计。
    #[inline]
    pub(crate) fn stats_record(&mut self, id: StageId, start: Option<std::time::Instant>) {
        if let (Some(s), Some(t)) = (self.stats.as_mut(), start) {
            s.stages.set(id, t.elapsed());
        }
    }

    /// 记录脏区计数（块数 + 覆盖像素数）。
    #[inline]
    pub(crate) fn stats_dirty(&mut self, rects: u32, pixels: u64) {
        if let Some(s) = self.stats.as_mut() {
            s.counters.dirty_rect_count = rects;
            s.counters.damaged_pixels = pixels;
        }
    }

    /// 跳过帧（`dirty` 为空）：后端**没有渲染**，但统计对象照常交付。
    ///
    /// `frame_skipped=true` 只表示"后端跳过渲染"；Runtime 侧已测量的阶段
    /// （事件/layout/after_frame/after_present/total_frame）不受影响。
    pub(crate) fn stats_mark_skipped(&mut self) {
        if let Some(s) = self.stats.as_mut() {
            s.counters.frame_skipped = true;
        }
        self.acc = BackendAcc::default();
    }

    /// 帧末：把累计器与计数器写进统计对象，然后**取走**（`take` 语义）。
    ///
    /// 调用点：`D3dBackend::present` 的成功出口。错误出口**不调用**它，
    /// 而是直接丢弃 `stats`（失败帧不交付统计，见 `present` 的注释）。
    fn stats_finish(&mut self, occluded: bool) {
        let Some(mut s) = self.stats.take() else {
            self.acc = BackendAcc::default();
            return;
        };
        self.acc.flush_into(&mut s);
        s.counters.instance_pushed = self.instances.len() as u32;
        if !self.acc.submit.seen() {
            // 本帧没执行过提交（例如整帧被跳过）→ 明确写 0，而不是沿用上一帧的值。
            s.counters.instance_drawn = 0;
        }
        s.counters.occluded = occluded;
        s.counters.frame_skipped = false;
        self.stats = Some(s);
        self.acc = BackendAcc::default();
    }

    /// 取走本帧统计（**取走语义**：第二次调用必为 `None`）。
    pub(crate) fn take_render_stats(&mut self) -> Option<RenderStats> {
        self.stats.take()
    }

    /// 把已经提交的图集增量同步到 GPU。
    ///
    /// **本函数不得再调用 `FontEngine::take_dirty()`**：脏区只允许由
    /// [`AtlasDelta::commit`] 消耗一次，否则 `RecordingBackend` 与 D3D11
    /// 会观察不到同一份更新。
    ///
    /// # Safety
    ///
    /// `self` 必须是**本线程且已初始化**的后端；图集、字形引擎与 D3D 设备已就绪。
    /// 违反后果：设备未就绪时会向空指针上传像素（崩溃点在驱动层）；
    /// 跨线程调用会让图集与上传命令交错，字形出现随机块状污点。
    ///
    /// 返回本帧**实际上传的字节数**（`None` = 没有需要上传的内容）。
    ///
    /// 为什么要返回字节数而不是 `()`：统计里 `atlas_upload_bytes` 是计数器，
    /// 而"是否执行过 upload 阶段"也由它判定 —— `None` 表示阶段未执行，
    /// 不能靠"耗时 > 0"去猜（那会把极快上传误判成没执行）。
    unsafe fn sync_atlas(&mut self, delta: &AtlasDelta) -> Result<Option<u64>, String> {
        let provider_size = self.text.atlas_size();
        if delta.size != provider_size {
            return Err(format!(
                "图集尺寸不一致：Frame 声明 {}，字体引擎为 {provider_size}",
                delta.size
            ));
        }
        let Some(plan) = plan_atlas_upload(delta)? else {
            return Ok(None);
        };
        let size = delta.size as u64;
        let bytes: u64 = if plan.full {
            // 整张重传：`size × size` 像素 × 4 字节
            size * size * 4
        } else {
            plan.rects
                .iter()
                .map(|(_, _, width, height)| *width as u64 * *height as u64 * 4)
                .sum()
        };
        self.gfx
            .update_atlas(self.text.atlas(), delta.size, plan.full, &plan.rects)
            .map(|()| Some(bytes))
    }

    /// 回读后备缓冲（BGRA）：供快照 / 像素数学验证使用。
    ///
    /// # Safety
    ///
    /// 必须在拥有窗口的线程上调用，且已完成至少一次 present。
    pub unsafe fn read_back_pixels(&self) -> Option<(Vec<u8>, u32, u32)> {
        self.gfx.read_back_pixels()
    }

    /// 请求在下一帧 present 之前快照（回读像素）。
    pub fn request_snapshot(&mut self) {
        self.gfx.request_snapshot();
    }

    /// 取走上次快照。
    pub fn take_snapshot(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gfx.take_snapshot()
    }

    /// 设置本帧脏区（`None` = 整窗）。由 `Window::render` 在 `tree.render` 之前算好。
    ///
    /// 输入：`rect = (left, top, right, bottom)` 像素坐标；`None` 表示整窗重绘。
    /// 副作用：下一帧只清/画这块区域（scissor）。脏区为空时调用方应传 `None`。
    ///
    /// 安全默认：局部帧逐脏区 scissor 提交，不要求实例预裁剪。
    pub fn set_dirty_bounds(&mut self, rects: Option<Vec<(i32, i32, i32, i32)>>) {
        self.gfx.set_dirty_bounds(rects);
    }

    /// 设置局部帧脏区，并声明实例流已按脏区预裁剪。
    ///
    /// 只有 `UiTree::render` 这类确实为每块脏区 `push_clip` 的调用方才可用；
    /// 后端会清各脏区后合并为一次实例流提交。未预裁剪的实例会画到脏区外。
    pub fn set_dirty_bounds_preclipped(&mut self, rects: Option<Vec<(i32, i32, i32, i32)>>) {
        self.gfx.set_dirty_bounds_preclipped(rects);
    }

    /// 提交一帧。返回是否需要继续重绘。
    ///
    /// # Safety
    ///
    /// 调用者必须保证：
    /// - `hwnd` 仍是创建本后端时使用的窗口，且尚未销毁；
    /// - `width`、`height` 是**当前**客户区尺寸（不一致会走重建路径）；
    /// - 同线程调用。
    ///
    /// 违反会导致：重建路径用悬垂 HWND 创建交换链（未定义行为），
    /// 或尺寸反复不一致造成资源重建风暴。
    ///
    /// 返回：
    /// - `Ok(true)`  —— 成功上屏，**未被遮挡**；
    /// - `Ok(false)` —— 成功上屏，**被遮挡**（`DXGI_STATUS_OCCLUDED`）；
    /// - `Err(e)`    —— **上屏失败**（首次建设备失败 / 设备丢失后重建失败 / `Present` 返回错误）。
    ///
    /// 旧签名返 `bool`，**失败与"被遮挡"同为 `false`** —— 上层无法区分「屏幕没变」与「渲染已坏」。
    pub unsafe fn present(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
        sync_interval: u32,
    ) -> Result<bool, String> {
        // SAFETY: 调用方已承诺窗口/线程/尺寸前提；这里不额外解引用句柄。
        unsafe { self.present_with_delta(hwnd, width, height, sync_interval, None) }
    }

    /// `present` 的内部入口；`delta = None` 表示由本后端提交字体引擎脏区。
    unsafe fn present_with_delta(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
        sync_interval: u32,
        delta: Option<&AtlasDelta>,
    ) -> Result<bool, String> {
        // **测试开关**：强制 present 失败，用于验证 `render_inner` 的 `present?` 传播路径
        // （设备丢失 / 交换链失效的真实场景无法在测试中构造）。
        //
        // 位置：**在任何 unsafe 操作之前** —— 这样开关生效时
        // 不会触碰任何未定义行为前提（本函数是 `unsafe fn`，但开关本身不需要 unsafe）。
        // 与 `Y901_SIMULATE_RENDER_FAIL` 同构，`OnceLock` 缓存（零热路径成本）。
        static SIMULATE_PRESENT_FAIL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *SIMULATE_PRESENT_FAIL
            .get_or_init(|| std::env::var_os("Y901_SIMULATE_PRESENT_FAIL").is_some())
        {
            // 失败帧不交付统计：**丢弃残留**，避免下一次 `take_render_stats`
            // 读到"有 Submit 但没有 Present/上屏状态"的半帧数据。
            self.stats = None;
            return Err("模拟 present 失败（Y901_SIMULATE_PRESENT_FAIL）".to_string());
        }

        if self.gfx.needs_rebuild() {
            if let Err(err) = self.gfx.rebuild(hwnd, width, height) {
                // **首次建设备失败就是真失败**：没有后备路径，上层必须知道。
                self.stats = None;
                return Err(format!("初始化 D3D11 设备失败：{err}"));
            }
            self.size = (width, height);
            self.viewport = Size::new(width as f32, height as f32);
        }

        // ---- ① 图集提交 + 上传（`Some(bytes)` 才表示本阶段真的执行了）----
        //
        // 原生窗口路径由本后端持有字体引擎，因此在这里调用唯一的 commit 入口；
        // `RenderBackend::present(frame)` 则直接使用 Frame 里已经提交的增量，
        // 两条路径共用 `sync_atlas` / `plan_atlas_upload`，不会再各取一次脏区。
        let committed;
        let delta = match delta {
            Some(delta) => delta,
            None => {
                committed = AtlasDelta::commit(self.text.as_mut());
                &committed
            }
        };
        let t_upload = self.stats_mark();
        match self.sync_atlas(delta) {
            Ok(Some(bytes)) => {
                if let Some(t) = t_upload {
                    self.acc.upload.add(t.elapsed());
                }
                self.acc.atlas_bytes += bytes;
            }
            // `None` = 本帧没有需要上传的内容 → `upload` 阶段保持未测量（不写 0）。
            Ok(None) => {}
            Err(err) => {
                // trait 契约把"图集未同步"列为 present 失败；不能只打日志后继续采样脏纹理。
                self.stats = None;
                return Err(format!("图集同步失败：{err}"));
            }
        }

        // sync_interval = 0：不阻塞在 vsync 上。
        // 我们是按需重绘（invalidate 驱动），不需要垂直同步；
        // 用 1 时窗口被遮挡会让 Present 永久阻塞，把消息循环卡死。
        // 帧末把"图片区间"与"图集区间"交替排开。
        // 没有图片时 `batches` 为空 → `render_batched` 退化为单次 draw，与改动前一致。
        // ---- ② 批次规划（CPU；并入 `backend_submit`）----
        let t_build = self.stats_mark();
        let batch_count = self.build_batches();
        if let Some(t) = t_build {
            self.acc.submit.add(t.elapsed());
        }
        self.acc.batch_count = Some(batch_count as u32);
        #[cfg(test)]
        self.present_sync_log.lock().unwrap().push(sync_interval);
        // `render_batched` 内部自己记 submit 段（到 present 之前）与 present 段，
        // 并回填 `drawn`（受 `INSTANCE_CAPACITY` 截断后的实际实例数）。
        // 借用技巧：`acc` 只借 `self.acc`、`render_batched` 只借 `self.gfx` 与
        // `self.instances` —— 三个**不同字段**，因此可以同时存在。
        // 首次 Present 若设备丢失，这次 attempt 的 GPU 查询结果会被淘汰；
        // 先保存只含 GPU 字段的基线，重建后重试只交付最后一次尝试。
        let gpu_attempt = self.acc.snapshot_gpu_attempt();
        let acc = if self.stats.is_some() {
            Some(&mut self.acc)
        } else {
            None
        };
        let mut hr = self.gfx.render_batched_layered_timed(
            &self.instances,
            &self.batches,
            &self.layer_ops,
            sync_interval,
            acc,
        );

        if Gfx::device_lost(hr) {
            // 被淘汰 attempt 的 GPU 时长/失败状态不得进入最终帧；upload /
            // submit / present 等跨尝试累计保持不变。
            self.acc.rollback_gpu_attempt(gpu_attempt);
            eprintln!("[y901] device lost: 0x{:08X}, rebuilding", hr as u32);
            // 设备重建计入 `backend_submit`（它在两次提交之间，属提交侧准备）。
            let t_rebuild = self.stats_mark();
            if let Err(err) = self.gfx.rebuild(hwnd, width, height) {
                // 设备丢失 + 重建失败 = 这个窗口已无法渲染：**丢弃残留统计**再上报。
                self.stats = None;
                return Err(format!("设备丢失后重建失败：{err}"));
            }
            if let Some(t) = t_rebuild {
                self.acc.submit.add(t.elapsed());
            }
            // 设备重建后纹理是空的：全量重传（**计入 upload 的第二段**）
            let t_reupload = self.stats_mark();
            match self
                .gfx
                .update_atlas(self.text.atlas(), self.text.atlas_size(), true, &[])
            {
                Ok(()) => {
                    if let Some(t) = t_reupload {
                        self.acc.upload.add(t.elapsed());
                    }
                    let size = self.text.atlas_size() as u64;
                    self.acc.atlas_bytes += size * size * 4;
                }
                Err(err) => {
                    // 重建后图集没重传成功就不能继续渲染：否则只能采到空纹理或
                    // 在后续路径得到不说明原因的通用失败。
                    self.stats = None;
                    return Err(format!("设备重建后图集重传失败：{err}"));
                }
            }
            let acc = if self.stats.is_some() {
                Some(&mut self.acc)
            } else {
                None
            };
            hr = self.gfx.render_batched_layered_timed(
                &self.instances,
                &self.batches,
                &self.layer_ops,
                sync_interval,
                acc,
            );
        }

        if hr < 0 {
            // 设备丢失已在上面尝试重建；能到这里说明重建后仍失败。
            self.stats = None;
            return Err(format!("D3D 渲染/上屏失败：0x{:08X}", hr as u32));
        }
        // `Ok(visible)`：`true` = 已上屏且未被遮挡；`false` = 已上屏但被遮挡（DXGI_STATUS_OCCLUDED）。
        let visible = !Gfx::is_occluded(hr);
        // ---- ③ 帧末收口（累计器 → RenderStats → take）----
        self.stats_finish(!visible);
        Ok(visible)
    }

    /// 返回至今为止记录的 `sync_interval` 序列（仅测试构建）。
    #[cfg(test)]
    pub fn take_present_sync_log(&self) -> Vec<u32> {
        self.present_sync_log.lock().unwrap().clone()
    }

    /// 尝试同步交换链尺寸。
    ///
    /// 返回三态：
    /// - `Ok(false)`：目标尺寸与当前一致；
    /// - `Ok(true)`：交换链与自持 RT 已重建（调用方必须整窗重绘）；
    /// - `Err`：重建失败，本对象仍保留旧的 `size` / `viewport`，可再次重试。
    ///
    /// # Safety
    ///
    /// 只能在拥有该窗口的 GUI 线程调用；`width`/`height` 必须大于 0。
    pub unsafe fn try_resize(&mut self, width: u32, height: u32) -> Result<bool, String> {
        if width == 0 || height == 0 {
            return Err(format!(
                "交换链 resize 尺寸必须大于 0，收到 {width}x{height}"
            ));
        }
        // 同尺寸也要先确认核心资源完整；上一次重建在 atlas 阶段失败时，
        // `Gfx::resize` 的“尺寸没变”不能掩盖坏状态。
        if self.gfx.needs_rebuild() {
            self.rebuild_gfx_resources(width, height)?;
            return Ok(true);
        }
        let rebuilt = match self.gfx.resize_typed(width, height) {
            Ok(rebuilt) => rebuilt,
            Err(err) if err.is_device_lost() || err.needs_rebuild() => {
                eprintln!("[y901] resize 检测到设备丢失/资源不完整：{err}，开始整套重建");
                self.rebuild_gfx_resources(width, height)?;
                return Ok(true);
            }
            Err(err) => return Err(format!("交换链 resize 失败：{err}")),
        };
        let metadata_changed = self.size != (width, height);
        if rebuilt || metadata_changed {
            self.viewport = Size::new(width as f32, height as f32);
            self.size = (width, height);
        }
        // Gfx 已确认目标尺寸时，即使交换链无需重建，也要把可能漂移的元数据
        // 同步回来，并要求调用方重绘一次。
        Ok(rebuilt || metadata_changed)
    }

    /// 整套重建并发布新的尺寸/图集。失败时保留旧元数据，调用方继续持有 pending。
    unsafe fn rebuild_gfx_resources(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.gfx.rebuild(self.hwnd, width, height)?;
        self.gfx
            .update_atlas(self.text.atlas(), self.text.atlas_size(), true, &[])?;
        let _ = self.text.take_dirty();
        self.size = (width, height);
        self.viewport = Size::new(width as f32, height as f32);
        Ok(())
    }

    /// 旧 bool 兼容入口，仅供仍以 `bool` 判断的调用点使用。
    ///
    /// 新代码应使用 [`Self::try_resize`]；窗口主路径必须能看到 `Err`，不能再
    /// 把“重建失败”和“尺寸未变”压成同一个 `false`。
    #[doc(hidden)]
    pub unsafe fn resize(&mut self, width: u32, height: u32) -> bool {
        match self.try_resize(width, height) {
            Ok(rebuilt) => rebuilt,
            Err(err) => {
                eprintln!("[y901] swapchain resize failed: {err}");
                false
            }
        }
    }

    /// 当前帧的实例数（诊断用）。
    // 诊断 API：`instance_count()`：诊断，测试断言提交实例数
    // 归类：诊断 API —— `instance_count` 供 Y901_PROFILE 输出单帧实例数
    #[allow(dead_code)] // 诊断接口，主循环不调用
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    // 诊断 API：`live_objects()`：COM 泄漏诊断，测试断言"用完全部释放"
    // 归类：诊断 API —— 与 d3d11::live_objects 同义，供外部泄漏检查
    #[allow(dead_code)] // 诊断接口，主循环不调用
    /// 当前存活的 COM 对象计数（只增不减说明有泄漏）。测试用它断言"用完全部释放"，比肉眼看画面可靠。
    pub fn live_objects() -> isize {
        Gfx::live_objects()
    }

    fn clip_device_rect(&self, rect: Rect) -> Option<Rect> {
        let rect = finite_rect(rect)?;
        let viewport = Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h);
        let mut effective = rect.intersect(viewport);
        if let Some(clip) = self.state.current_clip() {
            effective = effective.intersect(clip);
        }
        (!effective.is_empty()).then_some(effective)
    }

    fn push_round_rect_device(&mut self, rect: Rect, color: Color, radius: f32) {
        let rect = finite_rect(rect).unwrap_or(Rect::ZERO);
        let Some(r) = self.clip_device_rect(rect) else {
            return;
        };
        let radius = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if radius <= 0.5 {
            self.push_instance(Instance::solid(
                [r.x, r.y],
                [r.w, r.h],
                [0.0, 0.0, 0.0, 0.0],
                [color.r, color.g, color.b, color.a],
            ));
            return;
        }
        self.push_instance(Instance::round_rect_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [color.r, color.g, color.b, color.a],
            radius,
        ));
    }

    fn clip_of(&self, rect: Rect) -> Option<Rect> {
        let rect = finite_rect(rect)?;
        match self.state.current_clip() {
            Some(clip) => {
                let r = rect.intersect(clip);
                if r.is_empty() {
                    None
                } else {
                    Some(r)
                }
            }
            None => Some(rect),
        }
    }

    /// shaped 字形必须有明确裁剪才能重映射 UV。正常 Window 路径由 `begin()`
    /// 压入客户区；直接使用公开后端的调用方若尚未压栈，则回退到视口，
    /// 不能像旧路径那样静默丢字。
    #[cfg(feature = "shaping")]
    fn shaped_glyph_clip(&self) -> Rect {
        self.state
            .current_clip()
            .unwrap_or_else(|| Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h))
    }

    /// 把字形推进实例列表。
    ///
    /// `span` 来自通用显示宽度契约（`y901_core::char_width`）：ASCII=1，CJK=2。
    /// **不是**字形 advance，而是"这个字形应占几格"。
    /// 居中补偿 `offset_x = (span*CELL_W - advance)/2`：字体 advance 与格宽
    /// 不精确相等时（跨平台常见），字形仍落在格子中央而不是贴左。
    /// 把屏幕坐标过一遍变换栈。
    ///
    /// **栈为空时直接返回原值**，不做任何浮点运算——
    /// `* 1.0` 或 `+ 0.0` 足以让像素哈希漂移，而哈希门禁会把它判成渲染回归。
    fn map_pos(&self, p: y901_ui::Pos) -> y901_ui::Pos {
        if self.state.transforms_empty() {
            return p;
        }
        let mut x = p.x;
        let mut y = p.y;
        for (o, s) in self.state.transforms().iter().rev() {
            x = o.x + (x - o.x) * s;
            y = o.y + (y - o.y) * s;
        }
        y901_ui::Pos::new(x, y)
    }

    /// 把尺寸过一遍变换栈（只乘缩放，不加平移）。栈为空时直接返回。
    fn map_size(&self, sz: y901_ui::Size) -> y901_ui::Size {
        if self.state.transforms_empty() {
            return sz;
        }
        let k = self.current_scale();
        y901_ui::Size::new(sz.w * k, sz.h * k)
    }

    /// 把一个矩形过一遍变换栈。栈为空时**逐位原样返回**。
    fn map_rect(&self, r: Rect) -> Rect {
        if self.state.transforms_empty() {
            return r;
        }
        let o = self.map_pos(y901_ui::Pos::new(r.x, r.y));
        let sz = self.map_size(y901_ui::Size::new(r.w, r.h));
        Rect::new(o.x, o.y, sz.w, sz.h)
    }

    /// 当前缩放乘积（栈为空时恒为 1.0）。
    fn current_scale(&self) -> f32 {
        self.state.current_scale()
    }

    /// **按字号绘制文本**（per-text 字号，与 soft 的 `draw_text_sized` 同构）。
    ///
    /// `px_final = px * current_scale()`；cell 用 `cell_metrics_for(px_final)`（与度量同源）；
    /// 字形用 `glyph_at_size(ch, px_final)` 并 **1:1 绘制**（不走 mip 选级，避免双重缩放）。
    fn draw_text_sized(&mut self, origin: Pos, text: &str, style: &TextStyle, px: f32) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(width) = self.draw_text_shaped(origin, text, style, Some(px)) {
            return width;
        }
        // 后续布局全部在设备空间完成；尺寸/字形已按 `current_scale()` 换算。
        // 这里必须只映射一次，不能把设备坐标再交给 `fill_rect`/`map_pos`。
        let origin = self.map_pos(origin);
        // **DPI × 变换缩放**（两个不同来源，不重复）。
        let px_final = y901_render::physical_text_px(
            Some(px),
            self.text.size_px(),
            self.dpi_scale,
            self.current_scale(),
        );
        let (cell_w, cell_h) = y901_render::cell_metrics_for(px_final);
        let ascent = y901_render::ascent_at_size(self.text.ascent(), self.text.size_px(), px_final);
        let visible_end = text.trim_end().len();

        let mut pen_x = origin.x;
        let start = pen_x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            // 格数的**唯一来源**是 `y901_core::char_width`（经 `cell_span`），
            // **不做二次加工**；`span = 0` 时仍绘制字形、推进 0。
            let span = self.text.cell_span(ch) as f32;
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, span * cell_w, cell_h), style.bg);
            }
            if ch != ' ' {
                self.push_glyph_sized(
                    pen_x, origin.y, span, ch, style.fg, style.bold, px_final, ascent, cell_w,
                );
            }
            if style.underline && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + cell_h - 2.0, span * cell_w, 1.0),
                    style.fg,
                );
            }
            if style.strike_through && visible {
                self.fill_rect_device(
                    Rect::new(
                        pen_x,
                        origin.y + y901_render::strike_through_y(cell_h),
                        span * cell_w,
                        1.0,
                    ),
                    style.fg,
                );
            }
            pen_x += span * cell_w;
        }
        pen_x - start
    }

    /// shaped 绘制：同一行只 shape 一次，所有字形按最终物理字号取图集位图。
    ///
    /// 屏幕坐标在入口统一映射一次；layout 里的 `x/y` 已经按
    /// `px_final = base × DPI × transform_scale` 计算，不能再走
    /// `push_glyph_sized` 的二次数值变换。最终仍通过 `push_instance` 入队，
    /// 因而裁剪、不透明度、粗体和变换语义与旧路径共用同一条提交管线。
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
        if direction == TextDirection::Auto && !y901_render::text::needs_shaping(text) {
            return None;
        }
        let strict = self.text.font_context_identity().is_some();
        let scale = self.current_scale();
        let px_final = shaped_px(self.text.as_ref(), style_px, self.dpi_scale, scale);
        let layout = match self.shaped_layouts.get_or_build_directional(
            self.text.as_ref(),
            text,
            px_final,
            direction,
            self.font_context.generation(),
        ) {
            Some(layout) => layout,
            None if strict => return Some(0.0),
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
        let strict = self.text.font_context_identity().is_some();
        let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) else {
            return strict.then_some(0.0);
        };
        let scale = self.current_scale();
        let px_final = shaped_px(self.text.as_ref(), style.size, self.dpi_scale, scale);
        if let Some(layout) = self.shaped_layouts.get_or_build_with_runs(
            self.text.as_ref(),
            text,
            px_final,
            &shaping_runs,
            self.font_context.generation(),
        ) {
            return Some(self.paint_shaped_layout(origin, text, style, px_final, &layout));
        }
        if strict && runs_cover_text_exactly(text, runs) {
            return Some(0.0);
        }
        None
    }

    #[cfg(feature = "shaping")]
    fn draw_shaped_text_styled(&mut self, draw: StyledShapedDraw<'_>) -> Option<f32> {
        let StyledShapedDraw {
            origin,
            text,
            style,
            typography,
            direction,
            runs,
            baseline_offset,
        } = draw;
        if !self.text.styled_font_selection_supported() {
            return None;
        }
        if text.is_empty() {
            return Some(0.0);
        }
        let request = styled_font_request(typography);
        let px_final = y901_render::physical_text_px(
            typography.size(),
            self.text.size_px(),
            self.dpi_scale,
            self.current_scale(),
        );
        let layout = match runs {
            Some(runs) => {
                let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) else {
                    return Some(0.0);
                };
                let Some(layout) = self.shaped_layouts.get_or_build_with_runs_styled(
                    self.text.as_ref(),
                    text,
                    px_final,
                    &shaping_runs,
                    self.font_context.generation(),
                    &request,
                ) else {
                    return Some(0.0);
                };
                layout
            }
            None => {
                let Some(layout) = self.shaped_layouts.get_or_build_directional_styled(
                    self.text.as_ref(),
                    text,
                    px_final,
                    direction,
                    self.font_context.generation(),
                    &request,
                ) else {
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
    fn paint_shaped_layout(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        px_final: f32,
        layout: &CachedShapedLayout,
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
        layout: &CachedShapedLayout,
        request: Option<&FontSelectionRequest>,
        baseline_offset: Option<f32>,
    ) -> f32 {
        let mapped = self.map_pos(origin);
        let (cell_w, cell_h) = y901_render::cell_metrics_for(px_final);
        let ascent = baseline_offset
            .filter(|offset| offset.is_finite())
            .map(|offset| (offset * self.current_scale()).max(0.0))
            .or_else(|| {
                request.and_then(|request| {
                    self.text
                        .primary_font_metrics_styled(request, px_final)
                        .map(|metrics| metrics.ascent())
                })
            })
            .unwrap_or_else(|| {
                y901_render::ascent_at_size(self.text.ascent(), self.text.size_px(), px_final)
            });
        let width = layout.layout.width;
        let box_w = width.max(cell_w);

        if style.bg.a > 0.0 {
            self.fill_rect_device(Rect::new(mapped.x, mapped.y, box_w, cell_h), style.bg);
        }
        if style.underline {
            let decoration_w = layout.layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(mapped.x, mapped.y + cell_h - 2.0, decoration_w, 1.0),
                    style.fg,
                );
            }
        }
        if style.strike_through {
            let decoration_w = layout.layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(
                        mapped.x,
                        mapped.y + y901_render::strike_through_y(cell_h),
                        decoration_w,
                        1.0,
                    ),
                    style.fg,
                );
            }
        }

        for glyph in &layout.layout.glyphs {
            self.push_shaped_glyph_device(
                mapped.x + glyph.x,
                mapped.y + glyph.y,
                y901_render::text::GlyphKey::new(glyph.face, glyph.glyph),
                style.fg,
                style.bold,
                px_final,
                ascent,
                request,
            );
        }
        width
    }

    /// 以**设备坐标**提交纯色矩形（调用方已完成变换映射）。
    fn fill_rect_device(&mut self, rect: Rect, color: Color) {
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::solid(
            [r.x, r.y],
            [r.w, r.h],
            [0.0, 0.0, 0.0, 0.0],
            [color.r, color.g, color.b, color.a],
        ));
    }

    /// 以**设备坐标**提交一个 shaped 字形。
    ///
    /// 与 `push_glyph_sized` 的差别只有两点：字形用 `GlyphKey` 查（连字/上下文
    /// 字形不能退回 cmap），水平位置来自 shaping 结果而不是格宽居中补偿。
    #[cfg(feature = "shaping")]
    #[allow(clippy::too_many_arguments)]
    fn push_shaped_glyph_device(
        &mut self,
        x: f32,
        y: f32,
        key: y901_render::text::GlyphKey,
        color: Color,
        bold: bool,
        px: f32,
        ascent: f32,
        request: Option<&FontSelectionRequest>,
    ) {
        let atlas_size = self.text.atlas_size() as f32;
        let glyph = match request {
            Some(request) => self.text.glyph_keyed_at_styled(request, key, 0, px),
            None => self.text.glyph_keyed_at(key, 0, px),
        };
        let picked = match glyph {
            Some(g) if g.width > 0 && g.height > 0 => Some((
                g.width,
                g.height,
                g.bearing_x,
                g.bearing_y,
                g.atlas_x,
                g.atlas_y,
            )),
            _ => None,
        };
        let Some((gw, gh, gbx, gby, gax, gay)) = picked else {
            return;
        };

        let top = glyph_top(y, ascent, gby as f32, gh as f32);
        let pos = snap_glyph_pos(Pos::new(x + gbx as f32, top));
        let size = [gw as f32, gh as f32];
        let uv = [
            gax as f32 / atlas_size,
            gay as f32 / atlas_size,
            (gax + gw) as f32 / atlas_size,
            (gay + gh) as f32 / atlas_size,
        ];
        let rgba = [color.r, color.g, color.b, color.a];

        let clip = self.shaped_glyph_clip();
        let Some(quad) = clip_quad(pos, size, uv, clip) else {
            return;
        };
        self.push_instance(Instance {
            pos: [quad.pos.x, quad.pos.y],
            size: quad.size,
            uv_rect: quad.uv,
            color: rgba,
            ..Default::default()
        });
        if bold {
            // 粗体第二遍也必须重新裁剪：用已裁剪 quad 的 x+1 会越过脏区右边界。
            let bold_pos = Pos::new(pos.x + 1.0, pos.y);
            if let Some(bold_quad) = clip_quad(bold_pos, size, uv, clip) {
                self.push_instance(Instance {
                    pos: [bold_quad.pos.x, bold_quad.pos.y],
                    size: bold_quad.size,
                    uv_rect: bold_quad.uv,
                    color: rgba,
                    ..Default::default()
                });
            }
        }
    }

    /// 按字号推入一个字形四边形（1:1，不做 mip 缩放）。
    ///
    /// 入参全是**设备坐标**；调用方已完成唯一一次变换映射。
    ///
    /// 为何不改 `push_glyph` 加参数：那会让旧路径的每个调用点都要传
    /// `None + ascent + cell_w`，**旧路径变得难以对比 diff**。新增方法让旧路径**一字未动**。
    #[allow(clippy::too_many_arguments)]
    fn push_glyph_sized(
        &mut self,
        x: f32,
        y: f32,
        span: f32,
        ch: char,
        color: Color,
        bold: bool,
        px: f32,
        ascent: f32,
        cell_w: f32,
    ) {
        let atlas_size = self.text.atlas_size() as f32;
        // 先取字形属性，随后取图集尺寸与裁剪。
        let picked = match self.text.glyph_at_size(ch, px) {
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

        let offset_x = glyph_offset(span, cell_w, gadv);
        let top = glyph_top(y, ascent, gby as f32, gh as f32);
        // **整像素吸附**：见 `glyph_top` / `snap_glyph_pos` 的说明。
        let pos = snap_glyph_pos(Pos::new(x + offset_x + gbx as f32, top));
        // **不调 `map_size`**：字号已按 `px * scale` 光栅化，再乘一次就是双重缩放。
        let size = [gw as f32, gh as f32];
        let uv = [
            gax as f32 / atlas_size,
            gay as f32 / atlas_size,
            (gax + gw) as f32 / atlas_size,
            (gay + gh) as f32 / atlas_size,
        ];
        let rgba = [color.r, color.g, color.b, color.a];

        let Some(clip) = self.state.current_clip() else {
            return;
        };
        let Some(quad) = clip_quad(pos, size, uv, clip) else {
            return;
        };
        self.push_instance(Instance {
            pos: [quad.pos.x, quad.pos.y],
            size: quad.size,
            uv_rect: quad.uv,
            color: rgba,
            ..Default::default()
        });
        if bold {
            // 与 shaped 路径同一契约：粗体第二遍也必须落在脏区内。
            let bold_pos = Pos::new(pos.x + 1.0, pos.y);
            if let Some(bold_quad) = clip_quad(bold_pos, size, uv, clip) {
                self.push_instance(Instance {
                    pos: [bold_quad.pos.x, bold_quad.pos.y],
                    size: bold_quad.size,
                    uv_rect: bold_quad.uv,
                    color: rgba,
                    ..Default::default()
                });
            }
        }
    }

    fn push_glyph(&mut self, x: f32, y: f32, span: f32, ch: char, run: &GlyphRunState) {
        // 先按**当前缩放**选一级字形；`scale >= 1` 时这个调用就是 L0（不生成 mip）。
        // 用 `ScaledGlyph` 而不是 `GlyphInfo`：它带着"实际用的级 + 该级的图集矩形 + 该级自己的 bearing"。
        let scale = run.scale;
        let Some(sel) = self.text.glyph_at_scale(ch, scale) else {
            return;
        };
        if sel.w == 0 || sel.h == 0 {
            return;
        }

        // **在"映射后的屏幕空间"里算出矩形**（与 `soft.rs` 同构）。
        //
        // 为什么不能像旧版那样"未缩放空间算完再整体映射一次"：
        // 基线里既有 `ascent`（要 ×k）又有**字形高度**（也要 ×k），
        // 两者在未缩放空间相加后再乘 k，与"先各自乘 k 再相加"差一个
        // `(k-1) * (ascent - height)` —— 缩小时这会让基线整体偏上/偏下，
        // 与 CPU 后端对不上（`backend_parity` 在 0.3 缩放下抓到的正是这个）。
        //
        // **mip 级的 bearing 是该级自己的像素量纲**（每级独立重新光栅化），
        // 先乘 `h / slot.height`（≈ 2^level）换回 L0，再乘 k 到屏幕。
        let k = scale.max(1e-6);
        let offset_x = glyph_offset(span, self.cell.w, sel.advance);
        let slot_h = sel.slot.height.max(1) as f32;
        let level_k = sel.h as f32 / slot_h;
        let bear_x_l0 = sel.slot.bearing_x * level_k;
        let bear_y_l0 = sel.slot.bearing_y * level_k;

        let origin = self.map_pos(Pos::new(x, y));
        // 目标尺寸取整；**若该级位图本身就等于目标尺寸，就按 1:1 贴**（避免多余的半像素重采样）。
        let target = [
            (sel.w as f32 * k).round().max(1.0),
            (sel.h as f32 * k).round().max(1.0),
        ];
        let slot_size = [sel.slot.width as f32, sel.slot.height as f32];
        let one_to_one = sel.level > 0
            && (slot_size[0] - target[0]).abs() <= 1.0
            && (slot_size[1] - target[1]).abs() <= 1.0;
        let (size, bear_x_final, bear_y_final) = if one_to_one {
            // 1:1：位置用该级自己的 bearing（级内像素），尺寸用位图尺寸
            (slot_size, sel.slot.bearing_x, sel.slot.bearing_y)
        } else {
            (target, bear_x_l0 * k, bear_y_l0 * k)
        };
        // 四边形尺寸取整后，**顶部也要用同一个取整高度**：
        // `glyph_top` 里是 `基线 − bearing − 高度`，若高度用未取整的 3.6
        // 而四边形按 4 行画，就会整体下移半像素，与 CPU 后端差一行。
        let top = glyph_top(origin.y, run.ascent * k, bear_y_final, size[1]);
        // **整像素吸附**：位置与尺寸都吸到整数，避免线性采样在半像素上重采样。
        let pos = snap_glyph_pos(Pos::new(origin.x + (offset_x + bear_x_final) * k, top));
        // UV 指向**所选级**在图集里的矩形
        let uv = [
            sel.slot.atlas_x as f32 / run.atlas_size,
            sel.slot.atlas_y as f32 / run.atlas_size,
            (sel.slot.atlas_x + sel.slot.width) as f32 / run.atlas_size,
            (sel.slot.atlas_y + sel.slot.height) as f32 / run.atlas_size,
        ];
        let rgba = [run.color.r, run.color.g, run.color.b, run.color.a];

        // 字形也要裁剪：`clip_of` 只作用于 fill_rect，字形是带 UV 的矩形，
        // 必须按裁剪框缩放并重映射 UV（否则会画到客户区外，见 §34）。
        let Some(clip) = run.clip else {
            return;
        };
        let Some(quad) = clip_quad(pos, size, uv, clip) else {
            return;
        };

        self.push_instance_with_opacity(
            Instance {
                pos: [quad.pos.x, quad.pos.y],
                size: quad.size,
                uv_rect: quad.uv,
                color: rgba,
                ..Default::default()
            },
            run.opacity,
        );

        // 假粗体：右移 1px 再画一遍（比加载粗体字形便宜，且等宽不变）。
        //
        // 粗体第二遍用"未裁剪位置的右移版本"重新裁剪。若直接用已裁剪 quad
        // 再 +1，会在脏区右边界外多出 1px；单次全流提交时没有逐脏区 scissor
        // 兜底。
        if run.bold {
            let bold_pos = Pos::new(pos.x + 1.0, pos.y);
            if let Some(bold_quad) = clip_quad(bold_pos, size, uv, clip) {
                self.push_instance_with_opacity(
                    Instance {
                        pos: [bold_quad.pos.x, bold_quad.pos.y],
                        size: bold_quad.size,
                        uv_rect: bold_quad.uv,
                        color: rgba,
                        ..Default::default()
                    },
                    run.opacity,
                );
            }
        }
    }
}

/// 一行文本内对所有字形都成立的绘制状态。
///
/// `draw_text` 的循环不会改变这些值；逐字形重新调 trait/栈查询只会重复开销。
/// 坐标仍沿用原来的逐字计算，避免引入任何浮点重排导致像素漂移。
#[derive(Clone, Copy)]
struct GlyphRunState {
    atlas_size: f32,
    ascent: f32,
    scale: f32,
    clip: Option<Rect>,
    opacity: f32,
    color: Color,
    bold: bool,
}

// ---------------------------------------------------------------------------
// RenderBackend：平台无关的渲染契约实现（跨平台 v3 阶段 1 第 2 步）
// ---------------------------------------------------------------------------

/// `GfxInstance` → GPU 顶点结构。
///
/// 两者字段顺序与类型完全一致（48 字节）；`debug_assert` 在开发期兜底，
/// 发布期由 `gfx_instance_layout_matches_d3d_instance` 测试保证。
fn to_gpu_instance(i: &y901_runtime::gfx::GfxInstance) -> Instance {
    debug_assert_eq!(
        std::mem::size_of::<y901_runtime::gfx::GfxInstance>(),
        std::mem::size_of::<Instance>(),
        "GfxInstance 与 GPU Instance 布局不一致"
    );
    Instance {
        pos: i.pos,
        size: i.size,
        uv_rect: i.uv_rect,
        color: i.color,
        color_end: i.color_end,
        gradient: i.gradient,
        params: i.params,
    }
}

#[cfg(test)]
impl D3dBackend {
    /// 测试专用：不创建 HWND/D3D 设备，只构造可供绘制录制使用的后端。
    pub(crate) fn uninitialized_for_test(
        width: u32,
        height: u32,
        text: Box<dyn crate::backend::font::FontEngine>,
        viewport: Size,
        cell: Size,
    ) -> Self {
        Self {
            present_sync_log: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            gfx: crate::backend::d3d11::Gfx::uninitialized_for_test(width, height),
            image_marks: Vec::new(),
            #[cfg(feature = "shaping")]
            shaped_layouts: ShapedLayoutCache::new(),
            #[cfg(feature = "shaping")]
            shaping_status: ShapingEngineStatus::SelfEngine,
            batches: Vec::new(),
            layers: Vec::new(),
            layer_composites: Vec::new(),
            layer_stack: Vec::new(),
            suppressed_layers: 0,
            layer_ops: Vec::new(),
            text,
            instances: Vec::new(),
            viewport,
            hwnd: std::ptr::null_mut(),
            size: (width, height),
            last_occluded: false,
            state: y901_render::render_state::RenderState::new(y901_ui::theme::Theme::DARK),
            cell,
            font_revision: 0,
            font_context: FontContext::new().expect("test font context"),
            dpi_scale: 1.0,
            stats: None,
            acc: BackendAcc::default(),
            stats_frame: 0,
            stats_forced: false,
        }
    }

    /// 测试专用：确认当前 D3D11 设备是否已持有图集纹理。
    pub(crate) fn atlas_uploaded_for_test(&self) -> bool {
        self.gfx.has_atlas()
    }
}

impl y901_runtime::gfx::RenderBackend for D3dBackend {
    /// 只有 Win32 句柄能交给 D3D11；其它平台直接拒绝。
    fn create(
        handle: y901_runtime::gfx::PlatformWindowHandle,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        use y901_runtime::gfx::PlatformWindowHandle;
        let hwnd = match handle {
            PlatformWindowHandle::Win32(ptr) => ptr as HWND,
            PlatformWindowHandle::X11(_)
            | PlatformWindowHandle::Wayland(_)
            | PlatformWindowHandle::Other(_) => {
                return Err("D3dBackend 只支持 Win32 窗口句柄".to_string())
            }
        };
        // SAFETY: 调用方通过 `PlatformWindowHandle::Win32` 承诺句柄有效且同线程。
        // 这里只能用默认主题/字体：`RenderBackend::create` 不接收 `Options`，
        // 需要自定义时走 `D3dBackend::new`（`Window::create` 就是这么做的）。
        unsafe {
            Self::new(
                hwnd,
                width,
                height,
                y901_ui::theme::Theme::DARK,
                &default_font_config(),
            )
        }
    }

    fn rebuild(&mut self, width: u32, height: u32) -> Result<(), String> {
        // SAFETY: hwnd 由 create 时保存，仍然有效（调用方负责窗口生命周期）。
        unsafe { self.rebuild_gfx_resources(width, height) }
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        // SAFETY: 同 rebuild；尺寸来自当前客户区。
        unsafe { self.try_resize(width, height) }.map(|_| ())
    }

    fn present(&mut self, frame: &y901_runtime::gfx::Frame) -> Result<(), String> {
        // 1) 用本帧实例替换内部缓冲（D3D11 的 present 从 self.instances 取数据）
        self.instances.clear();
        self.image_marks.clear();
        self.layers.clear();
        self.layer_composites.clear();
        self.layer_stack.clear();
        self.layer_ops.clear();
        self.suppressed_layers = 0;
        self.instances
            .extend(frame.instances.iter().map(to_gpu_instance));

        // 2) 图集：消费 Frame 中由 `AtlasDelta::commit` 生成的同一份增量。
        //    D3D11 原生窗口路径不经过 Frame，但它同样走 commit + sync_atlas；
        //    两条路径共享归一化与上传计划，不再出现"mock 与 D3D11 看到不同更新"。
        let provider_size = self.text.atlas_size();
        let delta = frame_atlas_delta(frame, provider_size)?;
        //
        // 图集未同步 = 采样空纹理 = 整屏缺字。debug 断言 + release 只警告一次。
        if !self.gfx.has_atlas() && !self.text.atlas().is_empty() {
            debug_assert!(false, "present 时图集未同步（rebuild 后未重传图集）");
            if !ATLAS_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!(
                    "[y901] 严重：present 时图集未同步（rebuild 后未重传？），画面将缺字。\
                     这条日志每个进程只打一次；看到它就说明 rebuild 逻辑有 bug。"
                );
            }
        }
        let (w, h) = self.size;
        // SAFETY: hwnd 与尺寸均由本结构保存，调用方保证窗口存活。
        // 新签名：`Ok(visible)` = 上屏成功（`false` 仅表示被遮挡）；`Err` = 上屏失败。
        let visible =
            unsafe { D3dBackend::present_with_delta(self, self.hwnd, w, h, 1, Some(&delta)) }?;
        // `last_occluded` 语义：**被遮挡**。`visible == false` 即被遮挡。
        self.last_occluded = !visible;
        Ok(())
    }

    fn is_occluded(&self) -> bool {
        self.last_occluded
    }

    fn instance_count(&self) -> usize {
        self.instances.len()
    }
}

impl TextMetrics for D3dBackend {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        // **per-text 字号**：与 `SoftBackend` **同源**（都调 `cell_metrics_for`），
        // `None` 时用引擎默认 cell —— 两后端对同一 `TextStyle` 必须给出同样的度量，
        // 否则 D3D/软渲染两条路径的布局会分叉。
        let cell = match style.size {
            Some(px) if px > 0.0 => {
                // **per-text 字号乘 DPI**（与 soft 同源）
                let (w, h) = y901_render::cell_metrics_for(px * self.dpi_scale);
                y901_ui::Size::new(w, h)
            }
            _ => self.cell,
        };
        #[cfg(feature = "shaping")]
        if let Some(size) = shaped_line_size(
            self.text.as_ref(),
            &self.shaped_layouts,
            text,
            style,
            self.dpi_scale,
            cell.h,
            self.font_context.generation(),
        ) {
            return size;
        }
        #[cfg(feature = "shaping")]
        if shaping_metrics_must_fail_closed(self.text.as_ref(), text) {
            return Size::new(0.0, cell.h);
        }
        let cols: u32 = text.chars().map(|c| self.text.cell_span(c)).sum();
        Size::new(cols as f32 * cell.w, cell.h)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<y901_ui::ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        {
            shaped_line_metrics_for(
                self.text.as_ref(),
                &self.shaped_layouts,
                text,
                style,
                self.dpi_scale,
                self.font_context.generation(),
            )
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
    ) -> Option<y901_ui::ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        {
            shaped_line_metrics_for_directional(
                self.text.as_ref(),
                &self.shaped_layouts,
                text,
                style,
                self.dpi_scale,
                direction,
                self.font_context.generation(),
            )
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style, direction);
            None
        }
    }

    fn shaped_line_full(&self, text: &str, style: &TextStyle) -> Option<y901_ui::ShapedLineLayout> {
        self.shaped_line_full_directional(text, style, TextDirection::Auto)
    }

    fn shaped_line_full_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<y901_ui::ShapedLineLayout> {
        #[cfg(feature = "shaping")]
        {
            shaped_line_full_for_directional(
                self.text.as_ref(),
                &self.shaped_layouts,
                text,
                style,
                self.dpi_scale,
                direction,
                self.font_context.generation(),
            )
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
            shaped_layout_report_for_directional(
                self.text.as_ref(),
                &self.shaped_layouts,
                text,
                style,
                self.dpi_scale,
                direction,
                self.font_context.generation(),
            )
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
    ) -> Option<(y901_ui::ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        #[cfg(feature = "shaping")]
        {
            shaped_line_full_for_runs(
                self.text.as_ref(),
                &self.shaped_layouts,
                text,
                style,
                self.dpi_scale,
                runs,
                self.font_context.generation(),
            )
        }
        #[cfg(not(feature = "shaping"))]
        {
            let _ = (text, style, runs);
            None
        }
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(x) = shaped_caret_x_for(
            self.text.as_ref(),
            &self.shaped_layouts,
            text,
            offset,
            style,
            self.dpi_scale,
            self.font_context.generation(),
        ) {
            return x;
        }
        #[cfg(feature = "shaping")]
        if shaping_metrics_must_fail_closed(self.text.as_ref(), text) {
            return 0.0;
        }
        cell_caret_x(self, text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        #[cfg(feature = "shaping")]
        if let Some(offset) = shaped_caret_offset_for(
            self.text.as_ref(),
            &self.shaped_layouts,
            text,
            x,
            style,
            self.dpi_scale,
            self.font_context.generation(),
        ) {
            return offset;
        }
        #[cfg(feature = "shaping")]
        if shaping_metrics_must_fail_closed(self.text.as_ref(), text) {
            return 0;
        }
        cell_caret_offset(self, text, x, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        match style.size {
            Some(px) if px > 0.0 => y901_render::cell_metrics_for(px * self.dpi_scale).1,
            _ => self.cell.h,
        }
    }

    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        let px =
            y901_render::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0);
        y901_render::ascent_at_size(self.text.ascent(), self.text.size_px(), px)
    }

    /// 墨迹深度 = `(ascent + descent) × 字号比`（见 `TextMetrics::ink_bounds`）。
    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        let px =
            y901_render::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0);
        (
            0.0,
            y901_render::ascent_at_size(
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
        // **窗口级 DPI**（96 = 100%），字段由 `window.rs` 注入。
        //
        // 何以不再用 `GetDpiForSystem`：**实测本机系统 DPI=96 而窗口 DPI=120** ——
        // PMv2 进程下两者可以不同，用系统 DPI 会在这类机器上静默错位。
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
            self.text.font_context_identity().is_some()
        }
        #[cfg(not(feature = "shaping"))]
        {
            false
        }
    }

    fn font_metrics(&self, style: &TextStyle) -> FontMetrics {
        let px =
            y901_render::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0);
        if let Some(metrics) = self.text.primary_font_metrics(px) {
            return metrics;
        }
        let base = self.text.size_px().max(1.0);
        FontMetrics::new(
            y901_render::ascent_at_size(self.text.ascent(), base, px),
            y901_render::ascent_at_size(self.text.descent(), base, px),
            0.0,
            px,
            0,
        )
    }

    fn line_font_metrics(&self, text: &str, style: &TextStyle) -> FontMetrics {
        let px =
            y901_render::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0);
        let primary = self.font_metrics(style);
        y901_render::font::line_font_metrics_for_engine(self.text.as_ref(), text, primary, px)
    }

    fn line_font_metrics_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        let px =
            y901_render::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0);
        let primary = self.font_metrics(style);
        line_font_metrics_directional_for(self.text.as_ref(), text, primary, px, direction)
    }

    fn line_font_metrics_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        let px =
            y901_render::physical_text_px(style.size, self.text.size_px(), self.dpi_scale, 1.0);
        let primary = self.font_metrics(style);
        line_font_metrics_with_runs_for(self.text.as_ref(), text, primary, px, runs)
    }

    fn styled_metrics_supported(&self) -> bool {
        #[cfg(feature = "shaping")]
        {
            self.text.styled_font_selection_supported()
        }
        #[cfg(not(feature = "shaping"))]
        {
            false
        }
    }

    fn measure_text_styled(&self, text: &str, style: &TypographyStyle) -> Size {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            let line_h = styled_cell(style, self.dpi_scale, self.cell).h;
            if text.is_empty() {
                return Size::new(0.0, line_h);
            }
            if let Some(entry) = self.shaped_layouts.get_or_build_directional_styled(
                self.text.as_ref(),
                text,
                px,
                TextDirection::Auto,
                self.font_context.generation(),
                &request,
            ) {
                return Size::new(entry.layout.width, line_h);
            }
            return Size::new(0.0, line_h);
        }
        self.measure_text(text, &typography_legacy_text_style(style))
    }

    fn shaped_line_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
    ) -> Option<y901_ui::ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            if text.is_empty() {
                return None;
            }
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            let entry = self.shaped_layouts.get_or_build_directional_styled(
                self.text.as_ref(),
                text,
                px,
                TextDirection::Auto,
                self.font_context.generation(),
                &request,
            )?;
            return Some(shaped_line_metrics_from_cached(&entry));
        }
        self.shaped_line(text, &typography_legacy_text_style(style))
    }

    fn shaped_line_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<y901_ui::ShapedLineMetrics> {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            if text.is_empty() {
                return None;
            }
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            let entry = self.shaped_layouts.get_or_build_directional_styled(
                self.text.as_ref(),
                text,
                px,
                direction,
                self.font_context.generation(),
                &request,
            )?;
            return Some(shaped_line_metrics_from_cached(&entry));
        }
        self.shaped_line_directional(text, &typography_legacy_text_style(style), direction)
    }

    fn shaped_line_full_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<y901_ui::ShapedLineLayout> {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            let entry = self.shaped_layouts.get_or_build_directional_styled(
                self.text.as_ref(),
                text,
                px,
                direction,
                self.font_context.generation(),
                &request,
            )?;
            return Some(cached_shaped_ui_layout(&entry).0);
        }
        self.shaped_line_full_directional(text, &typography_legacy_text_style(style), direction)
    }

    fn shaped_line_full_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> Option<(y901_ui::ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let shaping_runs = ui_runs_to_shaping_runs(text, runs)?;
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            let entry = self.shaped_layouts.get_or_build_with_runs_styled(
                self.text.as_ref(),
                text,
                px,
                &shaping_runs,
                self.font_context.generation(),
                &request,
            )?;
            return Some(cached_shaped_ui_layout(&entry));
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
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            if let Some(entry) = self.shaped_layouts.get_or_build_directional_styled(
                self.text.as_ref(),
                text,
                px,
                direction,
                self.font_context.generation(),
                &request,
            ) {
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
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            if text.is_empty() {
                return 0.0;
            }
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            return self
                .shaped_layouts
                .get_or_build_directional_styled(
                    self.text.as_ref(),
                    text,
                    px,
                    TextDirection::Auto,
                    self.font_context.generation(),
                    &request,
                )
                .map(|entry| entry.layout.caret_x(offset))
                .unwrap_or(0.0);
        }
        cell_caret_x(self, text, offset, &typography_legacy_text_style(style))
    }

    fn caret_offset_styled(&self, text: &str, x: f32, style: &TypographyStyle) -> usize {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            if text.is_empty() {
                return 0;
            }
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            return self
                .shaped_layouts
                .get_or_build_directional_styled(
                    self.text.as_ref(),
                    text,
                    px,
                    TextDirection::Auto,
                    self.font_context.generation(),
                    &request,
                )
                .map(|entry| entry.layout.caret_offset(x))
                .unwrap_or(0);
        }
        cell_caret_offset(self, text, x, &typography_legacy_text_style(style))
    }

    fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
        styled_cell(style, self.dpi_scale, self.cell).h
    }

    fn baseline_offset_styled(&self, style: &TypographyStyle) -> f32 {
        #[cfg(feature = "shaping")]
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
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
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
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
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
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
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
            let primary = self.font_metrics_styled(style);
            return y901_render::font::line_font_metrics_for_engine_styled_directional(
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
        if let Some(request) = styled_request_or_legacy(self.text.as_ref(), style) {
            if let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) {
                let px = styled_physical_px(self.text.as_ref(), style, self.dpi_scale);
                let primary = self.font_metrics_styled(style);
                return y901_render::font::line_font_metrics_for_engine_styled_with_runs(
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

/// 与 `SoftBackend` 同口径的方向化行度量：显式方向与 shaping 共用
/// `resolve_cluster_in_text_directional` 选面；`Auto` 或未启用 `shaping`
/// 时退回 legacy Auto 实现。
fn line_font_metrics_directional_for(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    primary: FontMetrics,
    px: f32,
    direction: TextDirection,
) -> FontMetrics {
    #[cfg(feature = "shaping")]
    if direction != TextDirection::Auto {
        return y901_render::font::line_font_metrics_for_engine_directional(
            engine, text, primary, px, direction,
        );
    }
    #[cfg(not(feature = "shaping"))]
    let _ = direction;
    y901_render::font::line_font_metrics_for_engine(engine, text, primary, px)
}

/// 与 `SoftBackend` 同口径的 runs 行度量：调用方视觉 run 与 shaping 共用
/// `resolve_cluster_in_text_with_runs` 选面；run 非法或未启用 `shaping` 时
/// 退回 legacy Auto 实现。
fn line_font_metrics_with_runs_for(
    engine: &dyn crate::backend::font::FontEngine,
    text: &str,
    primary: FontMetrics,
    px: f32,
    runs: &[TextRun],
) -> FontMetrics {
    #[cfg(feature = "shaping")]
    if let Some(shaping_runs) = ui_runs_to_shaping_runs(text, runs) {
        return y901_render::font::line_font_metrics_for_engine_with_runs(
            engine,
            text,
            primary,
            px,
            &shaping_runs,
        );
    }
    #[cfg(not(feature = "shaping"))]
    let _ = runs;
    y901_render::font::line_font_metrics_for_engine(engine, text, primary, px)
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

impl D3dBackend {
    /// 把 `image_marks` 转成按顺序的批次列表（写入复用缓冲）。
    ///
    /// 图集段与图片段交替排开，**不重排**实例：重排会改变重叠元素的层次。
    /// 返回本帧批次数；结果留在 `self.batches`，供本帧提交直接借用。
    fn build_batches(&mut self) -> usize {
        self.discard_unfinished_layers();
        // 诊断开关（复现 Grid+Image 空白时用）：强制退化回"单次 draw"。
        let batch_count = if image_batching_disabled() {
            self.batches.clear();
            0
        } else {
            plan_batches(self.instances.len(), &self.image_marks, &mut self.batches);
            self.batches.len()
        };
        self.layer_ops.clear();
        if !self.layers.is_empty() {
            let gpu_batches: Vec<GpuBatch> = self
                .batches
                .iter()
                .map(|batch| GpuBatch {
                    start: batch.start,
                    count: batch.count,
                    image: batch.image,
                })
                .collect();
            self.layer_ops = plan_gpu_render_ops_with_composites(
                self.instances.len(),
                &gpu_batches,
                &self.layers,
                &self.layer_composites,
            );
        }
        batch_count
    }
}

/// 纯批次规划：按**实例提交顺序**写入图集 gap → 图片批次 → 图集 gap …。
///
/// 调用方保证 `out` 可复用（这里只 `clear`，不 shrink）；返回时 `out` 的内容
/// 完整覆盖上一帧。抽成自由函数是为了在没有 D3D 设备的单测里验证顺序、
/// 零长度区间与容量复用。
fn plan_batches(instance_count: usize, image_marks: &[(usize, usize, u64)], out: &mut Vec<Batch>) {
    out.clear();
    let mut cursor = 0usize;
    for &(start, count, id) in image_marks {
        if start > cursor {
            out.push(Batch {
                start: cursor as u32,
                count: (start - cursor) as u32,
                image: None,
            });
        }
        if count > 0 {
            out.push(Batch {
                start: start as u32,
                count: count as u32,
                image: Some(id),
            });
        }
        cursor = start.saturating_add(count).max(cursor);
    }
    if cursor < instance_count {
        out.push(Batch {
            start: cursor as u32,
            count: (instance_count - cursor) as u32,
            image: None,
        });
    }
}

impl RenderCtx for D3dBackend {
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
        if let Some(width) = self.draw_shaped_text_styled(StyledShapedDraw {
            origin,
            text,
            style,
            typography,
            direction: TextDirection::Auto,
            runs: None,
            baseline_offset: None,
        }) {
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
        if let Some(width) = self.draw_shaped_text_styled(StyledShapedDraw {
            origin,
            text,
            style,
            typography,
            direction,
            runs: None,
            baseline_offset: None,
        }) {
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
        if let Some(width) = self.draw_shaped_text_styled(StyledShapedDraw {
            origin,
            text,
            style,
            typography,
            direction,
            runs: (!runs.is_empty()).then_some(runs),
            baseline_offset: Some(baseline_offset),
        }) {
            return width;
        }
        let legacy = styled_legacy_render_style(style, typography);
        self.draw_text_line(origin, text, &legacy, runs, direction)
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

    fn upload_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> y901_ui::image::TextureId {
        // Safety: 与其余显示路径同一线程、且 Gfx 已初始化（未初始化时返回 0）。
        let id = unsafe { self.gfx.upload_image(width, height, rgba) };
        y901_ui::image::TextureId(id)
    }

    fn draw_image(
        &mut self,
        rect: Rect,
        texture: y901_ui::image::TextureId,
        style: y901_ui::image::ImageStyle,
    ) {
        if self.suppressed_layers > 0 {
            return;
        }
        if !texture.is_valid() {
            return;
        }
        let Some((_, tw, th)) = self.gfx.image(texture.0) else {
            return;
        };
        let rect = self.map_rect(rect);
        // 适配模式复用纯函数：后端不重推 fit 数学，避免两个后端行为不一致。
        let (dst, src) = style.layout(rect, tw, th);
        if finite_rect(dst).is_none()
            || finite_rect(src).is_none()
            || dst.w <= 0.0
            || dst.h <= 0.0
            || src.w <= 0.0
            || src.h <= 0.0
        {
            return;
        }
        if style.clip.is_some_and(|clip| finite_rect(clip).is_none()) {
            return;
        }
        // 裁剪必须在 layout 之后：先把目标矩形裁小再 layout 会让 Fill/Contain/
        // Cover/None 重新适配，局部帧里的图片会被拉伸而不是按脏区裁切。
        let clip = match (style.clip, self.state.current_clip()) {
            (Some(style_clip), Some(render_clip)) => style_clip.intersect(render_clip),
            (Some(style_clip), None) => style_clip,
            (None, Some(render_clip)) => render_clip,
            (None, None) => Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h),
        };
        let Some(clip) = finite_rect(clip) else {
            return;
        };
        let lod = image_lod(dst, src, tw, th);
        let Some((area, uv)) = clip_image_quad(dst, src, clip, tw, th) else {
            return;
        };
        let tint = style.tint.unwrap_or(Color::WHITE);
        let start = self.instances.len();
        let mut instance = Instance::solid(
            [area.x, area.y],
            [area.w, area.h],
            uv,
            [tint.r, tint.g, tint.b, tint.a],
        );
        instance.gradient[0] = lod;
        self.push_instance(instance);
        self.image_marks.push((start, 1, texture.0));
    }

    fn retain_texture(&mut self, id: y901_ui::image::TextureId) {
        if id.is_valid() {
            self.gfx.retain_image(id.0);
        }
    }

    fn release_texture(&mut self, id: y901_ui::image::TextureId) {
        if id.is_valid() {
            self.gfx.release_image(id.0);
        }
    }

    fn is_hovered(&self, id: &str) -> bool {
        self.state.is_hovered(id)
    }

    fn set_hovered(&mut self, id: Option<&str>) {
        self.state.set_hovered(id);
    }

    fn size(&self) -> Size {
        self.viewport
    }

    /// 主题来自 `Options.theme`（`Window::create` 注入），默认 DARK。
    fn theme(&self) -> &y901_ui::theme::Theme {
        self.state.theme()
    }

    /// 与 `SoftBackend` 同源：面板背景色（Tabs 过渡遮罩等处使用）。
    ///
    /// 旧版缺失时调用方会回退到黑色，于是遮罩在 D3D 上变成一块黑。
    fn background_color(&self) -> Color {
        self.state
            .theme()
            .style(y901_ui::Role::PANEL, y901_ui::theme::State::Normal)
            .bg
    }

    /// 推入本帧动画快照（与 `SoftBackend` 行为一致）。
    fn set_animations(&mut self, snapshot: &y901_ui::animation::AnimSnapshot) {
        self.state.set_animations(snapshot);
    }

    /// 查询动画进度；键不存在时回退到 `1.0`（即“已完成”）。
    fn animation(&self, key: u64) -> f32 {
        self.state.animation(key)
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        // 先过变换栈（空栈时是纯透传），再裁剪到当前视口
        let rect = self.map_rect(rect);
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::solid(
            [r.x, r.y],
            [r.w, r.h],
            // 纯色哨兵：uv 两端相等，PS 直接输出 color
            [0.0, 0.0, 0.0, 0.0],
            [color.r, color.g, color.b, color.a],
        ));
    }

    /// GPU 渐变：只提交 **一个** 实例，由像素着色器逐像素插值。
    ///
    /// 为什么不用默认实现（CPU 切条带）：条带在斜向渐变下无法表达
    /// "同一行内颜色也随 x 变化"，只能逐行变色；GPU 实例能做到逐像素精确。
    fn fill_gradient_rect_dir(&mut self, rect: Rect, from: Color, to: Color, dir: (f32, f32)) {
        let rect = self.map_rect(rect);

        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::gradient_rect_with_basis(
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
        let Some(input) = finite_rect(rect) else {
            return;
        };
        if input.w <= 0.0
            || input.h <= 0.0
            || !finite_color(from)
            || !finite_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
        {
            return;
        }
        let rect = self.map_rect(rect);
        let center = self.map_pos(Pos::new(center.0, center.1));
        let radius = radius * self.current_scale();
        if finite_rect(rect).is_none()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !center.x.is_finite()
            || !center.y.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
        {
            return;
        }
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::radial_gradient(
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
        let Some(input) = finite_rect(rect) else {
            return;
        };
        if input.w <= 0.0
            || input.h <= 0.0
            || !finite_color(from)
            || !finite_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !start_angle.is_finite()
        {
            return;
        }
        let rect = self.map_rect(rect);
        let center = self.map_pos(Pos::new(center.0, center.1));
        if finite_rect(rect).is_none()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !center.x.is_finite()
            || !center.y.is_finite()
        {
            return;
        }
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::conical_gradient(
            [r.x, r.y],
            [r.w, r.h],
            [from.r, from.g, from.b, from.a],
            [to.r, to.g, to.b, to.a],
            [center.x, center.y],
            start_angle,
        ));
    }

    /// 圆角矩形：GPU SDF（提交 1 个实例，像素着色器算覆盖率）。
    ///
    /// 与 CPU 默认实现的区别：
    /// - CPU 版逐扫描线拼矩形，每行 3 次 draw，且覆盖率是“整行平均”的近似；
    /// - GPU 版逐像素精确 SDF，1 次 draw，且四角与直边连接处天然连续。
    fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        let rect = self.map_rect(rect);
        // 空栈时 `current_scale()` 恒为 1.0，不会引入浮点往返
        let radius = if self.state.transforms_empty() {
            radius
        } else {
            radius * self.current_scale()
        };
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        if radius <= 0.5 {
            // `r` 已经过 `map_rect`；不能再调用会再次映射的 `fill_rect`。
            self.push_instance(Instance::solid(
                [r.x, r.y],
                [r.w, r.h],
                [0.0, 0.0, 0.0, 0.0],
                [color.r, color.g, color.b, color.a],
            ));
            return;
        }
        self.push_instance(Instance::round_rect_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [color.r, color.g, color.b, color.a],
            radius,
        ));
    }

    /// 圆角 + 渐变：GPU 单实例（SDF 裁切 × 渐变插值）。
    fn fill_gradient_round_rect(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
        radius: f32,
    ) {
        let rect = self.map_rect(rect);
        let radius = if self.state.transforms_empty() {
            radius
        } else {
            radius * self.current_scale()
        };
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        if radius <= 0.5 {
            self.push_instance(Instance::gradient_rect_with_basis(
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
        let inst = Instance::gradient_round_rect_with_basis(
            [r.x, r.y, r.w, r.h],
            [rect.x, rect.y, rect.w, rect.h],
            [from.r, from.g, from.b, from.a],
            [to.r, to.g, to.b, to.a],
            [dir.0, dir.1],
            radius,
        );
        self.push_instance(inst);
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
        let scale = if self.state.transforms_empty() {
            1.0
        } else {
            self.current_scale()
        };
        let shape_pos = [rect.x + offset.0 * scale, rect.y + offset.1 * scale];
        let shape_size = [rect.w, rect.h];
        let radius = radius.max(0.0) * scale;
        let blur = blur * scale;
        let spread = spread * scale;
        let expansion = blur + 1.0;
        let half = [shape_size[0] * 0.5, shape_size[1] * 0.5];
        let expanded_half = [half[0] + spread, half[1] + spread];
        if !expanded_half[0].is_finite()
            || !expanded_half[1].is_finite()
            || expanded_half[0] <= 0.0
            || expanded_half[1] <= 0.0
        {
            return;
        }
        let center = [shape_pos[0] + half[0], shape_pos[1] + half[1]];
        let visible = Rect::new(
            center[0] - expanded_half[0] - expansion,
            center[1] - expanded_half[1] - expansion,
            2.0 * (expanded_half[0] + expansion),
            2.0 * (expanded_half[1] + expansion),
        );
        let softness = (2.0 * blur).max(1.0);
        if !visible.x.is_finite()
            || !visible.y.is_finite()
            || !visible.w.is_finite()
            || !visible.h.is_finite()
            || !radius.is_finite()
            || !softness.is_finite()
        {
            return;
        }
        let Some(r) = self.clip_of(visible) else {
            return;
        };
        self.push_instance(Instance::shadow_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            shape_pos,
            shape_size,
            [color.r, color.g, color.b, color.a],
            radius,
            softness,
            spread,
        ));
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
        if finite_rect(rect).is_none_or(|rect| rect.is_empty())
            || !finite_color(color)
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
        let scale = if self.state.transforms_empty() {
            1.0
        } else {
            self.current_scale()
        };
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
        let Some(kernel) = y901_render::gaussian::gaussian_kernel(sigma) else {
            return;
        };
        let blur_radius = kernel.step * y901_render::gaussian::GAUSSIAN_SAMPLES_PER_SIDE as f32;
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
        self.push_round_rect_device(shape, color, shape_radius);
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
        let scale = if self.state.transforms_empty() {
            1.0
        } else {
            self.current_scale()
        };
        let radius = radius.max(0.0) * scale;
        let blur = blur * scale;
        let offset = [offset.0 * scale, offset.1 * scale];
        let spread = spread * scale;
        let softness = (2.0 * blur).max(1.0);
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !radius.is_finite()
            || !softness.is_finite()
            || !spread.is_finite()
            || !offset[0].is_finite()
            || !offset[1].is_finite()
        {
            return;
        }
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::inner_shadow_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [color.r, color.g, color.b, color.a],
            radius,
            offset,
            softness,
            spread,
        ));
    }

    /// 圆角描边：GPU SDF 单实例（`|d| <= width/2` 的轮廓带）。
    ///
    /// 与 CPU 兜底的差别：CPU 版用"直边四条 + 四个圆角逐行弦长" 拼接，
    /// 接缝处有瞬断；GPU 版是同一个 `d`，天然连续且 1 次 draw。
    /// 描边：GPU SDF 一次 draw（`|d| <= width/2` 的环）。
    ///
    /// **必须与 `fill_round_rect` 同步处理 transform**：
    /// - `map_rect`：位置与尺寸随变换矩阵走
    /// - `radius * scale`：否则放大后圆角仍是原来那么小
    /// - `width * scale`：否则线宽不跟随缩放（细到不可见）
    ///
    /// 旧版只做了 `clip_of`，上面三件事都没做，于是**有 transform 时描边直接错位**。
    fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
        if width <= 0.0 {
            return;
        }
        let rect = self.map_rect(rect);
        let (radius, width) = if self.state.transforms_empty() {
            (radius, width)
        } else {
            let s = self.state.current_scale();
            (radius * s, width * s)
        };
        let Some(r) = self.clip_of(rect) else {
            return;
        };
        self.push_instance(Instance::round_stroke_with_bounds(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [color.r, color.g, color.b, color.a],
            width,
            radius,
        ));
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
        // **per-text 字号路径**：与 soft 同构。`size: None` 走下面的**原路径**（逐字未动）。
        if let Some(px) = style.size {
            if px.is_finite() && px > 0.0 {
                return self.draw_text_sized(origin, text, style, px);
            }
        }
        #[cfg(feature = "shaping")]
        if let Some(width) = self.draw_text_shaped(origin, text, style, None) {
            return width;
        }
        let run = GlyphRunState {
            atlas_size: self.text.atlas_size() as f32,
            ascent: self.text.ascent(),
            scale: self.current_scale(),
            clip: self.state.current_clip(),
            opacity: self.state.current_opacity(),
            color: style.fg,
            bold: style.bold,
        };
        let visible_end = text.trim_end().len();
        let mut pen_x = origin.x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            // 格数只有一个来源（`y901_core::char_width` 经 `cell_span`），不做二次加工；
            // `span = 0` 时仍绘制字形、推进 0（组合字符需叠在前字上）。
            let span = self.text.cell_span(ch) as f32;
            // 背景（如果有）
            if style.bg.a > 0.0 {
                self.fill_rect(
                    Rect::new(pen_x, origin.y, span * self.cell.w, self.cell.h),
                    style.bg,
                );
            }
            if ch != ' ' {
                self.push_glyph(pen_x, origin.y, span, ch, &run);
            }
            if style.underline && visible {
                self.fill_rect(
                    Rect::new(pen_x, origin.y + self.cell.h - 2.0, span * self.cell.w, 1.0),
                    style.fg,
                );
            }
            if style.strike_through && visible {
                self.fill_rect(
                    Rect::new(
                        pen_x,
                        origin.y + y901_render::strike_through_y(self.cell.h),
                        span * self.cell.w,
                        1.0,
                    ),
                    style.fg,
                );
            }
            pen_x += span * self.cell.w;
        }
        pen_x - origin.x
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
            let px = style.size.filter(|px| px.is_finite() && *px > 0.0);
            if let Some(width) =
                self.draw_text_shaped_directional(origin, text, style, px, direction)
            {
                return width;
            }
        }
        self.draw_text(origin, text, style)
    }

    fn push_transform(&mut self, origin: Pos, scale: f32) {
        // 与 SoftBackend 一致：非法 scale（NaN / ≤ 0）**不压栈**，
        // 否则会把整个子树的坐标变成 NaN 或反向，而那是不可视且难排查的。
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        self.state.push_transform(origin, scale);
    }

    fn pop_transform(&mut self) {
        self.state.pop_transform();
    }

    /// 压入一层不透明度（委托给 RenderState，嵌套乘积）。
    fn push_opacity(&mut self, opacity: f32) {
        self.state.push_opacity(opacity);
    }

    /// 弹出栈顶不透明度。
    fn pop_opacity(&mut self) {
        self.state.pop_opacity();
    }

    fn push_clip(&mut self, rect: Rect) {
        let rect = finite_rect(rect).unwrap_or(Rect::ZERO);
        let clipped = match self.state.current_clip() {
            Some(outer) => rect.intersect(outer),
            None => rect,
        };
        self.state.push_clip(clipped);
    }

    fn pop_clip(&mut self) {
        self.state.pop_clip();
    }

    fn push_layer(&mut self, bounds: Rect, opacity: f32) -> bool {
        self.push_layer_spec_impl(LayerSpec::new(bounds, opacity))
    }

    fn push_layer_with_blend(&mut self, bounds: Rect, opacity: f32, mode: BlendMode) -> bool {
        self.push_layer_spec_impl(LayerSpec::new(bounds, opacity).with_blend(mode))
    }

    fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
        self.push_layer_spec_impl(spec)
    }

    fn pop_layer(&mut self) {
        self.pop_layer_impl();
    }
}

/// 一个带纹理坐标的矩形（供裁剪使用）。
#[derive(Debug)]
struct ClippedQuad {
    pos: Pos,
    size: [f32; 2],
    uv: [f32; 4],
}

/// 返回可用于裁剪/绘制的有限矩形；非有限坐标或边界溢出返回 `None`。
fn finite_rect(rect: Rect) -> Option<Rect> {
    (rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.right().is_finite()
        && rect.bottom().is_finite())
    .then_some(rect)
}

fn finite_color(color: Color) -> bool {
    color.r.is_finite() && color.g.is_finite() && color.b.is_finite() && color.a.is_finite()
}

/// 把带 UV 的矩形裁到 `clip` 内，并按比例重映射 UV。
///
/// 输入：`pos`/`size`（屏幕矩形）、`uv = [u0, v0, u1, v1]`、`clip`（裁剪框）。
/// 返回：完全在框外时 `None`；否则返回裁剪后的矩形与重映射的 UV。
/// 失败：无（纯几何运算，不 panic）。
///
/// 为什么需要：字形以实例矩形绘制，`clip_of` 只服务于 `fill_rect`。
/// 不做这一步，越界字形会画到客户区外（终端多算一行时表现为
/// "文字画到标题栏缝隙里"）。
fn clip_quad(pos: Pos, size: [f32; 2], uv: [f32; 4], clip: Rect) -> Option<ClippedQuad> {
    if !pos.x.is_finite()
        || !pos.y.is_finite()
        || !size[0].is_finite()
        || !size[1].is_finite()
        || uv.iter().any(|value| !value.is_finite())
        || finite_rect(clip).is_none()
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
    // 比例：裁剪后占原来的多少
    let sx = inter.w / quad.w;
    let sy = inter.h / quad.h;
    let du = uv[2] - uv[0];
    let dv = uv[3] - uv[1];
    // 相对于原矩形左上角的偏移比例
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

/// 把已经按 fit 布局好的图片目标/源矩形裁到 `clip`，并回推裁剪后的 UV。
///
/// 关键顺序：**先 layout，再裁剪**。如果先把目标矩形裁小再 layout，
/// Fill/Contain/Cover/None 会按新矩形重新适配，局部重绘里的图片会被拉伸，
/// 整窗帧与局部帧不再逐像素一致。
fn clip_image_quad(
    dst: Rect,
    src: Rect,
    clip: Rect,
    texture_w: u32,
    texture_h: u32,
) -> Option<(Rect, [f32; 4])> {
    if finite_rect(dst).is_none()
        || finite_rect(src).is_none()
        || finite_rect(clip).is_none()
        || dst.w <= 0.0
        || dst.h <= 0.0
        || src.w <= 0.0
        || src.h <= 0.0
    {
        return None;
    }
    let area = dst.intersect(clip);
    if area.w <= 0.0 || area.h <= 0.0 {
        return None;
    }
    let sx0 = src.x + (area.x - dst.x) / dst.w * src.w;
    let sy0 = src.y + (area.y - dst.y) / dst.h * src.h;
    let sx1 = sx0 + area.w / dst.w * src.w;
    let sy1 = sy0 + area.h / dst.h * src.h;
    let (fw, fh) = (texture_w.max(1) as f32, texture_h.max(1) as f32);
    Some((
        area,
        [
            (sx0 / fw).clamp(0.0, 1.0),
            (sy0 / fh).clamp(0.0, 1.0),
            (sx1 / fw).clamp(0.0, 1.0),
            (sy1 / fh).clamp(0.0, 1.0),
        ],
    ))
}

/// 图片离散 mip LOD，与 SoftBackend / GpuScene 共用同一公式。
fn image_lod(dst: Rect, src: Rect, texture_w: u32, texture_h: u32) -> f32 {
    let draw_scale = (dst.w / src.w).min(dst.h / src.h);
    let max_level = y901_render::mip::max_image_mip_level(texture_w, texture_h);
    y901_render::mip::level_for_image(draw_scale, max_level) as f32
}

/// 把已映射到屏幕坐标的字形四边形左上角**吸附到整像素**。
///
/// 与 [`glyph_top`] 同一个理由：位图 1:1、采样器线性，分数位置即糊。
/// 只吸附字形（带 UV 采样），纯色矩形与 SDF 圆角**不吸附** ——
/// 它们靠覆盖率公式做抗锯齿，保留小数位置才有平滑过渡。
#[inline]
fn snap_glyph_pos(p: Pos) -> Pos {
    Pos::new(p.x.round(), p.y.round())
}

/// 字形在格子里的水平居中偏移。
///
/// `span * cell_w` 是"该字形应占的宽度"（格契约），`advance` 是字体实际推进宽度。
/// 二者不精确相等时（跨平台常见：后备字体、合成字形），把差值的一半作为左偏移，
/// 让字形居中而不是贴左。
///
/// 精确 2:1 的字体（如 NSimSun 16px）会得到 0.0 —— Windows 外观不变。
pub(crate) fn glyph_offset(span: f32, cell_w: f32, advance: f32) -> f32 {
    (span * cell_w - advance) * 0.5
}

#[cfg(test)]
mod glyph_geometry_tests {
    use super::{clip_quad, glyph_offset, glyph_top, image_lod, snap_glyph_pos, ClippedQuad};
    use y901_ui::{Pos, Rect};

    /// 优化前的参考实现：保留旧的“先交叠、再除法重映射 UV”路径。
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

    /// D3D quad top must follow the shared bottom-bearing convention, including descenders.
    #[test]
    fn glyph_top_uses_y_up_bottom_bearing() {
        // origin_y + ascent 就是基线；这里 ascent=0，基线=50
        assert_eq!(glyph_top(50.0, 0.0, 3.0, 12.0), 35.0);
        assert_eq!(glyph_top(50.0, 0.0, -2.0, 15.0), 37.0);
    }

    /// **清晰度回归守卫**：分数基线必须被吸附成整数顶部。
    ///
    /// 背景（实测）：125% 缩放 + 字号 16 → 物理 20px 时 `ascent = 13.75`，
    /// 旧实现让四边形顶部落在 `x.75`，线性采样把竖笔摊成 3 个像素、
    /// 峰值亮度只有正文色的 57%（"字体发糊"）。
    #[test]
    fn fractional_baseline_snaps_to_integer_top() {
        // 基线 = 50 + 13.75 = 63.75 → round = 64
        let top = glyph_top(50.0, 13.75, 0.0, 13.0);
        assert_eq!(top, 51.0);
        assert_eq!(top.fract(), 0.0, "字形顶部必须是整数，实际 {top}");
    }

    /// 与 `y901_render::soft` 的 `glyph_top` **同一条整数基线**：
    /// 两个后端对同一棵树必须给出相同的顶部，否则软/硬渲染会错行。
    #[test]
    fn matches_soft_backend_baseline() {
        for (origin_y, ascent, bearing_y, height) in [
            (50.0_f32, 13.75_f32, 0.0_f32, 13.0_f32),
            (0.0, 17.19, -2.0, 20.0),
            (24.5, 10.4, 1.0, 15.0),
            (7.25, 20.0, -4.0, 24.0),
        ] {
            let d3d = glyph_top(origin_y, ascent, bearing_y, height);
            // soft 的公式：round(基线) − bearing − height
            let soft = (origin_y + ascent).round() - bearing_y - height;
            assert_eq!(d3d, soft, "软/硬基线不一致：{origin_y} + {ascent}");
            assert_eq!(d3d.fract(), 0.0, "顶部必须为整数");
        }
    }

    /// 字形四边形左上角吸附到最近的整像素（不吸附尺寸，尺寸由字号决定）。
    #[test]
    fn glyph_pos_snaps_to_pixel_grid() {
        let snapped = snap_glyph_pos(Pos::new(66.25, 63.75));
        assert_eq!((snapped.x, snapped.y), (66.0, 64.0));
        // 已经是整数时必须原样返回（避免多余浮点往返让哈希漂移）
        let exact = snap_glyph_pos(Pos::new(53.0, 144.0));
        assert_eq!((exact.x, exact.y), (53.0, 144.0));
    }

    /// 精确 2:1：offset 必须为 0（Windows 现有外观的回归保证）。
    #[test]
    fn exact_2to1_has_zero_offset() {
        assert_eq!(glyph_offset(2.0, 8.0, 16.0), 0.0);
        assert_eq!(glyph_offset(1.0, 8.0, 8.0), 0.0);
    }

    #[test]
    fn image_lod_matches_soft_discrete_rules_and_clamps_to_chain_end() {
        let src = Rect::new(0.0, 0.0, 4.0, 4.0);
        assert_eq!(image_lod(Rect::new(0.0, 0.0, 8.0, 8.0), src, 4, 4), 0.0);
        assert_eq!(image_lod(Rect::new(0.0, 0.0, 4.0, 4.0), src, 4, 4), 0.0);
        assert_eq!(image_lod(Rect::new(0.0, 0.0, 2.0, 2.0), src, 4, 4), 1.0);
        assert_eq!(image_lod(Rect::new(0.0, 0.0, 1.0, 1.0), src, 4, 4), 2.0);
        assert_eq!(
            image_lod(Rect::new(0.0, 0.0, 0.25, 0.25), src, 4, 4),
            2.0,
            "极小目标必须钳制到 1×1 末级"
        );
    }

    /// advance 偏小 10%（14.4 vs 16）：offset 为正，且字形居中在 2 格内。
    #[test]
    fn cjk_offset_centers_glyph_in_two_cells() {
        let cell_w = 8.0;
        let advance = 1.8 * cell_w; // 14.4
        let off = glyph_offset(2.0, cell_w, advance);
        assert!(off > 0.0, "advance 偏小时 offset 应为正，实际 {off}");
        assert!(
            (off - (2.0 * cell_w - advance) / 2.0).abs() < 1e-5,
            "offset 必须是差值的一半"
        );
        // 字形左边界 = 0 + off，墨迹宽 = advance，中心应落在 2 格中点 (8.0)
        let center = off + advance / 2.0;
        assert!(
            (center - cell_w).abs() < 1e-4,
            "字形中心应落在 2 格中点 {cell_w}，实际 {center}"
        );
    }

    /// advance 偏大（17 vs 16）：offset 为负，同样居中。
    #[test]
    fn oversized_advance_gets_negative_offset() {
        let off = glyph_offset(2.0, 8.0, 17.0);
        assert!(off < 0.0);
        let center = off + 17.0 / 2.0;
        assert!((center - 8.0).abs() < 1e-4, "仍应居中，实际 {center}");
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
    fn bold_second_pass_is_reclipped_to_dirty_boundary() {
        let clip = Rect::new(0.0, 0.0, 40.0, 100.0);
        let pos = Pos::new(20.0, 10.0);
        let size = [30.0, 6.0];
        let uv = [0.0, 0.0, 1.0, 1.0];

        let first = clip_quad(pos, size, uv, clip).expect("第一遍应保留可见部分");
        assert_eq!(first.pos.x + first.size[0], clip.right());

        let bold = clip_quad(Pos::new(pos.x + 1.0, pos.y), size, uv, clip)
            .expect("右移后的粗体第二遍仍有可见部分");
        assert!(
            bold.pos.x + bold.size[0] <= clip.right(),
            "粗体第二遍不得越过脏区右边界：bold={bold:?} clip={clip:?}"
        );
        assert!(
            bold.size[0] < first.size[0],
            "右移 1px 后可见宽度必须相应变小，否则去掉逐脏区 scissor 会泄漏像素"
        );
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

#[cfg(test)]
mod sized_text_transform_tests {
    use super::D3dBackend;
    use y901_render::{cell_metrics_for, FontEngine, MyFontEngine};
    use y901_ui::{Color, Pos, RenderCtx, Size, TextStyle};

    fn backend() -> D3dBackend {
        let (cell_w, cell_h) = cell_metrics_for(16.0);
        let engine: Box<dyn FontEngine> = Box::new(
            MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cell_w, cell_h))
                .expect("fixture font engine"),
        );
        D3dBackend::uninitialized_for_test(
            320,
            200,
            engine,
            Size::new(320.0, 200.0),
            Size::new(cell_w, cell_h),
        )
    }

    #[test]
    fn sized_text_is_mapped_exactly_once_under_transform() {
        let mut backend = backend();
        backend.begin_frame();
        backend.push_transform(Pos::new(10.0, 10.0), 2.0);
        let style = TextStyle {
            fg: Color::WHITE,
            bg: Color::rgba(0.2, 0.4, 0.6, 0.5),
            underline: true,
            size: Some(16.0),
            ..TextStyle::default()
        };

        let width = backend.draw_text(Pos::new(20.0, 10.0), "aa", &style);
        let (px_w, px_h) = cell_metrics_for(32.0);
        assert_eq!(width, px_w * 2.0);

        let background = backend.instances[0];
        assert_eq!(background.pos, [30.0, 10.0]);
        assert_eq!(background.size, [px_w, px_h]);
        assert_eq!(background.uv_rect, [0.0; 4]);
        let backgrounds = backend
            .instances
            .iter()
            .filter(|instance| {
                instance.uv_rect == [0.0; 4]
                    && instance.color == [0.2, 0.4, 0.6, 0.5]
                    && instance.size == [px_w, px_h]
            })
            .map(|instance| instance.pos)
            .collect::<Vec<_>>();
        assert_eq!(backgrounds, vec![[30.0, 10.0], [30.0 + px_w, 10.0]]);

        let last = *backend.instances.last().expect("underline instance");
        assert_eq!(last.pos, [30.0 + px_w, 10.0 + px_h - 2.0]);
        assert_eq!(last.size, [px_w, 1.0]);
    }
}

#[cfg(test)]
mod shadow_backend_tests {
    use super::D3dBackend;
    use y901_render::{cell_metrics_for, FontEngine, MyFontEngine};
    use y901_ui::{Color, Pos, Rect, RenderCtx, Size};

    fn backend() -> D3dBackend {
        let (cell_w, cell_h) = cell_metrics_for(16.0);
        let engine: Box<dyn FontEngine> = Box::new(
            MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cell_w, cell_h))
                .expect("fixture font engine"),
        );
        D3dBackend::uninitialized_for_test(
            320,
            200,
            engine,
            Size::new(320.0, 200.0),
            Size::new(cell_w, cell_h),
        )
    }

    #[test]
    fn fill_shadow_records_clipped_sdf_instance() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(30.0, 10.0, 40.0, 60.0));
        backend.fill_shadow(
            Rect::new(10.0, 10.0, 100.0, 60.0),
            Color::rgba(0.0, 0.0, 0.0, 0.5),
            20.0,
            (4.0, 6.0),
            8.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [30.0, 10.0]);
        assert_eq!(inst.size, [40.0, 60.0]);
        assert_eq!(inst.uv_rect, [16.0, -6.0, 100.0, 60.0]);
        assert_eq!(inst.color, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(inst.gradient, [0.0, 0.0, 2.0, 0.0]);
        assert_eq!(inst.params, [20.0, 16.0, 0.0, 1.0]);
    }

    #[test]
    fn fill_shadow_scales_under_transform_and_bakes_opacity() {
        let mut backend = backend();
        backend.begin();
        backend.push_transform(Pos::new(10.0, 10.0), 2.0);
        backend.push_opacity(0.5);
        backend.fill_shadow(
            Rect::new(15.0, 15.0, 10.0, 10.0),
            Color::WHITE,
            5.0,
            (3.0, 4.0),
            4.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [17.0, 19.0]);
        assert_eq!(inst.size, [38.0, 38.0]);
        assert_eq!(inst.uv_rect, [-9.0, -9.0, 20.0, 20.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
    }

    #[test]
    fn fill_shadow_with_spread_records_device_scale_and_expanded_bounds() {
        let mut backend = backend();
        backend.begin();
        backend.push_transform(Pos::new(10.0, 10.0), 2.0);
        backend.push_opacity(0.5);
        backend.fill_shadow_with_spread(
            Rect::new(15.0, 15.0, 10.0, 10.0),
            Color::WHITE,
            5.0,
            (3.0, 4.0),
            4.0,
            2.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [13.0, 15.0]);
        assert_eq!(inst.size, [46.0, 46.0]);
        assert_eq!(inst.uv_rect, [-13.0, -13.0, 20.0, 20.0]);
        assert_eq!(inst.gradient, [0.0, 0.0, 2.0, 4.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
    }

    #[test]
    fn fill_shadow_rejects_invalid_or_invisible_inputs() {
        let mut backend = backend();
        backend.begin();
        backend.fill_shadow(
            Rect::new(f32::NAN, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_shadow(
            Rect::new(0.0, 0.0, 0.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::rgba(0.0, 0.0, 0.0, 0.0),
            2.0,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            f32::NAN,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (f32::INFINITY, 0.0),
            4.0,
        );
        backend.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            -1.0,
        );
        backend.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            f32::NAN,
        );
        backend.fill_shadow_with_spread(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
            f32::NAN,
        );
        backend.fill_shadow_with_spread(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
            -4.0,
        );
        assert!(backend.instances.is_empty());
    }

    #[test]
    fn fill_inner_shadow_records_clipped_sdf_instance() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(30.0, 10.0, 40.0, 60.0));
        backend.fill_inner_shadow(
            Rect::new(10.0, 10.0, 100.0, 60.0),
            Color::rgba(0.0, 0.0, 0.0, 0.5),
            20.0,
            (8.0, 0.0),
            8.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [30.0, 10.0]);
        assert_eq!(inst.size, [40.0, 60.0]);
        assert_eq!(inst.uv_rect, [20.0, 0.0, 100.0, 60.0]);
        assert_eq!(inst.color, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(inst.gradient, [8.0, 0.0, 5.0, 0.0]);
        assert_eq!(inst.params, [20.0, 16.0, 0.0, 1.0]);
    }

    #[test]
    fn fill_inner_shadow_scales_under_transform_and_bakes_opacity() {
        let mut backend = backend();
        backend.begin();
        backend.push_transform(Pos::new(10.0, 10.0), 2.0);
        backend.push_opacity(0.5);
        backend.fill_inner_shadow(
            Rect::new(15.0, 15.0, 10.0, 10.0),
            Color::WHITE,
            5.0,
            (3.0, 4.0),
            4.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [20.0, 20.0]);
        assert_eq!(inst.size, [20.0, 20.0]);
        assert_eq!(inst.uv_rect, [0.0, 0.0, 20.0, 20.0]);
        assert_eq!(inst.gradient, [6.0, 8.0, 5.0, 0.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
    }

    #[test]
    fn fill_inner_shadow_with_spread_records_device_scale_and_mode() {
        let mut backend = backend();
        backend.begin();
        backend.push_transform(Pos::new(10.0, 10.0), 2.0);
        backend.push_opacity(0.5);
        backend.fill_inner_shadow_with_spread(
            Rect::new(15.0, 15.0, 10.0, 10.0),
            Color::WHITE,
            5.0,
            (3.0, 4.0),
            4.0,
            2.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [20.0, 20.0]);
        assert_eq!(inst.size, [20.0, 20.0]);
        assert_eq!(inst.uv_rect, [0.0, 0.0, 20.0, 20.0]);
        assert_eq!(inst.gradient, [6.0, 8.0, 5.0, 4.0]);
        assert_eq!(inst.params, [10.0, 16.0, 0.0, 0.5]);
    }

    #[test]
    fn fill_inner_shadow_rejects_invalid_or_invisible_inputs() {
        let mut backend = backend();
        backend.begin();
        backend.fill_inner_shadow(
            Rect::new(f32::NAN, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 0.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::rgba(0.0, 0.0, 0.0, 0.0),
            2.0,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            f32::NAN,
            (0.0, 0.0),
            4.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (f32::INFINITY, 0.0),
            4.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            -1.0,
        );
        backend.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            f32::NAN,
        );
        backend.fill_inner_shadow_with_spread(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
            f32::INFINITY,
        );
        assert!(backend.instances.is_empty());
    }
}

#[cfg(test)]
mod gradient_backend_tests {
    use super::D3dBackend;
    use y901_render::{cell_metrics_for, FontEngine, MyFontEngine};
    use y901_ui::{Color, Pos, Rect, RenderCtx, Size};

    fn backend() -> D3dBackend {
        let (cell_w, cell_h) = cell_metrics_for(16.0);
        let engine: Box<dyn FontEngine> = Box::new(
            MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cell_w, cell_h))
                .expect("fixture font engine"),
        );
        D3dBackend::uninitialized_for_test(
            320,
            200,
            engine,
            Size::new(320.0, 200.0),
            Size::new(cell_w, cell_h),
        )
    }

    #[test]
    fn fill_radial_gradient_records_clipped_center_and_radius() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(8.0, 4.0, 8.0, 16.0));
        backend.fill_radial_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            8.0,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [8.0, 4.0]);
        assert_eq!(inst.size, [8.0, 16.0]);
        assert_eq!(inst.uv_rect, [0.0; 4]);
        assert_eq!(inst.gradient, [4.5, 8.5, 3.0, 8.0]);
        assert_eq!(inst.params, [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn fill_conical_gradient_records_clipped_center_and_normalized_angle() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(12.0, 4.0, 8.0, 16.0));
        backend.fill_conical_gradient(
            Rect::new(4.0, 4.0, 16.0, 16.0),
            Color::rgb(1.0, 0.0, 0.0),
            Color::rgb(0.0, 0.0, 1.0),
            (12.5, 12.5),
            -std::f32::consts::FRAC_PI_2,
        );
        assert_eq!(backend.instances.len(), 1);
        let inst = backend.instances[0];
        assert_eq!(inst.pos, [12.0, 4.0]);
        assert_eq!(inst.size, [8.0, 16.0]);
        assert_eq!(inst.uv_rect, [0.0; 4]);
        assert_eq!(inst.gradient[0], 0.5);
        assert_eq!(inst.gradient[1], 8.5);
        assert_eq!(inst.gradient[2], 4.0);
        assert!((inst.gradient[3] - 3.0 * std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }

    #[test]
    fn gradient_backend_scales_transform_and_bakes_opacity() {
        let mut backend = backend();
        backend.begin();
        backend.push_transform(Pos::new(10.0, 10.0), 2.0);
        backend.push_opacity(0.5);
        backend.fill_radial_gradient(
            Rect::new(5.0, 5.0, 10.0, 10.0),
            Color::WHITE,
            Color::BLACK,
            (10.0, 15.0),
            6.0,
        );
        backend.fill_conical_gradient(
            Rect::new(5.0, 5.0, 10.0, 10.0),
            Color::WHITE,
            Color::BLACK,
            (10.0, 15.0),
            std::f32::consts::FRAC_PI_2,
        );
        assert_eq!(backend.instances.len(), 2);
        let radial = backend.instances[0];
        assert_eq!(radial.pos, [0.0, 0.0]);
        assert_eq!(radial.size, [20.0, 20.0]);
        assert_eq!(radial.gradient, [10.0, 20.0, 3.0, 12.0]);
        assert_eq!(radial.params[3], 0.5);
        let conical = backend.instances[1];
        assert_eq!(conical.pos, [0.0, 0.0]);
        assert_eq!(conical.size, [20.0, 20.0]);
        assert_eq!(
            conical.gradient,
            [10.0, 20.0, 4.0, std::f32::consts::FRAC_PI_2]
        );
        assert_eq!(conical.params[3], 0.5);
    }

    #[test]
    fn gradient_backend_rejects_invalid_inputs() {
        let mut backend = backend();
        backend.begin();
        let red = Color::rgb(1.0, 0.0, 0.0);
        let blue = Color::rgb(0.0, 0.0, 1.0);
        backend.fill_radial_gradient(Rect::new(0.0, 0.0, 8.0, 8.0), red, blue, (4.0, 4.0), 0.0);
        backend.fill_radial_gradient(Rect::new(0.0, 0.0, 8.0, 8.0), red, blue, (4.0, 4.0), -1.0);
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
            Color::rgba(0.0, 0.0, f32::INFINITY, 1.0),
            blue,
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
        assert!(backend.instances.is_empty());
    }
}

#[cfg(test)]
mod layer_contract_tests {
    use super::D3dBackend;
    use y901_render::{
        cell_metrics_for, FontEngine, GpuBatch, GpuLayer, GpuLayerComposite, GpuRenderOp,
        MyFontEngine,
    };
    use y901_ui::image::TextureId;
    use y901_ui::{
        Affine2D, BlendMode, Color, LayerMask, LayerSpec, MaskMode, Pos, Rect, RenderCtx, Size,
    };

    fn backend() -> D3dBackend {
        let (cell_w, cell_h) = cell_metrics_for(16.0);
        let engine: Box<dyn FontEngine> = Box::new(
            MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cell_w, cell_h))
                .expect("fixture font engine"),
        );
        D3dBackend::uninitialized_for_test(
            320,
            200,
            engine,
            Size::new(320.0, 200.0),
            Size::new(cell_w, cell_h),
        )
    }

    #[test]
    fn d3d_layers_record_group_opacity_bounds_and_restore_unbalanced_state() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(0.0, 0.0, 320.0, 200.0));
        backend.push_transform(Pos::new(0.0, 0.0), 2.0);
        backend.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);

        assert!(backend.push_layer(Rect::new(5.0, 6.0, 200.0, 100.0), 0.5));
        backend.push_opacity(0.25);
        backend.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0));
        backend.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::rgb(1.0, 0.0, 0.0));

        backend.pop_layer();
        assert_eq!(backend.state.clips().len(), 2);
        assert_eq!(backend.state.transforms().len(), 1);
        assert_eq!(backend.state.opacity_depth(), 0);
        backend.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
        backend.pop_transform();
        backend.pop_clip();

        assert_eq!(backend.instances.len(), 3);
        assert_eq!(backend.instances[0].params[3], 1.0);
        assert_eq!(
            backend.instances[1].params[3], 0.25,
            "layer opacity 只能在合成阶段乘一次"
        );
        assert_eq!(backend.instances[2].params[3], 1.0);
        assert_eq!(
            backend.layers,
            vec![GpuLayer {
                start: 1,
                end: 2,
                bounds: Rect::new(5.0, 6.0, 200.0, 100.0),
                opacity: 0.5,
                depth: 0,
            }]
        );
        assert_eq!(
            backend.layer_composites,
            vec![GpuLayerComposite {
                blend: BlendMode::Normal,
                mask: None,
                transform: None,
                output_bounds: Rect::new(5.0, 6.0, 200.0, 100.0),
                blur: 0.0,
            }]
        );
    }

    #[test]
    fn d3d_layer_planner_uses_existing_image_batches_and_nested_depths() {
        let mut backend = backend();
        backend.begin();
        backend.fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), Color::WHITE);
        assert!(backend.push_layer(Rect::new(10.0, 10.0, 100.0, 100.0), 0.8));
        backend.fill_rect(Rect::new(10.0, 10.0, 5.0, 5.0), Color::WHITE);
        assert!(backend.push_layer(Rect::new(50.0, 50.0, 100.0, 100.0), 0.5));
        backend.fill_rect(Rect::new(50.0, 50.0, 5.0, 5.0), Color::WHITE);
        backend.pop_layer();
        backend.fill_rect(Rect::new(10.0, 10.0, 5.0, 5.0), Color::WHITE);
        backend.pop_layer();
        backend.fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), Color::WHITE);

        backend.image_marks = vec![(3, 1, 9)];
        assert_eq!(backend.build_batches(), 3);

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
        assert_eq!(
            backend.layer_ops,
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
    fn d3d_layer_with_add_records_and_plans_end_with_blend() {
        let mut backend = backend();
        backend.begin();
        assert!(backend.push_layer(Rect::new(0.0, 0.0, 100.0, 100.0), 1.0));
        assert!(backend.push_layer_with_blend(
            Rect::new(10.0, 10.0, 80.0, 80.0),
            0.5,
            BlendMode::Add,
        ));
        backend.fill_rect(Rect::new(10.0, 10.0, 5.0, 5.0), Color::WHITE);
        backend.pop_layer();
        backend.pop_layer();

        assert_eq!(
            backend.layer_composites,
            vec![
                GpuLayerComposite {
                    blend: BlendMode::Add,
                    mask: None,
                    transform: None,
                    output_bounds: Rect::new(10.0, 10.0, 80.0, 80.0),
                    blur: 0.0,
                },
                GpuLayerComposite {
                    blend: BlendMode::Normal,
                    mask: None,
                    transform: None,
                    output_bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
                    blur: 0.0,
                },
            ],
            "layer_composites 与有效 layers 的完成顺序一一对应"
        );
        assert_eq!(backend.build_batches(), 1);

        let inner = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(10.0, 10.0, 80.0, 80.0),
            opacity: 0.5,
            depth: 1,
        };
        let outer = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 1.0,
            depth: 0,
        };
        assert_eq!(
            backend.layer_ops,
            vec![
                GpuRenderOp::BeginLayer(outer),
                GpuRenderOp::BeginLayer(inner),
                GpuRenderOp::Draw(GpuBatch {
                    start: 0,
                    count: 1,
                    image: None,
                }),
                GpuRenderOp::EndLayerWithBlend(inner, BlendMode::Add),
                GpuRenderOp::EndLayer(outer),
            ]
        );
    }

    #[test]
    fn d3d_layer_spec_defers_clip_and_plans_general_composite() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0));
        let transform = Affine2D::translation(5.0, 0.0);
        assert!(backend.push_layer_spec(
            LayerSpec::new(Rect::new(10.0, 10.0, 80.0, 80.0), 0.75)
                .with_transform(transform)
                .with_gaussian_blur(4.0)
        ));
        backend.fill_rect(Rect::new(10.0, 10.0, 100.0, 100.0), Color::WHITE);
        backend.pop_layer();
        backend.pop_clip();

        assert_eq!(backend.layers.len(), 1);
        assert_eq!(backend.layers[0].bounds, Rect::new(10.0, 10.0, 80.0, 80.0));
        assert_eq!(backend.layers[0].opacity, 0.75);
        assert_eq!(
            backend.layer_composites,
            vec![GpuLayerComposite {
                blend: BlendMode::Normal,
                mask: None,
                transform: Some(transform),
                output_bounds: Rect::new(3.0, 0.0, 47.0, 50.0),
                blur: 4.0,
            }]
        );
        assert_eq!(backend.build_batches(), 1);
        assert!(matches!(
            backend.layer_ops.as_slice(),
            [
                GpuRenderOp::BeginLayer(_),
                GpuRenderOp::Draw(_),
                GpuRenderOp::EndLayerWithComposite(_, _),
            ]
        ));
    }

    #[test]
    fn d3d_missing_mask_and_gaussian_shadow_fail_closed_or_record_layer() {
        let mut backend = backend();
        backend.begin();
        let mask = LayerMask::new(
            TextureId(99_999),
            MaskMode::Alpha,
            false,
            Rect::new(0.0, 0.0, 20.0, 20.0),
        );
        assert!(!backend
            .push_layer_spec(LayerSpec::new(Rect::new(0.0, 0.0, 40.0, 40.0), 1.0).with_mask(mask)));
        backend.fill_rect(Rect::new(0.0, 0.0, 8.0, 8.0), Color::WHITE);
        backend.pop_layer();
        assert!(backend.instances.is_empty());
        assert!(backend.layers.is_empty());
        assert!(backend.layer_composites.is_empty());

        backend.begin();
        backend.fill_gaussian_shadow_with_spread(
            Rect::new(20.0, 20.0, 40.0, 20.0),
            Color::rgba(0.0, 0.0, 0.0, 0.5),
            4.0,
            (2.0, 3.0),
            2.0,
            1.0,
        );
        assert_eq!(backend.instances.len(), 1);
        assert_eq!(backend.layers.len(), 1);
        assert_eq!(backend.layer_composites.len(), 1);
        assert_eq!(backend.layer_composites[0].blur, 2.0);
        assert!(backend.instances[0].params[0] > 0.0);
        assert_eq!(backend.instances[0].gradient[2], 0.0);

        backend.begin();
        backend.fill_gaussian_shadow_with_spread(
            Rect::new(20.0, 20.0, 40.0, 20.0),
            Color::rgba(0.0, 0.0, 0.0, 0.5),
            4.0,
            (0.0, 0.0),
            0.0,
            0.0,
        );
        assert_eq!(backend.instances.len(), 1);
        assert!(backend.layers.is_empty());
    }

    #[test]
    fn d3d_invalid_and_too_deep_layers_fail_closed_and_stay_paired() {
        let mut backend = backend();
        backend.begin();
        let base_clips = backend.state.clips().to_vec();

        assert!(!backend.push_layer(Rect::new(f32::NAN, 0.0, 10.0, 10.0), 0.5));
        backend.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
        backend.pop_layer();
        assert_eq!(backend.state.clips(), base_clips.as_slice());

        assert!(!backend.push_layer(Rect::ZERO, 0.5));
        backend.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
        backend.pop_layer();
        assert!(backend.instances.is_empty());
        assert!(backend.layers.is_empty());

        for depth in 0..super::MAX_LAYER_DEPTH {
            assert!(backend.push_layer(Rect::new(0.0, 0.0, 320.0, 200.0), 1.0));
            backend.fill_rect(Rect::new(depth as f32, 0.0, 1.0, 1.0), Color::WHITE);
        }
        assert!(!backend.push_layer(Rect::new(0.0, 0.0, 320.0, 200.0), 1.0));
        backend.fill_rect(Rect::new(8.0, 0.0, 1.0, 1.0), Color::WHITE);
        backend.pop_layer();
        assert_eq!(backend.instances.len(), super::MAX_LAYER_DEPTH);
        backend.fill_rect(Rect::new(9.0, 0.0, 1.0, 1.0), Color::WHITE);
        for _ in 0..super::MAX_LAYER_DEPTH {
            backend.pop_layer();
        }
        assert_eq!(backend.instances.len(), super::MAX_LAYER_DEPTH + 1);
        assert_eq!(backend.layers.len(), super::MAX_LAYER_DEPTH);
        assert_eq!(backend.state.clips(), base_clips.as_slice());
    }

    #[test]
    fn d3d_build_batches_discards_unclosed_layer_content() {
        let mut backend = backend();
        backend.begin();
        backend.fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), Color::WHITE);
        assert!(backend.push_layer(Rect::new(0.0, 0.0, 100.0, 100.0), 0.5));
        backend.fill_rect(Rect::new(10.0, 10.0, 5.0, 5.0), Color::WHITE);
        assert!(backend.push_layer(Rect::new(0.0, 0.0, 50.0, 50.0), 0.5));
        backend.fill_rect(Rect::new(20.0, 20.0, 5.0, 5.0), Color::WHITE);
        backend.pop_layer();
        assert_eq!(backend.layers.len(), 1);

        assert_eq!(backend.build_batches(), 1);
        assert_eq!(backend.instances.len(), 1);
        assert!(backend.layers.is_empty());
        assert!(backend.layer_ops.is_empty());
        assert_eq!(backend.state.clips().len(), 1);

        let src = include_str!("mod.rs");
        let start = src.find("fn draw_image(").expect("draw_image 存在");
        let body = &src[start..start + 300];
        assert!(
            body.contains("if self.suppressed_layers > 0"),
            "无效图层内不得给被丢弃图片留下 image_marks"
        );
    }

    #[test]
    fn d3d_stroke_rect_records_non_overlapping_bands() {
        let mut backend = backend();
        backend.begin();
        backend.stroke_rect(
            Rect::new(2.0, 2.0, 10.0, 10.0),
            Color::rgba(1.0, 1.0, 1.0, 0.5),
            2.0,
        );
        let geometry = backend
            .instances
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
    }
}

#[cfg(test)]
mod clip_opacity_contract_tests {
    use super::D3dBackend;
    use y901_render::{cell_metrics_for, FontEngine, MyFontEngine};
    use y901_ui::{Color, Rect, RenderCtx, Size};

    fn backend() -> D3dBackend {
        let (cell_w, cell_h) = cell_metrics_for(16.0);
        let engine: Box<dyn FontEngine> = Box::new(
            MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cell_w, cell_h))
                .expect("fixture font engine"),
        );
        D3dBackend::uninitialized_for_test(
            320,
            200,
            engine,
            Size::new(320.0, 200.0),
            Size::new(cell_w, cell_h),
        )
    }

    #[test]
    fn nested_clips_intersect_and_non_finite_inputs_fail_closed() {
        let mut backend = backend();
        backend.begin();
        backend.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0));
        backend.push_clip(Rect::new(25.0, 10.0, 50.0, 100.0));
        backend.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
        assert_eq!(backend.instances.len(), 1);
        assert_eq!(backend.instances[0].pos, [25.0, 10.0]);
        assert_eq!(backend.instances[0].size, [25.0, 40.0]);

        backend.pop_clip();
        backend.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
        assert_eq!(backend.instances.len(), 2);
        assert_eq!(backend.instances[1].pos, [0.0, 0.0]);
        assert_eq!(backend.instances[1].size, [50.0, 50.0]);

        backend.push_clip(Rect::new(f32::NAN, 0.0, 10.0, 10.0));
        backend.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
        backend.pop_clip();
        backend.fill_rect(Rect::new(f32::NAN, 0.0, 100.0, 100.0), Color::WHITE);
        backend.fill_rect(Rect::new(0.0, 0.0, f32::INFINITY, 100.0), Color::WHITE);
        assert_eq!(
            backend.instances.len(),
            2,
            "NaN 裁剪/矩形与无穷宽度不得产生实例"
        );

        backend.push_opacity(f32::NAN);
        backend.fill_rect(Rect::new(1.0, 2.0, 3.0, 4.0), Color::WHITE);
        assert_eq!(backend.instances.len(), 3);
        assert_eq!(
            backend.instances[2].params[3], 0.0,
            "NaN 透明度必须 fail closed 为 0"
        );
        assert!(backend.instances[2].params.iter().all(|v| v.is_finite()));
    }
}

#[cfg(test)]
mod gfx_layout_tests {
    /// `GfxInstance` 与 GPU 顶点结构必须逐字节一致。
    ///
    /// 布局错位的后果不是"画面难看"，而是**整屏乱码**——
    /// 这是本仓库里少数必须用测试钉死的不变量。
    #[test]
    fn gfx_instance_layout_matches_d3d_instance() {
        use y901_runtime::gfx::GfxInstance;
        assert_eq!(
            std::mem::size_of::<GfxInstance>(),
            std::mem::size_of::<super::Instance>(),
            "GfxInstance 与 d3d11::Instance 大小不一致"
        );
        // 96 = pos(8) + size(8) + uv(16) + color(16) + color_end(16) + gradient(16) + params(16)
        assert_eq!(std::mem::size_of::<GfxInstance>(), 96);
        // 大小相同但字段错位同样会乱码：逐个字段喂不同值再比对
        let a = GfxInstance {
            pos: [1.0, 2.0],
            size: [3.0, 4.0],
            uv_rect: [5.0, 6.0, 7.0, 8.0],
            color: [9.0, 10.0, 11.0, 12.0],
            color_end: [13.0, 14.0, 15.0, 16.0],
            gradient: [17.0, 18.0, 1.0, 19.0],
            params: [20.0, 21.0, 22.0, 23.0],
        };
        let b = super::to_gpu_instance(&a);
        assert_eq!(b.pos, a.pos);
        assert_eq!(b.size, a.size);
        assert_eq!(b.uv_rect, a.uv_rect);
        assert_eq!(b.color, a.color);
        assert_eq!(b.color_end, a.color_end, "渐变终点色必须逐字节传递");
        assert_eq!(b.gradient, a.gradient, "渐变参数必须逐字节传递");
        assert_eq!(b.params, a.params, "圆角参数必须逐字节传递");
    }

    #[test]
    fn clipped_gradient_instance_keeps_original_basis_phase() {
        let inst = super::Instance::gradient_rect_with_basis(
            [50.0, 0.0],
            [50.0, 100.0],
            [0.0, 0.0],
            [100.0, 100.0],
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 0.0],
        );
        assert_eq!(inst.pos, [50.0, 0.0]);
        assert_eq!(inst.size, [50.0, 100.0]);
        assert!((inst.gradient[0] - 0.01).abs() < 1e-6);
        assert!((inst.gradient[3] - 0.5).abs() < 1e-6);
        assert!((inst.pos[0] * inst.gradient[0] + inst.gradient[3] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn clipped_gradient_round_instance_keeps_basis_and_radius() {
        let mut inst = super::Instance::gradient_rect_with_basis(
            [50.0, 0.0],
            [50.0, 100.0],
            [0.0, 0.0],
            [100.0, 100.0],
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 0.0],
        );
        inst.params = [
            12.0_f32.clamp(0.0, 50.0_f32.min(100.0) * 0.5),
            1.0,
            0.0,
            1.0,
        ];
        assert!((inst.gradient[3] - 0.5).abs() < 1e-6);
        assert_eq!(inst.params[0], 12.0);
    }
}

/// 真机测试：设备重建后图集必须被重传。
///
/// 需要真实窗口 + D3D11 设备，CI 跑不了，所以 `#[ignore]`。
/// 手动运行：`cargo test -p y901-backend-win32 -- --ignored rebuild_reuploads_atlas`
#[cfg(test)]
mod rebuild_atlas_tests {
    /// 真机条件缺失时留痕跳过：默认 `#[ignore]`，但 `--ignored` 运行时也不能静默算通过。
    fn skip(reason: &str) {
        let path = std::env::temp_dir().join("y901-test-skips.txt");
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
        writeln!(f, "SKIP[GPU]: backend_rebuild_atlas {reason}")
            .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
        eprintln!("SKIP[GPU]: backend_rebuild_atlas {reason}");
    }

    #[test]
    #[ignore = "需要真实窗口与 D3D11 设备"]
    fn rebuild_reuploads_atlas() {
        let mut window = match crate::Window::create(&y901_runtime::Options::default()) {
            Ok(w) => w,
            Err(err) => {
                skip(&format!("无法创建窗口（需要交互式桌面）：{err}"));
                return;
            }
        };
        assert!(
            window
                .d3d_atlas_uploaded_for_test()
                .expect("Window::create 必须创建 D3D11 后端"),
            "初次创建后应已有图集"
        );

        window.rebuild_d3d_backend_for_test().expect("rebuild");
        assert!(
            window
                .d3d_atlas_uploaded_for_test()
                .expect("rebuild 后 Window 必须仍有 D3D11 后端"),
            "rebuild 后必须重新上传图集，否则采样空纹理"
        );
    }
}

#[cfg(test)]
mod rebuild_source_tests {
    /// 结构测试：`rebuild` 必须委托给会全量重传图集的统一重建路径。
    ///
    /// 为什么不是行为测试：真实 rebuild 需要 GPU 设备，CI/无显卡环境跑不了。
    /// 这条测试是"误删防线"：有人删掉重传逻辑时它会红。
    /// 已知弱点：改注释也可能骗过它（源码级匹配的通病）。
    #[test]
    fn rebuild_calls_update_atlas() {
        let src = include_str!("mod.rs");
        let body_of = |header: &str| -> &str {
            let start = src.find(header).expect("目标方法存在");
            let rest = &src[start..];
            let end = rest[1..]
                .find("\n    fn ")
                .map(|i| i + 1)
                .unwrap_or(rest.len());
            &rest[..end]
        };
        let body = body_of("fn rebuild(&mut self");
        assert!(
            body.contains("rebuild_gfx_resources"),
            "rebuild 必须走统一重建路径，body:\n{body}"
        );
        let helper = body_of("unsafe fn rebuild_gfx_resources");
        assert!(
            helper.contains("update_atlas"),
            "统一重建路径必须重传图集，否则设备重建后整屏缺字：\n{helper}"
        );
        assert!(
            helper.contains("true"),
            "重传时必须 reset=true（全量重传），body:\n{helper}"
        );
    }

    #[test]
    fn device_rebuild_atlas_reupload_failure_is_reported() {
        let src = include_str!("mod.rs");
        let start = src
            .find("unsafe fn present_with_delta(")
            .expect("D3dBackend::present_with_delta 存在");
        let rest = &src[start..];
        let end = rest[1..]
            .find("\n    pub fn take_present_sync_log")
            .map(|i| i + 1)
            .expect("take_present_sync_log 紧随 present_with_delta");
        let body = &rest[..end];

        assert!(
            !body.contains("atlas re-upload failed"),
            "设备重建后的图集重传失败不得只打日志后继续渲染"
        );
        let report = body
            .find("设备重建后图集重传失败：{err}")
            .expect("必须把重建后的图集重传错误作为 present Err 返回");
        let prefix = &body[..report];
        let branch_start = prefix
            .rfind("Err(err) =>")
            .expect("图集重传失败必须位于明确的 Err(err) 分支");
        let branch = &prefix[branch_start..];
        assert!(
            branch.contains("self.stats = None;"),
            "图集重传失败返回 Err 前必须丢弃半帧统计：\n{body}"
        );
        assert!(
            branch.contains("return Err(format!("),
            "图集重传失败必须向上传播，不得吞掉：\n{body}"
        );
    }
}

#[cfg(test)]
mod atlas_contract_tests {
    use super::*;
    use y901_runtime::gfx::{BackendCall, Frame, RecordingBackend, RenderBackend};

    fn frame_for(delta: &AtlasDelta) -> Frame {
        Frame {
            instances: Vec::new(),
            atlas_size: delta.size,
            atlas_updates: delta
                .updates
                .iter()
                .map(|update| y901_runtime::gfx::AtlasUpdate {
                    x: update.x,
                    y: update.y,
                    w: update.w,
                    h: update.h,
                })
                .collect(),
            atlas_reset: delta.reset,
        }
    }

    #[test]
    fn recording_backend_and_d3d_plan_see_the_same_delta() {
        let delta = AtlasDelta::from_parts(
            64,
            false,
            vec![
                AtlasUpdate {
                    x: 1,
                    y: 2,
                    w: 3,
                    h: 4,
                },
                AtlasUpdate {
                    x: 8,
                    y: 9,
                    w: 10,
                    h: 11,
                },
            ],
        );
        let plan = plan_atlas_upload(&delta)
            .expect("合法增量")
            .expect("有更新");
        assert!(!plan.full);

        let mut recording = RecordingBackend::new();
        recording.present(&frame_for(&delta)).expect("mock present");
        assert_eq!(
            recording.calls.last(),
            Some(&BackendCall::Present {
                instances: 0,
                atlas_size: 64,
                atlas_updates: 2,
                atlas_reset: false,
            })
        );
        let recorded = recording.last_frame.as_ref().expect("last frame");
        let recorded_rects: Vec<(u32, u32, u32, u32)> = recorded
            .atlas_updates
            .iter()
            .map(|update| (update.x, update.y, update.w, update.h))
            .collect();
        assert_eq!(
            plan.rects, recorded_rects,
            "D3D11 上传计划与 RecordingBackend 必须看到同一组矩形"
        );
    }

    #[test]
    fn full_rect_normalizes_to_reset_for_both_paths() {
        let delta = AtlasDelta::from_parts(
            16,
            false,
            vec![AtlasUpdate {
                x: 0,
                y: 0,
                w: 16,
                h: 16,
            }],
        );
        assert!(delta.reset, "整张图集矩形必须先归一化为 reset");
        let plan = plan_atlas_upload(&delta)
            .expect("合法增量")
            .expect("full upload");
        assert!(plan.full);
        assert!(plan.rects.is_empty());

        let mut recording = RecordingBackend::new();
        recording.present(&frame_for(&delta)).expect("mock present");
        assert_eq!(
            recording.calls.last(),
            Some(&BackendCall::Present {
                instances: 0,
                atlas_size: 16,
                atlas_updates: 0,
                atlas_reset: true,
            })
        );
    }

    #[test]
    fn frame_atlas_size_mismatch_is_rejected() {
        let frame = Frame {
            atlas_size: 32,
            ..Frame::default()
        };
        let err = frame_atlas_delta(&frame, 64).expect_err("尺寸不一致必须报错");
        assert!(err.contains("不一致"), "{err}");

        let frame = Frame {
            atlas_size: 0,
            atlas_reset: true,
            ..Frame::default()
        };
        let delta = frame_atlas_delta(&frame, 64).expect("0 = 未声明，应回退到 provider");
        assert_eq!(delta.size, 64);
        assert!(delta.reset);
    }

    #[test]
    fn out_of_bounds_delta_is_rejected_by_backend_plan() {
        let delta = AtlasDelta {
            size: 16,
            reset: false,
            updates: vec![AtlasUpdate {
                x: 15,
                y: 0,
                w: 2,
                h: 2,
            }],
        };
        let err = plan_atlas_upload(&delta).expect_err("越界矩形必须报错");
        assert!(err.contains("越界"), "{err}");
    }
}

#[cfg(test)]
mod image_geometry_tests {
    use super::clip_image_quad;
    use y901_ui::Rect;

    fn assert_close(actual: [f32; 4], expected: [f32; 4]) {
        for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a - e).abs() < 1e-6,
                "uv[{i}] 不匹配：actual={actual:?} expected={expected:?}"
            );
        }
    }

    #[test]
    fn fully_visible_image_keeps_the_full_uv() {
        let (area, uv) = clip_image_quad(
            Rect::new(0.0, 0.0, 100.0, 50.0),
            Rect::new(0.0, 0.0, 10.0, 5.0),
            Rect::new(0.0, 0.0, 160.0, 120.0),
            10,
            5,
        )
        .expect("完全可见");
        assert_eq!(area, Rect::new(0.0, 0.0, 100.0, 50.0));
        assert_close(uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn right_half_clip_crops_the_source_instead_of_refitting() {
        let (area, uv) = clip_image_quad(
            Rect::new(0.0, 0.0, 100.0, 50.0),
            Rect::new(0.0, 0.0, 10.0, 5.0),
            Rect::new(50.0, 0.0, 50.0, 50.0),
            10,
            5,
        )
        .expect("右半可见");
        assert_eq!(area, Rect::new(50.0, 0.0, 50.0, 50.0));
        assert_close(uv, [0.5, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn left_half_clip_crops_the_source_to_the_left_half() {
        let (area, uv) = clip_image_quad(
            Rect::new(0.0, 0.0, 100.0, 50.0),
            Rect::new(0.0, 0.0, 10.0, 5.0),
            Rect::new(0.0, 0.0, 50.0, 50.0),
            10,
            5,
        )
        .expect("左半可见");
        assert_eq!(area, Rect::new(0.0, 0.0, 50.0, 50.0));
        assert_close(uv, [0.0, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn cover_source_offset_is_preserved_through_clipping() {
        let (area, uv) = clip_image_quad(
            Rect::new(0.0, 0.0, 100.0, 100.0),
            Rect::new(25.0, 0.0, 50.0, 100.0),
            Rect::new(60.0, 0.0, 40.0, 100.0),
            100,
            100,
        )
        .expect("Cover 可见");
        assert_eq!(area, Rect::new(60.0, 0.0, 40.0, 100.0));
        assert_close(uv, [0.55, 0.0, 0.75, 1.0]);
    }

    #[test]
    fn outside_or_zero_size_is_dropped() {
        assert!(clip_image_quad(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(20.0, 20.0, 10.0, 10.0),
            10,
            10,
        )
        .is_none());
        assert!(clip_image_quad(
            Rect::new(0.0, 0.0, 0.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            10,
            10,
        )
        .is_none());
    }

    #[test]
    fn non_finite_image_inputs_are_dropped() {
        assert!(clip_image_quad(
            Rect::new(f32::NAN, 0.0, 10.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            10,
            10,
        )
        .is_none());
        assert!(clip_image_quad(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(f32::NAN, 0.0, 10.0, 10.0),
            10,
            10,
        )
        .is_none());
    }
}

#[cfg(test)]
mod clip_quad_tests {
    use super::clip_quad;
    use y901_ui::{Pos, Rect};

    /// 完全在裁剪框内：原样返回（UV 不变）。
    #[test]
    fn inside_is_unchanged() {
        let q = clip_quad(
            Pos::new(10.0, 10.0),
            [8.0, 16.0],
            [0.0, 0.0, 0.1, 0.2],
            Rect::new(0.0, 0.0, 100.0, 100.0),
        )
        .expect("应保留");
        assert_eq!(q.pos, Pos::new(10.0, 10.0));
        assert_eq!(q.size, [8.0, 16.0]);
        assert_eq!(q.uv, [0.0, 0.0, 0.1, 0.2]);
    }

    /// 完全在框外：丢弃（这就是"文字画到标题栏外"的修复点）。
    #[test]
    fn outside_is_dropped() {
        let q = clip_quad(
            Pos::new(-50.0, -50.0),
            [8.0, 16.0],
            [0.0, 0.0, 0.1, 0.2],
            Rect::new(0.0, 0.0, 100.0, 100.0),
        );
        assert!(q.is_none(), "框外字形必须丢弃");
    }

    /// 顶部越界一半：高度减半，V 坐标同步减半（UV 重映射正确）。
    #[test]
    fn partial_top_overflow_shrinks_and_remaps_uv() {
        // 字形在 y=-8，高 16 → 上半 8px 在框外
        let q = clip_quad(
            Pos::new(10.0, -8.0),
            [8.0, 16.0],
            [0.0, 0.0, 0.1, 1.0],
            Rect::new(0.0, 0.0, 100.0, 100.0),
        )
        .expect("部分可见应保留");
        assert_eq!(q.pos.y, 0.0, "裁剪后应从 y=0 开始");
        assert!(
            (q.size[1] - 8.0).abs() < 1e-4,
            "高度应减半，实际 {}",
            q.size[1]
        );
        // 原来 v 从 0..1，被切掉上半 → 剩下的 v 是 0.5..1.0
        assert!(
            (q.uv[1] - 0.5).abs() < 1e-4,
            "v0 应为 0.5，实际 {}",
            q.uv[1]
        );
        assert!(
            (q.uv[3] - 1.0).abs() < 1e-4,
            "v1 应为 1.0，实际 {}",
            q.uv[3]
        );
    }

    /// 零尺寸不产生实例（避免除零 / 退化四边形）。
    #[test]
    fn zero_size_is_dropped() {
        assert!(clip_quad(
            Pos::new(0.0, 0.0),
            [0.0, 10.0],
            [0.0, 0.0, 1.0, 1.0],
            Rect::new(0.0, 0.0, 100.0, 100.0)
        )
        .is_none());
    }

    #[test]
    fn non_finite_inputs_are_dropped() {
        let clip = Rect::new(0.0, 0.0, 100.0, 100.0);
        let uv = [0.0, 0.0, 0.1, 0.2];
        assert!(clip_quad(Pos::new(f32::NAN, 0.0), [8.0, 16.0], uv, clip).is_none());
        assert!(clip_quad(Pos::new(0.0, 0.0), [f32::INFINITY, 16.0], uv, clip).is_none());
        assert!(clip_quad(
            Pos::new(0.0, 0.0),
            [8.0, 16.0],
            uv,
            Rect::new(0.0, 0.0, f32::NAN, 100.0)
        )
        .is_none());
    }
}

#[cfg(test)]
mod render_stats_tests {
    use super::{Acc, BackendAcc, GPU_TIMER_UNAVAILABLE};
    use std::time::Duration;
    use y901_runtime::render_stats::{BackendKind, RenderStats, StageId, StageTimes};

    // ---- 累计器的三态语义（本轮核心：不得用 `> ZERO` 推断执行）----

    #[test]
    fn acc_not_seen_stays_unmeasured() {
        let acc = Acc::default();
        assert!(!acc.seen());
        let mut times = StageTimes::default();
        acc.flush(&mut times, StageId::Upload);
        assert!(
            times.get(StageId::Upload).is_none(),
            "从未执行过的阶段必须保持 None（不能写 0）"
        );
    }

    #[test]
    fn acc_zero_duration_is_written_as_zero() {
        let mut acc = Acc::default();
        acc.add(Duration::ZERO);
        assert!(acc.seen(), "执行过（哪怕耗时为 0）必须被标记为 seen");
        let mut times = StageTimes::default();
        acc.flush(&mut times, StageId::Upload);
        assert_eq!(
            times.get(StageId::Upload),
            Some(Duration::ZERO),
            "执行了但耗时为零 → 写成 Some(ZERO)，与 None 严格区分"
        );
    }

    #[test]
    fn acc_accumulates_disjoint_intervals() {
        // 模拟设备丢失重试：两段不连续区间必须**相加**，不是取最后一段。
        let mut acc = Acc::default();
        acc.add(Duration::from_micros(7));
        acc.add(Duration::from_micros(11));
        let mut times = StageTimes::default();
        acc.flush(&mut times, StageId::BackendSubmit);
        assert_eq!(
            times.get(StageId::BackendSubmit),
            Some(Duration::from_micros(18))
        );
    }

    #[test]
    fn acc_zero_segment_inside_a_retry_does_not_lose_the_other_segment() {
        // 首次 Present 在设备丢失时立即失败（≈0），第二段才是真实阻塞。
        let mut acc = Acc::default();
        acc.add(Duration::ZERO);
        acc.add(Duration::from_micros(3));
        let mut times = StageTimes::default();
        acc.flush(&mut times, StageId::PresentBlocking);
        assert_eq!(
            times.get(StageId::PresentBlocking),
            Some(Duration::from_micros(3)),
            "0 段不得抹掉另一段"
        );
    }

    // ---- 累计器 → RenderStats 的收口 ----

    #[test]
    fn flush_into_writes_only_executed_stages_and_all_counters() {
        let mut acc = BackendAcc::default();
        acc.submit.add(Duration::from_micros(5));
        acc.gpu_execute.add(Duration::from_micros(2));
        acc.atlas_bytes = 4096;
        acc.drawn = Some(12);
        acc.batch_count = Some(3);
        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);

        assert_eq!(
            s.stages.get(StageId::BackendSubmit),
            Some(Duration::from_micros(5))
        );
        assert_eq!(
            s.stages.get(StageId::GpuExecute),
            Some(Duration::from_micros(2)),
            "GPU 阶段有真实测量值时必须写入"
        );
        // 没执行的两个阶段必须保持 None。
        assert!(s.stages.get(StageId::Upload).is_none());
        assert!(s.stages.get(StageId::PresentBlocking).is_none());
        assert_eq!(s.counters.atlas_upload_bytes, 4096);
        assert_eq!(s.counters.instance_drawn, 12);
        assert_eq!(s.counters.batch_count, 3);
    }

    #[test]
    fn flush_into_never_writes_compositor() {
        // 合成器永远不可测：`flush_into` 里根本没有这个 StageId。
        let mut acc = BackendAcc::default();
        acc.submit.add(Duration::from_micros(1));
        acc.present.add(Duration::from_micros(2));
        acc.upload.add(Duration::from_micros(3));
        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);
        assert!(s.stages.get(StageId::Compositor).is_none());
        // 且整份数据能通过自检（说明没有自相矛盾）。
        assert_eq!(s.validate(), Ok(()));
    }

    #[test]
    fn flush_into_explains_gpu_query_failure_instead_of_writing_zero() {
        let mut acc = BackendAcc::default();
        acc.submit.add(Duration::from_micros(1));
        acc.gpu_failed = true;
        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);

        assert!(
            s.stages.get(StageId::GpuExecute).is_none(),
            "查询失败不得写 0（或任何伪测量值）"
        );
        assert_eq!(
            s.stage(StageId::GpuExecute),
            y901_runtime::render_stats::Stage::Unavailable(
                "D3D11 timestamp 查询不可用（创建/GetData 失败或 GPU 时钟不连续），本帧不伪造执行耗时"
            )
        );
        assert_eq!(s.validate(), Ok(()));
    }

    #[test]
    fn flush_into_does_not_mask_a_successful_measurement_with_failure_reason() {
        // 设备丢失重试：第一次查询失败、第二次成功，仍应交付真实测量值。
        let mut acc = BackendAcc::default();
        acc.gpu_execute.add(Duration::from_micros(4));
        acc.gpu_failed = true;
        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);
        assert_eq!(
            s.stage(StageId::GpuExecute),
            y901_runtime::render_stats::Stage::Measured(Duration::from_micros(4))
        );
    }

    #[test]
    fn gpu_attempt_rollback_discards_rejected_timing() {
        // 首次 attempt 已量到 4µs 但被 Present 设备丢失淘汰；回滚后只保留
        // 重试 attempt 的 7µs，不能相加成 11µs。
        let mut acc = BackendAcc::default();
        let baseline = acc.snapshot_gpu_attempt();
        acc.gpu_execute.add(Duration::from_micros(4));
        acc.gpu_failed = true;
        acc.rollback_gpu_attempt(baseline);

        assert!(
            !acc.gpu_execute.seen(),
            "被淘汰 attempt 的 GPU 时长必须清掉"
        );
        assert!(!acc.gpu_failed, "被淘汰 attempt 的失败状态必须清掉");

        acc.gpu_execute.add(Duration::from_micros(7));
        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);
        assert_eq!(
            s.stage(StageId::GpuExecute),
            y901_runtime::render_stats::Stage::Measured(Duration::from_micros(7))
        );
    }

    #[test]
    fn gpu_attempt_rollback_preserves_non_gpu_accumulators() {
        let mut acc = BackendAcc::default();
        acc.upload.add(Duration::from_micros(2));
        acc.submit.add(Duration::from_micros(3));
        acc.present.add(Duration::from_micros(5));
        acc.drawn = Some(12);
        acc.batch_count = Some(4);
        acc.atlas_bytes = 4096;
        let baseline = acc.snapshot_gpu_attempt();
        acc.gpu_execute.add(Duration::from_micros(7));
        acc.gpu_failed = true;
        acc.rollback_gpu_attempt(baseline);

        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);
        assert_eq!(
            s.stages.get(StageId::Upload),
            Some(Duration::from_micros(2))
        );
        assert_eq!(
            s.stages.get(StageId::BackendSubmit),
            Some(Duration::from_micros(3))
        );
        assert_eq!(
            s.stages.get(StageId::PresentBlocking),
            Some(Duration::from_micros(5))
        );
        assert_eq!(s.counters.instance_drawn, 12);
        assert_eq!(s.counters.batch_count, 4);
        assert_eq!(s.counters.atlas_upload_bytes, 4096);
    }

    #[test]
    fn gpu_attempt_rollback_retains_unavailable_on_retry_query_failure() {
        // 首次 attempt 的测量被回滚；重试查询失败且没有成功测量，仍必须
        // 通过 gpu_failed -> frame_unavailable 解释，而不是伪造 0。
        let mut acc = BackendAcc::default();
        let baseline = acc.snapshot_gpu_attempt();
        acc.gpu_execute.add(Duration::from_micros(4));
        acc.gpu_failed = true;
        acc.rollback_gpu_attempt(baseline);
        acc.gpu_failed = true;

        let mut s = RenderStats::new(1, BackendKind::D3d11);
        acc.flush_into(&mut s);
        assert!(s.stages.get(StageId::GpuExecute).is_none());
        assert_eq!(
            s.stage(StageId::GpuExecute),
            y901_runtime::render_stats::Stage::Unavailable(
                "D3D11 timestamp 查询不可用（创建/GetData 失败或 GPU 时钟不连续），本帧不伪造执行耗时"
            )
        );
        assert_eq!(s.frame_unavailable, GPU_TIMER_UNAVAILABLE);
        assert_eq!(s.validate(), Ok(()));
    }

    #[test]
    fn acc_is_copy_and_default_is_empty() {
        // 累计器必须能零成本重置（`BackendAcc::default()` 不分配、不读时钟）。
        let acc = BackendAcc {
            submit: {
                let mut a = Acc::default();
                a.add(Duration::from_micros(1));
                a
            },
            ..BackendAcc::default()
        };
        let reset = BackendAcc::default();
        assert!(acc.submit.seen());
        assert!(!reset.submit.seen());
        assert!(!reset.upload.seen());
        assert!(!reset.gpu_execute.seen());
        assert!(!reset.gpu_failed);
        assert!(!reset.present.seen());
        assert!(reset.drawn.is_none());
        assert_eq!(reset.atlas_bytes, 0);
    }
}

#[cfg(test)]
mod batch_plan_tests {
    use super::{plan_batches, Batch};

    fn tuples(batches: &[Batch]) -> Vec<(u32, u32, Option<u64>)> {
        batches
            .iter()
            .map(|b| (b.start, b.count, b.image))
            .collect()
    }

    /// 批次必须按实例提交顺序覆盖整帧：图集 gap → 图片 → 图集 gap。
    /// 重排会改变重叠元素的层次，因此这里逐项钉死 start/count/纹理。
    #[test]
    fn plan_preserves_gap_image_gap_order() {
        let mut out = Vec::new();
        plan_batches(6, &[(2, 2, 7), (5, 1, 9)], &mut out);

        assert_eq!(
            tuples(&out),
            vec![(0, 2, None), (2, 2, Some(7)), (4, 1, None), (5, 1, Some(9)),]
        );
        assert_eq!(
            out.iter().map(|b| b.count).sum::<u32>(),
            6,
            "所有批次必须恰好覆盖全部实例，不重不漏"
        );
    }

    /// 空帧、整帧单张图片、零长度标记三种边界不得产生空批次。
    #[test]
    fn plan_skips_zero_count_marks_and_handles_empty_frames() {
        let mut out = Vec::new();
        plan_batches(0, &[], &mut out);
        assert!(out.is_empty());

        plan_batches(3, &[(0, 3, 1)], &mut out);
        assert_eq!(tuples(&out), vec![(0, 3, Some(1))]);

        plan_batches(3, &[(1, 0, 5)], &mut out);
        assert_eq!(tuples(&out), vec![(0, 1, None), (1, 2, None)]);
        assert!(
            out.iter().all(|b| b.count > 0),
            "零长度图片标记不得生成 count=0 的图片批次"
        );
    }

    /// 复用缓冲区：第二次规划在容量足够时不得重新分配。
    #[test]
    fn plan_reuses_the_existing_allocation() {
        let mut out = Vec::new();
        plan_batches(6, &[(2, 2, 7), (5, 1, 9)], &mut out);
        let capacity = out.capacity();
        let pointer = out.as_ptr();

        plan_batches(2, &[(0, 1, 3)], &mut out);

        assert_eq!(
            out.as_ptr(),
            pointer,
            "容量足够时 plan_batches 不得重新分配批次缓冲"
        );
        assert_eq!(out.capacity(), capacity);
        assert_eq!(tuples(&out), vec![(0, 1, Some(3)), (1, 1, None)]);
    }
}

#[cfg(all(test, feature = "shaping"))]
mod shaped_text_tests {
    use std::cell::{Cell, RefCell};

    use super::{
        build_shaped_layout, build_shaped_layout_report_directional,
        build_shaped_layout_report_with_runs, line_font_metrics_directional_for,
        line_font_metrics_with_runs_for, shaped_caret_offset_for, shaped_caret_x_for,
        shaped_layout_report_for_directional, shaped_layout_slot, shaped_line_full_for_directional,
        shaped_line_metrics_for, shaped_line_size, shaped_px, shaping_engine_route,
        shaping_metrics_must_fail_closed, styled_font_request, styled_request_or_legacy,
        typography_legacy_text_style, ui_runs_to_shaping_runs, CachedShapedLayout, D3dBackend,
        ShapedLayoutCache, ShapingEngineRoute, ShapingEngineStatus, SHAPED_LAYOUT_SLOTS,
    };
    use y901_render::{FontEngine, MyFontEngine};
    use y901_ui::{
        Color, FontFallback, FontFamily, FontGeneration, FontLanguage, FontStretch, FontStyle,
        FontWeight, Pos, RenderCtx, Size, TextDirection, TextLayoutReportLookup, TextMetrics,
        TextRun, TextStyle, TypographyStyle,
    };

    fn engine() -> MyFontEngine {
        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        MyFontEngine::new(crate::test_fonts::latin(), 16.0, Size::new(cw, ch))
            .expect("自研字体引擎")
    }

    fn locale_backend() -> D3dBackend {
        use std::sync::Arc;

        use y901_render::backend_font::{
            FaceSlot, FontCatalog, FontContext, FontSelectionRequest, VariationKey,
        };
        use y901_ui::{FontFamily, FontStyle, FontWeight};

        let (cw, ch) = y901_render::cell_metrics_for(16.0);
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
        let engine = MyFontEngine::from_font_context_with_request(&context, &request, 16.0, cell)
            .expect("locale engine");
        let mut backend = D3dBackend::uninitialized_for_test(
            320,
            80,
            Box::new(engine),
            Size::new(320.0, 80.0),
            cell,
        );
        backend.font_context = context;
        backend
    }

    #[test]
    fn styled_recovery_request_preserves_every_typography_axis() {
        let fallback = FontFallback::new([
            FontFamily::new("Explicit Fallback"),
            FontFamily::new("Second Fallback"),
        ]);
        let style = TypographyStyle::new("Recovery Family")
            .with_size(21.0)
            .with_weight(FontWeight::new(650).expect("valid weight"))
            .with_style(FontStyle::Oblique)
            .with_stretch(FontStretch::CONDENSED)
            .with_fallback(fallback.clone())
            .with_language(FontLanguage::parse("tr").expect("valid language tag"));

        let request = styled_font_request(&style);
        assert_eq!(request.family(), style.family());
        assert_eq!(request.weight(), style.weight());
        assert_eq!(request.style(), style.style());
        assert_eq!(request.stretch(), style.stretch());
        assert_eq!(request.fallback(), &fallback);
        assert_eq!(request.language(), style.language());
    }

    #[test]
    fn styled_recovery_keeps_full_request_across_rebind_and_legacy_fails_closed() {
        let style = TypographyStyle::new("Recovery Family")
            .with_size(18.0)
            .with_weight(FontWeight::BOLD)
            .with_style(FontStyle::Italic)
            .with_stretch(FontStretch::EXPANDED)
            .with_language(FontLanguage::parse("tr").expect("valid language tag"));

        let mut catalog_backend = locale_backend();
        let request = styled_request_or_legacy(catalog_backend.text.as_ref(), &style)
            .expect("catalog-backed engine must keep the complete styled request");
        assert_eq!(request, styled_font_request(&style));

        let recovered_context =
            y901_render::backend_font::FontContext::new().expect("recovery font context");
        catalog_backend
            .text
            .rebind_font_context(recovered_context.identity())
            .expect("rebind catalog-backed engine");
        let rebound_request = styled_request_or_legacy(catalog_backend.text.as_ref(), &style)
            .expect("context rebind must preserve complete styled selection");
        assert_eq!(rebound_request, styled_font_request(&style));

        let legacy = engine();
        assert!(
            styled_request_or_legacy(&legacy, &style).is_none(),
            "legacy recovery must fail closed instead of presenting a partial styled request"
        );
        let projected = typography_legacy_text_style(&style);
        assert_eq!(projected.size, Some(18.0));
        assert!(projected.bold);
        assert!(projected.italic);
        assert!(!projected.underline);
        assert!(!projected.strike_through);
    }

    #[test]
    fn win32_styled_language_request_matches_locale_glyphs_and_submits_paint_instances() {
        use y901_ui::FontLanguage;

        let legacy = D3dBackend::uninitialized_for_test(
            320,
            80,
            Box::new(engine()),
            Size::new(320.0, 80.0),
            Size::new(
                y901_render::cell_metrics_for(16.0).0,
                y901_render::cell_metrics_for(16.0).1,
            ),
        );
        assert!(
            !TextMetrics::styled_metrics_supported(&legacy),
            "a contextless legacy engine must keep the legacy metric path"
        );

        let mut backend = locale_backend();
        assert!(
            TextMetrics::styled_metrics_supported(&backend),
            "a catalog-backed engine must enable styled per-call selection"
        );

        let neutral = TypographyStyle::new("Y901 Locale Test").with_size(16.0);
        let turkish = neutral
            .clone()
            .with_language(FontLanguage::parse("tr").expect("Turkish language tag"));
        let runs = [TextRun {
            range: 0..1,
            direction: TextDirection::Ltr,
        }];

        let neutral_layout = TextMetrics::shaped_line_full_directional_styled(
            &backend,
            "a",
            &neutral,
            TextDirection::Auto,
        )
        .expect("neutral Win32 styled layout");
        let turkish_layout = TextMetrics::shaped_line_full_directional_styled(
            &backend,
            "a",
            &turkish,
            TextDirection::Auto,
        )
        .expect("Turkish Win32 styled layout");
        assert_eq!(neutral_layout.glyphs.len(), 1);
        assert_eq!(turkish_layout.glyphs.len(), 1);
        assert_eq!(neutral_layout.glyphs[0].face, 0);
        assert_eq!(turkish_layout.glyphs[0].face, 0);
        assert_eq!(neutral_layout.glyphs[0].glyph, 1);
        assert_eq!(turkish_layout.glyphs[0].glyph, 2);

        let (turkish_runs, _) =
            TextMetrics::shaped_line_full_with_runs_styled(&backend, "a", &turkish, &runs)
                .expect("Turkish Win32 runs layout");
        assert_eq!(turkish_runs.glyphs.len(), 1);
        assert_eq!(turkish_runs.glyphs[0].glyph, 2);

        backend.begin();
        let text_style = TextStyle::fg(Color::rgba(0.25, 0.5, 0.75, 1.0));
        let width = RenderCtx::draw_text_line_styled(
            &mut backend,
            Pos::new(8.0, 4.0),
            12.0,
            "a",
            &text_style,
            &turkish,
            &runs,
            TextDirection::Ltr,
        );
        assert!(width > 0.0, "styled draw must report a positive advance");
        assert!(
            !backend.instances.is_empty(),
            "styled text must submit at least one glyph instance"
        );
        for instance in &backend.instances {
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

    fn style(px: Option<f32>) -> TextStyle {
        TextStyle {
            fg: Color::WHITE,
            size: px,
            ..TextStyle::default()
        }
    }

    fn generation() -> FontGeneration {
        FontGeneration::from_parts(1, 1).expect("valid generation")
    }

    /// 强制整簇走 face 1 的测试引擎。
    ///
    /// `face_for(char)` 故意只报告主面 0；如果 Win32 缓存又退回 char-level 选面，
    /// 生成的字形就会带 face 0。这样测试能直接抓住生产调用点回退。
    struct ClusterOnlyFaceEngine {
        inner: MyFontEngine,
        cluster_face: u16,
        char_face_calls: Cell<usize>,
        cluster_calls: RefCell<Vec<String>>,
    }

    impl ClusterOnlyFaceEngine {
        fn new(cluster_face: u16) -> Self {
            let (cw, ch) = y901_render::cell_metrics_for(16.0);
            let data = crate::test_fonts::latin();
            let mut inner =
                MyFontEngine::new(data.clone(), 16.0, Size::new(cw, ch)).expect("自研字体引擎");
            assert!(inner.push_fallback(data), "同字节回退面应可注册");
            Self {
                inner,
                cluster_face,
                char_face_calls: Cell::new(0),
                cluster_calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl FontEngine for ClusterOnlyFaceEngine {
        fn glyph(&mut self, ch: char) -> Option<&y901_render::font::GlyphInfo> {
            self.inner.glyph(ch)
        }

        fn cell_span(&self, ch: char) -> u32 {
            self.inner.cell_span(ch)
        }

        fn atlas(&self) -> &[u8] {
            self.inner.atlas()
        }

        fn atlas_size(&self) -> u32 {
            self.inner.atlas_size()
        }

        fn face_for(&self, _ch: char) -> Option<u16> {
            self.char_face_calls.set(self.char_face_calls.get() + 1);
            Some(0)
        }

        fn face_for_cluster(&self, cluster: &str) -> Option<u16> {
            self.cluster_calls.borrow_mut().push(cluster.to_owned());
            Some(self.cluster_face)
        }

        fn font_data_for(&self, face: u16) -> Option<&[u8]> {
            self.inner.font_data_for(face)
        }

        fn take_dirty(&mut self) -> (bool, Vec<y901_render::font::DirtyRect>) {
            self.inner.take_dirty()
        }

        fn begin_frame(&mut self) {
            self.inner.begin_frame();
        }

        fn ascent(&self) -> f32 {
            self.inner.ascent()
        }

        fn cell_width(&self) -> f32 {
            self.inner.cell_width()
        }

        fn cell_height(&self) -> f32 {
            self.inner.cell_height()
        }
    }

    /// 保留新 Typography 上下文身份，但拒绝所有 cluster 解析。
    ///
    /// 生产 shape 路径会因此获知严格失败；缓存必须返回 `None` 且不写入任何槽。
    struct FailingResolutionEngine {
        inner: MyFontEngine,
    }

    impl FailingResolutionEngine {
        fn new() -> Self {
            Self { inner: engine() }
        }
    }

    impl FontEngine for FailingResolutionEngine {
        fn glyph(&mut self, ch: char) -> Option<&y901_render::font::GlyphInfo> {
            self.inner.glyph(ch)
        }

        fn cell_span(&self, ch: char) -> u32 {
            self.inner.cell_span(ch)
        }

        fn atlas(&self) -> &[u8] {
            self.inner.atlas()
        }

        fn atlas_size(&self) -> u32 {
            self.inner.atlas_size()
        }

        fn take_dirty(&mut self) -> (bool, Vec<y901_render::font::DirtyRect>) {
            self.inner.take_dirty()
        }

        fn begin_frame(&mut self) {
            self.inner.begin_frame();
        }

        fn ascent(&self) -> f32 {
            self.inner.ascent()
        }

        fn descent(&self) -> f32 {
            self.inner.descent()
        }

        fn cell_width(&self) -> f32 {
            self.inner.cell_width()
        }

        fn cell_height(&self) -> f32 {
            self.inner.cell_height()
        }

        fn font_context_identity(&self) -> Option<y901_render::backend_font::FontContextIdentity> {
            FontEngine::font_context_identity(&self.inner)
        }

        fn shaping_identity(&self) -> y901_render::font::ShapingIdentity {
            self.inner.shaping_identity()
        }

        fn shaping_face(&self, face: u16) -> Option<y901_render::text::ShapingFace<'_>> {
            self.inner.shaping_face(face)
        }

        fn resolve_cluster(&self, _cluster: &str) -> Option<y901_render::font::ClusterResolution> {
            None
        }

        fn resolve_cluster_in_text(
            &self,
            _text: &str,
            _range: std::ops::Range<usize>,
        ) -> Option<y901_render::font::ClusterResolution> {
            None
        }

        fn resolve_cluster_in_text_with_runs(
            &self,
            _text: &str,
            _runs: &[y901_render::text::ShapingRun],
            _range: std::ops::Range<usize>,
        ) -> Option<y901_render::font::ClusterResolution> {
            None
        }

        fn resolve_cluster_in_text_directional(
            &self,
            _text: &str,
            _direction: TextDirection,
            _range: std::ops::Range<usize>,
        ) -> Option<y901_render::font::ClusterResolution> {
            None
        }
    }

    /// `measure_text` 与 `shaped_line` 必须返回同一份 shaped 宽度；同时与
    /// `FontEngine::shaped_width` 对齐，防止绘制、度量、布局各算一遍。
    #[test]
    fn measure_text_width_equals_shaped_line_width() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let text = "e\u{301}";
        let style = style(Some(18.0));
        let dpi = 1.25;

        let measured = shaped_line_size(&engine, &cache, text, &style, dpi, 23.0, generation())
            .expect("shaped 行宽");
        let line = shaped_line_metrics_for(&engine, &cache, text, &style, dpi, generation())
            .expect("shaped 行度量");
        assert_eq!(measured.w, line.width, "度量与 shaped 行必须同源同宽");
        assert_eq!(measured.h, 23.0);

        let px = shaped_px(&engine, style.size, dpi, 1.0);
        let engine_width = engine.shaped_width(text, px).expect("引擎 shaped 宽度");
        assert_eq!(line.width, engine_width, "缓存宽度必须等于引擎 shaped 宽度");
        assert!(line.width > 0.0);
    }

    /// LTR shaped 行的光标表必须覆盖起点和末尾，并且能用 X 反查到原字节偏移。
    #[test]
    fn shaped_carets_cover_both_endpoints() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let text = "e\u{301}";
        let style = style(None);
        let line = shaped_line_metrics_for(&engine, &cache, text, &style, 1.0, generation())
            .expect("shaped 行度量");

        assert_eq!(line.carets.first().map(|caret| caret.offset), Some(0));
        assert_eq!(
            line.carets.last().map(|caret| caret.offset),
            Some(text.len())
        );
        let start =
            shaped_caret_x_for(&engine, &cache, text, 0, &style, 1.0, generation()).expect("起点");
        let end = shaped_caret_x_for(&engine, &cache, text, text.len(), &style, 1.0, generation())
            .expect("末尾");
        assert_eq!(start, 0.0);
        assert_eq!(end, line.width);
        assert_eq!(
            shaped_caret_offset_for(&engine, &cache, text, start, &style, 1.0, generation()),
            Some(0)
        );
        assert_eq!(
            shaped_caret_offset_for(&engine, &cache, text, end, &style, 1.0, generation()),
            Some(text.len())
        );
    }

    /// 普通拉丁文本不得触发 shaping，也不得污染缓存。
    #[test]
    fn ascii_does_not_enter_the_shaped_path() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let style = style(None);
        assert!(!y901_render::text::needs_shaping("Hello"));
        assert!(
            shaped_line_size(&engine, &cache, "Hello", &style, 1.0, 16.0, generation()).is_none()
        );
        assert!(
            shaped_line_metrics_for(&engine, &cache, "Hello", &style, 1.0, generation()).is_none()
        );
        let slots = cache
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(
            slots.iter().all(Option::is_none),
            "非复杂文本不能创建 shaped 缓存项"
        );
    }

    /// full-shaping 与旧 shaped 入口的区别：前者必须对纯 Latin 也返回真实
    /// 行盒，后者才遵循 `needs_shaping` 的兼容门控。
    #[test]
    fn latin_full_shaping_bypasses_needs_shaping_gate() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let style = style(None);
        let text = "AVA";

        assert!(!y901_render::text::needs_shaping(text));
        let compatible = shaped_line_metrics_for(&engine, &cache, text, &style, 1.0, generation());
        assert!(
            compatible.is_none(),
            "兼容 shaped_line 仍不得把纯 Latin 拉进旧路径"
        );
        let full = shaped_line_full_for_directional(
            &engine,
            &cache,
            text,
            &style,
            1.0,
            TextDirection::Auto,
            generation(),
        )
        .expect("full-shaping 在 Auto 下也必须支持 Latin");
        assert!(full.width > 0.0);
        assert!(!full.glyphs.is_empty(), "full-shaping 应导出可绘制字形");
        assert_eq!(full.carets.first().map(|caret| caret.offset), Some(0));
        assert_eq!(
            full.carets.last().map(|caret| caret.offset),
            Some(text.len())
        );
    }

    /// 缓存只复用完全相同文本 + 最终物理字号；换字号必须重新 shaping。
    #[test]
    fn shaped_cache_requires_exact_text_and_px() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let text = "e\u{301}";
        let first = cache
            .get_or_build(&engine, text, 16.0, generation())
            .expect("first");
        let same = cache
            .get_or_build(&engine, text, 16.0, generation())
            .expect("same");
        assert!(std::sync::Arc::ptr_eq(&first, &same));

        let other_px = cache
            .get_or_build(&engine, text, 17.0, generation())
            .expect("other px");
        assert!(!std::sync::Arc::ptr_eq(&first, &other_px));
        let other_text = cache
            .get_or_build(&engine, "a\u{301}", 16.0, generation())
            .expect("other text");
        assert!(!std::sync::Arc::ptr_eq(&first, &other_text));
    }

    #[test]
    fn shaped_cache_key_covers_generation_and_engine_identity() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let text = "e\u{301}";
        let gen = generation();
        let identity = engine.shaping_identity();

        let first = cache
            .get_or_build_directional_with_identity(
                &engine,
                text,
                16.0,
                TextDirection::Auto,
                gen,
                identity,
            )
            .expect("first");
        let same = cache
            .get_or_build_directional_with_identity(
                &engine,
                text,
                16.0,
                TextDirection::Auto,
                gen,
                identity,
            )
            .expect("same");
        assert!(std::sync::Arc::ptr_eq(&first, &same));

        // script 由 text + direction 推导（均在 key 中），features 固定为空；
        // ShapingIdentity 不再为它们伪造指纹。
        let mutations: [fn(&mut y901_render::font::ShapingIdentity); 3] = [
            |id: &mut y901_render::font::ShapingIdentity| id.face_set ^= 1,
            |id: &mut y901_render::font::ShapingIdentity| id.request ^= 1,
            |id: &mut y901_render::font::ShapingIdentity| id.variation ^= 1,
        ];
        for mutate in mutations {
            let mut changed = identity;
            mutate(&mut changed);
            let entry = cache
                .get_or_build_directional_with_identity(
                    &engine,
                    text,
                    16.0,
                    TextDirection::Auto,
                    gen,
                    changed,
                )
                .expect("changed identity");
            assert!(!std::sync::Arc::ptr_eq(&first, &entry));
        }

        let other_generation =
            FontGeneration::from_parts(gen.context(), gen.revision() + 1).expect("generation");
        let entry = cache
            .get_or_build_directional_with_identity(
                &engine,
                text,
                16.0,
                TextDirection::Auto,
                other_generation,
                identity,
            )
            .expect("other generation");
        assert!(!std::sync::Arc::ptr_eq(&first, &entry));
    }

    #[test]
    fn shaped_cache_key_covers_runs_boundaries_order_and_direction_mode() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let text = "ab";
        let gen = generation();
        let single = [y901_render::text::ShapingRun {
            range: 0..2,
            rtl: false,
        }];
        let split = [
            y901_render::text::ShapingRun {
                range: 0..1,
                rtl: false,
            },
            y901_render::text::ShapingRun {
                range: 1..2,
                rtl: false,
            },
        ];
        let reversed = [
            y901_render::text::ShapingRun {
                range: 1..2,
                rtl: false,
            },
            y901_render::text::ShapingRun {
                range: 0..1,
                rtl: false,
            },
        ];

        let single_a = cache
            .get_or_build_with_runs(&engine, text, 16.0, &single, gen)
            .expect("single run");
        let single_b = cache
            .get_or_build_with_runs(&engine, text, 16.0, &single, gen)
            .expect("single run cache hit");
        let split_a = cache
            .get_or_build_with_runs(&engine, text, 16.0, &split, gen)
            .expect("split runs");
        let split_b = cache
            .get_or_build_with_runs(&engine, text, 16.0, &split, gen)
            .expect("split run cache hit");
        let reversed_a = cache
            .get_or_build_with_runs(&engine, text, 16.0, &reversed, gen)
            .expect("reversed runs");
        let auto = cache
            .get_or_build_directional(&engine, text, 16.0, TextDirection::Auto, gen)
            .expect("direction-derived layout");

        assert!(std::sync::Arc::ptr_eq(&single_a, &single_b));
        assert!(std::sync::Arc::ptr_eq(&split_a, &split_b));
        assert!(!std::sync::Arc::ptr_eq(&single_a, &split_a));
        assert!(!std::sync::Arc::ptr_eq(&split_a, &reversed_a));
        assert!(!std::sync::Arc::ptr_eq(&split_a, &auto));
    }

    #[test]
    fn strict_shaping_failure_is_not_cached() {
        let engine = FailingResolutionEngine::new();
        assert!(engine.font_context_identity().is_some());
        let cache = ShapedLayoutCache::new();
        let text = "e\u{301}x";
        let gen = generation();

        assert!(shaping_metrics_must_fail_closed(&engine, text));
        assert!(!shaping_metrics_must_fail_closed(&engine, "abc"));
        assert!(shaped_line_size(&engine, &cache, text, &style(None), 1.0, 16.0, gen).is_none());
        assert!(
            shaped_caret_x_for(&engine, &cache, text, text.len(), &style(None), 1.0, gen).is_none()
        );
        assert!(
            shaped_caret_offset_for(&engine, &cache, text, 12.0, &style(None), 1.0, gen).is_none()
        );

        assert!(cache.get_or_build(&engine, text, 16.0, gen).is_none());
        assert!(cache
            .get_or_build_directional(&engine, "abc", 16.0, TextDirection::Ltr, gen)
            .is_none());
        let runs = [y901_render::text::ShapingRun {
            range: 0..text.len(),
            rtl: false,
        }];
        assert!(cache
            .get_or_build_with_runs(&engine, text, 16.0, &runs, gen)
            .is_none());

        let slots = cache
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(
            slots.iter().all(Option::is_none),
            "严格 shaping 失败不得向任何缓存槽写入半成品"
        );
    }

    #[test]
    fn shaped_cache_preserves_entries_that_share_a_hash_slot() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let gen = generation();
        let identity = engine.shaping_identity();
        let px_key = 16.0f32.to_bits();

        let mut buckets: [Option<String>; SHAPED_LAYOUT_SLOTS] = std::array::from_fn(|_| None);
        let mut collision = None;
        for index in 0..4096usize {
            let candidate = format!("ab{index}");
            let slot =
                shaped_layout_slot(&candidate, px_key, TextDirection::Auto, None, gen, identity);
            if let Some(previous) = buckets[slot].take() {
                assert_ne!(previous, candidate);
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
                gen,
                identity,
            ),
            shaped_layout_slot(
                &second_text,
                px_key,
                TextDirection::Auto,
                None,
                gen,
                identity,
            )
        );

        let first = cache
            .get_or_build(&engine, &first_text, 16.0, gen)
            .expect("首个碰撞文本");
        let second = cache
            .get_or_build(&engine, &second_text, 16.0, gen)
            .expect("第二个碰撞文本");
        assert!(!std::sync::Arc::ptr_eq(&first, &second));

        let first_again = cache
            .get_or_build(&engine, &first_text, 16.0, gen)
            .expect("首个碰撞文本仍须命中");
        let second_again = cache
            .get_or_build(&engine, &second_text, 16.0, gen)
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

    #[test]
    fn shaped_px_does_not_rescale_already_physical_engine_px() {
        let engine = engine();
        assert_eq!(shaped_px(&engine, None, 2.0, 1.0), engine.size_px());
        assert_eq!(shaped_px(&engine, Some(8.0), 2.0, 1.0), 16.0);
        assert_eq!(shaped_px(&engine, None, 2.0, 0.5), 8.0);
    }

    /// 中性标点的显式 LTR/RTL 必须分槽缓存；方向不能只影响文本内容相同的旧槽。
    #[test]
    fn directional_shaped_cache_isolated_for_neutral_punctuation() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let text = "()";
        let ltr = cache
            .get_or_build_directional(&engine, text, 16.0, TextDirection::Ltr, generation())
            .expect("显式 LTR 必须绕过 needs_shaping");
        let rtl = cache
            .get_or_build_directional(&engine, text, 16.0, TextDirection::Rtl, generation())
            .expect("显式 RTL 必须绕过 needs_shaping");
        assert!(!std::sync::Arc::ptr_eq(&ltr, &rtl));
        assert_eq!(ltr.direction, TextDirection::Ltr);
        assert_eq!(rtl.direction, TextDirection::Rtl);
        assert!(
            ltr.layout
                .carets
                .windows(2)
                .all(|pair| pair[0].x <= pair[1].x),
            "LTR 光标必须递增：{:?}",
            ltr.layout.carets
        );
        assert!(
            rtl.layout
                .carets
                .windows(2)
                .all(|pair| pair[0].x >= pair[1].x),
            "RTL 光标必须递减：{:?}",
            rtl.layout.carets
        );
        let ltr_again = cache
            .get_or_build_directional(&engine, text, 16.0, TextDirection::Ltr, generation())
            .expect("LTR 缓存命中");
        let rtl_again = cache
            .get_or_build_directional(&engine, text, 16.0, TextDirection::Rtl, generation())
            .expect("RTL 缓存命中");
        assert!(std::sync::Arc::ptr_eq(&ltr, &ltr_again));
        assert!(std::sync::Arc::ptr_eq(&rtl, &rtl_again));
    }

    /// Win32 的 `ShapedLayoutCache` 必须走 `FontEngine::face_for_cluster`：
    /// 整簇调用一次、不得调用 char-level `face_for`，且输出字形全部来自该簇 face。
    #[test]
    fn shaped_layout_cache_uses_cluster_face_selector() {
        let engine = ClusterOnlyFaceEngine::new(1);
        let cache = ShapedLayoutCache::new();
        let text = "A\u{20D0}";

        let entry = cache
            .get_or_build(&engine, text, 16.0, generation())
            .expect("组合记号文本应生成 shaped 布局");

        assert_eq!(
            engine.cluster_calls.borrow().as_slice(),
            [text.to_owned()],
            "缓存构建必须把完整 cluster 交给 face_for_cluster"
        );
        assert_eq!(
            engine.char_face_calls.get(),
            0,
            "Win32 shaped 路径不得退回 char-level face_for"
        );
        assert!(!entry.layout.glyphs.is_empty(), "shaped 布局不得为空");
        assert!(
            entry.layout.glyphs.iter().all(|glyph| glyph.face == 1),
            "整簇字形必须使用 face_for_cluster 返回的 face 1，实际 {:?}",
            entry
                .layout
                .glyphs
                .iter()
                .map(|glyph| glyph.face)
                .collect::<Vec<_>>()
        );
    }

    /// 显式 fixture 回退链必须让主字体缺失的 CJK/emoji 字形可用。
    #[test]
    fn fixture_fallbacks_enable_complex_script_layout() {
        let mut engine = engine();
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));

        for (text, probe) in [
            ("مرحبا", 'م'),
            ("שלום", 'ש'),
            ("e\u{301}", 'e'),
            ("中文", '中'),
            ("👍", '\u{1F44D}'),
        ] {
            assert!(
                engine.face_for(probe).is_some(),
                "回退链必须覆盖 {text:?} 的代表字符 {probe:?}"
            );
            let layout = build_shaped_layout(&engine, text, 16.0)
                .unwrap_or_else(|| panic!("复杂文本 {text:?} 应能生成 shaped 布局"));
            assert!(!layout.glyphs.is_empty(), "{text:?} 不得得到空字形表");
            assert!(layout.width > 0.0, "{text:?} 的 shaped 宽度应为正");
        }
    }

    #[test]
    fn win32_shaped_cache_retains_structured_cluster_diagnostics() {
        let mut engine = engine();
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));
        let cache = ShapedLayoutCache::new();

        let partial = cache
            .get_or_build(&engine, "中\u{301}", 16.0, generation())
            .expect("partial cluster layout");
        assert_eq!(partial.diagnostics.len(), 1);
        assert_eq!(
            partial.ownership_completeness,
            y901_render::text::OwnershipCompleteness::Complete
        );
        assert_eq!(
            partial.association_completeness,
            y901_render::text::AssociationCompleteness::Complete
        );
        assert_eq!(
            partial.diagnostics[0].reason,
            y901_render::text::MissingGlyphReason::NoSingleFaceCoversCluster
        );
        assert_eq!(
            partial.diagnostics[0].fragment_id.map(|id| id.index()),
            Some(0)
        );
        assert_eq!(partial.diagnostics[0].direction, Some(TextDirection::Ltr));
        assert_eq!(
            partial.diagnostics[0].source_range.as_range(),
            0.."中\u{301}".len()
        );
        assert!(partial.diagnostics[0].notdef_count > 0);
        assert!(partial
            .layout
            .glyphs
            .iter()
            .filter(|glyph| glyph.glyph == 0)
            .all(|glyph| glyph.face == 1));

        let normal = cache
            .get_or_build(&engine, "e\u{301}", 16.0, generation())
            .expect("fully covered cluster");
        assert!(
            normal.diagnostics.is_empty(),
            "完整覆盖不得生成缺字诊断：{:?}",
            normal.diagnostics
        );
    }

    #[test]
    fn win32_shaped_cache_hit_preserves_cluster_diagnostics_and_truncation() {
        let mut engine = engine();
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));
        let cache = ShapedLayoutCache::new();

        let first = cache
            .get_or_build(&engine, "中\u{301}", 16.0, generation())
            .expect("partial cluster layout");
        let second = cache
            .get_or_build(&engine, "中\u{301}", 16.0, generation())
            .expect("partial cluster cache hit");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "相同文本与字号必须命中同一个 shaped cache entry"
        );
        assert_eq!(first.diagnostics, second.diagnostics);
        assert_eq!(first.diagnostics_dropped, second.diagnostics_dropped);
        assert_eq!(first.ownership_completeness, second.ownership_completeness);
        assert_eq!(
            first.association_completeness,
            second.association_completeness
        );
        assert_eq!(
            first.ownership_completeness,
            y901_render::text::OwnershipCompleteness::Complete
        );
        assert_eq!(
            first.association_completeness,
            y901_render::text::AssociationCompleteness::Complete
        );
        assert!(!first.diagnostics.is_empty());

        let capped_text = "\u{10FFFD}".repeat(y901_render::text::MAX_MISSING_GLYPH_DIAGNOSTICS + 2);
        let capped = cache
            .get_or_build(&engine, &capped_text, 16.0, generation())
            .expect("capped diagnostics layout");
        let capped_again = cache
            .get_or_build(&engine, &capped_text, 16.0, generation())
            .expect("capped diagnostics cache hit");
        assert!(std::sync::Arc::ptr_eq(&capped, &capped_again));
        assert_eq!(
            capped.diagnostics.len(),
            y901_render::text::MAX_MISSING_GLYPH_DIAGNOSTICS
        );
        assert_eq!(capped.diagnostics_dropped, 2);
        assert_eq!(capped.diagnostics, capped_again.diagnostics);
        assert_eq!(capped.diagnostics_dropped, capped_again.diagnostics_dropped);
        assert_eq!(
            capped.ownership_completeness,
            capped_again.ownership_completeness
        );
        assert_eq!(
            capped.association_completeness,
            capped_again.association_completeness
        );
    }

    #[test]
    fn win32_shaped_diagnostics_are_generation_scoped_and_cache_reused() {
        let mut engine = engine();
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        let cache = ShapedLayoutCache::new();
        let first_generation = generation();
        let next_generation =
            FontGeneration::from_parts(first_generation.context(), first_generation.revision() + 1)
                .expect("next generation");
        let text = "中\u{301}";

        let first = cache
            .get_or_build(&engine, text, 16.0, first_generation)
            .expect("first partial layout");
        let repeated = cache
            .get_or_build(&engine, text, 16.0, first_generation)
            .expect("repeated frame cache hit");
        assert!(std::sync::Arc::ptr_eq(&first, &repeated));
        assert_eq!(first.diagnostics, repeated.diagnostics);
        assert_eq!(first.diagnostics_dropped, repeated.diagnostics_dropped);
        assert_eq!(first.diagnostics.len(), 1);

        let next = cache
            .get_or_build(&engine, text, 16.0, next_generation)
            .expect("next generation layout");
        assert!(!std::sync::Arc::ptr_eq(&first, &next));
        assert_eq!(first.generation, first_generation);
        assert_eq!(next.generation, next_generation);
        assert_eq!(next.diagnostics.len(), first.diagnostics.len());
        assert_eq!(next.diagnostics[0].reason, first.diagnostics[0].reason);
        assert_eq!(
            next.diagnostics[0].source_range,
            first.diagnostics[0].source_range
        );

        cache.clear();
        let rebuilt = cache
            .get_or_build(&engine, text, 16.0, first_generation)
            .expect("rebuilt after explicit cache clear");
        assert!(!std::sync::Arc::ptr_eq(&first, &rebuilt));
        assert_eq!(rebuilt.diagnostics, first.diagnostics);
    }

    fn take_cached_shaped_entry(
        cache: &ShapedLayoutCache,
        returned: &std::sync::Arc<CachedShapedLayout>,
    ) -> std::sync::Arc<CachedShapedLayout> {
        let mut slots = cache
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for slot in slots.iter_mut() {
            if slot
                .as_ref()
                .is_some_and(|entry| std::sync::Arc::ptr_eq(entry, returned))
            {
                return slot.take().expect("entry present");
            }
        }
        panic!("shaped cache entry not found");
    }

    #[test]
    fn shaped_layout_cache_budget_rejects_oversized_entry_and_evicts_oldest() {
        let engine = engine();
        let cache = ShapedLayoutCache::new();
        let gen = generation();
        let first_arc = cache
            .get_or_build(&engine, "e\u{301}", 16.0, gen)
            .expect("first shaped layout");
        let second_arc = cache
            .get_or_build(&engine, "o\u{0308}", 16.0, gen)
            .expect("second shaped layout");
        let third_arc = cache
            .get_or_build(&engine, "a\u{0301}\u{0323}", 16.0, gen)
            .expect("third shaped layout");
        let first = take_cached_shaped_entry(&cache, &first_arc);
        let second = take_cached_shaped_entry(&cache, &second_arc);
        let third = take_cached_shaped_entry(&cache, &third_arc);

        let first_bytes = first.retained_bytes();
        let second_bytes = second.retained_bytes();
        let third_bytes = third.retained_bytes();
        assert!(first_bytes > std::mem::size_of::<CachedShapedLayout>());

        let mut slots: Vec<Option<std::sync::Arc<CachedShapedLayout>>> =
            (0..SHAPED_LAYOUT_SLOTS).map(|_| None).collect();
        assert!(
            !ShapedLayoutCache::insert_shaped_layout_with_budget(
                &mut slots,
                2,
                std::sync::Arc::clone(&first),
                first_bytes - 1,
                y901_render::text::SHAPED_LAYOUT_CACHE_MAX_BYTES,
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
        assert!(ShapedLayoutCache::insert_shaped_layout_with_budget(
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
    fn win32_shaped_cache_exposes_structured_layout_reports_through_text_metrics() {
        let mut engine = engine();
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));
        let cache = ShapedLayoutCache::new();
        let gen = generation();
        let text = "e\u{301}x";

        let entry = cache
            .get_or_build(&engine, text, 16.0, gen)
            .expect("shaped layout with mapping report");
        let report = entry
            .report
            .as_ref()
            .expect("Win32 cache entry must retain its public mapping report");
        assert_eq!(report.text_len, text.len());
        assert_eq!(
            report
                .graphemes
                .iter()
                .map(|grapheme| (grapheme.ordinal, grapheme.source_range.clone()))
                .collect::<Vec<_>>(),
            vec![(0, 0..3), (1, 3..4)]
        );
        assert_eq!(report.fragments.len(), 1);
        assert_eq!(report.fragments[0].source_range, 0..text.len());
        assert!(!report.fragments[0].rtl);
        assert!(!report.associations.is_empty());
        assert!(report.diagnostics.is_empty());
        assert!(entry.diagnostics.is_empty());
        assert_eq!(report.diagnostics_dropped, 0);
        assert_eq!(report.diagnostics_dropped, entry.diagnostics_dropped);
        assert_eq!(
            report.completeness.ownership_accounting,
            y901_ui::TextOwnershipCompleteness::Complete
        );
        assert_eq!(
            report.completeness.ownership_availability,
            y901_ui::TextOwnershipAvailability::Available
        );
        assert_eq!(
            report.completeness.association,
            y901_ui::TextAssociationCompleteness::Complete
        );

        let style = style(Some(16.0));
        let lookup = shaped_layout_report_for_directional(
            &engine,
            &cache,
            text,
            &style,
            1.0,
            TextDirection::Auto,
            gen,
        );
        let TextLayoutReportLookup::Available(first_report) = lookup else {
            panic!("Win32 report helper must return the cached report");
        };
        assert!(
            std::sync::Arc::ptr_eq(&first_report, entry.report.as_ref().unwrap()),
            "report lookup must share the shaped cache allocation"
        );

        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        let backend = D3dBackend::uninitialized_for_test(
            320,
            80,
            Box::new(engine),
            Size::new(320.0, 80.0),
            Size::new(cw, ch),
        );
        let TextLayoutReportLookup::Available(trait_report) =
            TextMetrics::shaped_layout_report_directional(
                &backend,
                text,
                &style,
                TextDirection::Auto,
            )
        else {
            panic!("D3dBackend must expose the structured report through TextMetrics");
        };
        assert_eq!(trait_report.as_ref(), &**report);

        let TextLayoutReportLookup::Available(rtl_report) =
            TextMetrics::shaped_layout_report_directional(
                &backend,
                "()",
                &style,
                TextDirection::Rtl,
            )
        else {
            panic!("D3dBackend must retain explicit-direction reports");
        };
        assert!(rtl_report.fragments.iter().all(|fragment| fragment.rtl));
        let TextLayoutReportLookup::Available(ltr_report) =
            TextMetrics::shaped_layout_report_directional(
                &backend,
                "()",
                &style,
                TextDirection::Ltr,
            )
        else {
            panic!("D3dBackend must retain explicit-direction reports");
        };
        assert!(ltr_report.fragments.iter().all(|fragment| !fragment.rtl));
        assert!(!std::sync::Arc::ptr_eq(&rtl_report, &ltr_report));
    }

    /// 默认走自研引擎，只有显式 `Y901_FONT=legacy` 才允许走兼容引擎。
    #[test]
    fn shaping_engine_route_requires_explicit_legacy_opt_in() {
        assert_eq!(shaping_engine_route(None), ShapingEngineRoute::SelfEngine);
        assert_eq!(
            shaping_engine_route(Some("self")),
            ShapingEngineRoute::SelfEngine
        );
        assert_eq!(
            shaping_engine_route(Some("anything-else")),
            ShapingEngineRoute::SelfEngine
        );
        assert_eq!(
            shaping_engine_route(Some("legacy")),
            ShapingEngineRoute::ExplicitLegacy
        );

        assert!(ShapingEngineStatus::SelfEngine.is_active());
        assert_eq!(ShapingEngineStatus::SelfEngine.name(), "self");

        assert!(!ShapingEngineStatus::LegacyExplicit.is_active());
        assert_eq!(ShapingEngineStatus::LegacyExplicit.name(), "legacy");
    }

    /// 显式方向与视觉 run 必须和 shaping 选到同一 fallback face；
    /// 非法 run 与 Auto 保持 legacy 行度量语义。
    #[test]
    fn line_font_metrics_directional_and_runs_match_shaping_face_selection() {
        let (cw, ch) = y901_render::cell_metrics_for(16.0);
        let mut latin = crate::test_fonts::latin();
        let mut cjk = crate::test_fonts::cjk();
        patch_hhea_line_gap(&mut latin, 410);
        patch_hhea_line_gap(&mut cjk, 900);
        let mut engine =
            MyFontEngine::new(latin, 16.0, Size::new(cw, ch)).expect("self font engine");
        assert!(engine.push_fallback(cjk));
        let px = 16.0;
        let primary = engine
            .font_metrics_for_face(0, px)
            .expect("primary metrics");
        let fallback = engine
            .font_metrics_for_face(1, px)
            .expect("fallback metrics");
        assert!(
            fallback.ascent() > primary.ascent() && fallback.descent() < primary.descent(),
            "fixture faces must have distinct ascent/descent"
        );
        assert_ne!(fallback.line_gap(), primary.line_gap());

        // U+0645 仅由 Latin 主面覆盖，U+3001 仅由 CJK 回退面覆盖。
        // Auto 下两者组成同一 RTL 段，context-face tie 保留主面；
        // 显式 LTR 把尾部中性标点拆成独立 LTR run，选中回退面。
        let text = "\u{0645}\u{3001}";
        let legacy = y901_render::font::line_font_metrics_for_engine(&engine, text, primary, px);
        let auto =
            line_font_metrics_directional_for(&engine, text, primary, px, TextDirection::Auto);
        assert_eq!(
            auto, legacy,
            "Auto directional metrics must preserve the legacy wrapper"
        );
        assert_eq!(
            legacy, primary,
            "Auto selection must stay on the primary face"
        );

        let ltr = line_font_metrics_directional_for(&engine, text, primary, px, TextDirection::Ltr);
        assert_eq!(ltr.ascent(), primary.ascent().max(fallback.ascent()));
        assert_eq!(ltr.descent(), primary.descent().max(fallback.descent()));
        assert_eq!(
            ltr.line_gap(),
            primary.line_gap(),
            "line gap must remain the primary face's gap"
        );
        assert_eq!(ltr.units_per_em(), primary.units_per_em());
        assert_eq!(ltr.size_px(), px);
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
        let runs_metrics = line_font_metrics_with_runs_for(&engine, text, primary, px, &ltr_runs);
        assert_eq!(
            runs_metrics, ltr,
            "runs-aware metrics must match explicit-direction metrics"
        );

        let invalid_runs = [TextRun {
            range: text.len() + 1..text.len() + 2,
            direction: TextDirection::Ltr,
        }];
        assert_eq!(
            line_font_metrics_with_runs_for(&engine, text, primary, px, &[]),
            legacy,
            "empty runs must fall back to the Auto wrapper"
        );
        assert_eq!(
            line_font_metrics_with_runs_for(&engine, text, primary, px, &invalid_runs),
            legacy,
            "invalid runs must fall back to the Auto wrapper"
        );

        let auto_shaped =
            build_shaped_layout_report_directional(&engine, text, px, TextDirection::Auto)
                .expect("Auto shaping");
        let ltr_shaped =
            build_shaped_layout_report_directional(&engine, text, px, TextDirection::Ltr)
                .expect("LTR shaping");
        let shaping_runs = ui_runs_to_shaping_runs(text, &ltr_runs).expect("valid shaping runs");
        let runs_shaped = build_shaped_layout_report_with_runs(&engine, text, px, &shaping_runs)
            .expect("runs shaping");
        assert!(
            auto_shaped
                .layout
                .glyphs
                .iter()
                .all(|glyph| glyph.face == 0),
            "Auto shaping must stay on the primary face: {:?}",
            auto_shaped.layout.glyphs
        );
        assert!(
            ltr_shaped.layout.glyphs.iter().any(|glyph| glyph.face == 1),
            "explicit LTR shaping must select the fallback face: {:?}",
            ltr_shaped.layout.glyphs
        );
        let mut ltr_faces: Vec<u16> = ltr_shaped
            .layout
            .glyphs
            .iter()
            .map(|glyph| glyph.face)
            .collect();
        let mut runs_faces: Vec<u16> = runs_shaped
            .layout
            .glyphs
            .iter()
            .map(|glyph| glyph.face)
            .collect();
        ltr_faces.sort_unstable();
        runs_faces.sort_unstable();
        assert_eq!(
            runs_faces, ltr_faces,
            "runs shaping must select the same faces as explicit-direction shaping"
        );
        assert_eq!(
            ltr.ascent() > auto.ascent(),
            ltr_shaped.layout.glyphs.iter().any(|glyph| glyph.face == 1),
            "line metrics must select the fallback face exactly when shaping does"
        );
        assert_eq!(
            runs_metrics.ascent() > auto.ascent(),
            runs_shaped
                .layout
                .glyphs
                .iter()
                .any(|glyph| glyph.face == 1),
            "runs metrics must select the fallback face exactly when runs shaping does"
        );
    }

    /// 在内存中改写 fixture 的 `hhea.lineGap`，不修改 fixture 文件。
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
        panic!("fixture missing hhea table");
    }
}
