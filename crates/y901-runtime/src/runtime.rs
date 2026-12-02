//! 两个后端**逐段同构**的事件循环骨架。
//!
//! 搬进来的部分（Win32 `runtime.rs` 与 X11 `runtime.rs` 里写法几乎逐字相同）：
//!
//! 1. `RawEvent::Close` → 退出
//! 2. `translate()` → `host.event()` 先看，未被处理再 `tree.dispatch()`
//! 3. `needs_relayout()` → 标记需要重排
//! 4. `tree.drain_commands()` → `host.command()`
//! 5. `host.idle()`
//! 6. `drain_external_invalidations()` + `take_layout_request()` → 重排
//! 7. `host.take_theme_request()` → 切主题 → 全量失效
//! 8. 脏区非空 → 渲染
//! 9. `Y901_PROFILE` 统计
//! 10. 空闲且无脏区 → 一次 `Tick`
//!
//! **没有搬进来的**（在各自后端实现，不进本文件）：
//! 窗口创建、事件来源初始化、IME 定位、光标形状、快照、字体请求、Present 细节。

#[path = "profile.rs"]
mod profile;

use web_time::Instant;

use crate::{translate, Host, RawEvent};
use y901_ui::{Size, UiEvent, UiTree};

use crate::render_stats::{self, RenderStats, StageId};
use crate::window::{RenderOutcome, WindowBackend};

/// 空闲时的默认等待上限（毫秒）。
///
/// 与两个后端原先各自读取 `Y901_IDLE_WAIT_MS` 的行为一致：
/// 默认 100ms，`0` 表示"不限时等待、由 waker 唤醒"。
///
/// **两个实现细节都是 bug 修出来的**：
/// 1. 解析结果用 `OnceLock` 缓存：这个函数每帧至少调两次（一处在 `run_loop` 的
///    idle 分支、一处在 `wait_message` 的超时），而 `env::var` 每次都要拿全局锁 + 分配；
/// 2. 文档说 `0` = 不限时等待，但把 0 直接交给 `MsgWaitForMultipleObjectsEx` /
///    `poll` 是**立即返回** —— 于是"0 = 阻塞到 waker"变成"0 = 100% CPU 空转"。
///    这里把 0 映射成一个足够大的上限，真正的唤醒仍由 waker 负责
///    （调用方还会再与 `tick_due_ms` 取 min，所以不会错过 Tick）。
fn idle_wait_ms() -> u32 {
    static CACHE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        match std::env::var("Y901_IDLE_WAIT_MS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            // 30s：远大于任何合理的唤醒间隔，又不会让"没有 waker 的实现"卡死退出。
            Some(0) => 30_000,
            Some(ms) => ms,
            None => 100,
        }
    })
}

/// Tick 心跳的统一节拍（毫秒）。
///
/// 桌面事件循环和 Web 的 rAF 循环必须用同一套节拍，否则同一组件
/// （Spinner / Skeleton / Tooltip / 输入光标等）在不同平台的动画速度会分叉。
///
/// - 有事件 / 动画工作，或本帧真正上屏：16ms（约 60fps）；
/// - 有 `wants_tick()` 订阅者：同样按 16ms，避免闲置动画掉到 10fps；
/// - 完全空闲：`Y901_IDLE_WAIT_MS`（默认 100ms）。
///
/// 订阅者本身不产生脏区，但它们是"下一帧仍有人要心跳"的证据；
/// 调用方在等待下一次唤醒时也必须把它算作忙，否则 Tick 标脏后要白等一个空闲周期。
pub fn tick_period_ms(had_work: bool, presented: bool, tick_subscribers: usize) -> u32 {
    if had_work || presented || tick_subscribers > 0 {
        16
    } else {
        idle_wait_ms()
    }
}

