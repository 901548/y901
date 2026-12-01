//! wasm 入口：`y901_start()`（仅 wasm32 编译）。
//!
//! **为何在 `y901-shell` 而非 `y901-backend-web`**：shell 已按 wasm32 条件依赖 backend-web，
//! 反向依赖会构成循环，Cargo 直接拒绝。

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use y901_backend_web::bindings::HtmlCanvasElement;
use y901_backend_web::WasmRuntime;
use y901_backend_web::WasmState;
use y901_render::font_engine::MyFontEngine;
use y901_runtime::Host;
use y901_ui::{Command, DroppedFile, EventResult, Size, UiEvent};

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
}

thread_local! {
    /// 当前页面的分享状态。
    ///
    /// 为何 `thread_local!` 而不是 `static Mutex`：wasm 单线程，`Rc` 不是 `Send`；
    /// `thread_local!` 既能存 `Rc`，也不需要锁。
    /// 局限：**一个页面一个实例**，与 `www/index.html` 的单 canvas 约定一致。
    static STATE: RefCell<Option<Rc<RefCell<WasmState>>>> = const { RefCell::new(None) };

    /// 浏览器验收用的事件探针状态。
    ///
    /// 只记录已经经过 `Host::event` 的**框架事件**，用来证明 DOM 事件 →
    /// `RawEvent` → `UiEvent` → Host 的整条链路，而不是只观察 DOM。
    static EVENT_PROBE: RefCell<EventProbeState> = const { RefCell::new(EventProbeState::new()) };
}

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
    last_files: Vec<DroppedFile>,
}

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
            last_files: Vec::new(),
        }
    }

    fn record(&mut self, ev: &UiEvent) {
        match ev {
            UiEvent::Key { key, .. } => {
                self.key_down += 1;
                self.last_key = Some(format!("{key:?}"));
            }
            UiEvent::KeyRepeat { key, .. } => {
                self.key_repeat += 1;
                self.last_key = Some(format!("{key:?}"));
            }
            UiEvent::KeyUp { key, .. } => {
                self.key_up += 1;
                self.last_key = Some(format!("{key:?}"));
            }
            UiEvent::MouseDown { .. } => self.mouse_down += 1,
            UiEvent::MouseUp { .. } => self.mouse_up += 1,
            UiEvent::MouseMove { .. } => self.mouse_move += 1,
            UiEvent::Wheel { delta, .. } => {
                self.wheel += 1;
                self.last_wheel_delta = *delta;
            }
            UiEvent::FileDrop { files, .. } => {
                self.drop_count += 1;
                self.last_files = files.clone();
            }
            _ => {}
        }
    }

    fn record_command(&mut self, name: &str) {
        self.command_count += 1;
        self.last_command = Some(name.to_string());
    }
}

/// 最小 host：只把命令吃掉，不做事（S1-b 只验证管线）。
struct MinimalHost;

impl Host for MinimalHost {
    fn idle(&mut self, _tree: &mut y901_ui::UiTree) {}

