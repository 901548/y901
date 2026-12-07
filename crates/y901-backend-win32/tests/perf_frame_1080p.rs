#![cfg(windows)]

//! 可重复的 1920×1080 全量/局部帧基准（M4 第一切片）。
//!
//! 这个文件刻意**只调用真实 Win32 后端**，不经过 Runtime：
//! - D3D11 与 forced-soft 是两个进程级 OnceLock 模式，脚本必须分两次进程运行；
//! - 每帧取 `WindowBackend::take_render_stats()`，复用 `StageId` 三态语义；
//! - 不把 Runtime 专属阶段（event/layout/after_frame/after_present/total_frame）
//!   伪造成 0：它们在本基准里明确标 `unavailable`，另报 `wall_us`。
//!
//! ```text
//! cargo test -p y901-backend-win32 --release --test perf_frame_1080p --offline \
//!   -- --ignored --nocapture --test-threads=1
//! ```
//!
//! D3D11 与 soft 必须分别运行；`scripts/perf-frame-1080p.ps1` 负责这件事。

use std::fmt::Write as _;
use std::time::Instant;

use y901_backend_win32::window::Window;
use y901_runtime::render_stats::{
    BackendKind, Capability, FrameCounters, RenderStats, Stage, StageId,
};
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::Options;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics,
    TextStyle, UiTree, Widget,
};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const VIEWPORT_PX: u64 = WIDTH as u64 * HEIGHT as u64;
const TILE_COLS: usize = 12;
const TILE_ROWS: usize = 8;
const TILE_COUNT: usize = TILE_COLS * TILE_ROWS;
const SCHEMA_VERSION: u32 = 2;

const DEFAULT_FRAMES: usize = 60;
const DEFAULT_WARMUP: usize = 10;
const QUICK_FRAMES: usize = 5;
const QUICK_WARMUP: usize = 2;

type CounterGetter = fn(&FrameCounters) -> u64;

fn env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(raw) => raw.parse::<usize>().unwrap_or_else(|_| {
            panic!("环境变量 {name}={raw:?} 不是合法 usize；拒绝静默回退默认值")
        }),
        Err(_) => default,
    }
}

fn env_quick() -> bool {
    matches!(
        std::env::var("Y901_PERF_QUICK").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes")
    )
}

fn scene_backend() -> BackendKind {
    if std::env::var_os("Y901_FORCE_SOFT").is_some() {
        BackendKind::Soft
    } else {
        BackendKind::D3d11
    }
}

// ---------------------------------------------------------------------------
// 场景：一个真实的 12×8 网格，每格有背景、色块和文本。
//
// `partial_dirty` 每帧只改一个 tile 的 phase 并 `invalidate(id)`；D3D11 的
// paint_order 与 SoftBackend 的脏矩形清屏/局部 GDI 上传都应把后端受损面积
// 压到输入脏区量级，而不是整窗面积。
// ---------------------------------------------------------------------------

struct FixedMetrics;

impl TextMetrics for FixedMetrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 18.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        18.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct PerfTile {
    id: String,
    rect: Rect,
    phase: u32,
    label: String,
}

impl PerfTile {
    fn new(index: usize) -> Self {
        Self {
            id: format!("perf.tile.{index:03}"),
            rect: Rect::ZERO,
            phase: index as u32,
            label: format!("tile {index:03} ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789"),
        }
    }
}