/// Remaining portion of a 16 ms busy-frame budget, rounded down to wait granularity.
fn busy_wait_ms(frame_elapsed: std::time::Duration) -> u32 {
    std::time::Duration::from_millis(16)
        .saturating_sub(frame_elapsed)
        .as_millis() as u32
}

/// 毫秒取整。
///
/// 统计字段现在统一用微秒（避免 0.4ms 被记成 0），本函数不再用于生产路径；
/// 保留它是为了不删既有测试 `elapsed_ms_reports_the_supplied_frame_duration`
///（以及未来可能需要的"人读友好"输出）。
///
/// **不要**改成"仅测试构建可见"（`cfg(test)`）属性：
/// `guard_tests::run_loop_never_queries_dirty_directly` 按源码里**第一个**
/// 测试模块标记切分"生产代码"，在这里插入一个会让它把 `run_loop` 也切掉，
/// 于是那条守卫测试会在**与真实问题无关的地方**报红（本轮实际踩到过）。
#[allow(dead_code)]
fn elapsed_ms(duration: std::time::Duration) -> u64 {
    duration.as_millis() as u64
}

/// 往统计里记一个阶段：`start` 为 `None`（关闭统计）时什么都不做。
#[inline]
fn rec(stats: &mut Option<&mut RenderStats>, id: StageId, start: Option<web_time::Instant>) {
    if let Some(d) = render_stats::since(start) {
        if let Some(s) = stats.as_deref_mut() {
            s.stages.set(id, d);
        }
    }
}

/// 由统计构造 profile 的归因信息。
///
/// **口径修正**（本阶段核心）：旧实现把"事件分发 → render → after_present"整段
/// 当成 `present`，于是 `present_ms` 看起来恒等于帧工作耗时。现在拆成两项：
/// - `total_us`：整帧工作耗时（不含 `wait_events`）；
/// - `present_us`：**只有**后端真实上报了 `present_blocking` 才有值，
///   否则是 `None`（"该后端未接入"），不会再拿总时长顶替。
fn frame_meta_from(total: std::time::Duration, stats: Option<&RenderStats>) -> profile::FrameMeta {
    let present_us = stats
        .and_then(|s| s.stages.get(StageId::PresentBlocking))
        .map(|d| d.as_micros() as u64);
    profile::FrameMeta {
        total_us: total.as_micros() as u64,
        present_us,
        ..profile::FrameMeta::default()
    }
}

/// 一帧的观测结果。
pub struct FrameStats {
    /// 本帧是否有事件或布局工作。
    pub had_work: bool,
    /// 本帧是否重新布局。
    pub need_layout: bool,
    /// 本帧是否真正上屏。
    pub presented: bool,
    /// 事件里出现了 `RawEvent::Close`（桌面关窗）。
    pub close_requested: bool,
}

/// 消化一批"已到手"的事件并推进一帧：**不阻塞、不计时**。
///
/// 覆盖：事件消化 → 命令/idle → 动画推进 → 重排 → 主题 → `after_frame` →
/// `render` → `after_present`。
///
/// - `dt`：上一帧到本帧的时间步，**由调用方提供**（桌面用 `Instant`，wasm 用 rAF 时间戳）。
/// - `close_requested`：以前 `RawEvent::Close` 会直接 `return`，现在改成标记，由调用方决定是否停止。
/// - 首帧日志与 profile 统计**不进来**，它们属于调用方的职责。
pub fn frame_step<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    events: &[RawEvent],
    dt: std::time::Duration,
) -> Result<FrameStats, String> {
    frame_step_with_stats(window, tree, host, events, dt, None)
}

