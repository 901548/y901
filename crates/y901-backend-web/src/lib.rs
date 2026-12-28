//! Y901 浏览器（wasm32）后端。
//!
//! 设计见 `docs/WASM.md`。**不依赖 `web-sys`**：需要的外部符号手写在 [`bindings`]，
//! 避免 `web-sys` 的编译时间膨胀（决策 D6）。
//!
//! 阶段：**S1-b 已完成基础闭环**——手写绑定、`Present` 上屏、`WasmWindow`、
//! `WasmRuntime::run` + rAF 循环与 `create_runtime()` 的 wasm 分支均已接通。
//! 浏览器真实设备/读屏器验收与平台限制见 `docs/WASM.md` 与 `docs/PLATFORMS.md`。

#![deny(missing_docs)]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use y901_render::soft::SoftBackend;
use y901_runtime::profile::{FrameMeta, FrameProfile};
use y901_runtime::render_stats::{self, BackendKind, RenderStats, StageId};
use y901_runtime::runtime::frame_step_with_stats;
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{Host, LifecycleEvent, RawEvent, WindowEvent};
use y901_ui::tree::TabRoute;
use y901_ui::{
    Composition, DroppedFile, FocusError, Json, Key, Modifiers, PointerId, PointerKind, Pos,
    Semantics, Size, UiEvent, UiTree,
};

thread_local! {
    /// 每个浏览器 runtime 的 IME/ARIA 节点所有权序号。
    ///
    /// wasm 单线程，实例 id 相同但属于不同 runtime（热重启、失败安装后重试）时，
    /// 仅靠 DOM id 无法区分旧监听器与新实例。所有权标记必须逐实例变化。
    static NODE_OWNER_SEQ: Cell<u64> = const { Cell::new(1) };
}

const NODE_OWNER_ATTR: &str = "data-y901-ime-owner";

/// 浏览器端字体引擎的**逻辑**基准字号（未乘 DPR）。
///
/// 引擎创建时必须传入物理字号（`logical × dpr`）；DPR 变化时也要用同一个逻辑
/// 基准重新物理化，否则跨屏拖动或浏览器缩放后字号会停在旧 DPR。
const WASM_BASE_FONT_SIZE_PX: f32 = 16.0;

fn next_node_owner_token(instance_id: &str) -> String {
    let seq = NODE_OWNER_SEQ.with(|next| {
        let value = next.get();
        next.set(value.wrapping_add(1));
        value
    });
    let scope = if instance_id.is_empty() {
        "default"
    } else {
        instance_id
    };
    format!("y901-{scope}-{seq}")
}

#[cfg(feature = "a11y")]
/// 隐藏 DOM 的 ARIA 镜像（feature `a11y`）。
pub mod aria;
pub mod bindings;
#[cfg(feature = "web-editable-mirror")]
mod editable_mirror;
pub mod font_engine;
pub mod font_registry;
pub mod frame;
pub mod ime_binding;
pub mod input;
pub mod keys;
mod pointer_binding;
pub mod present;
pub mod web_clipboard;
#[cfg(feature = "webgl")]
pub mod webgl;

pub use bindings::HtmlCanvasElement;
pub use font_engine::WasmFontEngine;
pub use frame::{frame_step, FrameStats};
pub use input::{KeyInput, MouseInput, WheelInput};
pub use keys::{
    button_from_dom, char_from_dom, key_from_dom, mods_from_event, wheel_delta_from_dom,
};
pub use present::Present;
pub use web_clipboard::{get_text as clipboard_get_text, set_text as clipboard_set_text};

/// 把浏览器媒体查询结果映射为 [`y901_ui::theme::SystemTheme`]。
///
/// `dark` / `forced_colors` 为 `None` 表示查询不可用，按浅色、非高对比度处理。
pub fn system_theme_from_queries(
    dark: Option<bool>,
    forced_colors: Option<bool>,
) -> y901_ui::theme::SystemTheme {
    y901_ui::theme::SystemTheme {
        dark: dark.unwrap_or(false),
        high_contrast: forced_colors.unwrap_or(false),
    }
}

/// 查询当前浏览器的主题与强制色彩偏好。
///
/// 仅在 wasm32 浏览器中实际读取 `prefers-color-scheme` 与 `forced-colors`；
/// 其它目标或缺少 `window` 时退回浅色。
pub fn system_theme() -> y901_ui::theme::SystemTheme {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = bindings::global_window() {
            let dark = window
                .match_media("(prefers-color-scheme: dark)")
                .map(|query| query.matches());
            let forced_colors = window
                .match_media("(forced-colors: active)")
                .map(|query| query.matches());
            return system_theme_from_queries(dark, forced_colors);
        }
    }
    system_theme_from_queries(None, None)
}

/// 纯函数：把一次媒体查询快照映射成需要应用的主题更新。
///
/// 只有 `ThemeMode::System` 才跟随；与当前主题相同则返回 `None`，
/// 避免媒体查询回调重复触发整树重绘。
fn system_theme_update(
    mode: Option<y901_ui::theme::ThemeMode>,
    observed: y901_ui::theme::SystemTheme,
    current: y901_ui::theme::Theme,
) -> Option<y901_ui::theme::Theme> {
    if mode != Some(y901_ui::theme::ThemeMode::System) {
        return None;
    }
    let desired = y901_ui::theme::Theme::resolve(y901_ui::theme::ThemeMode::System, observed);
    (desired != current).then_some(desired)
}

/// 光标 CSS 是否需要重写：值相同、且优先级已经是 `important` 时跳过。
///
/// **为什么重要**：鼠标在同一个控件上移动时，`cursor_at` 的结果逐帧不变；
/// 每次移动都 `setProperty` 会让浏览器样式系统反复失效（实测 60 帧内有 25 次重复写）。
/// 这里只做判断，真正的读取/写入留在调用点（纯函数便于单测）。
fn cursor_needs_write(current: &str, priority: &str, target: &str) -> bool {
    current != target || priority != "important"
}

/// 把一次指针移动放进事件队列；连续移动只保留最新位置。
///
/// 浏览器可能在一帧内派发几十个 `pointermove`。框架每个事件都要做布局无关的
/// 光标命中与 `Host::on_event` 派发，排队全部移动只会让输入延迟落后于真实指针。
/// 只合并**队尾连续**的 `MouseMove`：若队列尾部已有按下/抬起/键盘事件，就保留
/// 新事件在它后面，绝不改变与按钮操作的相对顺序。
fn push_pointer_move(
    events: &Rc<RefCell<VecDeque<RawEvent>>>,
    pointer: PointerId,
    kind: PointerKind,
    x: f32,
    y: f32,
) {
    let mut queue = events.borrow_mut();
    if let Some(RawEvent::PointerMove {
        pointer: last_pointer,
        kind: last_kind,
        x: last_x,
        y: last_y,
    }) = queue.back_mut()
    {
        if *last_pointer == pointer && *last_kind == kind {
            *last_x = x;
            *last_y = y;
            return;
        }
    }
    queue.push_back(RawEvent::PointerMove {
        pointer,
        kind,
        x,
        y,
    });
}

/// Cancel every active DOM pointer and release its capture.
///
/// Capture loss events can fire synchronously while captures are released, so
/// the registry is cleared before any browser call and the event queue is not
/// borrowed until all releases have returned.
fn cancel_all_pointer_captures(
    pointer_state: &Rc<RefCell<pointer_binding::PointerBindingState>>,
    capture: &JsValue,
    events: &Rc<RefCell<VecDeque<RawEvent>>>,
) {
    let cancelled = pointer_state.borrow_mut().cancel_all();
    if cancelled.is_empty() {
        return;
    }
    let canvas: &bindings::HtmlCanvasElement = capture.unchecked_ref();
    for active in &cancelled {
        let _ = canvas.release_pointer_capture(active.dom_id);
    }
    let mut queue = events.borrow_mut();
    for active in cancelled {
        queue.push_back(RawEvent::PointerCancel {
            pointer: active.pointer,
            kind: active.kind,
            x: active.x,
            y: active.y,
        });
    }
}

/// 把一次滚轮事件放进队列；同一位置、同一修饰键的连续滚轮累加 delta。
///
/// 浏览器可以把一次物理滚动拆成多个 `wheel` 事件。排队全部事件会让每个
/// 组件都处理一遍相同的滚动布局；只合并**队尾连续**且位置/修饰键完全相同的
/// `Wheel`，不会跨按钮、键盘或换坐标的事件改变顺序。
fn push_wheel(
    events: &Rc<RefCell<VecDeque<RawEvent>>>,
    x: f32,
    y: f32,
    delta: f32,
    mods: Modifiers,
) {
    let mut queue = events.borrow_mut();
    if let Some(RawEvent::Wheel {
        x: last_x,
        y: last_y,
        delta: last_delta,
        mods: last_mods,
    }) = queue.back_mut()
    {
        if *last_x == x && *last_y == y && *last_mods == mods {
            *last_delta += delta;
            return;
        }
    }
    queue.push_back(RawEvent::Wheel { x, y, delta, mods });
}

/// Tab 真正离开 canvas 前，撤掉同一帧里尚未派发的 Tab 按键。
///
/// 浏览器一帧可能收到多次 keydown；前面的 Tab 已按 `Traverse` 入队，后面
/// 一次按投影到边界后决定 `Leave`。若不清队列，树会在焦点离开后又执行前面
/// 的遍历，把用户带回第一个控件。
fn remove_pending_tab_keydowns(events: &mut VecDeque<RawEvent>) {
    events.retain(|event| !matches!(event, RawEvent::KeyDown { key: Key::Tab, .. }));
}

/// 派发帧结束时清空 Tab 投影步数。
fn reset_pending_tab_steps(steps: &Cell<i32>) {
    steps.set(0);
}

/// 读取一次 Tab 的路由，并在 `Traverse` 时把本步投影计入 `pending`。
///
/// `pending` 是同一帧内已经同步判定、但尚未 dispatch 的净 Tab 步数。
/// 同一帧连续按 Tab 时，第二次必须基于这个投影值判断是否已到边界；否则
/// 树还停在旧焦点上，会把已到边界的那一次误判成还能继续遍历。
fn tab_consumed_and_advance_pending(
    tree: &UiTree,
    shift: bool,
    ctrl: bool,
    pending: &Cell<i32>,
) -> bool {
    match tree.tab_route(shift, ctrl, pending.get()) {
        TabRoute::Traverse => {
            let delta = if shift { -1 } else { 1 };
            pending.set(pending.get().saturating_add(delta));
            true
        }
        TabRoute::Widget => true,
        TabRoute::Leave => false,
    }
}

/// `set_focus(None)` 成功才允许浏览器从 canvas 继续顺序焦点。
///
/// `FocusError::Vetoed`（或其他失败）表示旧控件/焦点事务拒绝了焦点清空；
/// 此时必须保留 DOM 焦点并阻止 Tab 默认动作，否则会出现“框架仍说有焦点、
/// 浏览器已经把焦点移走”的分裂状态。
fn tab_exit_after_clear_focus(result: &Result<(), FocusError>) -> bool {
    result.is_ok()
}

/// 一个 Fullscreen 异步错误槽。
///
/// 多 canvas 页面里每个 `WasmState` 必须各持一个：浏览器 Promise 的拒绝回调
/// 是异步的，不能把错误写进全局槽，否则左实例的失败会出现在右实例的探针里。
type FullscreenErrorSlot = Rc<RefCell<Option<String>>>;

thread_local! {
    /// 兼容旧的无状态公开函数 [`set_fullscreen`] / [`fullscreen_status`]。
    ///
    /// 通过 `WasmState` / `WasmWindow` 调用时一律使用实例自己的槽；这个槽只服务
    /// 直接拿 canvas 调后端自由函数的旧调用方。
    static LEGACY_FULLSCREEN_ERROR: FullscreenErrorSlot =
        Rc::new(RefCell::new(None));
}

fn legacy_fullscreen_error_slot() -> FullscreenErrorSlot {
    LEGACY_FULLSCREEN_ERROR.with(Rc::clone)
}

fn record_fullscreen_error(slot: &FullscreenErrorSlot, message: String) {
    *slot.borrow_mut() = Some(message);
}

fn clear_fullscreen_error(slot: &FullscreenErrorSlot) {
    *slot.borrow_mut() = None;
}

fn fullscreen_error(slot: &FullscreenErrorSlot) -> Option<String> {
    slot.borrow().clone()
}

fn js_rejection_text(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

/// Fullscreen API 的可观察状态。
///
/// 这不是 `WindowBackend` 的正式契约，只供浏览器验收探针区分：
/// - 浏览器不支持（`supported=false`）；
/// - 已进入 canvas 全屏（`active=true`）；
/// - 请求已发出但异步失败（`error=Some(...)`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FullscreenStatus {
    /// 当前文档是否允许 Fullscreen API。
    pub supported: bool,
    /// 当前全屏元素是否就是 Y901 canvas。
    pub active: bool,
    /// 最近一次异步拒绝原因；`None` = 没有失败。
    pub error: Option<String>,
}

/// 读取 Fullscreen API 状态（只读，不触发浏览器行为）。
pub fn fullscreen_status(canvas: &HtmlCanvasElement) -> FullscreenStatus {
    fullscreen_status_with_slot(canvas, &legacy_fullscreen_error_slot())
}

fn fullscreen_status_with_slot(
    canvas: &HtmlCanvasElement,
    error_slot: &FullscreenErrorSlot,
) -> FullscreenStatus {
    let document = canvas.owner_document();
    let canvas_element: &bindings::Element = canvas.unchecked_ref();
    let active = document
        .fullscreen_element()
        .is_some_and(|element| element.is_same_node(canvas_element));
    FullscreenStatus {
        supported: document.fullscreen_enabled(),
        active,
        error: fullscreen_error(error_slot),
    }
}

/// 请求进入/退出 canvas 全屏。
///
/// **同步边界**：浏览器 API 返回 Promise，本函数只负责：
/// 1. 在调用前拦截“浏览器不支持”和“没有用户手势”这两种确定失败；
/// 2. 发起请求；
/// 3. 给 Promise 挂一次性的 `catch`，把异步拒绝写入 [`FullscreenStatus::error`]。
///
/// 因此返回 `Ok(())` 表示**请求已发出**，不表示 Promise 已经 resolve。
/// 需要确认最终状态时读 [`fullscreen_status`]。
pub fn set_fullscreen(canvas: &HtmlCanvasElement, on: bool) -> Result<(), String> {
    set_fullscreen_with_slot(canvas, on, &legacy_fullscreen_error_slot())
}

fn set_fullscreen_with_slot(
    canvas: &HtmlCanvasElement,
    on: bool,
    error_slot: &FullscreenErrorSlot,
) -> Result<(), String> {
    // 每次请求先清空旧拒绝；同步失败只通过 `Err` 返回，不混入旧的异步错误。
    clear_fullscreen_error(error_slot);
    let document = canvas.owner_document();
    if !document.fullscreen_enabled() {
        return Err(
            "当前浏览器/权限策略不允许 Fullscreen API（document.fullscreenEnabled=false）"
                .to_string(),
        );
    }

    let canvas_element: &bindings::Element = canvas.unchecked_ref();
    let already_active = document
        .fullscreen_element()
        .is_some_and(|element| element.is_same_node(canvas_element));
    if already_active == on {
        return Ok(());
    }

    if on && bindings::user_activation_is_active() == Some(false) {
        return Err(
            "进入全屏必须由用户手势触发（navigator.userActivation.isActive=false）".to_string(),
        );
    }

    let promise = if on {
        canvas.request_fullscreen()
    } else {
        document.exit_fullscreen()
    }
    .map_err(|error| {
        format!(
            "{} Fullscreen 调用同步失败：{}",
            if on { "进入" } else { "退出" },
            js_rejection_text(error)
        )
    })?;

    let action = if on {
        "requestFullscreen"
    } else {
        "exitFullscreen"
    };
    let error_slot = Rc::clone(error_slot);
    let on_rejected = Closure::<dyn FnMut(JsValue)>::once_into_js(move |error: JsValue| {
        record_fullscreen_error(
            &error_slot,
            format!("{action} 被浏览器拒绝：{}", js_rejection_text(error)),
        );
    });
    let _ = promise.catch(&on_rejected);
    Ok(())
}

impl WasmState {
    /// **彻底拆除这个 runtime**：取消帧、卸监听器、移除隐藏 input、释放树。
    ///
    /// 为何需要：单页里热重启 / 测试重载时，若不拆，
    /// ① 已排队的 rAF 会在 `Closure` 被 drop 后跑一次 → `closure invoked after dropped`；
    /// ② 监听器 Closure 不释放，旧 runtime 的回调继续往旧队列推事件；
    /// ③ 隐藏 `input` 每次都往 `body` 里多塞一个。
    ///
    /// 调用时机：由页面 / JS 侧显式调 `y901_dispose()`；runtime 在本帧
    /// `close_approved` 或 `forced_close` 后也会自动调用；也可在重新
    /// `y901_start()` 之前调一次。
    pub fn dispose(&mut self) {
        if self.disposed {
            return;
        }
        self.disposed = true;
        // 1) 取消尚未执行的 rAF，并丢掉存储的 Closure。
        if let Some(win) = bindings::global_window() {
            let h = self.raf_handle.replace(0);
            if h != 0 {
                win.cancel_animation_frame(h);
            }
        }
        if let Ok(mut slot) = self.raf.try_borrow_mut() {
            *slot = None;
        }
        // 2) 停止观察 canvas 尺寸，再释放回调闭包。
        self.resize_observer = None;
        // 3) 卸掉所有 DOM 监听器。`Listener::drop` 会先显式 removeEventListener，
        //    再释放 Closure；只 clear Vec 不足以保证浏览器删掉回调。
        self.listeners.clear();
        // MutationObserver 也可能在下方任何镜像属性清理时排队。先暂停，
        // 既避免把拆除过程记成外部篡改，也保证回调闭包不会晚于释放时机触发。
        #[cfg(feature = "a11y")]
        if let Some(mirror) = self.aria.as_ref() {
            mirror.pause_content_observer();
        }
        // 3b) 实验性可编辑镜像：先把镜像节点还原成普通语义节点，避免宿主
        //     继续把它当 contenteditable；节点本身由 ARIA 容器统一移除。
        #[cfg(feature = "web-editable-mirror")]
        if let Some(mirror) = self.ime_editable_last.take() {
            clear_editable_mirror_attrs(&mirror);
        }
        // 4) 把隐藏 input 从 DOM 移除，避免页面上积累。
        if let Some(input_js) = self.ime_input.take() {
            let el: &bindings::Element = input_js.unchecked_ref();
            el.remove();
        }
        if let Some(textarea_js) = self.ime_textarea.take() {
            let el: &bindings::Element = textarea_js.unchecked_ref();
            el.remove();
        }
        // 5) 释放树与 host（业务层资源随之释放），清空事件队列。
        self.tree = None;
        self.host = None;
        self.events.borrow_mut().clear();
        self.pending_ime_edit.borrow_mut().take();
        self.ime_composing.set(false);
        self.ime_value_proxy.set(false);
        self.ime_proxy_kind
            .set(crate::ime_binding::ProxyKind::Input);
        // 5b) 释放渲染/字体/上屏资源；即使 JS 侧仍持有 WasmRuntime 包装，
        //     也不保留帧缓冲、字体目录、CPU 场景与 WebGL/2D 句柄。
        self.soft.release_resources();
        self.gpu = None;
        self.present.release_resources();
        // 6) 移除本实例的 ARIA 镜像容器。剪贴板是浏览器全局资源，
        //    不能在这里 reset：同一页面还有别的 runtime 时，会把它刚复制的内容清掉。
        #[cfg(feature = "a11y")]
        if let Some(mut mirror) = self.aria.take() {
            mirror.dispose();
        }
        // 7) 归还外层 shell 的注册表条目与槽位。钩子只持弱引用，
        //    因此本方法从自动关闭或显式 dispose 进入时走的是同一条卸载路径。
        self.dispose_hook.fire();
    }

    /// 安装一次性销毁钩子（供 shell 在登记 runtime 时使用）。
    ///
    /// 钩子在 [`Self::dispose`] 完成资源释放后恰好触发一次；若状态已经销毁，
    /// 则立即执行。钩子不得再次借用本 `WasmState`，以免在销毁期间重入借用。
    #[doc(hidden)]
    pub fn set_dispose_hook(&mut self, hook: Box<dyn FnOnce()>) {
        if self.disposed {
            hook();
        } else {
            self.dispose_hook.arm(hook);
        }
    }

    /// 请求进入/退出当前 canvas 的全屏。
    pub fn set_fullscreen(&self, on: bool) -> Result<(), String> {
        set_fullscreen_with_slot(&self.canvas, on, &self.fullscreen_error)
    }

    /// 读取当前 canvas 的 Fullscreen API 状态。
    pub fn fullscreen_status(&self) -> FullscreenStatus {
        fullscreen_status_with_slot(&self.canvas, &self.fullscreen_error)
    }

    /// 开关当前实例的开发者统计采样。
    ///
    /// 关闭时同时清掉旧的分阶段数据；下一帧仍会更新布尔观测与原始输入计数，
    /// 这些字段不读时钟、不做堆分配。
    pub fn set_debug_stats_enabled(&mut self, on: bool) {
        self.debug.set_stats_enabled(on);
        self.present.set_debug_stats(on);
    }

    /// **处理回调里只能标记、不能直接做的两件事**：窗口尺寸变化、鼠标光标形状。
    ///
    /// 两者都需要 `tree`（命中测试 / 重排），而 DOM 回调拿不到 `WasmState`。
    /// 因此回调只置标志，真正的动作在每帧开头做。
    fn apply_pending(&mut self) {
        // ---- 窗口尺寸 + DPI（P4）----
        //
        // **2026-11-30：补上 HiDPI。** 此前 `canvas.width/height` 直接取 CSS 尺寸，
        // 于是 `devicePixelRatio > 1` 的屏上整块画面被浏览器拉伸（文字发虚）。
        // 现在按 win32 / X11 同一套语义处理：
        //
        // | 量 | 单位 | 谁用 |
        // |---|---|---|
        // | `clientWidth/Height` | CSS 像素 | 只在这里读一次 |
        // | `canvas.width/height` | **设备像素** = CSS × dpr | 分配像素缓冲 |
        // | `tree.layout()` 的尺寸 | 设备像素 | 与 win32 一致（布局全程物理像素） |
        // | `SoftBackend::dpi_scale` | dpr | 字号 × dpr ⇒ 物理像素栅格化 |
        // | 指针/滚轮坐标 | CSS 像素 × dpr | 与布局同一坐标系 |
        if self.pending_resize.replace(false) {
            let requested_dpr = bindings::global_window()
                .map(|w| w.device_pixel_ratio() as f32)
                .unwrap_or(1.0);
            let plan = plan_size_and_scale(
                self.canvas.client_width(),
                self.canvas.client_height(),
                self.dpr.get(),
                requested_dpr,
                |candidate_dpr| match crate::font_registry::prepare_engine_for_scale(
                    &self.soft,
                    WASM_BASE_FONT_SIZE_PX,
                    candidate_dpr,
                ) {
                    Ok(candidate) => Some(candidate),
                    Err(error) => {
                        crate::bindings::console_log(&format!(
                            "[y901] DPI 变化后重建字体引擎失败，保留旧 DPR：{error}"
                        ));
                        None
                    }
                },
            );
            let size_changed =
                plan.width != self.canvas.width() || plan.height != self.canvas.height();
            if size_changed || plan.scale_changed {
                // 事务提交：候选引擎安装是唯一可能失败的步骤，必须先做；失败则
                // 画布、软后端 DPR、布局与 `dpr` cell 全部保留旧值，也不上报
                // ScaleChanged。候选本身已按目标 DPR 物理化字号，见
                // `font_registry::prepare_engine_for_scale`。
                let mut engine_committed = true;
                if let Some(candidate) = plan.candidate {
                    if let Err(error) = self
                        .soft
                        .install_font_engine(candidate.engine, candidate.cell)
                    {
                        crate::bindings::console_log(&format!(
                            "[y901] DPI 变化后字体引擎上下文绑定失败，保留旧状态：{error}"
                        ));
                        engine_committed = false;
                    }
                }
                if engine_committed {
                    self.canvas.set_width(plan.width);
                    self.canvas.set_height(plan.height);
                    let rebuilt = self.soft.resize(plan.width, plan.height);
                    if plan.scale_changed {
                        self.soft.set_dpi_scale(plan.effective_dpr);
                    }
                    {
                        let WasmState { soft, tree, .. } = self;
                        if let Some(tree) = tree.as_mut() {
                            if rebuilt || plan.scale_changed || size_changed {
                                tree.clear_layout_cache();
                            }
                            tree.layout(Size::new(plan.width as f32, plan.height as f32), soft);
                            tree.invalidate_all();
                        }
                    }
                    // **同步坐标钳制用的画布尺寸**（拉伸后必须更新，否则边缘处会钳错）。
                    self.canvas_w.set(plan.width as f32);
                    self.canvas_h.set(plan.height as f32);
                    self.dpr.set(plan.effective_dpr);
                    // 与 Win32/X11 同语义：字体引擎与软后端都已按新 DPR 生效后才上报。
                    if plan.scale_changed {
                        self.events.borrow_mut().push_back(RawEvent::Window {
                            event: WindowEvent::ScaleChanged(plan.effective_dpr),
                        });
                    }
                    self.events.borrow_mut().push_back(RawEvent::Resize {
                        w: plan.width,
                        h: plan.height,
                    });
                }
            }
        }

        // ---- 上下文恢复后的强制重绘 ----
        if self.pending_redraw.replace(false) {
            if let Some(tree) = self.tree.as_mut() {
                tree.invalidate_all();
            }
        }

        // ---- 鼠标光标形状（P4）----
        if let Some((x, y)) = self.pending_cursor.take() {
            if let Some(tree) = self.tree.as_ref() {
                let css = match tree.cursor_at(y901_ui::Pos::new(x, y)) {
                    y901_ui::Cursor::Pointer => "pointer",
                    y901_ui::Cursor::Text => "text",
                    y901_ui::Cursor::ResizeHorizontal => "ew-resize",
                    y901_ui::Cursor::ResizeVertical => "ns-resize",
                    y901_ui::Cursor::Grab => "grab",
                    y901_ui::Cursor::Default => "default",
                };
                // **只改单个属性**：`setAttribute("style", ...)` 会整条覆盖，
                // 把页面 CSS 的 `width/height` 也抹掉（resize 就此失效）。
                // **`important`**：防止页面里任何 `canvas { cursor: … }` 规则把它盖掉。
                let style = self.canvas.style();
                let current = style.get_property_value("cursor");
                let priority = style.get_property_priority("cursor");
                if cursor_needs_write(&current, &priority, css) {
                    style.set_property_with_priority("cursor", css, "important");
                }
            }
        }
    }
}

/// 一个已注册的 DOM 监听器。
///
/// **为何要存起来**：`Closure` 一旦被 `drop`，JS 侧虽然还挂着监听器，
/// 但一触发就抛 `closure invoked after dropped`。所以闭包必须跟着
/// `WasmState` 活到页面结束。
///
pub struct Listener {
    /// 挂在谁上（`window` 或 canvas）。
    pub target: bindings::EventTarget,
    /// 真实 DOM 事件名（`"mousemove"` / `"keydown"` …）。
    ///
    /// 诊断用的 "(window)/(ime)" 后缀不能带进来：`removeEventListener`
    /// 收到的 type 必须与注册时逐字一致，否则监听器永远不会解绑。
    pub kind: String,
    /// 回调本体（**持有它就是保存它**）。
    pub handler: Closure<dyn FnMut(wasm_bindgen::JsValue)>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Drop 体先于字段析构执行：此时 handler 仍有效，可以按同一函数引用解绑。
        // 这在 dispose、热重载以及 WasmState 自然销毁三条路径上都成立。
        self.target.remove_event_listener(&self.kind, &self.handler);
    }
}

/// `ResizeObserver` 的生命周期句柄。
///
/// **为什么 observer 与 `Closure` 必须放在一起**：JS 侧的 observer 持有回调引用；
/// 若 Rust 先释放闭包而 observer 还活着，下一次尺寸变化就会触发
/// `closure invoked after dropped`。`Drop` 先调用 `disconnect()` 停止通知，
/// 随后字段再正常释放，因此 `dispose()` 之后不会再有回调进入旧 runtime。
pub struct ResizeObserverHandle {
    /// DOM 观察器；`Drop` 时用它断开目标。
    observer: bindings::ResizeObserver,
    /// 实际回调闭包。字段本身不被读取，但必须与 observer 同寿命。
    _callback: Closure<dyn FnMut(JsValue)>,
}

impl Drop for ResizeObserverHandle {
    fn drop(&mut self) {
        self.observer.disconnect();
    }
}

/// 浏览器输入队列里的**原始事件**计数。
///
/// 与 shell 演示探针的“Host 已收到”计数不同：这里统计的是 DOM 监听器成功
/// 排入 `RawEvent` 队列、准备交给 `frame_step` 的事件。开发者可以先确认
/// 浏览器事件已经进入框架，再区分是控件 / Host 没处理，还是 DOM 层根本没收到。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawEventCounters {
    /// 事件总数。
    pub total: u64,
    /// 普通 keydown。
    pub key_down: u64,
    /// 长按重复 keydown。
    pub key_repeat: u64,
    /// keyup。
    pub key_up: u64,
    /// 系统键（Alt 组合等）。
    pub system_key_down: u64,
    /// 字符输入。
    pub chars: u64,
    /// IME 组字 / 提交事件。
    pub ime: u64,
    /// 指针移动。
    pub mouse_move: u64,
    /// 指针按下。
    pub mouse_down: u64,
    /// 指针抬起。
    pub mouse_up: u64,
    /// 指针被取消（系统手势/设备断开）。
    pub pointer_cancel: u64,
    /// 滚轮。
    pub wheel: u64,
    /// 文件拖放。
    pub drop: u64,
    /// 尺寸变化。
    pub resize: u64,
    /// 光标形状更新。
    pub cursor: u64,
    /// 关窗请求。
    pub close: u64,
    /// 窗口激活 / 失活 / 挂起 / 恢复等生命周期事件。
    pub lifecycle: u64,
    /// 窗口几何 / 状态 / 缩放变化。
    pub window_events: u64,
    /// 最近一个事件的稳定英文名（尚无事件时为 `None`）。
    pub last_kind: Option<&'static str>,
}

impl RawEventCounters {
    /// 清点一批刚出队的事件，写入本帧计数。
    fn record_frame(&mut self, events: &[RawEvent]) {
        for event in events {
            self.total = self.total.saturating_add(1);
            let kind = match event {
                RawEvent::MouseMove { .. } => {
                    self.mouse_move = self.mouse_move.saturating_add(1);
                    "mouse_move"
                }
                RawEvent::MouseDown { .. } => {
                    self.mouse_down = self.mouse_down.saturating_add(1);
                    "mouse_down"
                }
                RawEvent::MouseUp { .. } => {
                    self.mouse_up = self.mouse_up.saturating_add(1);
                    "mouse_up"
                }
                RawEvent::PointerMove { .. } => {
                    self.mouse_move = self.mouse_move.saturating_add(1);
                    "mouse_move"
                }
                RawEvent::PointerDown { .. } => {
                    self.mouse_down = self.mouse_down.saturating_add(1);
                    "mouse_down"
                }
                RawEvent::PointerUp { .. } => {
                    self.mouse_up = self.mouse_up.saturating_add(1);
                    "mouse_up"
                }
                RawEvent::PointerCancel { .. } => {
                    self.pointer_cancel = self.pointer_cancel.saturating_add(1);
                    "pointer_cancel"
                }
                RawEvent::Wheel { .. } => {
                    self.wheel = self.wheel.saturating_add(1);
                    "wheel"
                }
                RawEvent::FileDrop { .. } => {
                    self.drop = self.drop.saturating_add(1);
                    "drop"
                }
                RawEvent::KeyDown { repeat, .. } => {
                    if *repeat {
                        self.key_repeat = self.key_repeat.saturating_add(1);
                        "key_repeat"
                    } else {
                        self.key_down = self.key_down.saturating_add(1);
                        "key_down"
                    }
                }
                RawEvent::KeyUp { .. } => {
                    self.key_up = self.key_up.saturating_add(1);
                    "key_up"
                }
                RawEvent::SystemKeyDown { .. } => {
                    self.system_key_down = self.system_key_down.saturating_add(1);
                    "system_key_down"
                }
                RawEvent::Char { .. } => {
                    self.chars = self.chars.saturating_add(1);
                    "char"
                }
                RawEvent::Ime { .. }
                | RawEvent::ImePreedit { .. }
                | RawEvent::ImeDelete { .. }
                | RawEvent::ImeReplace { .. } => {
                    self.ime = self.ime.saturating_add(1);
                    "ime"
                }
                RawEvent::Resize { .. } => {
                    self.resize = self.resize.saturating_add(1);
                    "resize"
                }
                RawEvent::SetCursor { .. } => {
                    self.cursor = self.cursor.saturating_add(1);
                    "cursor"
                }
                RawEvent::Close => {
                    self.close = self.close.saturating_add(1);
                    "close"
                }
                RawEvent::SessionEnd { .. } => "session_end",
                RawEvent::Lifecycle { .. } => {
                    self.lifecycle = self.lifecycle.saturating_add(1);
                    "lifecycle"
                }
                RawEvent::Window { .. } => {
                    self.window_events = self.window_events.saturating_add(1);
                    "window"
                }
            };
            self.last_kind = Some(kind);
        }
    }

    /// 把一帧计数累加到累计值。
    fn accumulate(&mut self, frame: Self) {
        self.total = self.total.saturating_add(frame.total);
        self.key_down = self.key_down.saturating_add(frame.key_down);
        self.key_repeat = self.key_repeat.saturating_add(frame.key_repeat);
        self.key_up = self.key_up.saturating_add(frame.key_up);
        self.system_key_down = self.system_key_down.saturating_add(frame.system_key_down);
        self.chars = self.chars.saturating_add(frame.chars);
        self.ime = self.ime.saturating_add(frame.ime);
        self.mouse_move = self.mouse_move.saturating_add(frame.mouse_move);
        self.mouse_down = self.mouse_down.saturating_add(frame.mouse_down);
        self.mouse_up = self.mouse_up.saturating_add(frame.mouse_up);
        self.pointer_cancel = self.pointer_cancel.saturating_add(frame.pointer_cancel);
        self.wheel = self.wheel.saturating_add(frame.wheel);
        self.drop = self.drop.saturating_add(frame.drop);
        self.resize = self.resize.saturating_add(frame.resize);
        self.cursor = self.cursor.saturating_add(frame.cursor);
        self.close = self.close.saturating_add(frame.close);
        self.lifecycle = self.lifecycle.saturating_add(frame.lifecycle);
        self.window_events = self.window_events.saturating_add(frame.window_events);
        if frame.last_kind.is_some() {
            self.last_kind = frame.last_kind;
        }
    }

    /// 转换为稳定的 camelCase JSON（调试 schema，不是业务协议）。
    pub fn to_json(self) -> Json {
        Json::obj()
            .set("total", self.total)
            .set("keyDown", self.key_down)
            .set("keyRepeat", self.key_repeat)
            .set("keyUp", self.key_up)
            .set("systemKeyDown", self.system_key_down)
            .set("chars", self.chars)
            .set("ime", self.ime)
            .set("mouseMove", self.mouse_move)
            .set("mouseDown", self.mouse_down)
            .set("mouseUp", self.mouse_up)
            .set("pointerCancel", self.pointer_cancel)
            .set("wheel", self.wheel)
            .set("drop", self.drop)
            .set("resize", self.resize)
            .set("cursor", self.cursor)
            .set("close", self.close)
            .set("lifecycle", self.lifecycle)
            .set("windowEvents", self.window_events)
            .set("lastKind", self.last_kind.unwrap_or(""))
    }
}

