//! 两个后端**逐段同构**的事件循环骨架。
//!
//! 搬进来的部分（Win32 `runtime.rs` 与 X11 `runtime.rs` 里写法几乎逐字相同）：
//!
//! 1. `RawEvent::Close` / `Host::take_exit_request` → 可否决请求；
//!    `RawEvent::SessionEnd` → 不可否决的最终会话结束
//! 2. `translate()` → `host.event()` 先看，未被处理再 `tree.dispatch()`
//! 3. `needs_relayout()` → 标记需要重排
//! 4. `tree.drain_commands()` → `host.command()`（事件后与 idle 后各清一轮）
//! 5. `host.idle()`；随后再处理它产生的命令
//! 6. 应用主题请求 / 系统主题更新（必须在布局前，因为 `ThemeTokens` 影响几何）
//! 7. `drain_external_invalidations()` + `take_layout_request()` → 重排
//! 8. 脏区非空 → 渲染
//! 9. `Y901_PROFILE` 统计
//! 10. 空闲且无脏区 → 一次 `Tick`
//! 11. 批准/强制退出 → 最终 `Tick` + 收尾命令 drain
//!
//! **没有搬进来的**（在各自后端实现，不进本文件）：
//! 窗口创建、事件来源初始化、IME 定位、光标形状、快照、字体请求、Present 细节。

#[path = "profile.rs"]
pub mod profile;

use std::cell::Cell;

use web_time::Instant;

use crate::{translate, Host, RawEvent};
use y901_ui::{Size, UiEvent, UiTree};

use crate::render_stats::{self, RenderStats, StageId};
use crate::session::{WindowControlAction, WindowControlSource};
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

/// Number of independent reasons the frame clock must stay on the fast path.
///
/// Widgets that subscribe to `UiEvent::Tick` need the fast frame path even when
/// the last frame did not present pixels. Timers are deadline-driven instead:
/// the event loop waits until [`UiTree::next_timer_remaining`], so a far-future
/// task must not keep the runtime in a 16 ms polling loop.
pub fn tick_subscriber_budget(tree: &UiTree) -> usize {
    tree.tick_subscribers()
}

/// Convert a timer deadline to the event-loop wait in milliseconds.
fn timer_wait_ms(remaining: Option<std::time::Duration>) -> u32 {
    remaining
        .map(|duration| {
            // 向上取整：0.1ms 的任务若被截成 0 会让事件循环在同一 tick 内
            // 反复空转，直到下一毫秒的时钟采样才推进。
            let millis = duration.as_nanos().div_ceil(1_000_000);
            millis.min(u32::MAX as u128) as u32
        })
        .unwrap_or(u32::MAX)
}

/// Remaining portion of a 16 ms busy-frame budget, rounded down to wait granularity.
fn busy_wait_ms(frame_elapsed: std::time::Duration) -> u32 {
    std::time::Duration::from_millis(16)
        .saturating_sub(frame_elapsed)
        .as_millis() as u32
}

/// Select the next event-loop wait budget.
///
/// Both the animation frame budget and the next Tick deadline are hard upper
/// bounds: a busy frame must not sleep through a due Tick, and a timer deadline
/// must still win when it is earlier than either.
fn frame_wait_ms(
    force_zero: bool,
    busy: bool,
    busy_budget_ms: u32,
    idle_ms: u32,
    tick_due_ms: u32,
    next_timer_ms: u32,
) -> u32 {
    if force_zero {
        0
    } else if busy {
        busy_budget_ms.min(tick_due_ms).min(next_timer_ms)
    } else {
        idle_ms.min(tick_due_ms).min(next_timer_ms)
    }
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

/// 每轮 `host.command` 之后允许再产生多少轮命令。
///
/// `UiTree::drain_commands` 自己会处理 Node 命令的级联；这里覆盖的是
/// `host.command` 再次往树里排队的应用命令。设上限是防止两个 Host/组件
/// 互相触发形成死循环；正常应用一到两轮就会清空。
const HOST_COMMAND_DRAIN_ROUNDS: usize = 8;

/// 把当前队列中的命令全部交给 Host，包括 `host.command` 新产生的命令。
fn drain_commands_to_host(tree: &mut UiTree, host: &mut dyn Host) {
    for _ in 0..HOST_COMMAND_DRAIN_ROUNDS {
        let commands = tree.drain_commands_for_runtime();
        if commands.is_empty() {
            return;
        }
        for command in commands {
            if command.is_cancelled() {
                continue;
            }
            let _ = host.command(tree, command.into_command());
        }
    }
}

/// 终止前的确定性收尾。
///
/// 先处理本帧后续阶段已经排队的命令，再派发一次最终 Tick，使它产生的
/// 清理命令在同一次退出路径里完成。这里不渲染：窗口已批准关闭或后端已强制终止。
fn finish_termination(tree: &mut UiTree, host: &mut dyn Host) {
    drain_commands_to_host(tree, host);
    let _ = tree.dispatch(&UiEvent::Tick);
    drain_commands_to_host(tree, host);
    host.on_shutdown(tree);
}

/// 一次事件循环生命周期内只允许尝试一次确定性终止收尾。
///
/// 收尾路径可能先处理 Host 队列，再派发最终 Tick；若 Host 在某个清理命令
/// 中 panic，外层 panic 边界不能再次重放整段收尾，否则同一条清理命令会被
/// 执行多次。独立调用 `frame_step` 时每次调用拥有自己的标志；`run_loop`
/// 的 Abort、强制终止、正常关闭和 panic 恢复共享同一个标志。
struct TerminationOnce(Cell<bool>);

impl TerminationOnce {
    fn new() -> Self {
        Self(Cell::new(false))
    }

    fn finish(&self, tree: &mut UiTree, host: &mut dyn Host) {
        if self.0.replace(true) {
            return;
        }
        finish_termination(tree, host);
    }
}

/// 单轮事件循环的结果。
enum LoopAction {
    Continue,
    Exit,
}

/// Host 或后端在事件循环内 panic 时，先执行确定性收尾，再恢复原始 panic。
///
/// 收尾本身也可能 panic（Host 已被破坏，或最终 Tick 的清理再次失败）。第二次
/// panic 必须被吞掉：否则 `resume_unwind` 之前就会因二次 panic 直接 abort，
/// 原始 panic 和调用方的错误上下文都会丢失。
fn finish_after_panic(
    tree: &mut UiTree,
    host: &mut dyn Host,
    payload: Box<dyn std::any::Any + Send>,
    termination: &TerminationOnce,
) -> ! {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tree.end_frame();
        termination.finish(tree, host);
    }));
    std::panic::resume_unwind(payload);
}

/// 由统计构造 profile 的归因信息。
///
/// **口径修正**（本阶段核心）：旧实现把"事件分发 → render → after_present"整段
/// 当成 `present`，于是 `present_ms` 看起来恒等于帧工作耗时。现在拆成两项：
/// - `total_us`：整帧工作耗时（不含 `wait_events`）；
/// - `present_us`：**只有**后端真实上报了可分离的上屏等价阶段才有值
///   （原生 `present_blocking`，X11 回退到含 Present 的 `upload`），否则是
///   `None`（"该后端未接入"），不会再拿总时长顶替。
fn frame_meta_from(total: std::time::Duration, stats: Option<&RenderStats>) -> profile::FrameMeta {
    let present = stats.and_then(present_equivalent);
    profile::FrameMeta {
        total_us: total.as_micros() as u64,
        present_us: present.map(|(_, duration)| duration.as_micros() as u64),
        present_stage: present.map(|(stage, _)| stage),
        ..profile::FrameMeta::default()
    }
}

/// 后端可分离的“上屏等价阶段”。
///
/// 优先阻塞式 `present_blocking`；X11 把上传与 Present 合并计入 `upload`，
/// 因此在没有 `present_blocking` 时回退到 `upload`。阶段名原样保留，避免
/// 把 X11 的上传耗时冒充成独立的 Present 等待。
fn present_equivalent(stats: &RenderStats) -> Option<(&'static str, std::time::Duration)> {
    stats
        .stages
        .get(StageId::PresentBlocking)
        .map(|duration| (StageId::PresentBlocking.name(), duration))
        .or_else(|| {
            stats
                .stages
                .get(StageId::Upload)
                .map(|duration| (StageId::Upload.name(), duration))
        })
}

/// 一帧的观测结果。
pub struct FrameStats {
    /// 本帧是否有事件或布局工作。
    pub had_work: bool,
    /// 本帧是否重新布局。
    pub need_layout: bool,
    /// 本帧是否真正上屏。
    pub presented: bool,
    /// 本帧出现关闭意图：`RawEvent::Close`（桌面关窗）或
    /// `Host::take_exit_request` 返回 `true`。
    pub close_requested: bool,
    /// 关闭请求已被 Host 批准；仅在 `close_requested == true` 时可能为真。
    pub close_approved: bool,
    /// 后端发生了不可否决的强制终止。
    ///
    /// 与 `close_requested` / `close_approved` 独立；为真时 runtime 不会调用
    /// `Host::on_close_request`，调用方必须停止事件循环。来源包括窗口已销毁、
    /// 平台连接断开以及操作系统会话结束（后者会先调用 `Host::on_session_end`）。
    pub forced_close: bool,
}

/// 消化一批"已到手"的事件并推进一帧：**不阻塞、不计时**。
///
/// 覆盖：事件消化 → 命令/idle → 动画推进 → 重排 → 主题 → `after_frame` →
/// `render` → `after_present`。
///
/// - `dt`：上一帧到本帧的时间步，**由调用方提供**（桌面用 `Instant`，wasm 用 rAF 时间戳）。
/// - `close_requested`：本批事件或 Host 主动请求产生了可否决的关闭意图；
///   `close_approved`：Host 已批准退出；
///   `forced_close`：后端已不可恢复地终止。调用方只能依据后两者停止事件循环。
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
    let termination = TerminationOnce::new();
    frame_step_with_stats_inner(window, tree, host, events, dt, stats, &termination)
}

fn frame_step_with_stats_inner<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    events: &[RawEvent],
    dt: std::time::Duration,
    stats: Option<&mut RenderStats>,
    termination: &TerminationOnce,
) -> Result<FrameStats, String> {
    tree.begin_frame();
    let result = frame_step_inner(window, tree, host, events, dt, stats, termination);
    tree.end_frame();
    result
}