    fn command(&mut self, tree: &mut y901_ui::UiTree, cmd: Command) -> bool {
        // **让命令可见**：之前这里无条件 `false`，点“保存”什么都不会发生，
        // 也看不出到底有没有命令到达。现在先打印，再按名字回应。
        let name = match &cmd {
            Command::App { name, .. } => name.as_str(),
            Command::Node { action, .. } => action.as_str(),
        };
        console_log(&format!("[y901] command: {name} ({cmd:?})"));
        EVENT_PROBE.with(|slot| slot.borrow_mut().record_command(name));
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
        match name {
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
        EVENT_PROBE.with(|slot| slot.borrow_mut().record(ev));

        // 演示页把文件拖放结果写到状态行，浏览器 e2e 通过语义树回读。
        // 返回 `Ignored` 让事件继续按命中目标路由：这里只展示，不抢业务处理权。
        if let UiEvent::FileDrop { paths, files, .. } = ev {
            let summary = if !files.is_empty() {
                files
                    .iter()
                    .take(3)
                    .map(|f| format!("{} ({} B, {})", f.name, f.size, f.mime))
                    .collect::<Vec<_>>()
                    .join("，")
            } else {
                paths
                    .iter()
                    .take(3)
                    .map(|p| {
                        p.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect::<Vec<_>>()
                    .join("，")
            };
            let count = files.len().max(paths.len());
            if let Some(status) = tree.node_as_mut::<y901_widgets::TextLabel>("status") {
                status.set_text(format!("拖入 {count} 个文件：{summary}"));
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
    start_with(Box::new(|| crate::build_demo_page()))
}

/// **无障碍验收专用入口**：与 `y901_start` 相同，但密码输入框是真正的密码模式。
///
/// `www/a11y.html` 用它验证敏感值不会进入隐藏 ARIA 镜像或 IME 焦点代理。
/// 普通页面仍走 `y901_start`，因此整页像素基线不受影响。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_a11y() -> Result<(), JsValue> {
    start_with(Box::new(|| crate::demo::build_a11y_demo_page()))
}

/// **复合集合控件验收入口**：TreeView + ListView 的真实浏览器键盘导航页面。
///
/// `www/collections.html` 用它验证 Tab、方向键、Home/End、ARIA 镜像活动项与
/// 焦点代理播报同步；普通演示页与像素基线不受影响。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_collections() -> Result<(), JsValue> {
    start_with(Box::new(|| crate::demo::build_collections_demo_page()))
}

/// **Tabs 验收入口**：真实浏览器里的标签栏键盘与无障碍活动页签。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_tabs() -> Result<(), JsValue> {
    start_with(Box::new(|| crate::demo::build_tabs_demo_page()))
}

/// **组合控件验收入口**：ComboBox 下拉列表与 MenuBar 菜单。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_composites() -> Result<(), JsValue> {
    start_with(Box::new(|| crate::demo::build_composites_demo_page()))
}

/// **浮层验收入口**：ContextMenu 与模态 Dialog 的真实浏览器键盘路径。
#[cfg(feature = "a11y")]
#[wasm_bindgen]
pub fn y901_start_overlays() -> Result<(), JsValue> {
    start_with(Box::new(|| crate::demo::build_overlays_demo_page()))
}

fn start_with(build: Box<dyn FnOnce() -> y901_ui::UiTree>) -> Result<(), JsValue> {
    set_panic_hook();
    EVENT_PROBE.with(|slot| *slot.borrow_mut() = EventProbeState::new());

    let window = y901_backend_web::bindings::global_window()
        .ok_or_else(|| JsValue::from_str("Y901: 没有 window（不在浏览器里？）"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("Y901: 没有 document"))?;
    let canvas = document
        .get_element_by_id("y901-canvas")
        .ok_or_else(|| JsValue::from_str("Y901: 页面需要 <canvas id=\"y901-canvas\">"))?
        .unchecked_into::<HtmlCanvasElement>();

    let mut runtime =
        WasmRuntime::new(canvas).map_err(|e| JsValue::from_str(&format!("Y901: {e}")))?;
    // 先存下分享状态，供 `y901_font_loaded` 等入口使用。
    let state = Rc::clone(&runtime.state);
    STATE.with(|slot| *slot.borrow_mut() = Some(state));

    let host = Box::new(MinimalHost);
    runtime
        .run(host, build)
        .map_err(|e| JsValue::from_str(&format!("Y901: {e}")))
}

/// **验收用探针**：返回浏览器剪贴板缓存里的文本（`None` = 还没有内容）。
///
/// 为什么需要它：浏览器剪贴板只能通过 DOM `paste` 事件同步读到，自动化测试没法
/// "真的按 Ctrl+V"。有了这个探针，页面可以合成一个 `paste` 事件再回读缓存，
/// 从而在**无头浏览器**里验证整条链路（见 `scripts/web-smoke.ps1` 的 CLIP 断言）。
///
/// 不是给业务用的 API：业务应当走 `y901_shell::system_clipboard()`（同一份缓存）。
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
#[wasm_bindgen]
pub fn y901_tree_probe() -> Result<String, JsValue> {
    let state = STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("Y901: y901_start 尚未调用"))?;
    let s = state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let tree = s
        .tree
        .as_ref()
        .ok_or_else(|| JsValue::from_str("Y901: UI 树尚未安装"))?;
    Ok(tree.snapshot_json().dump())
}

/// **验收用探针**：返回当前上屏后端与最近一次上传策略。
///
/// 为什么需要它：WebGL2 是可选路径，且可能因驱动、无头启动参数或浏览器策略
/// 悄悄回退到 2D。只看截图像素无法区分"WebGL2 正常"与"回退后 2D 仍然正确"，
/// 所以真实浏览器验收必须直接读这个探针。
///
/// `renderer` 只会是 `webgl2` / `2d` / `none`；`lastPlan` 是 `skip` / `full` /
/// `rects:N`。启用 `webgl` feature 时额外返回 `webglError`（空串 = 初始化成功）。
#[wasm_bindgen]
pub fn y901_renderer_probe() -> Result<String, JsValue> {
    use y901_backend_web::present::UploadPlan;
    use y901_ui::Json;

    let state = STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("Y901: y901_start 尚未调用"))?;
    let s = state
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
        .set("canvasWidth", s.canvas.width())
        .set("canvasHeight", s.canvas.height())
        .set("dpr", s.dpr.get() as f64)
        .set("webglFeature", cfg!(feature = "webgl"));
    #[cfg(feature = "webgl")]
    {
        probe = probe.set("webglError", s.present.webgl_error().unwrap_or(""));
    }
    Ok(probe.dump())
}

/// **验收/宿主入口**：请求进入或退出 Y901 canvas 的浏览器全屏。
///
/// 浏览器要求 `requestFullscreen()` 在用户手势的有效期内调用；无手势时
/// 返回明确的 `Err`，不会像旧版默认空实现那样假装成功。异步拒绝原因可
/// 通过 [`y901_fullscreen_probe`] 读取。
#[wasm_bindgen]
pub fn y901_set_fullscreen(on: bool) -> Result<(), JsValue> {
    let state = STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("Y901: y901_start 尚未调用"))?;
    let s = state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    s.set_fullscreen(on)
        .map_err(|error| JsValue::from_str(&error))
}