/// 最近一帧的运行时观测。
#[derive(Clone, Debug, Default)]
pub struct WasmDebugFrame {
    /// 调试帧序号（从 1 开始，每 tick 递增）。
    pub sequence: u64,
    /// 调用方交给 `frame_step` 的时间步（毫秒）。
    pub dt_ms: f64,
    /// 本帧是否有事件、命令、动画或布局工作。
    pub had_work: bool,
    /// 本帧是否重新布局。
    pub need_layout: bool,
    /// 本帧是否真正上屏。
    pub presented: bool,
    /// 是否收到关窗请求。
    pub close_requested: bool,
    /// 本帧从原始队列取出的事件计数。
    pub input: RawEventCounters,
    /// `frame_step` / `apply_pending` 的错误。空帧为 `None`。
    pub error: Option<String>,
}

impl WasmDebugFrame {
    fn to_json(&self) -> Json {
        Json::obj()
            .set("sequence", self.sequence)
            .set("dtMs", self.dt_ms)
            .set("hadWork", self.had_work)
            .set("needLayout", self.need_layout)
            .set("presented", self.presented)
            .set("closeRequested", self.close_requested)
            .set("input", self.input.to_json())
            .set(
                "error",
                self.error
                    .as_ref()
                    .map(|error| Json::from(error.as_str()))
                    .unwrap_or(Json::Null),
            )
    }
}

/// Web 开发者调试采样状态。
///
/// 默认关闭。关闭时只保留最近帧的布尔观测，不读时钟、不保留阶段统计；
/// 打开后每帧复用固定大小的 `RenderStats`，并在面板取快照时序列化。
#[derive(Clone, Debug, Default)]
pub struct WasmDebugState {
    /// 是否逐帧采集分阶段统计。
    pub stats_enabled: bool,
    /// 已运行的帧数（与 `last_frame.sequence` 一致）。
    pub frames: u64,
    /// 自 runtime 启动以来的原始输入累计。
    pub input: RawEventCounters,
    /// 最近一帧观测。
    pub last_frame: WasmDebugFrame,
    /// 最近一帧的分阶段统计（仅在 `stats_enabled` 时存在）。
    pub last_render_stats: Option<RenderStats>,
    /// 帧时分布（仅在 `stats_enabled` 时存在；与桌面 `Y901_PROFILE_JSON` 同 schema）。
    pub profile: Option<FrameProfile>,
}

impl WasmDebugState {
    /// 开关采样；关闭时立即丢弃旧统计，防止面板显示过期数据。
    pub fn set_stats_enabled(&mut self, on: bool) {
        self.stats_enabled = on;
        if !on {
            self.last_render_stats = None;
            self.profile = None;
        } else if self.profile.is_none() {
            self.profile = Some(FrameProfile::new_silent());
        }
    }

    /// 导出调试状态 JSON。
    pub fn to_json(&self) -> Json {
        let render_stats = self
            .last_render_stats
            .map(|stats| {
                let mut text = String::with_capacity(640);
                stats.write_json(&mut text);
                Json::parse(&text).unwrap_or(Json::Null)
            })
            .unwrap_or(Json::Null);
        Json::obj()
            .set("statsEnabled", self.stats_enabled)
            .set("statsAvailable", self.last_render_stats.is_some())
            .set(
                "profile",
                self.profile
                    .as_ref()
                    .map(FrameProfile::snapshot_json)
                    .unwrap_or(Json::Null),
            )
            .set("frames", self.frames)
            .set("input", self.input.to_json())
            .set("lastFrame", self.last_frame.to_json())
            .set("renderStats", render_stats)
    }
}

/// A complete hidden-IME proxy snapshot captured at a DOM event boundary.
///
/// The DOM event callbacks cannot borrow `WasmState`, so they queue this small
/// value and the frame loop applies it to the currently focused widget once.
/// The text and selection must travel together: the browser can move the caret
/// and replace text in one native edit (for example, composition commit).
#[derive(Debug, Clone)]
pub struct PendingImeEdit {
    /// Framework focus id captured when the DOM event arrived.
    pub focus_id: String,
    /// Complete UTF-8 text currently held by the hidden proxy.
    pub text: String,
    /// Fixed selection endpoint in UTF-8 bytes.
    pub anchor: usize,
    /// Active selection endpoint in UTF-8 bytes.
    pub cursor: usize,
}

/// A non-sensitive text widget that can mirror its full value through the
/// hidden browser IME proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImeProxySnapshot {
    kind: crate::ime_binding::ProxyKind,
    text: String,
    anchor: usize,
    cursor: usize,
}

/// 一次性销毁钩子：保存由外层 shell 安装的注册表卸载回调。
#[derive(Default)]
struct OneShotDisposeHook {
    callback: Option<Box<dyn FnOnce()>>,
}

impl OneShotDisposeHook {
    fn arm(&mut self, callback: Box<dyn FnOnce()>) {
        self.callback = Some(callback);
    }

    fn fire(&mut self) {
        if let Some(callback) = self.callback.take() {
            callback();
        }
    }
}

/// 浏览器端的全部可变状态。
///
/// 为什么要 `Rc<RefCell<…>>`：`requestAnimationFrame` 的回调必须 `'static`，
/// 而 `tree` / `host` 都在 `run` 的栈上（见 `docs/WASM.md` 决策 D2 与生命周期模型 A）。
///
/// **构造留到 S1-b**：`SoftBackend::new` / `new_headless` 都需要一个
/// `Box<dyn FontEngine>`，浏览器端还没有字体引擎实现。
pub struct WasmState {
    /// canvas 句柄。
    pub canvas: HtmlCanvasElement,
    /// 运行时实例 id。空串 = 兼容旧页面的默认实例。
    pub instance_id: String,
    /// 本实例隐藏 IME `<input>` 的 DOM id。
    ///
    /// 多实例页面必须各自唯一；所有 window 级键盘/IME 监听器都靠它判断
    /// `document.activeElement` 是否属于自己的 runtime。
    pub ime_id: String,
    /// 本实例隐藏 IME 节点的所有权标记。
    ///
    /// `ime_id` 是页面级命名空间，可能被旧 runtime、热重载残留或页面脚本占用；
    /// 真正判断“这个节点是否能承载本实例键盘/剪贴板”必须同时比较节点身份与
    /// 该标记。安装时同 id 但标记不符的节点会被拒绝，而不是静默接管。
    pub ime_owner_token: String,
    /// 本实例最近一次 Fullscreen API 异步拒绝原因。
    ///
    /// 必须是实例字段：多 canvas 页面共享同一个 document，但错误不能串台。
    pub fullscreen_error: FullscreenErrorSlot,
    /// 软渲染器（产像素）。
    pub soft: SoftBackend,
    /// 可选 GPU 场景记录器（feature `webgl` 且场景管线可用）。
    ///
    /// 文本/度量仍由 `soft` 提供；这里只保存实例流、图集脏区与图片纹理。
    pub gpu: Option<y901_render::GpuScene>,
    /// 上屏器。
    pub present: Present,
    /// 主题模式；`Some(ThemeMode::System)` 时监听浏览器媒体查询变化。
    ///
    /// Web 的 `run` 默认不设置模式（保持深色默认）；通过
    /// `PlatformRuntime::run(.., Options)` 传入 `.theme_mode(ThemeMode::System)`
    /// 后，`install_listeners` 会为 `prefers-color-scheme` 与 `forced-colors`
    /// 注册 `change` 监听器，帧循环按最新查询结果自动切换。
    pub theme_mode: Option<y901_ui::theme::ThemeMode>,
    /// 浏览器主题媒体查询变化的待处理标记。
    ///
    /// DOM 回调不直接借用整个 `WasmState`，只置位这个共享单元；下一帧
    /// `WindowBackend::take_system_theme_update` 消费并重新查询。
    pub theme_change_pending: Rc<std::cell::Cell<bool>>,
    /// runtime 已应用显式主题后永久关闭本窗口的系统跟随。
    pub theme_follow_suppressed: Rc<std::cell::Cell<bool>>,
    /// UI 树（`run` 时注入）。
    pub tree: Option<UiTree>,
    /// 业务层 host（`run` 时注入）。
    pub host: Option<Box<dyn Host>>,
    /// 本帧已排队的原始事件。
    ///
    /// **为何用 `Rc<RefCell<…>>` 而不是直接放 `VecDeque`**：DOM 回调只拿得到一个
    /// 共享句柄（它在 JS 侧被调用时，`WasmState` 正被本帧借用）。
    /// 让回调**只碰事件缓冲**、不碰整个 state，就不会撞上 `try_borrow_mut` 失败。
    pub events: Rc<RefCell<VecDeque<RawEvent>>>,
    /// **待处理的窗口尺寸变化标志**。
    ///
    /// 为何不在 `resize` 回调里直接改：回调拿不到 `WasmState`（只捕获共享句柄），
    /// 而改尺寸要同时动 `canvas` / `soft` / `tree`，只能在帧循环里做。
    pub pending_resize: Rc<std::cell::Cell<bool>>,
    /// **待处理的强制重绘标志**。
    ///
    /// WebGL 上下文恢复后 canvas 上的内容已经丢失，但 UI 树可能没有任何脏区；
    /// 若不在下一帧强制标脏，`frame_step` 会直接跳过渲染，恢复后的画布会一直空白。
    /// DOM 事件回调拿不到 `WasmState`，因此同样只置标志，由 `apply_pending` 消费。
    pub pending_redraw: Rc<std::cell::Cell<bool>>,
    /// 当前帧内已投影的 Tab 步数。
    ///
    /// Web keydown 同步到达、下一帧才 dispatch；同一帧内多次 Tab 必须按
    /// 尚未派发的步数继续投影，否则第二次 Tab 会按旧焦点误判为还能遍历。
    /// `frame_step` 派发完本帧事件后清零。
    pub pending_tab_steps: Cell<i32>,
    /// **当前画布高度**（用于 DOM 坐标→UI 坐标的越界钳制）。
    ///
    /// **为何不在回调里直接读 `canvas.height()`**：回调拿不到 `WasmState`；
    /// 而这个值**必须随 resize 变化** —— 旧代码用安装时的快照，
    /// 窗口拉伸后坐标钳制的上界就过期了（"只有端口偶尔生效"就是这个原因）。
    pub canvas_h: Rc<std::cell::Cell<f32>>,
    /// **当前画布宽度**（设备像素）。与 [`Self::canvas_h`] 同理，用于 x 方向钳制。
    pub canvas_w: Rc<std::cell::Cell<f32>>,
    /// **当前设备像素比**（`window.devicePixelRatio`，已规整到 `> 0` 的有限值）。
    ///
    /// 用途：DOM 回调里的坐标是 **CSS 像素**，而布局与命中测试全程是**设备像素**，
    /// 两者差一个 dpr。回调拿不到 `WasmState`，所以把 dpr 放进 `Cell` 由回调读取。
    pub dpr: Rc<std::cell::Cell<f32>>,
    /// **待处理的光标位置**（UI 坐标），同理：命中测试需要 `tree`。
    pub pending_cursor: Rc<std::cell::Cell<Option<(f32, f32)>>>,
    /// **隐藏的 IME 承接 `input`**（为 `None` 时表示页面没有 `document.body`）。
    ///
    /// 存在理由：点击时要把焦点给它（而不是 canvas），输入法才会启动。
    pub ime_input: Option<wasm_bindgen::JsValue>,
    /// **隐藏的多行 IME 承接 `textarea`**。
    ///
    /// 单行 `<input>` 会在赋值时丢弃换行，无法承载 `TextArea` 的完整正文；
    /// 多行焦点使用独立 `<textarea>`，其 id 为 `ime_multiline_id`。
    pub ime_textarea: Option<wasm_bindgen::JsValue>,
    /// 隐藏多行代理的 DOM id（`<input id>` + `-multiline`）。
    pub ime_multiline_id: String,
    /// 当前框架焦点是否落在敏感控件上（决定 IME 桥用 `password` 还是 `text`）。
    ///
    /// 浏览器只在 `type=password` 的原生输入框上把 value 从无障碍树中隐去；
    /// 普通 `type=text` 会在 AXTree 暴露 IME 预编辑串。帧末同步一次即可覆盖
    /// 点击/Tab 造成的焦点变化。
    pub focus_sensitive: Rc<std::cell::Cell<bool>>,
    /// 当前 IME 绑定世代。
    ///
    /// 焦点 owner、代理种类或敏感状态发生变化，以及 blur / 取消组字时推进。
    /// 所有 DOM 监听器写入的 `RawEvent::Ime` 都携带该世代；`WasmWindow`
    /// 据此拒绝跨焦点迟到事件，避免旧字段的提交串落到新控件。
    pub ime_epoch: Rc<std::cell::Cell<u64>>,
    /// 隐藏 IME 当前绑定的框架焦点身份。
    ///
    /// 只跟踪布尔敏感态不够：敏感字段 A 切到敏感字段 B 时 `password` → `password`
    /// 不会变化，但 A 的预编辑/value 不能留给 B。身份变化且任一端敏感时必须清桥。
    pub ime_focus_id: Rc<RefCell<Option<String>>>,
    /// 上一次 `compositionend` 的提交串，用于丢弃浏览器随后补发的重复 `input`。
    ///
    /// 焦点切到另一个敏感字段时必须清掉；否则旧字段的提交串可能误吞 B 的输入。
    pub ime_last_committed: Rc<RefCell<String>>,
    /// 最近一次 DOM 编辑事件捕获的全文 + 选区快照。
    ///
    /// 单行非敏感 `TextInput` 不再把 `input.value` 当成"本次插入的字符串"
    /// 追加到旧正文上，而是在帧内把整个快照写回控件。这样删除、替换选区、
    /// composition commit 和光标移动都来自同一次 DOM 观察。
    pub pending_ime_edit: Rc<RefCell<Option<PendingImeEdit>>>,
    /// 浏览器当前是否处于输入法组字阶段。
    ///
    /// 这个标志只用于帧末跳过代理值/选区回写，避免把候选串从隐藏 input
    /// 里抹掉；它不参与按键过滤（按键仍以 `event.isComposing` 为准）。
    pub ime_composing: Rc<std::cell::Cell<bool>>,
    /// 上一帧隐藏 input 是否正在镜像一个单行非敏感 `TextInput` 的全文。
    ///
    /// 焦点离开可编辑控件或切到敏感字段时必须清掉代理值，否则旧用户文本
    /// 会继续挂在隐藏 input 的无障碍镜像上。
    pub ime_value_proxy: Rc<std::cell::Cell<bool>>,
    /// 当前全文代理对应的原生元素种类（单行 input / 多行 textarea）。
    ///
    /// `ime_value_proxy=false` 时仍保持 `Input`：敏感字段继续走隐藏
    /// `<input type=password>` 的单串兼容路径。
    pub ime_proxy_kind: Rc<std::cell::Cell<crate::ime_binding::ProxyKind>>,
    /// Experimental M5-B: the mirror node that currently owns the single
    /// editable focus surface, if the feature is enabled and a compatible
    /// single-line or multiline textbox is focused.
    pub ime_editable_last: Rc<RefCell<Option<crate::bindings::Element>>>,
    /// 已注册的 DOM 监听器（**持有它们就是保证它们生效**）。
    ///
    /// P0 阶段为空；P1 起向这里压入。
    pub listeners: Vec<Listener>,
    /// **canvas 自身 CSS 尺寸的观察器**。
    ///
    /// `window.resize` 只在窗口变化时触发；侧栏宽度、分栏拖动、折叠面板等
    /// 改变 canvas 的 CSS 尺寸时并不一定会改变窗口尺寸。没有这层观察，
    /// Rust 会继续按旧尺寸布局和分配像素，浏览器则把旧位图拉伸到新尺寸。
    pub resize_observer: Option<ResizeObserverHandle>,
    /// 上一帧的时间戳（毫秒）。
    pub last_frame_ms: f64,
    /// 距下一次 `UiEvent::Tick` 已累计的毫秒数（rAF `dt` 累加）。
    pub tick_elapsed_ms: f64,
    /// 已广播的 Tick 次数。
    pub tick_count: u64,
    /// 最近一次 Tick 使用的节拍（毫秒），供调试面板核对忙 / 闲档。
    pub last_tick_period_ms: u32,
    /// 开发者调试采样与最近帧观测（默认关闭）。
    pub debug: WasmDebugState,
    /// **ARIA 镜像**（feature `a11y`）：canvas 里画的东西对读屏器不存在，
    /// 语义树必须镜像进隐藏 DOM（见 `crate::aria`）。
    ///
    /// 为何放在状态里而不是每帧新建：容器元素要**复用** —— `AriaMirror::new` 会认领
    /// 已存在的 `#y901-a11y`；每帧重建容器会让读屏器看到节点被反复销毁/重建。
    #[cfg(feature = "a11y")]
    pub aria: Option<crate::aria::AriaMirror>,
    /// 推 ARIA 时需要的 `document` 句柄（`AriaMirror::publish` 要用它建元素）。
    #[cfg(feature = "a11y")]
    pub aria_doc: Option<crate::bindings::Document>,
    /// **当前这一帧的 rAF 回调**。
    ///
    /// 为何要存起来：`Closure` 一旦 drop，回调立即失效；
    /// 而 `Closure::forget()` 会**每帧泄漏一个**（内存无限增长）。
    /// 放在 `Rc<RefCell<Option<..>>>` 里：每帧先 `take` 出旧的并 drop，再存入新的。
    #[allow(clippy::type_complexity)] // 层数是"holder + 可选回调" 的必然结果，展开只会更难读
    pub raf: Rc<RefCell<Option<Closure<dyn FnMut(f64)>>>>,
    /// **已排队的 rAF 句柄**（0 = 没有），`dispose()` 靠它取消尚未执行的帧。
    pub raf_handle: Rc<std::cell::Cell<i32>>,
    /// 弱自引用，仅供 DOM keydown 回调同步读取当前的快捷键/焦点策略。
    ///
    /// 不能从 DOM 回调直接捕获 `Rc<RefCell<WasmState>>`：安装监听器时
    /// 只有 `&mut WasmState`，而强自引用会形成环。`WasmRuntime` 在包装成
    /// `Rc` 后写入弱引用，回调每次按键时 `upgrade()`；帧正在借用状态
    /// 时自然失败，判定退回安全缓存：普通键不阻止默认但仍入队，Tab 则
    /// 保守地阻止浏览器默认并留在框架内遍历，不会 panic。
    #[doc(hidden)]
    pub(crate) self_ref: Weak<RefCell<WasmState>>,
    /// 外层 shell 安装的一次性销毁钩子；只捕获 `Weak<RuntimeEntry>`，
    /// 不把 `WasmState` 与注册表条目连成强引用环。
    dispose_hook: OneShotDisposeHook,
    /// `dispose()` 已执行；之后即使调用方仍持有 `WasmRuntime`，也不得再调度帧。
    pub disposed: bool,
}

impl Drop for WasmState {
    fn drop(&mut self) {
        // 安装事务的最后一道兜底：调用方没显式 dispose、`run()`/注册中途失败，
        // 或 JS 侧直接丢掉 `WasmRuntime` 时，仍要取消 rAF、摘监听器、移除隐藏
        // input 与 ARIA 容器。`dispose()` 本身幂等。
        self.dispose();
    }
}

/// `WindowBackend` 的**薄包装**：只借 `soft` / `present` / `canvas`。
///
/// 为什么不让 `WasmRuntime` 直接实现 `WindowBackend`：那样 `frame_step(window, tree, host, …)`
/// 会同时可变借用"整块 state"和"state 里的 tree"，借用检查器不允许。
/// 这一层包装把 `tree` / `host` 排除在外，于是三者可以并存（零 `take`、零签名改动）。
pub struct WasmWindow<'a> {
    /// 软后端：CPU 回退时光栅化；GPU 路径下提供字体、度量与图集。
    pub soft: &'a mut SoftBackend,
    /// 可选 GPU 场景记录器。
    pub gpu: Option<&'a mut y901_render::GpuScene>,
    /// 把像素送上 canvas 的呈现器。
    pub present: &'a mut Present,
    /// 绑定的 `<canvas>` 元素。
    pub canvas: &'a HtmlCanvasElement,
    /// 事件缓冲（DOM 回调往里写，`wait_events` 从里取）。
    pub events: &'a Rc<RefCell<VecDeque<RawEvent>>>,
    /// 本实例的 Fullscreen 异步错误槽。
    pub fullscreen_error: &'a FullscreenErrorSlot,
    /// 当前 IME 绑定世代（与 DOM 监听器共享）。
    pub ime_epoch: &'a Cell<u64>,
    /// 主题跟随模式；`Some(ThemeMode::System)` 时消费媒体查询变化标记。
    pub theme_mode: Option<y901_ui::theme::ThemeMode>,
    /// 浏览器主题媒体查询变化的共享待处理标记。
    pub theme_change_pending: &'a Cell<bool>,
    /// 显式主题请求成功后关闭自动跟随的共享标志。
    pub theme_follow_suppressed: &'a Cell<bool>,
}

fn apply_web_window_attributes(attributes: y901_runtime::WindowAttributes) -> Result<(), String> {
    if attributes.is_empty() {
        return Ok(());
    }
    Err(
        "apply_window_attributes: Web 后端是单 canvas，不支持桌面窗口位置/尺寸约束/可缩放性"
            .to_string(),
    )
}

impl WindowBackend for WasmWindow<'_> {
    /// **非阻塞**：wasm 不使用 `run_loop`，本方法只被 `frame_step` 之外的路径调用。
    /// 按约定**永远返回 `Some`**（`None` 在桌面表示"窗口被关闭"）。
    fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
        // **浏览器不会阻塞等待**：节奏由 rAF 决定。
        // 有就全取，没有就空 —— 与桌面 `wait_events` 的"可阻塞"语义不同，
        // 这一差异已写进 `docs/WASM.md`。
        let drained: Vec<RawEvent> = self.events.borrow_mut().drain(..).collect();
        Some(drained)
    }

    fn ime_event_is_current(&self, epoch: u64) -> bool {
        ime_epoch_is_current(self.ime_epoch.get(), epoch)
    }

    fn viewport(&self) -> (u32, u32) {
        (self.canvas.width(), self.canvas.height())
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        let (w, h) = self.viewport();
        tree.layout(Size::new(w as f32, h as f32), self.soft);
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        // 帧边界先建立（统计关闭时这里只有一次 `Option` 赋值）。
        self.present.note_render_started();
        self.present.stats_begin_frame();
        // `is_full()` 时 `rects()` 是空的（full 是标志），按"隐式一个整窗矩形"计 1。
        let dirty_rects = if tree.dirty().is_full() {
            1
        } else {
            tree.dirty().rects().len() as u32
        };
        if tree.dirty().is_empty() {
            self.present.note_render_skipped();
            self.present.stats_mark_skipped();
            return Ok(RenderOutcome::Skipped);
        }

        // GPU 场景失败时，同一帧必须用**完整 CPU 重绘**回退。GPU 路径已经消费了
        // 树脏区并更新了字体帧号，不能再按旧脏区局部重绘，否则缓冲里会残留更早的画面。
        #[cfg(feature = "webgl")]
        let mut force_full_cpu = false;

        // **GPU 场景路径**：UI 调用先记录成实例流，再一次性上传实例/图集/图片
        // 并由 WebGL2 绘制。文本图集和度量仍来自同一个 `SoftBackend` 字体引擎。
        #[cfg(feature = "webgl")]
        if self.present.webgl_scene_ready() {
            if let Some(gpu) = self.gpu.as_deref_mut() {
                let on = self.present.stats_enabled();
                let t_prepare = y901_runtime::render_stats::mark(on);
                let full_upload = self.present.webgl_needs_full_upload();
                let generation_changed = self.present.take_gpu_scene_reupload_request();
                if full_upload || generation_changed {
                    gpu.request_image_reupload_all();
                }
                tree.invalidate_all();
                self.present.stats_record(
                    y901_runtime::render_stats::StageId::RenderPrepare,
                    y901_runtime::render_stats::since(t_prepare),
                );
                let (vw, vh) = (self.canvas.width(), self.canvas.height());
                self.present.stats_dirty(dirty_rects, vw as u64 * vh as u64);

                let t_cmd = y901_runtime::render_stats::mark(on);
                {
                    let mut canvas = y901_render::GpuCanvas::new(self.soft, gpu);
                    tree.render(&mut canvas);
                }
                self.present.stats_record(
                    y901_runtime::render_stats::StageId::CommandGen,
                    y901_runtime::render_stats::since(t_cmd),
                );

                let meta = gpu.finish(self.soft.font_engine_mut());
                let (atlas, atlas_size) = self.soft.font_atlas();
                let clear = gpu.clear_color();
                let t_upload = y901_runtime::render_stats::mark(on);
                let presented = self
                    .present
                    .present_gpu_scene(gpu, atlas, atlas_size, &meta, clear);
                if presented {
                    self.present.stats_record(
                        y901_runtime::render_stats::StageId::Upload,
                        y901_runtime::render_stats::since(t_upload),
                    );
                    self.present.stats_finish_gpu();
                    return Ok(RenderOutcome::Presented);
                }
                force_full_cpu = true;
                // 场景失败：同一帧回落到 CPU 路径。`Present` 已禁用场景管线，
                // 后续帧即使仍绑定 WebGL 上下文，也会走纹理上屏（实例场景已禁用）。
            }
        }
        #[cfg(feature = "webgl")]
        if force_full_cpu {
            tree.invalidate_all();
        }

        // **保留帧缓冲 + 只重绘脏区**。
        //
        // 为什么现在能局部重绘：`SoftBackend` 的帧缓冲本来就跨帧保留，缺的只是
        // "清哪里"与"画哪里"的对应关系。`clear_rects()` 只把本帧脏矩形洗成清屏色，
        // 再把同一份脏区交给 `UiTree::render` —— 后者会在每个脏矩形内按完整绘制顺序
        // 重画相交节点。这与 D3D 自持 RT 的"逐脏区 clear + scissor + draw"是同一语义。
        //
        // 为什么必须清：局部重绘从上一帧像素出发，半透明控件（弹层遮罩、淡入膜）
        // 若直接叠在旧像素上会二次混合，颜色比整帧渲染更深。先清成清屏色，
        // 每个脏区内的初始状态就与整帧渲染完全一致。
        //
        // 上屏层仍逐像素比较真实画面：只重绘脏区降低了 CPU 光栅化成本，
        // 但**上传依据**仍是实际像素变化，组件漏标脏不会变成"屏幕留旧像素"。
        let (vw, vh) = self.viewport();
        let on = self.present.stats_enabled();
        let full = tree.dirty().is_full();
        let dirty = tree.dirty().clone();
        let t_prepare = y901_runtime::render_stats::mark(on);
        if full {
            self.soft.clear();
        } else {
            self.soft.clear_rects(dirty.rects());
        }
        self.present.stats_record(
            y901_runtime::render_stats::StageId::RenderPrepare,
            y901_runtime::render_stats::since(t_prepare),
        );

        let t_raster = y901_runtime::render_stats::mark(on);
        tree.render(self.soft);
        self.present.stats_record(
            y901_runtime::render_stats::StageId::CpuRaster,
            y901_runtime::render_stats::since(t_raster),
        );

        // 树声明的脏块数先记下（上屏层会在比较像素后覆盖成**真实**的脏窗口数）。
        self.present.stats_dirty(dirty_rects, 0);

        // **两级缓存上屏**：与上一帧逐像素比较 → 只把变了的窗口 `putImageData`。
        // 返回 Skip 表示这一帧画面完全没变（静态界面：一个跨界调用都不发）。
        self.present.present_dirty(self.soft.pixels(), vw, vh);
        self.present.stats_finish();
        Ok(RenderOutcome::Presented)
    }

    fn set_theme(&mut self, theme: y901_ui::theme::Theme) -> Result<(), String> {
        self.soft.set_theme(theme)?;
        if let Some(gpu) = self.gpu.as_deref_mut() {
            gpu.set_theme(theme);
        }
        Ok(())
    }

    fn take_system_theme_update(&mut self) -> Option<y901_ui::theme::Theme> {
        if self.theme_mode != Some(y901_ui::theme::ThemeMode::System) {
            return None;
        }
        if !self.theme_change_pending.replace(false) {
            return None;
        }
        if self.theme_follow_suppressed.get() {
            return None;
        }
        let current = *self.soft.theme();
        system_theme_update(self.theme_mode, system_theme(), current)
    }

    fn suppress_system_theme_updates(&mut self) {
        self.theme_follow_suppressed.set(true);
        self.theme_change_pending.set(false);
    }

    /// 浏览器必须走真正的 Fullscreen API；默认 trait 实现的 `Ok(())` 是
    /// 给 mock / 旧后端的占位，不能让 Web 调用方误以为已经全屏。
    fn set_fullscreen(&mut self, on: bool) -> Result<(), String> {
        set_fullscreen_with_slot(self.canvas, on, self.fullscreen_error)
    }

    fn apply_window_attributes(
        &mut self,
        attributes: y901_runtime::WindowAttributes,
    ) -> Result<(), String> {
        apply_web_window_attributes(attributes)
    }

    /// 本后端的分阶段统计种类（Web = Canvas2D / WebGL2 场景混合路径）。
    fn render_stats_backend(&self) -> Option<y901_runtime::render_stats::BackendKind> {
        Some(y901_runtime::render_stats::BackendKind::Web)
    }

    /// 取走本帧统计（**取走语义**：第二次调用必为 `None`）。
    fn take_render_stats(&mut self) -> Option<y901_runtime::render_stats::RenderStats> {
        self.present.take_render_stats()
    }
}

impl WasmState {
    /// 从一个 canvas 构造：软后端按 canvas 尺寸分配像素缓冲，`Present` 取一次 2D 上下文。
    pub fn new(canvas: HtmlCanvasElement) -> Result<Self, String> {
        Self::new_with_id(canvas, "")
    }

    /// 用显式实例 id 构造。
    ///
    /// 空 id 保持历史 DOM 契约（`y901-ime` / `#y901-a11y`）；非空 id 会生成
    /// 唯一命名空间（如 `y901-ime-left` / `#y901-a11y-left`）。id 只允许
    /// ASCII 字母、数字、`_`、`-`，避免把非法字符写进 DOM id。
    pub fn new_with_id(canvas: HtmlCanvasElement, instance_id: &str) -> Result<Self, String> {
        let ime_id = ime_id_for(instance_id)?;
        let ime_multiline_id = multiline_ime_id_for(&ime_id);
        let ime_owner_token = next_node_owner_token(instance_id);
        let (w, h) = (canvas.width(), canvas.height());
        let mut soft = SoftBackend::new(
            w,
            h,
            Box::new(crate::font_engine::WasmFontEngine::new()),
            Size::new(8.0, 16.0),
            None,
        )?;
        // **比例字体（微软雅黑等）按真实字宽推进**：
        // 桌面与 GPU 路径不受影响（默认仍为格宽布局）。
        soft.set_proportional_text(true);
        crate::bindings::console_log(
            "[y901][warning] Web 字体尚未加载：当前使用不可见占位字形；\
             请校验字体字节后调用 y901_font_loaded(_for)，或先加载回退字体",
        );
        let cloned: HtmlCanvasElement = canvas.clone().into();
        let present = Present::new(cloned);
        let gpu_theme = *soft.theme();
        #[cfg(feature = "webgl")]
        let gpu = present
            .webgl_scene_ready()
            .then(|| y901_render::GpuScene::new(Some(gpu_theme)));
        #[cfg(not(feature = "webgl"))]
        let gpu = {
            let _ = gpu_theme;
            None
        };
        // **先尝试建 ARIA 镜像**：容器要复用（见字段注释）；没有 body 时先关掉，
        // 由 `ensure_aria()` 在后续帧重试，避免早于 body 启动的页面永久失去镜像。
        #[cfg(feature = "a11y")]
        let (aria, aria_doc) = match crate::aria::init(
            &crate::aria::container_id_for(instance_id),
            &ime_id,
            &ime_owner_token,
        ) {
            Some((mirror, doc)) => (Some(mirror), Some(doc)),
            None => (None, None),
        };
        Ok(Self {
            canvas,
            instance_id: instance_id.to_string(),
            ime_id,
            ime_owner_token,
            fullscreen_error: Rc::new(RefCell::new(None)),
            soft,
            gpu,
            present,
            theme_mode: None,
            theme_change_pending: Rc::new(std::cell::Cell::new(false)),
            theme_follow_suppressed: Rc::new(std::cell::Cell::new(false)),
            tree: None,
            host: None,
            events: Rc::new(RefCell::new(VecDeque::new())),
            canvas_h: Rc::new(std::cell::Cell::new(0.0)),
            canvas_w: Rc::new(std::cell::Cell::new(0.0)),
            dpr: Rc::new(std::cell::Cell::new(1.0)),
            pending_resize: Rc::new(std::cell::Cell::new(false)),
            pending_redraw: Rc::new(std::cell::Cell::new(false)),
            pending_tab_steps: Cell::new(0),
            pending_cursor: Rc::new(std::cell::Cell::new(None)),
            ime_input: None,
            ime_textarea: None,
            ime_multiline_id,
            focus_sensitive: Rc::new(std::cell::Cell::new(false)),
            ime_epoch: Rc::new(std::cell::Cell::new(1)),
            ime_focus_id: Rc::new(RefCell::new(None)),
            ime_last_committed: Rc::new(RefCell::new(String::new())),
            pending_ime_edit: Rc::new(RefCell::new(None)),
            ime_composing: Rc::new(std::cell::Cell::new(false)),
            ime_value_proxy: Rc::new(std::cell::Cell::new(false)),
            ime_proxy_kind: Rc::new(std::cell::Cell::new(crate::ime_binding::ProxyKind::Input)),
            ime_editable_last: Rc::new(RefCell::new(None)),
            listeners: Vec::new(),
            resize_observer: None,
            last_frame_ms: 0.0,
            tick_elapsed_ms: 0.0,
            tick_count: 0,
            last_tick_period_ms: 0,
            debug: WasmDebugState::default(),
            #[cfg(feature = "a11y")]
            aria,
            #[cfg(feature = "a11y")]
            aria_doc,
            raf: Rc::new(RefCell::new(None::<Closure<dyn FnMut(f64)>>)),
            raf_handle: Rc::new(std::cell::Cell::new(0)),
            self_ref: Weak::new(),
            dispose_hook: OneShotDisposeHook::default(),
            disposed: false,
        })
    }

    /// 在 `document.body` 可用后惰性补建 ARIA 镜像。
    ///
    /// 构造函数可能早于 body 解析完成；此时 `aria::init` 返回 `None`。保持
    /// `aria` 为空并在每帧开头重试，既不会让页面启动失败，也不会永久丢失
    /// 无障碍镜像。已经成功初始化时是零分配空操作。
    #[cfg(feature = "a11y")]
    fn ensure_aria(&mut self) {
        if self.aria.is_some() && self.aria_doc.is_some() {
            return;
        }
        let Some((mirror, doc)) = crate::aria::init(
            &crate::aria::container_id_for(&self.instance_id),
            &self.ime_id,
            &self.ime_owner_token,
        ) else {
            return;
        };
        self.aria = Some(mirror);
        self.aria_doc = Some(doc);
    }
}

/// 把语义树推给隐藏的 ARIA DOM（feature `a11y`）。
///
/// **每个成功帧都推**：无障碍树可能与画面不同步——画面可以因软件/硬件渲染
/// 降级而不上屏，但动作参数和语义仍可能变化。`AriaMirror::publish` 自己用
/// 整树指纹去重，未变化时不会碰 DOM。
///
/// 参数取 `Option<&mut _>` / `Option<&_>` 而不是 `&mut WasmState`：调用点正同时
/// 借出 `tree`（它也在 `WasmState` 里），整块可变借用会撞借用检查器。
#[cfg(feature = "a11y")]
fn publish_aria(
    mirror: Option<&mut crate::aria::AriaMirror>,
    doc: Option<&crate::bindings::Document>,
    tree: &UiTree,
) {
    let (Some(mirror), Some(doc)) = (mirror, doc) else {
        return;
    };
    let snapshot = tree.snapshot();
    // 返回 0 是合法结果（整棵树不可见 → 容器被清空），不是错误。
    let _ = mirror.publish(doc, &snapshot);
}

