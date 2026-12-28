//! wasm 入口：`y901_start()`（仅 wasm32 编译）。
//!
//! **为何在 `y901-shell` 而非 `y901-backend-web`**：shell 已按 wasm32 条件依赖 backend-web，
//! 反向依赖会构成循环，Cargo 直接拒绝。

use std::cell::{Cell, RefCell};
#[cfg(feature = "devtools")]
use std::collections::VecDeque;
use std::rc::Rc;

use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use y901_backend_web::bindings::HtmlCanvasElement;
use y901_backend_web::font_registry::{
    ExplicitFontRegistry, FontRegistrationId, FontRegistrationSpec, FontRole,
};
use y901_backend_web::WasmRuntime;
use y901_backend_web::WasmState;
use y901_render::backend_font::VariationKey;
use y901_runtime::Host;
use y901_ui::{Command, EventResult, FontFamily, FontStyle, FontWeight, Json, Size, UiEvent};

use crate::web_debug::command_trace_metadata;
#[cfg(feature = "devtools")]
use crate::web_debug::{event_trace_metadata, trace_key_label};

/// 把 Rust panic 转成 `console.error`（**仅诊断用**）。
///
/// 为何需要：wasm 上 panic 被译成 `unreachable`，浏览器只报
/// `RuntimeError: unreachable`，**不给行号**。装上 hook 后 console 里会多一行
/// `[y901] PANIC: panicked at crates/...:LINE:COL`，定位才有依据。
pub fn set_panic_hook() {
    use std::sync::Once;
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            console_error(&format!("[y901] PANIC: {info}"));
        }));
    });
}

#[wasm_bindgen]
extern "C" {
    /// `console.error`（手写，不引入 web-sys）。
    #[wasm_bindgen(js_name = "console.error")]
    fn console_error(s: &str);

    /// `console.log`。
    #[wasm_bindgen(js_name = "console.log")]
    fn console_log(s: &str);

    /// 把清理排到当前 JS 调用栈之后。
    #[wasm_bindgen(js_name = "queueMicrotask")]
    fn queue_microtask(callback: &Closure<dyn FnMut()>);
}

thread_local! {
    /// 当前页面启动的全部 runtime。
    ///
    /// 为何 `thread_local!` 而不是 `static Mutex`：wasm 单线程，`Rc` 不是 `Send`；
    /// `thread_local!` 既能存 `Rc`，也不需要锁。
    /// 列表顺序同时定义"默认实例"：旧版无参探针读取第一个启动的 runtime。
    static RUNTIMES: RefCell<Vec<Rc<RuntimeEntry>>> = const { RefCell::new(Vec::new()) };

    /// 是否已排队一次“借用结束后再销毁”的 microtask。
    static DISPOSE_RETRY_QUEUED: Cell<bool> = const { Cell::new(false) };
}

/// 一个已启动的浏览器 runtime。
struct RuntimeEntry {
    /// 调用方指定的实例 id；同一页面唯一。
    id: String,
    /// 取得 canvas 时使用的 DOM id；用于阻止把同一 canvas 挂两次。
    canvas_id: String,
    state: Rc<RefCell<WasmState>>,
    /// 只记录经过 Host 的框架事件。每个实例独立，避免多 canvas 串计数。
    #[cfg(feature = "devtools")]
    probe: Rc<RefCell<EventProbeState>>,
    /// 显式字体注册表：管理 bytes / face index / 资源身份与偏好顺序。
    fonts: RefCell<ExplicitFontRegistry>,
    /// 已请求销毁但当时状态正被帧 / 调试 API 借用。
    dispose_requested: Cell<bool>,
}

/// 调试轨迹最多保留的条目数。
///
/// 轨迹面向“最近发生了什么”，不是审计日志；有界环形缓冲可避免长时间运行后
/// 占用不断增长。高频 `MouseMove` / `Tick` 明确不记录，防止把有意义的事件冲掉。
#[cfg(feature = "devtools")]
const TRACE_CAPACITY: usize = 64;

/// 单条 detail 的最大字符数；避免把巨型 JSON 参数塞进调试快照。
#[cfg(feature = "devtools")]
const TRACE_DETAIL_CHARS: usize = 180;

#[cfg(feature = "devtools")]
#[derive(Debug)]
struct TraceEntry {
    seq: u64,
    category: &'static str,
    name: String,
    detail: String,
}

#[cfg(feature = "devtools")]
impl TraceEntry {
    fn to_json(&self) -> Json {
        Json::obj()
            .set("seq", self.seq)
            .set("category", self.category)
            .set("name", self.name.clone())
            .set("detail", self.detail.clone())
    }
}

#[cfg(feature = "devtools")]
fn clip_trace_detail(detail: String) -> String {
    if detail.chars().count() <= TRACE_DETAIL_CHARS {
        return detail;
    }
    let mut clipped = detail.chars().take(TRACE_DETAIL_CHARS).collect::<String>();
    clipped.push('…');
    clipped
}

fn find_runtime(id: &str) -> Option<Rc<RuntimeEntry>> {
    RUNTIMES.with(|slot| {
        slot.borrow()
            .iter()
            .find(|entry| entry.id == id)
            .map(Rc::clone)
    })
}

fn primary_runtime() -> Result<Rc<RuntimeEntry>, JsValue> {
    RUNTIMES.with(|slot| {
        let runtimes = slot.borrow();
        if let Some(entry) = runtimes.iter().find(|entry| entry.id == "default") {
            return Ok(Rc::clone(entry));
        }
        match runtimes.as_slice() {
            [] => Err(JsValue::from_str("Y901: 尚未启动任何 runtime")),
            [only] => Ok(Rc::clone(only)),
            _ => Err(JsValue::from_str(
                "Y901: 页面有多个 runtime；请使用 …_for(instance_id) 入口，避免操作错误的实例",
            )),
        }
    })
}

fn runtime_by_id(id: &str) -> Result<Rc<RuntimeEntry>, JsValue> {
    find_runtime(id).ok_or_else(|| JsValue::from_str(&format!("Y901: 找不到 runtime {id:?}")))
}

fn selected_runtime(instance_id: Option<&str>) -> Result<Rc<RuntimeEntry>, JsValue> {
    match instance_id {
        Some(id) => runtime_by_id(id),
        None => primary_runtime(),
    }
}