fn frame_step_inner<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    events: &[RawEvent],
    dt: std::time::Duration,
    stats: Option<&mut RenderStats>,
    termination: &TerminationOnce,
) -> Result<FrameStats, String> {
    let mut stats = stats;
    let (w, h) = window.viewport();
    let viewport = Size::new(w as f32, h as f32);
    let mut need_layout = false;
    let mut had_work = false;
    let mut close_requested = false;
    let mut session_end = None;

    // ---- 1. 事件 ----
    // 统计关闭时 `mark(false)` 返回 `None`，**不读时钟**。
    let t_events = render_stats::mark(stats.is_some());
    for raw in events {
        let ime_epoch = match raw {
            RawEvent::Ime { epoch, .. } | RawEvent::ImePreedit { epoch, .. } => Some(*epoch),
            RawEvent::ImeDelete { request } => Some(request.epoch()),
            RawEvent::ImeReplace { request } => Some(request.epoch()),
            _ => None,
        };
        if let Some(epoch) = ime_epoch {
            if epoch != 0 && !window.ime_event_is_current(epoch) {
                continue;
            }
        }
        match raw {
            RawEvent::Close => {
                close_requested = true;
                continue;
            }
            RawEvent::SessionEnd { info } => {
                session_end = Some(*info);
                had_work = true;
                continue;
            }
            RawEvent::Lifecycle { event } => {
                if matches!(
                    event,
                    crate::LifecycleEvent::Deactivated | crate::LifecycleEvent::Suspended
                ) {
                    // 平台收回前台/运行权后不再保证继续投递 Move/Up，
                    // 由 runtime 统一结束树内指针手势，避免依赖某个 Host 实现。
                    tree.notify_pointer_capture_lost();
                }
                host.on_lifecycle(tree, *event);
                had_work = true;
                continue;
            }
            RawEvent::Window { event } => {
                host.on_window_event(tree, *event);
                had_work = true;
                continue;
            }
            RawEvent::Resize { .. } => need_layout = true,
            _ => {}
        }
        had_work = true;
        if let Some(ev) = translate(raw, viewport) {
            // Host 先观察事件，但每个事件仍须进入控件树；两侧结果合并后
            // 由任一侧请求触发重排。Host 返回 Handled 只表示应用已处理，
            // 不应吞掉控件的焦点、输入或手势更新。
            let host_result = host.event(tree, &ev);
            let tree_result = tree.dispatch(&ev);
            if host_result.merge(tree_result).needs_relayout() {
                need_layout = true;
            }
        }
        // 焦点可能已被这一条指针/键盘事件改变；先让后端取消旧 IME 组合并
        // 推进世代，再处理同批后续的迟到 IME 事件。
        window.after_event(tree);
    }

    // ---- 2. 命令 + 空闲回调 ----
    // 事件产生的命令必须先落地，Host 才能看到最新状态。
    drain_commands_to_host(tree, host);
    host.idle(tree);

    // ---- 2.5 动画推进（每帧必须调）----
    if tree.tick_animations(dt) {
        had_work = true;
    }
    // idle / 动画也可能产生命令；关闭决策前再清一轮。
    drain_commands_to_host(tree, host);

    // 同一批事件的 Close 合并为一次决策。此时同批事件、组件命令、Host idle
    // 和动画都已完成，Host 看到的是本帧最新状态。
    let forced_close = window.take_forced_close();
    if let Some(info) = session_end {
        // 会话已经由操作系统确认结束，不能再走可否决的 `on_close_request`。
        // 先让 Host 做最终持久化/停机，再执行与 forced-close 相同的确定性收尾。
        host.on_session_end(tree, info);
        drain_commands_to_host(tree, host);
        termination.finish(tree, host);
        return Ok(FrameStats {
            had_work,
            need_layout: false,
            presented: false,
            close_requested,
            close_approved: false,
            forced_close: true,
        });
    }
    // Host 主动退出与同帧 `RawEvent::Close` 合并为一次审批。强制终止不消费
    // 退出请求，保持不可否决路径完全不触碰 Host 的关闭请求状态。
    if !forced_close && host.take_exit_request() {
        close_requested = true;
        had_work = true;
    }
    let close_approved = !forced_close && close_requested && host.on_close_request(tree);
    // `on_close_request` 可能创建确认浮层或发出收尾命令，也在这里立即落地。
    drain_commands_to_host(tree, host);

    // `event_dispatch` 覆盖：事件消化 → 命令/idle → 动画推进。
    // **主题切换与布局另计**（主题很罕见，不单列阶段，仍含在 `total_frame` 里）。
    rec(&mut stats, StageId::EventDispatch, t_events);

    if forced_close {
        // 后端已不可恢复：普通事件和 Host 状态已更新，但不再调用平台渲染钩子。
        // 最终 Tick 与清理命令仍要执行，确保 PTY/异步任务有机会收尾。
        termination.finish(tree, host);
        return Ok(FrameStats {
            had_work,
            need_layout: false,
            presented: false,
            close_requested,
            close_approved: false,
            forced_close: true,
        });
    }

    // ---- 3. 主题 ----
    // 主题必须在布局之前应用：`ThemeTokens` 会改变控件高度、内距与间距。
    // 应用显式请求优先；后端检测到的系统主题更新即使被覆盖也必须在本帧取走，
    // 否则它会在下一帧反过来覆盖应用刚设置的主题。
    let requested_theme = host.take_theme_request();
    let automatic_theme = window.take_system_theme_update();
    let (theme, from_system) = match (requested_theme, automatic_theme) {
        (Some(theme), _) => (Some(theme), false),
        (None, Some(theme)) => (Some(theme), true),
        (None, None) => (None, false),
    };
    if let Some(theme) = theme {
        if let Err(err) = window.set_theme(theme) {
            eprintln!("[y901] 切换主题失败: {err}");
        } else {
            if !from_system {
                window.suppress_system_theme_updates();
            }
            tree.invalidate_all();
            need_layout = true;
            if from_system {
                host.on_system_theme_changed(theme);
            }
        }
    }

    // ---- 4. 重排判定 ----
    let external = tree.drain_external_invalidations();
    let structural = tree.take_layout_request();
    if need_layout || external > 0 || structural {
        // 只有真的重排才读时钟：没重排的帧该阶段保持 `None`（"本帧未经过"）。
        let t_layout = render_stats::mark(stats.is_some());
        window.relayout(tree);
        rec(&mut stats, StageId::Layout, t_layout);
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
    let outcome = match window.render(tree) {
        Ok(outcome) => outcome,
        Err(error) => {
            // 致命渲染错误同样会导致窗口循环退出。无论关闭是否已批准，
            // 都必须处理命令与最终 Tick：它们可能负责 flush / 关闭 PTY /
            // 停后台任务，不能随 UiTree 一起销毁。
            termination.finish(tree, host);
            return Err(error);
        }
    };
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

    if close_approved {
        // 本帧 after_frame/render/after_present 产生的命令 + 最终 Tick 清理命令
        // 必须在 run_loop 退出前处理完。X11 与 Win32 都走这同一条路径。
        termination.finish(tree, host);
    }

    Ok(FrameStats {
        had_work,
        need_layout,
        presented: matches!(outcome, RenderOutcome::Presented),
        close_requested,
        close_approved,
        forced_close: false,
    })
}

/// 跑事件循环直到 Host 批准窗口关闭请求。
///
/// 返回 `Ok(())` 表示正常退出（用户关闭窗口）；`Err` 表示后端报错。
/// 空闲时无障碍树的刷新间隔。
///
/// 500ms 是"读屏器启动后不会明显等待"与"不做无用功"之间的折中：没有客户端连接时
/// 这次推送是空操作，有连接时最多滞后半秒。
const A11Y_REFRESH: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
type OptionalDebugProbe<'a> = Option<&'a crate::debug::DebugProbe>;
#[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
type OptionalDebugProbe<'a> = Option<&'a ()>;

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
type InspectorRunOptions = Option<crate::inspector::InspectorOptions>;
#[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
type InspectorRunOptions = Option<()>;

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
struct DebugDetachGuard<'a> {
    probe: &'a crate::debug::DebugProbe,
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
impl Drop for DebugDetachGuard<'_> {
    fn drop(&mut self) {
        self.probe.detach();
    }
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn apply_debug_controls(
    tree: &mut UiTree,
    probe: &crate::debug::DebugProbe,
    previous: &mut Option<crate::debug::DebugControls>,
) -> crate::debug::DebugControls {
    let controls = probe.controls();
    let old = *previous;
    if old.map_or(0, |value| value.clear_trace_seq) != controls.clear_trace_seq {
        tree.debug_clear_trace();
    }
    *previous = Some(controls);
    controls
}

/// Apply `probe.action_trace || inspector_open` without letting either owner
/// turn the other one off.
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn apply_effective_action_trace(
    tree: &mut UiTree,
    base_enabled: bool,
    probe_action_trace: bool,
    inspector_open: bool,
    applied: &mut Option<bool>,
) {
    let effective = base_enabled || probe_action_trace || inspector_open;
    if *applied != Some(effective) {
        tree.debug_set_trace_enabled(effective);
        *applied = Some(effective);
    }
}

/// 把 DebugProbe 与 Inspector 的控制位合成一个有效值，并仅在变化时落到后端。
///
/// 不直接把 Inspector 的状态写进 DebugProbe；关闭 Inspector 后有效值自然
/// 回到 probe 原值，所以不会覆盖或清除用户原本的 `frame_stats` 设置。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn apply_effective_render_stats<W: WindowBackend>(
    window: &mut W,
    probe_frame_stats: bool,
    inspector_open: bool,
    applied: &mut Option<bool>,
) {
    let effective = probe_frame_stats || inspector_open;
    if *applied != Some(effective) {
        let _ = window.set_forced_render_stats(effective);
        *applied = Some(effective);
    }
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn render_stats_json(stats: Option<&RenderStats>) -> y901_ui::Json {
    let Some(stats) = stats else {
        return y901_ui::Json::Null;
    };
    let mut text = String::with_capacity(640);
    stats.write_json(&mut text);
    y901_ui::Json::parse(&text).unwrap_or(y901_ui::Json::Null)
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
#[allow(clippy::too_many_arguments)]
fn debug_snapshot_json(
    tree: &UiTree,
    backend: Option<render_stats::BackendKind>,
    viewport: (u32, u32),
    frame_id: u64,
    frame: &FrameStats,
    frame_elapsed: std::time::Duration,
    render_stats: Option<&RenderStats>,
    stats_merged: bool,
    controls: crate::debug::DebugControls,
    frame_profile: Option<&profile::FrameProfile>,
) -> y901_ui::Json {
    use y901_ui::Json;

    let backend = backend
        .map(|kind| Json::from(kind.name()))
        .unwrap_or(Json::Null);
    Json::obj()
        .set("schemaVersion", crate::DEBUG_SNAPSHOT_SCHEMA_VERSION)
        .set("backend", backend)
        .set(
            "viewport",
            Json::obj()
                .set("width", viewport.0)
                .set("height", viewport.1),
        )
        .set(
            "frame",
            Json::obj()
                .set("id", frame_id)
                .set("elapsedUs", frame_elapsed.as_micros() as u64)
                .set("hadWork", frame.had_work)
                .set("needLayout", frame.need_layout)
                .set("presented", frame.presented)
                .set("closeRequested", frame.close_requested)
                .set("closeApproved", frame.close_approved)
                .set("forcedClose", frame.forced_close),
        )
        .set(
            "debug",
            Json::obj()
                .set(
                    "statsEnabled",
                    controls.frame_stats || render_stats::enabled(),
                )
                .set("statsAvailable", stats_merged && render_stats.is_some())
                .set("actionTraceEnabled", controls.action_trace)
                .set(
                    "profile",
                    frame_profile
                        .map(profile::FrameProfile::snapshot_json)
                        .unwrap_or(Json::Null),
                ),
        )
        .set("tree", tree.debug_snapshot_json())
        .set(
            "renderStats",
            render_stats_json(render_stats.filter(|_| stats_merged)),
        )
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
#[allow(clippy::too_many_arguments)]
fn inspector_frame_from(
    frame_id: u64,
    elapsed_us: u64,
    backend: Option<String>,
    had_work: bool,
    need_layout: bool,
    presented: bool,
    stats: Option<&RenderStats>,
    actions: Vec<crate::inspector::TimelineAction>,
) -> crate::inspector::InspectorFrameInfo {
    crate::inspector::InspectorFrameInfo {
        frame_id,
        elapsed_us,
        backend,
        had_work,
        need_layout,
        presented,
        stages: crate::inspector::TimelineStages::from_render_stats(stats),
        actions,
    }
}

/// 跑事件循环直到窗口要求退出（见下面的文档）。
pub fn run_loop<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
) -> Result<(), String> {
    run_loop_inner(window, tree, host, None, None, None)
}

/// 跑会话窗口循环：在普通循环上增加 Close/Focus 控制动作。
///
/// 后端会话路径使用它；普通 [`run_loop`] 不传入控制源，因此没有额外分支开销。
pub fn run_loop_with_session<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    control: &mut dyn WindowControlSource,
) -> Result<(), String> {
    run_loop_inner(window, tree, host, None, None, Some(control))
}

/// 跑事件循环，并在每个真实帧边界维护一个桌面诊断 probe。
///
/// 普通路径仍使用 [`run_loop`]；后端只有在 `Options::debug_probe` 存在时才
/// 调用本函数。probe 在此函数返回（包括错误与 panic unwind）时自动 detach。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub fn run_loop_with_debug<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    probe: &crate::debug::DebugProbe,
) -> Result<(), String> {
    run_loop_inner(
        window,
        tree,
        host,
        Some(probe),
        Some(crate::inspector::InspectorOptions::default()),
        None,
    )
}