/// 把隐藏 ARIA DOM 排队的激活动作投给真实控件。
///
/// DOM 回调不能碰 `UiTree`，因此只入队；这里在每帧开始、`frame_step` 之前
/// 统一派发。动作产生的命令由紧随其后的 `frame_step` 正常 drain 给 Host。
///
/// 参数在进入控件前按目标节点声明的 [`y901_ui::ActionSpec`] 校验，与
/// `y901_tree_action_for` / `y901-a11y` 的动作语义保持一致。非法参数和未知
/// 带参动作只丢弃本次动作，不 panic，也不会产生命令。
#[cfg(feature = "a11y")]
fn dispatch_aria_actions(mirror: Option<&mut crate::aria::AriaMirror>, tree: &mut UiTree) {
    let Some(mirror) = mirror else {
        return;
    };
    for action in mirror.take_actions_with_args() {
        dispatch_aria_action(tree, action);
    }
}

#[cfg(feature = "a11y")]
fn dispatch_aria_action(tree: &mut UiTree, action: crate::aria::A11yActionWithArgs) {
    let Some(args) = aria_action_args(tree, &action) else {
        return;
    };
    let _ = tree.dispatch_to(
        &action.target,
        &y901_ui::UiEvent::Action {
            name: action.name,
            args,
        },
    );
}

/// 按目标节点声明的动作契约解析并规范化一次 ARIA 动作参数。
///
/// 规则：
/// - 参数必须递归有限（拒绝 `NaN` / `±Infinity`）；
/// - 带参动作只接受声明的参数名，额外键直接拒绝；
/// - `InputKind::None` 只接受空对象；
/// - 只有目标没有显式 `click` 声明时，才保留 DOM 内建无参 `click` 路径；
///   若参数表显式给出合法参数，则按声明校验并携带参数派发；
/// - 没有真实语义节点的虚拟节点只放行浏览器内建的三个无参动作。
#[cfg(feature = "a11y")]
fn aria_action_args(tree: &UiTree, action: &crate::aria::A11yActionWithArgs) -> Option<Json> {
    let empty = action.args == Json::obj();
    let Some(semantics) = tree.node_semantics(&action.target) else {
        // 虚拟无障碍节点由 `a11y_virtual_event` 翻译；浏览器只产生三个内建
        // 无参激活动作，不能因为找不到真实 widget 就回归掉 treeitem 的展开/折叠。
        return (empty && matches!(action.name.as_str(), "click" | "expand" | "collapse"))
            .then_some(Json::obj());
    };
    // 生产者会省略敏感节点的整张参数表，但 DOM 可能来自旧版本或被页面脚本
    // 篡改。派发层按当前 UiTree 语义再拒绝一次：敏感节点只允许无参动作。
    if semantics.sensitive && !empty {
        return None;
    }
    if let Some(spec) = semantics
        .actions
        .iter()
        .find(|spec| spec.name == action.name)
    {
        // 显式声明优先于浏览器内建行为：参数化 click 缺参必须拒绝；
        // `InputKind::None` 仍由严格校验规范化为空对象。
        return y901_a11y::aria::validated_action_args(spec, &action.args);
    }
    // 历史兼容：按钮、复选框等控件不一定把浏览器默认 Click 写进 action 声明。
    // 只放行空参数 Click；任何带参动作都必须有显式声明。
    (empty && action.name == "click").then_some(Json::obj())
}

/// 当前焦点控件是否要求 IME 脱敏。
///
/// 必须走 `node_semantics`：浮层控件不在主树里，`tree.find()` 找不到它们；
/// Popup/Dialog 内的密码框若被误判为普通输入，隐藏 IME 会退回明文 `text`。
fn focused_control_is_sensitive(tree: &UiTree) -> bool {
    tree.focus()
        .and_then(|id| tree.node_semantics(id))
        .map(|semantics| semantics.sensitive)
        .unwrap_or(false)
}

/// 隐藏 IME 是否需要在本次焦点变化时清空桥内容。
///
/// 敏感 A → 敏感 B 的 `type` 都是 `password`，仅比较布尔值会漏掉字段身份变化；
/// 普通字段之间切换则不应清空，避免无谓丢失浏览器 IME 状态。
fn ime_transition_requires_clear(
    previous_focus: Option<&str>,
    previous_sensitive: bool,
    current_focus: Option<&str>,
    current_sensitive: bool,
) -> bool {
    previous_sensitive != current_sensitive
        || (current_sensitive && previous_focus != current_focus)
}

/// 焦点 owner 改变时丢弃上一字段残留的 `compositionend` echo token。
///
/// 浏览器可能把上一个字段的补发 `input` 排到焦点切换之后；若不清 token，
/// 这条旧回声会被当成当前字段的输入。普通 A → B 与敏感切换都必须清。
fn clear_ime_echo_for_focus_change(
    previous_focus: Option<&str>,
    current_focus: Option<&str>,
    last_committed: &RefCell<String>,
) -> bool {
    if previous_focus == current_focus {
        return false;
    }
    last_committed.borrow_mut().clear();
    true
}

/// Advance an IME binding epoch without ever producing the unversioned `0`.
fn next_ime_epoch(current: u64) -> u64 {
    let next = current.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

/// Advance the shared IME binding epoch and return the new value.
fn advance_ime_epoch(epoch: &Cell<u64>) -> u64 {
    let next = next_ime_epoch(epoch.get());
    epoch.set(next);
    next
}

/// Whether an IME event epoch is acceptable for the current binding.
///
/// `0` is the legacy unversioned convention used by tests and old paths; the
/// runtime already treats it as accepted, while versioned events must match
/// the live binding.
fn ime_epoch_is_current(current: u64, epoch: u64) -> bool {
    epoch == 0 || epoch == current
}

#[cfg(test)]
mod ime_epoch_tests {
    use super::{advance_ime_epoch, ime_epoch_is_current, next_ime_epoch};
    use std::cell::Cell;

    #[test]
    fn next_epoch_never_returns_the_unversioned_zero() {
        assert_eq!(next_ime_epoch(0), 1);
        assert_eq!(next_ime_epoch(1), 2);
        assert_eq!(next_ime_epoch(u64::MAX), 1);
    }

    #[test]
    fn advancing_the_shared_cell_invalidates_the_previous_epoch() {
        let epoch = Cell::new(1);
        let next = advance_ime_epoch(&epoch);
        assert_eq!(next, 2);
        assert_eq!(epoch.get(), 2);
        assert!(!ime_epoch_is_current(epoch.get(), 1));
        assert!(ime_epoch_is_current(epoch.get(), 2));
    }

    #[test]
    fn epoch_gate_keeps_legacy_zero_but_rejects_stale_versions() {
        assert!(ime_epoch_is_current(7, 0));
        assert!(ime_epoch_is_current(7, 7));
        assert!(!ime_epoch_is_current(7, 6));
        assert!(!ime_epoch_is_current(7, 8));
    }
}

fn semantic_prop<'a>(semantics: &'a Semantics, key: &str) -> Option<&'a str> {
    semantics
        .props
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// Read the current full-value proxy contract from widget semantics.
///
/// Non-sensitive `TextInput` and `TextArea` may opt into this path. The
/// `multiline` property selects the native proxy kind; a `set_text` action
/// prevents unrelated label actions from being mirrored. Sensitive fields are
/// deliberately excluded and continue through the password `<input>` path.
fn ime_proxy_snapshot(tree: &UiTree) -> Option<ImeProxySnapshot> {
    let focus_id = tree.focus()?;
    let semantics = tree.node_semantics(focus_id)?;
    if semantics.sensitive {
        return None;
    }
    let kind = match semantic_prop(&semantics, "multiline") {
        Some("false") => crate::ime_binding::ProxyKind::Input,
        Some("true") => crate::ime_binding::ProxyKind::TextArea,
        _ => return None,
    };
    if !semantics.actions.iter().any(|spec| spec.name == "set_text") {
        return None;
    }

    let anchor = semantic_prop(&semantics, "anchor")
        .and_then(|value| value.parse().ok())
        .unwrap_or(semantics.value.len());
    let cursor = semantic_prop(&semantics, "cursor")
        .and_then(|value| value.parse().ok())
        .unwrap_or(anchor);
    let text = semantics.value;
    Some(ImeProxySnapshot {
        kind,
        text,
        anchor,
        cursor,
    })
}

/// The active native full-value proxy: a single-line `<input>` or a multiline
/// `<textarea>`. Both expose the same value/selection contract.
#[derive(Clone, Copy)]
enum ImeProxyElement<'a> {
    Input(&'a bindings::HtmlInputElement),
    TextArea(&'a bindings::HtmlTextAreaElement),
}

impl<'a> ImeProxyElement<'a> {
    fn value(self) -> String {
        match self {
            Self::Input(element) => element.value(),
            Self::TextArea(element) => element.value(),
        }
    }

    fn set_value(self, value: &str) {
        match self {
            Self::Input(element) => element.set_value(value),
            Self::TextArea(element) => element.set_value(value),
        }
    }

    fn selection_start(self) -> Option<u32> {
        match self {
            Self::Input(element) => element.selection_start(),
            Self::TextArea(element) => element.selection_start(),
        }
    }

    fn selection_end(self) -> Option<u32> {
        match self {
            Self::Input(element) => element.selection_end(),
            Self::TextArea(element) => element.selection_end(),
        }
    }

    fn selection_direction(self) -> String {
        match self {
            Self::Input(element) => element.selection_direction(),
            Self::TextArea(element) => element.selection_direction(),
        }
    }

    fn set_selection_range(self, start: u32, end: u32, direction: &str) {
        match self {
            Self::Input(element) => element.set_selection_range(start, end, direction),
            Self::TextArea(element) => element.set_selection_range(start, end, direction),
        }
    }
}

/// 读取 hidden proxy 当前选区的文本。
///
/// `start` / `end` 是 DOM 的 UTF-16 code-unit offset。浏览器允许反向选区，
/// 因此先归一化端点；转换到 UTF-8 字节后按 grapheme 边界 snapped，空选区
/// 或两端落在同一 grapheme 内时返回 `None`。
fn selected_proxy_text(value: &str, start: u32, end: u32) -> Option<String> {
    let (start, end) = (start.min(end) as usize, start.max(end) as usize);
    let start = crate::ime_binding::utf16_to_byte_snapped(value, start);
    let end = crate::ime_binding::utf16_to_byte_snapped(value, end);
    if start == end {
        return None;
    }
    value.get(start..end).map(str::to_owned)
}

fn ime_proxy_from_js<'a>(
    input: &'a JsValue,
    textarea: Option<&'a JsValue>,
    kind: crate::ime_binding::ProxyKind,
) -> Option<ImeProxyElement<'a>> {
    match kind {
        crate::ime_binding::ProxyKind::TextArea => textarea
            .map(|value| ImeProxyElement::TextArea(value.unchecked_ref()))
            .or_else(|| Some(ImeProxyElement::Input(input.unchecked_ref()))),
        _ => Some(ImeProxyElement::Input(input.unchecked_ref())),
    }
}

/// Find the single occurrence of `data` in `value` that contains the DOM
/// selection. Repeated composition text is ambiguous unless the selection
/// identifies exactly one occurrence.
fn attached_composition_occurrence(
    value: &str,
    data: &str,
    selection: crate::ime_binding::TextSelection,
) -> Option<usize> {
    if data.is_empty() || data.len() > value.len() {
        return None;
    }
    let mut found = None;
    let mut search_from = 0;
    while search_from <= value.len() - data.len() {
        let Some(offset) = value[search_from..].find(data) else {
            break;
        };
        let start = search_from + offset;
        let end = start + data.len();
        if start <= selection.start() && selection.end() <= end {
            if found.is_some() {
                return None;
            }
            found = Some(start);
        }
        let step = value[start..].chars().next().map_or(1, char::len_utf8);
        search_from = start + step;
    }
    found
}

/// Project a browser composition string plus an optional value-relative
/// selection into the structured preedit contract.
///
/// The event data is always retained as the preedit text. Selection/cursor
/// metadata is attached only when the composition string maps unambiguously
/// into the current proxy value and both endpoints land inside that range.
fn composition_from_attached_selection(
    data: &str,
    value: &str,
    selection: Option<crate::ime_binding::TextSelection>,
) -> Composition {
    let mut composition = Composition::empty();
    if data.is_empty() {
        return composition;
    }
    let Some(selection) = selection else {
        composition.set(data, None, None);
        return composition;
    };
    let Some(start) = attached_composition_occurrence(value, data, selection) else {
        composition.set(data, None, None);
        return composition;
    };
    let (Some(anchor), Some(cursor)) = (
        selection.anchor().checked_sub(start),
        selection.cursor().checked_sub(start),
    ) else {
        composition.set(data, None, None);
        return composition;
    };
    if anchor > data.len() || cursor > data.len() {
        composition.set(data, None, None);
        return composition;
    }
    let selection_start = anchor.min(cursor);
    let selection_end = anchor.max(cursor);
    let selection = (selection_start < selection_end).then_some((selection_start, selection_end));
    composition.set(data, selection, Some(cursor));
    composition
}

fn composition_from_dom_selection(
    data: &str,
    value: &str,
    start: usize,
    end: usize,
    direction: crate::ime_binding::SelectionDirection,
) -> Composition {
    let utf16_len = crate::ime_binding::utf16_len(value);
    if start > utf16_len || end > utf16_len {
        let mut composition = Composition::empty();
        composition.set(data, None, None);
        return composition;
    }
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let selection = crate::ime_binding::selection_from_dom(
        value,
        crate::ime_binding::DomSelection {
            start,
            end,
            direction,
        },
    )
    .ok();
    composition_from_attached_selection(data, value, selection)
}

fn composition_from_ime_proxy(data: &str, proxy: ImeProxyElement<'_>) -> Composition {
    let value = proxy.value();
    match (proxy.selection_start(), proxy.selection_end()) {
        (Some(start), Some(end)) => composition_from_dom_selection(
            data,
            &value,
            start as usize,
            end as usize,
            crate::ime_binding::SelectionDirection::from_dom(&proxy.selection_direction()),
        ),
        _ => composition_from_attached_selection(data, &value, None),
    }
}

fn composition_from_ime_event(
    data: &str,
    kind: crate::ime_binding::ProxyKind,
    editable_owner: Option<&str>,
    input: &JsValue,
    textarea: Option<&JsValue>,
) -> Composition {
    #[cfg(feature = "web-editable-mirror")]
    if kind == crate::ime_binding::ProxyKind::Mirror {
        if let Some(owner) = editable_owner {
            if let Some(mirror) = active_editable_mirror(owner) {
                let (value, selection) = crate::editable_mirror::capture(&mirror);
                return composition_from_attached_selection(data, &value, Some(selection));
            }
        }
        let mut composition = Composition::empty();
        composition.set(data, None, None);
        return composition;
    }
    #[cfg(not(feature = "web-editable-mirror"))]
    let _ = editable_owner;
    match ime_proxy_from_js(input, textarea, kind) {
        Some(proxy) => composition_from_ime_proxy(data, proxy),
        None => composition_from_attached_selection(data, "", None),
    }
}

fn set_ime_proxy_hidden(element: &bindings::Element, hidden: bool) {
    if hidden {
        element.set_attribute("aria-hidden", "true");
    } else if element.get_attribute("aria-hidden").is_some() {
        element.remove_attribute("aria-hidden");
    }
}

/// Capture the hidden proxy's complete value and selection into the pending
/// queue. Empty values are valid: deleting the last character is a real edit.
fn queue_ime_proxy_edit(
    proxy: ImeProxyElement<'_>,
    focus_id: &RefCell<Option<String>>,
    pending: &RefCell<Option<PendingImeEdit>>,
    events: &RefCell<VecDeque<RawEvent>>,
) -> bool {
    let Some(focus_id) = focus_id.borrow().clone() else {
        return false;
    };
    let text = proxy.value();
    let utf16_len = crate::ime_binding::utf16_len(&text) as u32;
    let start = proxy.selection_start().unwrap_or(utf16_len) as usize;
    let end = proxy.selection_end().unwrap_or(utf16_len) as usize;
    let direction = crate::ime_binding::SelectionDirection::from_dom(&proxy.selection_direction());
    let selection = crate::ime_binding::selection_from_dom_snapped(
        &text,
        crate::ime_binding::DomSelection {
            start,
            end,
            direction,
        },
    );
    *pending.borrow_mut() = Some(PendingImeEdit {
        focus_id,
        text,
        anchor: selection.anchor(),
        cursor: selection.cursor(),
    });
    // 全量快照已经包含提交后的权威全文；同批尚未派发的旧 preedit 事件不能
    // 再在快照之后把已清空的预编辑串挂回来。
    events.borrow_mut().retain(|event| {
        !matches!(
            event,
            RawEvent::Ime {
                composition: true,
                ..
            } | RawEvent::ImePreedit { .. }
                | RawEvent::ImeDelete { .. }
                | RawEvent::ImeReplace { .. }
        )
    });
    true
}

/// Plan one controlled surrounding delete from the focused widget snapshot and
/// the active hidden proxy's complete DOM value/selection.
///
/// The DOM proxy holds the full value while the widget snapshot is bounded;
/// [`crate::ime_binding::plan_browser_delete`] verifies that the proxy value
/// matches the snapshot window and that the DOM caret exactly matches the
/// snapshot selection before producing a revision-bound request.
#[allow(clippy::too_many_arguments)]
fn plan_proxy_delete_request(
    tree: &UiTree,
    proxy_kind: crate::ime_binding::ProxyKind,
    epoch: u64,
    document: &str,
    start_utf16: usize,
    end_utf16: usize,
    direction: crate::ime_binding::SelectionDirection,
    input_type: &str,
) -> Option<y901_ui::TextStoreDeleteRequest> {
    let snapshot =
        tree.focused_ime_text_store_snapshot(crate::ime_binding::web_delete_capabilities())?;
    crate::ime_binding::plan_browser_delete(
        &snapshot,
        document,
        proxy_kind,
        epoch,
        input_type,
        start_utf16,
        end_utf16,
        direction,
    )
}

/// Whether an identical surrounding-delete is already queued for the current
/// frame.
///
/// A second `beforeinput` observed before the next frame still sees the same
/// widget revision/cursor. Enqueuing a second request would fail at dispatch;
/// instead the caller must let the browser perform that deletion so the
/// following `input` full-value snapshot supersedes the queued transaction.
/// This keeps rapid same-frame Backspace/Delete presses from collapsing into a
/// single deletion.
fn duplicate_pending_delete(
    events: &VecDeque<RawEvent>,
    request: &y901_ui::TextStoreDeleteRequest,
) -> bool {
    events.iter().any(|event| match event {
        RawEvent::ImeDelete { request: pending } => {
            pending.revision() == request.revision()
                && pending.epoch() == request.epoch()
                && pending.cursor() == request.cursor()
                && pending.range() == request.range()
        }
        _ => false,
    })
}

#[cfg(feature = "web-editable-mirror")]
fn editable_mirror_event_target(val: &JsValue, owner: &str) -> Option<bindings::Element> {
    let event: &bindings::Event = val.unchecked_ref();
    let target: bindings::Element = event.target().dyn_into().ok()?;
    (target
        .get_attribute(crate::aria::EDITABLE_OWNER_ATTR)
        .as_deref()
        == Some(owner))
    .then_some(target)
}

/// Capture the complete text/selection snapshot of the focused mirror node.
///
/// Unlike the native proxy path, `contenteditable` has no `value` property; the
/// DOM Range is the only authoritative source for deletion, replacement and
/// composition commits.
#[cfg(feature = "web-editable-mirror")]
fn queue_editable_mirror_edit(
    mirror: &bindings::Element,
    focus_id: &RefCell<Option<String>>,
    pending: &RefCell<Option<PendingImeEdit>>,
    events: &RefCell<VecDeque<RawEvent>>,
) -> bool {
    let Some(focus_id) = focus_id.borrow().clone() else {
        return false;
    };
    let (text, selection) = crate::editable_mirror::capture(mirror);
    *pending.borrow_mut() = Some(PendingImeEdit {
        focus_id,
        text,
        anchor: selection.anchor(),
        cursor: selection.cursor(),
    });
    // 与原生代理相同：提交后的 full-value snapshot 必须淘汰旧 preedit 事件。
    events.borrow_mut().retain(|event| {
        !matches!(
            event,
            RawEvent::Ime {
                composition: true,
                ..
            } | RawEvent::ImePreedit { .. }
                | RawEvent::ImeDelete { .. }
                | RawEvent::ImeReplace { .. }
        )
    });
    true
}

/// Plain-text-only gate for the experimental editable mirror.
///
/// Paste/drop and rich-text/format commands stay on the framework's clipboard
/// or are refused. Paragraph/line-break input always belongs to the framework's
/// `KeyDown Enter` handling, so the browser default is refused even for
/// multiline `TextArea` mirrors; a multiline `insertText` payload may still
/// contain newlines for replacements and IME commits.
#[cfg(feature = "web-editable-mirror")]
fn editable_beforeinput_is_blocked(input_type: &str, data: Option<&str>, multiline: bool) -> bool {
    if input_type.starts_with("format")
        || matches!(
            input_type,
            "insertFromPaste" | "insertFromDrop" | "historyUndo" | "historyRedo"
        )
    {
        return true;
    }
    if matches!(input_type, "insertParagraph" | "insertLineBreak") {
        return true;
    }
    data.is_some_and(|text| {
        !multiline
            && text
                .chars()
                .any(|ch| matches!(ch, '\r' | '\n' | '\u{2028}' | '\u{2029}'))
    })
}

#[cfg(feature = "web-editable-mirror")]
fn clear_editable_mirror_attrs(element: &bindings::Element) {
    for name in [
        "contenteditable",
        "tabindex",
        "style",
        "spellcheck",
        "autocapitalize",
        "autocorrect",
        "autocomplete",
        crate::aria::EDITABLE_OWNER_ATTR,
        crate::editable_mirror::TAIL_SENTINEL_ATTR,
    ] {
        if element.get_attribute(name).is_some() {
            element.remove_attribute(name);
        }
    }
}

#[cfg(feature = "web-editable-mirror")]
struct EditableMirrorBridge<'a> {
    canvas: &'a bindings::HtmlCanvasElement,
    input: Option<&'a JsValue>,
    textarea: Option<&'a JsValue>,
    focus_sensitive: &'a Cell<bool>,
    focus_id: &'a RefCell<Option<String>>,
    last_committed: &'a RefCell<String>,
    composing: &'a Cell<bool>,
    value_proxy: &'a Cell<bool>,
    proxy_kind: &'a Cell<crate::ime_binding::ProxyKind>,
    last_mirror: &'a RefCell<Option<bindings::Element>>,
    ime_epoch: &'a Cell<u64>,
}

#[cfg(feature = "web-editable-mirror")]
fn leave_editable_mirror(
    tree: &UiTree,
    bridge: &EditableMirrorBridge<'_>,
    owner: &str,
    previous: &bindings::Element,
) {
    advance_ime_epoch(bridge.ime_epoch);
    let input_element: Option<&bindings::Element> = bridge.input.map(|value| value.unchecked_ref());
    let textarea_element: Option<&bindings::Element> =
        bridge.textarea.map(|value| value.unchecked_ref());
    let active_ours = focus_is_ours(bridge.canvas, input_element, textarea_element, Some(owner));
    let previous_active = active_is_element(previous);
    let snapshot = ime_proxy_snapshot(tree);
    let sensitive = focused_control_is_sensitive(tree);
    let target_kind = snapshot
        .as_ref()
        .map_or(crate::ime_binding::ProxyKind::Input, |snapshot| {
            snapshot.kind
        });

    if let Some(input) = input_element {
        let input = input.unchecked_ref::<bindings::HtmlInputElement>();
        input.set_type(if sensitive { "password" } else { "text" });
        if sensitive {
            input.set_value("");
        }
        if let Some(textarea) = textarea_element {
            textarea
                .unchecked_ref::<bindings::HtmlTextAreaElement>()
                .set_value("");
        }
    }

    if snapshot.is_some() {
        match target_kind {
            crate::ime_binding::ProxyKind::TextArea => {
                if let (Some(input), Some(textarea)) = (input_element, textarea_element) {
                    set_ime_proxy_hidden(input, true);
                    set_ime_proxy_hidden(textarea, false);
                }
            }
            _ => {
                if let Some(textarea) = textarea_element {
                    set_ime_proxy_hidden(textarea, true);
                }
                if let Some(input) = input_element {
                    set_ime_proxy_hidden(input, false);
                }
            }
        }
    }

    if active_ours || previous_active {
        if snapshot.is_some() {
            match target_kind {
                crate::ime_binding::ProxyKind::TextArea if textarea_element.is_some() => {
                    if let Some(textarea) = textarea_element {
                        textarea
                            .unchecked_ref::<bindings::HtmlTextAreaElement>()
                            .focus();
                    }
                }
                _ => {
                    if let Some(input) = input_element {
                        input.unchecked_ref::<bindings::HtmlInputElement>().focus();
                    }
                }
            }
        } else if let Some(input) = input_element {
            set_ime_proxy_hidden(input, false);
            input.unchecked_ref::<bindings::HtmlInputElement>().focus();
        }
    }

    clear_editable_mirror_attrs(previous);
    bridge.focus_sensitive.set(sensitive);
    bridge.value_proxy.set(false);
    bridge.proxy_kind.set(target_kind);
    bridge.composing.set(false);
    bridge.last_committed.borrow_mut().clear();
    bridge.last_mirror.borrow_mut().take();
}

/// Keep the experimental editable ARIA mirror in sync with framework focus.
///
/// Returns `true` only while the mirror is the single editable focus surface.
/// Falling back to the hidden native proxy is always intentional: sensitive
/// controls and non-text focus never enter this path.
#[cfg(feature = "web-editable-mirror")]
fn sync_editable_mirror(
    tree: &UiTree,
    aria: Option<&crate::aria::AriaMirror>,
    bridge: EditableMirrorBridge<'_>,
    owner: &str,
) -> bool {
    let snapshot = ime_proxy_snapshot(tree).filter(|snapshot| {
        matches!(
            snapshot.kind,
            crate::ime_binding::ProxyKind::Input | crate::ime_binding::ProxyKind::TextArea
        )
    });
    let target = aria
        .and_then(crate::aria::AriaMirror::editable_focus)
        .filter(|element| element.is_connected())
        .filter(|_| snapshot.is_some());
    let previous = bridge.last_mirror.borrow().as_ref().map(clone_element);

    let Some(target) = target else {
        if let Some(previous) = previous.as_ref() {
            leave_editable_mirror(tree, &bridge, owner, previous);
        }
        return false;
    };
    let Some(snapshot) = snapshot else {
        return false;
    };
    let multiline = snapshot.kind == crate::ime_binding::ProxyKind::TextArea;

    let input_element: Option<&bindings::Element> = bridge.input.map(|value| value.unchecked_ref());
    let textarea_element: Option<&bindings::Element> =
        bridge.textarea.map(|value| value.unchecked_ref());
    let active_ours = focus_is_ours(bridge.canvas, input_element, textarea_element, Some(owner));
    let previous_active = previous.as_ref().is_some_and(active_is_element);

    // 焦点可能被同页另一个 runtime 的可编辑镜像拿走。此实例的语义树仍把该
    // 控件标记为 focused，但浏览器真实焦点已不在我们拥有的任何节点上；继续
    // 保留 contenteditable/owner 会让同一时刻出现两个“可编辑镜像”。这里不
    // 抢焦点，只退出本实例的镜像面，等用户再次点回本 canvas 时重新进入。
    if !active_ours && !previous_active {
        if let Some(previous) = previous.as_ref() {
            leave_editable_mirror(tree, &bridge, owner, previous);
        }
        return false;
    }

    for (name, value) in [
        ("contenteditable", "plaintext-only"),
        ("tabindex", "-1"),
        ("spellcheck", "false"),
        ("autocapitalize", "off"),
        ("autocorrect", "off"),
        ("autocomplete", "off"),
        (crate::aria::EDITABLE_OWNER_ATTR, owner),
    ] {
        if target.get_attribute(name).as_deref() != Some(value) {
            target.set_attribute(name, value);
        }
    }
    if multiline {
        let style = "white-space:pre-wrap";
        if target.get_attribute("style").as_deref() != Some(style) {
            target.set_attribute("style", style);
        }
    }

    if !active_is_element(&target) && (active_ours || previous_active) {
        target.focus();
    }

    if let Some(input) = input_element {
        let input = input.unchecked_ref::<bindings::HtmlInputElement>();
        input.set_type("text");
        input.set_value("");
    }
    if let Some(textarea) = textarea_element {
        textarea
            .unchecked_ref::<bindings::HtmlTextAreaElement>()
            .set_value("");
    }

    let focus_changed = {
        let mut last_focus = bridge.focus_id.borrow_mut();
        let changed = last_focus.as_deref() != tree.focus();
        if changed {
            *last_focus = tree.focus().map(str::to_string);
        }
        changed
    };
    let mirror_changed = previous
        .as_ref()
        .is_none_or(|previous| !previous.is_same_node(&target));
    if focus_changed || mirror_changed {
        advance_ime_epoch(bridge.ime_epoch);
        bridge.composing.set(false);
        bridge.last_committed.borrow_mut().clear();
    }
    bridge.focus_sensitive.set(false);
    bridge.value_proxy.set(true);
    bridge.proxy_kind.set(crate::ime_binding::ProxyKind::Mirror);

    if let Some(previous) = previous.as_ref() {
        if !previous.is_same_node(&target) {
            clear_editable_mirror_attrs(previous);
        }
    }

    if let Some(input) = input_element {
        set_ime_proxy_hidden(input, true);
    }
    if let Some(textarea) = textarea_element {
        set_ime_proxy_hidden(textarea, true);
    }

    *bridge.last_mirror.borrow_mut() = Some(clone_element(&target));

    if !bridge.composing.get() {
        if let Some(aria) = aria {
            aria.pause_content_observer();
            let _ = crate::editable_mirror::sync_value_and_selection(
                &target,
                &snapshot.text,
                snapshot.anchor,
                snapshot.cursor,
            );
            aria.resume_content_observer();
        }
    }
    true
}

/// Apply at most one full-value snapshot to the focus that captured it.
///
/// Returns `true` whenever a pending edit was consumed, including stale edits
/// that were dropped because focus changed before the frame ran.
fn apply_pending_ime_edit(tree: &mut UiTree, pending: &RefCell<Option<PendingImeEdit>>) -> bool {
    let Some(edit) = pending.borrow_mut().take() else {
        return false;
    };
    if tree.focus() != Some(edit.focus_id.as_str()) {
        return true;
    }
    let args = Json::obj()
        .set("text", edit.text)
        .set("anchor", edit.anchor)
        .set("cursor", edit.cursor);
    let _ = tree.dispatch_to(
        &edit.focus_id,
        &UiEvent::Action {
            name: "set_text_selection".to_string(),
            args,
        },
    );
    true
}

/// Shared cells the DOM bridge needs while the UI tree is mutably borrowed.
struct ImeDomBridge<'a> {
    canvas: &'a bindings::HtmlCanvasElement,
    input: Option<&'a JsValue>,
    textarea: Option<&'a JsValue>,
    focus_sensitive: &'a Cell<bool>,
    focus_id: &'a RefCell<Option<String>>,
    last_committed: &'a RefCell<String>,
    composing: &'a Cell<bool>,
    value_proxy: &'a Cell<bool>,
    proxy_kind: &'a Cell<crate::ime_binding::ProxyKind>,
    ime_epoch: &'a Cell<u64>,
    dpr: f32,
}

/// 把插入符锚点（画布内**设备像素**）换算成隐藏 IME 代理的视口 CSS 坐标。
///
/// 隐藏代理使用 `position: fixed`，`left/top` 是视口 CSS 像素；而
/// [`UiTree::focused_ime_anchor`] 返回的是画布客户区设备像素。因此既要除以
/// `devicePixelRatio`，也要加上画布自身的视口偏移 —— 画布不在页面左上角时
/// 少加这一项会让候选窗整体偏到左上。
///
/// 非有限输入返回 `None`：NaN/Inf 写进 `style.left` 会被浏览器静默丢弃，
/// 但随后读取 `getPropertyValue` 又会得到空串，导致每帧重复写入；
/// 直接跳过本帧更安全。`dpr` 非有限或 `<= 0` 时退化为 `1.0`，
/// 与 [`WasmState::dpr`] 的规整口径一致。
fn ime_proxy_viewport_position(
    canvas_left: f64,
    canvas_top: f64,
    dpr: f32,
    anchor: Pos,
) -> Option<(f64, f64)> {
    if !canvas_left.is_finite() || !canvas_top.is_finite() {
        return None;
    }
    let anchor_x = f64::from(anchor.x);
    let anchor_y = f64::from(anchor.y);
    if !anchor_x.is_finite() || !anchor_y.is_finite() {
        return None;
    }
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        f64::from(dpr)
    } else {
        1.0
    };
    let left = canvas_left + anchor_x / dpr;
    let top = canvas_top + anchor_y / dpr;
    if left.is_finite() && top.is_finite() {
        Some((left, top))
    } else {
        None
    }
}

/// 单条 CSS 长度值；`px` 是 IME 代理唯一的长度单位。
fn ime_proxy_css_px(value: f64) -> String {
    format!("{value}px")
}

/// 只在值确实变化时写 `style.left/top`，避免每帧触发一次样式失效。
fn set_ime_proxy_position(element: &bindings::Element, left: f64, top: f64) {
    let style = element.style();
    let left = ime_proxy_css_px(left);
    let top = ime_proxy_css_px(top);
    if style.get_property_value("left") != left {
        style.set_property("left", &left);
    }
    if style.get_property_value("top") != top {
        style.set_property("top", &top);
    }
}

/// 让当前活跃的隐藏 IME 代理跟随框架插入符。
///
/// 组字期间也要定位：候选窗由浏览器绘制，位置只取决于代理元素，
/// 不取决于 Rust 侧是否回写 value/selection。
fn position_ime_proxy(
    tree: &UiTree,
    canvas: &bindings::HtmlCanvasElement,
    input: &bindings::HtmlInputElement,
    textarea: Option<&bindings::HtmlTextAreaElement>,
    kind: crate::ime_binding::ProxyKind,
    dpr: f32,
) {
    let Some(anchor) = tree.focused_ime_anchor() else {
        return;
    };
    let rect = canvas.bounding_client_rect();
    let Some((left, top)) = ime_proxy_viewport_position(rect.left(), rect.top(), dpr, anchor)
    else {
        return;
    };
    let element: &bindings::Element = match kind {
        crate::ime_binding::ProxyKind::TextArea => match textarea {
            Some(textarea) => textarea.unchecked_ref(),
            None => return,
        },
        _ => input.unchecked_ref(),
    };
    set_ime_proxy_position(element, left, top);
}

