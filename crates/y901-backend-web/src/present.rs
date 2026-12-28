//! 呈现：软后端产出的 BGRA 像素 → canvas（见 `docs/WASM.md` §3.2）。
//!
//! **2026-11-30 重写：两级缓存 + 脏窗口上屏。**
//!
//! ## 为什么要改
//!
//! 旧实现每帧做四件事：`bgra_to_rgba`（分配一个新 `Vec`）→ `createImageData`
//! （**浏览器侧分配**）→ `set` 整块拷贝 → `putImageData(0,0)` 整帧上传。
//! 即使这一帧只改了一个光标，也是**整帧 1.2 MB 的跨界拷贝**。
//!
//! ## 现在的两级缓存
//!
//! | 级 | 在哪 | 存什么 | 作用 |
//! |---|---|---|---|
//! | 1 | Rust 侧 `last_bgra` | 上一帧的 BGRA | 与当前帧逐行比较 → 算出**真实脏窗口** |
//! | 2 | 浏览器侧 `front: ImageData` | canvas 当前显示的内容 | 只改脏窗口，其余像素保持不动 |
//!
//! 两级都对上之后，静态界面每帧的开销是**一次 memcmp 扫描 + 零通道转换 +
//! 0 次 putImageData**（返回 [`UploadPlan::Skip`]），动画界面只转换并上传真正
//! 变了的那几块。
//!
//! **2026-12-02：增量通道转换。** 上一帧缓存改为保存软件后端原始的 BGRA，
//! 因此可以先比较、再决定转换哪些像素：静态帧一次通道交换都不做，局部更新只转换
//! [`UploadPlan::Rects`] 覆盖的矩形，只有首帧 / 大范围变化才整帧转换。脏区比较与
//! 上屏计划不变，2D 与 WebGL2 共用同一份脏区结果。
//!
//! **2026-12-02（续）：WebGL2 零 CPU 转换 + 分块逐字节交换。** WebGL2 路径直接上传
//! 原始 BGRA，由片元着色器在采样后交换 R/B，`pixel_convert` 真实为 0；2D 回退路径
//! 使用 `chunks_exact(4)` 让编译器看到无越界歧义的 4 字节块。32 位位运算版本在
//! 宿主机与 Node/V8 的 wasm32 微基准里都更慢，因此没有保留。
//!
//! ## 为何**不**直接相信 `UiTree` 的脏区
//!
//! 脏区是"组件声明自己变了"的**意图**，而两级缓存要的是"像素真的变了"的**事实**。
//! 二者不一致时（组件忘了标脏、动画跨帧、字体/主题切换），信意图就会把旧像素永久
//! 留在屏幕上 —— 即经典的合成器鬼影。这里**用像素比较兜底**：慢的那 0.2ms 换掉
//! 一整类"画面局部不刷新"的 bug。
//!
//! 像素比较仍是 O(宽×高)，但它只读内存、无跨界调用；实测 800×600 约 0.2ms，
//! 相比每帧 1.2 MB 的 JS 拷贝（约 2–4ms）低一个数量级。

use std::time::Duration;

use y901_runtime::render_stats::{self, BackendKind, RenderStats, StageId};

use crate::bindings::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};
#[cfg(feature = "webgl")]
use crate::webgl::WebGlRenderer;

/// 上屏四段的实测耗时（只在统计开启时填充）。
///
/// 为什么单独成结构体而不是直接在 `present()` 里写 `RenderStats`：
/// 1. `Present` 需要 `&mut self` 取 canvas 句柄，再借 `stats` 会产生借用冲突；
/// 2. **可单测**——`record_upload` 是纯函数，宿主机上就能断言"哪一段写进哪个
///    `StageId`"，而真正的 canvas 调用无法在没有浏览器时执行。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadStages {
    /// 本帧实际转换的 BGRA → RGBA 区域；静态跳过帧为 0。
    pub pixel_convert: Duration,
    /// 脏窗口比较（`last_bgra` vs 当前帧的逐行扫描）。
    pub image_alloc: Duration,
    /// `TypedArray.set(...)`（wasm 内存 → ImageData 的跨界拷贝）。
    pub pixel_copy: Duration,
    /// `putImageData(...)`（真正把像素交给 canvas）。
    pub canvas_blit: Duration,
}

/// 把上屏四段写进统计（`collector` 关闭时**什么都不做**）。
///
/// 为什么不合并成一段：这四段在 Web 上的耗时结构完全不同（通道交换是纯 CPU 循环、
/// 脏窗口比较也是纯 CPU 但访问模式不同、`set` 是跨界拷贝、`putImageData` 是合成前
/// 的最后一步），合并后就无法判断优化该打哪里。
///
/// 为什么收 `&mut Option<RenderStats>`：本函数是"一次写四段"的批量写入，而
/// `Collector` 的规则（关闭时不写、取走语义）由调用方持有；`None` 时本函数是纯
/// no-op。这样单测可以直接构造 `Some(RenderStats::…)`，不必先打开进程级开关。
pub(crate) fn record_upload(stats: &mut Option<RenderStats>, stages: UploadStages) {
    let Some(s) = stats.as_mut() else {
        return;
    };
    s.stages.set(StageId::PixelConvert, stages.pixel_convert);
    s.stages.set(StageId::ImageAlloc, stages.image_alloc);
    s.stages.set(StageId::PixelCopy, stages.pixel_copy);
    s.stages.set(StageId::CanvasBlit, stages.canvas_blit);
}

/// **设备像素**矩形：整数坐标、非空（`w`/`h` 均 > 0）。
///
/// 与 `y901_ui::Rect` 的区别：后者是布局用的 f32 逻辑/物理坐标、允许空与负值；
/// 这里已经取整并裁剪到画布内，可以直接喂给 `putImageData`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PixelRect {
    /// 左上角 X（设备像素）。
    pub x: u32,
    /// 左上角 Y（设备像素）。
    pub y: u32,
    /// 宽（设备像素，≥ 1）。
    pub w: u32,
    /// 高（设备像素，≥ 1）。
    pub h: u32,
}

impl PixelRect {
    /// 像素面积。
    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }
}

/// 一次上屏要做什么（**纯数据**，可在宿主机断言）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadPlan {
    /// 这一帧像素与上一帧**完全相同**：一个 `putImageData` 都不发。
    Skip,
    /// 整帧上传（首帧 / 尺寸变化 / 脏面积过大 / 脏块太碎）。
    Full,
    /// 只上传这些窗口（已裁剪、非空、互不包含）。
    Rects(Vec<PixelRect>),
}

/// 脏窗口总面积超过画布的多少比例就退回整帧上传。
///
/// 为什么是 0.6：一块 `putImageData` 有固定开销（跨界 + 合成），
/// 分块的好处要到"脏面积远小于全屏"时才显现。取 60% 兼顾两者：
/// 滚动、输入光标这类局部更新走分块，整窗切换走全帧。
pub const FULL_UPLOAD_RATIO: f32 = 0.6;

/// 分块上传的最大块数（超过就整帧）。
///
/// 与 `DirtyRegion::MAX_RECTS` 同量级：块数一多，`putImageData` 的调用开销
/// 反而超过一次整帧拷贝。
pub const MAX_UPLOAD_RECTS: usize = 16;

/// 由 CSS 尺寸与设备像素比算出画布的设备像素尺寸。
///
/// **必须是纯函数**：`devicePixelRatio` 可能是非有限值或 0（浏览器缩放过程中、
/// 无头环境下都见过），这类值一旦漏进来就会把画布尺寸算成 0 或 `NaN as u32 = 0`，
/// 随后 `SoftBackend::resize` 一路按 1 像素处理，界面"消失"。
pub fn physical_size(css_w: u32, css_h: u32, dpr: f32) -> (u32, u32) {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let w = (css_w as f32 * scale).round().max(1.0);
    let h = (css_h as f32 * scale).round().max(1.0);
    // `as u32` 对 NaN/负数/超大值有饱和语义；上限再夹一次，避免畸形 DPR 申请巨缓冲。
    ((w as u32).min(16384), (h as u32).min(16384))
}

