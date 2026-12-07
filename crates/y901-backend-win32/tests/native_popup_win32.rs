#![cfg(windows)]

//! Win32 原生弹层表面的端到端验收。
//!
//! 默认测试只验证纯 CPU 局部表面；真实窗口测试需要 GDI/窗口环境，标记 `ignored`：
//! ```text
//! cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture
//! ```

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

#[cfg(feature = "a11y")]
use windows::Win32::Foundation::{HWND as UiaHwnd, RPC_E_CHANGED_MODE};
#[cfg(feature = "a11y")]
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
#[cfg(feature = "a11y")]
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, TreeScope_Descendants};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, ReleaseCapture, SetCapture,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetClientRect, GetDesktopWindow, GetForegroundWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, SendMessageW,
    GWL_EXSTYLE, GW_HWNDNEXT, GW_OWNER, MA_ACTIVATE, MA_NOACTIVATE, OBJID_CLIENT, WA_INACTIVE,
    WM_ACTIVATE, WM_ACTIVATEAPP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_GETOBJECT,
    WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use y901_backend_win32::soft::SoftBackend;
use y901_backend_win32::window::Window;
use y901_runtime::runtime::frame_step;
use y901_runtime::window::WindowBackend;
use y901_runtime::{Options, RawEvent};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Flex, MouseButton, PopupFocusOwner, PopupHosting,
    PopupPointerOwner, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, UiEvent, UiTree, Widget,
};
use y901_widgets::ComboBox;
#[cfg(feature = "a11y")]
use y901_widgets::Menu as WidgetMenu;

const W: u32 = 240;
const H: u32 = 180;

struct Root {
    rect: Rect,
}

impl Widget for Root {
    fn id(&self) -> &str {
        "root"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(W as f32, H as f32))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::BLACK);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label("Popup UIA test window")
    }
}

struct Menu {
    id: &'static str,
    rect: Rect,
    mouse_up: Rc<Cell<usize>>,
}

struct FocusableMenu {
    id: &'static str,
    rect: Rect,
}

#[derive(Default)]
struct PointerProbeStats {
    downs: Cell<usize>,
    moves: Cell<usize>,
    ups: Cell<usize>,
    lost: Cell<usize>,
    last: Cell<(f32, f32)>,
}

/// 真实窗口测试用的拖拽探针：按下时请求树内 capture，并记录每次事件。
struct DragProbe {
    id: &'static str,
    desired: Size,
    rect: Rect,
    stats: Rc<PointerProbeStats>,
    request_capture: bool,
    open: Rc<Cell<bool>>,
}

impl DragProbe {
    fn new(id: &'static str, desired: Size, stats: Rc<PointerProbeStats>) -> Self {
        Self {
            id,
            desired,
            rect: Rect::ZERO,
            stats,
            request_capture: true,
            open: Rc::new(Cell::new(true)),
        }
    }
}

impl Widget for DragProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(self.desired)
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn is_open(&self) -> bool {
        self.open.get()
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { pos, .. } => {
                self.stats.downs.set(self.stats.downs.get() + 1);
                self.stats.last.set((pos.x, pos.y));
                if self.request_capture {
                    ctx.set_pointer_capture(self.id);
                }
                EventResult::Handled
            }
            UiEvent::MouseMove { pos } => {
                self.stats.moves.set(self.stats.moves.get() + 1);
                self.stats.last.set((pos.x, pos.y));
                EventResult::Handled
            }
            UiEvent::MouseUp { pos, .. } => {
                self.stats.ups.set(self.stats.ups.get() + 1);
                self.stats.last.set((pos.x, pos.y));
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(34, 72, 108));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default().label(self.id)
    }

    fn pointer_capture_lost(&mut self) {
        self.stats.lost.set(self.stats.lost.get() + 1);
    }
}

/// 可聚焦的 IME 测试控件：收到组字事件时把候选点钉在自身左上角偏移处。
struct ImeField {
    id: &'static str,
    desired: Size,
    rect: Rect,
}

impl ImeField {
    const CANDIDATE_DX: f32 = 5.0;
    const CANDIDATE_DY: f32 = 9.0;

    fn candidate(&self) -> Pos {
        Pos::new(
            self.rect.x + Self::CANDIDATE_DX,
            self.rect.y + Self::CANDIDATE_DY,
        )
    }
}

impl Widget for ImeField {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(self.desired)
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn focusable(&self) -> bool {
        true
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Compose(_) = event {
            ctx.set_ime_candidate(self.candidate());
            EventResult::Redraw
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(30, 36, 44));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

impl Widget for FocusableMenu {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, 80.0))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::WHITE);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }

    fn focusable(&self) -> bool {
        true
    }
}

impl Widget for Menu {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, 80.0))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _c: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::MouseUp { .. }) {
            self.mouse_up.set(self.mouse_up.get() + 1);
            EventResult::Handled
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::WHITE);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct MinimalHost;

/// Win32 真实窗口、系统焦点和测试注入环境变量都是进程级全局状态。
///
/// 同一测试二进制内的窗口用例必须串行执行；测试 panic 后通过 poison 内层
/// guard 继续运行，避免一个失败用例让后续用例连锁失败。
static WINDOW_TEST_LOCK: Mutex<()> = Mutex::new(());

fn window_test_guard() -> MutexGuard<'static, ()> {
    WINDOW_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 先尝试完整 session focus；被系统前台锁拒绝时，退回共享的窄路径。
///
/// `WindowBackend::request_focus` 的生产语义仍要求 `SetForegroundWindow` 成功；
/// 测试只跳过无法稳定获得的前台激活步骤，继续验证同一份键盘 owner 选择、
/// `SetFocus` 与 IME 重绑逻辑。
fn request_focus_with_foreground_permission(window: &mut Window) -> Result<(), String> {
    let foreground = unsafe { GetForegroundWindow() };
    let current_thread = unsafe { GetCurrentThreadId() };
    let foreground_thread = if foreground.is_null() {
        0
    } else {
        unsafe { GetWindowThreadProcessId(foreground, std::ptr::null_mut()) }
    };
    let attached = foreground_thread != 0
        && foreground_thread != current_thread
        && unsafe { AttachThreadInput(current_thread, foreground_thread, 1) } != 0;
    let result = WindowBackend::request_focus(window);
    if attached {
        unsafe {
            AttachThreadInput(current_thread, foreground_thread, 0);
        }
    }
    match result {
        Err(error) if error.starts_with("SetForegroundWindow 被系统拒绝") => {
            window.request_keyboard_focus_for_test()
        }
        result => result,
    }
}

struct EnvFlagGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvFlagGuard {
    fn set(key: &'static str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, "1");
        Self { key, previous }
    }
}

impl Drop for EnvFlagGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

struct EnvValueGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvValueGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvValueGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

impl y901_runtime::Host for MinimalHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: y901_ui::Command) -> bool {
        false
    }
}

/// 记录 Host IME 调用次数，并总是返回一个诱饵坐标。
///
/// 原生锚点路径必须完全绕过 Host；一旦旧实现仍调用 Host，pending 会被提前
/// 消费，且诱饵坐标会出现在最后的诊断目标里。
#[derive(Default)]
struct RecordingImeHost {
    calls: usize,
    position: (f32, f32),
}

impl y901_runtime::Host for RecordingImeHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: y901_ui::Command) -> bool {
        false
    }

    fn ime_position(&mut self, _tree: &mut UiTree) -> Option<(f32, f32)> {
        self.calls += 1;
        Some(self.position)
    }
}

fn headless_soft(w: u32, h: u32) -> SoftBackend {
    let (cw, ch) = y901_backend_win32::backend::font::cell_metrics_for(15.0);
    let cell = Size::new(cw, ch);
    let engine = y901_render::MyFontEngine::new(
        y901_render::load_font(&y901_render::default_test_font_path()).expect("font"),
        15.0,
        cell,
    )
    .expect("engine");
    SoftBackend::new_headless(w, h, Box::new(engine), cell).expect("soft backend")
}