/// Keep the hidden IME input aligned with framework focus, value and selection.
///
/// **Safety boundary:** `type=password` only guarantees that the browser
/// accessibility tree does not expose `value`; same-origin page scripts can
/// still read it, matching a native password input. Non-sensitive single-line
/// text and multiline `TextArea` mirror their full value through the matching
/// native proxy. Sensitive controls stay on the password `<input>` path and
/// never receive a full-value mirror.
fn sync_ime_bridge(tree: &UiTree, bridge: ImeDomBridge<'_>, refresh: bool) {
    if !refresh {
        return;
    }

    let focus_id = tree.focus();
    let sensitive = focused_control_is_sensitive(tree);
    let previous_sensitive = bridge.focus_sensitive.replace(sensitive);
    let (needs_clear, focus_changed) = {
        let mut last_focus = bridge.focus_id.borrow_mut();
        let focus_changed =
            clear_ime_echo_for_focus_change(last_focus.as_deref(), focus_id, bridge.last_committed);
        let needs_clear = ime_transition_requires_clear(
            last_focus.as_deref(),
            previous_sensitive,
            focus_id,
            sensitive,
        );
        if focus_changed {
            *last_focus = focus_id.map(str::to_string);
        }
        (needs_clear, focus_changed)
    };

    let snapshot = if sensitive {
        None
    } else {
        ime_proxy_snapshot(tree)
    };
    let target_kind = snapshot
        .as_ref()
        .map_or(crate::ime_binding::ProxyKind::Input, |snapshot| {
            snapshot.kind
        });
    let active_proxy = snapshot.is_some();
    let was_proxy = bridge.value_proxy.replace(active_proxy);
    let previous_kind = bridge.proxy_kind.get();
    let active_kind = if sensitive {
        crate::ime_binding::ProxyKind::Input
    } else {
        target_kind
    };
    let binding_changed = focus_changed
        || previous_sensitive != sensitive
        || previous_kind != active_kind
        || was_proxy != active_proxy;
    if binding_changed {
        advance_ime_epoch(bridge.ime_epoch);
        bridge.composing.set(false);
        bridge.last_committed.borrow_mut().clear();
    }

    let Some(input_js) = bridge.input else {
        bridge.value_proxy.set(false);
        return;
    };
    let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
    let textarea: Option<&bindings::HtmlTextAreaElement> =
        bridge.textarea.map(|value| value.unchecked_ref());

    // 候选窗锚点跟随插入符。敏感控件与普通控件都走隐藏代理，
    // 只是 value 镜像策略不同；位置计算与敏感性无关。
    position_ime_proxy(
        tree,
        bridge.canvas,
        input,
        textarea,
        active_kind,
        bridge.dpr,
    );

    let set_hidden = |active: crate::ime_binding::ProxyKind| {
        let input_hidden = active == crate::ime_binding::ProxyKind::TextArea;
        let input_element: &bindings::Element = input.unchecked_ref();
        set_ime_proxy_hidden(input_element, input_hidden);
        if let Some(textarea) = textarea {
            let element: &bindings::Element = textarea.unchecked_ref();
            set_ime_proxy_hidden(element, !input_hidden);
        }
    };
    // 先把新代理从无障碍树中恢复，再迁移焦点，最后隐藏旧代理。
    // Chrome 会拒绝给仍持有焦点的旧代理设置 aria-hidden=true。
    let reveal = |active: crate::ime_binding::ProxyKind| {
        if active == crate::ime_binding::ProxyKind::TextArea {
            if let Some(textarea) = textarea {
                let element: &bindings::Element = textarea.unchecked_ref();
                set_ime_proxy_hidden(element, false);
            }
        } else {
            let element: &bindings::Element = input.unchecked_ref();
            set_ime_proxy_hidden(element, false);
        }
    };

    if sensitive {
        reveal(crate::ime_binding::ProxyKind::Input);
        if previous_kind == crate::ime_binding::ProxyKind::TextArea {
            if let Some(textarea) = textarea {
                let element: &bindings::Element = textarea.unchecked_ref();
                if active_is_element(element) {
                    input.focus();
                }
            }
        }
        if previous_kind != crate::ime_binding::ProxyKind::Input {
            bridge.proxy_kind.set(crate::ime_binding::ProxyKind::Input);
            bridge.composing.set(false);
        }
        if needs_clear || previous_kind != crate::ime_binding::ProxyKind::Input {
            input.set_type("password");
            // Programmatic assignment does not emit an input event.
            input.set_value("");
            if let Some(textarea) = textarea {
                textarea.set_value("");
            }
        }
        set_hidden(crate::ime_binding::ProxyKind::Input);
        return;
    }

    if previous_sensitive {
        input.set_type("text");
    }

    let Some(snapshot) = snapshot else {
        reveal(crate::ime_binding::ProxyKind::Input);
        if previous_kind == crate::ime_binding::ProxyKind::TextArea {
            if let Some(textarea) = textarea {
                let element: &bindings::Element = textarea.unchecked_ref();
                if active_is_element(element) {
                    input.focus();
                }
            }
        }
        if previous_kind != crate::ime_binding::ProxyKind::Input {
            bridge.proxy_kind.set(crate::ime_binding::ProxyKind::Input);
            bridge.composing.set(false);
            if let Some(textarea) = textarea {
                textarea.set_value("");
            }
        }
        if was_proxy || previous_sensitive {
            input.set_value("");
            if let Some(textarea) = textarea {
                textarea.set_value("");
            }
        }
        set_hidden(crate::ime_binding::ProxyKind::Input);
        return;
    };

    // During composition the browser owns the hidden proxy's value and
    // selection. Writing the widget state here would erase the candidate
    // string before `compositionend`.
    if bridge.composing.get() {
        return;
    }

    if target_kind != previous_kind {
        bridge.composing.set(false);
        bridge.last_committed.borrow_mut().clear();
        match previous_kind {
            crate::ime_binding::ProxyKind::TextArea => {
                if let Some(textarea) = textarea {
                    textarea.set_value("");
                }
            }
            _ => input.set_value(""),
        }
        bridge.proxy_kind.set(target_kind);
    }

    let proxy = match target_kind {
        crate::ime_binding::ProxyKind::TextArea => {
            let Some(textarea) = textarea else {
                bridge.value_proxy.set(false);
                bridge.proxy_kind.set(crate::ime_binding::ProxyKind::Input);
                input.set_value("");
                set_hidden(crate::ime_binding::ProxyKind::Input);
                return;
            };
            if previous_kind != crate::ime_binding::ProxyKind::TextArea {
                reveal(crate::ime_binding::ProxyKind::TextArea);
                textarea.focus();
            }
            set_hidden(crate::ime_binding::ProxyKind::TextArea);
            ImeProxyElement::TextArea(textarea)
        }
        _ => {
            if previous_kind == crate::ime_binding::ProxyKind::TextArea {
                reveal(crate::ime_binding::ProxyKind::Input);
                input.focus();
            }
            set_hidden(crate::ime_binding::ProxyKind::Input);
            ImeProxyElement::Input(input)
        }
    };

    let text_len = crate::ime_binding::utf16_len(&snapshot.text);
    let start = crate::ime_binding::byte_to_utf16_snapped(
        &snapshot.text,
        snapshot.anchor.min(snapshot.cursor),
    );
    let end = crate::ime_binding::byte_to_utf16_snapped(
        &snapshot.text,
        snapshot.anchor.max(snapshot.cursor),
    );
    let direction = if snapshot.cursor < snapshot.anchor {
        "backward"
    } else if snapshot.cursor > snapshot.anchor {
        "forward"
    } else {
        "none"
    };
    let start_u32 = start.min(u32::MAX as usize) as u32;
    let end_u32 = end.min(u32::MAX as usize) as u32;

    let value_changed = proxy.value() != snapshot.text;
    if value_changed {
        proxy.set_value(&snapshot.text);
    }
    // Chrome may report a collapsed selection as `forward` even after
    // `setSelectionRange(..., "none")`; direction is only meaningful when the
    // endpoints differ, so do not rewrite the same caret every frame.
    let collapsed = start_u32 == end_u32;
    let selection_matches = proxy.selection_start() == Some(start_u32)
        && proxy.selection_end() == Some(end_u32)
        && (collapsed || proxy.selection_direction() == direction);
    if value_changed || !selection_matches {
        proxy.set_selection_range(start_u32, end_u32, direction);
    }
    debug_assert!(end <= text_len);
}

/// 浏览器端运行时。`run` 与 rAF 循环在 S1-b 实现。
pub struct WasmRuntime {
    /// 共享状态（rAF 回调通过 `Rc` 克隆持有）。
    pub state: Rc<RefCell<WasmState>>,
}

impl WasmRuntime {
    /// 从一个 canvas 构造运行时。
    pub fn new(canvas: HtmlCanvasElement) -> Result<Self, String> {
        Self::new_with_id(canvas, "")
    }

    /// 用显式实例 id 构造运行时。
    ///
    /// 同一页面挂多个 canvas 时必须使用不同 id；每个实例拥有独立的
    /// IME 元素、事件缓冲、焦点路由、ARIA 容器与 rAF 生命周期。
    pub fn new_with_id(canvas: HtmlCanvasElement, instance_id: &str) -> Result<Self, String> {
        let state = Rc::new(RefCell::new(WasmState::new_with_id(canvas, instance_id)?));
        state.borrow_mut().self_ref = Rc::downgrade(&state);
        Ok(Self { state })
    }

    /// 把 `host` 与建好的 `tree` 装进状态，准备出帧。
    ///
    /// 这里**只做装载**：rAF 循环的调度器留到下一次提交（见 `docs/WASM.md` S1-b 拆分）。
    pub fn install(&mut self, host: Box<dyn Host>, tree: UiTree) -> Result<(), String> {
        self.install_with_theme(host, tree, None, None)
    }

    /// 装载 host/tree，并应用启动主题与主题跟随模式。
    ///
    /// `theme` 为 `Options::resolved_theme(..)` 的结果；`None` 表示保留
    /// `WasmState` 构造时的默认深色主题。
    fn install_with_theme(
        &mut self,
        host: Box<dyn Host>,
        mut tree: UiTree,
        theme: Option<y901_ui::theme::Theme>,
        theme_mode: Option<y901_ui::theme::ThemeMode>,
    ) -> Result<(), String> {
        let mut state = self
            .state
            .try_borrow_mut()
            .map_err(|_| "WasmRuntime 状态被重入借用".to_string())?;
        if state.disposed {
            return Err("WasmRuntime 已销毁，不能重新 install".to_string());
        }
        state.theme_mode = theme_mode;
        state.theme_change_pending.set(false);
        if let Some(theme) = theme {
            state.soft.set_theme(theme)?;
            if let Some(gpu) = state.gpu.as_mut() {
                gpu.set_theme(theme);
            }
        }
        state.host = Some(host);
        // Web 的 Tab 出口交给浏览器顺序焦点：树内到边界必须 `Leave`，
        // 不能在 dispatch 时回绕到第一个控件。
        tree.set_tab_wrap(false);
        state.tree = Some(tree);

        // **首次布局**：桌面在 `run_loop` 前有 `window.resize(&mut tree)`，
        // wasm 侧一直缺这一步 —— 组件 rect 全是 0，首帧 `dirty` 为空，
        // `render` 直接返回 `Skipped`，canvas 只剩页面 CSS 底色（看上去全黑）。
        //
        // 为何要解构：`tree.layout(..., &soft)` 同时可变借用 `tree` 与不可变借用 `soft`，
        // 两者同属一个结构体，只能分开借。
        {
            let WasmState {
                canvas, soft, tree, ..
            } = &mut *state;
            if let Some(tree) = tree.as_mut() {
                let (w, h) = (canvas.width(), canvas.height());
                tree.layout(Size::new(w as f32, h as f32), soft);
                // 布局完后必须标脏：否则首帧仍然会被判为 `Skipped`。
                tree.invalidate_all();
            }
        }

        // **P1：挂鼠标/滚轮监听器**。用 `listeners` 是否为空做幂等守卫：
        // 重复 `install()` 不会把同一事件注册两遍（否则每次移动会产生双倍事件）。
        install_listeners(&mut state)?;
        Ok(())
    }

    /// 装上 host/tree 并启动 rAF 循环；立即返回（不阻塞，见 `docs/WASM.md` D2）。
    pub fn run(
        &mut self,
        host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
    ) -> Result<(), String> {
        self.install(host, build())?;
        schedule_frame(Rc::clone(&self.state));
        Ok(())
    }

    /// 与 [`WasmRuntime::run`] 相同，但接受已由 `Options` 解析的主题。
    fn run_with_theme(
        &mut self,
        host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        theme: Option<y901_ui::theme::Theme>,
        theme_mode: Option<y901_ui::theme::ThemeMode>,
    ) -> Result<(), String> {
        self.install_with_theme(host, build(), theme, theme_mode)?;
        schedule_frame(Rc::clone(&self.state));
        Ok(())
    }

    /// 推一帧：把 `tree` / `host` 借出来，套上 `WasmWindow` 薄包装，交给 `frame_step`。
    ///
    /// **为什么单独暴露**：rAF 回调与测试都调它；`try_borrow_mut` 防同帧重入。
    pub fn tick(&mut self) -> Result<FrameStats, String> {
        let mut state = self
            .state
            .try_borrow_mut()
            .map_err(|_| "WasmRuntime 状态被重入借用".to_string())?;
        run_frame(&mut state, 16.0)
    }
}

/// 执行一帧，并在失败或成功后都保持调试观测一致。
///
/// rAF 与手动 `tick()` 共用这一入口，避免两条路径的统计/错误记录逐渐分叉。
/// 成功帧若已批准关闭或强制终止，会在调试记录写完后销毁 runtime；错误帧
/// 保持 rAF 继续，由调用方从调试快照读取失败原因。
fn run_frame(state: &mut WasmState, dt_ms: f64) -> Result<FrameStats, String> {
    let stats_enabled = state.debug.stats_enabled;
    state.present.set_debug_stats(stats_enabled);
    let sequence = state.debug.frames.wrapping_add(1);
    state.debug.frames = sequence;

    // 让“整帧”包含尺寸/光标等帧前收尾；分阶段计时仍由各自路径负责。
    let total_start = render_stats::mark(stats_enabled);
    state.apply_pending();
    let mut stats = stats_enabled.then(|| RenderStats::new(sequence, BackendKind::Web));
    let outcome = frame_once(state, dt_ms, stats.as_mut());
    let total = render_stats::since(total_start);

    match outcome {
        Ok((frame, input, backend_stats)) => {
            // Tick 在渲染之后派发：与桌面 `run_loop` 的顺序一致。组件因此产生的脏区
            // 会在下一帧被局部光栅化 + 上屏；rAF 本身每帧都在跑，不需要额外调度。
            advance_tick(state, dt_ms, &frame);
            state.debug.input.accumulate(input);
            if let Some(stats) = stats.as_mut() {
                stats.merge_backend(backend_stats);
                stats.presented = frame.presented;
                if let Some(total) = total {
                    stats.stages.set(StageId::TotalFrame, total);
                }
                // Web 没有原生的阻塞式 `present_blocking`；`canvas_blit` 是
                // 最接近的上屏等价阶段。显式记录阶段名，避免冒充原生字段。
                let present_us = stats
                    .stages
                    .get(StageId::CanvasBlit)
                    .map(|duration| duration.as_micros() as u64);
                if let Some((profile, total)) = state.debug.profile.as_mut().zip(total) {
                    profile.record_with_stats(
                        total.as_micros() as u64,
                        FrameMeta {
                            had_work: frame.had_work,
                            need_layout: frame.need_layout,
                            total_us: total.as_micros() as u64,
                            present_us,
                            present_stage: present_us.map(|_| StageId::CanvasBlit.name()),
                            presented: frame.presented,
                        },
                        Some(&*stats),
                    );
                }
                state.debug.last_render_stats = Some(*stats);
            } else {
                state.debug.last_render_stats = None;
            }
            state.debug.last_frame = WasmDebugFrame {
                sequence,
                dt_ms,
                had_work: frame.had_work,
                need_layout: frame.need_layout,
                presented: frame.presented,
                close_requested: frame.close_requested,
                input,
                error: None,
            };
            if should_dispose_after_frame(&frame) {
                state.dispose();
            }
            Ok(frame)
        }
        Err(error) => {
            state.debug.last_render_stats = None;
            state.debug.last_frame = WasmDebugFrame {
                sequence,
                dt_ms,
                error: Some(error.clone()),
                ..WasmDebugFrame::default()
            };
            Err(error)
        }
    }
}

/// 本帧是否已批准或强制终止运行时。
///
/// 仅 `close_requested` 表示关闭意图被 Host 否决，rAF 循环必须继续。
fn should_dispose_after_frame(frame: &FrameStats) -> bool {
    frame.close_approved || frame.forced_close
}

/// Tick 累加是否到期。抽成纯函数便于在宿主机单测，不依赖 DOM / wasm。
fn tick_due(elapsed_ms: f64, period_ms: u32) -> bool {
    elapsed_ms.is_finite() && elapsed_ms >= period_ms as f64
}

/// 推进 Web 侧 Tick 心跳；到期时广播 `UiEvent::Tick`。
///
/// 节拍与桌面共用 [`y901_runtime::runtime::tick_period_ms`]：
/// 有工作 / 刚上屏 / 有 `wants_tick()` 订阅者 → 16ms，否则空闲等待上限。
/// 这里**只负责按时间累计**；组件是否要 Tick 由 `UiTree` 的广播门控决定。
fn advance_tick(state: &mut WasmState, dt_ms: f64, frame: &FrameStats) {
    let Some(tree) = state.tree.as_mut() else {
        return;
    };
    let period_ms = y901_runtime::runtime::tick_period_ms(
        frame.had_work,
        frame.presented,
        y901_runtime::runtime::tick_subscriber_budget(tree),
    );
    state.last_tick_period_ms = period_ms;
    state.tick_elapsed_ms += dt_ms.max(0.0);
    if !tick_due(state.tick_elapsed_ms, period_ms) {
        return;
    }
    let _ = tree.dispatch(&UiEvent::Tick);
    state.tick_elapsed_ms = 0.0;
    state.tick_count = state.tick_count.wrapping_add(1);
}

/// 借出树/宿主与后端窗口，真正推进一次 `frame_step_with_stats`。
///
/// 返回值把“本帧原始输入摘要”和“后端阶段统计”一起带出借用块；
/// 调用方在借用结束后再写回 `WasmDebugState`。
fn frame_once(
    state: &mut WasmState,
    dt_ms: f64,
    stats: Option<&mut RenderStats>,
) -> Result<(FrameStats, RawEventCounters, Option<RenderStats>), String> {
    #[cfg(feature = "a11y")]
    state.ensure_aria();
    // body 晚到时 `install()` 只装载树、不注册监听器；这里在首帧及后续帧
    // 惰性补建隐藏 IME 与监听器。`listeners` 非空后由函数头部守卫保证不再重入。
    if state.listeners.is_empty() && state.tree.is_some() {
        install_listeners(state)?;
    }
    #[cfg(feature = "web-editable-mirror")]
    let ime_editable_last = Rc::clone(&state.ime_editable_last);
    #[cfg(feature = "web-editable-mirror")]
    let editable_owner = state.ime_owner_token.clone();
    // 解构出 `aria` / `aria_doc` 才能与 `tree` 同时借用（两个 cfg 分支只在字段上不同）。
    #[cfg(feature = "a11y")]
    let WasmState {
        soft,
        gpu,
        present,
        canvas,
        tree,
        host,
        events,
        fullscreen_error,
        ime_input,
        ime_textarea,
        focus_sensitive,
        ime_epoch,
        theme_mode,
        theme_change_pending,
        theme_follow_suppressed,
        ime_focus_id,
        ime_last_committed,
        pending_ime_edit,
        ime_composing,
        ime_value_proxy,
        ime_proxy_kind,
        dpr,
        pending_tab_steps,
        aria,
        aria_doc,
        ..
    } = state;
    #[cfg(not(feature = "a11y"))]
    let WasmState {
        soft,
        gpu,
        present,
        canvas,
        tree,
        host,
        events,
        fullscreen_error,
        ime_input,
        ime_textarea,
        focus_sensitive,
        ime_epoch,
        theme_mode,
        theme_change_pending,
        theme_follow_suppressed,
        ime_focus_id,
        ime_last_committed,
        pending_ime_edit,
        ime_composing,
        ime_value_proxy,
        ime_proxy_kind,
        dpr,
        pending_tab_steps,
        ..
    } = state;
    let tree = tree.as_mut().ok_or("tree 尚未安装")?;
    let host = host.as_mut().ok_or("host 尚未安装")?;
    let host: &mut dyn Host = host.as_mut();
    #[cfg(feature = "a11y")]
    dispatch_aria_actions(aria.as_mut(), tree);
    let mut window = WasmWindow {
        soft,
        gpu: gpu.as_mut(),
        present,
        canvas,
        events: &*events,
        fullscreen_error,
        ime_epoch: ime_epoch.as_ref(),
        theme_mode: *theme_mode,
        theme_change_pending: theme_change_pending.as_ref(),
        theme_follow_suppressed: theme_follow_suppressed.as_ref(),
    };
    let evs = window.wait_events(0).unwrap_or_default();
    let mut input = RawEventCounters::default();
    input.record_frame(&evs);
    let dt = std::time::Duration::from_millis(dt_ms.max(0.0) as u64);
    let result = frame_step_with_stats(&mut window, tree, host, &evs, dt, stats);
    reset_pending_tab_steps(pending_tab_steps);
    // keydown 到达时已同步消费更早的 input 快照；这里兜底纯 input/IME 批次。
    let pending_applied = apply_pending_ime_edit(tree, pending_ime_edit);
    let refresh_ime = pending_applied
        || result
            .as_ref()
            .map_or(true, |frame| frame.had_work || frame.presented);
    #[cfg(feature = "web-editable-mirror")]
    let editable_active = {
        if result.is_ok() {
            publish_aria(aria.as_mut(), aria_doc.as_ref(), tree);
            sync_editable_mirror(
                tree,
                aria.as_ref(),
                EditableMirrorBridge {
                    canvas,
                    input: ime_input.as_ref(),
                    textarea: ime_textarea.as_ref(),
                    focus_sensitive: focus_sensitive.as_ref(),
                    focus_id: ime_focus_id,
                    last_committed: ime_last_committed,
                    composing: ime_composing.as_ref(),
                    value_proxy: ime_value_proxy.as_ref(),
                    proxy_kind: ime_proxy_kind.as_ref(),
                    last_mirror: &ime_editable_last,
                    ime_epoch: ime_epoch.as_ref(),
                },
                &editable_owner,
            )
        } else {
            false
        }
    };
    #[cfg(not(feature = "web-editable-mirror"))]
    let editable_active = false;
    if !editable_active {
        sync_ime_bridge(
            tree,
            ImeDomBridge {
                canvas,
                input: ime_input.as_ref(),
                textarea: ime_textarea.as_ref(),
                focus_sensitive: focus_sensitive.as_ref(),
                focus_id: ime_focus_id,
                last_committed: ime_last_committed,
                composing: ime_composing.as_ref(),
                value_proxy: ime_value_proxy.as_ref(),
                proxy_kind: ime_proxy_kind.as_ref(),
                ime_epoch: ime_epoch.as_ref(),
                dpr: dpr.get(),
            },
            refresh_ime,
        );
    }
    #[cfg(all(feature = "a11y", not(feature = "web-editable-mirror")))]
    if result.is_ok() {
        publish_aria(aria.as_mut(), aria_doc.as_ref(), tree);
    }
    let backend_stats = window.present.take_render_stats();
    result.map(|frame| (frame, input, backend_stats))
}

/// 同步判定一次 keydown 应阻止默认动作还是送入 UiTree。
///
/// 只读取 UiTree 当前可同步获知的事实（快捷键表、焦点、文本编辑角色、
/// Tab 路由）。`KeyRepeat` 与首次 `Key` 使用同一键位口径；自动重复是否
/// 产生命令仍由 `Shortcut::repeat` 在下一帧的 dispatch 层决定。
///
/// Tab 还要叠加同一帧内尚未 dispatch 的投影步数：
/// - `Traverse`：消费并 `+1/-1`；
/// - `Widget`：消费，但不改投影（焦点在控件内部，不移动树焦点）；
/// - `Leave`：不消费，交给浏览器。
///
/// 已注册快捷键优先于 Tab 路由。先以 `tab_consumed=false` 探一次纯闸门：
/// 若它已被快捷键（或未来新增的前置分支）接管，就不再调用 `tab_route`，
/// 避免把一次快捷键误记成焦点遍历步数。
fn keydown_gate_for_state(state: &WasmState, event: &UiEvent) -> keys::KeydownGate {
    let Some(tree) = state.tree.as_ref() else {
        return keydown_gate_fallback(event);
    };
    let (is_tab, shift, ctrl) = match event {
        UiEvent::Key {
            key: Key::Tab,
            modifiers,
        }
        | UiEvent::KeyRepeat {
            key: Key::Tab,
            modifiers,
        } => (true, modifiers.shift, modifiers.ctrl),
        _ => (false, false, false),
    };
    let focus = tree.focus();
    let text_editing = match focus.and_then(|id| tree.find(id)) {
        // 主树焦点走 `Widget::role()`，不复制 semantics 里的正文。
        Some(widget) => widget.role().is_text_editing(),
        // 浮层内焦点不在 `UiTree::find` 的主树路径里，只能走含浮层的
        // `node_semantics` 兜底；此路径按键频率低，复制语义可接受。
        None => focus
            .and_then(|id| tree.node_semantics(id))
            .is_some_and(|semantics| semantics.role.is_text_editing()),
    };
    let policy = keys::KeyDefaultPolicy {
        has_focus: focus.is_some(),
        text_editing,
        tab_consumed: false,
    };
    if !is_tab {
        return keys::keydown_gate(event, tree.shortcuts(), policy);
    }

    let before_tab = keys::keydown_gate(event, tree.shortcuts(), policy);
    if before_tab != keys::KeydownGate::default() {
        return before_tab;
    }

    let tab_consumed =
        tab_consumed_and_advance_pending(tree, shift, ctrl, &state.pending_tab_steps);
    keys::keydown_gate(
        event,
        tree.shortcuts(),
        keys::KeyDefaultPolicy {
            tab_consumed,
            ..policy
        },
    )
}

/// UiTree 不可用时的保守回退：普通键仍入队但不阻止默认动作；Tab 保持在
/// 框架内遍历，避免浏览器默认动作与已入队事件各执行一次。
fn keydown_gate_fallback(event: &UiEvent) -> keys::KeydownGate {
    match event {
        UiEvent::Key { key: Key::Tab, .. } | UiEvent::KeyRepeat { key: Key::Tab, .. } => {
            keys::KeydownGate {
                prevent_default: true,
                forward: true,
            }
        }
        UiEvent::Key { .. } | UiEvent::KeyRepeat { .. } => keys::KeydownGate {
            prevent_default: false,
            forward: true,
        },
        _ => keys::KeydownGate::default(),
    }
}

/// **window 级统一 keydown 处理器。**
///
/// 字符输入交给隐藏 `<input>` 的 `input` 事件；这里只把非打印键翻译成
/// `RawEvent::KeyDown`，并在同步可判定时阻止会与框架冲突的浏览器默认动作。
/// 单监听器挂在 `window` 上（事件必然经过），靠 `document.activeElement`
/// 是否属于本实例、以及 `event.isComposing` 判断事件归属，具体口径见
/// `keys::should_send_keydown`（带单测）。
#[allow(clippy::too_many_arguments)] // 监听器参数都是需长期持有的共享句柄，拆包只会隐藏所有权。
fn keydown_handler(
    events: Rc<RefCell<VecDeque<RawEvent>>>,
    canvas: JsValue,
    ime_input: Option<bindings::Element>,
    ime_textarea: Option<bindings::Element>,
    editable_owner: Option<String>,
    last_committed: Rc<RefCell<String>>,
    suppress_canvas_refocus: Rc<Cell<bool>>,
    state: Weak<RefCell<WasmState>>,
) -> Closure<dyn FnMut(JsValue)> {
    Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
        let canvas: &bindings::HtmlCanvasElement = canvas.unchecked_ref();
        let focus_ours = focus_is_ours(
            canvas,
            ime_input.as_ref(),
            ime_textarea.as_ref(),
            editable_owner.as_deref(),
        );
        if focus_ours {
            // 新的按键意味着用户开始下一次输入；上一次 compositionend 的去重标记
            // 不能继续吞掉一个碰巧相同的普通字符。
            last_committed.borrow_mut().clear();
        }
        let ke: &bindings::KeyboardEvent = val.unchecked_ref();
        // **极简接线**：只看三件事实——
        // ① 焦点是否在 Y901 自己的 canvas / 隐藏 input；
        // ② 这次事件是不是输入法组字产生的（`isComposing`）；
        // ③ 它是不是可打印字符（那些由 `input` 事件提交）。
        let code = ke.code();
        let key = ke.key();
        #[cfg(feature = "web-editable-mirror")]
        if code == "Enter" {
            if let Some(owner) = editable_owner.as_deref() {
                let multiline_mirror = active_editable_mirror(owner).is_some_and(|mirror| {
                    mirror.get_attribute("aria-multiline").as_deref() == Some("true")
                });
                if multiline_mirror {
                    let ev: &bindings::Event = val.unchecked_ref();
                    ev.prevent_default();
                }
            }
        }
        // **只看事实**：这次事件是不是组字产生的。不看任何自己维护的标志。
        if !keys::should_send_keydown(
            focus_ours,
            ke.is_composing(),
            &code,
            keys::char_from_dom(&key).is_some(),
            keys::KeydownModifiers {
                ctrl: ke.ctrl_key(),
                alt: ke.alt_key(),
                meta: ke.meta_key(),
                alt_graph: ke.get_modifier_state("AltGraph"),
            },
        ) {
            return;
        }
        // 浏览器保证 DOM 的 input 快照先于当前 keydown。此处同步落树后，
        // Ctrl+A/C/V/Z 才能看到最新文本与选区；若帧内合成事件重入导致借用
        // 冲突，则保持原行为，把 pending 留给帧后 apply。
        if let Some(state) = state.upgrade() {
            if let Ok(mut state) = state.try_borrow_mut() {
                let pending = Rc::clone(&state.pending_ime_edit);
                if let Some(tree) = state.tree.as_mut() {
                    apply_pending_ime_edit(tree, &pending);
                }
            }
        }
        let mods =
            keys::mods_from_event(ke.ctrl_key(), ke.shift_key(), ke.alt_key(), ke.meta_key());
        let repeat = ke.repeat();
        let Some(k) = keys::key_from_dom(&code, &key) else {
            return;
        };
        // 默认动作判定与命令派发共用同一个键位事实；`repeat` 只影响
        // `RawEvent`/dispatch，不参与“是否阻止浏览器默认动作”。
        let ui_event = if repeat {
            UiEvent::KeyRepeat {
                key: k,
                modifiers: mods,
            }
        } else {
            UiEvent::Key {
                key: k,
                modifiers: mods,
            }
        };
        // 浏览器默认动作在 keydown 返回后立即执行，而 RawEvent 要到下一帧
        // 才 dispatch；因此这里只依据 UiTree 当前可同步读取的快捷键/焦点
        // 状态决定是否阻止。未命中快捷键且没有框架焦点的普通键必须保留
        // 页面原生行为（滚动、浏览器快捷键等）。
        let gate = state
            .upgrade()
            .and_then(|state| {
                state
                    .try_borrow()
                    .ok()
                    .map(|state| keydown_gate_for_state(&state, &ui_event))
            })
            .unwrap_or_else(|| keydown_gate_fallback(&ui_event));

        if !gate.forward {
            if k != Key::Tab {
                // 浏览器语义组合（Alt+Left/Right、Ctrl+PageUp/Down）不能先让
                // 控件处理一遍，否则浏览器导航与框架动作会各执行一次。
                return;
            }

            // 非模态 Tab 出口分两步：
            //
            // 1. 先清框架焦点。`set_focus(None)` 会走 `Focus(false)`，焦点守卫
            //    仍可否决；被拒绝时不能让浏览器把 DOM 焦点移走，否则框架会停在
            //    “旧控件仍聚焦、真实键盘焦点已离开”的分裂状态。
            // 2. 成功清焦点后撤掉同帧尚未派发的 Tab（它们已经不该执行），再把
            //    DOM 焦点放回 canvas。浏览器随后的默认 Tab 动作会从 canvas
            //    **所在位置**继续顺序焦点；若从 body 末尾的隐藏代理继续，会跳到
            //    页面最后而不是 canvas 的下一个元素。
            let focus_cleared = state.upgrade().and_then(|state| {
                let mut state = state.try_borrow_mut().ok()?;
                let result = state.tree.as_mut().map(|tree| tree.set_focus(None));
                if result.as_ref().is_some_and(Result::is_ok) {
                    reset_pending_tab_steps(&state.pending_tab_steps);
                }
                result
            });
            match focus_cleared {
                Some(result) if tab_exit_after_clear_focus(&result) => {
                    remove_pending_tab_keydowns(&mut events.borrow_mut());
                }
                // 焦点被 veto（或任何清焦点失败）：阻止 Tab 默认动作并保持
                // 当前 DOM 焦点，不碰 canvas。
                Some(_) => {
                    let ev: &bindings::Event = val.unchecked_ref();
                    ev.prevent_default();
                    return;
                }
                // 同步闸门之后状态/树突然不可借用：按旧安全回退处理，
                // 宁可这枚 Tab 暂时留在框架内，也不要浏览器默认与队列双执行。
                None => {
                    events.borrow_mut().push_back(RawEvent::KeyDown {
                        key: k,
                        mods,
                        repeat,
                    });
                    let ev: &bindings::Event = val.unchecked_ref();
                    ev.prevent_default();
                    return;
                }
            }

            let canvas_node: &bindings::Element = canvas.unchecked_ref();
            if active_is_element(canvas_node) {
                // 已经是 canvas：不需要补 focus，也不能留下陈旧的抑制位。
                suppress_canvas_refocus.set(false);
            } else {
                // 这次 `canvas.focus()` 只用于给浏览器一个顺序焦点起点；
                // canvas focus 监听器看到抑制位后必须直接返回，不能再把焦点
                // 抢回隐藏代理。
                suppress_canvas_refocus.set(true);
                canvas.focus();
                if !active_is_element(canvas_node) {
                    // focus 失败（例如节点被拔出或浏览器拒绝）：抑制位没有
                    // 对应的 focus 事件来消费，必须主动清掉，避免下一次真实
                    // 进入 canvas 时被误放行。
                    suppress_canvas_refocus.set(false);
                }
            }
            return;
        }

        events.borrow_mut().push_back(RawEvent::KeyDown {
            key: k,
            mods,
            repeat,
        });
        if gate.prevent_default {
            let ev: &bindings::Event = val.unchecked_ref();
            ev.prevent_default();
        }
    })
}

/// **keyup 处理器**：释放事件独立上报，包含可打印字符。
fn keyup_handler(
    events: Rc<RefCell<VecDeque<RawEvent>>>,
    canvas: JsValue,
    ime_input: Option<bindings::Element>,
    ime_textarea: Option<bindings::Element>,
    editable_owner: Option<String>,
) -> Closure<dyn FnMut(JsValue)> {
    Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
        let canvas: &bindings::HtmlCanvasElement = canvas.unchecked_ref();
        let focus_ours = focus_is_ours(
            canvas,
            ime_input.as_ref(),
            ime_textarea.as_ref(),
            editable_owner.as_deref(),
        );
        let ke: &bindings::KeyboardEvent = val.unchecked_ref();
        if !keys::should_send_keyup(focus_ours, ke.is_composing()) {
            return;
        }
        let code = ke.code();
        let key = ke.key();
        let Some(k) = keys::key_from_dom(&code, &key) else {
            return;
        };
        let mods =
            keys::mods_from_event(ke.ctrl_key(), ke.shift_key(), ke.alt_key(), ke.meta_key());
        events
            .borrow_mut()
            .push_back(RawEvent::KeyUp { key: k, mods });
    })
}