/// 跑事件循环，并使用应用配置的 Inspector 选项。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub fn run_loop_with_debug_options<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    probe: &crate::debug::DebugProbe,
    inspector: crate::inspector::InspectorOptions,
) -> Result<(), String> {
    run_loop_inner(window, tree, host, Some(probe), Some(inspector), None)
}

/// 同时维护桌面诊断 probe 与会话控制。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub fn run_loop_with_debug_and_session<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    probe: &crate::debug::DebugProbe,
    control: &mut dyn WindowControlSource,
) -> Result<(), String> {
    run_loop_inner(
        window,
        tree,
        host,
        Some(probe),
        Some(crate::inspector::InspectorOptions::default()),
        Some(control),
    )
}

/// 同时维护 Inspector 配置、桌面诊断 probe 与会话控制。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub fn run_loop_with_debug_and_session_options<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    probe: &crate::debug::DebugProbe,
    inspector: crate::inspector::InspectorOptions,
    control: &mut dyn WindowControlSource,
) -> Result<(), String> {
    run_loop_inner(
        window,
        tree,
        host,
        Some(probe),
        Some(inspector),
        Some(control),
    )
}

fn run_loop_inner<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    debug_probe: OptionalDebugProbe<'_>,
    inspector_options: InspectorRunOptions,
    mut session_control: Option<&mut dyn WindowControlSource>,
) -> Result<(), String> {
    #[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
    let _ = (debug_probe, inspector_options);

    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let _debug_guard = if let Some(probe) = debug_probe {
        probe
            .attach()
            .map_err(|error| format!("desktop-debug: {error}"))?;
        // attach 成功后立刻建立 detach guard：即使后面的 waker 注入
        // panic，unwind 也必须先把 probe 关掉并唤醒等待者。
        let guard = DebugDetachGuard { probe };
        if let Some(waker) = window.debug_waker() {
            probe.set_waker(waker);
        }
        Some(guard)
    } else {
        None
    };

    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut debug_controls = crate::debug::DebugControls {
        frame_stats: false,
        action_trace: false,
        clear_trace_seq: 0,
    };
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut debug_last_controls: Option<crate::debug::DebugControls> = None;
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut applied_forced_render_stats: Option<bool> = Some(false);
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut applied_action_trace: Option<bool> = None;
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    if let Some(probe) = debug_probe {
        debug_controls = apply_debug_controls(tree, probe, &mut debug_last_controls);
    }
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut inspector =
        debug_probe.and_then(|_| inspector_options.map(crate::inspector::Inspector::new));
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut inspector_frame = crate::inspector::InspectorFrameInfo::default();
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let action_trace_base = tree.debug_trace_enabled();
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    apply_effective_action_trace(
        tree,
        action_trace_base,
        debug_controls.action_trace,
        false,
        &mut applied_action_trace,
    );
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    apply_effective_render_stats(
        window,
        debug_controls.frame_stats,
        false,
        &mut applied_forced_render_stats,
    );

    let started = Instant::now();
    let profile_env = std::env::var_os("Y901_PROFILE").is_some();
    // **零开销**：未开启时为 `None`，下面只有一次 `if let`。
    let mut profiler: Option<profile::FrameProfile> = if profile_env {
        Some(profile::FrameProfile::new())
    } else {
        None
    };
    // ---- 分阶段统计的生命周期（关闭时全是 `None`，零分配、零时钟）----
    // 只在**开启且后端自报种类**时才创建对象：不知道种类就无法构造能力表，
    // 而能力表是 `validate()` 拒绝伪造数据的依据 —— 宁可没有统计，也不要错的统计。
    let stats_requested = render_stats::enabled();
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let stats_requested = stats_requested || debug_controls.frame_stats;
    let mut stats_backend_checked = stats_requested || render_stats::enabled();
    let mut stats_backend = if stats_backend_checked {
        window.render_stats_backend()
    } else {
        None
    };
    let mut frame_stats: Option<RenderStats> = stats_backend.map(|b| RenderStats::new(0, b));
    let mut frame_id: u64 = 0;
    let mut observed_frame_id: u64 = 0;
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    let mut last_stats_merged = false;
    let mut first_frame_done = false;
    // 上一帧是否有工作：有工作时不得等待，否则 Win32 会在每帧都“睡”一次。
    let mut was_busy = false;
    // 上一帧的时间点：既供动画 `dt`，也用于**帧预算补偿**。
    //
    // 忙档的等待 = `16ms − (now − last_tick)`，也就是"上一帧工作已经花掉多少，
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
    // 控制 Close 注入后，本轮以及下一轮都必须立刻取事件。Host 可能在
    // 本轮否决关闭，但后续输入/再次关闭不能被先前算出的长等待拖住。
    let mut control_zero_wait_rounds = 0u8;
    let termination = TerminationOnce::new();

    loop {
        let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<LoopAction, String> {
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                if let Some(probe) = debug_probe {
                    debug_controls = apply_debug_controls(tree, probe, &mut debug_last_controls);
                }
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                let debug_frame_stats = debug_controls.frame_stats;
                #[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
                let debug_frame_stats = false;
                // `Y901_PROFILE` 是进程级显式开关；probe 的帧统计开关也按需打开
                // 同一份分布，但不向 stderr 打印。关闭 probe 统计时立即丢弃缓冲，
                // 保持普通路径的零采样成本。
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                let probe_profile = debug_probe.is_some() && debug_frame_stats;
                #[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
                let probe_profile = false;
                if !profile_env {
                    if probe_profile {
                        if profiler.is_none() {
                            profiler = Some(profile::FrameProfile::new_silent());
                        }
                    } else {
                        profiler = None;
                    }
                }
                // 控制队列必须在计算 wait 之前完整拉取：否则 Close/Abort 到达时，
                // 本轮仍可能按旧的 idle/busy wait 进入阻塞。先收完整批，确保同一批
                // Close + Abort 中的 Abort 能优先执行，且不产生任何控制副作用。
                let mut control_actions = Vec::new();
                let mut control_close = false;
                // 本轮实际注入为 RawEvent::Close 的控制动作 token；Host 否决时
                // 必须原样回传，普通 Close 与 quit Close 才能被正确区分。
                let mut control_close_tokens = Vec::new();
                if let Some(control) = session_control.as_deref_mut() {
                    while let Some((action, close_token)) = control.poll_control_with_token() {
                        if matches!(action, WindowControlAction::Close) {
                            if let Some(token) = close_token {
                                control_close_tokens.push(token);
                            }
                        }
                        control_actions.push(action);
                    }
                    if control_actions
                        .iter()
                        .any(|action| matches!(action, WindowControlAction::Abort))
                    {
                        // Abort 是会话内部不可否决的终止动作：不询问 Host，也不冒充
                        // 平台 SessionEnd；只执行与正常退出相同的确定性命令/Tick 收尾。
                        // 已排队但不会再执行的属性更新必须回写失败，不能留下永远等不到
                        // 结果的 pending token。
                        for action in &control_actions {
                            match action {
                                WindowControlAction::ApplyWindowAttributes { token, .. } => {
                                    control.record_window_update_failure_with_token(
                                        *token,
                                        "会话已中止，属性更新未应用".to_string(),
                                    );
                                }
                                WindowControlAction::Focus => {
                                    control.record_focus_failure(
                                        "会话已中止，聚焦请求未执行".to_string(),
                                    );
                                }
                                WindowControlAction::SetState(state) => {
                                    control.record_window_state_failure(
                                        *state,
                                        "会话已中止，状态切换请求未执行".to_string(),
                                    );
                                }
                                WindowControlAction::Close => {
                                    control.record_close_failure(
                                        "会话已中止，关闭请求未执行".to_string(),
                                    );
                                }
                                WindowControlAction::Abort => {}
                            }
                        }
                        termination.finish(tree, host);
                        return Ok(LoopAction::Exit);
                    }
                    for action in control_actions {
                        match action {
                            WindowControlAction::Close => control_close = true,
                            WindowControlAction::Focus => {
                                if let Err(error) = window.request_focus() {
                                    eprintln!("[y901] 聚焦窗口失败：{error}");
                                    control.record_focus_failure(error);
                                }
                            }
                            WindowControlAction::SetState(state) => {
                                let result =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        window.set_window_state(state)
                                    }));
                                match result {
                                    Ok(Ok(())) => {}
                                    Ok(Err(error)) => {
                                        eprintln!("[y901] 切换窗口状态失败：{error}");
                                        control.record_window_state_failure(state, error);
                                    }
                                    Err(payload) => {
                                        control.record_window_state_failure(
                                            state,
                                            "窗口状态切换后端发生 panic".to_string(),
                                        );
                                        std::panic::resume_unwind(payload);
                                    }
                                }
                            }
                            WindowControlAction::ApplyWindowAttributes { attributes, token } => {
                                let result =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        window.apply_window_attributes(attributes)
                                    }));
                                match result {
                                    Ok(Ok(())) => control.record_window_update_success(token),
                                    Ok(Err(error)) => {
                                        eprintln!("[y901] 更新窗口属性失败：{error}");
                                        control
                                            .record_window_update_failure_with_token(token, error);
                                    }
                                    Err(payload) => {
                                        control.record_window_update_failure_with_token(
                                            token,
                                            "窗口属性更新后端发生 panic".to_string(),
                                        );
                                        // 不在本分支直接收尾：整个帧循环已有 panic 边界，
                                        // 会在恢复原始 panic 前统一执行最终 Tick/命令清理。
                                        std::panic::resume_unwind(payload);
                                    }
                                }
                            }
                            WindowControlAction::Abort => {
                                unreachable!("Abort 已在副作用前优先处理")
                            }
                        }
                    }
                    if control_close {
                        control_zero_wait_rounds = 2;
                    }
                }
                // ---- 1. 事件 ----
                // **帧预算**：忙档不再 `wait=0`（那会让软后端空转烧 CPU），而是 16ms ≈ 60fps；
                // 闲档取 `min(idle_wait, 距下次 Tick 到期)`，让空闲动画也能按节拍出帧。
                //
                // **订阅者也必须算忙**：Tick 刚标脏时 `was_busy` 仍是上一次帧的结果（false），
                // 若这里按空闲 100ms 等待，Spinner 会被拖到约 10fps。
                let tick_subscribers = tick_subscriber_budget(tree);
                let busy = was_busy || tick_subscribers > 0;
                let tick_due_ms = {
                    let period = std::time::Duration::from_millis(tick_period_ms(
                        busy,
                        false,
                        tick_subscribers,
                    ) as u64);
                    period
                        .checked_sub(last_tick_at.elapsed())
                        .map(|d| d.as_millis() as u32)
                        .unwrap_or(0)
                };
                let idle_ms = idle_wait_ms();
                // 控制队列处理、属性更新和焦点请求都属于本帧已经发生的工作。
                // 必须在这一步之后重新取样，否则 timer 会把这段时间误当成尚未流逝：
                // 慢控制操作会让等待值偏大，进而推迟真实 deadline；忙档也会多睡。
                let now = Instant::now();
                let elapsed_since_last_tick = now.saturating_duration_since(last_tick);
                let next_timer_wait_ms =
                    timer_wait_ms(tree.next_timer_wait_after(elapsed_since_last_tick));
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                let debug_pending = debug_probe.is_some_and(|probe| probe.has_pending_work());
                #[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
                let debug_pending = false;
                let busy_budget_ms = busy_wait_ms(now.saturating_duration_since(last_tick));
                let wait_ms = frame_wait_ms(
                    // 控制 Close 已注入（或刚刚被 Host 否决）或调试队列仍有工作：
                    // 本轮立即取回后续事件，不进入睡眠。调试 pending 的剩余请求
                    // 也必须立刻在下一帧继续，不能睡满 idle / 30s。
                    control_zero_wait_rounds > 0 || debug_pending,
                    busy,
                    busy_budget_ms,
                    idle_ms,
                    tick_due_ms,
                    next_timer_wait_ms,
                );
                let Some(mut raws) = window.wait_events(wait_ms) else {
                    // `None` 是旧后端的强制终止表达：不可否决，但仍执行最终 Tick
                    // 与命令清理，不能把 PTY / 后台任务的收尾命令丢掉。
                    termination.finish(tree, host);
                    return Ok(LoopAction::Exit);
                };
                control_zero_wait_rounds = control_zero_wait_rounds.saturating_sub(1);
                let mut control_events = if control_close {
                    vec![RawEvent::Close]
                } else {
                    Vec::new()
                };
                raws.append(&mut control_events);
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                if let Some(inspector) = inspector.as_mut() {
                    let viewport = window.viewport();
                    let changed = inspector.handle_events(&mut raws, tree, viewport);
                    if inspector.take_export_request() {
                        if let Some(probe) = debug_probe {
                            probe.request_diagnostic_bundle();
                        }
                    }
                    let overlay = inspector.prepare_overlay(tree, viewport, &inspector_frame);
                    let open = inspector.is_open();
                    window.set_inspector_overlay(overlay);
                    if changed || open {
                        // Inspector 画在业务画面之上；它打开时常驻刷新，关闭或选择变化时
                        // 也要整窗重绘一次，确保旧 overlay 像素被业务树覆盖掉。
                        tree.invalidate_all();
                    }
                }
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                let inspector_open = inspector
                    .as_ref()
                    .is_some_and(crate::inspector::Inspector::is_open);
                #[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
                let inspector_open = false;
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                apply_effective_action_trace(
                    tree,
                    action_trace_base,
                    debug_controls.action_trace,
                    inspector_open,
                    &mut applied_action_trace,
                );
                // Inspector 打开时必须让它拿到同一帧的结构化阶段数据；否则 overlay
                // 只能显示“统计未启用”。关闭时仍保持原有零采样路径。
                let stats_requested =
                    render_stats::enabled() || debug_frame_stats || inspector_open;
                if stats_requested {
                    if !stats_backend_checked {
                        stats_backend = window.render_stats_backend();
                        stats_backend_checked = true;
                    }
                    if frame_stats.is_none() {
                        frame_stats = stats_backend.map(|backend| RenderStats::new(0, backend));
                    }
                } else {
                    frame_stats = None;
                }
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                apply_effective_render_stats(
                    window,
                    debug_controls.frame_stats,
                    inspector_open,
                    &mut applied_forced_render_stats,
                );
                let tick_now = Instant::now();
                let dt = tick_now.saturating_duration_since(last_tick);
                // Do not count event-wait time against the work budget or present_ms.
                let work_start = Instant::now();
                observed_frame_id = observed_frame_id.wrapping_add(1);
                // ---- 1..6. 一帧的通用部分（与 wasm 共用）----
                // 每帧先重置：上一帧的阶段/计数器不得残留（跨帧污染会让 p99 完全失真）。
                if let Some(s) = frame_stats.as_mut() {
                    frame_id = frame_id.wrapping_add(1);
                    s.reset_for_next_frame(frame_id);
                }
                let stats = frame_step_with_stats_inner(
                    window,
                    tree,
                    host,
                    &raws,
                    dt,
                    frame_stats.as_mut().map(|s| &mut *s),
                    &termination,
                )?;
                let (had_work, need_layout, presented) =
                    (stats.had_work, stats.need_layout, stats.presented);
                if stats.close_requested && !stats.close_approved && !stats.forced_close {
                    if let Some(control) = session_control.as_deref_mut() {
                        control.record_close_vetoed_with_tokens(&control_close_tokens);
                    }
                }
                if stats.close_approved || stats.forced_close {
                    return Ok(LoopAction::Exit);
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
                    let merged = s.merge_backend(backend);
                    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                    {
                        last_stats_merged = merged;
                    }
                    #[cfg(not(all(feature = "desktop-debug", not(target_arch = "wasm32"))))]
                    let _ = merged;
                    s.presented = presented;
                    s.stages.set(StageId::TotalFrame, frame_elapsed);
                    backend_present_us = s
                        .stages
                        .get(StageId::PresentBlocking)
                        .or_else(|| s.stages.get(StageId::Upload))
                        .map(|d| d.as_micros() as u64);
                    if render_stats::enabled() {
                        let mut line = String::with_capacity(640);
                        s.write_json(&mut line);
                        eprintln!("[stats] {line}");
                    }
                }
                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                if frame_stats.is_none() {
                    last_stats_merged = false;
                }

                if let Some(p) = profiler.as_mut() {
                    let mut meta = frame_meta_from(frame_elapsed, frame_stats.as_ref());
                    // 后端未提供 `present_blocking` 时保持 `None`（**不拿 total 顶替**）。
                    debug_assert_eq!(meta.present_us, backend_present_us);
                    meta.had_work = had_work;
                    meta.need_layout = need_layout;
                    meta.presented = presented;
                    p.record_with_stats(
                        frame_elapsed.as_micros() as u64,
                        meta,
                        frame_stats.as_ref(),
                    );
                }

                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                if let Some(inspector) = inspector.as_mut() {
                    if inspector.is_open() {
                        let backend = stats_backend
                            .or_else(|| window.render_stats_backend())
                            .map(|backend| backend.name().to_string());
                        let action_limit = inspector.recent_action_limit();
                        let actions = if action_limit == 0 {
                            Vec::new()
                        } else {
                            tree.debug_trace_summary(action_limit)
                                .entries
                                .into_iter()
                                .map(|entry| crate::inspector::TimelineAction {
                                    sequence: entry.sequence,
                                    category: entry.category,
                                    action_name: entry.action_name,
                                    focus_changed: entry.focus_changed,
                                    command_count: entry.command_count,
                                })
                                .collect()
                        };
                        inspector_frame = inspector_frame_from(
                            observed_frame_id,
                            frame_elapsed.as_micros() as u64,
                            backend,
                            had_work,
                            need_layout,
                            presented,
                            frame_stats.as_ref(),
                            actions,
                        );
                        inspector.observe_frame(inspector_frame.clone());
                    }
                }

                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                if let Some(probe) = debug_probe {
                    if probe.has_pending_work() {
                        // 请求可能是在本帧中途到达的；在序列化前再应用一次控制，
                        // 让“开 trace + 立刻抓快照”看到一致状态。
                        debug_controls =
                            apply_debug_controls(tree, probe, &mut debug_last_controls);
                        apply_effective_action_trace(
                            tree,
                            action_trace_base,
                            debug_controls.action_trace,
                            inspector_open,
                            &mut applied_action_trace,
                        );
                        apply_effective_render_stats(
                            window,
                            debug_controls.frame_stats,
                            inspector_open,
                            &mut applied_forced_render_stats,
                        );
                        if let Some(served_bound) = probe.pending_snapshot_request() {
                            let backend = stats_backend.or_else(|| window.render_stats_backend());
                            let json = debug_snapshot_json(
                                tree,
                                backend,
                                window.viewport(),
                                observed_frame_id,
                                &stats,
                                frame_elapsed,
                                frame_stats.as_ref(),
                                last_stats_merged,
                                debug_controls,
                                profiler.as_ref(),
                            );
                            probe.publish_snapshot(served_bound, observed_frame_id, backend, json);
                        }
                        for request in probe.take_pending_reads() {
                            let id = request.id();
                            let result = match request {
                                crate::debug::DebugReadRequest::Tree(_) => {
                                    crate::debug::DebugReadResult::Tree(tree.snapshot_json())
                                }
                                crate::debug::DebugReadRequest::Query { query, limit, .. } => {
                                    crate::debug::DebugReadResult::Query(
                                        tree.debug_query_nodes(&query, limit),
                                    )
                                }
                            };
                            probe.publish_read(id, result);
                        }
                    }
                }

                #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
                if let Some(probe) = debug_probe {
                    if probe.take_diagnostic_bundle_request() {
                        let backend = stats_backend.or_else(|| window.render_stats_backend());
                        let json = debug_snapshot_json(
                            tree,
                            backend,
                            window.viewport(),
                            observed_frame_id,
                            &stats,
                            frame_elapsed,
                            frame_stats.as_ref(),
                            last_stats_merged,
                            debug_controls,
                            profiler.as_ref(),
                        );
                        let snapshot = crate::debug::DebugSnapshot {
                            schema_version: crate::DEBUG_SNAPSHOT_SCHEMA_VERSION,
                            generation: probe.next_diagnostic_generation(),
                            frame_id: observed_frame_id,
                            backend,
                            json,
                        };
                        let meta = crate::diagnostic::DiagnosticMeta {
                            dpi_scale: window.dpi_scale(),
                            inspector_open: inspector
                                .as_ref()
                                .is_some_and(crate::inspector::Inspector::is_open),
                            ..crate::diagnostic::DiagnosticMeta::default()
                        };
                        let bundle = crate::diagnostic::bundle_json(&snapshot, meta);
                        probe.publish_diagnostic_bundle(bundle);
                    }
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
                    tick_subscriber_budget(tree),
                ) as u64);
                if last_tick_at.elapsed() >= tick_period {
                    let tick_result = tree.dispatch(&UiEvent::Tick);
                    last_tick_at = Instant::now();
                    if tick_result.needs_redraw() || tick_result.needs_relayout() {
                        // Tick 可以让组件取消订阅或做最后一次状态切换。若这一帧
                        // 仍有重绘/重排需求，下一轮必须继续走忙档等待，不能因为
                        // `tick_subscribers` 已经归零就退回 idle 等待。
                        was_busy = true;
                    }
                }
                Ok(LoopAction::Continue)
            },
        ));
        match frame {
            Ok(Ok(LoopAction::Continue)) => {}
            Ok(Ok(LoopAction::Exit)) => return Ok(()),
            Ok(Err(error)) => return Err(error),
            Err(payload) => finish_after_panic(tree, host, payload, &termination),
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
            code.contains("window.render(tree)"),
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
    fn frame_wait_respects_tick_and_timer_deadlines() {
        use super::frame_wait_ms;

        assert_eq!(frame_wait_ms(false, true, 15, 100, 0, 10), 0);
        assert_eq!(frame_wait_ms(false, true, 15, 100, 3, 10), 3);
        assert_eq!(frame_wait_ms(false, true, 15, 100, 20, 7), 7);
        assert_eq!(frame_wait_ms(false, true, 15, 100, 20, u32::MAX), 15);
        assert_eq!(frame_wait_ms(false, false, 15, 100, 0, 10), 0);
        assert_eq!(frame_wait_ms(false, false, 15, 100, 8, 7), 7);
        assert_eq!(frame_wait_ms(false, false, 15, 100, 8, u32::MAX), 8);
        assert_eq!(frame_wait_ms(true, true, 15, 100, 8, 7), 0);
        assert_eq!(frame_wait_ms(true, false, 15, 100, 8, 7), 0);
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

    #[test]
    fn pending_ui_task_is_deadline_driven_not_fast_tick() {
        use super::{tick_subscriber_budget, timer_wait_ms};
        use std::time::Duration;
        use y901_ui::{Flex, Json, UiTask, UiTree};

        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        assert_eq!(tick_subscriber_budget(&tree), 0);
        let timer = tree.schedule_task(UiTask::app_after(
            Duration::from_secs(60 * 60),
            "tick",
            Json::Null,
        ));
        assert_eq!(tick_subscriber_budget(&tree), 0);
        let remaining = tree.next_timer_remaining().expect("timer deadline");
        assert!(remaining > Duration::from_secs(59 * 60));
        assert_eq!(timer_wait_ms(Some(remaining)), 60 * 60 * 1000);
        assert_eq!(timer_wait_ms(Some(Duration::ZERO)), 0);
        assert_eq!(timer_wait_ms(Some(Duration::from_nanos(1))), 1);
        assert_eq!(timer_wait_ms(Some(Duration::from_micros(1_500))), 2);
        assert_eq!(timer_wait_ms(None), u32::MAX);
        assert!(tree.cancel_timer(&timer));
        assert_eq!(tick_subscriber_budget(&tree), 0);
        assert_eq!(tree.next_timer_remaining(), None);
    }

    #[test]
    fn stale_ime_events_are_dropped_before_focus_dispatch() {
        use super::frame_step;
        use crate::window::{RenderOutcome, WindowBackend};
        use crate::{EventResult, Host, RawEvent};
        use std::time::Duration;
        use y901_ui::theme::Theme;
        use y901_ui::{Command, Flex, UiEvent, UiTree};

        struct EpochWindow {
            epoch: u64,
            after_events: usize,
        }

        impl WindowBackend for EpochWindow {
            fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
                None
            }

            fn viewport(&self) -> (u32, u32) {
                (100, 100)
            }

            fn relayout(&mut self, _tree: &mut UiTree) {}

            fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
                Ok(RenderOutcome::Skipped)
            }

            fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
                Ok(())
            }

            fn after_event(&mut self, _tree: &mut UiTree) {
                self.after_events += 1;
            }

            fn ime_event_is_current(&self, epoch: u64) -> bool {
                epoch == 0 || epoch == self.epoch
            }
        }

        #[derive(Default)]
        struct CaptureHost {
            texts: Vec<String>,
        }

        impl Host for CaptureHost {
            fn idle(&mut self, _tree: &mut UiTree) {}
            fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
                false
            }
            fn event(&mut self, _tree: &mut UiTree, ev: &UiEvent) -> EventResult {
                if let UiEvent::Compose(text) = ev {
                    self.texts.push(text.clone());
                } else if let UiEvent::ComposeSnapshot(preedit) = ev {
                    self.texts.push(preedit.text().to_owned());
                } else if let UiEvent::DeleteSurroundingText(request) = ev {
                    self.texts
                        .push(format!("delete:{}..{}", request.start(), request.end()));
                } else if let UiEvent::ReplaceTextRange(request) = ev {
                    self.texts.push(format!(
                        "replace:{}..{}:{}",
                        request.start(),
                        request.end(),
                        request.replacement_len()
                    ));
                }
                EventResult::Handled
            }
        }

        let mut window = EpochWindow {
            epoch: 2,
            after_events: 0,
        };
        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        let mut host = CaptureHost::default();
        let mut stale_preedit = y901_ui::Composition::empty();
        stale_preedit.set("stale-preedit", None, Some("stale-".len()));
        let mut current_preedit = y901_ui::Composition::empty();
        current_preedit.set("current-preedit", None, Some("current-".len()));
        let delete_request = |epoch: u64| {
            let capabilities = y901_ui::TextStoreCapabilities::READ_ONLY_SURROUNDING
                .with_delete_surrounding_text(true);
            let snapshot = y901_ui::TextStoreSnapshot::capture(
                y901_ui::TextStoreRevision::new(1),
                "abc",
                0..3,
                y901_ui::DocumentSelection::new(2, 2),
                true,
                false,
                capabilities,
            )
            .expect("valid snapshot");
            y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, epoch, 1, 0)
                .expect("valid delete")
        };
        let replace_request = |epoch: u64| {
            let capabilities = y901_ui::TextStoreCapabilities::READ_ONLY_SURROUNDING
                .with_delete_surrounding_text(true);
            let snapshot = y901_ui::TextStoreSnapshot::capture(
                y901_ui::TextStoreRevision::new(1),
                "abc",
                0..3,
                y901_ui::DocumentSelection::new(2, 2),
                true,
                false,
                capabilities,
            )
            .expect("valid snapshot");
            y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, epoch, 1..2, "Z")
                .expect("valid replace")
        };
        let events = [
            RawEvent::Ime {
                text: "stale".into(),
                composition: true,
                epoch: 1,
            },
            RawEvent::ImePreedit {
                preedit: stale_preedit,
                epoch: 1,
            },
            RawEvent::Ime {
                text: "current".into(),
                composition: true,
                epoch: 2,
            },
            RawEvent::ImePreedit {
                preedit: current_preedit,
                epoch: 2,
            },
            RawEvent::ImeDelete {
                request: delete_request(1),
            },
            RawEvent::ImeDelete {
                request: delete_request(2),
            },
            RawEvent::ImeReplace {
                request: replace_request(1),
            },
            RawEvent::ImeReplace {
                request: replace_request(2),
            },
        ];

        frame_step(&mut window, &mut tree, &mut host, &events, Duration::ZERO)
            .expect("stale IME filter frame");

        assert_eq!(
            host.texts,
            [
                "current",
                "current-preedit",
                "delete:1..2",
                "replace:1..2:1"
            ],
            "旧 IME 世代必须在 Host/控件派发前被丢弃"
        );
        assert_eq!(window.after_events, 4, "被过滤的事件不应冒充已分发事件");
    }

    #[test]
    fn host_panic_still_runs_final_tick_cleanup_before_unwinding() {
        use super::run_loop;
        use crate::window::{RenderOutcome, WindowBackend};
        use crate::{EventResult, Host, RawEvent};
        use std::cell::RefCell;
        use std::rc::Rc;
        use y901_ui::layout::LayoutCache;
        use y901_ui::theme::Theme;
        use y901_ui::{
            Command, Constraints, EventCtx, Json, Rect, RenderCtx, Semantics, Size, TextMetrics,
            UiEvent, UiTree, Widget,
        };

        struct CleanupWidget {
            id: &'static str,
            rect: Rect,
        }

        impl Widget for CleanupWidget {
            fn id(&self) -> &str {
                self.id
            }

            fn measure(
                &mut self,
                _metrics: &dyn TextMetrics,
                constraints: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                constraints.constrain(Size::new(10.0, 10.0))
            }

            fn arrange(
                &mut self,
                rect: Rect,
                _metrics: &dyn TextMetrics,
                _cache: &mut LayoutCache,
            ) {
                self.rect = rect;
            }

            fn rect(&self) -> Rect {
                self.rect
            }

            fn children(&self) -> &[Box<dyn Widget>] {
                &[]
            }

            fn wants_tick(&self) -> bool {
                true
            }

            fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
                if matches!(event, UiEvent::Tick) {
                    ctx.emit_app("cleanup", Json::Null);
                }
                EventResult::Ignored
            }

            fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

            fn semantics(&self) -> Semantics {
                Semantics::default()
            }
        }

        struct OneEventWindow {
            emitted: bool,
        }

        impl WindowBackend for OneEventWindow {
            fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
                if self.emitted {
                    None
                } else {
                    self.emitted = true;
                    Some(vec![RawEvent::MouseMove { x: 1.0, y: 1.0 }])
                }
            }

            fn viewport(&self) -> (u32, u32) {
                (100, 100)
            }

            fn relayout(&mut self, _tree: &mut UiTree) {}

            fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
                Ok(RenderOutcome::Skipped)
            }

            fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
                Ok(())
            }
        }

        struct PanicHost {
            commands: Rc<RefCell<Vec<String>>>,
        }

        impl Host for PanicHost {
            fn idle(&mut self, _tree: &mut UiTree) {}

            fn event(&mut self, _tree: &mut UiTree, _event: &UiEvent) -> EventResult {
                panic!("host event panic");
            }

            fn command(&mut self, _tree: &mut UiTree, command: Command) -> bool {
                if let Command::App { name, .. } = command {
                    self.commands.borrow_mut().push(name);
                }
                true
            }
        }

        let commands = Rc::new(RefCell::new(Vec::new()));
        let mut tree = UiTree::new(Box::new(CleanupWidget {
            id: "root",
            rect: Rect::ZERO,
        }));
        let mut window = OneEventWindow { emitted: false };
        let mut host = PanicHost {
            commands: Rc::clone(&commands),
        };

        let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = run_loop(&mut window, &mut tree, &mut host);
        }))
        .expect_err("Host::event panic 必须继续向上传播");

        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("host event panic"),
            "原始 panic payload 不能被收尾过程替换"
        );
        assert_eq!(
            commands.borrow().as_slice(),
            ["cleanup"],
            "panic 收尾必须执行最终 Tick，并把清理命令交给 Host"
        );
    }

    #[test]
    fn backend_wait_panic_preserves_payload_even_when_cleanup_panics() {
        use super::run_loop;
        use crate::window::{RenderOutcome, WindowBackend};
        use crate::{Host, RawEvent};
        use std::cell::Cell;
        use std::rc::Rc;
        use y901_ui::layout::LayoutCache;
        use y901_ui::theme::Theme;
        use y901_ui::{
            Command, Constraints, EventCtx, Json, Rect, RenderCtx, Semantics, Size, TextMetrics,
            UiEvent, UiTree, Widget,
        };

        struct CleanupWidget {
            id: &'static str,
            rect: Rect,
        }

        impl Widget for CleanupWidget {
            fn id(&self) -> &str {
                self.id
            }

            fn measure(
                &mut self,
                _metrics: &dyn TextMetrics,
                constraints: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                constraints.constrain(Size::new(10.0, 10.0))
            }

            fn arrange(
                &mut self,
                rect: Rect,
                _metrics: &dyn TextMetrics,
                _cache: &mut LayoutCache,
            ) {
                self.rect = rect;
            }

            fn rect(&self) -> Rect {
                self.rect
            }

            fn children(&self) -> &[Box<dyn Widget>] {
                &[]
            }

            fn wants_tick(&self) -> bool {
                true
            }

            fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> crate::EventResult {
                if matches!(event, UiEvent::Tick) {
                    ctx.emit_app("cleanup", Json::Null);
                }
                crate::EventResult::Ignored
            }

            fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

            fn semantics(&self) -> Semantics {
                Semantics::default()
            }
        }

        struct WaitPanicWindow;

        impl WindowBackend for WaitPanicWindow {
            fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
                panic!("backend wait panic");
            }

            fn viewport(&self) -> (u32, u32) {
                (100, 100)
            }

            fn relayout(&mut self, _tree: &mut UiTree) {}

            fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
                Ok(RenderOutcome::Skipped)
            }

            fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
                Ok(())
            }
        }

        struct CleanupPanicHost {
            attempts: Rc<Cell<u32>>,
        }

        impl Host for CleanupPanicHost {
            fn idle(&mut self, _tree: &mut UiTree) {}

            fn command(&mut self, _tree: &mut UiTree, _command: Command) -> bool {
                self.attempts.set(self.attempts.get() + 1);
                panic!("cleanup command panic");
            }
        }

        let attempts = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(CleanupWidget {
            id: "root",
            rect: Rect::ZERO,
        }));
        let mut window = WaitPanicWindow;
        let mut host = CleanupPanicHost {
            attempts: Rc::clone(&attempts),
        };

        let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = run_loop(&mut window, &mut tree, &mut host);
        }))
        .expect_err("backend wait panic 必须继续向上传播");

        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("backend wait panic"),
            "收尾阶段再次 panic 不得替换原始 payload"
        );
        assert_eq!(
            attempts.get(),
            1,
            "panic 收尾必须尝试交付最终 Tick 的清理命令，且只执行一次"
        );
    }
}