fn js_error_message(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

/// 在创建任何 DOM 资源之前原子预留槽位。
///
/// 预留本身也会占用 `(runtime_id, canvas_id)`，因此两个并发/嵌套入口不会都
/// 通过“空闲检查”后才开始创建；任一步失败时 guard 自动释放。
pub(crate) fn reserve_runtime_slot(
    runtime_id: &str,
    canvas_id: &str,
) -> Result<crate::runtime_slots::RuntimeSlotGuard, String> {
    crate::runtime_slots::reserve(runtime_id, canvas_id)
}

fn register_runtime(entry: Rc<RuntimeEntry>) -> Result<(), JsValue> {
    RUNTIMES.with(|slot| {
        let mut runtimes = slot.borrow_mut();
        if runtimes.iter().any(|existing| existing.id == entry.id) {
            return Err(JsValue::from_str(&format!(
                "Y901: runtime id 已存在：{:?}",
                entry.id
            )));
        }
        if runtimes
            .iter()
            .any(|existing| existing.canvas_id == entry.canvas_id)
        {
            return Err(JsValue::from_str(&format!(
                "Y901: canvas 已挂载 runtime：{:?}",
                entry.canvas_id
            )));
        }
        runtimes.push(entry);
        Ok(())
    })
}

fn register_runtime_entry(
    reservation: crate::runtime_slots::RuntimeSlotGuard,
    entry: Rc<RuntimeEntry>,
) -> Result<(), String> {
    reservation.commit_with(|| register_runtime(Rc::clone(&entry)).map_err(js_error_message))
}

/// 把注册表卸载钩子装到 runtime 状态上。
///
/// 钩子只捕获 `Weak<RuntimeEntry>`：条目强持有 `WasmState`，而状态内的回调
/// 不能反过来强持有条目，否则自动关闭会留下永远无法释放的引用环。
fn install_dispose_hook(entry: &Rc<RuntimeEntry>) {
    let weak = Rc::downgrade(entry);
    entry.state.borrow_mut().set_dispose_hook(Box::new(move || {
        if let Some(entry) = weak.upgrade() {
            remove_runtime_entry(&entry);
        }
    }));
}

fn dispose_state_best_effort(state: &Rc<RefCell<WasmState>>) {
    if let Ok(mut state) = state.try_borrow_mut() {
        state.dispose();
    }
}

/// 把业务入口创建的 runtime 登记到同一注册表。
///
/// `create_runtime_on` 与演示入口 `y901_start_on` 共用这张表，因此重复
/// runtime id / canvas、按实例探针和 `y901_dispose_instance` 都遵循同一套语义。
pub(crate) fn register_external_runtime(
    reservation: crate::runtime_slots::RuntimeSlotGuard,
    state: Rc<RefCell<WasmState>>,
) -> Result<(), String> {
    let runtime_id = reservation.runtime_id().to_string();
    let canvas_id = reservation.canvas_id().to_string();
    let state_for_cleanup = Rc::clone(&state);
    let font_context = state.borrow().soft.font_context().identity();
    let entry = Rc::new(RuntimeEntry {
        id: runtime_id,
        canvas_id,
        state,
        #[cfg(feature = "devtools")]
        probe: Rc::new(RefCell::new(EventProbeState::new())),
        fonts: RefCell::new(ExplicitFontRegistry::new(font_context)),
        dispose_requested: Cell::new(false),
    });
    install_dispose_hook(&entry);
    let result = register_runtime_entry(reservation, Rc::clone(&entry));
    if result.is_err() {
        dispose_state_best_effort(&state_for_cleanup);
    }
    result
}

fn remove_runtime_entry(entry: &Rc<RuntimeEntry>) {
    let removed = RUNTIMES.with(|slot| {
        let mut runtimes = slot.borrow_mut();
        let Some(position) = runtimes
            .iter()
            .position(|existing| Rc::ptr_eq(existing, entry))
        else {
            return false;
        };
        runtimes.remove(position);
        true
    });
    if removed {
        crate::runtime_slots::release_registered(&entry.id, &entry.canvas_id);
    }
}

/// 在状态不再被借用时执行真正的拆除；成功返回 `true`。
fn finish_disposal(entry: &Rc<RuntimeEntry>) -> bool {
    let Ok(mut state) = entry.state.try_borrow_mut() else {
        return false;
    };
    state.dispose();
    drop(state);
    remove_runtime_entry(entry);
    true
}

fn dispose_retry_pending() -> bool {
    RUNTIMES.with(|slot| {
        slot.borrow()
            .iter()
            .any(|entry| entry.dispose_requested.get())
    })
}

fn schedule_dispose_retry() {
    if DISPOSE_RETRY_QUEUED.replace(true) {
        return;
    }
    let callback = Closure::once(|| {
        DISPOSE_RETRY_QUEUED.set(false);
        drain_pending_disposals();
    });
    queue_microtask(&callback);
    // 浏览器在 microtask 执行前持有该函数；一次性闭包执行后由 GC 回收。
    callback.forget();
}

fn drain_pending_disposals() {
    let pending: Vec<Rc<RuntimeEntry>> = RUNTIMES.with(|slot| {
        slot.borrow()
            .iter()
            .filter(|entry| entry.dispose_requested.get())
            .map(Rc::clone)
            .collect()
    });
    for entry in pending {
        let _ = finish_disposal(&entry);
    }
    let empty = RUNTIMES.with(|slot| slot.borrow().is_empty());
    if empty {
        y901_backend_web::web_clipboard::reset();
    }
}

/// 先同步尝试清理；仍被借用时排一次 microtask，在当前 JS 调用栈结束后重试。
fn drain_or_defer_disposals() {
    drain_pending_disposals();
    if dispose_retry_pending() {
        schedule_dispose_retry();
    }
}

#[cfg(feature = "devtools")]
#[derive(Debug)]
struct EventProbeState {
    key_down: u32,
    key_repeat: u32,
    key_up: u32,
    last_key: Option<String>,
    mouse_down: u32,
    mouse_up: u32,
    mouse_move: u32,
    wheel: u32,
    last_wheel_delta: f32,
    command_count: u32,
    last_command: Option<String>,
    drop_count: u32,
    last_file_count: usize,
    trace_seq: u64,
    trace: VecDeque<TraceEntry>,
}

#[cfg(feature = "devtools")]
impl EventProbeState {
    const fn new() -> Self {
        Self {
            key_down: 0,
            key_repeat: 0,
            key_up: 0,
            last_key: None,
            mouse_down: 0,
            mouse_up: 0,
            mouse_move: 0,
            wheel: 0,
            last_wheel_delta: 0.0,
            command_count: 0,
            last_command: None,
            drop_count: 0,
            last_file_count: 0,
            trace_seq: 0,
            trace: VecDeque::new(),
        }
    }

    fn record(&mut self, ev: &UiEvent) {
        match ev {
            UiEvent::Key { key, .. } => {
                self.key_down += 1;
                self.last_key = Some(trace_key_label(*key).to_string());
            }
            UiEvent::KeyRepeat { key, .. } => {
                self.key_repeat += 1;
                self.last_key = Some(trace_key_label(*key).to_string());
            }
            UiEvent::KeyUp { key, .. } => {
                self.key_up += 1;
                self.last_key = Some(trace_key_label(*key).to_string());
            }
            UiEvent::MouseDown { .. } | UiEvent::PointerDown { .. } => self.mouse_down += 1,
            UiEvent::MouseUp { .. } | UiEvent::PointerUp { .. } => self.mouse_up += 1,
            UiEvent::MouseMove { .. } | UiEvent::PointerMove { .. } => self.mouse_move += 1,
            UiEvent::Wheel { delta, .. } => {
                self.wheel += 1;
                self.last_wheel_delta = *delta;
            }
            UiEvent::FileDrop { paths, files, .. } => {
                self.drop_count += 1;
                self.last_file_count = files.len().max(paths.len());
            }
            _ => {}
        }
        if let Some((name, detail)) = event_trace_metadata(ev) {
            self.push_trace("event", &name, detail);
        }
    }

    fn record_command(&mut self, cmd: &Command) {
        let name = command_name(cmd);
        self.command_count += 1;
        self.last_command = Some(name.to_string());
        let (name, detail) = command_trace_metadata(cmd);
        self.push_trace("command", &name, detail);
    }

    fn push_trace(&mut self, category: &'static str, name: &str, detail: String) {
        self.trace_seq = self.trace_seq.wrapping_add(1);
        if self.trace.len() >= TRACE_CAPACITY {
            self.trace.pop_front();
        }
        self.trace.push_back(TraceEntry {
            seq: self.trace_seq,
            category,
            name: name.to_string(),
            detail: clip_trace_detail(detail),
        });
    }

    #[cfg_attr(not(feature = "devtools"), allow(dead_code))]
    fn clear_trace(&mut self) {
        self.trace.clear();
    }

    #[cfg_attr(not(feature = "devtools"), allow(dead_code))]
    fn trace_json(&self) -> Json {
        Json::Arr(self.trace.iter().map(TraceEntry::to_json).collect())
    }
}

#[cfg(feature = "devtools")]
fn command_name(cmd: &Command) -> &str {
    match cmd {
        Command::App { name, .. } => name.as_str(),
        Command::Node { action, .. } => action.as_str(),
    }
}

#[cfg(feature = "devtools")]
fn event_result_name(result: EventResult) -> &'static str {
    match result {
        EventResult::Ignored => "ignored",
        EventResult::Handled => "handled",
        EventResult::Redraw => "redraw",
        EventResult::Relayout => "relayout",
    }
}

/// 最小 host：只把命令吃掉，不做事（S1-b 只验证管线）。
struct MinimalHost {
    #[cfg(feature = "devtools")]
    probe: Rc<RefCell<EventProbeState>>,
}

impl Host for MinimalHost {
    fn idle(&mut self, _tree: &mut y901_ui::UiTree) {}

    fn command(&mut self, tree: &mut y901_ui::UiTree, cmd: Command) -> bool {
        // **让命令可见**：之前这里无条件 `false`，点“保存”什么都不会发生，
        // 也看不出到底有没有命令到达。现在先打印，再按名字回应。
        //
        // 只打印命令名与目标节点；`Command` 的 args 可能携带密码、搜索词等用户
        // 数据，不能原样进浏览器 Console。
        let (name, detail) = command_trace_metadata(&cmd);
        if detail.is_empty() {
            console_log(&format!("[y901] command: {name}"));
        } else {
            console_log(&format!("[y901] command: {name} ({detail})"));
        }
        #[cfg(feature = "devtools")]
        self.probe.borrow_mut().record_command(&cmd);
        if let Command::App { name, args } = &cmd {
            if name == "composites.priority" {
                let index = args.get("index").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                let value = usize::try_from(index as isize)
                    .ok()
                    .and_then(|i| ["低", "中", "高"].get(i))
                    .copied()
                    .unwrap_or("未知");
                if let Some(label) = tree.node_as_mut::<y901_widgets::TextLabel>("priority-status")
                {
                    label.set_text(format!("优先级：{value}"));
                    tree.invalidate("priority-status");
                }
                return true;
            }
            if let Some(menu) = name.strip_prefix("composites.menu.") {
                let title = match menu {
                    "file" => "文件",
                    "edit" => "编辑",
                    "view" => "视图",
                    _ => menu,
                };
                let item = args.get("label").and_then(|v| v.as_str()).unwrap_or("未知");
                if let Some(label) = tree.node_as_mut::<y901_widgets::TextLabel>("menu-status") {
                    label.set_text(format!("菜单：{title} / {item}"));
                    tree.invalidate("menu-status");
                }
                return true;
            }
            if name == "menu.select" {
                let item = args.get("label").and_then(|v| v.as_str()).unwrap_or("未知");
                if let Some(label) = tree.node_as_mut::<y901_widgets::TextLabel>("overlay-status") {
                    label.set_text(format!("右键：{item}"));
                    tree.invalidate("overlay-status");
                }
                return true;
            }
            if name == "overlays.open-dialog" {
                if let Some(label) = tree.node_as_mut::<y901_widgets::TextLabel>("overlay-status") {
                    label.set_text("状态：等待操作");
                    tree.invalidate("overlay-status");
                }
                let mut dialog = y901_widgets::Dialog::new("confirm-dialog", "确认操作")
                    .push(Box::new(
                        y901_widgets::TextLabel::new(
                            "dialog-copy",
                            "方向键切换按钮，Enter 提交；Tab 不会离开对话框。",
                        )
                        .size(13.0)
                        .color(y901_ui::theme::Theme::DARK.muted_text_color()),
                    ))
                    .buttons(vec![
                        ("取消", "overlays.dialog.cancel"),
                        ("确定", "overlays.dialog.ok"),
                    ]);
                dialog.set_size(400.0, 220.0);
                dialog.set_scrim(false);
                dialog.open();
                let anchor = tree.rect_of("open-dialog").unwrap_or(y901_ui::Rect::ZERO);
                tree.open_modal_popup(Box::new(dialog), anchor);
                return true;
            }
            let dialog_status = match name.as_str() {
                "overlays.dialog.cancel" => Some("对话框：取消"),
                "overlays.dialog.ok" => Some("对话框：确定"),
                _ => None,
            };
            if let Some(status) = dialog_status {
                if let Some(label) = tree.node_as_mut::<y901_widgets::TextLabel>("overlay-status") {
                    label.set_text(status);
                    tree.invalidate("overlay-status");
                }
                return true;
            }
        }
        match name.as_str() {
            "save" => {
                console_log("[y901] 保存成功（demo host：仅日志，不做真实持久化）");
                true
            }
            "cancel" => {
                console_log("[y901] 已取消");
                true
            }
            _ => false, // 其他命令交回树处理
        }
    }