/// 两个同尺寸的 RGBA 帧之间**真正变化**的窗口。
///
/// 算法：逐行比较 4 字节整数（比逐字节快），把**连续变化行**合成一条横带，
/// 带内再取变化列的左右边界，于是得到"只包住变化像素"的矩形。
///
/// 为什么不合并成一条包围盒：两块不相邻的脏区之间的空白并没有变，
/// 上传它只是浪费带宽；更糟的是把"左上角变、右下角变"合成整屏，
/// 分块就白做了（正是 `DirtyRegion` 注释里记过的教训）。
///
/// 返回上限 `MAX_UPLOAD_RECTS`：超出时调用方会用 [`plan_upload`] 退回整帧。
pub fn damage_rects(prev: &[u8], next: &[u8], w: u32, h: u32) -> Vec<PixelRect> {
    let (w, h) = (w as usize, h as usize);
    let stride = w * 4;
    // 长度不匹配 = 尺寸变了或缓冲异常：返回空表示"无法比较"，由调用方走整帧。
    if stride == 0 || prev.len() < stride * h || next.len() < stride * h {
        return Vec::new();
    }
    let mut out: Vec<PixelRect> = Vec::new();
    let mut y = 0usize;
    while y < h {
        let (prev_row, next_row) = (
            &prev[y * stride..(y + 1) * stride],
            &next[y * stride..(y + 1) * stride],
        );
        if prev_row == next_row {
            y += 1;
            continue;
        }
        // 这一行变了：找到带内**最后一个**变化行，形成横带 [y, y_end)。
        let band_start = y;
        let mut x_min = usize::MAX;
        let mut x_max = 0usize;
        let mut y_end = y + 1;
        while y < h {
            let (p, n) = (
                &prev[y * stride..(y + 1) * stride],
                &next[y * stride..(y + 1) * stride],
            );
            if p == n {
                break;
            }
            for x in 0..w {
                let o = x * 4;
                if p[o..o + 4] != n[o..o + 4] {
                    x_min = x_min.min(x);
                    x_max = x_max.max(x);
                }
            }
            y_end = y + 1;
            y += 1;
        }
        if x_min <= x_max {
            out.push(PixelRect {
                x: x_min as u32,
                y: band_start as u32,
                w: (x_max - x_min + 1) as u32,
                h: (y_end - band_start) as u32,
            });
        }
        if out.len() > MAX_UPLOAD_RECTS {
            // 已经够碎：让调用方退回整帧，别再算了。
            return out;
        }
    }
    out
}

/// 把脏窗口列表变成上屏计划（纯函数）。
///
/// 规则：
/// - 没有脏窗口 → [`UploadPlan::Skip`]（**零** `putImageData`）；
/// - 脏面积占画布 > [`FULL_UPLOAD_RATIO`]，或块数 > [`MAX_UPLOAD_RECTS`] → [`UploadPlan::Full`]；
/// - 否则 → [`UploadPlan::Rects`]。
pub fn plan_upload(viewport: (u32, u32), damage: &[PixelRect]) -> UploadPlan {
    let (w, h) = viewport;
    if w == 0 || h == 0 {
        return UploadPlan::Full;
    }
    if damage.is_empty() {
        return UploadPlan::Skip;
    }
    if damage.len() > MAX_UPLOAD_RECTS {
        return UploadPlan::Full;
    }
    let area: u64 = damage.iter().map(PixelRect::area).sum();
    let total = w as u64 * h as u64;
    if (area as f64) > (total as f64) * (FULL_UPLOAD_RATIO as f64) {
        return UploadPlan::Full;
    }
    UploadPlan::Rects(damage.to_vec())
}

/// 画布呈现器。
pub struct Present {
    /// canvas 句柄。
    pub canvas: HtmlCanvasElement,
    /// 2D 上下文（`getContext("2d")`）。
    pub ctx: Option<CanvasRenderingContext2d>,
    /// 可选 WebGL2 呈现器（feature `webgl`；为 `Some` 时优先于 2D）。
    #[cfg(feature = "webgl")]
    webgl: Option<WebGlRenderer>,
    /// WebGL2 初始化失败原因（仅诊断；失败时已回退 2D）。
    #[cfg(feature = "webgl")]
    webgl_error: Option<String>,
    /// 场景管线连续失败后永久回到“软渲染 + WebGL 纹理上屏”。
    #[cfg(feature = "webgl")]
    gpu_scene_disabled: bool,
    /// 场景资源重建后，下一帧需要让 `GpuScene` 重传所有图片纹理。
    #[cfg(feature = "webgl")]
    gpu_scene_reupload_pending: bool,
    /// 已见过的 WebGL 资源代次。
    #[cfg(feature = "webgl")]
    seen_scene_generation: u64,
    /// 成功提交的 GPU 场景帧数（诊断）。
    #[cfg(feature = "webgl")]
    gpu_scene_frames: u64,
    /// 最近一帧 GPU 场景实例数（诊断）。
    #[cfg(feature = "webgl")]
    gpu_scene_instances: u32,
    /// 最近一帧 GPU 场景实际绘制实例数（诊断）。
    #[cfg(feature = "webgl")]
    gpu_scene_drawn: u32,
    /// 最近一帧 GPU 场景批次数（诊断）。
    #[cfg(feature = "webgl")]
    gpu_scene_batches: u32,
    /// 最近一帧 GPU 场景上传的字形图集字节数（诊断）。
    #[cfg(feature = "webgl")]
    gpu_scene_atlas_bytes: u64,
    /// 发生过字形图集上传的 GPU 场景帧数（累计，跨上下文恢复保留）。
    #[cfg(feature = "webgl")]
    gpu_scene_atlas_uploads: u64,
    /// 累计上传的字形图集字节数（跨上下文恢复保留）。
    #[cfg(feature = "webgl")]
    gpu_scene_atlas_bytes_total: u64,
    /// **第一级缓存：上一帧的 BGRA**（软件后端原始通道序）。
    ///
    /// 保存 BGRA 而不是 RGBA 的目的：可以直接与软后端的当前帧比较，
    /// 先算出真实脏区，再只把脏区做通道转换。空 `Vec` = 还没有有效帧
    /// （首帧、尺寸变化后），此时必须整帧转换并上传。
    last_bgra: Vec<u8>,
    /// **第二级缓存：浏览器侧的持久 `ImageData`**（canvas 的"前缓冲"）。
    ///
    /// 只改脏窗口、只把脏窗口 `putImageData` 上去，其余像素原地不动。
    /// 尺寸变化时丢弃重建。
    front: Option<ImageData>,
    /// `front` 的尺寸（设备像素）。
    front_size: (u32, u32),
    /// BGRA → RGBA 的复用缓冲（每帧重填，避免每帧新分配）。
    scratch: Vec<u8>,
    /// 上一次上屏用了什么策略（诊断用，不影响行为）。
    last_plan: UploadPlan,
    /// 最近一次**真正上传并绘制**的策略（诊断用；静态帧不会覆盖它）。
    ///
    /// 与 `last_plan` 分开的理由：一次输入变化后，下一帧会立即恢复成
    /// [`UploadPlan::Skip`]；只看 `last_plan` 的验收探针可能永远看不到
    /// `Rects` / `Full`。这个字段保留"最后一次有像素跨界"的事实。
    last_upload: UploadPlan,
    /// 成功上屏的帧数（诊断用）。WebGL2 与 2D 都计数。
    uploaded_frames: u64,
    /// 进入上屏函数的帧数（诊断用；含静态跳过帧）。
    present_calls: u64,
    /// `WindowBackend::render` 被调用的次数（含脏区为空、未上屏的帧）。
    render_calls: u64,
    /// 因脏区为空而跳过的帧数（诊断用）。
    skipped_frames: u64,
    /// **分阶段统计收集器**（`Y901_RENDER_STATS` 开启时才有值）。
    ///
    /// 放在 `Present` 而不是 `WasmWindow` 的理由：`WasmWindow` 是**借用式薄包装**
    ///（`&mut SoftBackend` / `&mut Present`），给它加字段会改变公开结构体的字面量
    /// 构造方式；而 `Present` 是 `WasmState` 长期持有的所有者，天然适合放统计。
    collector: render_stats::Collector,
    /// Web 开发者调试面板是否要求**逐帧强制采样**。
    ///
    /// 与 `Y901_RENDER_STATS` 相互独立：浏览器里通常拿不到进程环境变量，
    /// 调试 API 通过这个开关按需采集，关闭后恢复为零开销路径。
    debug_stats: bool,
}