#[cfg(test)]
mod close_request_tests {
    use super::frame_step;
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::{EventResult, Host, RawEvent};
    use std::time::Duration;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::Theme;
    use y901_ui::{
        Command, Constraints, EventCtx, Json, Rect, RenderCtx, Semantics, Size, TextMetrics,
        UiEvent, UiTree, Widget,
    };

    #[derive(Default)]
    struct CloseTestWindow {
        forced_close: bool,
    }

    impl WindowBackend for CloseTestWindow {
        fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
            None
        }

        fn viewport(&self) -> (u32, u32) {
            (100, 100)
        }

        fn relayout(&mut self, _tree: &mut UiTree) {}

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }

        fn take_forced_close(&mut self) -> bool {
            std::mem::take(&mut self.forced_close)
        }
    }

    #[derive(Default)]
    struct CloseTestHost {
        exit_requests: usize,
        exit_pending: bool,
        close_requests: usize,
        approve: bool,
        cleanup_commands: Vec<String>,
    }

    impl Host for CloseTestHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, command: Command) -> bool {
            if let Command::App { name, .. } = command {
                self.cleanup_commands.push(name);
            }
            true
        }

        fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
            self.close_requests += 1;
            self.approve
        }

        fn take_exit_request(&mut self) -> bool {
            self.exit_requests += 1;
            std::mem::take(&mut self.exit_pending)
        }
    }

    struct TickCleanupWidget {
        id: &'static str,
        rect: Rect,
    }

    impl Widget for TickCleanupWidget {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(10.0, 10.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }

        fn wants_tick(&self) -> bool {
            true
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::Tick) {
                ctx.emit_app("cleanup", Json::Null);
            }
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn cleanup_tree() -> UiTree {
        UiTree::new(Box::new(TickCleanupWidget {
            id: "root",
            rect: Rect::ZERO,
        }))
    }

    #[test]
    fn host_exit_request_is_approved_and_runs_final_cleanup() {
        let mut window = CloseTestWindow::default();
        let mut tree = cleanup_tree();
        let mut host = CloseTestHost {
            exit_pending: true,
            approve: true,
            ..CloseTestHost::default()
        };

        let stats = frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("host exit request frame");

        assert!(stats.close_requested);
        assert!(stats.close_approved);
        assert!(!stats.forced_close);
        assert!(stats.had_work);
        assert_eq!(host.exit_requests, 1);
        assert_eq!(host.close_requests, 1);
        assert_eq!(host.cleanup_commands, ["cleanup"]);
    }

    #[test]
    fn vetoed_exit_request_is_consumed_and_next_frame_is_quiet() {
        let mut window = CloseTestWindow::default();
        let mut tree = cleanup_tree();
        let mut host = CloseTestHost {
            exit_pending: true,
            ..CloseTestHost::default()
        };

        let first = frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("vetoed exit request frame");
        assert!(first.close_requested);
        assert!(!first.close_approved);
        assert_eq!(host.exit_requests, 1);
        assert_eq!(host.close_requests, 1);
        assert!(host.cleanup_commands.is_empty());

        let second = frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("frame after veto");
        assert!(!second.close_requested);
        assert!(!second.close_approved);
        assert_eq!(host.exit_requests, 2);
        assert_eq!(host.close_requests, 1);
        assert!(host.cleanup_commands.is_empty());
    }

    #[test]
    fn exit_request_and_close_event_share_one_approval() {
        let mut window = CloseTestWindow::default();
        let mut tree = cleanup_tree();
        let mut host = CloseTestHost {
            exit_pending: true,
            approve: true,
            ..CloseTestHost::default()
        };

        let stats = frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[RawEvent::Close],
            Duration::ZERO,
        )
        .expect("combined close frame");

        assert!(stats.close_requested);
        assert!(stats.close_approved);
        assert_eq!(host.exit_requests, 1);
        assert_eq!(host.close_requests, 1);
        assert_eq!(host.cleanup_commands, ["cleanup"]);
    }

    #[test]
    fn forced_close_does_not_consume_host_exit_request() {
        let mut window = CloseTestWindow { forced_close: true };
        let mut tree = cleanup_tree();
        let mut host = CloseTestHost {
            exit_pending: true,
            approve: true,
            ..CloseTestHost::default()
        };

        let stats = frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("forced close frame");

        assert!(stats.forced_close);
        assert!(!stats.close_requested);
        assert!(!stats.close_approved);
        assert!(!stats.had_work);
        assert_eq!(host.exit_requests, 0);
        assert_eq!(host.close_requests, 0);
        assert_eq!(host.cleanup_commands, ["cleanup"]);
    }
}