/// **验收用探针**：读取 Fullscreen API 的支持、当前状态与最近异步错误。
#[wasm_bindgen]
pub fn y901_fullscreen_probe() -> Result<String, JsValue> {
    use y901_ui::Json;

    let state = STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("Y901: y901_start 尚未调用"))?;
    let s = state
        .try_borrow()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;
    let status = s.fullscreen_status();
    Ok(Json::obj()
        .set("supported", status.supported)
        .set("active", status.active)
        .set("error", status.error.unwrap_or_default())
        .dump())
}

/// **验收用探针**：返回经 Host 处理的键盘/指针/拖放事件摘要。
///
/// 只读，不派发事件。用于证明浏览器 `keydown(repeat)` / `keyup` /
/// `pointerdown/move/up` / `drop` 确实穿过 `RawEvent` 与 `UiEvent`，
/// 而不是仅停留在 DOM 监听器里。
#[wasm_bindgen]
pub fn y901_event_probe() -> Result<String, JsValue> {
    use y901_ui::Json;

    let (focus, focus_order_len) = STATE.with(|slot| {
        let Some(state) = slot.borrow().clone() else {
            return (String::new(), 0);
        };
        let Ok(state) = state.try_borrow() else {
            return (String::new(), 0);
        };
        let Some(tree) = state.tree.as_ref() else {
            return (String::new(), 0);
        };
        (
            tree.focus().unwrap_or_default().to_string(),
            tree.focus_order_len(),
        )
    });

    EVENT_PROBE.with(|slot| {
        let p = slot.borrow();
        let files = p
            .last_files
            .iter()
            .map(|f| {
                Json::obj()
                    .set("name", f.name.clone())
                    .set("size", f.size)
                    .set("mime", f.mime.clone())
            })
            .collect::<Vec<_>>();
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
            .set("files", files)
            .dump())
    })
}