    fn event(&mut self, tree: &mut y901_ui::UiTree, ev: &UiEvent) -> EventResult {
        #[cfg(feature = "devtools")]
        self.probe.borrow_mut().record(ev);

        // 演示页只把文件数量写到状态行，浏览器 e2e 通过语义树回读。
        // 返回 `Ignored` 让事件继续按命中目标路由：这里只展示，不抢业务处理权。
        if let UiEvent::FileDrop { paths, files, .. } = ev {
            let count = files.len().max(paths.len());
            if let Some(status) = tree.node_as_mut::<y901_widgets::TextLabel>("status") {
                // 文件名、大小和 MIME 都可能识别用户数据，默认不进页面状态，
                // 更不进入永久 hostEvents / debug snapshot。
                status.set_text(format!("拖入 {count} 个文件"));
                tree.invalidate_all();
            }
        }
        EventResult::Ignored
    }
}

/// 页面入口：按 `y901-canvas` 约定取 canvas，建运行时并启动 rAF 循环。
///
/// 页面在 `www/index.html`（见 `docs/WASM.md` §3.2）。
#[wasm_bindgen]
pub fn y901_start() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::build_demo_page),
    )
}

/// **多 canvas 入口**：把默认演示页挂到指定 canvas / runtime 实例。
///
/// 这是演示与验收入口，不改变业务应用的扩展方式：生产应用仍可在自己的
/// wasm 入口里创建多个 `WasmRuntime::new_with_id`。`instance_id` 必须唯一，
/// 且只允许 ASCII 字母、数字、`_`、`-`。
///
/// 旧入口 `y901_start()` 保持完全兼容：它固定使用 `y901-canvas` 与历史 DOM id
/// （`y901-ime` / `#y901-a11y`）。
#[wasm_bindgen]
pub fn y901_start_on(canvas_id: &str, instance_id: &str) -> Result<(), JsValue> {
    if instance_id.is_empty() {
        return Err(JsValue::from_str("Y901: y901_start_on 需要非空实例 id"));
    }
    start_with(
        instance_id,
        canvas_id,
        instance_id,
        Box::new(crate::build_demo_page),
    )
}

/// **Web Tick 心跳验收入口**：挂载 Spinner / Skeleton 专用页。
///
/// Web 的 rAF 循环曾经只推进 `frame_step`、从不广播 `UiEvent::Tick`，
/// 于是所有 `wants_tick()` 组件都停在首帧。本入口供 `www/ticks.html`
/// 与 CDP `tick` 模式验证统一节拍、心跳计数和真实像素变化。
#[wasm_bindgen]
pub fn y901_start_ticks() -> Result<(), JsValue> {
    start_with(
        "ticks",
        "y901-canvas",
        "ticks",
        Box::new(crate::demo::build_ticks_demo_page),
    )
}

/// **WebGL2 多纹理批次验收入口**：两张不同纹理夹纯色填充，稳定产生多批次。
///
/// `www/webgl-batches.html` 用它验证 GLES/WebGL 没有 StartInstance 时，
/// 每个批次都重新上传自己的实例切片；2D 包用同一 UI 做截图基线。
#[wasm_bindgen]
pub fn y901_start_image_batches() -> Result<(), JsValue> {
    start_with(
        "batches",
        "y901-canvas",
        "batches",
        Box::new(crate::demo::build_image_batches_demo_page),
    )
}

/// **多行 Web IME 代理验收入口**：真实 `TextArea` + 单行切换目标。
#[wasm_bindgen]
pub fn y901_start_textarea() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_textarea_demo_page),
    )
}

/// **无障碍验收专用入口**：与 `y901_start` 相同，但密码输入框是真正的密码模式。
///
/// `www/a11y.html` 用它验证敏感值不会进入隐藏 ARIA 镜像或 IME 焦点代理。
/// 普通页面仍走 `y901_start`，因此整页像素基线不受影响。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_demo_page),
    )
}

/// **表单校验无障碍验收入口**：required / invalid / live region / 敏感脱敏专用页。
///
/// `www/a11y-form.html` 用它把真实 Chrome AXTree、IME 焦点代理属性以及
/// MutationObserver 的公告去重计数放在同一页验收，不改动既有 `a11y.html` 的
/// Tab 顺序或表格/集合断言。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_form() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_form_demo_page),
    )
}

/// **Dock 分隔条无障碍验收入口**：三条独立 `separator` 虚拟节点。
///
/// `www/a11y-dock.html` 用它验证真实 Chrome AX 角色/方向/当前值、默认激活后的
/// Dock 焦点、`aria-activedescendant` 以及方向键调整后的焦点代理播报。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_dock() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_dock_demo_page),
    )
}

/// **SplitView 无障碍验收入口**：真实 `separator` 节点与默认激活聚焦。
///
/// `www/a11y-split.html` 用它验证真实 Chrome AX 方向/当前值、点击聚焦、
/// `aria-valuenow` 与焦点代理在方向键步进后的同步更新。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_split() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_split_demo_page),
    )
}

/// **Slider 无障碍验收入口**：水平方向、比例范围和默认激活聚焦。
///
/// `www/a11y-slider.html` 用它验证真实 Chrome AX 的 slider 角色/方向/数值、
/// 点击聚焦、方向键 5% 步进后的 `aria-valuenow` 与焦点代理同步。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_slider() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_slider_demo_page),
    )
}

/// **切换控件无障碍验收入口**：复选框、开关与单选组同页。
///
/// `www/a11y-toggles.html` 用它验证真实 Chrome AX 的 checkbox / switch /
/// radio 角色与 checked 状态、默认激活后的焦点归属与焦点代理播报，以及
/// 单选组虚拟子项的 `click → select(index)` 和活动后代同步。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_toggles() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_toggles_demo_page),
    )
}

/// **复合控件激活归焦验收入口**：Tabs / TreeView / ListView / Table / Accordion。
///
/// `www/a11y-composite-focus.html` 用它验证真实 Chrome 中虚拟子项的 DOM 默认
/// 激活会让父控件持焦、同步活动后代与焦点代理，并确认禁用节不会抢焦点。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_composite_focus() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_composite_focus_demo_page),
    )
}

/// **DatePicker 无障碍验收入口**：固定日期、范围边界、禁用态与日历弹层。
///
/// `www/a11y-date-picker.html` 用它验证真实 Chrome 中 combobox → grid 的展开/
/// 收起、焦点代理的“网格 + 当前单元格”、方向键/PageDown 导航、越界日期 no-op
/// 与选中后焦点归还。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y_date_picker() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_date_picker_demo_page),
    )
}

/// **实验性可编辑 ARIA 镜像入口**（feature `web-editable-mirror`）。
///
/// 与 `y901_start_a11y_form` 使用同一张表单页：邮箱/电话是非敏感单行输入，
/// 应进入 `contenteditable` 镜像；敏感密码与多行备注仍必须回到隐藏原生代理。
#[cfg(feature = "web-editable-mirror")]
#[wasm_bindgen]
pub fn y901_start_a11y_editable() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_a11y_form_demo_page),
    )
}

/// **实验性多行可编辑 ARIA 镜像入口**（feature `web-editable-mirror`）。
///
/// 同一页同时提供多行 `TextArea` 与单行 `TextInput`，用于验证多行
/// `contenteditable="plaintext-only"`、真实换行、全选替换以及单/多行镜像
/// 焦点切换；敏感字段仍由表单页单独覆盖。
#[cfg(feature = "web-editable-mirror")]
#[wasm_bindgen]
pub fn y901_start_a11y_editable_textarea() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_textarea_demo_page),
    )
}

/// **复合集合控件验收入口**：TreeView + ListView 的真实浏览器键盘导航页面。
///
/// `www/collections.html` 用它验证 Tab、方向键、Home/End、ARIA 镜像活动项与
/// 焦点代理播报同步；普通演示页与像素基线不受影响。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_collections() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_collections_demo_page),
    )
}