#[cfg(all(test, feature = "desktop-debug", not(target_arch = "wasm32")))]
mod inspector_frame_tests {
    use super::inspector_frame_from;
    use crate::inspector::{TimelineAction, TimelineStages};
    use crate::render_stats::{BackendKind, RenderStats, Stage, StageId};
    use std::time::Duration;
    use y901_ui::{Flex, Json, UiEvent, UiTree};

    #[test]
    fn inspector_frame_carries_one_frames_stage_states_and_action_summary() {
        let mut stats = RenderStats::new(42, BackendKind::D3d11);
        stats
            .stages
            .set(StageId::EventDispatch, Duration::from_micros(111));
        stats.stages.set(StageId::Layout, Duration::from_micros(22));
        stats
            .stages
            .set(StageId::CommandGen, Duration::from_micros(33));
        stats
            .stages
            .set(StageId::PresentBlocking, Duration::from_micros(44));
        stats
            .stages
            .set(StageId::TotalFrame, Duration::from_micros(222));
        let action = TimelineAction {
            sequence: 3,
            category: "action",
            action_name: Some("save".to_string()),
            focus_changed: false,
            command_count: 1,
        };

        let frame = inspector_frame_from(
            42,
            222,
            Some("d3d11".to_string()),
            true,
            true,
            true,
            Some(&stats),
            vec![action.clone()],
        );
        assert_eq!(frame.frame_id, 42);
        assert_eq!(frame.elapsed_us, 222);
        assert_eq!(frame.backend.as_deref(), Some("d3d11"));
        assert!(frame.had_work && frame.need_layout && frame.presented);
        assert!(matches!(frame.stages.event, Stage::Measured(_)));
        assert!(matches!(frame.stages.layout, Stage::Measured(_)));
        assert!(matches!(frame.stages.command, Stage::Measured(_)));
        assert!(matches!(frame.stages.present, Stage::Measured(_)));
        assert!(matches!(frame.stages.total, Stage::Measured(_)));
        assert_eq!(frame.actions, vec![action]);

        let unavailable = TimelineStages::from_render_stats(None);
        assert!(matches!(unavailable.event, Stage::Unavailable(_)));
        assert!(!unavailable.event.is_measured());
    }