impl Widget for PerfTile {
    fn id(&self) -> &str {
        &self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(140.0, 110.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &y901_ui::UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.is_empty() {
            return;
        }
        let bg = Color::rgba(
            22.0 + (self.phase % 7) as f32,
            28.0 + (self.phase % 11) as f32,
            38.0,
            1.0,
        );
        ctx.fill_rect(self.rect, bg);
        let accent = Color::rgba(
            (40 + self.phase * 17 % 180) as f32 / 255.0,
            (60 + self.phase * 29 % 160) as f32 / 255.0,
            (90 + self.phase * 43 % 140) as f32 / 255.0,
            1.0,
        );
        ctx.fill_rect(
            Rect::new(self.rect.x + 8.0, self.rect.y + 8.0, 36.0, 6.0),
            accent,
        );
        ctx.fill_rect(
            Rect::new(
                self.rect.x + 8.0,
                self.rect.y + self.rect.h - 14.0,
                (self.rect.w - 16.0).max(1.0),
                4.0,
            ),
            Color::rgba(0.35, 0.42, 0.52, 1.0),
        );
        ctx.draw_text(
            Pos::new(self.rect.x + 8.0, self.rect.y + 22.0),
            &self.label,
            &TextStyle::default(),
        );
        ctx.draw_text(
            Pos::new(self.rect.x + 8.0, self.rect.y + 44.0),
            "The quick brown fox jumps over 13 lazy dogs.",
            &TextStyle::fg(Color::rgba(0.82, 0.86, 0.92, 1.0)),
        );
        ctx.draw_text(
            Pos::new(self.rect.x + 8.0, self.rect.y + 64.0),
            "Y901 frame benchmark / stage samples",
            &TextStyle::fg(Color::rgba(0.62, 0.72, 0.86, 1.0)),
        );
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

struct PerfScene {
    id: &'static str,
    rect: Rect,
    children: Vec<Box<dyn Widget>>,
    pulse: u32,
    title: &'static str,
}

impl PerfScene {
    fn new(title: &'static str) -> Self {
        let children = (0..TILE_COUNT)
            .map(|index| Box::new(PerfTile::new(index)) as Box<dyn Widget>)
            .collect();
        Self {
            id: "perf.root",
            rect: Rect::ZERO,
            children,
            pulse: 0,
            title,
        }
    }
}

impl Widget for PerfScene {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(WIDTH as f32, HEIGHT as f32))
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        let pad = 24.0;
        let gap = 6.0;
        let cell_w = (rect.w - pad * 2.0 - gap * (TILE_COLS as f32 - 1.0)) / TILE_COLS as f32;
        let cell_h = (rect.h - 56.0 - pad - gap * (TILE_ROWS as f32 - 1.0)) / TILE_ROWS as f32;
        for (index, child) in self.children.iter_mut().enumerate() {
            let col = index % TILE_COLS;
            let row = index / TILE_COLS;
            let tile = Rect::new(
                rect.x + pad + col as f32 * (cell_w + gap),
                rect.y + 56.0 + row as f32 * (cell_h + gap),
                cell_w,
                cell_h,
            );
            child.arrange(tile, metrics, cache);
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &y901_ui::UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::rgba(0.06, 0.07, 0.10, 1.0));
        ctx.fill_rect(
            Rect::new(self.rect.x, self.rect.y, self.rect.w, 48.0),
            Color::rgba(0.10, 0.13, 0.18, 1.0),
        );
        ctx.draw_text(
            Pos::new(self.rect.x + 16.0, self.rect.y + 15.0),
            self.title,
            &TextStyle::default(),
        );
        let progress = (self.pulse % 100) as f32 / 100.0;
        ctx.fill_rect(
            Rect::new(
                self.rect.x + 16.0,
                self.rect.y + 36.0,
                (self.rect.w - 32.0) * progress,
                4.0,
            ),
            Color::rgba(0.22, 0.62, 0.92, 1.0),
        );
    }

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    FullRefresh,
    PartialDirty,
    StaticFrame,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Scenario::FullRefresh => "full_refresh",
            Scenario::PartialDirty => "partial_dirty",
            Scenario::StaticFrame => "static_frame",
        }
    }
}

fn prepare_frame(tree: &mut UiTree, scenario: Scenario, frame_index: usize) {
    match scenario {
        Scenario::FullRefresh => {
            let scene = tree
                .node_as_mut::<PerfScene>("perf.root")
                .expect("perf.root 必须存在");
            scene.pulse = (scene.pulse + 1) % 100;
            tree.invalidate_all();
        }
        Scenario::PartialDirty => {
            let tile_index = (frame_index * 7) % TILE_COUNT;
            let id = format!("perf.tile.{tile_index:03}");
            let tile = tree
                .node_as_mut::<PerfTile>(&id)
                .unwrap_or_else(|| panic!("缺少局部脏区目标 {id}"));
            tile.phase = (tile.phase + 1) % 97;
            tree.invalidate(&id);
        }
        Scenario::StaticFrame => {
            assert!(
                tree.dirty().is_empty(),
                "static_frame 必须从无脏区开始；前一个场景未清空脏区"
            );
        }
    }
}

fn input_dirty(tree: &UiTree) -> (bool, u32, u64) {
    let dirty = tree.dirty();
    if dirty.is_full() {
        return (true, 1, VIEWPORT_PX);
    }
    let area = dirty
        .rects()
        .iter()
        .map(|r| {
            let w = r.w.max(0.0) as f64;
            let h = r.h.max(0.0) as f64;
            (w * h).round() as u64
        })
        .sum();
    (false, dirty.rects().len() as u32, area)
}

struct FrameSample {
    wall_us: f64,
    stage_sum_le_wall: bool,
    input_dirty_full: bool,
    input_dirty_rects: u32,
    input_dirty_area: u64,
    stats: RenderStats,
}