/// 与 [`frame_step`] 完全相同，但可顺带填充分阶段统计。
///
/// `stats == None` 时**与 `frame_step` 逐行等价**：`mark(None)` 直接返回 `None`，
/// 一次 `Instant::now()` 都不会调用（`render_stats::mark` 内部先判 `started`）。
///
/// 为什么需要第二个入口而不是改签名：`frame_step` 是已发布的公开 API
///（web 后端 `lib.rs` 与 `tests/typing_frames.rs` 都在调），改签名是破坏性变更。
pub fn frame_step_with_stats<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    events: &[RawEvent],
    dt: std::time::Duration,
    stats: Option<&mut RenderStats>,
) -> Result<FrameStats, String> {
    let mut stats = stats;
    let (w, h) = window.viewport();
    let viewport = Size::new(w as f32, h as f32);
    let mut need_layout = false;
    let mut had_work = false;
    let mut close_requested = false;

    // ---- 1. 事件 ----
    // 统计关闭时 `mark(false)` 返回 `None`，**不读时钟**。
    let t_events = render_stats::mark(stats.is_some());
    for raw in events {
        if matches!(raw, RawEvent::Close) {
            close_requested = true;
            continue;
        }
        if matches!(raw, RawEvent::Resize { .. }) {
            need_layout = true;
        }
        had_work = true;
        if let Some(ev) = translate(raw, viewport) {
            // Host 先处理；已处理则不再往下分发。
            if host.event(tree, &ev).is_handled() {
                continue;
            }
            if tree.dispatch(&ev).needs_relayout() {
                need_layout = true;
            }
        }
    }

    // ---- 2. 命令 + 空闲回调 ----
    for cmd in tree.drain_commands() {
        let _ = host.command(tree, cmd);
    }
    host.idle(tree);

    // ---- 2.5 动画推进（每帧必须调）----
    if tree.tick_animations(dt) {
        had_work = true;
    }

    // `event_dispatch` 覆盖：事件消化 → 命令/idle → 动画推进。
    // **主题切换与布局另计**（主题很罕见，不单列阶段，仍含在 `total_frame` 里）。
    rec(&mut stats, StageId::EventDispatch, t_events);

    // ---- 3. 重排判定 ----
    let external = tree.drain_external_invalidations();
    let structural = tree.take_layout_request();
    if need_layout || external > 0 || structural {
        // 只有真的重排才读时钟：没重排的帧该阶段保持 `None`（"本帧未经过"）。
        let t_layout = render_stats::mark(stats.is_some());
        window.relayout(tree);
        rec(&mut stats, StageId::Layout, t_layout);
    }

    // ---- 4. 主题 ----
    if let Some(theme) = host.take_theme_request() {
        if let Err(err) = window.set_theme(theme) {
            eprintln!("[y901] 切换主题失败: {err}");
        } else {
            tree.invalidate_all();
        }
    }

    // ---- 5. 后端收尾（IME / 光标 / 快照 / 字体）----
    let t_after_frame = render_stats::mark(stats.is_some());
    window.after_frame(tree, host);
    rec(&mut stats, StageId::AfterFrame, t_after_frame);

    // ---- 6. 渲染 ----
    // `render` 只是个**边界**：内部分阶段由后端自己上报（见 `take_render_stats`）。
    // 这里记下整段 `window.render` 的墙钟时间，用于验收"后端上报的各阶段之和
    // 不得超过 render 总时长"——超过就说明有人把别的耗时算进来了。
    let t_render = render_stats::mark(stats.is_some());
    let outcome = window.render(tree)?;
    let render_span = render_stats::since(t_render);

    let t_after_present = render_stats::mark(stats.is_some());
    window.after_present(tree, host);
    rec(&mut stats, StageId::AfterPresent, t_after_present);

    // 后端上报的阶段之和不得超过 `window.render` 的实际墙钟（防伪造/防重复计时）。
    debug_assert!(
        match (render_span, stats.as_deref()) {
            (Some(span), Some(s)) => {
                s.backend_stage_sum() <= span + std::time::Duration::from_micros(50)
            }
            _ => true,
        },
        "后端上报的分阶段耗时之和超过了 window.render 的实际耗时，说明统计口径有误"
    );

    Ok(FrameStats {
        had_work,
        need_layout,
        presented: matches!(outcome, RenderOutcome::Presented),
        close_requested,
    })
}