    #[test]
    fn action_trace_summary_is_limited_redacted_and_read_only() {
        let mut tree = UiTree::new(Box::new(Flex::column("main")));
        tree.debug_set_trace_enabled(true);
        for index in 0..4 {
            let args = Json::obj().set("secretArg", format!("TRACE_SECRET_{index}"));
            let _ = tree.dispatch_to(
                "main",
                &UiEvent::Action {
                    name: format!("act-{index}"),
                    args,
                },
            );
        }
        let all = tree.debug_trace_summary(10);
        assert!(all.enabled);
        assert_eq!(all.entry_count, 4);
        assert_eq!(all.entries.len(), 4);
        assert_eq!(all.entries[0].action_name.as_deref(), Some("act-0"));
        assert_eq!(all.entries[3].action_name.as_deref(), Some("act-3"));
        assert!(tree.debug_trace_enabled(), "读取摘要不得改变 trace 状态");

        let limited = tree.debug_trace_summary(2);
        assert_eq!(limited.entries.len(), 2);
        assert_eq!(limited.entries[0].sequence, 3);
        assert_eq!(limited.entries[1].sequence, 4);
        let debug = format!("{limited:?}");
        assert!(!debug.contains("TRACE_SECRET_"), "摘要不得携带动作 args");

        let disabled = UiTree::new(Box::new(Flex::column("main")));
        let summary = disabled.debug_trace_summary(4);
        assert!(!summary.enabled);
        assert_eq!(summary.capacity, 0);
        assert!(summary.entries.is_empty());
    }
}

#[cfg(all(test, feature = "desktop-debug", not(target_arch = "wasm32")))]
mod effective_stats_tests {
    use super::{apply_effective_action_trace, apply_effective_render_stats};
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::RawEvent;
    use y901_ui::theme::Theme;
    use y901_ui::UiTree;

    #[derive(Default)]
    struct StatsWindow {
        forced_calls: Vec<bool>,
    }

    impl WindowBackend for StatsWindow {
        fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
            None
        }

        fn viewport(&self) -> (u32, u32) {
            (1, 1)
        }

        fn relayout(&mut self, _tree: &mut UiTree) {}

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }

        fn set_forced_render_stats(&mut self, enabled: bool) -> bool {
            self.forced_calls.push(enabled);
            true
        }
    }

    #[test]
    fn inspector_open_forces_stats_without_clobbering_probe_state() {
        let mut window = StatsWindow::default();
        let mut applied = Some(false);

        apply_effective_render_stats(&mut window, false, false, &mut applied);
        apply_effective_render_stats(&mut window, false, false, &mut applied);
        assert!(window.forced_calls.is_empty());

        apply_effective_render_stats(&mut window, false, true, &mut applied);
        apply_effective_render_stats(&mut window, false, true, &mut applied);
        assert_eq!(window.forced_calls, vec![true]);

        // probe 在 Inspector 打开期间改成 true，不重复下发；关闭后仍保留 probe 的 true。
        apply_effective_render_stats(&mut window, true, true, &mut applied);
        apply_effective_render_stats(&mut window, true, false, &mut applied);
        assert_eq!(window.forced_calls, vec![true]);

        // 只有 probe 也关闭时，有效值才回到 false。
        apply_effective_render_stats(&mut window, false, false, &mut applied);
        assert_eq!(window.forced_calls, vec![true, false]);
    }

    #[test]
    fn inspector_open_forces_action_trace_without_clobbering_probe_state() {
        let mut tree = UiTree::new(Box::new(y901_ui::Flex::column("root")));
        let mut applied = None;

        apply_effective_action_trace(&mut tree, false, false, false, &mut applied);
        assert!(!tree.debug_trace_enabled());

        apply_effective_action_trace(&mut tree, false, false, true, &mut applied);
        assert!(tree.debug_trace_enabled());

        apply_effective_action_trace(&mut tree, false, true, true, &mut applied);
        assert!(tree.debug_trace_enabled());

        apply_effective_action_trace(&mut tree, false, true, false, &mut applied);
        assert!(
            tree.debug_trace_enabled(),
            "Inspector 关闭不得覆盖 probe 的 trace 开关"
        );

        apply_effective_action_trace(&mut tree, false, false, false, &mut applied);
        assert!(!tree.debug_trace_enabled());
    }

    #[test]
    fn pre_enabled_external_trace_survives_runtime_ownership() {
        let mut tree = UiTree::new(Box::new(y901_ui::Flex::column("root")));
        tree.debug_set_trace_enabled(true);
        let base = tree.debug_trace_enabled();
        let mut applied = None;

        apply_effective_action_trace(&mut tree, base, false, false, &mut applied);
        assert!(tree.debug_trace_enabled());

        apply_effective_action_trace(&mut tree, base, false, true, &mut applied);
        apply_effective_action_trace(&mut tree, base, false, false, &mut applied);
        assert!(
            tree.debug_trace_enabled(),
            "runtime 关闭 Inspector 后必须恢复外部预先开启的 trace"
        );
    }

    #[test]
    fn lifecycle_events_reach_host_and_shutdown_runs_on_termination() {
        use super::frame_step;
        use crate::window::{RenderOutcome, WindowBackend};
        use crate::{EventResult, Host, LifecycleEvent, RawEvent};
        use std::time::Duration;
        use y901_ui::theme::Theme;
        use y901_ui::{Command, Flex, UiTree};

        struct LifecycleWindow;

        impl WindowBackend for LifecycleWindow {
            fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
                None
            }

            fn viewport(&self) -> (u32, u32) {
                (100, 100)
            }

            fn relayout(&mut self, _tree: &mut UiTree) {}

            fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
                Ok(RenderOutcome::Skipped)
            }

            fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
                Ok(())
            }
        }

        #[derive(Default)]
        struct LifecycleHost {
            events: Vec<LifecycleEvent>,
            shutdowns: usize,
        }

        impl Host for LifecycleHost {
            fn idle(&mut self, _tree: &mut UiTree) {}

            fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
                false
            }

            fn event(&mut self, _tree: &mut UiTree, _ev: &y901_ui::UiEvent) -> EventResult {
                EventResult::Ignored
            }

            fn on_lifecycle(&mut self, _tree: &mut UiTree, event: LifecycleEvent) {
                self.events.push(event);
            }

            fn on_shutdown(&mut self, _tree: &mut UiTree) {
                self.shutdowns += 1;
            }
        }

        let mut window = LifecycleWindow;
        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        let mut host = LifecycleHost::default();

        frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[
                RawEvent::Lifecycle {
                    event: LifecycleEvent::Deactivated,
                },
                RawEvent::Lifecycle {
                    event: LifecycleEvent::Suspended,
                },
            ],
            Duration::ZERO,
        )
        .expect("lifecycle frame");
        assert_eq!(
            host.events,
            [LifecycleEvent::Deactivated, LifecycleEvent::Suspended]
        );
        assert_eq!(host.shutdowns, 0, "普通生命周期事件不得触发关闭");

        frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[RawEvent::Close],
            Duration::ZERO,
        )
        .expect("close frame");
        assert_eq!(
            host.shutdowns, 1,
            "批准关闭后必须调用一次 Host::on_shutdown"
        );
    }
}