fn open_native_menu(tree: &mut UiTree, mouse_up: &Rc<Cell<usize>>) {
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.open_popup(
        Box::new(Menu {
            id: "menu",
            rect: Rect::ZERO,
            mouse_up: mouse_up.clone(),
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    );
    tree.layout(Size::new(W as f32, H as f32), &headless_soft(W, H));
}

fn open_focusable_native_popup(window: &mut Window, tree: &mut UiTree, id: &'static str) -> HWND {
    assert!(tree.open_popup(
        Box::new(FocusableMenu {
            id,
            rect: Rect::ZERO,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(tree);
    tree.invalidate_all();
    window.render(tree);
    window
        .native_popup_hwnd_for_test()
        .expect("focusable native popup")
}

fn make_lparam(x: i32, y: i32) -> isize {
    ((y as u16 as isize) << 16) | (x as u16 as isize)
}

fn pump_and_step(window: &mut Window, tree: &mut UiTree) {
    assert!(window.pump(), "窗口消息泵不应意外终止");
    let events = window.drain_events();
    let mut host = MinimalHost;
    frame_step(window, tree, &mut host, &events, Duration::ZERO).expect("真实窗口帧应成功");
}

fn map_client_point(from: HWND, to: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut point = POINT { x, y };
    assert_ne!(unsafe { ClientToScreen(from, &mut point) }, 0);
    assert_ne!(unsafe { ScreenToClient(to, &mut point) }, 0);
    (point.x, point.y)
}

fn z_order_below(start: HWND) -> Vec<HWND> {
    let mut chain = Vec::new();
    let mut current = start;
    while !current.is_null() {
        current = unsafe { GetWindow(current, GW_HWNDNEXT) };
        if current.is_null() {
            break;
        }
        if chain.contains(&current) {
            break;
        }
        chain.push(current);
    }
    chain
}

fn is_above_in_z_order(upper: HWND, lower: HWND) -> bool {
    z_order_below(upper).contains(&lower)
}

struct HiddenCaptureFixture {
    window: Window,
    tree: UiTree,
    top_open: Rc<Cell<bool>>,
    bottom: HWND,
    top: HWND,
    bottom_stats: Rc<PointerProbeStats>,
    top_stats: Rc<PointerProbeStats>,
}

fn open_hidden_capture_fixture() -> HiddenCaptureFixture {
    let options =
        Options::new("y901 popup hidden capture ack".to_string(), W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let bottom_stats = Rc::new(PointerProbeStats::default());
    let top_stats = Rc::new(PointerProbeStats::default());
    let top_open = Rc::new(Cell::new(true));
    let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "bottom.drag",
            Size::new(120.0, 80.0),
            bottom_stats.clone(),
        )),
        anchor,
    ));
    let mut top = DragProbe::new("top.drag", Size::new(120.0, 80.0), top_stats.clone());
    top.open = top_open.clone();
    assert!(tree.open_popup(Box::new(top), anchor));

    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let surfaces = window.native_popup_surfaces_for_test();
    assert_eq!(
        surfaces
            .iter()
            .map(|surface| surface.0.as_str())
            .collect::<Vec<_>>(),
        ["bottom.drag", "top.drag"]
    );
    let bottom = surfaces[0].1;
    let top = surfaces[1].1;

    unsafe {
        SendMessageW(top, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(unsafe { GetCapture() }, top);
    assert_eq!(top_stats.downs.get(), 1);
    assert_eq!(top_stats.lost.get(), 0);
    assert_eq!(bottom_stats.lost.get(), 0);
    let stack = tree.native_popup_stack().expect("two-layer stack");
    assert_eq!(
        stack.pointer_owner,
        PopupPointerOwner::Popup("top.drag".into())
    );

    HiddenCaptureFixture {
        window,
        tree,
        top_open,
        bottom,
        top,
        bottom_stats,
        top_stats,
    }
}

fn assert_capture_loss_ack_and_new_gesture(
    window: &mut Window,
    tree: &mut UiTree,
    bottom: HWND,
    top: HWND,
    bottom_stats: &Rc<PointerProbeStats>,
    top_stats: &Rc<PointerProbeStats>,
) {
    assert_eq!(
        top_stats.lost.get(),
        1,
        "隐藏捕获中的弹层必须通过 epoch ack 通知一次"
    );
    assert_eq!(
        bottom_stats.lost.get(),
        0,
        "旧 owner 的访问丢失不得串到剩余弹层"
    );
    assert!(
        unsafe { GetCapture() }.is_null(),
        "ack 前必须先释放内部 OS capture"
    );
    assert_eq!(
        tree.pointer_capture_loss_epoch(),
        None,
        "ack 后不得留下待确认 Lost epoch"
    );
    let stack = tree
        .native_popup_stack()
        .expect("剩余可见弹层必须发布新栈快照");
    assert_eq!(
        stack.pointer_owner,
        PopupPointerOwner::Main,
        "ack 后 pointer owner 必须回到 Main"
    );
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["bottom.drag"]
    );
    assert!(
        tree.popups()
            .iter()
            .any(|popup| popup.id() == "top.drag" && !popup.widget().is_open()),
        "回归前提：只隐藏 top.drag，绝不调用 close_popup"
    );
    assert!(tree.has_popup(), "隐藏中的 popup 仍留在树里");

    let surfaces = window.native_popup_surfaces_for_test();
    assert_eq!(
        surfaces
            .iter()
            .map(|surface| surface.0.as_str())
            .collect::<Vec<_>>(),
        ["bottom.drag"]
    );
    assert_eq!(unsafe { IsWindow(top) }, 0, "隐藏层原生表面必须同步销毁");
    assert!(unsafe { IsWindow(bottom) } != 0);

    // 稳定帧不得再次消费同一 Lost，也不得残留 GetCapture。
    window.render(tree);
    assert_eq!(top_stats.lost.get(), 1);
    assert!(unsafe { GetCapture() }.is_null());

    // 新手势必须可用：剩余弹层可以重新取得树内 capture 和 OS capture。
    unsafe {
        SendMessageW(bottom, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(window, tree);
    assert_eq!(bottom_stats.downs.get(), 1);
    assert_eq!(top_stats.lost.get(), 1);
    assert_eq!(
        unsafe { GetCapture() },
        bottom,
        "新手势必须能重新抓取，不能被旧 Lost 清掉"
    );
    assert_eq!(
        tree.native_popup_stack().expect("剩余弹层栈").pointer_owner,
        PopupPointerOwner::Popup("bottom.drag".into())
    );

    unsafe {
        SendMessageW(bottom, WM_LBUTTONUP, 0, make_lparam(10, 10));
    }
    pump_and_step(window, tree);
    assert_eq!(bottom_stats.ups.get(), 1);
    assert_eq!(top_stats.lost.get(), 1);
    assert!(unsafe { GetCapture() }.is_null());
}

#[test]
fn native_popup_renders_to_a_local_soft_surface() {
    let _serial = window_test_guard();
    let mouse_up = Rc::new(Cell::new(0));
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    open_native_menu(&mut tree, &mouse_up);
    let rect = tree.popup_rect("menu").expect("popup rect");
    assert!(rect.y + rect.h > H as f32, "前提：弹层越出视口");

    let w = rect.w.round() as u32;
    let h = rect.h.round() as u32;
    let mut soft = headless_soft(w, h);
    soft.begin_frame();
    soft.clear();
    assert!(
        tree.render_native_popup("menu", &mut soft),
        "原生局部表面应渲染成功"
    );

    let center = soft.pixel(w / 2, h / 2).expect("中心像素");
    let r = (center >> 16) & 0xFF;
    let g = (center >> 8) & 0xFF;
    let b = center & 0xFF;
    assert!(
        r > 245 && g > 245 && b > 245,
        "局部表面中心应是白色弹层，实际 #{center:08X}"
    );
    assert!(
        soft.pixel(0, h - 1).is_some(),
        "局部表面尺寸应覆盖完整弹层矩形"
    );

    // 真实 ComboBox：列表高 428px，必然越出 240×180 客户区；第 11 项本身也在
    // 主窗口之外。它必须仍能通过原生表面渲染、命中并回写选中值。
    let items: Vec<String> = (1..=15).map(|i| format!("item {i}")).collect();
    let root =
        Flex::column("combo-root").push(Box::new(ComboBox::new("combo", items).selected(Some(0))));
    let mut combo_tree = UiTree::new(Box::new(root));
    combo_tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    let metrics = headless_soft(W, H);
    combo_tree.layout(Size::new(W as f32, H as f32), &metrics);
    let box_rect = combo_tree.rect_of("combo").expect("ComboBox 矩形");
    assert_eq!(
        combo_tree.dispatch(&UiEvent::MouseUp {
            pos: Pos::new(box_rect.x + 8.0, box_rect.y + 8.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        }),
        EventResult::Redraw,
        "点击 ComboBox 应请求打开列表并重绘"
    );
    combo_tree.layout(Size::new(W as f32, H as f32), &metrics);

    let surface = combo_tree
        .native_popup_surface()
        .expect("长列表应使用原生表面");
    assert_eq!(surface.id, "combo-list");
    assert!(
        surface.rect.y + surface.rect.h > H as f32,
        "真实列表必须越出客户区：{:?}",
        surface.rect
    );
    let mut list_soft = headless_soft(surface.rect.w.round() as u32, surface.rect.h.round() as u32);
    list_soft.begin_frame();
    list_soft.clear();
    assert!(
        combo_tree.render_native_popup("combo-list", &mut list_soft),
        "ComboBox 列表应可渲染到原生局部表面"
    );

    // 第 11 项中心：LIST_PAD=4、ITEM_H=28。
    let item = Pos::new(
        surface.rect.x + 12.0,
        surface.rect.y + 4.0 + 10.0 * 28.0 + 14.0,
    );
    assert!(
        item.y > H as f32,
        "前提：被点击项位于主窗口客户区之外，实际 y={}",
        item.y
    );
    assert_eq!(
        combo_tree.dispatch(&UiEvent::MouseUp {
            pos: item,
            button: MouseButton::Left,
            modifiers: Default::default(),
        }),
        EventResult::Redraw,
        "点击越界列表项应选中并关闭浮层"
    );
    let _ = combo_tree.dispatch(&UiEvent::Tick);
    assert!(!combo_tree.has_popup(), "选中后原生列表应关闭");
    let combo = combo_tree
        .node_as_mut::<ComboBox>("combo")
        .expect("ComboBox 仍应存在");
    assert_eq!(
        combo.selected_index(),
        Some(10),
        "越界点击必须回写到同一个 ComboBox"
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture"]
fn native_popup_window_geometry_input_focus_and_cleanup() {
    let _serial = window_test_guard();
    if std::env::var_os("Y901_NATIVE_POPUP_GPU").is_some() {
        std::env::remove_var("Y901_FORCE_SOFT");
    } else {
        std::env::set_var("Y901_FORCE_SOFT", "1");
    }
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 native popup", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let mouse_up = Rc::new(Cell::new(0));
    tree.open_popup(
        Box::new(Menu {
            id: "menu",
            rect: Rect::ZERO,
            mouse_up: mouse_up.clone(),
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    );
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("越界弹层应创建原生 HWND");
    let main = window.hwnd();
    assert!(unsafe { IsWindow(popup) } != 0, "弹层 HWND 必须有效");
    assert_eq!(
        unsafe { GetWindow(popup, GW_OWNER) },
        main,
        "弹层必须是主窗口的 owned window"
    );

    let ex_style = unsafe { GetWindowLongPtrW(popup, GWL_EXSTYLE) } as u32;
    assert_ne!(
        ex_style & WS_EX_NOACTIVATE,
        0,
        "弹层不得抢主窗口焦点（WS_EX_NOACTIVATE）"
    );
    assert_ne!(
        ex_style & WS_EX_TOOLWINDOW,
        0,
        "弹层不应出现在任务栏（WS_EX_TOOLWINDOW）"
    );
    assert_eq!(
        unsafe { SendMessageW(popup, WM_MOUSEACTIVATE, 0, 0) } as u32,
        MA_NOACTIVATE,
        "WM_MOUSEACTIVATE 必须返回 MA_NOACTIVATE"
    );
    let wm_getobject =
        unsafe { SendMessageW(popup, WM_GETOBJECT, 0, OBJID_CLIENT as isize) } as isize;
    #[cfg(not(feature = "a11y"))]
    assert_eq!(wm_getobject, 0, "默认构建不得意外挂载 AccessKit/UIA");
    #[cfg(feature = "a11y")]
    assert_ne!(wm_getobject, 0, "a11y 构建必须让原生弹层回答 WM_GETOBJECT");

    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    assert_ne!(unsafe { GetClientRect(main, &mut client) }, 0);
    let mut origin = POINT { x: 0, y: 0 };
    assert_ne!(unsafe { ClientToScreen(main, &mut origin) }, 0);
    let mut popup_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    assert_ne!(unsafe { GetWindowRect(popup, &mut popup_rect) }, 0);
    assert!(
        popup_rect.bottom > origin.y + client.bottom,
        "弹层必须能画到主窗口客户区之外：popup.bottom={} client.bottom={}",
        popup_rect.bottom,
        origin.y + client.bottom
    );

    // 弹层局部坐标 (10,10) 点击：wndproc 应换算回主窗口坐标并回灌同一棵树。
    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
        SendMessageW(popup, WM_LBUTTONUP, 0, make_lparam(10, 10));
    }
    window.pump();
    let raws: Vec<RawEvent> = window.drain_events();
    let viewport = Size::new(W as f32, H as f32);
    for raw in &raws {
        if let Some(ev) = y901_runtime::translate(raw, viewport) {
            tree.dispatch(&ev);
        }
    }
    assert_eq!(
        mouse_up.get(),
        1,
        "弹层点击必须恰好回灌一次到主树；raws={raws:?}"
    );

    // 失焦：只关原生弹层，surface 与 HWND 都要同步销毁。
    unsafe {
        SendMessageW(main, WM_ACTIVATE, WA_INACTIVE as usize, 0);
    }
    let mut host = MinimalHost;
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO).expect("失焦帧应成功");
    assert!(!tree.has_popup(), "失焦后原生弹层应关闭");
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "surface 状态应已清除"
    );
    assert_eq!(unsafe { IsWindow(popup) }, 0, "关闭后弹层 HWND 不得残留");
}

#[cfg(feature = "a11y")]
#[test]
#[ignore = "需要真实窗口/GDI/UIA：cargo test -p y901-backend-win32 --features a11y --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_a11y_independent_root_and_action_roundtrip() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup uia", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let selected = Rc::new(Cell::new(None::<usize>));
    let selected_for_cb = selected.clone();
    let mut menu = WidgetMenu::new("menu")
        .items(vec!["Open".to_string(), "Close".to_string()])
        .label("Actions")
        .on_select(move |index, _| selected_for_cb.set(Some(index)));
    menu.open();
    assert!(tree.open_popup(Box::new(menu), Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0)));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("native popup HWND");
    assert_eq!(
        window.native_popup_a11y_active_for_test("menu"),
        Some(true),
        "每个原生弹层必须有自己的可用 UIA 根"
    );
    assert_ne!(
        unsafe { SendMessageW(popup, WM_GETOBJECT, 0, OBJID_CLIENT as isize) } as isize,
        0,
        "挂载 AccessKit 后 WM_GETOBJECT 必须返回 provider"
    );

    y901_runtime::window::WindowBackend::refresh_a11y(&mut window, &mut tree);
    assert_eq!(
        window
            .native_popup_a11y_root_label_for_test("menu")
            .as_deref(),
        Some("Actions"),
        "弹层根应优先使用自身 semantics label"
    );
    assert!(
        window.native_popup_a11y_has_node_for_test("menu", "menu"),
        "弹层根必须进入自己的 UIA 树"
    );
    assert!(
        window.native_popup_a11y_has_node_for_test("menu", "menu#item1"),
        "菜单项必须进入弹层根"
    );
    assert!(
        !window.native_popup_a11y_has_node_for_test("menu", "root"),
        "弹层根绝不能复制主窗口节点"
    );
    assert!(
        !window.main_a11y_has_node_for_test("menu"),
        "主窗口 UIA 树不得重复原生弹层根"
    );
    assert!(
        !window.main_a11y_has_node_for_test("menu#item0"),
        "主窗口 UIA 树不得重复原生弹层子树"
    );
    assert!(
        window.main_a11y_has_node_for_test("root"),
        "非弹层主树节点必须继续挂在主窗口 UIA 根"
    );

    assert!(
        window
            .native_popup_a11y_click_for_test(&mut tree, "menu", "menu#item1")
            .expect("菜单项 Click 应能在弹层 NodeIdMap 中反查"),
        "AccessKit Click 必须经 NodeIdMap 回派到同一 UiTree"
    );
    assert_eq!(
        selected.get(),
        Some(1),
        "菜单项动作必须命中同一次弹出创建的 Menu 回调"
    );

    let _ = tree.dispatch(&UiEvent::Tick);
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "菜单选择后原生弹层应正常收口"
    );
    assert_eq!(unsafe { IsWindow(popup) }, 0, "销毁后弹层 HWND 不得残留");
}

#[cfg(feature = "a11y")]
fn uia_element_rect_by_name(
    hwnd: HWND,
    expected_name: &str,
) -> windows::core::Result<Option<(i32, i32, i32, i32)>> {
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
    let root = unsafe { automation.ElementFromHandle(UiaHwnd(hwnd))? };
    let condition = unsafe { automation.CreateTrueCondition()? };
    let descendants = unsafe { root.FindAll(TreeScope_Descendants, &condition)? };
    let count = unsafe { descendants.Length()? };
    for index in 0..count {
        let element = unsafe { descendants.GetElement(index)? };
        let name = unsafe { element.CurrentName()? }.to_string();
        if name == expected_name {
            let rect = unsafe { element.CurrentBoundingRectangle()? };
            return Ok(Some((rect.left, rect.top, rect.right, rect.bottom)));
        }
    }
    Ok(None)
}

#[cfg(feature = "a11y")]
#[test]
#[ignore = "需要真实窗口/GDI/UIA：cargo test -p y901-backend-win32 --features a11y --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_a11y_bounds_are_surface_local() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup uia bounds", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let mut menu = WidgetMenu::new("menu")
        .items(vec!["Open".to_string(), "Close".to_string()])
        .label("Actions");
    menu.open();
    assert!(tree.open_popup(Box::new(menu), Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0)));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    y901_runtime::window::WindowBackend::refresh_a11y(&mut window, &mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("native popup HWND");
    let snapshot = tree.snapshot();
    let popup_node = snapshot
        .children
        .iter()
        .find(|node| node.id == "menu")
        .expect("snapshot popup");
    let popup_origin = popup_node.rect;
    let item = popup_node.find("menu#item0").expect("snapshot menu item");
    let local_left = item.rect.x - popup_origin.x;
    let local_top = item.rect.y - popup_origin.y;

    let mut screen_origin = POINT { x: 0, y: 0 };
    assert_ne!(
        unsafe { ClientToScreen(popup, &mut screen_origin) },
        0,
        "ClientToScreen(popup)"
    );

    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let should_uninitialize = if hr.is_ok() {
        true
    } else {
        assert_eq!(hr, RPC_E_CHANGED_MODE, "CoInitializeEx 失败：{hr:?}");
        false
    };
    let query = uia_element_rect_by_name(popup, "Open");
    if should_uninitialize {
        unsafe { CoUninitialize() };
    }
    let (left, top, right, bottom) = query
        .expect("UIA 查询失败")
        .expect("UIA 树里找不到 Open 菜单项");

    let expected_left = screen_origin.x as f32 + local_left;
    let expected_top = screen_origin.y as f32 + local_top;
    assert!(
        (left as f32 - expected_left).abs() <= 1.0,
        "UIA left={left}，期望 {expected_left}（客户区屏幕原点 ({}, {}) + 局部 {local_left}）",
        screen_origin.x,
        screen_origin.y
    );
    assert!(
        (top as f32 - expected_top).abs() <= 1.0,
        "UIA top={top}，期望 {expected_top}（客户区屏幕原点 ({}, {}) + 局部 {local_top}）",
        screen_origin.x,
        screen_origin.y
    );
    assert!(right > left && bottom > top, "UIA 子控件矩形必须非空");
}

#[cfg(feature = "a11y")]
#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --features a11y --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_a11y_mount_failure_keeps_native_surface() {
    let _serial = window_test_guard();
    let _inject = EnvFlagGuard::set("Y901_TEST_POPUP_A11Y_FAIL");
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup uia failure", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    let mut menu = WidgetMenu::new("menu")
        .items(vec!["Open".to_string(), "Close".to_string()])
        .label("Actions");
    menu.open();
    assert!(tree.open_popup(Box::new(menu), Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("UIA 失败不得回退原生表面");
    assert!(unsafe { IsWindow(popup) } != 0);
    assert_eq!(
        window.native_popup_a11y_active_for_test("menu"),
        Some(false)
    );
    assert!(
        window
            .native_popup_a11y_diagnostic_for_test("menu")
            .is_some_and(|message| message.contains("注入")),
        "挂载失败必须留下可供测试/诊断读取的有界错误"
    );
    assert!(
        !window.native_popup_a11y_has_node_for_test("menu", "menu"),
        "挂载失败时不得伪造独立 UIA 根"
    );

    y901_runtime::window::WindowBackend::refresh_a11y(&mut window, &mut tree);
    assert!(
        window.main_a11y_has_node_for_test("menu"),
        "独立 UIA 挂载失败时，主 UIA 根必须仍能查到弹层根"
    );
    assert!(
        window.main_a11y_has_node_for_test("menu#item0"),
        "独立 UIA 挂载失败时，主 UIA 根必须仍能查到弹层子项"
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_single_surface_is_stable_until_the_only_layer_closes() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 native popup stable", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let mouse_up = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "menu",
            rect: Rect::ZERO,
            mouse_up,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let stack = tree.native_popup_stack().expect("single-layer stack");
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["menu"]
    );
    let native_ids: Vec<&str> = tree
        .popups()
        .iter()
        .filter(|popup| popup.is_native() && popup.widget().is_open())
        .map(|popup| popup.id())
        .collect();
    assert_eq!(native_ids, ["menu"], "单层越界时布局应把它标为 native");

    let hwnd = window
        .native_popup_hwnd_for_test()
        .expect("native popup should exist");
    assert_eq!(window.native_popup_surface_id_for_test(), Some("menu"));
    assert_eq!(
        window.native_popup_applied_generation_for_test(),
        Some(stack.generation)
    );

    // 无脏区的下一帧仍会同步一次；稳定 generation + 健康表面不得重建 HWND。
    window.render(&mut tree);
    assert_eq!(
        window.native_popup_hwnd_for_test(),
        Some(hwnd),
        "稳定栈查询不应触发每帧重建"
    );
    assert_eq!(
        window.native_popup_applied_generation_for_test(),
        Some(stack.generation)
    );

    assert!(tree.close_popup("menu"));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "最后一个原生层关闭后不得保留表面"
    );
    assert_eq!(unsafe { IsWindow(hwnd) }, 0, "旧表面必须同步销毁，不能悬挂");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_stack_hosts_contiguous_multi_native_layers() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 native popup multi-layer", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let mouse_up = Rc::new(Cell::new(0));
    let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
    for id in ["bottom", "top"] {
        assert!(tree.open_popup(
            Box::new(Menu {
                id,
                rect: Rect::ZERO,
                mouse_up: mouse_up.clone(),
            }),
            anchor,
        ));
    }
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let native_ids: Vec<&str> = tree
        .popups()
        .iter()
        .filter(|popup| popup.is_native() && popup.widget().is_open())
        .map(|popup| popup.id())
        .collect();
    assert_eq!(
        native_ids,
        ["bottom", "top"],
        "前提：当前布局把连续越界后缀整段标为 native"
    );

    let surfaces = window.native_popup_surfaces_for_test();
    assert_eq!(
        surfaces
            .iter()
            .map(|(id, _, _, _, _, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["bottom", "top"],
        "旧“只托管栈顶”实现只能给出一个 HWND，这里必须同时存在两层"
    );
    assert_eq!(surfaces.len(), 2);
    assert_ne!(surfaces[0].2, surfaces[1].2, "每一层都必须有自己的 token");
    let bottom = surfaces[0].1;
    let top = surfaces[1].1;
    assert!(unsafe { IsWindow(bottom) } != 0);
    assert!(unsafe { IsWindow(top) } != 0);
    assert!(
        is_above_in_z_order(top, bottom),
        "底到顶层序必须显式建立：top 应位于 bottom 上方；chain={:?}",
        z_order_below(top)
    );

    // 无内容变化的同步不得重建或重复扰动表面身份。
    window.render(&mut tree);
    assert_eq!(
        window
            .native_popup_surfaces_for_test()
            .iter()
            .map(|(_, hwnd, token, _, _, _)| (*hwnd, *token))
            .collect::<Vec<_>>(),
        vec![(bottom, surfaces[0].2), (top, surfaces[1].2)],
        "稳定 generation/健康表面必须原样复用"
    );

    // 逐层关闭：先顶层，再底层，剩余层 HWND/token 不得被连带重建。
    assert!(tree.close_popup("top"));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    let remaining = window.native_popup_surfaces_for_test();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, "bottom");
    assert_eq!(remaining[0].1, bottom);
    assert_eq!(remaining[0].2, surfaces[0].2);
    assert_eq!(unsafe { IsWindow(top) }, 0, "已关闭顶层必须销毁");

    assert!(tree.close_popup("bottom"));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(window.native_popup_surfaces_for_test().is_empty());
    assert_eq!(unsafe { IsWindow(bottom) }, 0);
    assert_eq!(tree.popup_hosting(), PopupHosting::NativeWhenClipped);
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_three_layers_z_order_focus_ime_and_incremental_close() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 native popup three layers", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let mouse_up = Rc::new(Cell::new(0));
    let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "bottom",
            rect: Rect::ZERO,
            mouse_up,
        }),
        anchor,
    ));
    assert!(tree.open_popup(
        Box::new(FocusableMenu {
            id: "middle",
            rect: Rect::ZERO,
        }),
        anchor,
    ));
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "top.ime",
            desired: Size::new(140.0, 90.0),
            rect: Rect::ZERO,
        }),
        anchor,
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let stack = tree.native_popup_stack().expect("three-layer stack");
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["bottom", "middle", "top.ime"]
    );
    assert!(stack.layers.iter().all(|layer| layer.native));
    assert_eq!(
        stack.focus_owner,
        PopupFocusOwner::Popup("top.ime".into()),
        "最上层可聚焦 IME 控件必须拥有唯一焦点"
    );

    let surfaces = window.native_popup_surfaces_for_test();
    assert_eq!(surfaces.len(), 3);
    let bottom = surfaces[0].1;
    let middle = surfaces[1].1;
    let top = surfaces[2].1;
    assert_eq!(
        surfaces
            .iter()
            .map(|(id, _, _, _, _, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["bottom", "middle", "top.ime"]
    );
    assert!(
        is_above_in_z_order(top, middle),
        "top 应位于 middle 上方；chain={:?}",
        z_order_below(top)
    );
    assert!(
        is_above_in_z_order(middle, bottom),
        "middle 应位于 bottom 上方；chain={:?}",
        z_order_below(middle)
    );
    assert!(surfaces[2].4);
    assert!(!surfaces[0].4 && !surfaces[1].4);
    assert_eq!(unsafe { GetFocus() }, top);

    // Compose 会发布新的 IME anchor，同时推进 generation。表面表还停留在
    // 上一版 generation 时 after_frame 必须保留 pending、不得投旧坐标或调 Host。
    tree.dispatch(&UiEvent::Compose("中".into()));
    let mut host = RecordingImeHost {
        calls: 0,
        position: (77.0, 88.0),
    };
    let applications = window.native_popup_ime_target_applications_for_test();
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("IME generation 追赶帧应成功");
    assert_eq!(
        window.native_popup_ime_target_applications_for_test(),
        applications,
        "generation 未应用前不得提交 IME 坐标"
    );
    assert_eq!(host.calls, 0, "原生弹层 IME 不得回退 Host");
    let caught_up = tree.native_popup_stack().expect("caught-up stack");
    assert_eq!(
        window.native_popup_applied_generation_for_test(),
        Some(caught_up.generation),
        "render 后顶层表面必须提交当前 generation"
    );

    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("IME anchor 应用帧应成功");
    let (target, x, y) = window
        .native_popup_last_ime_target_for_test()
        .expect("IME 应绑定到 owner 弹层");
    assert_eq!(target, top, "IME 只能投给 focus_owner 对应的弹层 HWND");
    assert_eq!(
        (x, y),
        (ImeField::CANDIDATE_DX, ImeField::CANDIDATE_DY),
        "owner-local 坐标不得包含弹层屏幕原点"
    );
    assert_eq!(host.calls, 0);

    // 关闭顶层：只销毁 top，middle/bottom 的 HWND/token 必须原样保留，
    // 焦点按树内顺序回落到 middle。
    assert!(tree.close_popup("top.ime"));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(unsafe { IsWindow(top) }, 0);
    let remaining = window.native_popup_surfaces_for_test();
    assert_eq!(
        remaining
            .iter()
            .map(|(id, hwnd, token, _, _, _)| (id.as_str(), *hwnd, *token))
            .collect::<Vec<_>>(),
        vec![
            ("bottom", bottom, surfaces[0].2),
            ("middle", middle, surfaces[1].2)
        ]
    );
    let stack = tree.native_popup_stack().expect("two-layer stack");
    assert_eq!(stack.focus_owner, PopupFocusOwner::Popup("middle".into()));
    assert!(remaining[1].4);
    assert!(!remaining[0].4);
    assert_eq!(unsafe { GetFocus() }, middle);

    assert!(tree.close_popup("middle"));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    let stack = tree.native_popup_stack().expect("one-layer stack");
    assert_eq!(stack.focus_owner, PopupFocusOwner::Main);
    let remaining = window.native_popup_surfaces_for_test();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, "bottom");
    assert_eq!(remaining[0].1, bottom);
    assert!(!remaining[0].4);
    assert_eq!(unsafe { GetFocus() }, main);

    assert!(tree.close_popup("bottom"));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(window.native_popup_surfaces_for_test().is_empty());
    assert_eq!(unsafe { IsWindow(bottom) }, 0);
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_keyboard_focus_and_ime_route_to_owner() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup focus", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    assert!(tree.open_popup(
        Box::new(FocusableMenu {
            id: "focus-menu",
            rect: Rect::ZERO,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let stack = tree.native_popup_stack().expect("focusable popup stack");
    assert_eq!(
        stack.focus_owner,
        PopupFocusOwner::Popup("focus-menu".into()),
        "弹层内可聚焦控件必须成为树发布的焦点 owner"
    );
    let popup = window
        .native_popup_hwnd_for_test()
        .expect("focusable native popup");
    assert_eq!(
        window.native_popup_keyboard_focused_for_test(),
        Some(true),
        "后端必须记录弹层已获得 OS 键盘焦点"
    );
    assert_eq!(
        unsafe { GetFocus() },
        popup,
        "focus_owner=Popup 时 OS 键盘焦点必须在弹层"
    );
    let ex_style = unsafe { GetWindowLongPtrW(popup, GWL_EXSTYLE) } as u32;
    assert_eq!(
        ex_style & WS_EX_NOACTIVATE,
        0,
        "可聚焦弹层必须移除 WS_EX_NOACTIVATE"
    );
    assert_eq!(
        unsafe { SendMessageW(popup, WM_MOUSEACTIVATE, 0, 0) } as u32,
        MA_ACTIVATE,
        "可聚焦弹层被点击时允许激活"
    );

    let mut host = MinimalHost;
    window.pump();
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("焦点落地后的首帧应成功");
    assert!(
        tree.has_popup(),
        "SetFocus 造成的窗口激活不得被误判为切到外部应用"
    );

    // 主窗口暂时失活给本进程弹层不是“切到外部应用”，不得关闭弹层。
    unsafe {
        SendMessageW(main, WM_ACTIVATE, WA_INACTIVE as usize, popup as isize);
    }
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO).expect("弹层焦点帧应成功");
    assert!(
        tree.has_popup(),
        "激活窗口属于本主窗口的原生弹层时不得 dismiss"
    );

    // 同一表面仍在，但树把焦点交还 Main：只释放 OS 焦点，不销毁弹层。
    assert!(tree.set_focus(None).is_ok());
    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(
        window.native_popup_hwnd_for_test(),
        Some(popup),
        "焦点变化不能为了释放焦点而重建或销毁弹层"
    );
    assert_eq!(window.native_popup_keyboard_focused_for_test(), Some(false));
    assert_eq!(
        unsafe { GetFocus() },
        main,
        "焦点 owner 回到 Main 后必须归还 OS 键盘焦点"
    );
    let released_style = unsafe { GetWindowLongPtrW(popup, GWL_EXSTYLE) } as u32;
    assert_ne!(
        released_style & WS_EX_NOACTIVATE,
        0,
        "释放键盘焦点后必须恢复 WS_EX_NOACTIVATE"
    );

    assert!(tree.set_focus(Some("focus-menu".into())).is_ok());
    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(
        window.native_popup_keyboard_focused_for_test(),
        Some(true),
        "树重新把焦点交给弹层时必须恢复 OS 焦点"
    );
    assert_eq!(unsafe { GetFocus() }, popup);

    // 键盘与 IME 由弹层 wndproc 转发到主窗口唯一事件队列。
    let _ = window.drain_events();
    unsafe {
        SendMessageW(popup, WM_KEYDOWN, 0x41, 0);
        SendMessageW(popup, WM_CHAR, 'a' as usize, 0);
    }
    window.pump();
    let key_events = window.drain_events();
    let keydowns = key_events
        .iter()
        .filter(|event| matches!(event, RawEvent::KeyDown { .. }))
        .count();
    let chars = key_events
        .iter()
        .filter(|event| matches!(event, RawEvent::Char { c: 'a' }))
        .count();
    assert_eq!(
        (keydowns, chars),
        (1, 1),
        "弹层键盘事件必须且只能回灌 owner 一次：{key_events:?}"
    );

    unsafe {
        SendMessageW(popup, WM_IME_STARTCOMPOSITION, 0, 0);
    }
    let ime_events = window.drain_events();
    assert_eq!(
        ime_events
            .iter()
            .filter(|event| matches!(event, RawEvent::Ime { .. }))
            .count(),
        1,
        "弹层 IME 事件必须回灌 owner 队列：{ime_events:?}"
    );

    assert!(tree.close_popup("focus-menu"));
    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(
        window.native_popup_keyboard_focused_for_test(),
        None,
        "弹层关闭后不得保留焦点状态"
    );
    assert_eq!(unsafe { IsWindow(popup) }, 0, "弹层 HWND 必须销毁");
    assert_eq!(
        unsafe { GetFocus() },
        main,
        "弹层销毁时必须把键盘焦点归还主窗口"
    );

    // 无可聚焦内容的 Tooltip/菜单仍保持 NOACTIVATE，且不抢主窗口焦点。
    let mouse_up = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "tooltip",
            rect: Rect::ZERO,
            mouse_up,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    let tooltip = window
        .native_popup_hwnd_for_test()
        .expect("non-focusable native popup");
    assert_eq!(window.native_popup_keyboard_focused_for_test(), Some(false));
    assert_eq!(
        unsafe { GetFocus() },
        main,
        "无焦点弹层不得抢走主窗口键盘焦点"
    );
    let tooltip_ex_style = unsafe { GetWindowLongPtrW(tooltip, GWL_EXSTYLE) } as u32;
    assert_ne!(
        tooltip_ex_style & WS_EX_NOACTIVATE,
        0,
        "无焦点弹层必须保持 WS_EX_NOACTIVATE"
    );
    assert_eq!(
        unsafe { SendMessageW(tooltip, WM_MOUSEACTIVATE, 0, 0) } as u32,
        MA_NOACTIVATE,
        "无焦点弹层点击时不得激活"
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_external_deactivation_closes_after_popup_takes_activation() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup external deactivate", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    let mut host = MinimalHost;

    // 弹层先通过 SetFocus/MA_ACTIVATE 成为 active window；随后外部窗口
    // 激活时主窗口可能已经 inactive，不能再依赖主窗口的 WM_ACTIVATE。
    let popup = open_focusable_native_popup(&mut window, &mut tree, "external-focus");
    assert_eq!(
        unsafe { GetFocus() },
        popup,
        "前提：可聚焦弹层必须已接管 OS 键盘焦点"
    );
    unsafe {
        SendMessageW(main, WM_ACTIVATE, WA_INACTIVE as usize, popup as isize);
        SendMessageW(
            popup,
            WM_ACTIVATE,
            WA_INACTIVE as usize,
            GetDesktopWindow() as isize,
        );
    }
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO).expect("外部失焦帧应成功");
    assert!(!tree.has_popup(), "弹层失焦给外部窗口后必须关闭");
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "外部失焦后不得保留表面状态"
    );
    assert_eq!(
        unsafe { IsWindow(popup) },
        0,
        "外部失焦后弹层 HWND 必须销毁"
    );

    // 同一 owner 的焦点从弹层交还主窗口不是失活，必须保持打开。
    let popup = open_focusable_native_popup(&mut window, &mut tree, "external-focus");
    unsafe {
        SendMessageW(popup, WM_ACTIVATE, WA_INACTIVE as usize, main as isize);
    }
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("内部焦点转移帧应成功");
    assert!(tree.has_popup(), "焦点回到主窗口时不得关闭原生弹层");
    assert_eq!(
        window.native_popup_hwnd_for_test(),
        Some(popup),
        "内部焦点转移不得重建或销毁表面"
    );

    // 线程整体切到外部应用时，即使主窗口没有收到 WM_ACTIVATE，也必须关闭。
    unsafe {
        SendMessageW(main, WM_ACTIVATEAPP, 0, 0);
    }
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO).expect("应用级失活帧应成功");
    assert!(!tree.has_popup(), "WM_ACTIVATEAPP(FALSE) 必须关闭原生弹层");
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "应用级失活后不得保留表面状态"
    );
    assert_eq!(
        unsafe { IsWindow(popup) },
        0,
        "应用级失活后弹层 HWND 必须销毁"
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_ime_anchor_uses_popup_hwnd_and_defers_until_surface_ready() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup ime anchor", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();
    let mut tree = UiTree::new(Box::new(Flex::column("ime-root").push(Box::new(
        ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        },
    ))));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    assert_eq!(
        tree.focus(),
        Some("popup.ime"),
        "弹层内可聚焦控件应接管焦点"
    );
    let stack = tree.native_popup_stack().expect("弹层栈");
    assert_eq!(
        stack.focus_owner,
        PopupFocusOwner::Popup("popup.ime".into())
    );
    let popup_rect = tree.popup_rect("popup.ime").expect("弹层矩形");
    assert!(
        popup_rect.x.abs() > 1.0,
        "前提：弹层原点不在主窗口 0 点，才能区分 owner-local/主窗口坐标：{popup_rect:?}"
    );

    // 关键时序：候选点先于表面产生。after_frame 在 render 之前运行，此时
    // 表面尚不存在，必须保留 pending 且不能调用 Host（Host 会消费 pending）。
    tree.dispatch(&UiEvent::Compose("中".into()));
    let mut host = RecordingImeHost {
        calls: 0,
        position: (77.0, 88.0),
    };
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO).expect("首帧应成功");
    assert_eq!(
        host.calls, 0,
        "表面未就绪时不得调用 Host；旧实现会在这里消费 pending"
    );
    assert_eq!(
        window.native_popup_last_ime_target_for_test(),
        None,
        "表面创建（render）之前不能提交候选点"
    );
    assert_eq!(window.native_popup_ime_target_applications_for_test(), 0);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("render 应创建弹层表面");
    assert_eq!(
        unsafe { GetFocus() },
        popup,
        "前提：可聚焦弹层已获得 OS 键盘焦点"
    );

    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("表面就绪后的下一帧应成功");
    assert_eq!(host.calls, 0, "原生锚点路径不应再回头调用 Host");
    let (target, x, y) = window
        .native_popup_last_ime_target_for_test()
        .expect("下一帧应提交保留的候选点");
    assert_eq!(target, popup, "候选点必须绑定弹层 HWND，不能投给主窗口");
    assert_eq!(
        (x, y),
        (ImeField::CANDIDATE_DX, ImeField::CANDIDATE_DY),
        "提交坐标必须是弹层客户区坐标（已减去 popup rect 原点）"
    );
    assert!(
        (x - (popup_rect.x + ImeField::CANDIDATE_DX)).abs() > 1.0,
        "若误用主窗口坐标，x 会包含 popup 原点 {}：got {x}",
        popup_rect.x
    );

    // 关闭后同轮 after_frame 不得重放旧坐标；render 阶段销毁表面。
    let applications = window.native_popup_ime_target_applications_for_test();
    assert!(tree.close_popup("popup.ime"));
    tree.invalidate_all();
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO).expect("关闭帧应成功");
    assert_eq!(
        window.native_popup_ime_target_applications_for_test(),
        applications,
        "关闭帧不得再次提交旧 IME 坐标"
    );
    assert_eq!(
        window.native_popup_last_ime_target_for_test(),
        None,
        "弹层销毁后不得保留指向旧 HWND 的诊断目标"
    );
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "表面状态必须清除"
    );
    assert_eq!(unsafe { IsWindow(popup) }, 0, "弹层 HWND 必须销毁");

    // 主窗口路径：存在原生弹层栈、但焦点/候选属于 Main 时，仍必须使用
    // 主窗口 HWND 与主窗口客户区坐标，不能被弹层表面截走。
    let mouse_up = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "tooltip",
            rect: Rect::ZERO,
            mouse_up,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    tree.dispatch(&UiEvent::Compose("主".into()));
    let main_rect = tree.rect_of("main.ime").expect("主输入框矩形");
    let expected = (
        main_rect.x + ImeField::CANDIDATE_DX,
        main_rect.y + ImeField::CANDIDATE_DY,
    );
    let applications = window.native_popup_ime_target_applications_for_test();
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("主窗口 IME 帧应成功");
    let (target, x, y) = window
        .native_popup_last_ime_target_for_test()
        .expect("主窗口候选点");
    assert_eq!(target, main, "Main owner 必须使用主窗口 HWND");
    assert!(
        (x - expected.0).abs() < 0.01 && (y - expected.1).abs() < 0.01,
        "Main owner 必须使用主窗口客户区坐标：got ({x},{y}) expected {expected:?}"
    );
    assert_eq!(
        window.native_popup_ime_target_applications_for_test(),
        applications + 1
    );
    assert_eq!(host.calls, 0, "存在原生栈时必须消费 anchor，不能回退 Host");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_transient_style_failure_retains_surface_and_retries() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup transient style", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    assert!(tree.open_popup(
        Box::new(FocusableMenu {
            id: "style-retry",
            rect: Rect::ZERO,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();

    let inject = EnvFlagGuard::set("Y901_TEST_POPUP_STYLE_REFRESH_FAIL");
    window.render(&mut tree);
    let popup = window
        .native_popup_hwnd_for_test()
        .expect("瞬时样式失败不得丢弃表面");
    assert_eq!(window.native_popup_keyboard_focused_for_test(), Some(false));
    assert_eq!(tree.popup_hosting(), PopupHosting::NativeWhenClipped);
    assert!(unsafe { IsWindow(popup) } != 0);
    drop(inject);

    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(window.native_popup_hwnd_for_test(), Some(popup));
    assert_eq!(
        window.native_popup_keyboard_focused_for_test(),
        Some(true),
        "下一次同步必须重试并恢复键盘焦点"
    );
    assert_eq!(unsafe { GetFocus() }, popup);
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_transient_set_focus_failure_retains_surface_and_retries() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup transient focus", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    assert!(tree.open_popup(
        Box::new(FocusableMenu {
            id: "focus-retry",
            rect: Rect::ZERO,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();

    let inject = EnvFlagGuard::set("Y901_TEST_POPUP_SET_FOCUS_FAIL");
    window.render(&mut tree);
    let popup = window
        .native_popup_hwnd_for_test()
        .expect("瞬时 SetFocus 失败不得丢弃表面");
    assert_eq!(window.native_popup_keyboard_focused_for_test(), Some(false));
    assert_eq!(tree.popup_hosting(), PopupHosting::NativeWhenClipped);
    assert_eq!(unsafe { GetFocus() }, window.hwnd());
    drop(inject);

    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(window.native_popup_hwnd_for_test(), Some(popup));
    assert_eq!(window.native_popup_keyboard_focused_for_test(), Some(true));
    assert_eq!(unsafe { GetFocus() }, popup);
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_permanent_focus_failure_discards_surface_and_falls_back() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup permanent focus", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    assert!(tree.open_popup(
        Box::new(FocusableMenu {
            id: "focus-permanent",
            rect: Rect::ZERO,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();

    let _inject = EnvFlagGuard::set("Y901_TEST_POPUP_FOCUS_PERMANENT_FAIL");
    window.render(&mut tree);
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "永久身份失败必须丢弃表面，不能每帧保留重试"
    );
    assert_eq!(window.native_popup_keyboard_focused_for_test(), None);
    assert_eq!(
        tree.popup_hosting(),
        PopupHosting::InWindow,
        "永久焦点失败必须整栈回退 Overlay"
    );
    assert!(tree.has_popup(), "回退 Overlay 不得关闭用户浮层");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_external_destroy_rebuilds_at_most_once_then_falls_back() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup external destroy", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    let mouse_up = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "external-destroy",
            rect: Rect::ZERO,
            mouse_up,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let first = window
        .native_popup_hwnd_for_test()
        .expect("initial native popup");
    let first_token = window
        .native_popup_token_for_test()
        .expect("initial native popup token");
    assert_eq!(unsafe { DestroyWindow(first) }, 1);

    tree.invalidate_all();
    window.render(&mut tree);
    let second = window
        .native_popup_hwnd_for_test()
        .expect("第一次外部丢失应重建一次");
    let second_token = window
        .native_popup_token_for_test()
        .expect("rebuilt native popup token");
    assert_ne!(first_token, second_token, "重建必须生成新的表面身份 token");
    assert!(unsafe { IsWindow(second) } != 0);
    #[cfg(feature = "a11y")]
    assert_eq!(
        window.native_popup_a11y_active_for_test("external-destroy"),
        Some(true),
        "外部 HWND 销毁后重建必须建立新 UIA 根，不能复用旧桥"
    );

    assert_eq!(unsafe { DestroyWindow(second) }, 1);
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(
        window.native_popup_hwnd_for_test().is_none(),
        "重建后的表面再次外部丢失必须停止重建"
    );
    assert_eq!(tree.popup_hosting(), PopupHosting::InWindow);
    assert!(tree.has_popup(), "失败闭合不能关闭用户浮层");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_external_destroy_rebuilds_only_the_lost_layer_once() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup multi external destroy", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    let mouse_up = Rc::new(Cell::new(0));
    let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
    for id in ["bottom", "middle", "top"] {
        assert!(tree.open_popup(
            Box::new(Menu {
                id,
                rect: Rect::ZERO,
                mouse_up: mouse_up.clone(),
            }),
            anchor,
        ));
    }
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let initial = window.native_popup_surfaces_for_test();
    assert_eq!(initial.len(), 3);
    let lost = initial[1].1;
    assert_eq!(unsafe { DestroyWindow(lost) }, 1);

    tree.invalidate_all();
    window.render(&mut tree);
    let rebuilt = window.native_popup_surfaces_for_test();
    assert_eq!(rebuilt.len(), 3);
    assert_eq!(rebuilt[0].1, initial[0].1, "下层 HWND 不得被连带重建");
    assert_eq!(rebuilt[0].2, initial[0].2);
    assert_eq!(rebuilt[2].1, initial[2].1, "上层 HWND 不得被连带重建");
    assert_eq!(rebuilt[2].2, initial[2].2);
    assert_ne!(rebuilt[1].1, lost, "丢失层必须获得新 HWND");
    assert_ne!(rebuilt[1].2, initial[1].2, "重建层必须获得新 token");
    assert!(unsafe { IsWindow(rebuilt[1].1) } != 0);

    let rebuilt_lost = rebuilt[1].1;
    assert_eq!(unsafe { DestroyWindow(rebuilt_lost) }, 1);
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(
        window.native_popup_surfaces_for_test().is_empty(),
        "同一层重建后再次外部丢失必须整栈回退"
    );
    for (_, hwnd, _, _, _, _) in rebuilt {
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
    }
    assert_eq!(tree.popup_hosting(), PopupHosting::InWindow);
    assert_eq!(tree.popups().len(), 3, "回退不能关闭业务浮层");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_create_geometry_or_render_failure_falls_back_whole_stack() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    for (case, env_key) in [
        ("create", "Y901_TEST_POPUP_CREATE_FAIL_ID"),
        ("geometry", "Y901_TEST_POPUP_SET_RECT_FAIL_ID"),
        ("render", "Y901_TEST_POPUP_RENDER_FAIL_ID"),
    ] {
        let _inject = EnvValueGuard::set(env_key, "top");
        let options =
            Options::new(format!("y901 popup hard failure {case}"), W, H).native_popups(true);
        let mut window = Window::create(&options).expect("create window");
        let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        window.resize(&mut tree);

        let mouse_up = Rc::new(Cell::new(0));
        let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
        assert!(tree.open_popup(
            Box::new(Menu {
                id: "bottom",
                rect: Rect::ZERO,
                mouse_up,
            }),
            anchor,
        ));
        assert!(tree.open_popup(
            Box::new(FocusableMenu {
                id: "top",
                rect: Rect::ZERO,
            }),
            anchor,
        ));
        window.resize(&mut tree);
        tree.invalidate_all();
        window.render(&mut tree);

        assert!(
            window.native_popup_surfaces_for_test().is_empty(),
            "{case} 失败后不得保留半原生半 Overlay 的表面"
        );
        assert_eq!(
            tree.popup_hosting(),
            PopupHosting::InWindow,
            "{case} 失败必须让整栈回退窗口内 Overlay"
        );
        assert!(tree.has_popup(), "{case} 失败不能关闭业务浮层");
        assert_eq!(tree.popups().len(), 2);
    }
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_wm_close_requests_tree_dismiss_and_cleans_surface() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup wm close", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    let mouse_up = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "wm-close",
            rect: Rect::ZERO,
            mouse_up,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    let popup = window
        .native_popup_hwnd_for_test()
        .expect("native popup before WM_CLOSE");

    unsafe {
        SendMessageW(popup, WM_CLOSE, 0, 0);
    }
    let mut host = MinimalHost;
    frame_step(&mut window, &mut tree, &mut host, &[], Duration::ZERO)
        .expect("WM_CLOSE 后帧应成功");
    assert!(!tree.has_popup(), "WM_CLOSE 必须由 owner 收口并关闭树浮层");
    assert!(window.native_popup_hwnd_for_test().is_none());
    assert_eq!(unsafe { IsWindow(popup) }, 0, "WM_CLOSE 后表面必须销毁");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_cross_window_drag_coordinates_roundtrip() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup cross drag", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();

    let main_stats = Rc::new(PointerProbeStats::default());
    let mut tree = UiTree::new(Box::new(DragProbe::new(
        "main.drag",
        Size::new(W as f32, H as f32),
        main_stats.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let popup_stats = Rc::new(PointerProbeStats::default());
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "popup.drag",
            Size::new(120.0, 80.0),
            popup_stats.clone(),
        )),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("drag popup should be native");
    let popup_rect = tree.popup_rect("popup.drag").expect("popup rect");

    // 弹层 -> 主窗口：拖出弹层客户区后，坐标仍必须换算成主窗口客户区。
    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    assert_eq!(unsafe { GetCapture() }, popup, "弹层按下应立即捕获指针");
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.downs.get(), 1);
    let popup_surface = window
        .native_popup_surfaces_for_test()
        .into_iter()
        .find(|surface| surface.0 == "popup.drag")
        .expect("popup surface");
    assert!(
        popup_surface.5,
        "树确认 capture 后 pointer_grabbed 必须为真"
    );
    assert_eq!(
        unsafe { GetCapture() },
        popup,
        "首帧同步后弹层仍应持有 OS capture；snapshot={:?}",
        tree.debug_snapshot_json()
    );

    let popup_local = map_client_point(main, popup, 20, 30);
    unsafe {
        SendMessageW(
            popup,
            WM_MOUSEMOVE,
            0,
            make_lparam(popup_local.0, popup_local.1),
        );
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.moves.get(), 1, "越界移动必须回到同一 UiTree");
    assert_eq!(popup_stats.last.get(), (20.0, 30.0));

    // 给非捕获窗口投递迟到 Up：没有配对 Down 时必须忽略，不能重复 MouseUp。
    unsafe {
        SendMessageW(main, WM_LBUTTONUP, 0, make_lparam(20, 30));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.ups.get(), 0, "未配对 Up 不得终结弹层手势");
    assert_eq!(unsafe { GetCapture() }, popup);

    unsafe {
        SendMessageW(
            popup,
            WM_LBUTTONUP,
            0,
            make_lparam(popup_local.0, popup_local.1),
        );
    }
    assert!(unsafe { GetCapture() }.is_null(), "真实 Up 必须释放捕获");
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.ups.get(), 1, "一次手势只能产生一次 MouseUp");

    // 主窗口 -> 弹层：同 owner 内部把 OS capture 转移到主窗口后，即使指针
    // 跨入弹层矩形，消息仍必须交给树里原来的弹层 capture owner。不能在主
    // 窗口背景直接重开一次 MouseDown：弹层已打开时该动作在 UiTree 中的既有
    // 语义是“点击外部关闭弹层”，不会建立主窗口拖拽。
    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.downs.get(), 2);
    assert_eq!(unsafe { GetCapture() }, popup);

    unsafe {
        SetCapture(main);
    }
    assert_eq!(unsafe { GetCapture() }, main);
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.lost.get(), 0, "内部 capture 转移不是平台丢失");

    let target = (popup_rect.x + 20.0, popup_rect.y + 20.0);
    unsafe {
        SendMessageW(
            main,
            WM_MOUSEMOVE,
            0,
            make_lparam(target.0 as i32, target.1 as i32),
        );
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.moves.get(), 2);
    assert_eq!(popup_stats.last.get(), target);

    unsafe {
        SendMessageW(
            main,
            WM_LBUTTONUP,
            0,
            make_lparam(target.0 as i32, target.1 as i32),
        );
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.ups.get(), 2);
    assert_eq!(popup_stats.lost.get(), 0);
    assert_eq!(main_stats.downs.get(), 0, "主窗口背景不建立新手势");
    assert!(unsafe { GetCapture() }.is_null());
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_capture_changed_is_one_shot_and_internal_transfer_survives() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup capture changed", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let popup_stats = Rc::new(PointerProbeStats::default());
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "capture.drag",
            Size::new(120.0, 80.0),
            popup_stats.clone(),
        )),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    let popup = window
        .native_popup_hwnd_for_test()
        .expect("capture popup should be native");

    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(unsafe { GetCapture() }, popup);
    assert_eq!(popup_stats.lost.get(), 0);

    // 同 owner 的主窗口接管 OS capture 是内部转移：手势不能取消。
    unsafe {
        SetCapture(main);
    }
    assert_eq!(unsafe { GetCapture() }, main);
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.lost.get(), 0, "内部 capture 转移不是平台丢失");

    unsafe {
        SendMessageW(main, WM_MOUSEMOVE, 0, make_lparam(25, 35));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.moves.get(), 1);
    assert_eq!(popup_stats.last.get(), (25.0, 35.0));

    unsafe {
        SendMessageW(main, WM_LBUTTONUP, 0, make_lparam(25, 35));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.ups.get(), 1);
    assert!(unsafe { GetCapture() }.is_null());

    // 新一次拖拽被外部 capture owner 抢走：只取消一次。
    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.downs.get(), 2);
    assert_eq!(unsafe { GetCapture() }, popup);
    unsafe {
        ReleaseCapture();
    }
    assert!(unsafe { GetCapture() }.is_null());
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.lost.get(), 1, "外部捕获丢失必须取消拖拽");
    assert!(
        unsafe { GetCapture() }.is_null(),
        "同步后不得残留 SetCapture"
    );
    unsafe {
        SendMessageW(popup, WM_CAPTURECHANGED, 0, GetDesktopWindow() as isize);
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(popup_stats.lost.get(), 1, "重复捕获变化不得重复回调");

    unsafe {
        SendMessageW(popup, WM_LBUTTONUP, 0, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(
        popup_stats.ups.get(),
        1,
        "丢失后的迟到 Up 不得再产生 MouseUp"
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_z_order_capture_owner_closes_without_residue() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup capture z-order", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let bottom_stats = Rc::new(PointerProbeStats::default());
    let top_stats = Rc::new(PointerProbeStats::default());
    let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "bottom.drag",
            Size::new(120.0, 80.0),
            bottom_stats.clone(),
        )),
        anchor,
    ));
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "top.drag",
            Size::new(120.0, 80.0),
            top_stats.clone(),
        )),
        anchor,
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let surfaces = window.native_popup_surfaces_for_test();
    assert_eq!(surfaces.len(), 2);
    let bottom = surfaces[0].1;
    let top = surfaces[1].1;
    assert!(is_above_in_z_order(top, bottom));

    unsafe {
        SendMessageW(top, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(unsafe { GetCapture() }, top);
    let grabbed = window.native_popup_surfaces_for_test();
    assert_eq!(
        grabbed.iter().filter(|surface| surface.5).count(),
        1,
        "只有栈顶 pointer owner 能抓取"
    );
    assert!(grabbed[1].5, "栈顶弹层必须拥有 capture");
    assert!(!grabbed[0].5, "下层弹层不得共享 capture");

    assert!(tree.close_popup("top.drag"));
    tree.invalidate_all();
    pump_and_step(&mut window, &mut tree);
    assert_eq!(top_stats.lost.get(), 1, "关闭捕获中的弹层应取消一次");
    assert_eq!(bottom_stats.lost.get(), 0, "不能串到另一弹层");
    assert!(
        unsafe { GetCapture() }.is_null(),
        "关闭后不得残留 SetCapture"
    );

    let remaining = window.native_popup_surfaces_for_test();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, "bottom.drag");
    assert!(!remaining[0].5, "剩余弹层不得继承旧 capture");
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_hidden_capture_ack_via_direct_render_is_one_shot() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let HiddenCaptureFixture {
        mut window,
        mut tree,
        top_open,
        bottom,
        top,
        bottom_stats,
        top_stats,
    } = open_hidden_capture_fixture();

    // 直接 render 路径没有 after_frame；sync/render_inner 必须自行释放
    // OS capture 并按 epoch ack。只翻转 is_open，不调用 close_popup。
    top_open.set(false);
    tree.invalidate_all();
    window.render(&mut tree);

    assert_capture_loss_ack_and_new_gesture(
        &mut window,
        &mut tree,
        bottom,
        top,
        &bottom_stats,
        &top_stats,
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_hidden_capture_ack_via_after_frame_is_one_shot() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let HiddenCaptureFixture {
        mut window,
        mut tree,
        top_open,
        bottom,
        top,
        bottom_stats,
        top_stats,
    } = open_hidden_capture_fixture();

    // runtime 帧边界（after_frame → render）必须先收口 Lost，再进入表面同步。
    top_open.set(false);
    tree.invalidate_all();
    pump_and_step(&mut window, &mut tree);

    assert_capture_loss_ack_and_new_gesture(
        &mut window,
        &mut tree,
        bottom,
        top,
        &bottom_stats,
        &top_stats,
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_owner_loss_and_external_destroy_cancel_drag_once() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup drag cancel", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let main = window.hwnd();
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let stats = Rc::new(PointerProbeStats::default());
    let anchor = Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0);
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "cancel.drag",
            Size::new(120.0, 80.0),
            stats.clone(),
        )),
        anchor,
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("cancel popup should be native");
    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
        SendMessageW(main, WM_ACTIVATEAPP, 0, 0);
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(stats.lost.get(), 1, "owner 失焦应取消半完成拖拽一次");
    assert!(!tree.has_popup(), "owner 失焦仍应关闭原生弹层");
    assert!(window.native_popup_hwnd_for_test().is_none());
    assert!(unsafe { GetCapture() }.is_null());

    // 重新打开并开始拖拽，外部 DestroyWindow 也必须取消手势且只取消一次。
    assert!(tree.open_popup(
        Box::new(DragProbe::new(
            "cancel.drag",
            Size::new(120.0, 80.0),
            stats.clone(),
        )),
        anchor,
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    let popup = window
        .native_popup_hwnd_for_test()
        .expect("reopened native popup");
    unsafe {
        SendMessageW(popup, WM_LBUTTONDOWN, 0x0001, make_lparam(10, 10));
    }
    pump_and_step(&mut window, &mut tree);
    assert_eq!(stats.lost.get(), 1);
    let before_destroy = stats.lost.get();

    assert_eq!(unsafe { DestroyWindow(popup) }, 1);
    tree.invalidate_all();
    pump_and_step(&mut window, &mut tree);
    assert_eq!(
        stats.lost.get(),
        before_destroy + 1,
        "外部销毁捕获中的表面必须取消一次拖拽"
    );
    let rebuilt = window
        .native_popup_hwnd_for_test()
        .expect("第一次外部销毁应重建表面");
    assert_ne!(rebuilt, popup);
    assert!(unsafe { IsWindow(rebuilt) } != 0);
    let surface = window
        .native_popup_surfaces_for_test()
        .into_iter()
        .find(|surface| surface.0 == "cancel.drag")
        .expect("rebuilt surface");
    assert!(!surface.5, "重建表面不得继承已取消的 capture");

    pump_and_step(&mut window, &mut tree);
    assert_eq!(
        stats.lost.get(),
        before_destroy + 1,
        "后续稳定帧不得重复触发 pointer_capture_lost"
    );
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_session_focus_prefers_popup_and_isolates_windows() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options_a = Options::new("y901 popup session focus a", W, H).native_popups(true);
    let mut window_a = Window::create(&options_a).expect("create window A");
    let mut tree_a = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree_a.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window_a.resize(&mut tree_a);
    let popup_a = open_focusable_native_popup(&mut window_a, &mut tree_a, "session.a");
    assert_eq!(unsafe { GetFocus() }, popup_a);

    let options_b = Options::new("y901 popup session focus b", W, H).native_popups(true);
    let mut window_b = Window::create(&options_b).expect("create window B");
    let mut tree_b = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree_b.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window_b.resize(&mut tree_b);

    request_focus_with_foreground_permission(&mut window_b).expect("focus window B");
    assert_eq!(
        unsafe { GetFocus() },
        window_b.hwnd(),
        "双窗口会话聚焦必须落到 B 的主窗口"
    );
    assert!(
        unsafe { IsWindow(popup_a) } != 0,
        "聚焦 B 不得销毁 A 的弹层"
    );

    let popup_b = open_focusable_native_popup(&mut window_b, &mut tree_b, "session.b");
    assert_eq!(unsafe { GetFocus() }, popup_b);
    assert!(
        unsafe { IsWindow(popup_a) } != 0,
        "打开 B 的弹层不得销毁 A 的弹层"
    );

    request_focus_with_foreground_permission(&mut window_a).expect("focus window A");
    assert_eq!(
        unsafe { GetFocus() },
        popup_a,
        "A 会话级聚焦不得把键盘焦点从 A 的当前弹层抢回主窗口"
    );
    assert!(
        unsafe { IsWindow(popup_b) } != 0,
        "聚焦 A 不得销毁 B 的弹层"
    );

    request_focus_with_foreground_permission(&mut window_b).expect("focus window B again");
    assert_eq!(
        unsafe { GetFocus() },
        popup_b,
        "B 会话级聚焦应恢复 B 自己的弹层焦点"
    );

    window_b.close();
    window_a.close();
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_stale_ime_end_does_not_clear_new_focus_or_sibling() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup stale ime", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);

    let popup_a = open_focusable_native_popup(&mut window, &mut tree, "ime.a");
    let popup_b = open_focusable_native_popup(&mut window, &mut tree, "ime.b");
    assert_ne!(popup_a, popup_b);
    assert_eq!(unsafe { GetFocus() }, popup_b, "顶层可聚焦弹层必须接管焦点");
    let (source, epoch_b, active, text) = window.ime_state_for_test().expect("IME source");
    assert_eq!(source, popup_b);
    assert!(!active);
    assert!(text.is_empty());

    let _ = window.drain_events();
    unsafe {
        SendMessageW(popup_b, WM_IME_STARTCOMPOSITION, 0, 0);
    }
    let started = window.drain_events();
    assert_eq!(
        started
            .iter()
            .filter(|event| matches!(event, RawEvent::Ime { .. }))
            .count(),
        1,
        "当前焦点弹层的 START 必须回灌 owner：{started:?}"
    );
    let (source, epoch_after_start, active, _) =
        window.ime_state_for_test().expect("IME source after start");
    assert_eq!(source, popup_b);
    assert_eq!(epoch_after_start, epoch_b);
    assert!(active, "START 后必须处于组字状态");

    unsafe {
        SendMessageW(popup_a, WM_IME_ENDCOMPOSITION, 0, 0);
    }
    let stale = window.drain_events();
    assert_eq!(
        stale
            .iter()
            .filter(|event| matches!(event, RawEvent::Ime { .. }))
            .count(),
        0,
        "旧弹层迟到的 END 不得产生 Ime 事件：{stale:?}"
    );
    let (source, epoch_after_stale, active, _) = window
        .ime_state_for_test()
        .expect("IME source after stale end");
    assert_eq!(source, popup_b);
    assert_eq!(epoch_after_stale, epoch_b, "迟到消息不得推进新焦点 epoch");
    assert!(active, "旧弹层的 END 不得清掉新焦点组字");

    unsafe {
        SendMessageW(popup_b, WM_IME_ENDCOMPOSITION, 0, 0);
    }
    let ended = window.drain_events();
    assert_eq!(
        ended
            .iter()
            .filter(|event| matches!(event, RawEvent::Ime { .. }))
            .count(),
        1,
        "当前焦点弹层的 END 必须正常回灌：{ended:?}"
    );
    let (source, _, active, _) = window.ime_state_for_test().expect("IME source after end");
    assert_eq!(source, popup_b);
    assert!(!active);

    assert!(tree.close_popup("ime.a"));
    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(
        unsafe { IsWindow(popup_a) },
        0,
        "关闭 A 弹层必须销毁 A 的 HWND"
    );
    assert!(unsafe { IsWindow(popup_b) } != 0, "关闭 A 弹层不得销毁 B");
    assert_eq!(
        unsafe { GetFocus() },
        popup_b,
        "关闭非焦点兄弟弹层不得改变 B 的键盘焦点"
    );
    assert_eq!(
        window.ime_state_for_test().map(|state| state.0),
        Some(popup_b),
        "关闭 A 后 IME 来源必须仍是 B"
    );

    assert!(tree.close_popup("ime.b"));
    tree.invalidate_all();
    window.render(&mut tree);
    assert!(window.native_popup_surfaces_for_test().is_empty());
}

#[test]
#[ignore = "需要真实窗口/GDI：cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture --test-threads=1"]
fn native_popup_dpi_changed_updates_own_scale() {
    let _serial = window_test_guard();
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let options = Options::new("y901 popup dpi", W, H).native_popups(true);
    let mut window = Window::create(&options).expect("create window");
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    window.resize(&mut tree);
    let mouse_up = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(Menu {
            id: "dpi.menu",
            rect: Rect::ZERO,
            mouse_up,
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    ));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);

    let popup = window
        .native_popup_hwnd_for_test()
        .expect("native popup before DPI change");
    assert_eq!(window.popup_dpi_scale_for_test(popup), Some(1.0));

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    assert_ne!(unsafe { GetWindowRect(popup, &mut rect) }, 0);
    let width = (rect.right - rect.left).max(1);
    let height = (rect.bottom - rect.top).max(1);
    let suggested = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.left + (width * 3 / 2),
        bottom: rect.top + (height * 3 / 2),
    };
    let dpi = 144u32 | (144u32 << 16);
    unsafe {
        SendMessageW(
            popup,
            WM_DPICHANGED,
            dpi as usize,
            &suggested as *const RECT as isize,
        );
    }
    let mut after_message = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    assert_ne!(unsafe { GetWindowRect(popup, &mut after_message) }, 0);
    assert_eq!(
        (
            after_message.left,
            after_message.top,
            after_message.right,
            after_message.bottom
        ),
        (rect.left, rect.top, rect.right, rect.bottom),
        "弹层几何由 UiTree 单一所有；WM_DPICHANGED 不得自行采用 suggested rect"
    );
    assert_eq!(
        window.popup_dpi_scale_for_test(popup),
        Some(1.0),
        "WM_DPICHANGED 只登记 pending，字体/表面在渲染阶段提交"
    );

    tree.invalidate_all();
    window.render(&mut tree);
    assert_eq!(
        window.popup_dpi_scale_for_test(popup),
        Some(1.5),
        "弹层必须消费自己的 WM_DPICHANGED，而不是继续用创建时 scale"
    );
    let mut after_render = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    assert_ne!(unsafe { GetWindowRect(popup, &mut after_render) }, 0);
    assert_eq!(
        (
            after_render.left,
            after_render.top,
            after_render.right,
            after_render.bottom
        ),
        (rect.left, rect.top, rect.right, rect.bottom),
        "DPI 字体更新后几何仍必须与树层矩形一致"
    );
    assert_eq!(
        window.native_popup_hwnd_for_test(),
        Some(popup),
        "DPI 更新不得重建弹层身份"
    );
}