#[cfg(feature = "webgl")]
fn record_atlas_upload(uploads: &mut u64, total_bytes: &mut u64, bytes: u64) {
    if bytes == 0 {
        return;
    }
    *uploads = uploads.saturating_add(1);
    *total_bytes = total_bytes.saturating_add(bytes);
}

#[cfg(feature = "webgl")]
fn scene_failure_is_permanent(scene_error: Option<&str>) -> bool {
    scene_error.is_some()
}

impl Present {
    /// 用 canvas 构造；上下文在这里取一次，后续每帧复用。
    pub fn new(canvas: HtmlCanvasElement) -> Self {
        #[cfg(feature = "webgl")]
        let (webgl, webgl_error, seen_scene_generation) = match WebGlRenderer::new(&canvas) {
            Ok(renderer) => {
                let generation = renderer.resources_generation();
                (Some(renderer), None, generation)
            }
            Err(error) => (None, Some(error), 0),
        };
        #[cfg(feature = "webgl")]
        let ctx = if webgl.is_some() {
            None
        } else {
            canvas.get_context("2d")
        };
        #[cfg(not(feature = "webgl"))]
        let ctx = canvas.get_context("2d");

        Self {
            canvas,
            ctx,
            #[cfg(feature = "webgl")]
            webgl,
            #[cfg(feature = "webgl")]
            webgl_error,
            #[cfg(feature = "webgl")]
            gpu_scene_disabled: false,
            #[cfg(feature = "webgl")]
            gpu_scene_reupload_pending: false,
            #[cfg(feature = "webgl")]
            seen_scene_generation,
            #[cfg(feature = "webgl")]
            gpu_scene_frames: 0,
            #[cfg(feature = "webgl")]
            gpu_scene_instances: 0,
            #[cfg(feature = "webgl")]
            gpu_scene_drawn: 0,
            #[cfg(feature = "webgl")]
            gpu_scene_batches: 0,
            #[cfg(feature = "webgl")]
            gpu_scene_atlas_bytes: 0,
            #[cfg(feature = "webgl")]
            gpu_scene_atlas_uploads: 0,
            #[cfg(feature = "webgl")]
            gpu_scene_atlas_bytes_total: 0,
            last_bgra: Vec::new(),
            front: None,
            front_size: (0, 0),
            scratch: Vec::new(),
            last_plan: UploadPlan::Skip,
            last_upload: UploadPlan::Skip,
            uploaded_frames: 0,
            present_calls: 0,
            render_calls: 0,
            skipped_frames: 0,
            collector: render_stats::Collector::new(BackendKind::Web),
            debug_stats: false,
        }
    }

    /// 释放 canvas 上下文、WebGL 资源与 CPU 上屏缓存（幂等）。
    ///
    /// 仅用于 runtime 终止。`WebGlRenderer` 的 `Drop` 会在上下文未丢失时删除
    /// program/VAO/buffer/texture/FBO；随后丢弃上一帧 BGRA、前缓冲与转换 scratch。
    pub fn release_resources(&mut self) {
        #[cfg(feature = "webgl")]
        {
            self.webgl = None;
            self.gpu_scene_reupload_pending = false;
        }
        self.ctx = None;
        self.front = None;
        self.front_size = (0, 0);
        self.last_bgra = Vec::new();
        self.scratch = Vec::new();
        self.last_plan = UploadPlan::Skip;
        self.last_upload = UploadPlan::Skip;
    }

    // ---- 分阶段统计（A 阶段第 5 步：Web）----
    //
    // 规则集中在本 crate 依赖的 `render_stats::Collector`（三个软后端共用）。
    // 这里保留同名入口，是因为 `WasmWindow::render` 只借到 `&mut Present`，
    // 让 Present 直接转发比自己再抄一遍 6 个方法更不容易写错。

    /// 每帧开始（统计关闭时不分配、不读时钟）。
    pub fn stats_begin_frame(&mut self) {
        self.collector.begin_frame_with(self.debug_stats);
    }

    /// 开关开发者调试采样。
    ///
    /// 关闭时丢弃尚未取走的半帧数据，避免调试面板把上一轮采样当成当前值。
    pub fn set_debug_stats(&mut self, on: bool) {
        self.debug_stats = on;
        if !on {
            self.collector.discard();
        }
    }

    /// 统计是否开启（**本帧**是否要打点）。
    #[inline]
    pub fn stats_enabled(&self) -> bool {
        self.collector.enabled()
    }

    /// 写入某阶段的**已算好的耗时**（`None` = 统计关闭，什么都不做）。
    ///
    /// 为什么收 `Option<Duration>` 而不是 `Option<Instant>`：后者要求本 crate 的签名
    /// 暴露 `web_time::Instant`（本 crate 不依赖 `web-time`），而调用方拿到的正是
    /// `render_stats::since(start)` 的结果 —— 少一层类型穿透。
    #[inline]
    pub fn stats_record(&mut self, id: StageId, elapsed: Option<Duration>) {
        self.collector.record_elapsed(id, elapsed);
    }

    /// 记录脏区计数（块数 + 覆盖像素数）。
    pub fn stats_dirty(&mut self, rects: u32, pixels: u64) {
        self.collector.set_dirty(rects, pixels);
    }

    /// 跳过帧：后端没有渲染，但统计对象照常交付。
    pub fn stats_mark_skipped(&mut self) {
        self.collector.mark_skipped();
    }

    /// 帧末：把"CPU 后端确实没有的量"显式写 0（不是"测得 0"）。
    pub fn stats_finish(&mut self) {
        self.collector.finish();
    }

    /// 帧末：交付 GPU 场景路径的真实计数器（不会清零实例/图集字节）。
    #[cfg(feature = "webgl")]
    pub fn stats_finish_gpu(&mut self) {
        self.collector.finish_gpu(
            self.gpu_scene_atlas_bytes,
            self.gpu_scene_instances,
            self.gpu_scene_drawn,
            self.gpu_scene_batches,
        );
    }

    /// 取走本帧统计（**取走语义**：第二次调用必为 `None`）。
    pub fn take_render_stats(&mut self) -> Option<RenderStats> {
        self.collector.take()
    }

    /// 上一次上屏实际用的策略（诊断用）。
    pub fn last_plan(&self) -> &UploadPlan {
        &self.last_plan
    }

    /// 最近一次真正上传并绘制的策略（诊断用）。
    pub fn last_upload(&self) -> &UploadPlan {
        &self.last_upload
    }

    /// 成功上屏的帧数（诊断用）。
    pub fn uploaded_frames(&self) -> u64 {
        self.uploaded_frames
    }

    /// 进入上屏函数的帧数（诊断用）。
    pub fn present_calls(&self) -> u64 {
        self.present_calls
    }

    /// 进入 `WindowBackend::render` 的帧数（含静态跳过帧）。
    pub fn render_calls(&self) -> u64 {
        self.render_calls
    }

    /// 因脏区为空而跳过的帧数。
    pub fn skipped_frames(&self) -> u64 {
        self.skipped_frames
    }

    /// 记录一次 render 入口。
    pub fn note_render_started(&mut self) {
        self.render_calls = self.render_calls.saturating_add(1);
    }