#[cfg(test)]
mod window_event_tests {
    use super::frame_step;
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::{EventResult, Host, RawEvent, WindowEvent, WindowState};
    use std::time::Duration;
    use y901_ui::theme::Theme;
    use y901_ui::{Command, Flex, UiTree};

    struct ProbeWindow;

    impl WindowBackend for ProbeWindow {
        fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
            None
        }

        fn viewport(&self) -> (u32, u32) {
            (100, 100)
        }

        fn relayout(&mut self, _tree: &mut UiTree) {}

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct ProbeHost {
        window_events: Vec<WindowEvent>,
        dispatched: usize,
    }

    impl Host for ProbeHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }

        fn event(&mut self, _tree: &mut UiTree, _ev: &y901_ui::UiEvent) -> EventResult {
            self.dispatched += 1;
            EventResult::Ignored
        }

        fn on_window_event(&mut self, _tree: &mut UiTree, event: WindowEvent) {
            self.window_events.push(event);
        }
    }

    #[test]
    fn window_events_reach_host_without_entering_widget_dispatch() {
        let mut window = ProbeWindow;
        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        let mut host = ProbeHost::default();
        let events = [
            RawEvent::Window {
                event: WindowEvent::Moved { x: 12, y: 34 },
            },
            RawEvent::Window {
                event: WindowEvent::StateChanged(WindowState::Maximized),
            },
            RawEvent::Window {
                event: WindowEvent::DisplayChanged,
            },
            RawEvent::Window {
                event: WindowEvent::ScaleChanged(1.5),
            },
        ];

        frame_step(&mut window, &mut tree, &mut host, &events, Duration::ZERO)
            .expect("window event frame");

        assert_eq!(
            host.window_events,
            vec![
                WindowEvent::Moved { x: 12, y: 34 },
                WindowEvent::StateChanged(WindowState::Maximized),
                WindowEvent::DisplayChanged,
                WindowEvent::ScaleChanged(1.5),
            ],
            "窗口事件必须按顺序原样交给 Host::on_window_event"
        );
        assert_eq!(host.dispatched, 0, "窗口事件不得进入控件命中/冒泡模型");
    }

    #[test]
    fn automatic_system_theme_update_is_applied_once_and_notifies_host() {
        use super::frame_step;
        use crate::window::{RenderOutcome, WindowBackend};
        use crate::{Host, RawEvent};
        use std::time::Duration;
        use y901_ui::theme::Theme;
        use y901_ui::{Command, Flex, UiTree};

        struct ThemeWindow {
            pending: Option<Theme>,
            applied: Vec<Theme>,
            taken: usize,
            system_follow_suppressed: bool,
        }

        impl WindowBackend for ThemeWindow {
            fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
                Some(Vec::new())
            }

            fn viewport(&self) -> (u32, u32) {
                (320, 200)
            }

            fn relayout(&mut self, _tree: &mut UiTree) {}

            fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
                Ok(RenderOutcome::Skipped)
            }

            fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
                self.applied.push(theme);
                Ok(())
            }

            fn take_system_theme_update(&mut self) -> Option<Theme> {
                self.taken += 1;
                let pending = self.pending.take();
                if self.system_follow_suppressed {
                    None
                } else {
                    pending
                }
            }

            fn suppress_system_theme_updates(&mut self) {
                self.system_follow_suppressed = true;
            }
        }

        #[derive(Default)]
        struct ThemeHost {
            requested: Option<Theme>,
            system_updates: Vec<Theme>,
        }

        impl Host for ThemeHost {
            fn idle(&mut self, _tree: &mut UiTree) {}

            fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
                false
            }

            fn take_theme_request(&mut self) -> Option<Theme> {
                self.requested.take()
            }

            fn on_system_theme_changed(&mut self, theme: Theme) {
                self.system_updates.push(theme);
            }
        }

        let mut window = ThemeWindow {
            pending: Some(Theme::LIGHT),
            applied: Vec::new(),
            taken: 0,
            system_follow_suppressed: false,
        };
        let mut tree = UiTree::new(Box::new(Flex::column("theme-root")));
        let mut host = ThemeHost::default();

        frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("system theme frame");

        assert_eq!(window.taken, 1, "每帧恰好查询一次系统主题更新");
        assert_eq!(
            window.applied,
            vec![Theme::LIGHT],
            "自动更新必须通过 WindowBackend::set_theme 应用"
        );
        assert_eq!(
            host.system_updates,
            vec![Theme::LIGHT],
            "成功应用后必须通知 Host::on_system_theme_changed"
        );
        assert!(tree.dirty().is_full(), "主题变化必须使整树失效");

        // 应用显式请求与自动更新同帧时，显式请求优先；自动更新仍要取走，
        // 防止下一帧反过来覆盖用户刚设置的主题。
        window.pending = Some(Theme::LIGHT);
        host.requested = Some(Theme::DARK);
        frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("explicit theme precedence frame");

        assert_eq!(window.taken, 2);
        assert_eq!(
            window.applied,
            vec![Theme::LIGHT, Theme::DARK],
            "同帧冲突时应用显式请求优先"
        );
        assert_eq!(
            host.system_updates,
            vec![Theme::LIGHT],
            "被显式请求覆盖的自动更新不得冒充已通知"
        );

        // 显式主题成功后的下一帧，即使后端又观察到系统主题变化，也不得
        // 覆盖应用选择；更新仍被取走但不再调用 set_theme / 宿主回调。
        window.pending = Some(Theme::LIGHT);
        frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("suppressed system theme frame");
        assert_eq!(window.taken, 3);
        assert_eq!(window.applied, vec![Theme::LIGHT, Theme::DARK]);
        assert_eq!(host.system_updates, vec![Theme::LIGHT]);
        assert!(window.system_follow_suppressed);
    }

    #[test]
    fn explicit_theme_request_is_applied_before_layout_in_the_same_frame() {
        use super::frame_step;
        use crate::window::{RenderOutcome, WindowBackend};
        use crate::{Host, RawEvent};
        use std::time::Duration;
        use y901_ui::layout::LayoutCache;
        use y901_ui::theme::{Theme, ThemeTokens};
        use y901_ui::{
            Align, Command, Constraints, EventCtx, EventResult, Flex, Rect, RenderCtx, Semantics,
            Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
        };

        struct ThemeSizedWidget {
            id: &'static str,
            rect: Rect,
        }

        impl ThemeSizedWidget {
            fn new(id: &'static str) -> Self {
                Self {
                    id,
                    rect: Rect::ZERO,
                }
            }
        }

        impl Widget for ThemeSizedWidget {
            fn id(&self) -> &str {
                self.id
            }

            fn measure(
                &mut self,
                metrics: &dyn TextMetrics,
                constraints: Constraints,
                _cache: &mut LayoutCache,
            ) -> Size {
                let tokens = metrics.theme_tokens();
                constraints.constrain(Size::new(tokens.spacing.md, tokens.control.height))
            }

            fn arrange(
                &mut self,
                rect: Rect,
                _metrics: &dyn TextMetrics,
                _cache: &mut LayoutCache,
            ) {
                self.rect = rect;
            }

            fn rect(&self) -> Rect {
                self.rect
            }

            fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
                EventResult::Ignored
            }

            fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

            fn semantics(&self) -> Semantics {
                Semantics::default()
            }
        }

        struct ThemeLayoutWindow {
            theme: Theme,
            relayouts: usize,
            relayout_rect: Option<Rect>,
            rendered_rect: Option<Rect>,
        }

        impl TextMetrics for ThemeLayoutWindow {
            fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
                Size::new(8.0, 16.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }

            fn theme_tokens(&self) -> ThemeTokens {
                *self.theme.tokens()
            }
        }

        impl WindowBackend for ThemeLayoutWindow {
            fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
                Some(Vec::new())
            }

            fn viewport(&self) -> (u32, u32) {
                (200, 100)
            }

            fn relayout(&mut self, tree: &mut UiTree) {
                self.relayouts += 1;
                tree.layout(Size::new(200.0, 100.0), &*self);
                self.relayout_rect = tree.rect_of("theme-sized");
            }

            fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
                self.rendered_rect = tree.rect_of("theme-sized");
                Ok(RenderOutcome::Skipped)
            }

            fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
                self.theme = theme;
                Ok(())
            }
        }

        #[derive(Default)]
        struct ThemeRequestHost {
            requested: Option<Theme>,
        }

        impl Host for ThemeRequestHost {
            fn idle(&mut self, _tree: &mut UiTree) {}

            fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
                false
            }

            fn take_theme_request(&mut self) -> Option<Theme> {
                self.requested.take()
            }
        }

        let mut window = ThemeLayoutWindow {
            theme: Theme::DARK,
            relayouts: 0,
            relayout_rect: None,
            rendered_rect: None,
        };
        let mut tree = UiTree::new(Box::new(
            Flex::column("theme-root")
                .align(Align::Start)
                .push(Box::new(ThemeSizedWidget::new("theme-sized"))),
        ));
        tree.layout(Size::new(200.0, 100.0), &window);
        assert_eq!(
            tree.rect_of("theme-sized").map(|rect| rect.size()),
            Some(Size::new(
                Theme::DARK.tokens().spacing.md,
                Theme::DARK.tokens().control.height
            ))
        );

        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.md = 28.0;
        tokens.control.height = 52.0;
        let custom = Theme::DARK.with_tokens(tokens);
        let mut host = ThemeRequestHost {
            requested: Some(custom),
        };

        let frame = frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
            .expect("theme layout frame");

        assert!(frame.need_layout, "主题切换必须在同帧请求重排");
        assert_eq!(window.theme, custom);
        assert_eq!(window.relayouts, 1, "同帧必须先切主题再重排一次");
        assert_eq!(
            window.relayout_rect.map(|rect| rect.size()),
            Some(Size::new(28.0, 52.0)),
            "relayout 必须读取新主题令牌"
        );
        assert_eq!(
            window.rendered_rect.map(|rect| rect.size()),
            Some(Size::new(28.0, 52.0)),
            "同帧渲染必须使用新主题下的布局"
        );
        assert_eq!(
            tree.rect_of("theme-sized").map(|rect| rect.size()),
            Some(Size::new(28.0, 52.0))
        );
    }
}

#[cfg(test)]
mod event_routing_tests {
    use super::{frame_step, FrameStats};
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::{EventResult, Host, RawEvent};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::Theme;
    use y901_ui::{
        Command, Constraints, EventCtx, Key, Modifiers, Rect, RenderCtx, Semantics, Size,
        TextMetrics, UiEvent, UiTree, Widget,
    };

    struct RoutingWindow {
        relayouts: usize,
    }

    impl WindowBackend for RoutingWindow {
        fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
            None
        }

        fn viewport(&self) -> (u32, u32) {
            (100, 100)
        }