/// **Tabs 验收入口**：真实浏览器里的标签栏键盘与无障碍活动页签。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_tabs() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_tabs_demo_page),
    )
}

/// **组合控件验收入口**：ComboBox 下拉列表与 MenuBar 菜单。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_composites() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_composites_demo_page),
    )
}

/// **浮层验收入口**：ContextMenu 与模态 Dialog 的真实浏览器键盘路径。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_overlays() -> Result<(), JsValue> {
    start_with(
        "default",
        "y901-canvas",
        "",
        Box::new(crate::demo::build_overlays_demo_page),
    )
}

fn start_with(
    runtime_id: &str,
    canvas_id: &str,
    dom_instance_id: &str,
    build: Box<dyn FnOnce() -> y901_ui::UiTree>,
) -> Result<(), JsValue> {
    set_panic_hook();
    let reservation =
        reserve_runtime_slot(runtime_id, canvas_id).map_err(|error| JsValue::from_str(&error))?;

    let window = y901_backend_web::bindings::global_window()
        .ok_or_else(|| JsValue::from_str("Y901: 没有 window（不在浏览器里？）"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("Y901: 没有 document"))?;
    let canvas = document
        .get_element_by_id(canvas_id)
        .ok_or_else(|| {
            if canvas_id == "y901-canvas" {
                JsValue::from_str("Y901: 页面需要 <canvas id=\"y901-canvas\">")
            } else {
                JsValue::from_str(&format!("Y901: 页面需要 <canvas id={canvas_id:?}>"))
            }
        })?
        .unchecked_into::<HtmlCanvasElement>();

    let mut runtime = WasmRuntime::new_with_id(canvas, dom_instance_id)
        .map_err(|e| JsValue::from_str(&format!("Y901: {e}")))?;
    let state = Rc::clone(&runtime.state);
    #[cfg(feature = "devtools")]
    let probe = Rc::new(RefCell::new(EventProbeState::new()));

    let host = Box::new(MinimalHost {
        #[cfg(feature = "devtools")]
        probe: Rc::clone(&probe),
    });
    if let Err(error) = runtime.run(host, build) {
        dispose_state_best_effort(&state);
        return Err(JsValue::from_str(&format!("Y901: {error}")));
    }

    let font_context = state.borrow().soft.font_context().identity();
    let entry = Rc::new(RuntimeEntry {
        id: runtime_id.to_string(),
        canvas_id: canvas_id.to_string(),
        state,
        #[cfg(feature = "devtools")]
        probe,
        fonts: RefCell::new(ExplicitFontRegistry::new(font_context)),
        dispose_requested: Cell::new(false),
    });
    install_dispose_hook(&entry);
    if let Err(error) = register_runtime_entry(reservation, Rc::clone(&entry)) {
        dispose_state_best_effort(&entry.state);
        return Err(JsValue::from_str(&error));
    }
    Ok(())
}

/// **验收用探针**：返回浏览器剪贴板缓存里的文本（`None` = 还没有内容）。
///
/// 为什么需要它：浏览器剪贴板只能通过 DOM `paste` 事件同步读到，自动化测试没法
/// "真的按 Ctrl+V"。有了这个探针，页面可以合成一个 `paste` 事件再回读缓存，
/// 从而在**无头浏览器**里验证整条链路（历史 CLIP 断言见 `v0.14.0` 标签）。
///
/// 不是给业务用的 API：业务应当走 `y901_shell::system_clipboard()`（同一份缓存）。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_clipboard_probe() -> Option<String> {
    y901_backend_web::web_clipboard::get_text()
}

/// **验收用探针**：返回当前语义树 JSON（id / rect / focused / value / …）。
///
/// 为什么需要它：真实浏览器里点击和键入之后，自动化测试需要一个**确定性的**
/// 观察点。截图只能看像素，不能证明焦点落在哪个控件、文本缓冲区里是什么。
/// 这个探针只读 `UiTree::snapshot_json()`，不修改状态。
///
/// 不是业务 API；页面自动化用完后不应依赖它。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_tree_probe() -> Result<String, JsValue> {
    tree_probe(None)
}

/// 按实例读取语义树。多 canvas 验收必须用这个入口，避免读到"第一个实例"。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_tree_probe_for(instance_id: &str) -> Result<String, JsValue> {
    tree_probe(Some(instance_id))
}

/// **开发者调试入口**：把语义树 action 安全投递给指定实例中的节点。
///
/// 只接受目标节点通过 [`y901_ui::Semantics::action`] 显式声明的动作；节点不存在、
/// 动作未声明或参数不是合法 JSON 时返回 `ok=false` 的诊断对象，不抛异常、不 panic。
/// 合法动作复用正常事件路径：`dispatch_to` → `drain_commands` → `Host::command`，
/// 因此不会复制第二套命令路由语义。
///
/// 返回 JSON 形状：`{ ok, nodeId, action, result, handled, commands,
/// commandCountBefore, commandCountAfter, lastCommand, error }`。
/// 这是诊断 API，不是业务稳定契约。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_tree_action_for(
    instance_id: &str,
    node_id: &str,
    action_name: &str,
    args_json: &str,
) -> Result<String, JsValue> {
    let entry = runtime_by_id(instance_id)?;
    let command_count_before = entry.probe.borrow().command_count;
    let args = match parse_action_args(args_json) {
        Ok(args) => args,
        Err(error) => {
            return Ok(tree_action_report(
                node_id,
                action_name,
                false,
                EventResult::Ignored,
                &[],
                command_count_before,
                command_count_before,
                "",
                &error,
            )
            .dump());
        }
    };
    let mut state = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let mut commands = Vec::new();
    let mut result = EventResult::Ignored;
    let mut error = String::new();

    {
        let WasmState { tree, host, .. } = &mut *state;
        let Some(tree) = tree.as_mut() else {
            return Ok(tree_action_report(
                node_id,
                action_name,
                false,
                result,
                &commands,
                command_count_before,
                command_count_before,
                "",
                "UI 树尚未安装",
            )
            .dump());
        };
        let Some(host) = host.as_mut() else {
            return Ok(tree_action_report(
                node_id,
                action_name,
                false,
                result,
                &commands,
                command_count_before,
                command_count_before,
                "",
                "Host 尚未安装",
            )
            .dump());
        };
        let host: &mut dyn Host = host.as_mut();
        let semantics = tree.node_semantics(node_id);
        if let Some(semantics) = semantics.as_ref() {
            if let Some(spec) = semantics
                .actions
                .iter()
                .find(|spec| spec.name == action_name)
            {
                match spec.validated_args(&args) {
                    Err(message) => error = message,
                    Ok(args) => {
                        result = tree.dispatch_to(
                            node_id,
                            &UiEvent::Action {
                                name: action_name.to_string(),
                                args,
                            },
                        );
                        for command in tree.drain_commands() {
                            commands.push(command_name(&command).to_string());
                            let _ = host.command(tree, command);
                        }
                    }
                }
            } else {
                error = format!("节点 {node_id:?} 不声明 action {action_name:?}");
            }
        } else {
            error = format!("找不到节点 {node_id:?}");
        }
    }
    drop(state);

    let probe = entry.probe.borrow();
    Ok(tree_action_report(
        node_id,
        action_name,
        error.is_empty(),
        result,
        &commands,
        command_count_before,
        probe.command_count,
        probe.last_command.as_deref().unwrap_or(""),
        &error,
    )
    .dump())
}

#[cfg(feature = "devtools")]
fn parse_action_args(args_json: &str) -> Result<Json, String> {
    let text = args_json.trim();
    if text.is_empty() {
        return Ok(Json::Null);
    }
    Json::parse(text).map_err(|error| format!("action 参数不是合法 JSON：{error}"))
}

#[cfg(feature = "devtools")]
#[allow(clippy::too_many_arguments)]
fn tree_action_report(
    node_id: &str,
    action_name: &str,
    ok: bool,
    result: EventResult,
    commands: &[String],
    command_count_before: u32,
    command_count_after: u32,
    last_command: &str,
    error: &str,
) -> Json {
    Json::obj()
        .set("ok", ok)
        .set("nodeId", node_id)
        .set("action", action_name)
        .set("result", event_result_name(result))
        .set("handled", result.is_handled())
        .set(
            "commands",
            Json::Arr(
                commands
                    .iter()
                    .map(|name| Json::from(name.as_str()))
                    .collect(),
            ),
        )
        .set("commandCountBefore", command_count_before)
        .set("commandCountAfter", command_count_after)
        .set("lastCommand", last_command)
        .set("error", error)
}

#[cfg(feature = "devtools")]
fn tree_probe(instance_id: Option<&str>) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    Ok(tree_probe_json(&entry)?.dump())
}

#[cfg(feature = "devtools")]
fn tree_probe_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    let s = entry
        .state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_ref()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    Ok(tree.snapshot_json())
}