    /// 记录一次“脏区为空、零上屏”的跳过帧。
    pub fn note_render_skipped(&mut self) {
        self.skipped_frames = self.skipped_frames.saturating_add(1);
    }

    /// 当前实际使用的呈现器：`webgl2` / `2d` / `none`。
    pub fn renderer_name(&self) -> &'static str {
        #[cfg(feature = "webgl")]
        if self.webgl.is_some() {
            return "webgl2";
        }
        if self.ctx.is_some() {
            "2d"
        } else {
            "none"
        }
    }

    /// WebGL2 初始化失败原因（成功或未启用 feature 时为 `None`）。
    #[cfg(feature = "webgl")]
    pub fn webgl_error(&self) -> Option<&str> {
        self.webgl
            .as_ref()
            .and_then(WebGlRenderer::error)
            .or(self.webgl_error.as_deref())
    }

    /// WebGL2 上下文事件信号句柄（初始化失败或未启用 feature 时为 `None`）。
    ///
    /// 监听器只记录丢失/恢复计数；真正的资源重建发生在上屏路径，
    /// 避免 DOM 回调借用 `WasmState`。
    #[cfg(feature = "webgl")]
    pub fn webgl_context_signals(&self) -> Option<crate::webgl::WebGlContextSignals> {
        self.webgl.as_ref().map(WebGlRenderer::signals)
    }

    /// WebGL2 上下文状态快照（初始化失败或未启用 feature 时为 `None`）。
    #[cfg(feature = "webgl")]
    pub fn webgl_context_status(&self) -> Option<crate::webgl::WebGlContextStatus> {
        self.webgl.as_ref().map(WebGlRenderer::context_status)
    }

    /// WebGL2 实例化场景管线是否可用。
    #[cfg(feature = "webgl")]
    pub fn webgl_scene_ready(&self) -> bool {
        !self.gpu_scene_disabled && self.webgl.as_ref().is_some_and(WebGlRenderer::scene_ready)
    }

    /// 实例化场景管线是否已被永久禁用（shader/资源硬失败）。
    #[cfg(feature = "webgl")]
    pub fn webgl_scene_disabled(&self) -> bool {
        self.gpu_scene_disabled
    }

    /// WebGL2 场景管线编译/创建失败原因。
    #[cfg(feature = "webgl")]
    pub fn webgl_scene_error(&self) -> Option<&str> {
        self.webgl.as_ref().and_then(WebGlRenderer::scene_error)
    }

    /// 下一帧 GPU 资源是否需要整体重建（上下文丢失/恢复）。
    #[cfg(feature = "webgl")]
    pub fn webgl_needs_full_upload(&self) -> bool {
        self.webgl
            .as_ref()
            .is_some_and(WebGlRenderer::needs_full_upload)
    }

    /// 取走“场景资源已重建，需要重传全部图片纹理”的请求。
    #[cfg(feature = "webgl")]
    pub fn take_gpu_scene_reupload_request(&mut self) -> bool {
        std::mem::take(&mut self.gpu_scene_reupload_pending)
    }

    /// 成功提交的实例化 GPU 场景帧数。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_frames(&self) -> u64 {
        self.gpu_scene_frames
    }

    /// 最近一帧 GPU 场景实例数。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_instances(&self) -> u32 {
        self.gpu_scene_instances
    }

    /// 最近一帧 GPU 场景实际绘制实例数。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_drawn(&self) -> u32 {
        self.gpu_scene_drawn
    }

    /// 最近一帧 GPU 场景批次数。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_batches(&self) -> u32 {
        self.gpu_scene_batches
    }

    /// 最近一帧 GPU 场景上传的字形图集字节数。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_atlas_bytes(&self) -> u64 {
        self.gpu_scene_atlas_bytes
    }

    /// 发生过字形图集上传的 GPU 场景帧数（累计）。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_atlas_uploads(&self) -> u64 {
        self.gpu_scene_atlas_uploads
    }

    /// 累计上传的字形图集字节数。
    #[cfg(feature = "webgl")]
    pub fn gpu_scene_atlas_bytes_total(&self) -> u64 {
        self.gpu_scene_atlas_bytes_total
    }

    /// 提交一帧实例化 GPU 场景。
    ///
    /// 成功返回 `true` 并更新本帧诊断计数；失败返回 `false`，调用方应在本帧
    /// 回到软后端 + 纹理上屏。
    #[cfg(feature = "webgl")]
    pub fn present_gpu_scene(
        &mut self,
        scene: &y901_render::GpuScene,
        atlas: &[u8],
        atlas_size: u32,
        meta: &y901_render::GpuFrameMeta,
        clear: y901_ui::Color,
    ) -> bool {
        self.present_calls = self.present_calls.saturating_add(1);
        let Some(webgl) = self.webgl.as_mut() else {
            return false;
        };
        match webgl.render_scene(scene, atlas, atlas_size, meta, clear) {
            Ok(stats) => {
                self.last_plan = UploadPlan::Full;
                self.last_upload = UploadPlan::Full;
                self.uploaded_frames = self.uploaded_frames.saturating_add(1);
                self.gpu_scene_frames = self.gpu_scene_frames.saturating_add(1);
                self.gpu_scene_instances = stats.instances;
                self.gpu_scene_drawn = stats.instances_drawn;
                self.gpu_scene_batches = stats.batches;
                self.gpu_scene_atlas_bytes = stats.atlas_bytes;
                record_atlas_upload(
                    &mut self.gpu_scene_atlas_uploads,
                    &mut self.gpu_scene_atlas_bytes_total,
                    stats.atlas_bytes,
                );
                self.seen_scene_generation = webgl.resources_generation();
                let (w, h) = (scene.viewport().w as u64, scene.viewport().h as u64);
                self.collector.set_dirty(1, w * h);
                self.front_size = (
                    scene.viewport().w.max(1.0) as u32,
                    scene.viewport().h.max(1.0) as u32,
                );
                self.last_bgra.clear();
                true
            }
            Err(error) => {
                eprintln!("[y901] WebGL2 场景提交失败：{error}");
                self.last_bgra.clear();
                // 上下文丢失、资源等待重建、图集/图片纹理上传失败都只影响本帧：
                // 本帧走 CPU+纹理上屏，下一帧重传全部图片后重试实例场景。
                // 只有场景 shader/资源创建失败才永久禁用。
                if scene_failure_is_permanent(webgl.scene_error()) {
                    self.gpu_scene_disabled = true;
                } else {
                    self.gpu_scene_reupload_pending = true;
                }
                false
            }
        }
    }

    /// **整帧上屏**（保留旧入口；内部走 [`Self::present_dirty`] 的整帧分支）。
    ///
    /// `pixels` 是软后端产出的 BGRA，浏览器要 RGBA。
    pub fn present(&mut self, pixels: &[u8], w: u32, h: u32) {
        self.present_dirty(pixels, w, h);
    }

    /// **两级缓存上屏**：与上一帧比较 → 只上传真正变化的窗口。
    ///
    /// 返回本帧实际采用的策略，便于诊断与测试。
    pub fn present_dirty(&mut self, pixels: &[u8], w: u32, h: u32) -> UploadPlan {
        #[cfg(feature = "webgl")]
        let has_renderer = self.ctx.is_some() || self.webgl.is_some();
        #[cfg(not(feature = "webgl"))]
        let has_renderer = self.ctx.is_some();
        if !has_renderer {
            // 没有可用上下文：静默跳过上屏（不崩），状态里也**不要**留半帧数据。
            return UploadPlan::Skip;
        }
        self.present_calls = self.present_calls.saturating_add(1);
        let on = self.collector.enabled();

        // ---- 1) 先在 BGRA 上比较脏窗口（不做任何通道转换）----
        let need = (w as usize) * (h as usize) * 4;
        let t = render_stats::mark(on);
        // 尺寸变了、或还没有有效上一帧 ⇒ 无法比较 ⇒ 整帧。
        //
        // WebGL 上下文丢失/恢复后，canvas 上的纹理和 GPU 资源都不可信：
        // 即使 CPU 像素没变，也必须丢弃上一帧缓存并整帧重传。
        #[cfg(feature = "webgl")]
        let webgl_recovering = self
            .webgl
            .as_ref()
            .is_some_and(WebGlRenderer::needs_full_upload);
        #[cfg(not(feature = "webgl"))]
        let webgl_recovering = false;
        let usable_prev = self.last_bgra.len() == need && need > 0 && !webgl_recovering;
        let damage = if usable_prev && self.front_size == (w, h) {
            damage_rects(&self.last_bgra, pixels, w, h)
        } else {
            Vec::new()
        };
        let plan = if usable_prev && self.front_size == (w, h) {
            plan_upload((w, h), &damage)
        } else {
            UploadPlan::Full
        };
        let compare = render_stats::since(t).unwrap_or_default();
        self.last_plan = plan.clone();
        if plan == UploadPlan::Skip {
            // **静态界面：一个跨界调用都不发。**
            self.collector.set_dirty(0, 0);
            record_upload(
                self.collector.stats_mut(),
                UploadStages {
                    pixel_convert: Duration::ZERO,
                    image_alloc: compare,
                    ..Default::default()
                },
            );
            return plan;
        }

        // ---- 2) WebGL2：直接上传原始 BGRA，R/B 交换交给片元着色器 ----
        //
        // 这条路径不再分配 / 填充 `scratch`：纹理采样得到的是 B,G,R,A，
        // 片元着色器输出 R,G,B,A。因而 `pixel_convert` 在这里是真实的 0，
        // 而不是"没测到"；跨界的 `texSubImage2D` 仍在 `pixel_copy` 里计时。
        #[cfg(feature = "webgl")]
        if let Some(webgl) = self.webgl.as_mut() {
            let t = render_stats::mark(on);
            let uploaded = webgl.upload(pixels, w, h, &plan);
            let upload = render_stats::since(t).unwrap_or_default();
            let t = render_stats::mark(on);
            if uploaded {
                webgl.draw();
            }
            let draw = render_stats::since(t).unwrap_or_default();

            if uploaded {
                let generation = webgl.resources_generation();
                if generation != self.seen_scene_generation {
                    self.seen_scene_generation = generation;
                    self.gpu_scene_reupload_pending = true;
                }
                // WebGL 的第一帧也要记住尺寸，后续帧才能用真实脏窗口。
                self.front_size = (w, h);
                commit_last_bgra(&mut self.last_bgra, pixels, w, &plan);
                self.last_upload = plan.clone();
                self.uploaded_frames = self.uploaded_frames.saturating_add(1);
            } else {
                // 上下文丢失 / 上传失败：下一帧强制整帧重建。
                self.last_bgra.clear();
            }

            let pixels_uploaded = if uploaded {
                uploaded_pixels(&plan, w, h)
            } else {
                0
            };
            self.collector
                .set_dirty(damage.len().max(1) as u32, pixels_uploaded);
            record_upload(
                self.collector.stats_mut(),
                UploadStages {
                    pixel_convert: Duration::ZERO,
                    image_alloc: Duration::ZERO,
                    pixel_copy: upload + compare,
                    canvas_blit: draw,
                },
            );
            return plan;
        }

        let Some(ctx) = self.ctx.as_ref() else {
            return UploadPlan::Skip;
        };

        // ---- 3) 2D 回退：只转换本帧真正要上传的像素 ----
        if self.scratch.len() != need {
            self.scratch.resize(need, 0);
        }
        let t = render_stats::mark(on);
        convert_upload_into(pixels, &mut self.scratch, w, &plan);
        let convert = render_stats::since(t).unwrap_or_default();

        // ---- 4) 准备前缓冲（尺寸变化才重建）----
        let t = render_stats::mark(on);
        if self.front.is_none() || self.front_size != (w, h) {
            self.front = Some(ctx.create_image_data(w, h));
            self.front_size = (w, h);
        }
        let alloc = render_stats::since(t).unwrap_or_default();

        let Some(front) = self.front.as_ref() else {
            return UploadPlan::Skip;
        };

        // ---- 5) 把脏窗口写进前缓冲，再只把那些窗口交给 canvas ----
        let t = render_stats::mark(on);
        match &plan {
            UploadPlan::Full => {
                front.data().set_from(&self.scratch, 0);
            }
            UploadPlan::Rects(rects) => {
                let mut data = front.data();
                for r in rects {
                    copy_rect_into(&self.scratch, &mut data, w, *r);
                }
            }
            UploadPlan::Skip => {}
        }
        let copy = render_stats::since(t).unwrap_or_default();

        let t = render_stats::mark(on);
        match &plan {
            UploadPlan::Full => ctx.put_image_data(front, 0.0, 0.0),
            UploadPlan::Rects(rects) => {
                for r in rects {
                    ctx.put_image_data_region(front, 0.0, 0.0, r.x, r.y, r.w, r.h);
                }
            }
            UploadPlan::Skip => {}
        }
        let blit = render_stats::since(t).unwrap_or_default();

        // ---- 6) 更新第一级缓存（必须与 canvas 上现在显示的内容一致）----
        commit_last_bgra(&mut self.last_bgra, pixels, w, &plan);
        self.last_upload = plan.clone();
        self.uploaded_frames = self.uploaded_frames.saturating_add(1);

        let pixels_uploaded = uploaded_pixels(&plan, w, h);
        self.collector
            .set_dirty(damage.len().max(1) as u32, pixels_uploaded);

        record_upload(
            self.collector.stats_mut(),
            UploadStages {
                pixel_convert: convert,
                image_alloc: alloc,
                pixel_copy: copy + compare,
                canvas_blit: blit,
            },
        );
        plan
    }
}