/// **验收用探针**：读取指定 `TextInput` 的正文、IME 预编辑串与焦点状态。
///
/// 语义树只导出已提交的 `value`，看不到组字中的 `preedit`。真实 IME e2e 必须
/// 同时证明两件事：组字时正文不变、预编辑串出现在控件里；提交后正文更新、
/// 预编辑串清空。这个函数只读，不派发事件，也不修改控件。
#[wasm_bindgen]
pub fn y901_text_input_probe(id: &str) -> Result<String, JsValue> {
    use y901_ui::Json;

    let state = STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("Y901: y901_start 尚未调用"))?;
    let mut s = state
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
        .set("focused", input.is_focused())
        .dump())
}

/// 字体就绪回调：**JS 侧 `fetch` 完成后把字节交过来**。
///
/// 为何这么分工：`fetch` 是 Promise，而 `wasm-bindgen-futures` 与本仓 `wasm-bindgen`
/// 版本不配对（`JsFuture::from(JsValue)` 不满足 trait bound）。把异步留在
/// JS（浏览器最擅长的地方），Rust 只同步接字节，**零异步依赖**。
/// **拆除当前页面的 runtime**（热重启 / 测试重载前调用）。
///
/// 做三件事：取消排队的 rAF、卸掉所有 DOM 监听器与隐藏 input、
/// 把全局 `STATE` 置回 `None`。之后可以安全地再调一次 `y901_start()`。
///
/// **不调它会怎样**：旧 runtime 的帧循环仍在跑，监听器也还挂着，
/// 两把帧循环会同时向同一个 canvas 推像素（并且每次重启都多一个隐藏 input）。
#[wasm_bindgen]
pub fn y901_dispose() {
    EVENT_PROBE.with(|slot| *slot.borrow_mut() = EventProbeState::new());
    let state = STATE.with(|s| s.borrow_mut().take());
    if let Some(rc) = state {
        if let Ok(mut st) = rc.try_borrow_mut() {
            st.dispose();
        }
    }
}

#[wasm_bindgen]
/// 真字体就绪回调（由页面的 `fetch` 完成后调用）。
pub fn y901_font_loaded(bytes: Vec<u8>) -> Result<(), JsValue> {
    // 与 `WasmFontEngine` 的格子保持一致：字号 16，cell 8x16。
    let cell = Size::new(8.0, 16.0);
    let bytes_len = bytes.len();
    let engine = match MyFontEngine::new(bytes, 16.0, cell) {
        Ok(e) => e,
        Err(e) => {
            console_error(&format!("[y901] 字体解析失败（{} 字节）：{}", bytes_len, e));
            return Err(JsValue::from_str(&format!("Y901: 字体解析失败: {e}")));
        }
    };

    let state = STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsValue::from_str("Y901: y901_start 尚未调用"))?;
    // 先把真字体的度量打出来（诊断用，之后可删）。
    let real_cell = Size::new(engine.cell_width(), engine.cell_height());
    console_log(&format!(
        "[y901] new font metrics: cell_w={}, cell_h={} (旧格子 {}x{})",
        real_cell.w, real_cell.h, cell.w, cell.h
    ));

    let mut s = state
        .try_borrow_mut()
        .map_err(|_| JsValue::from_str("Y901: 状态被重入借用"))?;

    // **用真字体的格子尺寸**，而不是沿用零字形时代的 8x16。
    {
        let WasmState {
            canvas, soft, tree, ..
        } = &mut *s;
        soft.set_font(Box::new(engine), real_cell);
        // **必须重排**：布局仍按旧行高算的话，字形会上溢出父容器并被削顶。
        if let Some(tree) = tree.as_mut() {
            // **关键**：字体度量变了但视口没变，`layout()` 不会失效缓存 → 必须手动清。
            tree.clear_layout_cache();
            let (w, h) = (canvas.width(), canvas.height());
            tree.layout(Size::new(w as f32, h as f32), soft);
            tree.invalidate_all();
        }
    }
    Ok(())
}