/// **文件拖放处理器**：把浏览器 `File` 元数据变成平台无关的文件列表。
///
/// 浏览器安全模型不提供绝对路径，因此这里只填 `files`，`paths` 保持空。
/// 文本拖放的 `files.length == 0`，直接忽略，避免把普通文字拖动误报成文件。
fn file_drop_handler(
    events: Rc<RefCell<VecDeque<RawEvent>>>,
    canvas_w: Rc<std::cell::Cell<f32>>,
    canvas_h: Rc<std::cell::Cell<f32>>,
    dpr: Rc<std::cell::Cell<f32>>,
) -> Closure<dyn FnMut(JsValue)> {
    Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
        let ev: &bindings::Event = val.unchecked_ref();
        // 必须阻止默认行为：否则浏览器会把文件当作“导航到本地文件”。
        ev.prevent_default();

        let de: &bindings::DragEvent = val.unchecked_ref();
        let Some(dt) = de.data_transfer() else {
            return;
        };
        let Some(list) = dt.files() else {
            return;
        };
        let count = list.length();
        if count == 0 {
            return;
        }
        let mut files = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Some(file) = list.item(i) else {
                continue;
            };
            files.push(DroppedFile {
                name: file.name(),
                size: file.size().max(0.0) as u64,
                mime: file.mime_type(),
            });
        }
        if files.is_empty() {
            return;
        }

        let me: &bindings::MouseEvent = val.unchecked_ref();
        let (x, y) = keys::pointer_pos(
            dpr.get(),
            canvas_w.get(),
            canvas_h.get(),
            me.offset_x() as f32,
            me.offset_y() as f32,
        );
        events.borrow_mut().push_back(RawEvent::FileDrop {
            paths: Vec::new(),
            files,
            x,
            y,
        });
    })
}

/// `dragenter` / `dragover` 只负责把 canvas 标成合法落点，不产业务事件。
fn drag_guard_handler() -> Closure<dyn FnMut(JsValue)> {
    Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
        let ev: &bindings::Event = val.unchecked_ref();
        ev.prevent_default();
    })
}

/// 隐藏 IME `<input>` 的固定 id（统一监听靠它判断焦点）。
pub const IME_ID: &str = "y901-ime";

/// 按实例生成 IME 元素 id。空 id 保持旧契约。
pub fn ime_id_for(instance_id: &str) -> Result<String, String> {
    if !instance_id.is_empty()
        && !instance_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(format!(
            "实例 id 只允许 ASCII 字母、数字、'_'、'-'：{instance_id:?}"
        ));
    }
    Ok(if instance_id.is_empty() {
        IME_ID.to_string()
    } else {
        format!("{IME_ID}-{instance_id}")
    })
}

/// 由隐藏 `<input>` 的 id 生成多行代理 `<textarea>` 的 id。
pub fn multiline_ime_id_for(ime_id: &str) -> String {
    format!("{ime_id}-multiline")
}

/// 焦点是否精确落在给定 DOM 节点上。
///
/// 不能只比较 `document.activeElement.id`：同 id 的页面预置 input/iframe
/// 会伪造焦点归属，把本实例的键盘与剪贴板事件骗走。
fn active_is_element(element: &bindings::Element) -> bool {
    let Some(window) = bindings::global_window() else {
        return false;
    };
    let Some(doc) = window.document() else {
        return false;
    };
    doc.active_element()
        .is_some_and(|active| active.is_same_node(element))
}

#[cfg(feature = "web-editable-mirror")]
fn active_editable_mirror(owner: &str) -> Option<bindings::Element> {
    let window = bindings::global_window()?;
    let doc = window.document()?;
    let active = doc.active_element()?;
    (active
        .get_attribute(crate::aria::EDITABLE_OWNER_ATTR)
        .as_deref()
        == Some(owner))
    .then_some(active)
}

fn clone_element(element: &bindings::Element) -> bindings::Element {
    let value: JsValue = <bindings::Element as AsRef<JsValue>>::as_ref(element).clone();
    value.unchecked_into()
}

fn active_ime_proxy_kind(
    input: &bindings::Element,
    textarea: Option<&bindings::Element>,
    editable_owner: Option<&str>,
) -> Option<crate::ime_binding::ProxyKind> {
    if active_is_element(input) {
        Some(crate::ime_binding::ProxyKind::Input)
    } else if textarea.is_some_and(active_is_element) {
        Some(crate::ime_binding::ProxyKind::TextArea)
    } else {
        #[cfg(feature = "web-editable-mirror")]
        if editable_owner.is_some_and(|owner| active_editable_mirror(owner).is_some()) {
            return Some(crate::ime_binding::ProxyKind::Mirror);
        }
        #[cfg(not(feature = "web-editable-mirror"))]
        let _ = editable_owner;
        None
    }
}

fn clear_active_ime_proxy_value(
    input: &bindings::HtmlInputElement,
    textarea: Option<&bindings::HtmlTextAreaElement>,
    kind: crate::ime_binding::ProxyKind,
) {
    match kind {
        crate::ime_binding::ProxyKind::TextArea => {
            if let Some(textarea) = textarea {
                textarea.set_value("");
            }
        }
        _ => input.set_value(""),
    }
}

/// **焦点是不是在我们自己的元素上**（Y901 canvas、隐藏 input 或 textarea）。
///
/// 剪贴板事件要按这个判定"归不归我们"：页面里可能有别家的 `<input>`，
/// 也可能有别的 `<canvas>`，在那里按 Ctrl+C 不该走框架的剪贴板路径。
fn focus_is_ours(
    canvas: &bindings::HtmlCanvasElement,
    ime_input: Option<&bindings::Element>,
    ime_textarea: Option<&bindings::Element>,
    editable_owner: Option<&str>,
) -> bool {
    if ime_input.is_some_and(active_is_element) || ime_textarea.is_some_and(active_is_element) {
        return true;
    }
    let Some(window) = bindings::global_window() else {
        return false;
    };
    let Some(doc) = window.document() else {
        return false;
    };
    let Some(active) = doc.active_element() else {
        return false;
    };
    let canvas: &bindings::Element = canvas.unchecked_ref();
    if active.is_same_node(canvas) {
        return true;
    }
    #[cfg(feature = "web-editable-mirror")]
    if editable_owner.is_some_and(|owner| active_editable_mirror(owner).is_some()) {
        return true;
    }
    #[cfg(not(feature = "web-editable-mirror"))]
    let _ = editable_owner;
    false
}

/// **同步**把文本写进系统剪贴板：临时 `textarea` + `select()` + `execCommand("copy")`。
///
/// 返回 `true` = 浏览器执行了复制。为何不用 `navigator.clipboard.writeText`：
/// 它返回 Promise，而调用点在 `set_text`（同步 trait）里；而且非安全上下文下
/// `navigator.clipboard` 根本不存在。`execCommand` 虽被标记废弃，但**同步**、
/// 不需要权限，Chrome / Firefox / Safari 目前都还支持 —— 失败时返回 `false`，
/// 由调用方回退到异步 API。
#[cfg(target_arch = "wasm32")]
fn clipboard_to_system(text: &str) -> bool {
    let Some(window) = bindings::global_window() else {
        return false;
    };
    let Some(doc) = window.document() else {
        return false;
    };
    let Some(body) = doc.body() else {
        return false;
    };
    // 记住复制前焦点：临时元素被移除后浏览器通常把 activeElement 退回 body，
    // 隐藏 IME input 会因此失焦，后续字符输入和 Ctrl+V 都会失效。
    let previous = doc.active_element();
    // 用 textarea 而非 input：input 的 value 清洗会去掉换行，多行 TextArea
    // 复制出来会变成一行。`display:none` 无法 select，必须留在布局里。
    let element = doc.create_element("textarea");
    element.set_attribute(
        "style",
        "position:fixed;opacity:0;left:0;top:0;width:1px;height:1px;border:0;padding:0;z-index:-1;",
    );
    let textarea: &bindings::HtmlTextAreaElement = element.unchecked_ref();
    textarea.set_value(text);
    let _ = body.append_child(&element);
    textarea.focus();
    textarea.select();
    let ok = doc.exec_command("copy");
    element.remove();
    if let Some(previous) = previous.as_ref() {
        previous.focus();
    }
    ok
}

/// `window` 的 `EventTarget` 视图（回调里首选它挂监听）。
fn global_window_target() -> bindings::EventTarget {
    let win_js: JsValue = bindings::global_window()
        .map(JsValue::from)
        .unwrap_or(JsValue::NULL);
    win_js.unchecked_into()
}

/// 一次尺寸/DPR 更新的提交计划。
///
/// 只有候选字体引擎准备成功时 `scale_changed` 才为 `true`，`effective_dpr`
/// 才采用请求的新 DPR；准备失败时保留旧 DPR，并仍允许按旧 DPR 提交纯尺寸
/// 变化，保证画布、软后端、布局与字体引擎始终处在同一 DPR 上。
struct SizeAndScalePlan<T> {
    width: u32,
    height: u32,
    effective_dpr: f32,
    scale_changed: bool,
    candidate: Option<T>,
}

/// 计算一次 pending resize 的提交计划，但**不修改任何状态**。
///
/// `prepare_scale_engine` 只在 DPR 真的变化时调用一次；返回 `None` 表示候选
/// 引擎构建失败，此时事务降级为“按旧 DPR 应用尺寸变化”，不会产生半提交的
/// 新 DPR。非有限或非正 DPR 与 `present::physical_size` 一样退化为 `1.0`。
fn plan_size_and_scale<T>(
    css_width: u32,
    css_height: u32,
    previous_dpr: f32,
    requested_dpr: f32,
    prepare_scale_engine: impl FnOnce(f32) -> Option<T>,
) -> SizeAndScalePlan<T> {
    let sanitize = |dpr: f32| {
        if dpr.is_finite() && dpr > 0.0 {
            dpr
        } else {
            1.0
        }
    };
    let previous_dpr = sanitize(previous_dpr);
    let requested_dpr = sanitize(requested_dpr);
    let scale_changed = (previous_dpr - requested_dpr).abs() > 1e-4;
    let candidate = if scale_changed {
        prepare_scale_engine(requested_dpr)
    } else {
        None
    };
    let committed_scale_change = scale_changed && candidate.is_some();
    let effective_dpr = if scale_changed && !committed_scale_change {
        previous_dpr
    } else {
        requested_dpr
    };
    let (width, height) = crate::present::physical_size(css_width, css_height, effective_dpr);
    SizeAndScalePlan {
        width,
        height,
        effective_dpr,
        scale_changed: committed_scale_change,
        candidate,
    }
}

/// 用 `document.hasFocus()` 的初始值种入 window active 轴。
///
/// 状态初始按“已激活”处理；页面初始未获焦时立即产出一次 `Deactivated`，
/// 之后的 window focus / blur 继续经由 [`lifecycle_event_transition`] 去重，
/// 不会重复上报。
fn initial_active_lifecycle(state: &Cell<bool>, initially_active: bool) -> Option<RawEvent> {
    lifecycle_event_transition(
        state,
        initially_active,
        LifecycleEvent::Activated,
        LifecycleEvent::Deactivated,
    )
}

/// 在独立状态轴上做去重，并在真实转换时产出一个生命周期事件。
fn lifecycle_event_transition(
    state: &Cell<bool>,
    next: bool,
    when_true: LifecycleEvent,
    when_false: LifecycleEvent,
) -> Option<RawEvent> {
    if state.get() == next {
        return None;
    }
    state.set(next);
    Some(RawEvent::Lifecycle {
        event: if next { when_true } else { when_false },
    })
}

/// 当前焦点元素的 `id`（`None` = 无焦点）。
/// **P1/P2：挂鼠标、滚轮与键盘监听器**。
///
/// 三条硬规则，都写进注释以免下次被"优化"掉：
///
/// 1. **闭包只捕获事件队列**，绝不碰 `WasmState`。事件可能在帧中途抵达，
///    那时 `WasmState` 正被 `&mut` 借用，闭包里碰它就会拿不到借而丢事件。
/// 2. **`wheel` 必须 `{ passive: false }`**：被动监听器里 `preventDefault()` 无效且控制台报警。
/// 3. **用 `unchecked_ref` 而不是 `dyn_into`**：监听器是按事件名注册的，类型已知，
///    再做一次 `instanceof` 只会让每次鼠标移动多一実 JS 往返。
fn document_body_ready() -> bool {
    bindings::global_window()
        .and_then(|window| window.document())
        .and_then(|document| document.body())
        .is_some()
}

