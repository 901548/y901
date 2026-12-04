#![cfg(windows)]

//! Win32 原生弹层表面的端到端验收。
//!
//! 默认测试只验证纯 CPU 局部表面；真实窗口测试需要 GDI/窗口环境，标记 `ignored`：
//! ```text
//! cargo test -p y901-backend-win32 --test native_popup_win32 -- --ignored --nocapture
//! ```

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowRect, IsWindow, SendMessageW,
    GWL_EXSTYLE, GW_OWNER, MA_NOACTIVATE, WA_INACTIVE, WM_ACTIVATE, WM_GETOBJECT, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use y901_backend_win32::soft::SoftBackend;
use y901_backend_win32::window::Window;
use y901_runtime::runtime::frame_step;
use y901_runtime::{Options, RawEvent};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Flex, MouseButton, PopupHosting, Pos, Rect,
    RenderCtx, Semantics, Size, TextMetrics, UiEvent, UiTree, Widget,
};
use y901_widgets::ComboBox;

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
    }
}

struct Menu {
    rect: Rect,
    mouse_up: Rc<Cell<usize>>,
}

impl Widget for Menu {
    fn id(&self) -> &str {
        "menu"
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

impl y901_runtime::Host for MinimalHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: y901_ui::Command) -> bool {
        false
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
            rect: Rect::ZERO,
            mouse_up: mouse_up.clone(),
        }),
        Rect::new(40.0, H as f32 - 20.0, 20.0, 10.0),
    );
    tree.layout(Size::new(W as f32, H as f32), &headless_soft(W, H));
}

fn make_lparam(x: i32, y: i32) -> isize {
    ((y as u16 as isize) << 16) | (x as u16 as isize)
}

#[test]
fn native_popup_renders_to_a_local_soft_surface() {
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
    assert_eq!(
        unsafe { SendMessageW(popup, WM_GETOBJECT, 0, 0) } as isize,
        0,
        "弹层不得暴露第二个无障碍窗口"
    );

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