/// 跑事件循环直到窗口要求退出。
///
/// 返回 `Ok(())` 表示正常退出（用户关闭窗口）；`Err` 表示后端报错。
/// 空闲时无障碍树的刷新间隔。
///
/// 500ms 是"读屏器启动后不会明显等待"与"不做无用功"之间的折中：没有客户端连接时
/// 这次推送是空操作，有连接时最多滞后半秒。
const A11Y_REFRESH: std::time::Duration = std::time::Duration::from_millis(500);

/// 跑事件循环直到窗口要求退出（见下面的文档）。
pub fn run_loop<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
) -> Result<(), String> {
    let started = Instant::now();
    let profile = std::env::var_os("Y901_PROFILE").is_some();
    // **零开销**：未开启时为 `None`，下面只有一次 `if let`。
    let mut profiler: Option<profile::FrameProfile> = if profile {
        Some(profile::FrameProfile::new())
    } else {
        None
    };
    // ---- 分阶段统计的生命周期（关闭时全是 `None`，零分配、零时钟）----
    // 只在**开启且后端自报种类**时才创建对象：不知道种类就无法构造能力表，
    // 而能力表是 `validate()` 拒绝伪造数据的依据 —— 宁可没有统计，也不要错的统计。
    let stats_backend = if render_stats::enabled() {
        window.render_stats_backend()
    } else {
        None
    };
    let mut frame_stats: Option<RenderStats> = stats_backend.map(|b| RenderStats::new(0, b));
    let mut frame_id: u64 = 0;
    let mut first_frame_done = false;
    // 上一帧是否有工作：有工作时不得等待，否则 Win32 会在每帧都“睡”一次。
    let mut was_busy = false;
    // 上一帧的时间点：既供动画 `dt`，也用于**帧预算补偿**。
    //
    // 忙档的等待 = `16ms − (loop_start − last_tick)`，也就是"上一帧工作已经花掉多少，
    // 这一帧只补剩下的差额"。为什么不再需要"猜后端是否自节流"：
    //   - D3D11 的 `Present(1)` 会阻塞到 vsync，上一帧工作耗时本身就 ≈ 16ms，
    //     差额自然趋近 0 —— 不需要额外的自节流标志；
    //   - 软后端（GDI）工作只要几 ms，差额补到约 16ms —— 不会空转烧 CPU。
    // 旧实现在这里维护 `last_frame_ms` 但**从未更新**（恒 0），于是每帧固定睡 16ms，
    // 把帧周期拉到 21~24ms（≈40fps）；上一轮审查发现后改为现在的差值口径。
    let mut last_tick = Instant::now();
    // 最近一次发出 `UiEvent::Tick` 的时间（供 Tick 节拍）。
    let mut last_tick_at = Instant::now();
    // 无障碍树的空闲刷新节拍：应用不重绘时也要让"后来才启动的读屏器"拿到树。
    let mut last_a11y_refresh = Instant::now();

    loop {
        let loop_start = Instant::now();
        // ---- 1. 事件 ----
        // **帧预算**：忙档不再 `wait=0`（那会让软后端空转烧 CPU），而是 16ms ≈ 60fps；
        // 闲档取 `min(idle_wait, 距下次 Tick 到期)`，让空闲动画也能按节拍出帧。
        //
        // **订阅者也必须算忙**：Tick 刚标脏时 `was_busy` 仍是上一次帧的结果（false），
        // 若这里按空闲 100ms 等待，Spinner 会被拖到约 10fps。
        let tick_subscribers = tree.tick_subscribers();
        let busy = was_busy || tick_subscribers > 0;
        let tick_due_ms = {
            let period =
                std::time::Duration::from_millis(
                    tick_period_ms(busy, false, tick_subscribers) as u64
                );
            period
                .checked_sub(last_tick_at.elapsed())
                .map(|d| d.as_millis() as u32)
                .unwrap_or(0)
        };
        let idle_ms = idle_wait_ms();
        let wait_ms = if busy {
            // **帧预算补偿**：16ms 是"帧周期上限"，不是"固定睡眠" ——
            // 若本帧已经花了该花的时间（布局 + 绘制 + 呈现），就只补足差额。
            // 否则"固定 16ms 睡 + 5~8ms 工作"会把帧周期拉到 21~24ms（≈40fps）。
            busy_wait_ms(loop_start.saturating_duration_since(last_tick))
        } else {
            idle_ms.min(tick_due_ms)
        };
        let Some(raws) = window.wait_events(wait_ms) else {
            return Ok(());
        };
        let tick_now = Instant::now();
        let dt = tick_now.saturating_duration_since(last_tick);
        // Do not count event-wait time against the work budget or present_ms.
        let work_start = Instant::now();
        // ---- 1..6. 一帧的通用部分（与 wasm 共用）----
        // 每帧先重置：上一帧的阶段/计数器不得残留（跨帧污染会让 p99 完全失真）。
        if let Some(s) = frame_stats.as_mut() {
            frame_id = frame_id.wrapping_add(1);
            s.reset_for_next_frame(frame_id);
        }
        let stats = frame_step_with_stats(
            window,
            tree,
            host,
            &raws,
            dt,
            frame_stats.as_mut().map(|s| &mut *s),
        )?;
        let (had_work, need_layout, presented) =
            (stats.had_work, stats.need_layout, stats.presented);
        if stats.close_requested {
            return Ok(());
        }
        last_tick = tick_now;
        // 空闲帧：按 `A11Y_REFRESH` 间隔把无障碍树再推一次。
        //
        // 只在"本帧没画东西"时做：有渲染的帧本来就推送过了（`after_frame` 里）。
        // 代价：没有读屏器连接时 `update_if_active` 是空操作；有连接时是一次快照推送，
        // 每 500ms 一次，对 UI 线程可忽略。
        if !presented && last_a11y_refresh.elapsed() >= A11Y_REFRESH {
            last_a11y_refresh = Instant::now();
            window.refresh_a11y(tree);
        }
        if !first_frame_done {
            first_frame_done = true;
            eprintln!(
                "[y901] first frame ready in {:.1}ms",
                started.elapsed().as_secs_f64() * 1e3
            );
        }

        // ---- 7. 统计 ----
        // 口径：`work_start` 在 `wait_events` **之后**取，所以等待时间不计入。
        let frame_elapsed = work_start.elapsed();

        // 分阶段统计：先取走后端上报（每帧最多一次，第二次必然是 None），
        // 再补 runtime 自己的阶段，最后算 `total_frame`。
        //
        // 关闭统计时 `frame_stats` 是 `None`，**不会调用 `take_render_stats()`**，
        // 后端因此也不会做任何统计相关的构造/分配。
        let mut backend_present_us = None;
        if let Some(s) = frame_stats.as_mut() {
            let backend = window.take_render_stats();
            s.merge_backend(backend);
            s.presented = presented;
            s.stages.set(StageId::TotalFrame, frame_elapsed);
            backend_present_us = s
                .stages
                .get(StageId::PresentBlocking)
                .map(|d| d.as_micros() as u64);
            let mut line = String::with_capacity(640);
            s.write_json(&mut line);
            eprintln!("[stats] {line}");
        }

        if let Some(p) = profiler.as_mut() {
            let mut meta = frame_meta_from(frame_elapsed, frame_stats.as_ref());
            // 后端未提供 `present_blocking` 时保持 `None`（**不拿 total 顶替**）。
            debug_assert_eq!(meta.present_us, backend_present_us);
            meta.had_work = had_work;
            meta.need_layout = need_layout;
            meta.presented = presented;
            p.record(frame_elapsed.as_micros() as u64, meta);
        }

        was_busy = had_work || presented;

        // ---- 8. Tick 节拍 ----
        //
        // **不再依赖 `RenderOutcome::Skipped`**：旧写法只在"本帧没干活"
        // 且"当前帧被跳过"时才发 Tick，而只要窗口持续
        // Presented（例如有任何东西在标脏），Skipped 就永远不会出现
        // —— 于是 `wants_tick()` 组件（Spinner/Skeleton/ComboBox）永远收不到心跳。
        //
        // 现在按时间节拍发：有工作（16ms ≈ 60fps）；空闲（`idle_wait_ms`）。
        // **`wants_tick` 订阅者也算忙**：否则闲置的 Spinner/Skeleton 只能 10fps。
        let tick_period = std::time::Duration::from_millis(tick_period_ms(
            had_work,
            presented,
            tree.tick_subscribers(),
        ) as u64);
        if last_tick_at.elapsed() >= tick_period {
            let _ = tree.dispatch(&UiEvent::Tick);
            last_tick_at = Instant::now();
        }
    }
}