fn install_listeners(state: &mut WasmState) -> Result<(), String> {
    // 幂等守卫：重复 `install()` 不能把同一事件注册两遍（否则一次移动产生两个事件）。
    if !state.listeners.is_empty() {
        return Ok(());
    }
    // IME 桥和很多监听器都捕获隐藏 input/textarea。body 尚未解析时先完整
    // 推迟安装，避免留下“监听器存在但 IME 永远为 None”的半初始化状态；
    // 帧入口会在 body 可用后重试。
    if !document_body_ready() {
        return Ok(());
    }
    let ime_id = state.ime_id.clone();

    // canvas 默认不可聚焦；不设 `tabindex` 就永远收不到键盘事件。
    state.canvas.set_attribute("tabindex", "0");
    // 像素指针已由框架处理：禁止浏览器把触摸拖拽解释成滚动/缩放，否则
    // 系统手势取消 pointer 序列，控件会收不到可靠的 move/up。
    state.canvas.style().set_property("touch-action", "none");
    // 去掉焦点时浏览器给 canvas 画的**白色轮廓**（默认 `:focus-visible` 样式）。
    // **不再写整条 `style`**：那会把页面 CSS 里的 `width/height` 一并抹掉。
    // `outline: none` 现在写在 `www/index.html` 的 `<style>` 里。

    // wasm-bindgen 的外部类型本身就是 `JsValue` 的包装；clippy 提示这里无需 `.into()`。
    let canvas_js: JsValue = state.canvas.clone();
    let events = Rc::clone(&state.events);
    // 两条独立生命周期轴：window focus/blur 管 active，visibilitychange 管 suspended。
    let lifecycle_active = Rc::new(Cell::new(true));
    let lifecycle_suspended = Rc::new(Cell::new(false));
    let initially_active = bindings::global_window()
        .and_then(|window| window.document())
        .map(|document| document.has_focus())
        .unwrap_or(true);
    if let Some(event) = initial_active_lifecycle(&lifecycle_active, initially_active) {
        events.borrow_mut().push_back(event);
    }
    // Tab 出口从 canvas 放行一次：keydown 里先 `canvas.focus()`，随后浏览器
    // 的默认动作继续移动焦点；canvas focus 监听器看到这一位时不能又把焦点
    // 抢回隐藏代理。除了 Tab 出口，任何其他 canvas 获焦都应按当前代理转交。
    let suppress_canvas_refocus = Rc::new(Cell::new(false));
    // **IME 共享状态**（三处共用：keydown、input、composition）：
    //
    // - `composing`：正在拼音组字。组字期间的 `keydown` 与 `input` 都**不能**当成用户输入。
    // **用户是否交互过**（点过 canvas）。用于避免"页面刚打开就抢焦点"。
    let interacted_cell = Rc::new(std::cell::Cell::new(false));
    // **blur 时焦点是否在我们的隐藏 input 上**。
    let input_had_focus_cell = Rc::new(std::cell::Cell::new(false));
    // **组字标志已彻底删除**：改用 `event.isComposing`（事实），不再自己记状态。
    // **上一次 `compositionend` 提交的串**（ASCII 与中文的交叉去重用）。
    // 放在 `WasmState` 里，焦点切到另一个敏感字段时由帧末同步统一清空。
    let last_committed = Rc::clone(&state.ime_last_committed);
    let pending_ime_edit = Rc::clone(&state.pending_ime_edit);
    let ime_composing = Rc::clone(&state.ime_composing);
    let ime_value_proxy = Rc::clone(&state.ime_value_proxy);
    let ime_focus_id = Rc::clone(&state.ime_focus_id);
    let ime_epoch = Rc::clone(&state.ime_epoch);
    let ime_composition_epoch = Rc::new(Cell::new(0u64));
    #[cfg(feature = "web-editable-mirror")]
    let editable_owner: Option<String> = Some(state.ime_owner_token.clone());
    #[cfg(not(feature = "web-editable-mirror"))]
    let editable_owner: Option<String> = None;
    #[cfg(feature = "web-editable-mirror")]
    let ime_editable_last = Rc::clone(&state.ime_editable_last);
    // **坐标换算所需：UI 树的 y 与 DOM 的 `offsetY` 同为"从顶部往下"。**
    // 换算公式在 `keys::pointer_pos`（带单测），这里只把画布的**设备像素**尺寸与
    // dpr 抓成共享句柄：回调读它们做"CSS 像素 → 设备像素 + 越界钳制"。
    // **实时值**：resize / DPI 变化后由 `apply_pending` 更新。
    let canvas_h = Rc::clone(&state.canvas_h);
    let canvas_w = Rc::clone(&state.canvas_w);
    let dpr_cell = Rc::clone(&state.dpr);
    canvas_h.set(state.canvas.height() as f32);
    canvas_w.set(state.canvas.width() as f32);

    // **P3：建一个隐藏 `input` 做输入法承接元素**。
    // 它是拼音组字事件的**唯一**来源；不建它，中文永远输不进去。
    // 它被放在屏幕外且 1x1 透明，看不见但可聚焦。
    let ime_element: Option<bindings::Element> = (|| -> Result<_, String> {
        let Some(window) = bindings::global_window() else {
            return Ok(None);
        };
        let Some(document) = window.document() else {
            return Ok(None);
        };
        let Some(body) = document.body() else {
            return Ok(None);
        };
        let element = match document.get_element_by_id(&ime_id) {
            Some(existing) => {
                let owner = existing.get_attribute(NODE_OWNER_ATTR);
                if owner.as_deref() != Some(state.ime_owner_token.as_str()) {
                    return Err(format!(
                        "Y901: IME 承接节点已被页面同 id 元素占用：{ime_id:?}"
                    ));
                }
                existing
            }
            None => {
                let element = document.create_element("input");
                let _ = body.append_child(&element);
                element
            }
        };
        // 定位到屏幖外 + 完全透明；**不能用 `display:none`**（那样无法聚焦）。
        element.set_attribute(
            "style",
            "position:fixed;opacity:0;width:1px;height:1px;left:0;top:0;z-index:-1;border:0;padding:0;",
        );
        // **一个固定 id**：事件归属同时校验实际节点身份和所有权标记，不能用 id 猜。
        element.set_attribute("id", &ime_id);
        element.set_attribute(NODE_OWNER_ATTR, &state.ime_owner_token);
        // 隐藏代理只接受程序化焦点，不能成为页面顺序 Tab 的停靠点。否则
        // Tab 到 canvas 时会被转给 body 末尾的代理，下一次 Tab 也从中继续，
        // 页面顺序会被彻底打乱。
        element.set_attribute("tabindex", "-1");
        element.set_attribute("type", "text");
        element.set_attribute("autocomplete", "off");
        element.set_attribute("autocapitalize", "off");
        element.set_attribute("spellcheck", "false");
        Ok(Some(element))
    })()?;
    let ime_textarea_element: Option<bindings::Element> = (|| -> Result<_, String> {
        let Some(window) = bindings::global_window() else {
            return Ok(None);
        };
        let Some(document) = window.document() else {
            return Ok(None);
        };
        let Some(body) = document.body() else {
            return Ok(None);
        };
        let element = match document.get_element_by_id(&state.ime_multiline_id) {
            Some(existing) => {
                let owner = existing.get_attribute(NODE_OWNER_ATTR);
                if owner.as_deref() != Some(state.ime_owner_token.as_str()) {
                    return Err(format!(
                        "Y901: 多行 IME 承接节点已被页面同 id 元素占用：{:?}",
                        state.ime_multiline_id
                    ));
                }
                existing
            }
            None => {
                let element = document.create_element("textarea");
                let _ = body.append_child(&element);
                element
            }
        };
        element.set_attribute(
            "style",
            "position:fixed;opacity:0;width:1px;height:1px;left:0;top:0;z-index:-1;border:0;padding:0;resize:none;overflow:hidden;white-space:pre;",
        );
        element.set_attribute("id", &state.ime_multiline_id);
        element.set_attribute(NODE_OWNER_ATTR, &state.ime_owner_token);
        // 与单行代理相同：可被脚本聚焦，但不进入页面顺序 Tab 顺序。
        element.set_attribute("tabindex", "-1");
        element.set_attribute("autocomplete", "off");
        element.set_attribute("autocapitalize", "off");
        element.set_attribute("spellcheck", "false");
        element.set_attribute("wrap", "off");
        element.set_attribute("aria-hidden", "true");
        Ok(Some(element))
    })()?;
    let ime_input: Option<JsValue> = ime_element
        .as_ref()
        .map(|element| <bindings::Element as AsRef<JsValue>>::as_ref(element).clone());
    let ime_textarea: Option<JsValue> = ime_textarea_element
        .as_ref()
        .map(|element| <bindings::Element as AsRef<JsValue>>::as_ref(element).clone());
    #[cfg(feature = "a11y")]
    if let (Some(mirror), Some(input)) = (state.aria.as_mut(), ime_element.as_ref()) {
        mirror.bind_focus_proxy_input(input);
    }
    #[cfg(feature = "a11y")]
    if let (Some(mirror), Some(textarea)) = (state.aria.as_mut(), ime_textarea_element.as_ref()) {
        mirror.bind_focus_proxy_textarea(textarea);
    }
    let mut listeners: Vec<Listener> = Vec::with_capacity(4);

    // ---- 指针事件：pointerdown / pointermove / pointerup / pointercancel ----
    //
    // **为什么从 mouse* 换成 pointer\***（2026-11-30）：
    //
    // 1. **拖拽移出画布会卡死**。浏览器只把 `mouseup` 发给"松手处下面的元素"，
    //    拖动滑块移出 canvas 再松手，画布永远收不到抬起事件 —— 控件永久停在
    //    `dragging = true`（鼠标一动就继续拖）。这与 Win32 侧 `SetCapture` 的坑
    //    **完全同源**（审计项 #29）；浏览器端的解法是 `setPointerCapture`，
    //    而它只对 Pointer Events 生效。
    // 2. **触摸屏**：`pointerdown/move/up` 同时覆盖鼠标、触摸、手写笔；
    //    `mouse*` 在触摸上只有兼容事件，且拖拽会被浏览器当成滚动手势吞掉
    //    （配合 canvas 的 CSS `touch-action: none`）。
    // 3. **`pointercancel`**：触摸时系统手势介入（下拉刷新、侧滑返回）会发它而不是
    //    `pointerup`。不处理就会留下永久拖拽态 —— 转为 `RawEvent::PointerCancel`，
    //    由树清掉该指针捕获并通知 `pointer_capture_lost`，不把取消误判为点击完成。
    //
    // 兼容性：所有现代浏览器（Chrome 55+ / Safari 13+ / Firefox 59+）都支持；
    // T3 的定位是"demo/reach"，不背 IE 的包袱。

    // **所有活动指针**：框架按 `PointerId` 独立跟踪多指/笔/鼠标捕获。
    // 每个 pointerId 的按下、移动、抬起、取消与捕获丢失都独立路由，不把
    // 第二根手指当成噪声丢弃；多指手势识别本身仍由控件/应用决定。
    let pointer_state = Rc::new(RefCell::new(pointer_binding::PointerBindingState::new()));
    // **指针捕获的 canvas 句柄**。
    //
    // 陷阱：wasm-bindgen 的外部类型（`HtmlCanvasElement` 等）**不实现 `Clone`**，
    // `state.canvas.clone()` 会沿 `Deref` 落到 `JsValue`，类型静默退化成 `JsValue`
    // （编译期报 E0599 "no method named `set_pointer_capture`" 就是这么来的）。
    // 因此捕获端统一持有 `JsValue`，用时再 `unchecked_ref::<HtmlCanvasElement>()` 转回。
    let canvas_for_capture: JsValue = canvas_js.clone();

    // ---- pointermove ----
    {
        let evs = Rc::clone(&events);
        let cursor_for = Rc::clone(&state.pending_cursor);
        let pointer_state = Rc::clone(&pointer_state);
        let canvas_h = Rc::clone(&canvas_h);
        let canvas_w = Rc::clone(&canvas_w);
        let dpr_cell = Rc::clone(&dpr_cell);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            // `PointerEvent` 继承 `MouseEvent`：坐标按结构取，不做 `instanceof`。
            let me: &bindings::MouseEvent = val.unchecked_ref();
            let pe: &bindings::PointerEvent = val.unchecked_ref();
            let id = pe.pointer_id();
            let (mx, my) = keys::pointer_pos(
                dpr_cell.get(),
                canvas_w.get(),
                canvas_h.get(),
                me.offset_x() as f32,
                me.offset_y() as f32,
            );
            let kind = keys::pointer_kind_from_dom(&pe.pointer_type());
            let pointer = keys::pointer_id_from_dom(id);
            let active = pointer_state.borrow_mut().update(id, mx, my);
            if !active && !kind.supports_hover() {
                return;
            }
            if kind.supports_hover() {
                // **记下待处理的光标位置**：命中测试需要 `tree`，回调里拿不到。
                cursor_for.set(Some((mx, my)));
            }
            push_pointer_move(&evs, pointer, kind, mx, my);
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("pointermove", &handler);
        listeners.push(Listener {
            target,
            kind: "pointermove".to_string(),
            handler,
        });
    }

    // ---- pointerdown（捕获指针 + 顺手把焦点抢到 canvas）----
    {
        let evs = Rc::clone(&events);
        let canvas_h = Rc::clone(&canvas_h);
        let canvas_w = Rc::clone(&canvas_w);
        let dpr_cell = Rc::clone(&dpr_cell);
        let ime_input_for_focus = ime_input.clone();
        let ime_textarea_for_focus = ime_textarea.clone();
        let ime_proxy_kind_for_focus = Rc::clone(&state.ime_proxy_kind);
        #[cfg(feature = "web-editable-mirror")]
        let editable_mirror_for_focus = Rc::clone(&ime_editable_last);
        let interacted_for = Rc::clone(&interacted_cell);
        let canvas_for_focus = Some(
            canvas_js
                .clone()
                .unchecked_into::<bindings::HtmlCanvasElement>(),
        );
        let capture_for = canvas_for_capture.clone();
        let pointer_state = Rc::clone(&pointer_state);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let me: &bindings::MouseEvent = val.unchecked_ref();
            let Some(button) = keys::button_from_dom(me.button()) else {
                return; // 侧键（后退/前进）框架没有语义，丢弃
            };
            let pe: &bindings::PointerEvent = val.unchecked_ref();
            let id = pe.pointer_id();
            let kind = keys::pointer_kind_from_dom(&pe.pointer_type());
            let pointer = keys::pointer_id_from_dom(id);
            let (px, py) = keys::pointer_pos(
                dpr_cell.get(),
                canvas_w.get(),
                canvas_h.get(),
                me.offset_x() as f32,
                me.offset_y() as f32,
            );
            if !pointer_state.borrow_mut().begin(id, pointer, kind, px, py) {
                return;
            }
            // **先捕获指针**：之后 move/up 即使发生在画布外也会路由回画布。
            // 同一 canvas 可以为多个 pointerId 分别持有捕获。
            // `catch` 过（返回 `Result`）：指针已失效时 JS 会抛，不能让它变成 panic。
            // `capture_for` 是 `JsValue`（外部类型不实现 `Clone`，见上面的说明），
            // 用时再转回 `HtmlCanvasElement`。
            let canvas: &bindings::HtmlCanvasElement = capture_for.unchecked_ref();
            let _ = canvas.set_pointer_capture(id);
            let mods =
                keys::mods_from_event(me.ctrl_key(), me.shift_key(), me.alt_key(), me.meta_key());
            evs.borrow_mut().push_back(RawEvent::PointerDown {
                pointer,
                kind,
                x: px,
                y: py,
                button,
                mods,
            });
            // **关键：先 `preventDefault()` 再抢焦点**。
            // canvas 上有 `tabindex="0"`，浏览器在按下事件的**默认动作**里会把焦点移到
            // canvas；不阻止默认动作的话，我们 `input.focus()` 的结果在事件结束后被抢走。
            {
                let ev: &bindings::Event = val.unchecked_ref();
                ev.prevent_default();
            }
            // **把焦点给隐藏 input**（而不是 canvas），输入法才会启动；
            // 没有 input（极罕见：页面没有 body）时退回 canvas，至少保证英文可用。
            interacted_for.set(true);
            let target = ime_proxy_kind_for_focus.get();
            #[cfg(feature = "web-editable-mirror")]
            if target == crate::ime_binding::ProxyKind::Mirror {
                if let Some(mirror) = editable_mirror_for_focus
                    .borrow()
                    .as_ref()
                    .filter(|mirror| mirror.is_connected())
                {
                    mirror.focus();
                    return;
                }
            }
            if target == crate::ime_binding::ProxyKind::TextArea {
                if let Some(textarea_js) = ime_textarea_for_focus.as_ref() {
                    let textarea: &bindings::HtmlTextAreaElement = textarea_js.unchecked_ref();
                    textarea.focus();
                } else if let Some(input_js) = ime_input_for_focus.as_ref() {
                    let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
                    input.focus();
                }
            } else if let Some(input_js) = ime_input_for_focus.as_ref() {
                let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
                input.focus();
            } else if let Some(canvas) = canvas_for_focus.as_ref() {
                canvas.focus();
            }
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("pointerdown", &handler);
        listeners.push(Listener {
            target,
            kind: "pointerdown".to_string(),
            handler,
        });
    }

    // ---- pointerup ----
    {
        let evs = Rc::clone(&events);
        let canvas_h = Rc::clone(&canvas_h);
        let canvas_w = Rc::clone(&canvas_w);
        let dpr_cell = Rc::clone(&dpr_cell);
        let capture_for = canvas_for_capture.clone();
        let pointer_state = Rc::clone(&pointer_state);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let me: &bindings::MouseEvent = val.unchecked_ref();
            let Some(button) = keys::button_from_dom(me.button()) else {
                return;
            };
            let pe: &bindings::PointerEvent = val.unchecked_ref();
            let id = pe.pointer_id();
            let kind = keys::pointer_kind_from_dom(&pe.pointer_type());
            let pointer = keys::pointer_id_from_dom(id);
            if !pointer_state.borrow_mut().end(id) {
                return;
            }
            let canvas: &bindings::HtmlCanvasElement = capture_for.unchecked_ref();
            let _ = canvas.release_pointer_capture(id);
            let (px, py) = keys::pointer_pos(
                dpr_cell.get(),
                canvas_w.get(),
                canvas_h.get(),
                me.offset_x() as f32,
                me.offset_y() as f32,
            );
            let mods =
                keys::mods_from_event(me.ctrl_key(), me.shift_key(), me.alt_key(), me.meta_key());
            evs.borrow_mut().push_back(RawEvent::PointerUp {
                pointer,
                kind,
                x: px,
                y: py,
                button,
                mods,
            });
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("pointerup", &handler);
        listeners.push(Listener {
            target,
            kind: "pointerup".to_string(),
            handler,
        });
    }

    // ---- pointercancel：系统手势抢走了这次触摸 ----
    //
    // 这条路径上浏览器**不会**再发 `pointerup`。发 `RawEvent::PointerCancel`
    // 而不是合成 `MouseUp`：树会清掉该指针的捕获并通知捕获持有者
    // `pointer_capture_lost`，既不会留下永久拖拽态，也不会把取消误判为点击。
    {
        let evs = Rc::clone(&events);
        let capture_for = canvas_for_capture.clone();
        let pointer_state = Rc::clone(&pointer_state);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let pe: &bindings::PointerEvent = val.unchecked_ref();
            let id = pe.pointer_id();
            let Some(active) = pointer_state.borrow_mut().cancel(id) else {
                return;
            };
            let canvas: &bindings::HtmlCanvasElement = capture_for.unchecked_ref();
            let _ = canvas.release_pointer_capture(id);
            evs.borrow_mut().push_back(RawEvent::PointerCancel {
                pointer: active.pointer,
                kind: active.kind,
                x: active.x,
                y: active.y,
            });
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("pointercancel", &handler);
        listeners.push(Listener {
            target,
            kind: "pointercancel".to_string(),
            handler,
        });
    }

    // ---- lostpointercapture：浏览器隐式收回捕获 ----
    //
    // `pointerup` / `pointercancel` 会先移除登记再显式释放，因此这次释放
    // 引发的 `lostpointercapture` 不会重复取消；若浏览器自行收回捕获（例如
    // 元素隐藏、页面切换或浏览器手势），这里补发唯一一次 PointerCancel，
    // 避免控件永久停在拖拽态。
    {
        let evs = Rc::clone(&events);
        let pointer_state = Rc::clone(&pointer_state);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let pe: &bindings::PointerEvent = val.unchecked_ref();
            let Some(active) = pointer_state.borrow_mut().cancel(pe.pointer_id()) else {
                return;
            };
            evs.borrow_mut().push_back(RawEvent::PointerCancel {
                pointer: active.pointer,
                kind: active.kind,
                x: active.x,
                y: active.y,
            });
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("lostpointercapture", &handler);
        listeners.push(Listener {
            target,
            kind: "lostpointercapture".to_string(),
            handler,
        });
    }

    // ---- contextmenu（右键）：只阻止浏览器菜单 ----
    //
    // 为什么必须有：canvas 上不拦 `contextmenu` 时，右键会弹出浏览器菜单，
    // 盖住画布。
    //
    // **不要在这里再合成一对 Right MouseDown/MouseUp**：`pointerdown` /
    // `pointerup` 已经把它们投递进框架。旧实现补这一对之后，一次右键会得到
    // 两个 `MouseDown`：
    //   1. 第一个打开 `ContextMenu` 的浮层；
    //   2. 第二个命中刚挂上的 `Menu`，按菜单“点击任意处关闭”的规则立刻关掉它。
    // 真实浏览器表现为“右键闪一下，菜单永远留不住”。阻止默认动作就够了。
    {
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let ev: &bindings::Event = val.unchecked_ref();
            ev.prevent_default();
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("contextmenu", &handler);
        listeners.push(Listener {
            target,
            kind: "contextmenu".to_string(),
            handler,
        });
    }

    // ---- wheel（必须非被动）----
    {
        let evs = Rc::clone(&events);
        let wheel_canvas_h = Rc::clone(&canvas_h);
        let wheel_canvas_w = Rc::clone(&canvas_w);
        let wheel_dpr = Rc::clone(&dpr_cell);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let we: &bindings::WheelEvent = val.unchecked_ref();
            // WheelEvent 继承 MouseEvent：坐标与修饰键都能从同一个 JS 对象取。
            let me: &bindings::MouseEvent = val.unchecked_ref();
            let dpr = wheel_dpr.get();
            let (x, y) = keys::pointer_pos(
                dpr,
                wheel_canvas_w.get(),
                wheel_canvas_h.get(),
                me.offset_x() as f32,
                me.offset_y() as f32,
            );
            let mods =
                keys::mods_from_event(me.ctrl_key(), me.shift_key(), me.alt_key(), me.meta_key());
            push_wheel(
                &evs,
                x,
                y,
                // 坐标统一到设备像素；delta 归一化为框架滚轮单位（DPI 缩放由控件应用一次）。
                keys::wheel_delta_from_dom_device(
                    we.delta_y(),
                    we.delta_mode(),
                    wheel_canvas_h.get(),
                    dpr,
                ),
                mods,
            );
            // 阻止页面跟着滚（需配合下面的 passive: false）。
            let ev: &bindings::Event = val.unchecked_ref();
            ev.prevent_default();
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        // **为何不传 `{ passive: false }`**：浏览器对 `wheel` 的"默认被动"仅适用于
        // `window` / `document` / `body`；挂在 **canvas 元素上的 wheel 监听器默认就是非被动**的，
        // `preventDefault()` 直接生效。若将来改挂在 `window` 上，就必须换回
        // `add_event_listener_with_options(..., { passive: false })`（绑定已就位）。
        target.add_event_listener("wheel", &handler);
        listeners.push(Listener {
            target,
            kind: "wheel".to_string(),
            handler,
        });
    }

    // ---- 剪贴板：paste / cut（窗口级，只在焦点属于我们时接管）----
    //
    // 为什么只监听 `paste`、不监听 `copy`：
    // 浏览器的 `copy` 事件在 `keydown` 的**默认动作**里触发，**早于**框架把
    // `RawEvent::KeyDown` 派发给控件（事件要排队到下一帧）——也就是说 `copy`
    // 到达时控件还没来得及把选区写进剪贴板，此刻缓存里只有**上一次**的内容。
    // 因此"写系统剪贴板"走同步路径：控件在帧内 `set_text` 时用临时 input +
    // `execCommand("copy")` 立刻写（见 `clipboard_to_system`）。
    //
    // `paste` 正好相反：它写入缓存**早于**控件读缓存（同一帧稍后），所以 Ctrl+V
    // 能拿到浏览器刚给的外部内容 —— 这是浏览器里唯一**同步**读到剪贴板的入口。
    if bindings::global_window().is_some() {
        let canvas_for_paste = canvas_js.clone();
        let ime_for_paste = ime_element.as_ref().map(clone_element);
        let ime_textarea_for_paste = ime_textarea_element.as_ref().map(clone_element);
        let editable_owner_for_paste = editable_owner.clone();
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let canvas: &bindings::HtmlCanvasElement = canvas_for_paste.unchecked_ref();
            if !focus_is_ours(
                canvas,
                ime_for_paste.as_ref(),
                ime_textarea_for_paste.as_ref(),
                editable_owner_for_paste.as_deref(),
            ) {
                return; // 页面里别家的输入框：不归我们
            }
            let ce: &bindings::ClipboardEvent = val.unchecked_ref();
            let Some(dt) = ce.clipboard_data() else {
                return; // 合成事件可能没有 clipboardData
            };
            crate::web_clipboard::store_pasted(dt.get_data(crate::web_clipboard::MIME_TEXT));
            // **阻止默认插入**：焦点在隐藏 input 上，不拦的话它自己也会吃一份文本，
            // 与框架的文本缓冲重复。
            let ev: &bindings::Event = val.unchecked_ref();
            ev.prevent_default();
        });
        let target: bindings::EventTarget = global_window_target();
        target.add_event_listener("paste", &handler);
        listeners.push(Listener {
            target,
            kind: "paste".to_string(),
            handler,
        });
    }

    // ---- 剪贴板：cut（原生删除前抓取选区并同步内部缓存）----
    //
    // `cut` 在 keydown 默认动作中触发，时序位于浏览器删除选区之前，因此此时
    // 隐藏代理仍保留完整 value 与 selection。此监听只处理原生 input/textarea
    // 代理：contenteditable mirror 的 Range 语义不同，本次明确不接入。
    //
    // 先登记内部同步缓存，再通过 `ClipboardEvent.clipboardData.setData` 写
    // 纯文本；这是事件 API 的同步写路径，不依赖 Promise/权限。键盘 Ctrl+X
    // 已由 keydown 闸门阻止默认动作并交给 TextInput/TextArea，因此这里只
    // 服务右键菜单等非键盘原生 cut；**不调用 preventDefault**，让该原生
    // 路径继续删除选区并触发 input 全量快照。
    if let (Some(input_js), Some(input_element)) = (ime_input.as_ref(), ime_element.as_ref()) {
        let input_for_cut = input_js.clone();
        let textarea_for_cut = ime_textarea.clone();
        let ime_for_cut = clone_element(input_element);
        let ime_textarea_for_cut = ime_textarea_element.as_ref().map(clone_element);
        let editable_owner_for_cut = editable_owner.clone();
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let Some(kind) = active_ime_proxy_kind(
                &ime_for_cut,
                ime_textarea_for_cut.as_ref(),
                editable_owner_for_cut.as_deref(),
            ) else {
                return;
            };
            if !matches!(
                kind,
                crate::ime_binding::ProxyKind::Input | crate::ime_binding::ProxyKind::TextArea
            ) {
                return;
            }
            let Some(proxy) = ime_proxy_from_js(&input_for_cut, textarea_for_cut.as_ref(), kind)
            else {
                return;
            };
            let start = proxy.selection_start().unwrap_or(0);
            let end = proxy.selection_end().unwrap_or(start);
            let Some(text) = selected_proxy_text(&proxy.value(), start, end) else {
                return;
            };

            crate::web_clipboard::store_cut(text.clone());
            let ce: &bindings::ClipboardEvent = val.unchecked_ref();
            if let Some(dt) = ce.clipboard_data() {
                dt.set_data(crate::web_clipboard::MIME_TEXT, &text);
            }
        });
        let target: bindings::EventTarget = global_window_target();
        target.add_event_listener("cut", &handler);
        listeners.push(Listener {
            target,
            kind: "cut".to_string(),
            handler,
        });
    }

    // ---- window 级键盘与文本监听（**重构**）----
    //
    // 全部挂在 **window** 上：无论焦点在 canvas 还是隐藏 input，事件都会经过 window。
    // 处理器只看两件事：`document.activeElement` 是不是我们自己的元素，
    // 以及事件自己的 `isComposing`。**不再维护组字标志**——
    // 那个标志一旦因为浏览器不发 `compositionend` 而卡死，就会把所有按键永久吞掉。

    // ---- keydown：只发控制键（字符由 `input` 提交）----
    if bindings::global_window().is_some() {
        let handler = keydown_handler(
            Rc::clone(&events),
            canvas_js.clone(),
            ime_element.as_ref().map(clone_element),
            ime_textarea_element.as_ref().map(clone_element),
            editable_owner.clone(),
            Rc::clone(&last_committed),
            Rc::clone(&suppress_canvas_refocus),
            state.self_ref.clone(),
        );
        let target: bindings::EventTarget = global_window_target();
        target.add_event_listener("keydown", &handler);
        listeners.push(Listener {
            target,
            kind: "keydown".to_string(),
            handler,
        });
    }

    // ---- canvas focus：Tab 重新进入后把焦点转给隐藏 IME 代理 ----
    //
    // canvas 的 `tabindex="0"` 让它能重新进入页面顺序焦点。浏览器把焦点交给
    // canvas 后，可打印字符仍必须落到当前隐藏代理的 `input` 事件上，否则用户
    // Tab 回来虽然按方向键有反应，却打不出字。
    {
        let suppress_for_focus = Rc::clone(&suppress_canvas_refocus);
        let input_for_focus = ime_input.clone();
        let textarea_for_focus = ime_textarea.clone();
        let proxy_kind_for_focus = Rc::clone(&state.ime_proxy_kind);
        #[cfg(feature = "web-editable-mirror")]
        let editable_mirror_for_focus = Rc::clone(&ime_editable_last);

        let handler = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
            // Tab 出口专用的同步放行：这次 canvas 获焦只是为了给浏览器一个
            // 正确的顺序焦点起点，不能再把焦点转回代理。
            if suppress_for_focus.replace(false) {
                return;
            }

            let kind = proxy_kind_for_focus.get();
            #[cfg(feature = "web-editable-mirror")]
            if kind == crate::ime_binding::ProxyKind::Mirror {
                if let Some(mirror) = editable_mirror_for_focus
                    .borrow()
                    .as_ref()
                    .filter(|mirror| mirror.is_connected())
                {
                    mirror.focus();
                    return;
                }
            }
            if kind == crate::ime_binding::ProxyKind::TextArea {
                if let Some(textarea_js) = textarea_for_focus.as_ref() {
                    let textarea: &bindings::HtmlTextAreaElement = textarea_js.unchecked_ref();
                    textarea.focus();
                } else if let Some(input_js) = input_for_focus.as_ref() {
                    let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
                    input.focus();
                }
            } else if let Some(input_js) = input_for_focus.as_ref() {
                let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
                input.focus();
            }
            // 没有可用代理时保持 canvas 焦点，至少方向键/快捷键仍可用。
        });
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("focus", &handler);
        listeners.push(Listener {
            target,
            kind: "focus".to_string(),
            handler,
        });
    }

    // ---- keyup：释放语义（长按手势靠它收尾）----
    if bindings::global_window().is_some() {
        let handler = keyup_handler(
            Rc::clone(&events),
            canvas_js.clone(),
            ime_element.as_ref().map(clone_element),
            ime_textarea_element.as_ref().map(clone_element),
            editable_owner.clone(),
        );
        let target: bindings::EventTarget = global_window_target();
        target.add_event_listener("keyup", &handler);
        listeners.push(Listener {
            target,
            kind: "keyup".to_string(),
            handler,
        });
    }

    // ---- 文件拖放：dragenter/dragover 只负责允许 drop，drop 才产事件 ----
    //
    // 监听挂在 canvas 上而不是 window：页面里其它区域的文件拖放不归我们。
    // `dragover` 必须 `preventDefault()`，否则浏览器不会把 canvas 当成合法落点。
    {
        let handler = drag_guard_handler();
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("dragenter", &handler);
        listeners.push(Listener {
            target,
            kind: "dragenter".to_string(),
            handler,
        });
    }
    {
        let handler = drag_guard_handler();
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("dragover", &handler);
        listeners.push(Listener {
            target,
            kind: "dragover".to_string(),
            handler,
        });
    }
    {
        let handler = file_drop_handler(
            Rc::clone(&events),
            Rc::clone(&canvas_w),
            Rc::clone(&canvas_h),
            Rc::clone(&dpr_cell),
        );
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        target.add_event_listener("drop", &handler);
        listeners.push(Listener {
            target,
            kind: "drop".to_string(),
            handler,
        });
    }

    // ---- composition（与 keydown 一样挂 window）----
    if let (Some(input_js), Some(input_element)) = (ime_input.as_ref(), ime_element.as_ref()) {
        let textarea_js = ime_textarea.clone();
        let textarea_element = ime_textarea_element.as_ref().map(clone_element);

        // compositionstart：进入组字，清空旧值，给界面一个空的预编辑串
        {
            let evs = Rc::clone(&events);
            let input_for_clear = input_js.clone();
            let textarea_for_clear = textarea_js.clone();
            let ime_for = clone_element(input_element);
            let ime_textarea_for = textarea_element.as_ref().map(clone_element);
            let composing_for = Rc::clone(&ime_composing);
            let value_proxy_for = Rc::clone(&ime_value_proxy);
            let editable_owner_for = editable_owner.clone();
            let epoch_for = Rc::clone(&ime_epoch);
            let composition_for = Rc::clone(&ime_composition_epoch);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
                let Some(kind) = active_ime_proxy_kind(
                    &ime_for,
                    ime_textarea_for.as_ref(),
                    editable_owner_for.as_deref(),
                ) else {
                    return; // 组字发在别的输入框上：不归我们
                };
                composing_for.set(true);
                let epoch = epoch_for.get();
                composition_for.set(epoch);
                // 全文代理必须保留完整正文，让输入法在原文基础上组字；
                // 敏感/旧路径仍清空 value，避免候选串留下明文。
                if !value_proxy_for.get() {
                    let input: &bindings::HtmlInputElement = input_for_clear.unchecked_ref();
                    let textarea: Option<&bindings::HtmlTextAreaElement> = textarea_for_clear
                        .as_ref()
                        .map(|value| value.unchecked_ref());
                    clear_active_ime_proxy_value(input, textarea, kind);
                }
                evs.borrow_mut().push_back(RawEvent::Ime {
                    text: String::new(),
                    composition: true,
                    epoch,
                });
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("compositionstart", &handler);
            listeners.push(Listener {
                target,
                kind: "compositionstart".to_string(),
                handler,
            });
        }
        // compositionupdate：只画不提交
        {
            let evs = Rc::clone(&events);
            let input_for_read = input_js.clone();
            let textarea_for_read = textarea_js.clone();
            let ime_for = clone_element(input_element);
            let ime_textarea_for = textarea_element.as_ref().map(clone_element);
            let editable_owner_for = editable_owner.clone();
            let composing_for = Rc::clone(&ime_composing);
            let epoch_for = Rc::clone(&ime_epoch);
            let composition_for = Rc::clone(&ime_composition_epoch);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                let Some(kind) = active_ime_proxy_kind(
                    &ime_for,
                    ime_textarea_for.as_ref(),
                    editable_owner_for.as_deref(),
                ) else {
                    return;
                };
                if !composing_for.get() {
                    return;
                }
                let epoch = epoch_for.get();
                let token = composition_for.get();
                if token != 0 && token != epoch {
                    return;
                }
                let ce: &bindings::CompositionEvent = val.unchecked_ref();
                let data = ce.data();
                let preedit = composition_from_ime_event(
                    &data,
                    kind,
                    editable_owner_for.as_deref(),
                    &input_for_read,
                    textarea_for_read.as_ref(),
                );
                evs.borrow_mut()
                    .push_back(RawEvent::ImePreedit { preedit, epoch });
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("compositionupdate", &handler);
            listeners.push(Listener {
                target,
                kind: "compositionupdate".to_string(),
                handler,
            });
        }
        // compositionend：**唯一提交点**，记下已提交串供 input 去重
        {
            let evs = Rc::clone(&events);
            let last_for = Rc::clone(&last_committed);
            let input_for_clear = input_js.clone();
            let textarea_for_clear = textarea_js.clone();
            let ime_for = clone_element(input_element);
            let ime_textarea_for = textarea_element.as_ref().map(clone_element);
            let pending_for = Rc::clone(&pending_ime_edit);
            let focus_for = Rc::clone(&ime_focus_id);
            let composing_for = Rc::clone(&ime_composing);
            let value_proxy_for = Rc::clone(&ime_value_proxy);
            let editable_owner_for = editable_owner.clone();
            let epoch_for = Rc::clone(&ime_epoch);
            let composition_for = Rc::clone(&ime_composition_epoch);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                let Some(kind) = active_ime_proxy_kind(
                    &ime_for,
                    ime_textarea_for.as_ref(),
                    editable_owner_for.as_deref(),
                ) else {
                    return; // 组字发在别的输入框上：不归我们
                };
                let was_composing = composing_for.replace(false);
                let token = composition_for.replace(0);
                let current_epoch = epoch_for.get();
                if token != 0 && token != current_epoch {
                    last_for.borrow_mut().clear();
                    return;
                }
                let epoch = if token == 0 { current_epoch } else { token };
                let ce: &bindings::CompositionEvent = val.unchecked_ref();
                if value_proxy_for.get() {
                    #[cfg(feature = "web-editable-mirror")]
                    let mirror_proxy = kind == crate::ime_binding::ProxyKind::Mirror;
                    #[cfg(not(feature = "web-editable-mirror"))]
                    let mirror_proxy = false;
                    if mirror_proxy {
                        #[cfg(feature = "web-editable-mirror")]
                        if let Some(mirror) = editable_mirror_event_target(
                            &val,
                            editable_owner_for.as_deref().unwrap_or_default(),
                        ) {
                            queue_editable_mirror_edit(&mirror, &focus_for, &pending_for, &evs);
                        }
                    } else if let Some(proxy) =
                        ime_proxy_from_js(&input_for_clear, textarea_for_clear.as_ref(), kind)
                    {
                        queue_ime_proxy_edit(proxy, &focus_for, &pending_for, &evs);
                    }
                    // 全量快照路径不依赖旧版单串去重标记。
                    last_for.borrow_mut().clear();
                    return;
                }
                let text = ce.data();
                let input: &bindings::HtmlInputElement = input_for_clear.unchecked_ref();
                let textarea: Option<&bindings::HtmlTextAreaElement> = textarea_for_clear
                    .as_ref()
                    .map(|value| value.unchecked_ref());
                clear_active_ime_proxy_value(input, textarea, kind);
                if !text.is_empty() {
                    *last_for.borrow_mut() = text.clone();
                    evs.borrow_mut().push_back(RawEvent::Ime {
                        text,
                        composition: false,
                        epoch,
                    });
                } else {
                    last_for.borrow_mut().clear();
                    if was_composing {
                        // 取消组字：浏览器以空 `compositionend` 结束，但控件侧
                        // 的 `preedit` 只有收到空 `Compose` 才会清空。漏掉这一条
                        // 会让已取消的拼音串继续画在插入符处。
                        let cancel_epoch = advance_ime_epoch(&epoch_for);
                        evs.borrow_mut().push_back(RawEvent::Ime {
                            text: String::new(),
                            composition: true,
                            epoch: cancel_epoch,
                        });
                    }
                }
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("compositionend", &handler);
            listeners.push(Listener {
                target,
                kind: "compositionend".to_string(),
                handler,
            });
        }

        // ---- input：**ASCII 字符的唯一通路** ----
        //
        // 极简接线：只看事件自己的 `isComposing`。
        // 组字中的 `input` 是预编辑（不能当正文插入），组字结束由
        // `compositionend` 提交；非组字的 `input` 就是真实输入。
        {
            let evs = Rc::clone(&events);
            let last_for = Rc::clone(&last_committed);
            let input_for_read = input_js.clone();
            let textarea_for_read = textarea_js.clone();
            let ime_for = clone_element(input_element);
            let ime_textarea_for = textarea_element.as_ref().map(clone_element);
            let pending_for = Rc::clone(&pending_ime_edit);
            let focus_for = Rc::clone(&ime_focus_id);
            let value_proxy_for = Rc::clone(&ime_value_proxy);
            let editable_owner_for = editable_owner.clone();
            let epoch_for = Rc::clone(&ime_epoch);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                let Some(kind) = active_ime_proxy_kind(
                    &ime_for,
                    ime_textarea_for.as_ref(),
                    editable_owner_for.as_deref(),
                ) else {
                    return; // 页面其它元素的 input 事件：不归我们
                };
                let ev: &bindings::Event = val.unchecked_ref();
                if ev.is_composing() {
                    return;
                }
                if value_proxy_for.get() {
                    #[cfg(feature = "web-editable-mirror")]
                    let mirror_proxy = kind == crate::ime_binding::ProxyKind::Mirror;
                    #[cfg(not(feature = "web-editable-mirror"))]
                    let mirror_proxy = false;
                    if mirror_proxy {
                        #[cfg(feature = "web-editable-mirror")]
                        if let Some(mirror) = editable_mirror_event_target(
                            &val,
                            editable_owner_for.as_deref().unwrap_or_default(),
                        ) {
                            queue_editable_mirror_edit(&mirror, &focus_for, &pending_for, &evs);
                        }
                    } else if let Some(proxy) =
                        ime_proxy_from_js(&input_for_read, textarea_for_read.as_ref(), kind)
                    {
                        queue_ime_proxy_edit(proxy, &focus_for, &pending_for, &evs);
                    }
                    last_for.borrow_mut().clear();
                    return;
                }
                let input: &bindings::HtmlInputElement = input_for_read.unchecked_ref();
                let textarea: Option<&bindings::HtmlTextAreaElement> = textarea_for_read
                    .as_ref()
                    .map(|value| value.unchecked_ref());
                if kind == crate::ime_binding::ProxyKind::TextArea {
                    clear_active_ime_proxy_value(input, textarea, kind);
                    last_for.borrow_mut().clear();
                    return;
                }
                let text = input.value();
                if text.is_empty() {
                    last_for.borrow_mut().clear();
                    return;
                }
                input.set_value("");
                // compositionend 已经提交过同一个串：浏览器随后补发的 input
                // 只是同一笔提交的回声，必须丢弃；标记只消费一次。
                let committed = std::mem::take(&mut *last_for.borrow_mut());
                if keys::is_duplicate_commit(&committed, &text) {
                    return;
                }
                evs.borrow_mut().push_back(RawEvent::Ime {
                    text,
                    composition: false,
                    epoch: epoch_for.get(),
                });
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("input", &handler);
            listeners.push(Listener {
                target,
                kind: "input".to_string(),
                handler,
            });
        }

        // ---- beforeinput：普通代理的 surrounding-text 删除事务 ----
        //
        // 普通 hidden input/textarea 代理持有完整正文与选区，而控件只导出
        // 以插入符为中心的有界 TextStoreSnapshot。浏览器默认删除（右键菜单、
        // 移动端虚拟键盘、合成删除等）在 `beforeinput` 阶段同步捕获焦点快照、
        // epoch 与 DOM 选区，映射成受修订号/世代/字素边界校验的
        // `TextStoreDeleteRequest` 并排入下一帧的控件事务。只有当请求被完整
        // 接受时才 `preventDefault()`；任何不支持、过期、组合态、敏感或无法
        // 证明安全的场景都放行浏览器默认行为，绝不在这里直接写 DOM/TextBuffer。
        {
            let evs = Rc::clone(&events);
            let input_js_for_delete = input_js.clone();
            let textarea_js_for_delete = textarea_js.clone();
            let input_element_for_delete = clone_element(input_element);
            let textarea_element_for_delete = textarea_element.as_ref().map(clone_element);
            let editable_owner_for_delete = editable_owner.clone();
            let state_for_delete = state.self_ref.clone();
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                let ev: &bindings::Event = val.unchecked_ref();
                let Ok(target) = ev.target().dyn_into::<bindings::Element>() else {
                    return;
                };
                let active_kind = active_ime_proxy_kind(
                    &input_element_for_delete,
                    textarea_element_for_delete.as_ref(),
                    editable_owner_for_delete.as_deref(),
                );
                let Some(active_kind) = active_kind else {
                    return;
                };
                let active_element = match active_kind {
                    crate::ime_binding::ProxyKind::Input => &input_element_for_delete,
                    crate::ime_binding::ProxyKind::TextArea => {
                        let Some(textarea) = textarea_element_for_delete.as_ref() else {
                            return;
                        };
                        textarea
                    }
                    _ => return,
                };
                if !target.is_same_node(active_element) || ev.is_composing() {
                    return;
                }
                let input_event: &bindings::InputEvent = val.unchecked_ref();
                let input_type = input_event.input_type();
                if crate::ime_binding::browser_delete_kind(&input_type).is_none() {
                    return;
                }

                let Some(weak) = state_for_delete.upgrade() else {
                    return;
                };
                let Ok(state) = weak.try_borrow() else {
                    return;
                };
                if !crate::ime_binding::proxy_delete_is_eligible(
                    Some(active_kind),
                    state.ime_proxy_kind.get(),
                    state.ime_composing.get(),
                    state.ime_value_proxy.get(),
                    state.focus_sensitive.get(),
                    state.pending_ime_edit.borrow().is_some(),
                ) {
                    return;
                }
                let Some(tree) = state.tree.as_ref() else {
                    return;
                };
                let Some(proxy) = ime_proxy_from_js(
                    &input_js_for_delete,
                    textarea_js_for_delete.as_ref(),
                    active_kind,
                ) else {
                    return;
                };
                let document = proxy.value();
                let (Some(start_utf16), Some(end_utf16)) =
                    (proxy.selection_start(), proxy.selection_end())
                else {
                    return;
                };
                let direction =
                    crate::ime_binding::SelectionDirection::from_dom(&proxy.selection_direction());
                let epoch = state.ime_epoch.get();
                let Some(request) = plan_proxy_delete_request(
                    tree,
                    active_kind,
                    epoch,
                    &document,
                    start_utf16 as usize,
                    end_utf16 as usize,
                    direction,
                    &input_type,
                ) else {
                    return;
                };
                if duplicate_pending_delete(&evs.borrow(), &request) {
                    // Do not queue the same revision-bound request twice and do
                    // not swallow the browser default: the subsequent `input`
                    // event captures the full value/selection and removes the
                    // older pending delete via `queue_ime_proxy_edit`.
                    return;
                }
                evs.borrow_mut().push_back(RawEvent::ImeDelete { request });
                ev.prevent_default();
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("beforeinput", &handler);
            listeners.push(Listener {
                target,
                kind: "beforeinput".to_string(),
                handler,
            });
        }

        // ---- experimental editable mirror: plain-text gate ----
        #[cfg(feature = "web-editable-mirror")]
        if let Some(owner) = editable_owner.clone() {
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                let Some(mirror) = editable_mirror_event_target(&val, &owner) else {
                    return;
                };
                let input: &bindings::InputEvent = val.unchecked_ref();
                let multiline = mirror.get_attribute("aria-multiline").as_deref() == Some("true");
                if editable_beforeinput_is_blocked(
                    &input.input_type(),
                    input.data().as_deref(),
                    multiline,
                ) {
                    let event: &bindings::Event = val.unchecked_ref();
                    event.prevent_default();
                }
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("beforeinput", &handler);
            listeners.push(Listener {
                target,
                kind: "beforeinput".to_string(),
                handler,
            });
        }

        #[cfg(feature = "web-editable-mirror")]
        if let Some(owner) = editable_owner.clone() {
            let last_for = Rc::clone(&last_committed);
            let composing_for = Rc::clone(&ime_composing);
            let composition_for = Rc::clone(&ime_composition_epoch);
            let epoch_for = Rc::clone(&ime_epoch);
            let events_for = Rc::clone(&events);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                if editable_mirror_event_target(&val, &owner).is_some() {
                    last_for.borrow_mut().clear();
                    let was_composing = composing_for.replace(false);
                    composition_for.set(0);
                    let epoch = advance_ime_epoch(&epoch_for);
                    if was_composing {
                        events_for.borrow_mut().push_back(RawEvent::Ime {
                            text: String::new(),
                            composition: true,
                            epoch,
                        });
                    }
                }
            });
            let target: bindings::EventTarget = global_window_target();
            target.add_event_listener("focusout", &handler);
            listeners.push(Listener {
                target,
                kind: "focusout".to_string(),
                handler,
            });
        }

        // ---- blur：隐藏代理离焦→清掉去重标记 ----
        {
            let last_for = Rc::clone(&last_committed);
            let composing_for = Rc::clone(&ime_composing);
            let composition_for = Rc::clone(&ime_composition_epoch);
            let epoch_for = Rc::clone(&ime_epoch);
            let events_for_blur = Rc::clone(&events);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
                last_for.borrow_mut().clear();
                let was_composing = composing_for.replace(false);
                composition_for.set(0);
                let epoch = advance_ime_epoch(&epoch_for);
                // 离开代理可能发生在组字中途（切换窗口/点击别处），浏览器
                // 未必补发空 `compositionend`；显式清控件 preedit。
                if was_composing {
                    events_for_blur.borrow_mut().push_back(RawEvent::Ime {
                        text: String::new(),
                        composition: true,
                        epoch,
                    });
                }
            });
            let target: bindings::EventTarget = input_js.clone().unchecked_into();
            target.add_event_listener("blur", &handler);
            listeners.push(Listener {
                target,
                kind: "blur".to_string(),
                handler,
            });
        }
        if let Some(textarea_js) = textarea_js.clone() {
            let last_for = Rc::clone(&last_committed);
            let composing_for = Rc::clone(&ime_composing);
            let composition_for = Rc::clone(&ime_composition_epoch);
            let epoch_for = Rc::clone(&ime_epoch);
            let events_for_blur = Rc::clone(&events);
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
                last_for.borrow_mut().clear();
                let was_composing = composing_for.replace(false);
                composition_for.set(0);
                let epoch = advance_ime_epoch(&epoch_for);
                if was_composing {
                    events_for_blur.borrow_mut().push_back(RawEvent::Ime {
                        text: String::new(),
                        composition: true,
                        epoch,
                    });
                }
            });
            let target: bindings::EventTarget = textarea_js.unchecked_into();
            target.add_event_listener("blur", &handler);
            listeners.push(Listener {
                target,
                kind: "blur".to_string(),
                handler,
            });
        }
    }

    // ---- canvas 自身 CSS 尺寸：ResizeObserver ----
    //
    // 只监听 `window.resize` 会漏掉"窗口没变、canvas 容器变了"的情况：
    // 侧栏宽度、分栏拖动、折叠面板都会改变 `clientWidth/clientHeight`，
    // 但不派发 window resize。这里只置待处理标志，真正的读取尺寸、重建缓冲、
    // 重排都在帧首 `apply_pending()` 里做，避免在 DOM 回调中借用 `WasmState`。
    {
        let pending = Rc::clone(&state.pending_resize);
        let callback = Closure::<dyn FnMut(JsValue)>::new(move |_entries: JsValue| {
            pending.set(true);
        });
        // 老浏览器没有 `ResizeObserver` 时 `new` 会抛异常；`catch` 绑定把它变成
        // `Err`，保留下面的 window resize 回退，不让应用起不来。
        if let Ok(observer) = bindings::ResizeObserver::new(&callback) {
            let canvas: &bindings::Element = state.canvas.unchecked_ref();
            observer.observe(canvas);
            state.resize_observer = Some(ResizeObserverHandle {
                observer,
                _callback: callback,
            });
        }
    }

    // ---- window resize（P4）----
    //
    // 保留这条路径有两个作用：① 旧浏览器没有 ResizeObserver 时回退；
    // ② DPR 变化（跨屏拖动、浏览器缩放）不一定改变元素 CSS 尺寸，但会改变
    // 设备像素尺寸，需要重新读取 `devicePixelRatio`。
    if let Some(win) = bindings::global_window() {
        let pending = Rc::clone(&state.pending_resize);
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
            pending.set(true);
        });
        let win_js: JsValue = win.into();
        let target: bindings::EventTarget = win_js.unchecked_into();
        target.add_event_listener("resize", &handler);
        listeners.push(Listener {
            target,
            kind: "resize".to_string(),
            handler,
        });
    }

    // ---- window focus / blur：回来时把焦点还给隐藏 input ----
    //
    // 场景：用户切到别的标签页再回来，焦点丢了 → 键盘不响应。
    // 但**不能无条件抢**：若用户正在地址栏打字，抢焦点会打断他。
    // 判定用纯函数 `keys::should_refocus`（带单测）。
    if let Some(win) = bindings::global_window() {
        let input_js = ime_input.clone();
        let textarea_js = ime_textarea.clone();
        let proxy_kind_for_focus = Rc::clone(&state.ime_proxy_kind);
        let had_focus_for = Rc::clone(&input_had_focus_cell);
        let canvas_for_blur = canvas_js.clone();
        let ime_for_blur = ime_element.as_ref().map(clone_element);
        let ime_textarea_for_blur = ime_textarea_element.as_ref().map(clone_element);
        let editable_owner_for_blur = editable_owner.clone();
        let lifecycle_active_for_blur = Rc::clone(&lifecycle_active);
        let events_for_blur = Rc::clone(&state.events);
        let pointer_state_for_blur = Rc::clone(&pointer_state);
        let capture_for_blur = canvas_for_capture.clone();
        let pending_cursor_for_blur = Rc::clone(&state.pending_cursor);
        let on_blur = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
            pending_cursor_for_blur.set(None);
            cancel_all_pointer_captures(
                &pointer_state_for_blur,
                &capture_for_blur,
                &events_for_blur,
            );
            if let Some(event) = lifecycle_event_transition(
                &lifecycle_active_for_blur,
                false,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated,
            ) {
                events_for_blur.borrow_mut().push_back(event);
            }
            // **看真实焦点，不看"是否交互过"**：用户点了页面外部 input 再切标签，
            // interacted 仍为 true，但焦点早已不属于 Y901，回来时不能抢。
            let canvas: &bindings::HtmlCanvasElement = canvas_for_blur.unchecked_ref();
            had_focus_for.set(focus_is_ours(
                canvas,
                ime_for_blur.as_ref(),
                ime_textarea_for_blur.as_ref(),
                editable_owner_for_blur.as_deref(),
            ));
        });
        let win_js: JsValue = win.clone();
        let win_target: bindings::EventTarget = win_js.unchecked_into();
        win_target.add_event_listener("blur", &on_blur);
        listeners.push(Listener {
            target: win_target,
            kind: "blur".to_string(),
            handler: on_blur,
        });

        let interacted_for = Rc::clone(&interacted_cell);
        let had_focus_for = Rc::clone(&input_had_focus_cell);
        let lifecycle_active_for_focus = Rc::clone(&lifecycle_active);
        let events_for_focus = Rc::clone(&state.events);
        #[cfg(feature = "web-editable-mirror")]
        let editable_mirror_for_focus = Rc::clone(&ime_editable_last);
        let on_focus = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
            if let Some(event) = lifecycle_event_transition(
                &lifecycle_active_for_focus,
                true,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated,
            ) {
                events_for_focus.borrow_mut().push_back(event);
            }
            if keys::should_refocus(interacted_for.get(), had_focus_for.get()) {
                let kind = proxy_kind_for_focus.get();
                #[cfg(feature = "web-editable-mirror")]
                if kind == crate::ime_binding::ProxyKind::Mirror {
                    if let Some(mirror) = editable_mirror_for_focus
                        .borrow()
                        .as_ref()
                        .filter(|mirror| mirror.is_connected())
                    {
                        mirror.focus();
                        return;
                    }
                }
                if kind == crate::ime_binding::ProxyKind::TextArea {
                    if let Some(textarea_js) = textarea_js.as_ref() {
                        let textarea: &bindings::HtmlTextAreaElement = textarea_js.unchecked_ref();
                        textarea.focus();
                    } else if let Some(input_js) = input_js.as_ref() {
                        let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
                        input.focus();
                    }
                } else if let Some(input_js) = input_js.as_ref() {
                    let input: &bindings::HtmlInputElement = input_js.unchecked_ref();
                    input.focus();
                }
            }
        });
        let win_js: JsValue = win.into();
        let win_target: bindings::EventTarget = win_js.unchecked_into();
        win_target.add_event_listener("focus", &on_focus);
        listeners.push(Listener {
            target: win_target,
            kind: "focus".to_string(),
            handler: on_focus,
        });
    }

    // ---- document visibilitychange：页面隐藏/恢复（独立于 window focus/blur）----
    if let Some(document) = bindings::global_window().and_then(|window| window.document()) {
        let events_for_visibility = Rc::clone(&state.events);
        let lifecycle_suspended_for_visibility = Rc::clone(&lifecycle_suspended);
        let initially_hidden = document.hidden();
        if let Some(event) = lifecycle_event_transition(
            &lifecycle_suspended_for_visibility,
            initially_hidden,
            LifecycleEvent::Suspended,
            LifecycleEvent::Resumed,
        ) {
            events_for_visibility.borrow_mut().push_back(event);
        }
        let visibility_events = Rc::clone(&state.events);
        let visibility_suspended = Rc::clone(&lifecycle_suspended);
        let pointer_state_for_visibility = Rc::clone(&pointer_state);
        let capture_for_visibility = canvas_for_capture.clone();
        let pending_cursor_for_visibility = Rc::clone(&state.pending_cursor);
        let on_visibility = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
            let hidden = bindings::global_window()
                .and_then(|window| window.document())
                .map(|document| document.hidden())
                .unwrap_or(false);
            if hidden {
                pending_cursor_for_visibility.set(None);
                cancel_all_pointer_captures(
                    &pointer_state_for_visibility,
                    &capture_for_visibility,
                    &visibility_events,
                );
            }
            if let Some(event) = lifecycle_event_transition(
                &visibility_suspended,
                hidden,
                LifecycleEvent::Suspended,
                LifecycleEvent::Resumed,
            ) {
                visibility_events.borrow_mut().push_back(event);
            }
        });
        let doc_js: JsValue = document.into();
        let doc_target: bindings::EventTarget = doc_js.unchecked_into();
        doc_target.add_event_listener("visibilitychange", &on_visibility);
        listeners.push(Listener {
            target: doc_target,
            kind: "visibilitychange".to_string(),
            handler: on_visibility,
        });
    }

    // ---- WebGL 上下文丢失 / 恢复 ----
    //
    // 上下文丢失事件必须 `preventDefault()` 才允许浏览器后续恢复。
    // 事件回调不能借用 `WasmState`，所以只写共享计数并把 `pending_redraw` 置位：
    // UI 树通常没有脏区，若不在恢复后强制标脏，帧循环会完全跳过渲染，
    // 即使 GPU 资源已经重建，canvas 也会停在丢失后的空白状态。
    #[cfg(feature = "webgl")]
    if let Some(signals) = state.present.webgl_context_signals() {
        let lost_signals = signals.clone();
        let redraw_after_loss = Rc::clone(&state.pending_redraw);
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            let event: &bindings::Event = val.unchecked_ref();
            event.prevent_default();
            lost_signals.record_lost();
            redraw_after_loss.set(true);
        });
        target.add_event_listener("webglcontextlost", &handler);
        listeners.push(Listener {
            target,
            kind: "webglcontextlost".to_string(),
            handler,
        });

        let restored_signals = signals.clone();
        let redraw_after_restore = Rc::clone(&state.pending_redraw);
        let target: bindings::EventTarget = canvas_js.clone().unchecked_into();
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| {
            restored_signals.record_restored();
            redraw_after_restore.set(true);
        });
        target.add_event_listener("webglcontextrestored", &handler);
        listeners.push(Listener {
            target,
            kind: "webglcontextrestored".to_string(),
            handler,
        });
    }

    // ---- 系统主题媒体查询（实时跟随）----
    //
    // 只有显式选择 `ThemeMode::System` 才注册监听器；回调只置位共享标记，
    // 真正的 `matchMedia` 重查与主题解析在下一帧
    // `WasmWindow::take_system_theme_update` 里完成（回调拿不到 `WasmState`）。
    #[cfg(target_arch = "wasm32")]
    if state.theme_mode == Some(y901_ui::theme::ThemeMode::System) {
        if let Some(window) = bindings::global_window() {
            for query_text in ["(prefers-color-scheme: dark)", "(forced-colors: active)"] {
                let Some(query) = window.match_media(query_text) else {
                    continue;
                };
                let pending = Rc::clone(&state.theme_change_pending);
                let handler =
                    Closure::<dyn FnMut(JsValue)>::new(move |_val: JsValue| pending.set(true));
                // `MediaQueryList` 继承 `EventTarget`；手写绑定没有声明继承关系，
                // 这里按运行时真实对象做一次 unchecked 转换。
                let target: bindings::EventTarget = query.unchecked_into();
                target.add_event_listener("change", &handler);
                listeners.push(Listener {
                    target,
                    kind: "change".to_string(),
                    handler,
                });
            }
        }
    }

    // **首帧先同步一次尺寸**：HTML 里 canvas 属性是 800x600，而 CSS 尺寸可能不同。
    state.pending_resize.set(true);
    state.ime_input = ime_input;
    state.ime_textarea = ime_textarea;
    state.listeners = listeners;
    Ok(())
}