fn commit_last_bgra(last: &mut Vec<u8>, pixels: &[u8], w: u32, plan: &UploadPlan) {
    match plan {
        UploadPlan::Full => {
            last.clear();
            last.extend_from_slice(pixels);
        }
        UploadPlan::Rects(rects) => {
            for r in rects {
                copy_rect_into(pixels, last, w, *r);
            }
        }
        UploadPlan::Skip => {}
    }
}

/// 按上屏计划做最小范围的 BGRA → RGBA 转换。
///
/// `Skip` 必须保持目标缓冲一字节都不动：静态帧的 CPU 成本应只剩脏区比较。
fn convert_upload_into(src: &[u8], dst: &mut [u8], w: u32, plan: &UploadPlan) {
    match plan {
        UploadPlan::Full => bgra_to_rgba_into(src, dst, dst.len()),
        UploadPlan::Rects(rects) => {
            for r in rects {
                bgra_rect_to_rgba_into(src, dst, w, *r);
            }
        }
        UploadPlan::Skip => {}
    }
}

fn uploaded_pixels(plan: &UploadPlan, w: u32, h: u32) -> u64 {
    match plan {
        UploadPlan::Full => w as u64 * h as u64,
        UploadPlan::Rects(rects) => rects.iter().map(PixelRect::area).sum(),
        UploadPlan::Skip => 0,
    }
}

/// 把 RGBA 缓冲里的一个矩形**按行**写进目标缓冲（同为 `w` 宽的紧凑 RGBA）。
///
/// 为什么按行而不是整块：目标可能是 `ImageData`（JS 侧），跨界写入的最小粒度就是
/// 一行（`TypedArray.set(row, offset)`）；也可能是我们自己的 `Vec`，按行拷贝同样正确。
fn copy_rect_into<D: FrameTarget + ?Sized>(src: &[u8], dst: &mut D, w: u32, r: PixelRect) {
    let stride = w as usize * 4;
    let row_bytes = r.w as usize * 4;
    for dy in 0..r.h as usize {
        let y = r.y as usize + dy;
        let start = y * stride + r.x as usize * 4;
        dst.write_row(&src[start..start + row_bytes], start);
    }
}