fn take_valid_stats(window: &mut Window, backend: BackendKind) -> RenderStats {
    let stats = window.take_render_stats().unwrap_or_else(|| {
        panic!(
            "后端 {} 没有交付 RenderStats；统计未开启或本帧失败",
            backend.name()
        )
    });
    assert_eq!(
        stats.backend,
        backend,
        "后端自报种类必须是 {}",
        backend.name()
    );
    assert_eq!(stats.validate(), Ok(()), "RenderStats 自相矛盾");
    stats
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedFrame {
    Presented,
    Skipped,
}

fn render_one(
    window: &mut Window,
    tree: &mut UiTree,
    expected: ExpectedFrame,
) -> (RenderStats, f64) {
    let started = Instant::now();
    let outcome = WindowBackend::render(window, tree).expect("WindowBackend::render 失败");
    let wall_us = started.elapsed().as_secs_f64() * 1e6;
    let backend = window
        .render_stats_backend()
        .expect("基准要求后端接入 RenderStats");
    let stats = take_valid_stats(window, backend);
    match expected {
        ExpectedFrame::Presented => {
            assert_eq!(
                outcome,
                RenderOutcome::Presented,
                "基准帧必须真正上屏（Presented），不能是 Skipped"
            );
            assert!(
                !stats.counters.frame_skipped,
                "上屏帧不得标记 frame_skipped"
            );
        }
        ExpectedFrame::Skipped => {
            assert_eq!(
                outcome,
                RenderOutcome::Skipped,
                "静态帧必须跳过上屏（Skipped）"
            );
            assert!(
                stats.counters.frame_skipped,
                "跳过帧必须标记 frame_skipped=true"
            );
            assert_eq!(stats.counters.damaged_pixels, 0, "跳过帧不得报告受损像素");
            for id in StageId::ALL {
                assert!(
                    stats.stages.get(id).is_none(),
                    "跳过帧不得有 {} 的测量值（不能把未执行写成 0）",
                    id.name()
                );
            }
        }
    }
    (stats, wall_us)
}

struct ScenarioData {
    scenario: Scenario,
    samples: Vec<FrameSample>,
    cold_receipt: ColdReceipt,
}

#[derive(Clone, Copy)]
struct ColdReceipt {
    instance_drawn: u32,
    atlas_upload_bytes: u64,
    damaged_pixels: u64,
    present_blocking: bool,
    upload_us: Option<f64>,
}

fn run_scenario(
    window: &mut Window,
    tree: &mut UiTree,
    scenario: Scenario,
    warmup: usize,
    frames: usize,
) -> ScenarioData {
    let expected = match scenario {
        Scenario::StaticFrame => ExpectedFrame::Skipped,
        Scenario::FullRefresh | Scenario::PartialDirty => ExpectedFrame::Presented,
    };
    for index in 0..warmup {
        prepare_frame(tree, scenario, index);
        let (stats, _) = render_one(window, tree, expected);
        // 预热帧也必须满足本场景的 Presented/Skipped 契约。
        let _ = stats;
    }

    let mut samples = Vec::with_capacity(frames);
    for index in 0..frames {
        prepare_frame(tree, scenario, warmup + index);
        let (dirty_full, dirty_rects, dirty_area) = input_dirty(tree);
        let (stats, wall_us) = render_one(window, tree, expected);
        let stage_sum = stats.backend_stage_sum().as_secs_f64() * 1e6;
        samples.push(FrameSample {
            wall_us,
            // 2ms 与现有 render_stats_enabled 验收同口径；GPU 阶段并发，不参与求和。
            stage_sum_le_wall: stage_sum <= wall_us + 2_000.0,
            input_dirty_full: dirty_full,
            input_dirty_rects: dirty_rects,
            input_dirty_area: dirty_area,
            stats,
        });
    }

    let cold = samples.first().expect("至少需要一帧").stats;
    let receipt = if samples.is_empty() {
        ColdReceipt {
            instance_drawn: 0,
            atlas_upload_bytes: 0,
            damaged_pixels: 0,
            present_blocking: false,
            upload_us: None,
        }
    } else {
        ColdReceipt {
            instance_drawn: cold.counters.instance_drawn,
            atlas_upload_bytes: cold.counters.atlas_upload_bytes,
            damaged_pixels: cold.counters.damaged_pixels,
            present_blocking: cold.stage(StageId::PresentBlocking).is_measured(),
            upload_us: cold
                .stage(StageId::Upload)
                .duration()
                .map(|d| d.as_secs_f64() * 1e6),
        }
    };

    ScenarioData {
        scenario,
        samples,
        cold_receipt: receipt,
    }
}

// ---------------------------------------------------------------------------
// 聚合与 JSON
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Summary {
    samples: usize,
    min: f64,
    median: f64,
    p95: f64,
    p99: f64,
    max: f64,
}

fn percentile_nearest_rank(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (p.clamp(0.0, 1.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn summarize(mut values: Vec<f64>) -> Summary {
    assert!(!values.is_empty(), "不能聚合空样本");
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if values.len().is_multiple_of(2) {
        (values[values.len() / 2 - 1] + values[values.len() / 2]) * 0.5
    } else {
        values[values.len() / 2]
    };
    Summary {
        samples: values.len(),
        min: values[0],
        median,
        p95: percentile_nearest_rank(&values, 0.95),
        p99: percentile_nearest_rank(&values, 0.99),
        max: *values.last().unwrap(),
    }
}

fn json_escape(value: &str, out: &mut String) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_summary(out: &mut String, summary: Summary) {
    let _ = write!(
        out,
        "\"samples\":{},\"min\":{:.3},\"median\":{:.3},\"p95\":{:.3},\"p99\":{:.3},\"max\":{:.3}",
        summary.samples, summary.min, summary.median, summary.p95, summary.p99, summary.max
    );
}

fn stage_override_reason(id: StageId) -> Option<&'static str> {
    match id {
        StageId::EventDispatch | StageId::Layout | StageId::AfterFrame | StageId::AfterPresent => {
            Some("基准直接调用 WindowBackend::render，不经过 Runtime 调度")
        }
        StageId::TotalFrame => Some(
            "基准直接调用 WindowBackend::render，未经过 Runtime 的 total_frame 打点；请读 wall_us",
        ),
        _ => None,
    }
}

fn write_stage_object(out: &mut String, samples: &[FrameSample], id: StageId) {
    out.push('{');
    if let Some(reason) = stage_override_reason(id) {
        out.push_str("\"status\":\"unavailable\",\"reason\":");
        json_escape(reason, out);
        out.push('}');
        return;
    }

    let mut values = Vec::new();
    let mut missing = 0usize;
    let mut unavailable_reason = None;
    for sample in samples {
        match sample.stats.stage(id) {
            Stage::Measured(d) => values.push(d.as_secs_f64() * 1e6),
            Stage::Unavailable(reason) => {
                missing += 1;
                unavailable_reason.get_or_insert(reason);
            }
            Stage::NotApplicable => {
                out.push_str("\"status\":\"not_applicable\"");
                if let Capability::NotApplicable(reason) = sample.stats.backend.capability(id) {
                    out.push_str(",\"reason\":");
                    json_escape(reason, out);
                }
                out.push('}');
                return;
            }
        }
    }

    if values.is_empty() {
        out.push_str("\"status\":\"unavailable\",\"reason\":");
        json_escape(
            unavailable_reason.unwrap_or("本帧未经过该阶段，且后端没有给出原因"),
            out,
        );
        out.push('}');
        return;
    }

    let summary = summarize(values);
    out.push_str("\"status\":\"measured\",\"unit\":\"us\",");
    write_summary(out, summary);
    let _ = write!(out, ",\"framesWithoutSample\":{missing}");
    out.push('}');
}

fn write_counter_object(out: &mut String, samples: &[FrameSample], get: fn(&FrameCounters) -> u64) {
    let values = samples
        .iter()
        .map(|sample| get(&sample.stats.counters) as f64)
        .collect::<Vec<_>>();
    write_summary(out, summarize(values));
}

fn write_scenario(out: &mut String, data: &ScenarioData) {
    let samples = &data.samples;
    out.push('{');
    let _ = write!(out, "\"frames\":{},", samples.len());

    // input dirty：调用方实际标脏的范围；backendDirty 才是真正清屏/绘制/上屏的面积。
    out.push_str("\"inputDirty\":{");
    let full_frames = samples.iter().filter(|s| s.input_dirty_full).count();
    let rect_values = samples
        .iter()
        .map(|s| s.input_dirty_rects as f64)
        .collect::<Vec<_>>();
    let area_values = samples
        .iter()
        .map(|s| s.input_dirty_area as f64)
        .collect::<Vec<_>>();
    let _ = write!(out, "\"fullFrames\":{full_frames},\"rectCount\":{{");
    write_summary(out, summarize(rect_values));
    out.push_str("},\"areaPx\":{");
    write_summary(out, summarize(area_values));
    out.push_str("}},");

    // 后端统计里的脏区与实际受损像素：这是“上传/绘制是否真的按脏区走”的证据。
    out.push_str("\"backendDirty\":{");
    let damaged_values = samples
        .iter()
        .map(|s| s.stats.counters.damaged_pixels as f64)
        .collect::<Vec<_>>();
    let damaged_summary = summarize(damaged_values);
    let ratio_values = samples
        .iter()
        .map(|s| s.stats.counters.damaged_pixels as f64 / VIEWPORT_PX as f64)
        .collect::<Vec<_>>();
    out.push_str("\"damagedPixels\":{");
    write_summary(out, damaged_summary);
    out.push('}');
    let full_damage_frames = samples
        .iter()
        .filter(|s| s.stats.counters.damaged_pixels == VIEWPORT_PX)
        .count();
    let _ = write!(
        out,
        ",\"fullViewportFrames\":{full_damage_frames},\"areaRatio\":{{"
    );
    write_summary(out, summarize(ratio_values));
    out.push_str("}},");

    out.push_str("\"wallUs\":{");
    let wall = summarize(samples.iter().map(|s| s.wall_us).collect());
    write_summary(out, wall);
    let stage_sum_ok = samples.iter().all(|s| s.stage_sum_le_wall);
    let _ = write!(out, ",\"backendStageSumLeWall\":{stage_sum_ok}");
    out.push_str("},");

    out.push_str("\"stages\":{");
    for (index, id) in StageId::ALL.iter().copied().enumerate() {
        if index > 0 {
            out.push(',');
        }
        json_escape(id.name(), out);
        out.push(':');
        write_stage_object(out, samples, id);
    }
    out.push_str("},");

    out.push_str("\"counters\":{");
    let counters: [(&str, CounterGetter); 6] = [
        ("dirty_rect_count", |c| c.dirty_rect_count as u64),
        ("damaged_pixels", |c| c.damaged_pixels),
        ("instance_pushed", |c| c.instance_pushed as u64),
        ("instance_drawn", |c| c.instance_drawn as u64),
        ("batch_count", |c| c.batch_count as u64),
        ("atlas_upload_bytes", |c| c.atlas_upload_bytes),
    ];
    for (index, (name, get)) in counters.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        json_escape(name, out);
        out.push_str(":{");
        write_counter_object(out, samples, *get);
        out.push('}');
    }
    let skipped = samples
        .iter()
        .filter(|s| s.stats.counters.frame_skipped)
        .count();
    let occluded = samples.iter().filter(|s| s.stats.counters.occluded).count();
    let _ = write!(
        out,
        ",\"flags\":{{\"frame_skipped_frames\":{skipped},\"occluded_frames\":{occluded}}}"
    );
    out.push_str("},");

    out.push_str("\"present\":{");
    let presented = samples
        .iter()
        .filter(|s| s.stats.presented || s.stats.stage(StageId::PresentBlocking).is_measured())
        .count();
    let _ = write!(out, "\"presentedFrames\":{presented},\"skippedFrames\":");
    let skipped_frames = samples.len().saturating_sub(presented);
    let _ = write!(out, "{skipped_frames},\"blocking\":");
    write_stage_object(out, samples, StageId::PresentBlocking);
    out.push_str(",\"compositor\":");
    write_stage_object(out, samples, StageId::Compositor);
    out.push('}');

    let _ = write!(
        out,
        ",\"receipt\":{{\"firstFrameInstanceDrawn\":{},\"firstFrameAtlasUploadBytes\":{},\"firstFrameDamagedPixels\":{},\"firstFramePresentBlockingMeasured\":{},\"totalInstanceDrawn\":{}}}",
        data.cold_receipt.instance_drawn,
        data.cold_receipt.atlas_upload_bytes,
        data.cold_receipt.damaged_pixels,
        data.cold_receipt.present_blocking,
        samples
            .iter()
            .map(|s| s.stats.counters.instance_drawn as u64)
            .sum::<u64>()
    );
    out.push('}');
}

fn write_run_json(
    backend: BackendKind,
    frames: usize,
    warmup: usize,
    window_mode: &str,
    cold: ColdReceipt,
    cold_wall_us: f64,
    scenarios: &[ScenarioData],
) -> String {
    let mut out = String::with_capacity(16 * 1024);
    let _ = write!(
        out,
        "{{\"schemaVersion\":{},\"backend\":\"{}\",\"width\":{},\"height\":{},\"frames\":{},\"warmup\":{},",
        SCHEMA_VERSION,
        backend.name(),
        WIDTH,
        HEIGHT,
        frames,
        warmup
    );
    out.push_str("\"measurement\":{\"clock\":\"std::time::Instant\",\"percentile\":\"nearest-rank\",\"stageUnit\":\"us\",");
    out.push_str("\"windowMode\":");
    json_escape(window_mode, &mut out);
    out.push(',');
    out.push_str("\"fixedViewport\":\"Y901_TEST_DPI_SCALE=1.0 + 1920x1080 DIP\"},");
    out.push_str("\"allocations\":{\"status\":\"unavailable\",\"reason\":");
    json_escape(
        "计时进程不安装计数分配器：仓库现有计数分配器是独立测试二进制（y901-ui perf_alloc / y901-widgets text_perf_audit），其固定开销会污染阶段样本；本字段不把不可用写成 0",
        &mut out,
    );
    out.push_str("},");
    let _ = write!(
        out,
        "\"coldStart\":{{\"instanceDrawn\":{},\"atlasUploadBytes\":{},\"damagedPixels\":{},\"presentBlockingMeasured\":{},\"wallUs\":{:.3},\"upload\":{{",
        cold.instance_drawn,
        cold.atlas_upload_bytes,
        cold.damaged_pixels,
        cold.present_blocking,
        cold_wall_us
    );
    match cold.upload_us {
        Some(us) => {
            let _ = write!(
                out,
                "\"status\":\"measured\",\"unit\":\"us\",\"value\":{us:.3}"
            );
        }
        None => {
            out.push_str("\"status\":\"unavailable\",\"reason\":");
            json_escape("冷启动帧未经过 upload 阶段", &mut out);
        }
    }
    out.push_str("}},");
    out.push_str("\"scenarios\":{");
    for (index, scenario) in scenarios.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        json_escape(scenario.scenario.name(), &mut out);
        out.push(':');
        write_scenario(&mut out, scenario);
    }
    out.push_str("}}");
    out
}

fn human_summary(backend: BackendKind, frames: usize, warmup: usize, scenarios: &[ScenarioData]) {
    eprintln!(
        "[perf-frame] backend={} viewport={}x{} frames={} warmup={}",
        backend.name(),
        WIDTH,
        HEIGHT,
        frames,
        warmup
    );
    eprintln!("[perf-frame] allocations=unavailable（独立计时进程；见 JSON reason）");
    for scenario in scenarios {
        let samples = &scenario.samples;
        let wall = summarize(samples.iter().map(|s| s.wall_us).collect());
        let damaged = summarize(
            samples
                .iter()
                .map(|s| s.stats.counters.damaged_pixels as f64)
                .collect(),
        );
        let damaged_ratio = damaged.median / VIEWPORT_PX as f64;
        let presented = samples
            .iter()
            .filter(|s| s.stats.presented || s.stats.stage(StageId::PresentBlocking).is_measured())
            .count();
        let skipped = samples.len().saturating_sub(presented);
        let frame_skipped = samples
            .iter()
            .filter(|s| s.stats.counters.frame_skipped)
            .count();
        eprintln!(
            "[perf-frame] {} wall_us median={:.0} p95={:.0} p99={:.0} | presented={} skipped={} frame_skipped={} | damaged_px median={:.0} ratio={:.4} | input_dirty_rects median={:.0} input_area median={:.0}",
            scenario.scenario.name(),
            wall.median,
            wall.p95,
            wall.p99,
            presented,
            skipped,
            frame_skipped,
            damaged.median,
            damaged_ratio,
            summarize(samples.iter().map(|s| s.input_dirty_rects as f64).collect()).median,
            summarize(samples.iter().map(|s| s.input_dirty_area as f64).collect()).median
        );
        for id in [
            StageId::RenderPrepare,
            StageId::CommandGen,
            StageId::CpuRaster,
            StageId::Upload,
            StageId::BackendSubmit,
            StageId::PresentBlocking,
            StageId::GpuExecute,
        ] {
            let mut values = Vec::new();
            for sample in samples {
                if let Stage::Measured(d) = sample.stats.stage(id) {
                    values.push(d.as_secs_f64() * 1e6);
                }
            }
            if values.is_empty() {
                continue;
            }
            let stage = summarize(values);
            eprintln!(
                "[perf-frame]   {} samples={} median_us={:.1} p95_us={:.1} p99_us={:.1}",
                id.name(),
                stage.samples,
                stage.median,
                stage.p95,
                stage.p99
            );
        }
        eprintln!(
            "[perf-frame]   present_blocking={} compositor={}",
            if samples
                .iter()
                .all(|s| s.stats.stage(StageId::PresentBlocking).is_measured())
            {
                "measured"
            } else {
                "partial/unavailable"
            },
            match samples[0].stats.stage(StageId::Compositor) {
                Stage::Unavailable(reason) => reason,
                Stage::NotApplicable => "not_applicable",
                Stage::Measured(_) => "MEASURED(非法)",
            }
        );
    }
}

fn create_benchmark_window(backend: BackendKind, fullscreen: bool) -> Result<Window, String> {
    let title = format!(
        "y901 perf-frame-1080p {}{}",
        backend.name(),
        if fullscreen { " fullscreen" } else { "" }
    );
    let options = Options::new(title, WIDTH, HEIGHT).fullscreen(fullscreen);
    Window::create(&options)
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingCtx {
    fills: usize,
    texts: usize,
}

impl TextMetrics for RecordingCtx {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 18.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        18.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for RecordingCtx {
    fn size(&self) -> Size {
        Size::new(WIDTH as f32, HEIGHT as f32)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {
        self.fills += 1;
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
        self.texts += 1;
        text.chars().count() as f32 * 8.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

/// 收据：场景真的产生绘制命令，且局部脏区的面积确实远小于整窗。
///
/// 这是普通 host 测试（不建窗口、不需要 GPU），防止基准场景被改成“空跑”。
#[test]
fn scenario_receipt_emits_real_draws_and_partial_dirty_is_small() {
    let mut tree = UiTree::new(Box::new(PerfScene::new("receipt")));
    tree.layout(Size::new(WIDTH as f32, HEIGHT as f32), &FixedMetrics);

    tree.invalidate_all();
    let mut full = RecordingCtx::default();
    tree.render(&mut full);
    assert!(
        full.fills >= TILE_COUNT * 3,
        "整屏场景必须画出每个 tile 的背景/色块/进度条，实际 fills={}",
        full.fills
    );
    assert!(
        full.texts >= TILE_COUNT * 3,
        "整屏场景必须画出每个 tile 的文本，实际 texts={}",
        full.texts
    );

    prepare_frame(&mut tree, Scenario::PartialDirty, 3);
    let (is_full, rect_count, dirty_area) = input_dirty(&tree);
    assert!(!is_full, "局部场景必须保持局部脏区，不能降级为 full");
    assert_eq!(rect_count, 1, "局部场景应只有一个脏矩形");
    assert!(
        dirty_area < VIEWPORT_PX / 20,
        "局部脏区应小于视口 5%：{dirty_area} / {VIEWPORT_PX}"
    );
    let mut partial = RecordingCtx::default();
    tree.render(&mut partial);
    assert!(
        partial.fills < full.fills,
        "局部帧的 fill 数应少于整屏：{} vs {}",
        partial.fills,
        full.fills
    );
    assert!(
        partial.texts < full.texts,
        "局部帧的文本绘制数应少于整屏：{} vs {}",
        partial.texts,
        full.texts
    );

    prepare_frame(&mut tree, Scenario::StaticFrame, 0);
    assert!(tree.dirty().is_empty(), "静态帧场景不得产生任何脏区");
}

/// 真实 1920×1080 分阶段基准（ignored；脚本用独立进程跑 D3D11 与 soft）。
#[test]
#[ignore = "基准：由 scripts/perf-frame-1080p.ps1 运行"]
fn bench_frame_1080p_full_and_partial() {
    // 这些开关必须在第一次 Window::create / render_stats::enabled 之前设置。
    std::env::set_var("Y901_RENDER_STATS", "1");
    // 固定客户区物理像素：Options 是 DIP，本机 125% 缩放若不用该开关会变成 2400×1350。
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");
    std::env::remove_var("Y901_HEADLESS");
    std::env::remove_var("Y901_FULLSCREEN");
    std::env::remove_var("Y901_SIMULATE_RENDER_FAIL");

    let backend = scene_backend();
    let quick = env_quick();
    let frames = env_usize(
        "Y901_PERF_FRAMES",
        if quick { QUICK_FRAMES } else { DEFAULT_FRAMES },
    );
    let warmup = env_usize(
        "Y901_PERF_WARMUP",
        if quick { QUICK_WARMUP } else { DEFAULT_WARMUP },
    );
    assert!(frames >= 1, "Y901_PERF_FRAMES 必须 >= 1");

    let mut window = create_benchmark_window(backend, false).unwrap_or_else(|err| {
        panic!(
            "创建真实 Win32 窗口失败（backend={}）：{err}",
            backend.name()
        )
    });
    assert!(window.pump(), "窗口在基线泵消息时意外关闭");
    let window_mode = if window.viewport() == (WIDTH, HEIGHT) {
        "windowed"
    } else {
        let got = window.viewport();
        eprintln!(
            "[perf-frame] 窗口化客户区为 {}x{}，无法容纳固定 {}x{}；回退 borderless fullscreen",
            got.0, got.1, WIDTH, HEIGHT
        );
        drop(window);
        window = create_benchmark_window(backend, true).unwrap_or_else(|err| {
            panic!(
                "窗口化无法达到 {}x{}，borderless fullscreen 回退也失败（backend={}）：{err}",
                WIDTH,
                HEIGHT,
                backend.name()
            )
        });
        assert!(window.pump(), "窗口在 fullscreen 回退泵消息时意外关闭");
        "fullscreen_fallback"
    };
    assert_eq!(
        window.render_stats_backend(),
        Some(backend),
        "窗口自报后端种类必须与进程模式一致"
    );

    let mut tree = UiTree::new(Box::new(PerfScene::new("Y901 1920x1080 frame benchmark")));
    window.resize(&mut tree);
    let (vw, vh) = window.viewport();
    assert_eq!(
        (vw, vh),
        (WIDTH, HEIGHT),
        "固定视口未达成：期望 {WIDTH}x{HEIGHT}，实际 {vw}x{vh}"
    );

    // 冷启动帧：真实字形图集上传只会在需要时发生；D3D11 用它做 upload 收据。
    prepare_frame(&mut tree, Scenario::FullRefresh, 0);
    let (cold, cold_wall_us) = render_one(&mut window, &mut tree, ExpectedFrame::Presented);
    assert!(
        cold.counters.damaged_pixels > 0,
        "冷启动帧必须产生实际受损像素"
    );
    if backend == BackendKind::D3d11 {
        assert!(
            cold.counters.instance_drawn > 0,
            "D3D11 冷启动帧必须实际绘制实例"
        );
        assert!(
            cold.counters.atlas_upload_bytes > 0,
            "D3D11 冷启动帧必须上传字形图集，实际 atlas_upload_bytes={}",
            cold.counters.atlas_upload_bytes
        );
        assert!(
            cold.stage(StageId::Upload).is_measured(),
            "D3D11 冷启动帧既已上传字节，upload 阶段必须被测量"
        );
    } else {
        assert!(
            cold.counters.damaged_pixels == VIEWPORT_PX,
            "SoftBackend 每帧整窗重绘，冷启动受损像素应等于视口面积"
        );
    }
    assert!(
        cold.stage(StageId::PresentBlocking).is_measured(),
        "真实窗口基准必须测量 present_blocking；冷启动帧 wall={cold_wall_us:.0}us"
    );
    let cold_receipt = ColdReceipt {
        instance_drawn: cold.counters.instance_drawn,
        atlas_upload_bytes: cold.counters.atlas_upload_bytes,
        damaged_pixels: cold.counters.damaged_pixels,
        present_blocking: cold.stage(StageId::PresentBlocking).is_measured(),
        upload_us: cold
            .stage(StageId::Upload)
            .duration()
            .map(|d| d.as_secs_f64() * 1e6),
    };

    let full = run_scenario(
        &mut window,
        &mut tree,
        Scenario::FullRefresh,
        warmup,
        frames,
    );
    let partial = run_scenario(
        &mut window,
        &mut tree,
        Scenario::PartialDirty,
        warmup,
        frames,
    );
    let static_frame = run_scenario(
        &mut window,
        &mut tree,
        Scenario::StaticFrame,
        warmup,
        frames,
    );
    let scenarios = vec![full, partial, static_frame];

    for scenario in &scenarios {
        match scenario.scenario {
            Scenario::StaticFrame => {
                assert!(
                    !scenario.cold_receipt.present_blocking,
                    "static_frame 不得报告 present_blocking"
                );
                assert!(
                    scenario
                        .samples
                        .iter()
                        .all(|s| s.stats.counters.frame_skipped),
                    "static_frame 的每个采样帧都必须标记 frame_skipped"
                );
                assert!(
                    scenario
                        .samples
                        .iter()
                        .all(|s| s.stats.counters.damaged_pixels == 0),
                    "static_frame 不得报告受损像素"
                );
            }
            Scenario::FullRefresh | Scenario::PartialDirty => {
                assert!(
                    scenario.cold_receipt.present_blocking,
                    "{} 的首个采样帧必须含 present_blocking",
                    scenario.scenario.name()
                );
            }
        }
        assert!(
            scenario.samples.iter().all(|s| s.stage_sum_le_wall),
            "{} 出现后端阶段之和超过 window.render 墙钟（区间重复计数）",
            scenario.scenario.name()
        );
    }
    let partial_damage = summarize(
        scenarios[1]
            .samples
            .iter()
            .map(|s| s.stats.counters.damaged_pixels as f64)
            .collect(),
    );
    let full_damage = summarize(
        scenarios[0]
            .samples
            .iter()
            .map(|s| s.stats.counters.damaged_pixels as f64)
            .collect(),
    );
    assert!(
        partial_damage.median <= full_damage.median,
        "局部场景后端受损面积中位数不应大于整屏场景：{partial_damage:?} vs {full_damage:?}"
    );
    if backend == BackendKind::Soft {
        assert!(
            partial_damage.median > 0.0,
            "soft partial_dirty 必须真实重绘局部脏区"
        );
        assert!(
            partial_damage.median < VIEWPORT_PX as f64 / 20.0,
            "soft partial_dirty 仍在大面积重绘：damaged_pixels 中位数 {}，视口 {}",
            partial_damage.median,
            VIEWPORT_PX
        );
    }

    eprintln!(
        "[perf-frame] window_mode={} actual_viewport={}x{}",
        window_mode, vw, vh
    );
    eprintln!(
        "[perf-frame] cold_start wall_us={:.0} instance_drawn={} atlas_upload_bytes={} upload_us={} damaged_px={} present_blocking={}",
        cold_wall_us,
        cold_receipt.instance_drawn,
        cold_receipt.atlas_upload_bytes,
        cold_receipt
            .upload_us
            .map_or("unavailable".to_string(), |us| format!("{us:.1}")),
        cold_receipt.damaged_pixels,
        cold_receipt.present_blocking
    );
    human_summary(backend, frames, warmup, &scenarios);
    let json = write_run_json(
        backend,
        frames,
        warmup,
        window_mode,
        cold_receipt,
        cold_wall_us,
        &scenarios,
    );
    eprintln!("PERF_FRAME_JSON={json}");
}