/// **验收用探针**：返回当前上屏后端与最近一次上传策略。
///
/// 为什么需要它：WebGL2 是可选路径，且可能因驱动、无头启动参数或浏览器策略
/// 悄悄回退到 2D。只看截图像素无法区分"WebGL2 正常"与"回退后 2D 仍然正确"，
/// 所以真实浏览器验收必须直接读这个探针。
///
/// `renderer` 只会是 `webgl2` / `2d` / `none`；`lastPlan` 是 `skip` / `full` /
/// `rects:N`。启用 `webgl` feature 时额外返回 `webglError`、实例化场景状态
///（`webglSceneReady` / `webglSceneError` / `webglSceneDisabled` / `gpuFrames` /
/// `gpuInstances` / `gpuDrawnInstances` / `gpuBatches` / `gpuAtlasBytes`）与上下文状态（`webglContextLost` /
/// `webglLostEvents` / `webglRestoredEvents` / `webglRebuilds`）。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_renderer_probe() -> Result<String, JsValue> {
    renderer_probe(None)
}

/// 按实例读取渲染器/上传状态。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_renderer_probe_for(instance_id: &str) -> Result<String, JsValue> {
    renderer_probe(Some(instance_id))
}

#[cfg(feature = "devtools")]
fn renderer_probe(instance_id: Option<&str>) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    Ok(renderer_probe_json(&entry)?.dump())
}

#[cfg(feature = "devtools")]
fn renderer_probe_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    use y901_backend_web::present::UploadPlan;

    let s = entry
        .state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;

    let last_plan = match s.present.last_plan() {
        UploadPlan::Skip => "skip".to_string(),
        UploadPlan::Full => "full".to_string(),
        UploadPlan::Rects(rects) => format!("rects:{}", rects.len()),
    };
    let last_upload = match s.present.last_upload() {
        UploadPlan::Skip => "skip".to_string(),
        UploadPlan::Full => "full".to_string(),
        UploadPlan::Rects(rects) => format!("rects:{}", rects.len()),
    };

    #[allow(unused_mut)]
    let mut probe = Json::obj()
        .set("renderer", s.present.renderer_name())
        .set("lastPlan", last_plan)
        .set("lastUpload", last_upload)
        .set("uploadedFrames", s.present.uploaded_frames())
        .set("presentCalls", s.present.present_calls())
        .set("renderCalls", s.present.render_calls())
        .set("skippedFrames", s.present.skipped_frames())
        .set("canvasWidth", s.canvas.width())
        .set("canvasHeight", s.canvas.height())
        .set("dpr", s.dpr.get() as f64)
        .set(
            "atlasPressureSchemaVersion",
            y901_render::atlas_pressure::ATLAS_PRESSURE_SCHEMA_VERSION,
        )
        .set(
            "atlasPressureLimits",
            y901_render::atlas_pressure::LIMITS.to_json(),
        )
        .set("webglFeature", cfg!(feature = "webgl"));
    #[cfg(feature = "webgl")]
    {
        let status = s.present.webgl_context_status().unwrap_or_default();
        probe = probe
            .set("webglError", s.present.webgl_error().unwrap_or(""))
            .set("webglSceneReady", s.present.webgl_scene_ready())
            .set(
                "webglSceneError",
                s.present.webgl_scene_error().unwrap_or(""),
            )
            .set("webglSceneDisabled", s.present.webgl_scene_disabled())
            .set("gpuFrames", s.present.gpu_scene_frames())
            .set("gpuInstances", s.present.gpu_scene_instances())
            .set("gpuDrawnInstances", s.present.gpu_scene_drawn())
            .set("gpuBatches", s.present.gpu_scene_batches())
            .set("gpuAtlasBytes", s.present.gpu_scene_atlas_bytes())
            .set("gpuAtlasUploads", s.present.gpu_scene_atlas_uploads())
            .set(
                "gpuAtlasBytesTotal",
                s.present.gpu_scene_atlas_bytes_total(),
            )
            .set("webglContextLost", status.lost)
            .set("webglLostEvents", status.lost_events)
            .set("webglRestoredEvents", status.restored_events)
            .set("webglRebuilds", status.rebuilds);
    }
    Ok(probe)
}

/// **验收/宿主入口**：请求进入或退出 Y901 canvas 的浏览器全屏。
///
/// 浏览器要求 `requestFullscreen()` 在用户手势的有效期内调用；无手势时
/// 返回明确的 `Err`，不会像旧版默认空实现那样假装成功。异步拒绝原因可
/// 通过 [`y901_fullscreen_probe`] 读取。
#[wasm_bindgen]
pub fn y901_set_fullscreen(on: bool) -> Result<(), JsValue> {
    set_fullscreen_for(None, on)
}

/// 按实例请求全屏。Fullscreen 本身是 document 级资源，但错误/状态读取仍按实例入口。
#[wasm_bindgen]
pub fn y901_set_fullscreen_for(instance_id: &str, on: bool) -> Result<(), JsValue> {
    set_fullscreen_for(Some(instance_id), on)
}

fn set_fullscreen_for(instance_id: Option<&str>, on: bool) -> Result<(), JsValue> {
    let entry = selected_runtime(instance_id)?;
    let s = entry
        .state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    s.set_fullscreen(on)
        .map_err(|error| JsValue::from_str(&error))
}

/// **验收用探针**：读取 Fullscreen API 的支持、当前状态与最近异步错误。
#[wasm_bindgen]
pub fn y901_fullscreen_probe() -> Result<String, JsValue> {
    fullscreen_probe(None)
}

/// 按实例读取 Fullscreen API 状态。
#[wasm_bindgen]
pub fn y901_fullscreen_probe_for(instance_id: &str) -> Result<String, JsValue> {
    fullscreen_probe(Some(instance_id))
}

fn fullscreen_probe(instance_id: Option<&str>) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    Ok(fullscreen_probe_json(&entry)?.dump())
}

fn fullscreen_probe_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    let s = entry
        .state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let status = s.fullscreen_status();
    Ok(Json::obj()
        .set("supported", status.supported)
        .set("active", status.active)
        .set("error", status.error.unwrap_or_default()))
}

/// **验收用探针**：返回经 Host 处理的键盘/指针/拖放事件摘要。
///
/// 只读，不派发事件。用于证明浏览器 `keydown(repeat)` / `keyup` /
/// `pointerdown/move/up` / `drop` 确实穿过 `RawEvent` 与 `UiEvent`，
/// 而不是仅停留在 DOM 监听器里。
///
/// `trace` 是脱敏后的宿主事件/命令元数据：不包含 action/command args、
/// Text/Composition 内容或可打印 Char；需要 UI 层的目标/结果/焦点元数据时
/// 使用独立的 UI action trace API。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_event_probe() -> Result<String, JsValue> {
    event_probe(None)
}

/// 按实例读取经过 Host 的事件计数。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_event_probe_for(instance_id: &str) -> Result<String, JsValue> {
    event_probe(Some(instance_id))
}

#[cfg(feature = "devtools")]
fn event_probe(instance_id: Option<&str>) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    Ok(event_probe_json(&entry)?.dump())
}

#[cfg(feature = "devtools")]
fn event_probe_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    let (focus, focus_order_len) = {
        let state = entry
            .state
            .try_borrow()
            .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
        let Some(tree) = state.tree.as_ref() else {
            return Err(JsValue::from_str("Y901: UI 树尚未安装"));
        };
        (
            tree.focus().unwrap_or_default().to_string(),
            tree.focus_order_len(),
        )
    };

    let p = entry
        .probe
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 事件探针被重入借用"))?;
    Ok(Json::obj()
        .set("keyDown", p.key_down)
        .set("keyRepeat", p.key_repeat)
        .set("keyUp", p.key_up)
        .set("lastKey", p.last_key.clone().unwrap_or_default())
        .set("mouseDown", p.mouse_down)
        .set("mouseUp", p.mouse_up)
        .set("mouseMove", p.mouse_move)
        .set("wheel", p.wheel)
        .set("wheelDelta", p.last_wheel_delta)
        .set("commandCount", p.command_count)
        .set("lastCommand", p.last_command.clone().unwrap_or_default())
        .set("focus", focus)
        .set("focusOrderLen", focus_order_len)
        .set("dropCount", p.drop_count)
        // 只公开最近一次拖放的数量。文件名、大小、MIME 默认属于用户数据，
        // 永久 hostEvents 与调试快照不得保存或导出。
        .set("fileCount", p.last_file_count)
        .set("traceCapacity", TRACE_CAPACITY)
        .set("traceTotal", p.trace_seq)
        .set("trace", p.trace_json()))
}

/// **开发者调试入口**：开关指定实例的分阶段采样。
///
/// 关闭状态只保留轻量的帧观测与原始输入累计；打开后才每帧采集
/// `RenderStats`。该 API 面向框架开发调试，schema 与字段名可能随版本调整，
/// 不是业务稳定接口。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_set_enabled(on: bool) -> Result<(), JsValue> {
    set_debug_enabled(None, on)
}

/// 按实例开关开发者分阶段采样。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_set_enabled_for(instance_id: &str, on: bool) -> Result<(), JsValue> {
    set_debug_enabled(Some(instance_id), on)
}

#[cfg(feature = "devtools")]
fn set_debug_enabled(instance_id: Option<&str>, on: bool) -> Result<(), JsValue> {
    let entry = selected_runtime(instance_id)?;
    let mut s = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    s.set_debug_stats_enabled(on);
    Ok(())
}

/// **开发者调试入口**：开关默认实例的 UI action/event trace。
///
/// 底层调用 `UiTree::debug_set_trace_enabled`。trace 默认关闭；开启后只记录
/// 事件类别、目标、结果 flags、命令数量和前后焦点，不记录 Text/Composition
/// 内容、action args 或 Semantics value/description。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_set_action_trace_enabled(on: bool) -> Result<(), JsValue> {
    set_action_trace_enabled(None, on)
}