/// 可以按行接收像素的目标：`ImageData.data()`（跨界的 JS 数组）与本 crate 的帧缓存。
///
/// 为什么抽成 trait：脏窗口写两处 —— 浏览器前缓冲（`Uint8ClampedArray`，跨界）与
/// Rust 侧第一级缓存（`Vec<u8>`，纯内存）。两处的偏移算法完全相同，差别只在写一行
/// 的实现，抽出来就不会出现"两处算法各写一遍、其中一处偏移算错"的问题。
pub trait FrameTarget {
    /// 把 `row` 写到目标缓冲的 `offset`（**字节偏移**）处。
    fn write_row(&mut self, row: &[u8], offset: usize);
}

impl FrameTarget for crate::bindings::Uint8ClampedArray {
    fn write_row(&mut self, row: &[u8], offset: usize) {
        self.set_from(row, offset as u32);
    }
}

impl FrameTarget for Vec<u8> {
    fn write_row(&mut self, row: &[u8], offset: usize) {
        // 越界返回而不是 panic：上屏路径上一旦 panic，整个 rAF 循环就断了。
        if let Some(dst) = self.get_mut(offset..offset + row.len()) {
            dst.copy_from_slice(row);
        }
    }
}

/// **纯函数**：BGRA → RGBA，逐像素换 R/B 通道，alpha 与**行序**都不变。
///
/// 为什么不就地改：调用方给的是软后端的复用缓冲；这里返回新 `Vec` 更安全，也便于单测。
pub fn bgra_to_rgba(src: &[u8], _w: u32, _h: u32) -> Vec<u8> {
    // `bgra_to_rgba_into` 按 `dst.len()` 截断，必须先按目标长度分配好（不能只留容量）。
    let mut out = vec![0u8; src.len()];
    bgra_to_rgba_into(src, &mut out, src.len());
    out
}

/// BGRA → RGBA 写入**已分配好**的 `dst`（长度必须 ≥ `need`）。
///
/// 与 [`bgra_to_rgba`] 的区别：不分配。上屏每帧都跑，`Vec::with_capacity` 也是分配。
fn bgra_to_rgba_into(src: &[u8], dst: &mut [u8], need: usize) {
    let n = need.min(dst.len()).min(src.len()) / 4 * 4;
    bgra_row_to_rgba_into(&src[..n], &mut dst[..n]);
}