/// 调度下一帧：先 drop 旧闭包，再 wrap 新闭包并存起来。
///
/// **为何是自由函数**：`requestAnimationFrame` 的回调必须 `'static`，
/// 拿不到 `&mut WasmRuntime`；而循环里又要再次调度。
/// 把"调度"抽成只靠 `Rc<RefCell<WasmState>>` 的函数，递归就成立了。
///
/// **泄漏风险**：每帧 `take` 掉上一个 `Closure` 后才存入新的，
/// 因此**始终只有一个**存活的闭包，不会随帧数增长。
pub fn schedule_frame(state: Rc<RefCell<WasmState>>) {
    // 取出 holder（不持有 state 的借用，避开接下来的可变借用）
    let holder = {
        let Ok(s) = state.try_borrow() else {
            return; // 重入：本帧就不调度了，不 panic
        };
        if s.disposed {
            return;
        }
        (Rc::clone(&s.raf), Rc::clone(&s.raf_handle))
    };
    let (holder, state_raf_handle) = holder;
    // 先 drop 旧闭包（否则旧回调还持着一个 handler）
    if let Ok(mut slot) = holder.try_borrow_mut() {
        *slot = None;
    }

    // **弱引用破环**：state → raf holder → closure；若 closure 再强引用 state 就是一个环，
    // runtime 永远无法释放。Weak 后，外部所有 Rc drop 时 state 立即释放，
    // 下一次 upgrade() 返回 None，循环自然停下。
    let for_frame = Rc::downgrade(&state);
    let for_next = Rc::downgrade(&state);
    let raf_handle = Rc::clone(&state_raf_handle);
    let cb = Closure::new(move |ts: f64| {
        // ---- 一帧 ----
        {
            let Some(frame_state) = for_frame.upgrade() else {
                return; // runtime 已销毁：不再跑任何帧
            };
            let Ok(mut s) = frame_state.try_borrow_mut() else {
                return; // 重入保护：不 panic，丢掉这一帧
            };
            if s.disposed {
                return; // 拆除请求已生效：不再跑帧，也不再排下一帧
            }
            // dt 来自 rAF 时间戳（毫秒）；首帧默认 16ms。
            let dt_ms = if s.last_frame_ms > 0.0 && ts > s.last_frame_ms {
                (ts - s.last_frame_ms).clamp(1.0, 100.0)
            } else {
                16.0
            };
            s.last_frame_ms = ts;
            // 失败会写入 `WasmDebugState.last_frame.error`；rAF 继续排下一帧，
            // 不因一次帧错误打断浏览器循环（开发者可从统一快照回读原因）。
            let _ = run_frame(&mut s, dt_ms);
        }
        // ---- 排下一帧（必须在上面的借用结束之后）----
        if let Some(next_state) = for_next.upgrade() {
            let alive = next_state
                .try_borrow()
                .map(|state| !state.disposed)
                .unwrap_or(false);
            if alive {
                schedule_frame(next_state);
            }
        }
    });

    if let Some(win) = bindings::global_window() {
        let h = win.request_animation_frame(&cb);
        raf_handle.set(h);
        if let Ok(mut slot) = holder.try_borrow_mut() {
            *slot = Some(cb);
        }
    }
}

impl y901_runtime::PlatformRuntime for WasmRuntime {
    /// 装 host/tree 并启动 rAF 循环；**立即返回 `Ok(())`**（浏览器没有可以阻塞的主循环）。
    fn run(
        &mut self,
        host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        options: y901_runtime::Options,
    ) -> Result<(), String> {
        // Web 目前只消费主题相关选项：启动主题与可选的系统跟随。
        // 字体由显式 `font_registry` 注入，窗口尺寸由 canvas CSS 决定。
        let theme = options.resolved_theme(system_theme());
        WasmRuntime::run_with_theme(self, host, build, theme, options.theme_mode_ref())
    }

    fn run_many(
        &mut self,
        _options_list: Vec<y901_runtime::Options>,
        _make: y901_runtime::WindowFactory,
    ) -> Result<(), String> {
        Err("run_many: Web 后端是单 page/canvas，不支持多窗口；\
             请用 create_runtime_on 为每个 canvas 建立独立 runtime"
            .to_string())
    }

    fn try_run_many(
        &mut self,
        _options_list: Vec<y901_runtime::Options>,
        _make: y901_runtime::TryWindowFactory,
    ) -> Result<(), String> {
        Err("try_run_many: Web 后端是单 page/canvas，不支持多窗口；\
             请用 create_runtime_on 为每个 canvas 建立独立 runtime"
            .to_string())
    }

    /// 浏览器只有一个 page/canvas，不提供桌面式运行期多窗口会话。
    ///
    /// 需要多个独立画布时使用 `y901_shell::create_runtime_on` 创建多个
    /// runtime 实例；它们不是同一个 `run_session` 的窗口集合。
    fn run_session(
        &mut self,
        _initial: Vec<y901_runtime::Options>,
        _make: y901_runtime::session::SessionWindowFactory,
    ) -> Result<(), String> {
        Err(
            "run_session: Web 后端是单 page/canvas，不支持运行期多窗口；\
             请用 create_runtime_on 为每个 canvas 建立独立 runtime"
                .to_string(),
        )
    }

    fn run_session_with_handle(
        &mut self,
        _initial: Vec<y901_runtime::Options>,
        _make: y901_runtime::session::SessionWindowFactory,
        _on_ready: Box<dyn FnOnce(y901_runtime::session::SessionHandle)>,
    ) -> Result<(), String> {
        Err(
            "run_session: Web 后端是单 page/canvas，不支持运行期多窗口；\
             请用 create_runtime_on 为每个 canvas 建立独立 runtime"
                .to_string(),
        )
    }

    fn try_run_session(
        &mut self,
        _initial: Vec<y901_runtime::Options>,
        _make: y901_runtime::session::TrySessionWindowFactory,
    ) -> Result<(), String> {
        Err(
            "try_run_session: Web 后端是单 page/canvas，不支持运行期多窗口；\
             请用 create_runtime_on 为每个 canvas 建立独立 runtime"
                .to_string(),
        )
    }

    fn try_run_session_with_handle(
        &mut self,
        _initial: Vec<y901_runtime::Options>,
        _make: y901_runtime::session::TrySessionWindowFactory,
        _on_ready: Box<dyn FnOnce(y901_runtime::session::SessionHandle)>,
    ) -> Result<(), String> {
        Err(
            "try_run_session: Web 后端是单 page/canvas，不支持运行期多窗口；\
             请用 create_runtime_on 为每个 canvas 建立独立 runtime"
                .to_string(),
        )
    }
}

#[cfg(test)]
mod dispose_after_frame_tests {
    use super::should_dispose_after_frame;
    use crate::FrameStats;

    fn frame(close_requested: bool, close_approved: bool, forced_close: bool) -> FrameStats {
        FrameStats {
            had_work: false,
            need_layout: false,
            presented: false,
            close_requested,
            close_approved,
            forced_close,
        }
    }

    #[test]
    fn approved_close_disposes_the_runtime() {
        assert!(should_dispose_after_frame(&frame(true, true, false)));
    }

    #[test]
    fn forced_close_disposes_the_runtime() {
        assert!(should_dispose_after_frame(&frame(false, false, true)));
    }

    #[test]
    fn vetoed_close_keeps_the_raf_loop_alive() {
        assert!(!should_dispose_after_frame(&frame(true, false, false)));
    }

    #[test]
    fn ordinary_frame_keeps_the_raf_loop_alive() {
        assert!(!should_dispose_after_frame(&frame(false, false, false)));
    }
}

#[cfg(test)]
mod dispose_hook_tests {
    use super::OneShotDisposeHook;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn dispose_hook_fires_exactly_once() {
        let count = Rc::new(Cell::new(0));
        let observed = Rc::clone(&count);
        let mut hook = OneShotDisposeHook::default();
        hook.arm(Box::new(move || observed.set(observed.get() + 1)));

        hook.fire();
        hook.fire();

        assert_eq!(count.get(), 1);
    }

    #[test]
    fn dispose_releases_render_resources_before_firing_registry_hook() {
        let src = include_str!("lib.rs");
        let start = src
            .find("pub fn dispose(&mut self) {")
            .expect("WasmState::dispose 存在");
        let end = src[start..]
            .find("/// 安装一次性销毁钩子")
            .map(|offset| start + offset)
            .expect("set_dispose_hook 边界存在");
        let body = &src[start..end];
        let soft = body
            .find("self.soft.release_resources();")
            .expect("必须释放 SoftBackend 资源");
        let gpu = body
            .find("self.gpu = None;")
            .expect("必须丢弃持久 GpuScene");
        let present = body
            .find("self.present.release_resources();")
            .expect("必须释放 Present/WebGL 资源");
        let hook = body
            .find("self.dispose_hook.fire();")
            .expect("必须触发外层注册表卸载钩子");

        assert!(
            soft < gpu && gpu < present && present < hook,
            "资源必须全部释放后才通知 shell 归还注册表槽位"
        );
        assert!(
            src.contains("pub fn set_dispose_hook(&mut self, hook: Box<dyn FnOnce()>)"),
            "shell 必须能向 WasmState 安装一次性销毁钩子"
        );
    }
}

#[cfg(test)]
mod ime_proxy_position_tests {
    use super::{ime_proxy_css_px, ime_proxy_viewport_position};
    use y901_ui::Pos;

    #[test]
    fn dpr_one_maps_device_pixels_to_css_pixels_directly() {
        let position = ime_proxy_viewport_position(0.0, 0.0, 1.0, Pos::new(120.0, 34.0));
        assert_eq!(position, Some((120.0, 34.0)));
    }

    #[test]
    fn dpr_two_halves_the_caret_offset() {
        let position = ime_proxy_viewport_position(0.0, 0.0, 2.0, Pos::new(120.0, 34.0));
        assert_eq!(position, Some((60.0, 17.0)));
    }

    #[test]
    fn canvas_viewport_offset_is_added_after_dpr_scaling() {
        // 画布左上角在视口 (40, 80) CSS 像素处，插入符在画布内 (200, 100) 设备像素，
        // dpr = 2：期望 (40 + 100, 80 + 50)。
        let position = ime_proxy_viewport_position(40.0, 80.0, 2.0, Pos::new(200.0, 100.0));
        assert_eq!(position, Some((140.0, 130.0)));
    }

    #[test]
    fn non_positive_or_non_finite_dpr_falls_back_to_one() {
        for dpr in [0.0_f32, -2.0, f32::NAN, f32::INFINITY] {
            let position = ime_proxy_viewport_position(10.0, 20.0, dpr, Pos::new(5.0, 6.0));
            assert_eq!(position, Some((15.0, 26.0)), "dpr={dpr} 应退化为 1.0");
        }
    }

    #[test]
    fn non_finite_anchor_or_canvas_rect_is_skipped() {
        assert_eq!(
            ime_proxy_viewport_position(0.0, 0.0, 1.0, Pos::new(f32::NAN, 1.0)),
            None
        );
        assert_eq!(
            ime_proxy_viewport_position(0.0, 0.0, 1.0, Pos::new(1.0, f32::INFINITY)),
            None
        );
        assert_eq!(
            ime_proxy_viewport_position(f64::NAN, 0.0, 1.0, Pos::new(1.0, 1.0)),
            None
        );
        assert_eq!(
            ime_proxy_viewport_position(0.0, f64::INFINITY, 1.0, Pos::new(1.0, 1.0)),
            None
        );
    }

    #[test]
    fn negative_anchor_preserves_relative_offset() {
        // 画布内负坐标（例如候选点位于滚动容器上沿之外）不做钳制：
        // 钳制属于布局层语义，这里只保证换算结果仍是有限值。
        let position = ime_proxy_viewport_position(10.0, 10.0, 2.0, Pos::new(-8.0, -4.0));
        assert_eq!(position, Some((6.0, 8.0)));
    }

    #[test]
    fn css_px_formatting_is_stable() {
        assert_eq!(ime_proxy_css_px(0.0), "0px");
        assert_eq!(ime_proxy_css_px(12.5), "12.5px");
    }
}

#[cfg(test)]
mod cursor_write_tests {
    use super::{
        clear_ime_echo_for_focus_change, cursor_needs_write, focused_control_is_sensitive,
        ime_id_for, ime_proxy_snapshot, ime_transition_requires_clear, ImeProxySnapshot,
    };
    use std::cell::RefCell;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{
        Constraints, EventCtx, EventResult, InputKind, Rect, RenderCtx, Role, Semantics, Size,
        TextMetrics, UiEvent, UiTree, Widget,
    };

    struct Probe {
        id: &'static str,
        sensitive: bool,
        rect: Rect,
    }

    impl Widget for Probe {
        fn id(&self) -> &str {
            self.id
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

        fn focusable(&self) -> bool {
            true
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default().sensitive(self.sensitive)
        }
    }

    struct TextProbe {
        id: &'static str,
        text: &'static str,
        anchor: usize,
        cursor: usize,
        sensitive: bool,
        multiline: bool,
        rect: Rect,
    }

    impl Widget for TextProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn role(&self) -> Role {
            Role::TEXT_INPUT
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(160.0, 24.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn focusable(&self) -> bool {
            true
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
                .exposed(true)
                .value(self.text)
                .action_spec("set_text", InputKind::Text)
                .prop("multiline", self.multiline.to_string())
                .prop("anchor", self.anchor.to_string())
                .prop("cursor", self.cursor.to_string())
                .sensitive(self.sensitive)
        }
    }

    fn focused_text_probe(
        text: &'static str,
        anchor: usize,
        cursor: usize,
        sensitive: bool,
        multiline: bool,
    ) -> UiTree {
        let mut tree = UiTree::new(Box::new(TextProbe {
            id: "probe-input",
            text,
            anchor,
            cursor,
            sensitive,
            multiline,
            rect: Rect::ZERO,
        }));
        assert!(tree.set_focus(Some("probe-input".to_string())).is_ok());
        tree
    }

    /// 值没变、优先级已是 `important`：**不写**（这就是冗余写入的消除点）。
    #[test]
    fn same_value_and_priority_is_skipped() {
        assert!(!cursor_needs_write("text", "important", "text"));
        assert!(!cursor_needs_write("pointer", "important", "pointer"));
    }

    /// 值变了必须写。
    #[test]
    fn changed_value_is_written() {
        assert!(cursor_needs_write("default", "important", "text"));
        assert!(cursor_needs_write("", "", "pointer"));
    }

    /// 值相同但优先级被别的规则清成普通级时仍要补 `important`，
    /// 否则页面里 `canvas { cursor: … }` 会盖掉控件的形状。
    #[test]
    fn missing_important_priority_is_restored() {
        assert!(cursor_needs_write("text", "", "text"));
        assert!(cursor_needs_write("text", "user", "text"));
    }

    #[test]
    fn empty_instance_keeps_the_legacy_ime_id() {
        assert_eq!(ime_id_for("").as_deref(), Ok("y901-ime"));
    }

    #[test]
    fn instance_ime_ids_are_unique() {
        assert_eq!(ime_id_for("left").as_deref(), Ok("y901-ime-left"));
        assert_eq!(ime_id_for("right").as_deref(), Ok("y901-ime-right"));
    }

    #[test]
    fn invalid_instance_ids_are_rejected_before_touching_dom() {
        for id in ["a b", "a#b", "中文", "a.b"] {
            assert!(
                ime_id_for(id).is_err(),
                "非法 DOM id 片段必须被拒绝：{id:?}"
            );
        }
    }

    #[test]
    fn ime_sensitivity_finds_sensitive_controls_inside_popups() {
        let mut tree = UiTree::new(Box::new(Probe {
            id: "root",
            sensitive: false,
            rect: Rect::ZERO,
        }));
        assert!(tree.open_popup(
            Box::new(Probe {
                id: "popup-password",
                sensitive: true,
                rect: Rect::ZERO,
            }),
            Rect::ZERO,
        ));
        assert!(tree.set_focus(Some("popup-password".to_string())).is_ok());
        assert!(
            focused_control_is_sensitive(&tree),
            "浮层里的敏感控件不能被 IME 误判为明文输入"
        );
        assert!(tree.set_focus(None).is_ok());
        assert!(!focused_control_is_sensitive(&tree));
    }

    #[test]
    fn sensitive_to_sensitive_focus_change_requires_ime_clear() {
        assert!(ime_transition_requires_clear(
            Some("password-a"),
            true,
            Some("password-b"),
            true,
        ));
        assert!(
            !ime_transition_requires_clear(Some("password-a"), true, Some("password-a"), true,),
            "同一敏感节点不变时不应每帧清空"
        );
        assert!(ime_transition_requires_clear(
            Some("password-a"),
            true,
            None,
            false,
        ));
    }

    #[test]
    fn ordinary_focus_changes_do_not_reset_ime_content() {
        assert!(!ime_transition_requires_clear(
            Some("name-a"),
            false,
            Some("name-b"),
            false,
        ));
        assert!(ime_transition_requires_clear(
            Some("name-a"),
            false,
            Some("password-b"),
            true,
        ));
    }

    #[test]
    fn ordinary_focus_change_clears_the_previous_ime_echo_token() {
        let token = RefCell::new("admin我".to_string());
        assert!(clear_ime_echo_for_focus_change(
            Some("name-a"),
            Some("name-b"),
            &token
        ));
        assert_eq!(token.borrow().as_str(), "");

        token.replace("same-field".to_string());
        assert!(!clear_ime_echo_for_focus_change(
            Some("name-b"),
            Some("name-b"),
            &token
        ));
        assert_eq!(token.borrow().as_str(), "same-field");
    }

    #[test]
    fn ime_proxy_snapshot_accepts_single_line_plain_text() {
        let tree = focused_text_probe("a👩🏽‍💻b", 1, 17, false, false);
        assert_eq!(
            ime_proxy_snapshot(&tree),
            Some(ImeProxySnapshot {
                kind: crate::ime_binding::ProxyKind::Input,
                text: "a👩🏽‍💻b".to_string(),
                anchor: 1,
                cursor: 17,
            })
        );

        let empty = focused_text_probe("", 0, 0, false, false);
        assert_eq!(
            ime_proxy_snapshot(&empty),
            Some(ImeProxySnapshot {
                kind: crate::ime_binding::ProxyKind::Input,
                text: String::new(),
                anchor: 0,
                cursor: 0,
            }),
            "清空最后一段文本也必须产生合法快照"
        );
    }

    #[test]
    fn ime_proxy_snapshot_accepts_multiline_plain_text() {
        let tree = focused_text_probe("a\nb你", 0, 5, false, true);
        assert_eq!(
            ime_proxy_snapshot(&tree),
            Some(ImeProxySnapshot {
                kind: crate::ime_binding::ProxyKind::TextArea,
                text: "a\nb你".to_string(),
                anchor: 0,
                cursor: 5,
            }),
            "多行 TextArea 必须使用 textarea 代理并保留换行"
        );
    }

    #[test]
    fn ime_proxy_snapshot_rejects_sensitive_inputs() {
        assert!(ime_proxy_snapshot(&focused_text_probe("secret", 0, 0, true, false)).is_none());
        assert!(
            ime_proxy_snapshot(&focused_text_probe("secret\nnote", 0, 0, true, true)).is_none()
        );
    }
}

#[cfg(all(test, feature = "a11y"))]
mod aria_action_dispatch_tests {
    use super::{aria_action_args, dispatch_aria_action, Json};
    use crate::aria::A11yActionWithArgs;
    use std::cell::RefCell;
    use std::rc::Rc;
    use y901_ui::{
        ActionSpec, Constraints, EventCtx, EventResult, InputKind, NodeInfo, Rect, RenderCtx, Role,
        Semantics, Size, TextMetrics, UiEvent, UiTree, Widget,
    };

    type SeenActions = Rc<RefCell<Vec<(String, Json)>>>;

    struct ActionProbe {
        id: &'static str,
        actions: Vec<ActionSpec>,
        seen: SeenActions,
    }

    impl Widget for ActionProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(100.0, 100.0))
        }

        fn arrange(
            &mut self,
            _rect: Rect,
            _metrics: &dyn TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> Rect {
            Rect::ZERO
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if let UiEvent::Action { name, args } = event {
                self.seen.borrow_mut().push((name.clone(), args.clone()));
                EventResult::Handled
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            let mut semantics = Semantics::default().exposed(true);
            semantics.actions = self.actions.clone();
            semantics
        }
    }

    fn action_probe(actions: Vec<ActionSpec>) -> (UiTree, SeenActions) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let tree = UiTree::new(Box::new(ActionProbe {
            id: "probe",
            actions,
            seen: Rc::clone(&seen),
        }));
        (tree, seen)
    }

    fn action(name: &str, args: Json) -> A11yActionWithArgs {
        A11yActionWithArgs {
            target: "probe".to_string(),
            name: name.to_string(),
            args,
        }
    }

    #[test]
    fn parameterized_action_keeps_its_args_until_dispatch() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("select", InputKind::Number)]);
        let args = Json::obj().set("value", 2);

        dispatch_aria_action(&mut tree, action("select", args.clone()));

        assert_eq!(
            seen.borrow().as_slice(),
            &[("select".to_string(), args)],
            "派发链必须保留动作参数，不能替换成空 JSON"
        );
    }

    #[test]
    fn parameterized_action_rejects_extra_fields_and_non_finite_values() {
        let (mut extra_tree, extra_seen) =
            action_probe(vec![ActionSpec::new("select", InputKind::Number)]);
        dispatch_aria_action(
            &mut extra_tree,
            action(
                "select",
                Json::obj().set("value", 2).set("extra", "not allowed"),
            ),
        );
        assert!(
            extra_seen.borrow().is_empty(),
            "带参动作不能把未声明字段转发给控件"
        );

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (mut tree, seen) = action_probe(vec![ActionSpec::new("select", InputKind::Number)]);
            dispatch_aria_action(&mut tree, action("select", Json::obj().set("value", bad)));
            assert!(
                seen.borrow().is_empty(),
                "非有限参数 {bad} 必须在控件看到事件前拒绝"
            );
        }

        let overflow = Json::parse(r#"{"value":1e999}"#)
            .expect("1e999 是合法 JSON 数字，解析器应交给 f64 处理");
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("select", InputKind::Number)]);
        dispatch_aria_action(&mut tree, action("select", overflow));
        assert!(
            seen.borrow().is_empty(),
            "JSON 解析出的非有限数值也必须在 ARIA 边界拒绝"
        );
    }

    #[test]
    fn parameterless_action_still_dispatches_with_an_empty_object() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("click", InputKind::None)]);

        dispatch_aria_action(&mut tree, action("click", Json::obj()));

        assert_eq!(
            seen.borrow().as_slice(),
            &[("click".to_string(), Json::obj())]
        );
    }

    #[test]
    fn parameterless_action_rejects_unexpected_args() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("click", InputKind::None)]);

        dispatch_aria_action(
            &mut tree,
            action("click", Json::obj().set("unexpected", true)),
        );

        assert!(
            seen.borrow().is_empty(),
            "InputKind::None 的动作只能携带空对象"
        );
    }

    #[test]
    fn parameterized_click_without_args_is_rejected() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("click", InputKind::Number)]);

        dispatch_aria_action(&mut tree, action("click", Json::obj()));

        assert!(
            seen.borrow().is_empty(),
            "显式参数化 click 缺参时不能走 DOM 内建空参数路径"
        );
    }

    #[test]
    fn parameterized_click_with_valid_args_dispatches() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("click", InputKind::Number)]);
        let args = Json::obj().set("value", 2);

        dispatch_aria_action(&mut tree, action("click", args.clone()));

        assert_eq!(
            seen.borrow().as_slice(),
            &[("click".to_string(), args)],
            "合法参数化 click 必须原样派发"
        );
    }

    #[test]
    fn legacy_click_without_explicit_spec_still_dispatches_empty_args() {
        let (mut tree, seen) = action_probe(Vec::new());

        dispatch_aria_action(&mut tree, action("click", Json::obj()));

        assert_eq!(
            seen.borrow().as_slice(),
            &[("click".to_string(), Json::obj())],
            "没有显式 ActionSpec 的历史 click 路径必须保留"
        );
    }

    #[test]
    fn mismatched_or_undeclared_parameterized_actions_are_rejected() {
        let (mut typed_tree, typed_seen) =
            action_probe(vec![ActionSpec::new("select", InputKind::Number)]);
        dispatch_aria_action(
            &mut typed_tree,
            action("select", Json::obj().set("value", "2")),
        );
        assert!(
            typed_seen.borrow().is_empty(),
            "参数类型不匹配时必须在控件看到事件前拒绝"
        );

        let (mut undeclared_tree, undeclared_seen) = action_probe(Vec::new());
        dispatch_aria_action(
            &mut undeclared_tree,
            action("select", Json::obj().set("value", 2)),
        );
        assert!(
            undeclared_seen.borrow().is_empty(),
            "未声明的带参动作不能被放行"
        );
    }

    #[test]
    fn virtual_builtin_activation_actions_keep_the_legacy_path() {
        let (tree, _seen) = action_probe(Vec::new());
        let virtual_expand =
            A11yActionWithArgs::new("files#i0", "expand", Json::obj()).expect("action");
        assert_eq!(
            aria_action_args(&tree, &virtual_expand),
            Some(Json::obj()),
            "虚拟 treeitem 由 a11y_virtual_event 翻译，空参数 expand 不能回归"
        );
        let virtual_click_with_args =
            A11yActionWithArgs::new("files#i0", "click", Json::obj().set("value", 1))
                .expect("action");
        assert_eq!(aria_action_args(&tree, &virtual_click_with_args), None);
    }

    fn node_with_semantics(semantics: Semantics) -> NodeInfo {
        NodeInfo {
            id: "probe".to_string(),
            role: Role("table"),
            rect: Rect::new(0.0, 0.0, 100.0, 100.0),
            focused: false,
            semantics,
            active_descendant: None,
            children: Vec::new(),
        }
    }

    #[test]
    fn semantic_action_args_survive_aria_mirror_and_dispatch() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("click", InputKind::Number)]);
        let snapshot = node_with_semantics(
            Semantics::default()
                .exposed(true)
                .action_spec("click", InputKind::Number)
                .state(
                    y901_a11y::aria::ACTION_ARGS_STATE_KEY,
                    Json::obj().set("click", Json::obj().set("value", 2)),
                ),
        );

        let aria = y901_a11y::aria::to_aria_tree(&snapshot).expect("aria tree");
        let raw = aria
            .attr(y901_a11y::aria::ACTION_ARGS_ATTR)
            .expect("生产端必须写出动作参数属性");
        let args = crate::aria::action_args_for_action(Some(raw), "click").expect("解析动作参数");
        dispatch_aria_action(
            &mut tree,
            A11yActionWithArgs {
                target: "probe".to_string(),
                name: "click".to_string(),
                args,
            },
        );

        assert_eq!(
            seen.borrow().as_slice(),
            &[("click".to_string(), Json::obj().set("value", 2))],
            "参数从语义状态经 DOM 激活名到控件必须原样保留"
        );
    }

    #[test]
    fn parameterless_action_emits_no_args_attr_and_dispatches_empty_object() {
        let (mut tree, seen) = action_probe(vec![ActionSpec::new("click", InputKind::None)]);
        let snapshot = node_with_semantics(Semantics::default().exposed(true).action("click"));

        let aria = y901_a11y::aria::to_aria_tree(&snapshot).expect("aria tree");
        assert_eq!(
            aria.attr(y901_a11y::aria::ACTION_ARGS_ATTR),
            None,
            "无参动作不能写出空参数属性"
        );
        let args = crate::aria::action_args_for_action(None, "click").expect("默认空参数");
        dispatch_aria_action(
            &mut tree,
            A11yActionWithArgs {
                target: "probe".to_string(),
                name: "click".to_string(),
                args,
            },
        );

        assert_eq!(
            seen.borrow().as_slice(),
            &[("click".to_string(), Json::obj())],
            "历史无参 click 路径不能回归"
        );
    }
}

#[cfg(test)]
mod pointer_move_coalescing_tests {
    use super::push_pointer_move;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use y901_runtime::RawEvent;
    use y901_ui::{MouseButton, PointerId, PointerKind};

    const POINTER: PointerId = PointerId::new(2);
    const KIND: PointerKind = PointerKind::Mouse;

    #[test]
    fn consecutive_moves_collapse_to_the_latest_position() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        push_pointer_move(&queue, POINTER, KIND, 1.0, 2.0);
        push_pointer_move(&queue, POINTER, KIND, 3.0, 4.0);
        push_pointer_move(&queue, POINTER, KIND, 5.0, 6.0);

        let drained: Vec<_> = queue.borrow_mut().drain(..).collect();
        assert_eq!(
            drained,
            vec![RawEvent::PointerMove {
                pointer: POINTER,
                kind: KIND,
                x: 5.0,
                y: 6.0,
            }]
        );
    }

    #[test]
    fn button_events_keep_moves_in_order() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        push_pointer_move(&queue, POINTER, KIND, 1.0, 2.0);
        queue.borrow_mut().push_back(RawEvent::PointerDown {
            pointer: POINTER,
            kind: KIND,
            x: 1.0,
            y: 2.0,
            button: MouseButton::Left,
            mods: Default::default(),
        });
        push_pointer_move(&queue, POINTER, KIND, 3.0, 4.0);
        push_pointer_move(&queue, POINTER, KIND, 5.0, 6.0);

        let drained: Vec<_> = queue.borrow_mut().drain(..).collect();
        assert_eq!(
            drained,
            vec![
                RawEvent::PointerMove {
                    pointer: POINTER,
                    kind: KIND,
                    x: 1.0,
                    y: 2.0,
                },
                RawEvent::PointerDown {
                    pointer: POINTER,
                    kind: KIND,
                    x: 1.0,
                    y: 2.0,
                    button: MouseButton::Left,
                    mods: Default::default(),
                },
                RawEvent::PointerMove {
                    pointer: POINTER,
                    kind: KIND,
                    x: 5.0,
                    y: 6.0,
                },
            ]
        );
    }

    #[test]
    fn moves_from_different_pointers_are_not_coalesced() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        let second = PointerId::new(3);
        push_pointer_move(&queue, POINTER, PointerKind::Touch, 1.0, 2.0);
        push_pointer_move(&queue, second, PointerKind::Touch, 3.0, 4.0);

        let drained: Vec<_> = queue.borrow_mut().drain(..).collect();
        assert_eq!(
            drained,
            vec![
                RawEvent::PointerMove {
                    pointer: POINTER,
                    kind: PointerKind::Touch,
                    x: 1.0,
                    y: 2.0,
                },
                RawEvent::PointerMove {
                    pointer: second,
                    kind: PointerKind::Touch,
                    x: 3.0,
                    y: 4.0,
                },
            ]
        );
    }
}

#[cfg(test)]
mod proxy_selection_tests {
    use super::selected_proxy_text;

    #[test]
    fn ascii_selection_uses_utf16_offsets() {
        assert_eq!(selected_proxy_text("admin", 1, 4).as_deref(), Some("dmi"));
    }

    #[test]
    fn reversed_selection_is_normalized() {
        assert_eq!(selected_proxy_text("admin", 4, 1).as_deref(), Some("dmi"));
    }

    #[test]
    fn emoji_surrogate_pair_selection_stays_whole() {
        assert_eq!(selected_proxy_text("a😀b", 1, 3).as_deref(), Some("😀"));
    }

    #[test]
    fn empty_selection_returns_none() {
        assert_eq!(selected_proxy_text("admin", 2, 2), None);
    }

    #[test]
    fn out_of_range_selection_is_clamped() {
        assert_eq!(selected_proxy_text("abc", 1, 99).as_deref(), Some("bc"));
    }
}

#[cfg(test)]
mod web_ime_projection_tests {
    use super::{composition_from_attached_selection, composition_from_dom_selection};
    use crate::ime_binding::{SelectionDirection, TextSelection};

    #[test]
    fn collapsed_dom_selection_becomes_preedit_cursor() {
        let composition =
            composition_from_dom_selection("ni", "ni", 2, 2, SelectionDirection::None);
        assert_eq!(composition.text(), "ni");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), Some(2));
    }

    #[test]
    fn full_value_cjk_selection_is_rebased_into_preedit() {
        let value = "前缀你好后缀";
        let composition =
            composition_from_dom_selection("你好", value, 3, 3, SelectionDirection::None);
        assert_eq!(composition.text(), "你好");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), Some(3));
    }

    #[test]
    fn surrogate_pair_selection_uses_utf8_preedit_offsets() {
        let composition =
            composition_from_dom_selection("😀", "a😀b", 1, 3, SelectionDirection::Forward);
        assert_eq!(composition.text(), "😀");
        assert_eq!(composition.selection(), Some((0, 4)));
        assert_eq!(composition.cursor(), Some(4));
    }

    #[test]
    fn backward_dom_selection_preserves_active_cursor() {
        let composition = composition_from_dom_selection(
            "你好",
            "前缀你好后缀",
            2,
            4,
            SelectionDirection::Backward,
        );
        assert_eq!(composition.selection(), Some((0, 6)));
        assert_eq!(composition.cursor(), Some(0));
    }

    #[test]
    fn repeated_preedit_text_uses_selection_to_disambiguate() {
        let composition =
            composition_from_dom_selection("ni", "nini", 3, 3, SelectionDirection::None);
        assert_eq!(composition.text(), "ni");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), Some(1));
    }

    #[test]
    fn ambiguous_boundary_selection_keeps_text_without_metadata() {
        let composition =
            composition_from_dom_selection("ni", "nini", 2, 2, SelectionDirection::None);
        assert_eq!(composition.text(), "ni");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), None);
    }

    #[test]
    fn invalid_surrogate_or_external_selection_does_not_invent_metadata() {
        let invalid = composition_from_dom_selection("😀", "a😀b", 2, 2, SelectionDirection::None);
        assert_eq!(invalid.text(), "😀");
        assert_eq!(invalid.selection(), None);
        assert_eq!(invalid.cursor(), None);

        let external = composition_from_dom_selection("ni", "abni", 1, 1, SelectionDirection::None);
        assert_eq!(external.text(), "ni");
        assert_eq!(external.selection(), None);
        assert_eq!(external.cursor(), None);
    }

    #[test]
    fn mirror_byte_selection_rebases_into_preedit() {
        let selection = TextSelection::new(2 + 6, 2 + 3);
        let composition = composition_from_attached_selection("你好", "ab你好cd", Some(selection));
        assert_eq!(composition.text(), "你好");
        assert_eq!(composition.selection(), Some((3, 6)));
        assert_eq!(composition.cursor(), Some(3));
    }

    #[test]
    fn empty_composition_clears_preedit_and_metadata() {
        let composition =
            composition_from_attached_selection("", "ab你好cd", Some(TextSelection::new(4, 5)));
        assert!(!composition.is_active());
        assert_eq!(composition.text(), "");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), None);
    }
}