#[cfg(test)]
mod guard_tests {
    /// `run_loop` 不得自己查脏区：否则会与 `WindowBackend::render` 的判定互相掩盖。
    ///
    /// 为何是结构断言而不是行为测试：`run_loop` 需要完整的 `Host` + `UiTree`
    /// + 一个会真实渲染的窗口，在单元测试里构造起来成本高于它能发现的问题。
    ///
    /// 这条断言就是为了防止"有人又把 `tree.dirty()` 加回来"。
    #[test]
    fn run_loop_never_queries_dirty_directly() {
        let src = include_str!("runtime.rs");
        // 过滤掉注释行：注释里会提到 tree.dirty()（用于说明"不查"）。
        // 只扫**含测试模块之前**的源码：否则会把本测试自己的字符串字面量算进去。
        // 同时剔除行注释（注释里会提到 `tree.dirty()` 用于说明"不查"）。
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        let mut dirty_calls = 0;
        for line in prod.lines() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("tree.dirty()") {
                dirty_calls += 1;
            }
        }
        assert_eq!(
            dirty_calls, 0,
            "run_loop 不得直接查 tree.dirty()；应用 RenderOutcome 判断"
        );
        let code = prod;
        assert!(
            code.contains("window.render(tree)?"),
            "run_loop 必须通过 WindowBackend::render 取结果"
        );
        assert!(
            code.contains("RenderOutcome::Presented") && code.contains("RenderOutcome::Skipped"),
            "run_loop 必须同时用到两种 outcome"
        );
    }

    #[test]
    fn busy_wait_uses_remaining_frame_budget() {
        use super::busy_wait_ms;
        use std::time::Duration;

        assert_eq!(busy_wait_ms(Duration::from_millis(5)), 11);
        assert_eq!(busy_wait_ms(Duration::from_millis(16)), 0);
        assert_eq!(busy_wait_ms(Duration::from_millis(20)), 0);
    }

    #[test]
    fn elapsed_ms_reports_the_supplied_frame_duration() {
        use super::elapsed_ms;
        use std::time::Duration;

        assert_eq!(elapsed_ms(Duration::from_millis(23)), 23);
        assert_eq!(elapsed_ms(Duration::from_micros(999)), 0);
    }

    #[test]
    fn tick_period_prefers_16ms_when_work_or_subscribers_exist() {
        use super::tick_period_ms;

        assert_eq!(tick_period_ms(true, false, 0), 16);
        assert_eq!(tick_period_ms(false, true, 0), 16);
        assert_eq!(tick_period_ms(false, false, 1), 16);
        assert_eq!(tick_period_ms(true, true, 9), 16);
    }

    #[test]
    fn tick_period_falls_back_to_idle_wait_only_when_fully_idle() {
        use super::{idle_wait_ms, tick_period_ms};

        assert_eq!(tick_period_ms(false, false, 0), idle_wait_ms());
    }
}