/// 按实例开关 UI action/event trace。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_set_action_trace_enabled_for(instance_id: &str, on: bool) -> Result<(), JsValue> {
    set_action_trace_enabled(Some(instance_id), on)
}

#[cfg(feature = "devtools")]
fn set_action_trace_enabled(instance_id: Option<&str>, on: bool) -> Result<(), JsValue> {
    let entry = selected_runtime(instance_id)?;
    let mut s = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_mut()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    tree.debug_set_trace_enabled(on);
    Ok(())
}

/// **开发者调试入口**：清空默认实例的 UI action/event trace。
///
/// 只清 trace，不改布局、焦点、脏区或 pending 命令。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_clear_action_trace() -> Result<(), JsValue> {
    clear_action_trace(None)
}

/// 按实例清空 UI action/event trace。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_clear_action_trace_for(instance_id: &str) -> Result<(), JsValue> {
    clear_action_trace(Some(instance_id))
}

#[cfg(feature = "devtools")]
fn clear_action_trace(instance_id: Option<&str>) -> Result<(), JsValue> {
    let entry = selected_runtime(instance_id)?;
    let mut s = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_mut()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    tree.debug_clear_trace();
    Ok(())
}

/// **开发者调试入口**：返回当前实例的统一诊断快照（JSON）。
///
/// 聚合实例信息、语义树摘要、渲染器 / 上传策略、原始输入计数、演示 Host
/// 事件探针、Fullscreen 状态，以及按需开启的最近一帧分阶段统计。`tree` 同时
/// 保留 Web 兼容字段和 `UiTree::debug_snapshot_json()` 的通用诊断字段。
/// 这是诊断 API，不承诺业务兼容性。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_snapshot() -> Result<String, JsValue> {
    debug_snapshot(None)
}

/// 按实例返回统一诊断快照。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_snapshot_for(instance_id: &str) -> Result<String, JsValue> {
    debug_snapshot(Some(instance_id))
}

#[cfg(feature = "devtools")]
fn debug_snapshot(instance_id: Option<&str>) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    Ok(debug_snapshot_json(&entry)?.dump())
}

#[cfg(feature = "devtools")]
fn debug_snapshot_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    let instance = instance_summary_json(entry)?;
    let tree = tree_summary_json(entry)?;
    let renderer = renderer_probe_json(entry)?;
    let fullscreen = fullscreen_probe_json(entry)?;
    let host_events = event_probe_json(entry)?;
    let debug = {
        let s = entry
            .state
            .try_borrow()
            .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
        s.debug
            .to_json()
            .set("ticks", s.tick_count)
            .set("tickPeriodMs", s.last_tick_period_ms)
            .set("tickElapsedMs", s.tick_elapsed_ms)
    };
    Ok(Json::obj()
        .set("schemaVersion", y901_runtime::DEBUG_SNAPSHOT_SCHEMA_VERSION)
        .set("instance", instance)
        .set("tree", tree)
        .set("renderer", renderer)
        .set("fullscreen", fullscreen)
        .set("hostEvents", host_events)
        .set("debug", debug)
        .set("runtimes", runtimes_json()))
}

/// **开发者调试入口**：返回默认实例的脱敏诊断包。
///
/// 与原生 `DebugProbe::bundle_json` 使用同一 allowlist 和根字段；不包含
/// 文本 / IME / 剪贴板 / 文件路径 / action 参数。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_bundle() -> Result<String, JsValue> {
    debug_bundle(None)
}

/// 按实例返回脱敏诊断包。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_bundle_for(instance_id: &str) -> Result<String, JsValue> {
    debug_bundle(Some(instance_id))
}

#[cfg(feature = "devtools")]
fn debug_bundle(instance_id: Option<&str>) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    let snapshot = debug_snapshot_json(&entry)?;
    let dpi_scale = snapshot
        .get("renderer")
        .and_then(|renderer| renderer.get("dpr"))
        .and_then(Json::as_f64)
        .unwrap_or(1.0) as f32;
    let meta = y901_runtime::diagnostic::DiagnosticMeta {
        app_version: env!("CARGO_PKG_VERSION"),
        os: "web",
        arch: "wasm32",
        dpi_scale,
        inspector_open: false,
        input_text_recorded: false,
    };
    Ok(crate::web_debug::diagnostic_bundle_json(&snapshot, meta).dump())
}

#[cfg(feature = "devtools")]
fn instance_summary_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    let s = entry
        .state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    #[cfg(feature = "a11y")]
    let aria_enabled = s.aria.is_some();
    #[cfg(not(feature = "a11y"))]
    let aria_enabled = false;
    Ok(Json::obj()
        .set("runtimeId", entry.id.clone())
        .set("canvasId", entry.canvas_id.clone())
        .set("instanceId", s.instance_id.clone())
        .set("imeId", s.ime_id.clone())
        .set("treeInstalled", s.tree.is_some())
        .set("hostInstalled", s.host.is_some())
        .set("ariaEnabled", aria_enabled))
}

#[cfg(feature = "devtools")]
fn tree_summary_json(entry: &RuntimeEntry) -> Result<Json, JsValue> {
    let s = entry
        .state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_ref()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    Ok(crate::web_debug::tree_summary_with_compat(tree))
}

/// **开发者调试入口**：列出当前页面已注册的 runtime。
///
/// 只返回稳定的 id / canvas 映射，便于调试页切换实例；不读取 UI 树，
/// 因此不会与正在执行的帧争用 `RefCell`。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_runtimes() -> String {
    runtimes_json().dump()
}

/// **开发者调试入口**：清空默认实例的旧宿主事件 / 命令轨迹。
///
/// 只清 `hostEvents.trace`，不触碰 UI action trace、累计计数、最近命令或语义树。
/// 用于复现问题时划一条新的旧宿主轨迹时间线。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_clear_trace() -> Result<(), JsValue> {
    clear_debug_trace(None)
}

/// 按实例清空最近事件 / 命令轨迹。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_debug_clear_trace_for(instance_id: &str) -> Result<(), JsValue> {
    clear_debug_trace(Some(instance_id))
}

#[cfg(feature = "devtools")]
fn clear_debug_trace(instance_id: Option<&str>) -> Result<(), JsValue> {
    let entry = selected_runtime(instance_id)?;
    let mut probe = entry
        .probe
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 事件探针被重入借用"))?;
    probe.clear_trace();
    Ok(())
}

#[cfg(feature = "devtools")]
fn runtimes_json() -> Json {
    RUNTIMES.with(|slot| {
        Json::Arr(
            slot.borrow()
                .iter()
                .map(|entry| {
                    Json::obj()
                        .set("runtimeId", entry.id.clone())
                        .set("canvasId", entry.canvas_id.clone())
                })
                .collect(),
        )
    })
}

/// **验收用探针**：读取指定 `TextInput` 的正文、IME 预编辑串与焦点状态。
///
/// 语义树只导出已提交的 `value`，看不到组字中的 `preedit`。真实 IME e2e 必须
/// 同时证明两件事：组字时正文不变、预编辑串出现在控件里；提交后正文更新、
/// 预编辑串清空。这个函数只读，不派发事件，也不修改控件。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_text_input_probe(id: &str) -> Result<String, JsValue> {
    text_input_probe(None, id)
}

/// 按实例读取 `TextInput` 的正文、预编辑串和焦点状态。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_text_input_probe_for(instance_id: &str, id: &str) -> Result<String, JsValue> {
    text_input_probe(Some(instance_id), id)
}

/// **验收用探针**：读取指定 `TextArea` 的正文、预编辑串与焦点状态。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_text_area_probe(id: &str) -> Result<String, JsValue> {
    text_area_probe(None, id)
}

/// 按实例读取 `TextArea` 的正文、预编辑串和焦点状态。
#[cfg(feature = "devtools")]
#[wasm_bindgen]
pub fn y901_text_area_probe_for(instance_id: &str, id: &str) -> Result<String, JsValue> {
    text_area_probe(Some(instance_id), id)
}

#[cfg(feature = "devtools")]
fn text_input_probe(instance_id: Option<&str>, id: &str) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    let mut s = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_mut()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    let input = tree
        .node_as_mut::<y901_widgets::TextInput>(id)
        .ok_or_else(|| JsValue::from_str("Y901: 找不到指定 TextInput"))?;
    Ok(Json::obj()
        .set("id", id)
        .set("text", input.text())
        .set("preedit", input.preedit())
        .set("cursor", input.buffer().cursor())
        .set("anchor", input.buffer().anchor())
        .set("len", input.buffer().len_bytes())
        .set("focused", input.is_focused())
        .dump())
}

#[cfg(feature = "devtools")]
fn text_area_probe(instance_id: Option<&str>, id: &str) -> Result<String, JsValue> {
    let entry = selected_runtime(instance_id)?;
    let mut s = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_mut()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    let area = tree
        .node_as_mut::<y901_widgets::TextArea>(id)
        .ok_or_else(|| JsValue::from_str("Y901: 找不到指定 TextArea"))?;
    Ok(Json::obj()
        .set("id", id)
        .set("text", area.text())
        .set("preedit", area.preedit())
        .set("cursor", area.buffer().cursor())
        .set("anchor", area.buffer().anchor())
        .set("len", area.buffer().len_bytes())
        .set("focused", area.is_focused())
        .dump())
}