/// 把一块**同一行内**的 BGRA 字节串转换成 RGBA。
///
/// 抽出来的原因：整帧转换与脏矩形转换共用同一条通道交换逻辑，
/// 避免"整帧是对的、局部却把 B/R 写反"这种只会在浏览器里暴露的问题。
#[inline]
fn bgra_row_to_rgba_into(src: &[u8], dst: &mut [u8]) {
    let n = src.len().min(dst.len()) / 4 * 4;
    // 固定 4 字节块让边界检查只发生一次；编译器可把 R/B 交换合并为宽 load/store。
    // 不手写 u32 位运算：实测宿主机与 wasm32 都更慢，而且会多一条字节序假设。
    for (s, d) in src[..n].chunks_exact(4).zip(dst[..n].chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

/// 只转换一个脏矩形；矩形外的目标字节保持原样。
fn bgra_rect_to_rgba_into(src: &[u8], dst: &mut [u8], w: u32, r: PixelRect) {
    let stride = w as usize * 4;
    let row_bytes = r.w as usize * 4;
    for dy in 0..r.h as usize {
        let y = r.y as usize + dy;
        let start = y * stride + r.x as usize * 4;
        bgra_row_to_rgba_into(
            &src[start..start + row_bytes],
            &mut dst[start..start + row_bytes],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "webgl")]
    #[test]
    fn transient_scene_upload_errors_do_not_disable_the_pipeline() {
        assert!(
            !scene_failure_is_permanent(None),
            "图片纹理创建/上传失败必须下一帧重试，不能永久禁用场景"
        );
        assert!(
            scene_failure_is_permanent(Some("compileShader 失败")),
            "场景 shader/资源初始化失败才应永久禁用"
        );
    }

    #[cfg(feature = "webgl")]
    #[test]
    fn rebuilt_scene_resources_are_observed_and_schedule_image_reupload() {
        let src = include_str!("present.rs");
        let dirty_start = src
            .find("pub fn present_dirty(")
            .expect("present_dirty 存在");
        let dirty_end = src[dirty_start..]
            .find("let Some(ctx) = self.ctx.as_ref()")
            .map(|offset| dirty_start + offset)
            .expect("WebGL 上传分支结束");
        let dirty = &src[dirty_start..dirty_end];
        for required in [
            "let generation = webgl.resources_generation();",
            "if generation != self.seen_scene_generation {",
            "self.seen_scene_generation = generation;",
            "self.gpu_scene_reupload_pending = true;",
        ] {
            assert!(dirty.contains(required), "上屏恢复路径缺少：{required}");
        }

        let scene_start = src
            .find("pub fn present_gpu_scene(")
            .expect("present_gpu_scene 存在");
        let scene_end = src[scene_start..]
            .find("pub fn present(")
            .map(|offset| scene_start + offset)
            .expect("present_gpu_scene 方法体结束");
        let scene = &src[scene_start..scene_end];
        assert!(scene.contains("self.seen_scene_generation = webgl.resources_generation();"));
        let error_branch = scene
            .split("Err(error) =>")
            .nth(1)
            .expect("present_gpu_scene 错误分支存在");
        assert!(
            error_branch.contains("if scene_failure_is_permanent(webgl.scene_error())")
                && error_branch.contains("self.gpu_scene_disabled = true;")
                && error_branch.contains("self.gpu_scene_reupload_pending = true;"),
            "临时失败必须请求下一帧重传图片，而不是永久禁用场景"
        );

        let take_start = src
            .find("pub fn take_gpu_scene_reupload_request")
            .expect("take_gpu_scene_reupload_request 存在");
        let take_end = src[take_start..]
            .find("/// 成功提交的实例化 GPU 场景帧数")
            .map(|offset| take_start + offset)
            .expect("take_gpu_scene_reupload_request 方法体结束");
        assert!(
            src[take_start..take_end]
                .contains("std::mem::take(&mut self.gpu_scene_reupload_pending)"),
            "重传请求必须是一帧一次性消费，不能在连续帧重复触发"
        );
    }

    #[cfg(feature = "webgl")]
    #[test]
    fn atlas_upload_counters_ignore_zero_and_saturate() {
        let mut uploads = 0u64;
        let mut total = 0u64;
        record_atlas_upload(&mut uploads, &mut total, 0);
        assert_eq!((uploads, total), (0, 0));
        record_atlas_upload(&mut uploads, &mut total, 12);
        assert_eq!((uploads, total), (1, 12));
        record_atlas_upload(&mut uploads, &mut total, 8);
        assert_eq!((uploads, total), (2, 20));

        uploads = u64::MAX;
        total = u64::MAX;
        record_atlas_upload(&mut uploads, &mut total, 1);
        assert_eq!((uploads, total), (u64::MAX, u64::MAX));
    }

    /// **只换通道，不重排行**：第 0 行仍是第 0 行。
    #[test]
    fn swaps_channels_without_reordering_rows() {
        // 2x2：第 0 行 = [红, 绿]，第 1 行 = [蓝, 白]（BGRA）。
        let src = [
            0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let out = bgra_to_rgba(&src, 2, 2);
        assert_eq!(
            out,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, // 红, 绿
                0, 0, 255, 255, 255, 255, 255, 255, // 蓝, 白
            ],
            "行序必须原样保留：整帧镜像会让页面上下颠倒"
        );
    }

    #[test]
    fn preserves_length_alpha_and_row_order() {
        let src: Vec<u8> = (0..24u8).collect();
        let out = bgra_to_rgba(&src, 2, 3);
        assert_eq!(out.len(), src.len());
        let stride = 2 * 4;
        for y in 0..3usize {
            for x in 0..2usize {
                let offset = y * stride + x * 4;
                assert_eq!(out[offset], src[offset + 2], "R 必须来自 B");
                assert_eq!(out[offset + 1], src[offset + 1], "G 必须原样保留");
                assert_eq!(out[offset + 2], src[offset], "B 必须来自 R");
                assert_eq!(
                    out[offset + 3],
                    src[offset + 3],
                    "alpha 必须留在同一行同一列"
                );
            }
        }
    }

    /// 增量转换只能改脏矩形；矩形外的目标字节必须保持原样。
    ///
    /// 这条测试保护的是本轮优化的核心收益：局部更新不应退化成整帧通道交换。
    #[test]
    fn dirty_rect_conversion_only_touches_the_rect() {
        let w = 4u32;
        let h = 3u32;
        let mut src = vec![0u8; (w * h * 4) as usize];
        for (i, byte) in src.iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
        let mut dst = vec![0xAAu8; src.len()];
        let rect = PixelRect {
            x: 1,
            y: 1,
            w: 2,
            h: 1,
        };
        convert_upload_into(&src, &mut dst, w, &UploadPlan::Rects(vec![rect]));

        let stride = w as usize * 4;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let offset = y * stride + x * 4;
                let inside = y == 1 && (1..3).contains(&x);
                if inside {
                    assert_eq!(
                        &dst[offset..offset + 4],
                        &[
                            src[offset + 2],
                            src[offset + 1],
                            src[offset],
                            src[offset + 3]
                        ],
                        "脏矩形内必须完成 BGRA→RGBA"
                    );
                } else {
                    assert_eq!(&dst[offset..offset + 4], &[0xAA; 4], "脏矩形外不得被转换");
                }
            }
        }
    }

    /// 跳过帧连通道交换都不能做。
    #[test]
    fn skip_plan_does_not_convert_any_pixel() {
        let src = vec![1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut dst = vec![0xAAu8; src.len()];
        convert_upload_into(&src, &mut dst, 2, &UploadPlan::Skip);
        assert_eq!(dst, vec![0xAA; src.len()]);
    }

    /// 整帧计划与旧的整帧转换结果完全一致。
    #[test]
    fn full_plan_matches_the_existing_full_conversion() {
        let src: Vec<u8> = (0..48).map(|i| (i * 7 % 251) as u8).collect();
        let mut dst = vec![0xAAu8; src.len()];
        convert_upload_into(&src, &mut dst, 4, &UploadPlan::Full);
        assert_eq!(dst, bgra_to_rgba(&src, 4, 3));
    }

    /// 第一级缓存保留 BGRA，并且增量更新只覆盖脏矩形。
    #[test]
    fn bgra_cache_updates_only_damaged_rects() {
        let w = 4u32;
        let mut previous = vec![0u8; 48];
        let mut current = previous.clone();
        current[w as usize * 4 + 4] = 77; // (x=1, y=1) 的 B 通道
        let rect = PixelRect {
            x: 1,
            y: 1,
            w: 1,
            h: 1,
        };
        commit_last_bgra(&mut previous, &current, w, &UploadPlan::Rects(vec![rect]));
        assert_eq!(&previous[20..24], &[77, 0, 0, 0]);
        assert!(previous[..20].iter().all(|b| *b == 0));
        assert!(previous[24..].iter().all(|b| *b == 0));
    }

    // ---- 上屏四段的统计映射（RenderStats A 阶段第 5 步）----

    /// 四段必须写进**各自**的 `StageId`。
    ///
    /// 这是 Web 埋点最容易错的地方（四个阶段名相近、顺序又相邻），
    /// 而真正的 canvas 调用无法在没有浏览器时执行 —— 所以映射逻辑单独成一个
    /// 纯函数，在这里逐项断言。
    #[test]
    fn upload_stages_map_to_their_own_stage_ids() {
        let mut stats = Some(RenderStats::new(3, BackendKind::Web));
        record_upload(
            &mut stats,
            UploadStages {
                pixel_convert: Duration::from_micros(11),
                image_alloc: Duration::from_micros(22),
                pixel_copy: Duration::from_micros(33),
                canvas_blit: Duration::from_micros(44),
            },
        );
        let s = stats.expect("统计对象");
        assert_eq!(s.backend, BackendKind::Web);
        assert_eq!(
            s.stages.get(StageId::PixelConvert),
            Some(Duration::from_micros(11))
        );
        assert_eq!(
            s.stages.get(StageId::ImageAlloc),
            Some(Duration::from_micros(22))
        );
        assert_eq!(
            s.stages.get(StageId::PixelCopy),
            Some(Duration::from_micros(33))
        );
        assert_eq!(
            s.stages.get(StageId::CanvasBlit),
            Some(Duration::from_micros(44))
        );
        // Web 的 upload 是"被拆成四段"的**不存在**阶段：不得顺带写入它。
        assert_eq!(s.stages.get(StageId::Upload), None);
        assert_eq!(
            s.validate(),
            Ok(()),
            "四段都是 Web 的可测阶段，不得自相矛盾"
        );
    }

    /// 统计关闭（`None`）时必须**什么都不做**，也不能 panic。
    #[test]
    fn record_upload_is_a_no_op_when_stats_are_off() {
        let mut stats: Option<RenderStats> = None;
        record_upload(
            &mut stats,
            UploadStages {
                pixel_convert: Duration::from_micros(1),
                image_alloc: Duration::from_micros(2),
                pixel_copy: Duration::from_micros(3),
                canvas_blit: Duration::from_micros(4),
            },
        );
        assert!(stats.is_none(), "关闭统计时不得凭空创建统计对象");
    }

    /// 四段之和应当等于"上屏总耗时"的量级，而不是互相覆盖 ——
    /// 覆盖的典型表现是"只有最后一段有值"。
    #[test]
    fn all_four_upload_stages_survive_a_round_trip() {
        let mut stats = Some(RenderStats::new(3, BackendKind::Web));
        record_upload(
            &mut stats,
            UploadStages {
                pixel_convert: Duration::from_millis(5),
                image_alloc: Duration::from_millis(6),
                pixel_copy: Duration::from_millis(7),
                canvas_blit: Duration::from_millis(8),
            },
        );
        let s = stats.expect("统计对象");
        let sum: Duration = [
            StageId::PixelConvert,
            StageId::ImageAlloc,
            StageId::PixelCopy,
            StageId::CanvasBlit,
        ]
        .iter()
        .filter_map(|id| s.stages.get(*id))
        .sum();
        assert_eq!(
            sum,
            Duration::from_millis(26),
            "四段必须并存（不是互相覆盖）"
        );
    }

    // ---- DPI：设备像素尺寸 ----

    #[test]
    fn dpr_one_keeps_css_size() {
        assert_eq!(physical_size(800, 600, 1.0), (800, 600));
    }

    #[test]
    fn dpr_two_doubles_the_backing_store() {
        assert_eq!(physical_size(800, 600, 2.0), (1600, 1200));
        // 1.5x（Windows 常见的 150%）：四舍五入而不是截断。
        assert_eq!(physical_size(801, 601, 1.5), (1202, 902));
    }

    /// 畸形 DPR（0 / 负数 / NaN / ∞）必须退化为 1，且尺寸至少 1×1 ——
    /// 否则 `NaN as u32` 会得到 0，随后整个界面按 0 像素布局。
    #[test]
    fn bogus_dpr_falls_back_to_one() {
        for dpr in [0.0, -2.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(physical_size(800, 600, dpr), (800, 600), "dpr={dpr}");
        }
        assert_eq!(physical_size(0, 0, 2.0), (1, 1));
    }

    // ---- 脏窗口比较 ----

    /// 完全相同的两帧 → 没有任何脏窗口（静态界面零上传）。
    #[test]
    fn identical_frames_have_no_damage() {
        let frame = vec![7u8; 4 * 4 * 4];
        assert!(damage_rects(&frame, &frame, 4, 4).is_empty());
    }

    /// 只改一个像素 → 脏窗口正好是那 1×1。
    #[test]
    fn single_pixel_change_yields_one_pixel_rect() {
        let w = 8u32;
        let h = 4u32;
        let prev = vec![0u8; (w * h * 4) as usize];
        let mut next = prev.clone();
        let idx = ((2 * w + 3) * 4) as usize; // (x=3, y=2)
        next[idx] = 255;
        let rects = damage_rects(&prev, &next, w, h);
        assert_eq!(
            rects,
            vec![PixelRect {
                x: 3,
                y: 2,
                w: 1,
                h: 1
            }]
        );
    }

    /// 两行连续变化 → 合成**一条横带**（不是两行各一块）。
    /// 带内左右边界只包住真正变化的列。
    #[test]
    fn consecutive_rows_merge_into_one_band() {
        let w = 10u32;
        let h = 6u32;
        let prev = vec![0u8; (w * h * 4) as usize];
        let mut next = prev.clone();
        for y in 2..4u32 {
            for x in 4..6u32 {
                next[((y * w + x) * 4) as usize] = 200;
            }
        }
        let rects = damage_rects(&prev, &next, w, h);
        assert_eq!(
            rects,
            vec![PixelRect {
                x: 4,
                y: 2,
                w: 2,
                h: 2
            }],
            "连续行要合成一条带，且只包住变化列"
        );
    }

    /// 两块**不相邻**的脏区不能被合并成一个包围盒（那会把中间的空白也上传）。
    #[test]
    fn disjoint_changes_stay_separate() {
        let w = 20u32;
        let h = 10u32;
        let prev = vec![0u8; (w * h * 4) as usize];
        let mut next = prev.clone();
        next[((w + 1) * 4) as usize] = 1; // 左上
        next[((8 * w + 18) * 4) as usize] = 1; // 右下
        let rects = damage_rects(&prev, &next, w, h);
        assert_eq!(rects.len(), 2, "两块不相邻的脏区必须分开");
        assert_eq!(rects[0].y, 1);
        assert_eq!(rects[1].y, 8);
    }

    /// 缓冲长度不匹配（尺寸刚变）→ 返回空，让调用方走整帧。
    #[test]
    fn mismatched_buffer_length_is_not_comparable() {
        let small = vec![0u8; 16];
        let large = vec![0u8; 64];
        assert!(damage_rects(&small, &large, 8, 8).is_empty());
    }

    // ---- 上屏计划 ----

    #[test]
    fn no_damage_plans_skip() {
        assert_eq!(plan_upload((800, 600), &[]), UploadPlan::Skip);
    }

    #[test]
    fn small_damage_plans_rects() {
        let rect = PixelRect {
            x: 10,
            y: 10,
            w: 20,
            h: 20,
        };
        assert_eq!(
            plan_upload((800, 600), &[rect]),
            UploadPlan::Rects(vec![rect])
        );
    }

    /// 脏面积超过阈值 → 整帧（分块的固定开销不再划算）。
    #[test]
    fn large_damage_plans_full_frame() {
        let rect = PixelRect {
            x: 0,
            y: 0,
            w: 800,
            h: 400,
        };
        assert_eq!(plan_upload((800, 600), &[rect]), UploadPlan::Full);
    }

    /// 块数超过上限 → 整帧（否则 `putImageData` 调用开销反超一次整帧拷贝）。
    #[test]
    fn too_many_rects_plan_full_frame() {
        let many: Vec<PixelRect> = (0..MAX_UPLOAD_RECTS + 1)
            .map(|i| PixelRect {
                x: i as u32,
                y: 0,
                w: 1,
                h: 1,
            })
            .collect();
        assert_eq!(plan_upload((800, 600), &many), UploadPlan::Full);
    }

    /// 视口为 0（尚未布局）时不能报 Skip —— 那会让首帧什么都不画。
    #[test]
    fn zero_viewport_plans_full_frame() {
        assert_eq!(plan_upload((0, 0), &[]), UploadPlan::Full);
    }

    // ---- 矩形拷贝 ----

    /// `copy_rect_into` 必须只写目标矩形的那些行、且写入位置对齐 ——
    /// 写错一行就会在画面上留下"错行的色块"，是分块上屏最典型的故障。
    #[test]
    fn rect_copy_writes_only_that_region() {
        let w = 4u32;
        let h = 3u32;
        let src: Vec<u8> = (0..(w * h * 4) as u8).collect();
        let mut dst = vec![0u8; (w * h * 4) as usize];
        let r = PixelRect {
            x: 1,
            y: 1,
            w: 2,
            h: 1,
        };
        copy_rect_into(&src, &mut dst, w, r);
        // 目标里只有 (x=1..3, y=1) 被写。
        let stride = (w * 4) as usize;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let o = y * stride + x * 4;
                let inside = y == 1 && (1..3).contains(&x);
                if inside {
                    assert_eq!(dst[o], src[o], "矩形内的像素必须原样搬过去");
                } else {
                    assert_eq!(dst[o], 0, "矩形外的像素不得被写");
                }
            }
        }
    }

    #[test]
    fn release_resources_drops_contexts_and_caches_idempotently() {
        use wasm_bindgen::{JsCast, JsValue};

        let canvas: HtmlCanvasElement = JsValue::NULL.unchecked_into();
        let ctx: CanvasRenderingContext2d = JsValue::NULL.unchecked_into();
        let front: ImageData = JsValue::NULL.unchecked_into();
        let mut present = Present {
            canvas,
            ctx: Some(ctx),
            #[cfg(feature = "webgl")]
            webgl: None,
            #[cfg(feature = "webgl")]
            webgl_error: Some("test".to_string()),
            #[cfg(feature = "webgl")]
            gpu_scene_disabled: true,
            #[cfg(feature = "webgl")]
            gpu_scene_reupload_pending: true,
            #[cfg(feature = "webgl")]
            seen_scene_generation: 7,
            #[cfg(feature = "webgl")]
            gpu_scene_frames: 1,
            #[cfg(feature = "webgl")]
            gpu_scene_instances: 2,
            #[cfg(feature = "webgl")]
            gpu_scene_drawn: 2,
            #[cfg(feature = "webgl")]
            gpu_scene_batches: 1,
            #[cfg(feature = "webgl")]
            gpu_scene_atlas_bytes: 3,
            #[cfg(feature = "webgl")]
            gpu_scene_atlas_uploads: 4,
            #[cfg(feature = "webgl")]
            gpu_scene_atlas_bytes_total: 5,
            last_bgra: vec![1; 64],
            front: Some(front),
            front_size: (4, 4),
            scratch: vec![2; 64],
            last_plan: UploadPlan::Full,
            last_upload: UploadPlan::Full,
            uploaded_frames: 1,
            present_calls: 1,
            render_calls: 1,
            skipped_frames: 0,
            collector: render_stats::Collector::new(BackendKind::Web),
            debug_stats: true,
        };

        present.release_resources();

        assert!(present.ctx.is_none());
        #[cfg(feature = "webgl")]
        {
            assert!(present.webgl.is_none());
            assert!(!present.gpu_scene_reupload_pending);
        }
        assert!(present.front.is_none());
        assert_eq!(present.front_size, (0, 0));
        assert!(present.last_bgra.is_empty());
        assert_eq!(present.last_bgra.capacity(), 0);
        assert!(present.scratch.is_empty());
        assert_eq!(present.scratch.capacity(), 0);
        assert_eq!(present.last_plan, UploadPlan::Skip);
        assert_eq!(present.last_upload, UploadPlan::Skip);
        assert_eq!(present.renderer_name(), "none");

        present.release_resources();

        assert!(present.ctx.is_none());
        assert!(present.front.is_none());
        assert!(present.last_bgra.is_empty());
        assert!(present.scratch.is_empty());
    }
}