#[cfg(test)]
mod tab_queue_tests {
    use super::remove_pending_tab_keydowns;
    use std::collections::VecDeque;
    use y901_runtime::RawEvent;
    use y901_ui::{Key, Modifiers};

    #[test]
    fn tab_leave_removes_only_pending_tab_keydowns() {
        let mut queue = VecDeque::from([
            RawEvent::KeyDown {
                key: Key::Tab,
                mods: Modifiers::default(),
                repeat: false,
            },
            RawEvent::MouseMove { x: 1.0, y: 2.0 },
            RawEvent::KeyDown {
                key: Key::Tab,
                mods: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                repeat: true,
            },
            RawEvent::KeyDown {
                key: Key::Enter,
                mods: Modifiers::default(),
                repeat: false,
            },
        ]);

        remove_pending_tab_keydowns(&mut queue);

        assert_eq!(
            queue.into_iter().collect::<Vec<_>>(),
            vec![
                RawEvent::MouseMove { x: 1.0, y: 2.0 },
                RawEvent::KeyDown {
                    key: Key::Enter,
                    mods: Modifiers::default(),
                    repeat: false,
                },
            ]
        );
    }
}

#[cfg(test)]
mod tab_route_tests {
    use super::{
        reset_pending_tab_steps, tab_consumed_and_advance_pending, tab_exit_after_clear_focus,
    };
    use std::cell::Cell;
    use y901_ui::layout::LayoutCache;
    use y901_ui::tree::TabRoute;
    use y901_ui::{
        Constraints, EventCtx, EventResult, Flex, FocusError, Rect, RenderCtx, Semantics, Size,
        TextMetrics, UiEvent, UiTree, Widget,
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

    struct TabProbe {
        id: &'static str,
        wants_tab: bool,
        veto_blur: bool,
        rect: Rect,
    }

    impl TabProbe {
        fn new(id: &'static str) -> Self {
            Self {
                id,
                wants_tab: false,
                veto_blur: false,
                rect: Rect::ZERO,
            }
        }

        fn wants_tab(mut self) -> Self {
            self.wants_tab = true;
            self
        }

        fn veto_blur(mut self) -> Self {
            self.veto_blur = true;
            self
        }
    }

    impl Widget for TabProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn focusable(&self) -> bool {
            true
        }

        fn wants_tab(&self) -> bool {
            self.wants_tab
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if self.veto_blur && matches!(event, UiEvent::Focus(false)) {
                ctx.veto_focus();
            }
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    fn tree_with(probes: Vec<TabProbe>) -> UiTree {
        let mut root = Flex::column("root");
        for probe in probes {
            root = root.push(Box::new(probe));
        }
        let mut tree = UiTree::new(Box::new(root));
        tree.layout(Size::new(320.0, 200.0), &Metrics);
        tree
    }

    #[test]
    fn pending_steps_advance_on_traverse_and_stop_at_edge() {
        let mut tree = tree_with(vec![
            TabProbe::new("first"),
            TabProbe::new("middle"),
            TabProbe::new("last"),
        ]);
        assert!(tree.set_focus(Some("first".to_string())).is_ok());
        let pending = Cell::new(0);

        assert!(tab_consumed_and_advance_pending(
            &tree, false, false, &pending
        ));
        assert_eq!(pending.get(), 1, "第一次 Tab 应投影一步");

        // 同一帧第二次 Tab 还没 dispatch：必须按 pending=1 继续投影。
        assert!(tab_consumed_and_advance_pending(
            &tree, false, false, &pending
        ));
        assert_eq!(pending.get(), 2, "第二次 Tab 应累加到两步");

        assert!(
            !tab_consumed_and_advance_pending(&tree, false, false, &pending),
            "投影到最后一个之后必须 Leave"
        );
        assert_eq!(pending.get(), 2, "Leave 不再增加投影步数");

        reset_pending_tab_steps(&pending);
        assert_eq!(pending.get(), 0, "帧派发后投影必须清零");

        assert!(tree.set_focus(Some("last".to_string())).is_ok());
        assert!(tab_consumed_and_advance_pending(
            &tree, true, false, &pending
        ));
        assert_eq!(pending.get(), -1, "Shift+Tab 应投影 -1");
        assert!(tab_consumed_and_advance_pending(
            &tree, true, false, &pending
        ));
        assert_eq!(pending.get(), -2, "第二次 Shift+Tab 继续累加 -1");
        assert!(
            !tab_consumed_and_advance_pending(&tree, true, false, &pending),
            "投影到首项之后必须 Leave"
        );
        assert_eq!(pending.get(), -2, "Leave 不改变负向投影");
    }

    #[test]
    fn widget_tab_is_consumed_without_advancing_projection() {
        let mut tree = tree_with(vec![TabProbe::new("editor").wants_tab()]);
        assert!(tree.set_focus(Some("editor".to_string())).is_ok());
        let pending = Cell::new(0);

        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Widget);
        assert!(tab_consumed_and_advance_pending(
            &tree, false, false, &pending
        ));
        assert_eq!(pending.get(), 0, "控件自己消费 Tab 不移动树焦点");
    }

    #[test]
    fn ctrl_tab_single_wants_tab_widget_leaves_and_does_not_trap() {
        let mut tree = tree_with(vec![TabProbe::new("editor").wants_tab()]);
        assert!(tree.set_focus(Some("editor".to_string())).is_ok());
        let pending = Cell::new(0);

        assert_eq!(tree.tab_route(false, true, 0), TabRoute::Leave);
        assert!(
            !tab_consumed_and_advance_pending(&tree, false, true, &pending),
            "Ctrl+Tab 必须能离开单一 wants_tab 控件"
        );
        assert_eq!(pending.get(), 0);
    }

    #[test]
    fn leave_veto_keeps_focus_and_normal_clear_allows_exit() {
        let mut vetoing = tree_with(vec![TabProbe::new("locked").veto_blur()]);
        assert!(vetoing.set_focus(Some("locked".to_string())).is_ok());
        let result = vetoing.set_focus(None);
        assert_eq!(result, Err(FocusError::Vetoed));
        assert!(
            !tab_exit_after_clear_focus(&result),
            "veto 后必须阻止 Tab 默认动作并保留 DOM 焦点"
        );
        assert_eq!(vetoing.focus(), Some("locked"));

        let mut normal = tree_with(vec![TabProbe::new("unlocked")]);
        assert!(normal.set_focus(Some("unlocked".to_string())).is_ok());
        let result = normal.set_focus(None);
        assert_eq!(result, Ok(()));
        assert!(tab_exit_after_clear_focus(&result));
        assert_eq!(normal.focus(), None);
    }
}

#[cfg(test)]
mod wheel_coalescing_tests {
    use super::push_wheel;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use y901_runtime::RawEvent;
    use y901_ui::{Modifiers, MouseButton};

    #[test]
    fn consecutive_wheels_at_the_same_point_accumulate() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        push_wheel(&queue, 10.0, 20.0, 1.0, Modifiers::default());
        push_wheel(&queue, 10.0, 20.0, 2.0, Modifiers::default());
        push_wheel(&queue, 10.0, 20.0, 3.0, Modifiers::default());

        let drained: Vec<_> = queue.borrow_mut().drain(..).collect();
        assert_eq!(
            drained,
            vec![RawEvent::Wheel {
                x: 10.0,
                y: 20.0,
                delta: 6.0,
                mods: Modifiers::default(),
            }]
        );
    }

    #[test]
    fn wheel_position_modifiers_and_button_events_keep_order() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        push_wheel(&queue, 10.0, 20.0, 1.0, Modifiers::default());
        push_wheel(&queue, 10.0, 20.0, 2.0, Modifiers::default());
        push_wheel(&queue, 30.0, 40.0, 3.0, Modifiers::default());
        queue.borrow_mut().push_back(RawEvent::MouseDown {
            x: 30.0,
            y: 40.0,
            button: MouseButton::Left,
            mods: Default::default(),
        });
        push_wheel(&queue, 30.0, 40.0, 4.0, Modifiers::default());
        push_wheel(
            &queue,
            30.0,
            40.0,
            5.0,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        );

        let drained: Vec<_> = queue.borrow_mut().drain(..).collect();
        assert_eq!(
            drained,
            vec![
                RawEvent::Wheel {
                    x: 10.0,
                    y: 20.0,
                    delta: 3.0,
                    mods: Modifiers::default(),
                },
                RawEvent::Wheel {
                    x: 30.0,
                    y: 40.0,
                    delta: 3.0,
                    mods: Modifiers::default(),
                },
                RawEvent::MouseDown {
                    x: 30.0,
                    y: 40.0,
                    button: MouseButton::Left,
                    mods: Default::default(),
                },
                RawEvent::Wheel {
                    x: 30.0,
                    y: 40.0,
                    delta: 4.0,
                    mods: Modifiers::default(),
                },
                RawEvent::Wheel {
                    x: 30.0,
                    y: 40.0,
                    delta: 5.0,
                    mods: Modifiers {
                        ctrl: true,
                        ..Modifiers::default()
                    },
                },
            ]
        );
    }
}

#[cfg(test)]
mod fullscreen_error_tests {
    use super::{clear_fullscreen_error, fullscreen_error, record_fullscreen_error};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn async_errors_are_isolated_per_instance_slot() {
        let left = Rc::new(RefCell::new(None));
        let right = Rc::new(RefCell::new(None));

        record_fullscreen_error(&left, "left rejected".to_string());
        assert_eq!(fullscreen_error(&left).as_deref(), Some("left rejected"));
        assert_eq!(fullscreen_error(&right), None);

        record_fullscreen_error(&right, "right rejected".to_string());
        clear_fullscreen_error(&left);
        assert_eq!(fullscreen_error(&left), None);
        assert_eq!(fullscreen_error(&right).as_deref(), Some("right rejected"));
    }
}

#[cfg(test)]
mod lifecycle_event_tests {
    use super::{initial_active_lifecycle, lifecycle_event_transition};
    use std::cell::Cell;
    use y901_runtime::{LifecycleEvent, RawEvent};

    #[test]
    fn initial_active_axis_seeds_from_document_focus_and_dedups() {
        let active = Cell::new(true);
        assert_eq!(
            initial_active_lifecycle(&active, true),
            None,
            "a focused page starts active without synthesizing Activated"
        );

        let unfocused = Cell::new(true);
        assert_eq!(
            initial_active_lifecycle(&unfocused, false),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Deactivated
            }),
            "an unfocused page must seed the active axis as inactive"
        );
        assert_eq!(
            lifecycle_event_transition(
                &unfocused,
                false,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated
            ),
            None,
            "a later window blur must not duplicate the initial Deactivated"
        );
        assert_eq!(
            lifecycle_event_transition(
                &unfocused,
                true,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated
            ),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Activated
            })
        );
    }

    #[test]
    fn active_axis_deduplicates_window_focus_and_blur() {
        let active = Cell::new(true);
        assert_eq!(
            lifecycle_event_transition(
                &active,
                true,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated
            ),
            None
        );
        assert_eq!(
            lifecycle_event_transition(
                &active,
                false,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated
            ),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Deactivated
            })
        );
        assert_eq!(
            lifecycle_event_transition(
                &active,
                false,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated
            ),
            None
        );
        assert_eq!(
            lifecycle_event_transition(
                &active,
                true,
                LifecycleEvent::Activated,
                LifecycleEvent::Deactivated
            ),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Activated
            })
        );
    }

    #[test]
    fn suspended_axis_is_independent_of_active_axis() {
        let suspended = Cell::new(false);
        assert_eq!(
            lifecycle_event_transition(
                &suspended,
                true,
                LifecycleEvent::Suspended,
                LifecycleEvent::Resumed
            ),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Suspended
            })
        );
        assert_eq!(
            lifecycle_event_transition(
                &suspended,
                true,
                LifecycleEvent::Suspended,
                LifecycleEvent::Resumed
            ),
            None
        );
        assert_eq!(
            lifecycle_event_transition(
                &suspended,
                false,
                LifecycleEvent::Suspended,
                LifecycleEvent::Resumed
            ),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Resumed
            })
        );
    }
}

#[cfg(test)]
mod size_and_scale_plan_tests {
    use super::plan_size_and_scale;

    #[test]
    fn unchanged_dpr_does_not_prepare_an_engine() {
        let plan = plan_size_and_scale(200, 100, 1.0, 1.0, |_| -> Option<()> {
            panic!("engine must not be prepared when dpr is unchanged")
        });
        assert_eq!((plan.width, plan.height), (200, 100));
        assert_eq!(plan.effective_dpr, 1.0);
        assert!(!plan.scale_changed);
        assert!(plan.candidate.is_none());
    }

    #[test]
    fn successful_scale_change_commits_new_dpr_and_physical_size() {
        let plan = plan_size_and_scale(200, 100, 1.0, 2.0, |dpr| {
            assert_eq!(dpr, 2.0);
            Some("engine")
        });
        assert_eq!((plan.width, plan.height), (400, 200));
        assert_eq!(plan.effective_dpr, 2.0);
        assert!(plan.scale_changed);
        assert_eq!(plan.candidate, Some("engine"));
    }

    #[test]
    fn failed_scale_prepare_falls_back_to_previous_dpr_without_partial_commit() {
        let plan = plan_size_and_scale(200, 100, 1.0, 2.0, |_| Option::<()>::None);
        assert_eq!(
            plan.effective_dpr, 1.0,
            "failed rebuild must keep the old dpr"
        );
        assert!(
            !plan.scale_changed,
            "failed rebuild must not emit ScaleChanged"
        );
        assert_eq!(
            (plan.width, plan.height),
            (200, 100),
            "size must be computed at the retained dpr, not the requested one"
        );
        assert!(plan.candidate.is_none());
    }

    #[test]
    fn invalid_dpr_values_fall_back_to_one() {
        let plan = plan_size_and_scale(120, 80, 1.0, f32::NAN, |_| Some(()));
        assert_eq!(plan.effective_dpr, 1.0);
        assert!(!plan.scale_changed);
        assert_eq!((plan.width, plan.height), (120, 80));

        let recovered = plan_size_and_scale(120, 80, f32::NAN, 2.0, |dpr| {
            assert_eq!(dpr, 2.0);
            Some(())
        });
        assert_eq!(recovered.effective_dpr, 2.0);
        assert!(recovered.scale_changed);
        assert_eq!((recovered.width, recovered.height), (240, 160));
    }

    #[test]
    fn sub_epsilon_dpr_noise_is_not_a_scale_change() {
        let plan = plan_size_and_scale(120, 80, 1.0, 1.000_05, |_| -> Option<()> {
            panic!("noise must not trigger engine rebuild")
        });
        assert!(!plan.scale_changed);
        assert!(plan.candidate.is_none());
    }
}

#[cfg(test)]
mod debug_tests {
    use super::{Json, RawEvent, RawEventCounters, WasmDebugState};
    use y901_ui::{Key, Modifiers, MouseButton};

    /// 原始事件摘要按类型计数；累计值与最近帧值互不覆盖。
    #[test]
    fn raw_event_counters_classify_and_accumulate() {
        let events = vec![
            RawEvent::KeyDown {
                key: Key::Enter,
                mods: Modifiers::default(),
                repeat: false,
            },
            RawEvent::KeyDown {
                key: Key::Enter,
                mods: Modifiers::default(),
                repeat: true,
            },
            RawEvent::KeyUp {
                key: Key::Enter,
                mods: Modifiers::default(),
            },
            RawEvent::SystemKeyDown {
                key: Key::Function(10),
                mods: Modifiers::default(),
            },
            RawEvent::Char { c: 'x' },
            RawEvent::Ime {
                text: "ni".to_string(),
                composition: true,
                epoch: 0,
            },
            RawEvent::MouseMove { x: 1.0, y: 2.0 },
            RawEvent::MouseDown {
                x: 1.0,
                y: 2.0,
                button: MouseButton::Left,
                mods: Default::default(),
            },
            RawEvent::MouseUp {
                x: 1.0,
                y: 2.0,
                button: MouseButton::Left,
                mods: Default::default(),
            },
            RawEvent::Wheel {
                x: 1.0,
                y: 2.0,
                delta: 3.0,
                mods: Modifiers::default(),
            },
            RawEvent::Resize { w: 800, h: 600 },
            RawEvent::SetCursor { x: 3.0, y: 4.0 },
            RawEvent::FileDrop {
                paths: Vec::new(),
                files: Vec::new(),
                x: 1.0,
                y: 2.0,
            },
            RawEvent::Lifecycle {
                event: y901_runtime::LifecycleEvent::Deactivated,
            },
            RawEvent::Close,
        ];

        let mut frame = RawEventCounters::default();
        frame.record_frame(&events);
        assert_eq!(frame.total, 15);
        assert_eq!(frame.key_down, 1);
        assert_eq!(frame.key_repeat, 1);
        assert_eq!(frame.key_up, 1);
        assert_eq!(frame.system_key_down, 1);
        assert_eq!(frame.chars, 1);
        assert_eq!(frame.ime, 1);
        assert_eq!(frame.mouse_move, 1);
        assert_eq!(frame.mouse_down, 1);
        assert_eq!(frame.mouse_up, 1);
        assert_eq!(frame.wheel, 1);
        assert_eq!(frame.resize, 1);
        assert_eq!(frame.cursor, 1);
        assert_eq!(frame.drop, 1);
        assert_eq!(frame.lifecycle, 1);
        assert_eq!(frame.close, 1);
        assert_eq!(frame.last_kind, Some("close"));

        let mut total = RawEventCounters::default();
        total.accumulate(frame);
        total.accumulate(frame);
        assert_eq!(total.total, 30);
        assert_eq!(total.key_repeat, 2);
        assert_eq!(total.lifecycle, 2);
        assert_eq!(total.last_kind, Some("close"));

        let json = total.to_json();
        assert_eq!(json.get("lastKind").and_then(Json::as_str), Some("close"));
        assert_eq!(json.get("wheel").and_then(Json::as_f64), Some(2.0));
        assert_eq!(json.get("lifecycle").and_then(Json::as_f64), Some(2.0));
    }

    #[test]
    fn pointer_events_share_pointer_counters_and_track_cancel() {
        use y901_ui::{PointerId, PointerKind};

        let pointer = PointerId::new(2);
        let events = vec![
            RawEvent::PointerMove {
                pointer,
                kind: PointerKind::Mouse,
                x: 1.0,
                y: 2.0,
            },
            RawEvent::PointerDown {
                pointer,
                kind: PointerKind::Touch,
                x: 1.0,
                y: 2.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            },
            RawEvent::PointerUp {
                pointer,
                kind: PointerKind::Touch,
                x: 3.0,
                y: 4.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            },
            RawEvent::PointerCancel {
                pointer,
                kind: PointerKind::Touch,
                x: 3.0,
                y: 4.0,
            },
        ];

        let mut frame = RawEventCounters::default();
        frame.record_frame(&events);
        assert_eq!(frame.total, 4);
        assert_eq!(frame.mouse_move, 1);
        assert_eq!(frame.mouse_down, 1);
        assert_eq!(frame.mouse_up, 1);
        assert_eq!(frame.pointer_cancel, 1);
        assert_eq!(frame.last_kind, Some("pointer_cancel"));

        let json = frame.to_json();
        assert_eq!(json.get("mouseDown").and_then(Json::as_f64), Some(1.0));
        assert_eq!(json.get("mouseUp").and_then(Json::as_f64), Some(1.0));
        assert_eq!(json.get("pointerCancel").and_then(Json::as_f64), Some(1.0));
    }

    #[test]
    fn debug_profile_is_null_until_stats_are_enabled_and_then_uses_shared_schema() {
        let mut state = WasmDebugState::default();
        assert_eq!(
            state.to_json().get("profile"),
            Some(&Json::Null),
            "关闭统计时 profile 必须是 null，而不是伪造全 0 样本"
        );

        state.set_stats_enabled(true);
        let json = state.to_json();
        let profile = json.get("profile").expect("开启统计后必须有 profile");
        assert_eq!(
            profile.get("schema_version").and_then(Json::as_f64),
            Some(1.0)
        );
        assert_eq!(profile.get("samples").and_then(Json::as_f64), Some(0.0));
        assert_eq!(profile.get("max_frame"), Some(&Json::Null));

        state.set_stats_enabled(false);
        assert_eq!(state.to_json().get("profile"), Some(&Json::Null));
    }
}

#[cfg(test)]
mod tick_timing_tests {
    use super::tick_due;

    #[test]
    fn tick_is_due_at_or_after_the_period() {
        assert!(!tick_due(0.0, 16));
        assert!(!tick_due(15.999, 16));
        assert!(tick_due(16.0, 16));
        assert!(tick_due(83.5, 16));
    }

    #[test]
    fn idle_period_still_fires_on_accumulated_dt() {
        assert!(!tick_due(99.9, 100));
        assert!(tick_due(100.0, 100));
    }

    #[test]
    fn non_finite_elapsed_never_fires() {
        assert!(!tick_due(f64::NAN, 16));
        assert!(!tick_due(f64::INFINITY, 16));
        assert!(!tick_due(f64::NEG_INFINITY, 16));
    }
}

#[cfg(all(test, feature = "web-editable-mirror"))]
mod editable_mirror_gate_tests {
    use super::editable_beforeinput_is_blocked;

    #[test]
    fn mirror_rejects_structural_and_rich_edits() {
        for input_type in ["insertParagraph", "insertLineBreak"] {
            assert!(
                editable_beforeinput_is_blocked(input_type, None, false),
                "{input_type} 必须被单行纯文本镜像拒绝"
            );
            assert!(
                editable_beforeinput_is_blocked(input_type, None, true),
                "{input_type} 即使多行也必须交给框架 KeyDown Enter"
            );
        }
        for input_type in [
            "insertFromPaste",
            "insertFromDrop",
            "historyUndo",
            "historyRedo",
            "formatBold",
            "formatItalic",
            "formatUnderline",
        ] {
            assert!(
                editable_beforeinput_is_blocked(input_type, None, false),
                "{input_type} 必须被纯文本镜像拒绝"
            );
            assert!(
                editable_beforeinput_is_blocked(input_type, None, true),
                "{input_type} 即使多行也必须被拒绝"
            );
        }
    }

    #[test]
    fn mirror_allows_plain_edits_but_rejects_newline_payloads() {
        for input_type in [
            "insertText",
            "insertCompositionText",
            "deleteContentBackward",
            "deleteContentForward",
            "deleteByCut",
            "deleteWordBackward",
        ] {
            assert!(
                !editable_beforeinput_is_blocked(input_type, Some("abc"), false),
                "{input_type} 是纯文本编辑，不应被拒绝"
            );
            assert!(
                !editable_beforeinput_is_blocked(input_type, Some("abc"), true),
                "{input_type} 是纯文本编辑，不应被拒绝"
            );
        }
        for payload in ["a\nb", "a\rb", "a\u{2028}b", "a\u{2029}b"] {
            assert!(
                editable_beforeinput_is_blocked("insertText", Some(payload), false),
                "含换行的 insertText 必须被单行镜像拒绝"
            );
            assert!(
                !editable_beforeinput_is_blocked("insertText", Some(payload), true),
                "多行镜像应接受纯文本换行"
            );
        }
    }
}

#[cfg(test)]
mod proxy_delete_beforeinput_tests {
    use super::{duplicate_pending_delete, ime_epoch_is_current, plan_proxy_delete_request};
    use std::collections::VecDeque;
    use y901_runtime::RawEvent;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{
        Constraints, DocumentSelection, EventCtx, EventResult, InputKind, Rect, RenderCtx, Role,
        Semantics, Size, TextMetrics, TextStoreRevision, TextStoreSnapshot, UiEvent, UiTree,
        Widget,
    };

    struct StoreProbe {
        text: String,
        anchor: usize,
        cursor: usize,
        sensitive: bool,
        editable: bool,
        composing: bool,
        multiline: bool,
        revision: u64,
        rect: Rect,
    }

    impl StoreProbe {
        fn new(text: &str, cursor: usize) -> Self {
            Self {
                text: text.to_string(),
                anchor: cursor,
                cursor,
                sensitive: false,
                editable: true,
                composing: false,
                multiline: false,
                revision: 1,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for StoreProbe {
        fn id(&self) -> &str {
            "store-probe"
        }

        fn role(&self) -> Role {
            Role::TEXT_INPUT
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(160.0, 24.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn focusable(&self) -> bool {
            true
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
                .exposed(true)
                .value(&self.text)
                .action_spec("set_text", InputKind::Text)
                .prop("multiline", self.multiline.to_string())
                .prop("anchor", self.anchor.to_string())
                .prop("cursor", self.cursor.to_string())
                .sensitive(self.sensitive)
        }

        fn ime_text_store_snapshot(
            &self,
            capabilities: y901_ui::TextStoreCapabilities,
        ) -> Option<TextStoreSnapshot> {
            if self.sensitive || !self.editable || self.composing {
                return None;
            }
            TextStoreSnapshot::capture(
                TextStoreRevision::new(self.revision),
                &self.text,
                0..self.text.len(),
                DocumentSelection::new(self.anchor, self.cursor),
                true,
                self.composing,
                capabilities,
            )
        }
    }

    struct NoStoreProbe {
        rect: Rect,
    }

    impl Widget for NoStoreProbe {
        fn id(&self) -> &str {
            "no-store-probe"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn focusable(&self) -> bool {
            true
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default().exposed(true)
        }
    }

    fn focused_store_tree(probe: StoreProbe) -> UiTree {
        let mut tree = UiTree::new(Box::new(probe));
        assert!(tree.set_focus(Some("store-probe".to_string())).is_ok());
        tree
    }

    fn utf16(text: &str, byte: usize) -> usize {
        crate::ime_binding::byte_to_utf16(text, byte).expect("valid byte offset")
    }

    #[test]
    fn focused_snapshot_and_proxy_selection_produce_a_controlled_request() {
        let text = "a👩🏽‍💻b";
        let tree = focused_store_tree(StoreProbe::new(text, 16));
        let request = plan_proxy_delete_request(
            &tree,
            crate::ime_binding::ProxyKind::Input,
            9,
            text,
            utf16(text, 16),
            utf16(text, 16),
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .expect("accepted request");
        assert_eq!(request.range(), 1..16);
        assert_eq!(request.cursor(), 16);
        assert_eq!(request.revision(), TextStoreRevision::new(1));
        assert_eq!(request.epoch(), 9);
        assert!(ime_epoch_is_current(9, request.epoch()));
        assert!(!ime_epoch_is_current(10, request.epoch()));

        // Stale revision: a later widget revision invalidates the request.
        let mut updated = StoreProbe::new(text, 16);
        updated.revision = 2;
        let updated_text = updated.text.clone();
        let updated_tree = focused_store_tree(updated);
        let fresh = updated_tree
            .focused_ime_text_store_snapshot(crate::ime_binding::web_delete_capabilities())
            .expect("fresh snapshot");
        assert!(!request.matches_buffer(fresh.revision(), &updated_text, fresh.selection()));
    }

    #[test]
    fn proxy_beforeinput_rejects_composing_sensitive_disabled_and_missing_proxy() {
        let mut disabled = StoreProbe::new("abc", 2);
        disabled.editable = false;
        assert!(plan_proxy_delete_request(
            &focused_store_tree(disabled),
            crate::ime_binding::ProxyKind::Input,
            1,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());

        let mut sensitive = StoreProbe::new("abc", 2);
        sensitive.sensitive = true;
        assert!(plan_proxy_delete_request(
            &focused_store_tree(sensitive),
            crate::ime_binding::ProxyKind::Input,
            1,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());

        let mut composing = StoreProbe::new("abc", 2);
        composing.composing = true;
        assert!(plan_proxy_delete_request(
            &focused_store_tree(composing),
            crate::ime_binding::ProxyKind::Input,
            1,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());

        // A widget that does not export surrounding text, and a tree without
        // focus, must both fail closed.
        let mut no_store = UiTree::new(Box::new(NoStoreProbe { rect: Rect::ZERO }));
        assert!(no_store
            .set_focus(Some("no-store-probe".to_string()))
            .is_ok());
        assert!(plan_proxy_delete_request(
            &no_store,
            crate::ime_binding::ProxyKind::Input,
            1,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());
        assert!(no_store.set_focus(None).is_ok());
        assert!(plan_proxy_delete_request(
            &no_store,
            crate::ime_binding::ProxyKind::Input,
            1,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());

        // DOM value or selection drift must fail closed as well.
        let tree = focused_store_tree(StoreProbe::new("abc", 2));
        assert!(plan_proxy_delete_request(
            &tree,
            crate::ime_binding::ProxyKind::Input,
            1,
            "abd",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());
        assert!(plan_proxy_delete_request(
            &tree,
            crate::ime_binding::ProxyKind::Input,
            1,
            "abc",
            1,
            1,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());
        assert!(plan_proxy_delete_request(
            &tree,
            crate::ime_binding::ProxyKind::Mirror,
            1,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .is_none());
    }

    #[test]
    fn duplicate_pending_delete_is_detected_and_not_queued_twice() {
        let tree = focused_store_tree(StoreProbe::new("abc", 2));
        let request = plan_proxy_delete_request(
            &tree,
            crate::ime_binding::ProxyKind::Input,
            5,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .expect("request");
        let other = plan_proxy_delete_request(
            &tree,
            crate::ime_binding::ProxyKind::Input,
            6,
            "abc",
            2,
            2,
            crate::ime_binding::SelectionDirection::None,
            "deleteContentBackward",
        )
        .expect("different epoch request");
        let mut events = VecDeque::new();
        assert!(!duplicate_pending_delete(&events, &request));
        events.push_back(RawEvent::ImeDelete { request });
        assert!(duplicate_pending_delete(&events, &request));
        assert!(!duplicate_pending_delete(&events, &other));
        if !duplicate_pending_delete(&events, &request) {
            events.push_back(RawEvent::ImeDelete { request });
        }
        assert_eq!(
            events.len(),
            1,
            "duplicate beforeinput must not queue twice"
        );
        assert_eq!(request.epoch(), 5);
    }
}

#[cfg(test)]
mod window_attribute_tests {
    use super::apply_web_window_attributes;
    use y901_runtime::WindowAttributes;

    #[test]
    fn empty_attributes_are_a_successful_noop_but_real_changes_are_unsupported() {
        apply_web_window_attributes(WindowAttributes::new()).expect("空更新必须成功");
        let error = apply_web_window_attributes(WindowAttributes::new().with_min_size(320, 200))
            .expect_err("Web 必须明确拒绝桌面窗口属性");
        assert!(error.contains("单 canvas"), "{error}");
    }
}

#[cfg(test)]
mod system_theme_tests {
    use super::{system_theme_from_queries, system_theme_update};
    use y901_ui::theme::{SystemTheme, Theme, ThemeMode};

    #[test]
    fn media_queries_map_to_system_theme_conservatively() {
        assert_eq!(
            system_theme_from_queries(None, None),
            SystemTheme::LIGHT,
            "查询不可用时必须退回浅色，不能假装深色"
        );
        assert_eq!(
            system_theme_from_queries(Some(true), Some(false)),
            SystemTheme::DARK
        );
        assert_eq!(
            system_theme_from_queries(Some(false), Some(true)),
            SystemTheme {
                dark: false,
                high_contrast: true,
            },
            "forced-colors 必须映射为高对比，而不是覆盖深浅色判断"
        );
    }

    #[test]
    fn theme_update_is_gated_and_deduplicated() {
        assert_eq!(
            system_theme_update(None, SystemTheme::LIGHT, Theme::DARK),
            None,
            "未选择模式不得自动切换"
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::Light), SystemTheme::DARK, Theme::DARK),
            None,
            "固定模式不得响应媒体查询"
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::System), SystemTheme::DARK, Theme::DARK),
            None,
            "相同主题不得重复触发 invalidate"
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::System), SystemTheme::LIGHT, Theme::DARK),
            Some(Theme::LIGHT)
        );
        assert_eq!(
            system_theme_update(
                Some(ThemeMode::System),
                SystemTheme::HIGH_CONTRAST,
                Theme::DARK
            ),
            Some(Theme::HIGH_CONTRAST)
        );
    }
}

#[cfg(all(test, feature = "webgl"))]
mod webgl_resource_lifecycle_tests {
    #[test]
    fn gpu_scene_is_owned_by_wasm_state_not_the_webgl_renderer() {
        let lib = include_str!("lib.rs");
        let state_start = lib
            .find("pub struct WasmState {")
            .expect("WasmState 结构存在");
        let state_end = lib[state_start..]
            .find("\n}")
            .map(|offset| state_start + offset)
            .expect("WasmState 结构边界");
        assert!(
            lib[state_start..state_end].contains("pub gpu: Option<y901_render::GpuScene>,"),
            "持久 GpuScene（实例与图片 CPU 阴影）必须归 WasmState 所有"
        );

        let webgl = include_str!("webgl.rs");
        let renderer_start = webgl
            .find("pub struct WebGlRenderer {")
            .expect("WebGlRenderer 结构存在");
        let renderer_end = webgl[renderer_start..]
            .find("\n}")
            .map(|offset| renderer_start + offset)
            .expect("WebGlRenderer 结构边界");
        assert!(
            !webgl[renderer_start..renderer_end].contains("GpuScene"),
            "WebGL 渲染器只能拥有易失 GL 资源，不能拥有持久 GpuScene"
        );
    }

    #[test]
    fn render_consumes_both_reupload_signals_before_recording_a_frame() {
        let src = include_str!("lib.rs");
        let start = src
            .find("fn render(&mut self, tree: &mut UiTree)")
            .expect("WasmWindow::render 存在");
        let end = src[start..]
            .find("\n    fn set_theme")
            .map(|offset| start + offset)
            .expect("WasmWindow::render 方法体结束");
        let render = &src[start..end];
        let full_upload = render
            .find("let full_upload = self.present.webgl_needs_full_upload();")
            .expect("必须先检查上下文是否要求整帧重建");
        let consume_pending = render
            .find("let generation_changed = self.present.take_gpu_scene_reupload_request();")
            .expect("必须无条件消费一次性重传请求，避免短路导致标志残留");
        let request = render
            .find("gpu.request_image_reupload_all();")
            .expect("重建后必须请求 GpuScene 重传全部图片纹理");
        let finish = render
            .find("let meta = gpu.finish(")
            .expect("必须在本帧 finish 前发出重传请求");
        assert!(
            full_upload < consume_pending && consume_pending < request && request < finish,
            "两个重传信号都必须在录制/提交帧前检查，并在 finish 前触发图片重传"
        );
        assert!(
            render.contains("if full_upload || generation_changed {"),
            "完整重建与资源代次变化应共用同一个 GpuScene 重传入口"
        );
        assert!(
            !render.contains("self.gpu = None"),
            "场景提交失败只能回退本帧 CPU 路径，不得清空持久 GpuScene"
        );
    }
}