/// 字体就绪回调：**JS 侧 `fetch` 完成后把字节交过来**。
///
/// 为何这么分工：`fetch` 是 Promise，而 `wasm-bindgen-futures` 与本仓 `wasm-bindgen`
/// 版本不配对（`JsFuture::from(JsValue)` 不满足 trait bound）。把异步留在
/// JS（浏览器最擅长的地方），Rust 只同步接字节，**零异步依赖**。
/// **拆除指定 runtime**。
///
/// 只取消该实例的 rAF、DOM 监听器、IME 元素和 ARIA 容器；其他 canvas 继续运行。
/// 返回 `false` = 指定实例不存在。
///
/// 若调用发生在该实例的帧 / 调试借用期间，会先打标并排一次 microtask，
/// 等当前调用栈结束后再拆除；返回值仍表示销毁请求已被接受。
#[wasm_bindgen]
pub fn y901_dispose_instance(instance_id: &str) -> bool {
    let Some(entry) = find_runtime(instance_id) else {
        return false;
    };
    entry.dispose_requested.set(true);
    drain_or_defer_disposals();
    true
}

/// **拆除当前页面的全部 runtime**（热重启 / 测试重载前调用）。
///
/// 做三件事：取消每个实例排队的 rAF、卸掉其 DOM 监听器 / 隐藏 input / ARIA 容器，
/// 清空运行时注册表。全部拆除后才重置浏览器全局剪贴板缓存，避免误伤仍存活的实例。
///
/// 与 [`y901_dispose_instance`] 一样，帧内调用会延迟到当前调用栈结束后完成。
#[wasm_bindgen]
pub fn y901_dispose() {
    let any = RUNTIMES.with(|slot| {
        let runtimes = slot.borrow();
        for entry in runtimes.iter() {
            entry.dispose_requested.set(true);
        }
        !runtimes.is_empty()
    });
    if any {
        drain_or_defer_disposals();
    } else {
        y901_backend_web::web_clipboard::reset();
    }
}

/// WASM 引擎使用的**逻辑**字号；构建引擎前必须乘当前 DPR。
///
/// 早期这里直接把 16 当物理像素用，HiDPI 屏上字体加载后字号只有一半；
/// 现在统一走 `wasm_font_size_and_cell`，与 backend-web 的 DPR 重建口径一致。
const WASM_FONT_SIZE_PX: f32 = 16.0;

/// 按当前设备像素比换算引擎物理字号与默认 cell。
fn wasm_font_size_and_cell(dpr: f32) -> (f32, Size) {
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let physical = (WASM_FONT_SIZE_PX * dpr).max(1.0);
    let (w, h) = y901_render::cell_metrics_for(physical);
    (physical, Size::new(w, h))
}

fn font_js_error(error: impl std::fmt::Display) -> JsValue {
    let message = format!("Y901: {error}");
    console_error(&format!("[y901] {message}"));
    JsValue::from_str(&message)
}

fn parse_font_style(value: u8) -> Result<FontStyle, JsValue> {
    match value {
        0 => Ok(FontStyle::Normal),
        1 => Ok(FontStyle::Italic),
        2 => Ok(FontStyle::Oblique),
        other => Err(font_js_error(format!(
            "无效字体样式 {other}（0=Normal, 1=Italic, 2=Oblique）"
        ))),
    }
}

fn parse_font_role(value: u8) -> Result<FontRole, JsValue> {
    match value {
        0 => Ok(FontRole::Primary),
        1 => Ok(FontRole::Fallback),
        other => Err(font_js_error(format!(
            "无效字体角色 {other}（0=Primary, 1=Fallback）"
        ))),
    }
}

fn parse_font_weight(value: u16) -> Result<FontWeight, JsValue> {
    FontWeight::new(value).ok_or_else(|| font_js_error(format!("无效字重 {value}（1..=1000）")))
}

fn validate_font_family(family: &str) -> Result<FontFamily, JsValue> {
    if family.trim().is_empty() {
        return Err(font_js_error("字体族名不能为空"));
    }
    Ok(FontFamily::new(family))
}

const MAX_FONT_VARIATION_AXES: usize = 63;

/// 把 JS 边界的并行数组解析为 [`VariationKey`]。
///
/// tag 使用四字节大端整数（例如 `"wght"` = `0x77676874`），与 `values`
/// 一一对应。数组长度不一致、超过上限、tag 重复或值非有限都在边界 fail closed；
/// 轴是否存在及其范围仍由 `FaceSlot` 读取实际 `fvar` 后验证。
fn parse_font_variation(tags: &[u32], values: &[f32]) -> Result<VariationKey, JsValue> {
    if tags.len() != values.len() {
        return Err(font_js_error(format!(
            "variation tag 数量 {} 与 value 数量 {} 不一致",
            tags.len(),
            values.len()
        )));
    }
    if tags.len() > MAX_FONT_VARIATION_AXES {
        return Err(font_js_error(format!(
            "variation 轴数量 {} 超过上限 {MAX_FONT_VARIATION_AXES}",
            tags.len()
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut axes = Vec::with_capacity(tags.len());
    for (&tag, &value) in tags.iter().zip(values) {
        if !value.is_finite() {
            return Err(font_js_error(format!(
                "variation 轴 0x{tag:08X} 的值不是有限数"
            )));
        }
        if !seen.insert(tag) {
            return Err(font_js_error(format!("variation 轴 0x{tag:08X} 重复")));
        }
        axes.push((tag.to_be_bytes(), value));
    }
    Ok(VariationKey::new(axes))
}

/// 把注册表当前状态同步到后端；仅在上下文 revision 实际变化时重排并整窗失效。
///
/// 返回 `true` 表示字体环境实际变化并已完成重排。
fn apply_font_registry(entry: &RuntimeEntry) -> Result<bool, JsValue> {
    let mut state = entry
        .state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let mut fonts = entry
        .fonts
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 字体注册表被重入借用"))?;
    let before = state.soft.font_context().revision();
    let (size_px, cell) = wasm_font_size_and_cell(state.soft.dpi_scale());
    let after = fonts
        .sync_to(&mut state.soft, size_px, cell)
        .map_err(font_js_error)?;
    if after == before {
        return Ok(false);
    }
    let cell = state.soft.cell_size();
    console_log(&format!(
        "[y901] font metrics: cell_w={}, cell_h={} (revision {})",
        cell.w,
        cell.h,
        after.get()
    ));
    let WasmState {
        canvas, soft, tree, ..
    } = &mut *state;
    if let Some(tree) = tree.as_mut() {
        tree.clear_layout_cache();
        let (w, h) = (canvas.width(), canvas.height());
        tree.layout(Size::new(w as f32, h as f32), soft);
        tree.invalidate_all();
    }
    Ok(true)
}

fn install_primary(
    entry: &RuntimeEntry,
    bytes: Vec<u8>,
    face_index: Option<u32>,
) -> Result<(), JsValue> {
    let changed = entry
        .fonts
        .borrow_mut()
        .set_primary(bytes, face_index)
        .map_err(font_js_error)?;
    if changed {
        apply_font_registry(entry)?;
    }
    Ok(())
}

fn install_fallback(
    entry: &RuntimeEntry,
    bytes: Vec<u8>,
    face_index: Option<u32>,
) -> Result<(), JsValue> {
    let bytes_len = bytes.len();
    let changed = entry
        .fonts
        .borrow_mut()
        .add_fallback(bytes, face_index)
        .map_err(font_js_error)?;
    if !changed {
        console_log(&format!(
            "[y901] 回退字体已在链中（{bytes_len} 字节，face={}）；忽略重复加载",
            face_index.unwrap_or(0)
        ));
        return Ok(());
    }
    if !apply_font_registry(entry)? {
        console_log(&format!(
            "[y901] 回退字体已缓存（{bytes_len} 字节，face={}）；等待主字体加载",
            face_index.unwrap_or(0)
        ));
    }
    Ok(())
}

fn register_font_in(
    entry: &RuntimeEntry,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    bytes: Vec<u8>,
) -> Result<u32, JsValue> {
    let family = validate_font_family(family)?;
    let spec = FontRegistrationSpec {
        family,
        weight: parse_font_weight(weight)?,
        style: parse_font_style(style)?,
        role: parse_font_role(role)?,
        face_index,
    };
    let id = entry
        .fonts
        .borrow_mut()
        .register(spec, bytes)
        .map_err(font_js_error)?;
    apply_font_registry(entry)?;
    Ok(id.get())
}

#[allow(clippy::too_many_arguments)]
fn register_font_with_variation_in(
    entry: &RuntimeEntry,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    variation_tags: &[u32],
    variation_values: &[f32],
    bytes: Vec<u8>,
) -> Result<u32, JsValue> {
    let family = validate_font_family(family)?;
    let variation = parse_font_variation(variation_tags, variation_values)?;
    let spec = FontRegistrationSpec {
        family,
        weight: parse_font_weight(weight)?,
        style: parse_font_style(style)?,
        role: parse_font_role(role)?,
        face_index,
    };
    let id = entry
        .fonts
        .borrow_mut()
        .register_with_variation(spec, bytes, variation)
        .map_err(font_js_error)?;
    apply_font_registry(entry)?;
    Ok(id.get())
}

#[allow(clippy::too_many_arguments)]
fn replace_font_in(
    entry: &RuntimeEntry,
    registration_id: u32,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    bytes: Vec<u8>,
) -> Result<(), JsValue> {
    let id = FontRegistrationId::from_raw(registration_id)
        .ok_or_else(|| font_js_error("注册句柄 0 无效"))?;
    let family = validate_font_family(family)?;
    let spec = FontRegistrationSpec {
        family,
        weight: parse_font_weight(weight)?,
        style: parse_font_style(style)?,
        role: parse_font_role(role)?,
        face_index,
    };
    let changed = entry
        .fonts
        .borrow_mut()
        .replace(id, spec, bytes)
        .map_err(font_js_error)?;
    if changed {
        apply_font_registry(entry)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn replace_font_with_variation_in(
    entry: &RuntimeEntry,
    registration_id: u32,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    variation_tags: &[u32],
    variation_values: &[f32],
    bytes: Vec<u8>,
) -> Result<(), JsValue> {
    let id = FontRegistrationId::from_raw(registration_id)
        .ok_or_else(|| font_js_error("注册句柄 0 无效"))?;
    let family = validate_font_family(family)?;
    let variation = parse_font_variation(variation_tags, variation_values)?;
    let spec = FontRegistrationSpec {
        family,
        weight: parse_font_weight(weight)?,
        style: parse_font_style(style)?,
        role: parse_font_role(role)?,
        face_index,
    };
    let changed = entry
        .fonts
        .borrow_mut()
        .replace_with_variation(id, spec, bytes, variation)
        .map_err(font_js_error)?;
    if changed {
        apply_font_registry(entry)?;
    }
    Ok(())
}

fn unregister_font_in(entry: &RuntimeEntry, registration_id: u32) -> Result<(), JsValue> {
    let id = FontRegistrationId::from_raw(registration_id)
        .ok_or_else(|| font_js_error("注册句柄 0 无效"))?;
    let changed = entry
        .fonts
        .borrow_mut()
        .unregister(id)
        .map_err(font_js_error)?;
    if changed {
        apply_font_registry(entry)?;
    }
    Ok(())
}

fn clear_fonts_in(entry: &RuntimeEntry) -> Result<(), JsValue> {
    let changed = entry.fonts.borrow_mut().clear();
    if changed {
        apply_font_registry(entry)?;
    }
    Ok(())
}

/// 真字体就绪回调（旧单实例入口；作用于默认实例，face 0）。
#[wasm_bindgen]
pub fn y901_font_loaded(bytes: Vec<u8>) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    install_primary(&entry, bytes, None)
}

/// 按实例安装真字体（face 0）。多 canvas 页面应分别调用，避免只更新其中一个。
#[wasm_bindgen]
pub fn y901_font_loaded_for(instance_id: &str, bytes: Vec<u8>) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    install_primary(&entry, bytes, None)
}

/// 默认实例安装主字体，并显式指定 TTC/OTC collection face index。
#[wasm_bindgen]
pub fn y901_font_loaded_with_face(bytes: Vec<u8>, face_index: Option<u32>) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    install_primary(&entry, bytes, face_index)
}

/// 按实例安装主字体，并显式指定可选 collection face index。
#[wasm_bindgen]
pub fn y901_font_loaded_with_face_for(
    instance_id: &str,
    bytes: Vec<u8>,
    face_index: Option<u32>,
) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    install_primary(&entry, bytes, face_index)
}

/// 字体回退就绪回调（默认实例，face 0）。
///
/// 回退字体允许先于主字体加载；尚无主字体时先缓存，待主字体到达后统一提交。
#[wasm_bindgen]
pub fn y901_font_fallback_loaded(bytes: Vec<u8>) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    install_fallback(&entry, bytes, None)
}

/// 按实例安装回退字体（face 0）。
#[wasm_bindgen]
pub fn y901_font_fallback_loaded_for(instance_id: &str, bytes: Vec<u8>) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    install_fallback(&entry, bytes, None)
}