        fn relayout(&mut self, _tree: &mut UiTree) {
            self.relayouts += 1;
        }

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }
    }

    struct RoutingHost {
        result: EventResult,
        seen: Vec<UiEvent>,
    }

    impl Host for RoutingHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }

        fn event(&mut self, _tree: &mut UiTree, ev: &UiEvent) -> EventResult {
            self.seen.push(ev.clone());
            self.result
        }
    }

    #[derive(Clone, Copy, Default)]
    struct WidgetProbeState {
        seen: usize,
        relayout: bool,
    }

    struct KeyProbe {
        state: Rc<RefCell<WidgetProbeState>>,
    }

    impl Widget for KeyProbe {
        fn id(&self) -> &str {
            "event-routing-probe"
        }

        fn focusable(&self) -> bool {
            true
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(100.0, 100.0))
        }

        fn arrange(&mut self, _rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {}

        fn rect(&self) -> Rect {
            Rect::new(0.0, 0.0, 100.0, 100.0)
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::Key { .. }) {
                let mut state = self.state.borrow_mut();
                state.seen += 1;
                if state.relayout {
                    return EventResult::Relayout;
                }
            }
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn key_down() -> RawEvent {
        RawEvent::KeyDown {
            key: Key::Char('a'),
            mods: Modifiers::default(),
            repeat: false,
        }
    }

    fn run_frame(
        host_result: EventResult,
        widget_relayout: bool,
    ) -> (
        FrameStats,
        RoutingWindow,
        RoutingHost,
        Rc<RefCell<WidgetProbeState>>,
    ) {
        let state = Rc::new(RefCell::new(WidgetProbeState {
            seen: 0,
            relayout: widget_relayout,
        }));
        let mut window = RoutingWindow { relayouts: 0 };
        let mut tree = UiTree::new(Box::new(KeyProbe {
            state: Rc::clone(&state),
        }));
        tree.set_focus(Some("event-routing-probe".into()))
            .expect("probe focus");
        let mut host = RoutingHost {
            result: host_result,
            seen: Vec::new(),
        };

        let frame = frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[key_down()],
            Duration::ZERO,
        )
        .expect("routing frame");
        (frame, window, host, state)
    }

    #[test]
    fn host_handled_event_still_reaches_widget_tree() {
        let (frame, window, host, state) = run_frame(EventResult::Handled, false);

        assert_eq!(host.seen.len(), 1, "Host 必须观察事件");
        assert!(matches!(host.seen[0], UiEvent::Key { .. }));
        assert_eq!(state.borrow().seen, 1, "Host 返回 Handled 不得吞掉控件事件");
        assert!(!frame.need_layout, "两侧都未请求重排");
        assert_eq!(window.relayouts, 0, "未请求重排时不得调用后端重排");
    }

    #[test]
    fn host_relayout_and_widget_dispatch_are_merged() {
        let (frame, window, host, state) = run_frame(EventResult::Relayout, false);

        assert_eq!(host.seen.len(), 1);
        assert_eq!(state.borrow().seen, 1, "Host 请求重排后控件仍须收到事件");
        assert!(frame.need_layout, "Host 的 Relayout 必须进入本帧布局判定");
        assert_eq!(window.relayouts, 1, "Host 请求 Relayout 时必须调用后端重排");
    }

    #[test]
    fn widget_relayout_is_observed_even_when_host_handles_event() {
        let (frame, window, host, state) = run_frame(EventResult::Handled, true);

        assert_eq!(host.seen.len(), 1);
        assert_eq!(state.borrow().seen, 1);
        assert!(frame.need_layout, "控件返回 Relayout 必须合并进本帧结果");
        assert_eq!(window.relayouts, 1, "控件请求 Relayout 时必须调用后端重排");
    }
}

#[cfg(test)]
mod lifecycle_pointer_tests {
    use super::frame_step;
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::{EventResult, Host, LifecycleEvent, RawEvent};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::Theme;
    use y901_ui::{
        Command, Constraints, EventCtx, Modifiers, MouseButton, Rect, RenderCtx, Semantics, Size,
        TextMetrics, UiEvent, UiTree, Widget,
    };

    struct CaptureWindow;

    impl WindowBackend for CaptureWindow {
        fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
            None
        }

        fn viewport(&self) -> (u32, u32) {
            (100, 100)
        }

        fn relayout(&mut self, _tree: &mut UiTree) {}

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }
    }

    struct CaptureHost;

    impl Host for CaptureHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }

        fn event(&mut self, _tree: &mut UiTree, _ev: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
    }

    struct CaptureMetrics;

    impl TextMetrics for CaptureMetrics {
        fn measure_text(&self, text: &str, _style: &y901_ui::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &y901_ui::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct CaptureProbe {
        rect: Rect,
        lost: Rc<Cell<usize>>,
        moves: Rc<Cell<usize>>,
    }

    impl Widget for CaptureProbe {
        fn id(&self) -> &str {
            "lifecycle-capture-probe"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(100.0, 100.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            match event {
                UiEvent::MouseMove { pos } if self.rect.contains(*pos) => {
                    self.moves.set(self.moves.get() + 1);
                    EventResult::Handled
                }
                UiEvent::MouseDown { pos, .. } if self.rect.contains(*pos) => {
                    ctx.set_pointer_capture(self.id().to_string());
                    EventResult::Handled
                }
                _ => EventResult::Ignored,
            }
        }

        fn pointer_capture_lost(&mut self) {
            self.lost.set(self.lost.get() + 1);
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn assert_lifecycle_cancels_capture(event: LifecycleEvent) {
        let lost = Rc::new(Cell::new(0));
        let moves = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(CaptureProbe {
            rect: Rect::ZERO,
            lost: Rc::clone(&lost),
            moves: Rc::clone(&moves),
        }));
        tree.layout(Size::new(100.0, 100.0), &CaptureMetrics);

        let mut window = CaptureWindow;
        let mut host = CaptureHost;
        let frame = frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[
                RawEvent::MouseMove { x: 10.0, y: 10.0 },
                RawEvent::MouseDown {
                    x: 10.0,
                    y: 10.0,
                    button: MouseButton::Left,
                    mods: Modifiers::default(),
                },
            ],
            Duration::ZERO,
        )
        .expect("pointer-down frame");
        assert!(frame.had_work);
        assert_eq!(moves.get(), 1, "按下前应先完成一次有效命中");
        assert_eq!(tree.hovered(), Some("lifecycle-capture-probe"));
        assert_eq!(lost.get(), 0, "有效捕获不得在生命周期事件前丢失");

        let frame = frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[RawEvent::Lifecycle { event }, RawEvent::Lifecycle { event }],
            Duration::ZERO,
        )
        .expect("lifecycle frame");
        assert!(frame.had_work);
        assert_eq!(lost.get(), 1, "生命周期取消捕获必须回调控件恰好一次");
        assert_eq!(tree.hovered(), None, "捕获丢失后不得残留 hover");

        frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[RawEvent::Lifecycle { event }],
            Duration::ZERO,
        )
        .expect("repeated lifecycle frame");
        assert_eq!(lost.get(), 1, "后续重复生命周期事件必须幂等");
        assert_eq!(moves.get(), 1, "生命周期事件不得合成指针移动");
    }

    #[test]
    fn deactivation_cancels_active_pointer_capture() {
        assert_lifecycle_cancels_capture(LifecycleEvent::Deactivated);
    }

    #[test]
    fn suspension_cancels_active_pointer_capture() {
        assert_lifecycle_cancels_capture(LifecycleEvent::Suspended);
    }
}

#[cfg(test)]
mod tick_fast_path_tests {
    use super::run_loop;
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::{EventResult, Host, RawEvent};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::Theme;
    use y901_ui::{
        Command, Constraints, EventCtx, Rect, RenderCtx, Semantics, Size, TextMetrics, UiEvent,
        UiTree, Widget,
    };

    struct Metrics;

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &y901_ui::TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &y901_ui::TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct TickRelayoutWidget {
        rect: Rect,
        ticks: usize,
        wants_tick: bool,
    }

    impl Widget for TickRelayoutWidget {
        fn id(&self) -> &str {
            "tick-relayout"
        }

        fn wants_tick(&self) -> bool {
            self.wants_tick
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(40.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if !matches!(event, UiEvent::Tick) {
                return EventResult::Ignored;
            }
            self.ticks += 1;
            if self.ticks == 1 {
                // 预置 Tick 只建立订阅，模拟组件仍需要下一帧心跳。
                EventResult::Redraw
            } else {
                // 运行循环内的下一次 Tick 取消订阅并请求重排。
                self.wants_tick = false;
                EventResult::Relayout
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct RecordingWindow {
        waits: Rc<RefCell<Vec<u32>>>,
        calls: usize,
    }

    impl WindowBackend for RecordingWindow {
        fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
            self.waits.borrow_mut().push(wait_ms);
            self.calls += 1;
            if self.calls == 1 {
                // 确保首轮空闲等待后 Tick 已到期。
                std::thread::sleep(Duration::from_millis(25));
                Some(Vec::new())
            } else {
                None
            }
        }

        fn viewport(&self) -> (u32, u32) {
            (200, 100)
        }

        fn relayout(&mut self, tree: &mut UiTree) {
            tree.layout(Size::new(200.0, 100.0), &Metrics);
        }

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }
    }

    struct NoopHost;

    impl Host for NoopHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    #[test]
    fn tick_relayout_keeps_next_wait_in_busy_budget_after_unsubscribe() {
        let waits = Rc::new(RefCell::new(Vec::new()));
        let mut window = RecordingWindow {
            waits: Rc::clone(&waits),
            calls: 0,
        };
        let mut tree = UiTree::new(Box::new(TickRelayoutWidget {
            rect: Rect::ZERO,
            ticks: 0,
            wants_tick: true,
        }));
        tree.layout(Size::new(200.0, 100.0), &Metrics);
        let _ = tree.dispatch(&UiEvent::Tick);
        assert_eq!(tree.tick_subscribers(), 1, "前置：预置 Tick 应建立订阅");
        let mut host = NoopHost;

        run_loop(&mut window, &mut tree, &mut host).expect("run loop");

        let waits = waits.borrow();
        assert_eq!(waits.len(), 2, "两次 wait_events：一次到期 Tick，一次终止");
        assert!(
            waits[1] <= 16,
            "Tick 取消订阅并返回 Relayout 后，下一次等待仍应走忙档预算（<=16ms），实际 {0}ms",
            waits[1]
        );
        assert!(
            tree.take_layout_request(),
            "Tick 返回的 Relayout 必须保留为树级重排请求"
        );
    }
}

#[cfg(test)]
mod abort_close_tests {
    use super::run_loop_with_session;
    use crate::session::{WindowControlAction, WindowControlSource};
    use crate::window::{RenderOutcome, WindowBackend};
    use crate::{Host, RawEvent};
    use std::collections::VecDeque;
    use y901_ui::theme::Theme;
    use y901_ui::{Command, Flex, UiTree};

    struct NeverWaitWindow;

    impl WindowBackend for NeverWaitWindow {
        fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
            panic!("Abort 必须在进入事件等待前结束会话");
        }

        fn viewport(&self) -> (u32, u32) {
            (100, 100)
        }

        fn relayout(&mut self, _tree: &mut UiTree) {}

        fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
            Ok(RenderOutcome::Skipped)
        }

        fn set_theme(&mut self, _theme: Theme) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct CountingHost {
        close_requests: usize,
    }

    impl Host for CountingHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }

        fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
            self.close_requests += 1;
            true
        }
    }

    struct AbortSource {
        actions: VecDeque<WindowControlAction>,
        close_failures: Vec<String>,
    }

    impl WindowControlSource for AbortSource {
        fn poll_control(&mut self) -> Option<WindowControlAction> {
            self.actions.pop_front()
        }

        fn record_close_failure(&mut self, error: String) {
            self.close_failures.push(error);
        }
    }

    #[test]
    fn abort_preempts_queued_close_and_reports_it_once_without_host_veto() {
        let mut window = NeverWaitWindow;
        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        let mut host = CountingHost::default();
        let mut source = AbortSource {
            actions: VecDeque::from([WindowControlAction::Close, WindowControlAction::Abort]),
            close_failures: Vec::new(),
        };

        run_loop_with_session(&mut window, &mut tree, &mut host, &mut source)
            .expect("Abort 应正常结束会话循环");

        assert_eq!(host.close_requests, 0, "Abort 不得冒充平台关闭请求");
        assert_eq!(
            source.close_failures.len(),
            1,
            "同批被 Abort 抢占的 Close 必须恰好回报一次失败"
        );
        assert!(
            source.close_failures[0].contains("中止"),
            "CloseFailed 必须说明中止原因：{:?}",
            source.close_failures
        );
    }
}