/// 默认实例安装回退字体，并显式指定可选 collection face index。
#[wasm_bindgen]
pub fn y901_font_fallback_loaded_with_face(
    bytes: Vec<u8>,
    face_index: Option<u32>,
) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    install_fallback(&entry, bytes, face_index)
}

/// 按实例安装回退字体，并显式指定可选 collection face index。
#[wasm_bindgen]
pub fn y901_font_fallback_loaded_with_face_for(
    instance_id: &str,
    bytes: Vec<u8>,
    face_index: Option<u32>,
) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    install_fallback(&entry, bytes, face_index)
}

/// 在默认实例显式注册一个字体 face，返回非零注册句柄。
///
/// `style`: 0=Normal / 1=Italic / 2=Oblique；`role`: 0=Primary / 1=Fallback。
#[wasm_bindgen]
pub fn y901_font_register(
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    bytes: Vec<u8>,
) -> Result<u32, JsValue> {
    let entry = primary_runtime()?;
    register_font_in(&entry, family, weight, style, role, face_index, bytes)
}

/// 按实例显式注册一个字体 face，返回非零注册句柄。
#[wasm_bindgen]
pub fn y901_font_register_for(
    instance_id: &str,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    bytes: Vec<u8>,
) -> Result<u32, JsValue> {
    let entry = runtime_by_id(instance_id)?;
    register_font_in(&entry, family, weight, style, role, face_index, bytes)
}

/// 在默认实例显式注册带 OpenType variation 的字体实例，返回非零注册句柄。
///
/// `variation_tags` 与 `variation_values` 是等长并行数组；tag 为四字节大端整数
/// （`"wght"` = `0x77676874`）。空数组等价于 `y901_font_register`。
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn y901_font_register_with_variation(
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    variation_tags: Vec<u32>,
    variation_values: Vec<f32>,
    bytes: Vec<u8>,
) -> Result<u32, JsValue> {
    let entry = primary_runtime()?;
    register_font_with_variation_in(
        &entry,
        family,
        weight,
        style,
        role,
        face_index,
        &variation_tags,
        &variation_values,
        bytes,
    )
}

/// 按实例显式注册带 OpenType variation 的字体实例，返回非零注册句柄。
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn y901_font_register_with_variation_for(
    instance_id: &str,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    variation_tags: Vec<u32>,
    variation_values: Vec<f32>,
    bytes: Vec<u8>,
) -> Result<u32, JsValue> {
    let entry = runtime_by_id(instance_id)?;
    register_font_with_variation_in(
        &entry,
        family,
        weight,
        style,
        role,
        face_index,
        &variation_tags,
        &variation_values,
        bytes,
    )
}

/// 替换默认实例的一个已注册 face（相同字节复用资源身份）。
#[wasm_bindgen]
pub fn y901_font_replace(
    registration_id: u32,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    bytes: Vec<u8>,
) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    replace_font_in(
        &entry,
        registration_id,
        family,
        weight,
        style,
        role,
        face_index,
        bytes,
    )
}

/// 按实例替换一个已注册 face。
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn y901_font_replace_for(
    instance_id: &str,
    registration_id: u32,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    bytes: Vec<u8>,
) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    replace_font_in(
        &entry,
        registration_id,
        family,
        weight,
        style,
        role,
        face_index,
        bytes,
    )
}

/// 替换默认实例的一个已注册字体实例（含 variation；仅轴值变化也复用资源）。
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn y901_font_replace_with_variation(
    registration_id: u32,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    variation_tags: Vec<u32>,
    variation_values: Vec<f32>,
    bytes: Vec<u8>,
) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    replace_font_with_variation_in(
        &entry,
        registration_id,
        family,
        weight,
        style,
        role,
        face_index,
        &variation_tags,
        &variation_values,
        bytes,
    )
}

/// 按实例替换一个已注册字体实例（含 variation；仅轴值变化也复用资源）。
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn y901_font_replace_with_variation_for(
    instance_id: &str,
    registration_id: u32,
    family: &str,
    weight: u16,
    style: u8,
    role: u8,
    face_index: Option<u32>,
    variation_tags: Vec<u32>,
    variation_values: Vec<f32>,
    bytes: Vec<u8>,
) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    replace_font_with_variation_in(
        &entry,
        registration_id,
        family,
        weight,
        style,
        role,
        face_index,
        &variation_tags,
        &variation_values,
        bytes,
    )
}

/// 注销默认实例的一个注册 face；句柄不存在时无操作。
#[wasm_bindgen]
pub fn y901_font_unregister(registration_id: u32) -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    unregister_font_in(&entry, registration_id)
}

/// 按实例注销一个注册 face；句柄不存在时无操作。
#[wasm_bindgen]
pub fn y901_font_unregister_for(instance_id: &str, registration_id: u32) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    unregister_font_in(&entry, registration_id)
}

/// 清空默认实例的全部显式字体注册；回到不可见占位字形。
#[wasm_bindgen]
pub fn y901_font_clear() -> Result<(), JsValue> {
    let entry = primary_runtime()?;
    clear_fonts_in(&entry)
}

/// 按实例清空全部显式字体注册；回到不可见占位字形。
#[wasm_bindgen]
pub fn y901_font_clear_for(instance_id: &str) -> Result<(), JsValue> {
    let entry = runtime_by_id(instance_id)?;
    clear_fonts_in(&entry)
}
