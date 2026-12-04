//! Win32 原生弹层表面。
//!
//! 首版只服务 `UiTree` 已存在的浮层：控件、焦点、语义仍归主树所有，
//! 这里仅提供一个独立的无边框顶层窗口，负责把浮层画到主窗口之外，
//! 并把鼠标事件换算回主窗口客户区坐标。

use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, ScreenToClient, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, IsWindow, LoadCursorW,
    RegisterClassExW, SetWindowPos, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MA_NOACTIVATE,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, WM_ERASEBKGND, WM_GETOBJECT, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use y901_runtime::{FontConfig, RawEvent};
use y901_ui::{MouseButton, Rect, RenderCtx, UiTree};

use crate::backend::D3dBackend;

/// `HWND` → owner `HWND`。存 `isize` 是为了让静态表满足 `Send`。
static OWNERS: Mutex<Option<std::collections::HashMap<isize, isize>>> = Mutex::new(None);
static CLASS_READY: OnceLock<bool> = OnceLock::new();

fn with_owners<R>(f: impl FnOnce(&mut std::collections::HashMap<isize, isize>) -> R) -> R {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(std::collections::HashMap::new))
}

fn register_owner(popup: HWND, owner: HWND) {
    with_owners(|m| {
        m.insert(popup as isize, owner as isize);
    });
}

fn unregister_owner(popup: HWND) {
    with_owners(|m| {
        m.remove(&(popup as isize));
    });
}

fn owner_of(popup: HWND) -> Option<HWND> {
    with_owners(|m| m.get(&(popup as isize)).copied())
        .map(|owner| owner as HWND)
        .filter(|owner| !owner.is_null())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn popup_class_ready() -> bool {
    *CLASS_READY.get_or_init(|| unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return false;
        }
        let class_name = wide("Y901PopupSurfaceClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc) != 0
    })
}

fn local_to_owner(popup: HWND, owner: HWND, x: i32, y: i32) -> Option<POINT> {
    let mut pt = POINT { x, y };
    if unsafe { ClientToScreen(popup, &mut pt) } == 0 {
        return None;
    }
    if unsafe { ScreenToClient(owner, &mut pt) } == 0 {
        return None;
    }
    Some(pt)
}

fn cursor_in_owner(owner: HWND) -> Option<POINT> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    if unsafe { ScreenToClient(owner, &mut pt) } == 0 {
        return None;
    }
    Some(pt)
}

fn mouse_button(msg: u32) -> MouseButton {
    match msg {
        WM_RBUTTONDOWN | WM_RBUTTONUP => MouseButton::Right,
        WM_MBUTTONDOWN | WM_MBUTTONUP => MouseButton::Middle,
        _ => MouseButton::Left,
    }
}

unsafe extern "system" fn popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => 1,
        WM_GETOBJECT => 0,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
        | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            let Some(owner) = owner_of(hwnd) else {
                return 0;
            };
            let x = (lparam as u32 & 0xFFFF) as i16 as i32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i16 as i32;
            let Some(pt) = local_to_owner(hwnd, owner, x, y) else {
                return 0;
            };
            match msg {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                    SetCapture(hwnd);
                    crate::window::push(
                        owner,
                        RawEvent::MouseDown {
                            x: pt.x as f32,
                            y: pt.y as f32,
                            button: mouse_button(msg),
                            mods: crate::window::modifiers(),
                        },
                    );
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                    ReleaseCapture();
                    crate::window::push(
                        owner,
                        RawEvent::MouseUp {
                            x: pt.x as f32,
                            y: pt.y as f32,
                            button: mouse_button(msg),
                            mods: crate::window::modifiers(),
                        },
                    );
                }
                _ => {
                    crate::window::push(
                        owner,
                        RawEvent::MouseMove {
                            x: pt.x as f32,
                            y: pt.y as f32,
                        },
                    );
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let Some(owner) = owner_of(hwnd) else {
                return 0;
            };
            let Some(pt) = cursor_in_owner(owner) else {
                return 0;
            };
            crate::window::push(
                owner,
                crate::window::wheel_event(
                    pt.x as f32,
                    pt.y as f32,
                    wparam as u64,
                    crate::window::modifiers(),
                ),
            );
            0
        }
        WM_SETCURSOR => {
            let Some(owner) = owner_of(hwnd) else {
                return 0;
            };
            let Some(pt) = cursor_in_owner(owner) else {
                return 1;
            };
            crate::window::push(
                owner,
                RawEvent::SetCursor {
                    x: pt.x as f32,
                    y: pt.y as f32,
                },
            );
            1
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT {
                hdc: std::ptr::null_mut(),
                fErase: 0,
                rcPaint: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                fRestore: 0,
                fIncUpdate: 0,
                rgbReserved: [0; 32],
            };
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            if let Some(owner) = owner_of(hwnd) {
                crate::window::request_full_redraw(owner);
            }
            0
        }
        WM_NCDESTROY => {
            unregister_owner(hwnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub(crate) struct NativePopupSurface {
    hwnd: HWND,
    id: String,
    d3d: Option<D3dBackend>,
    soft: Option<y901_render::soft::SoftBackend>,
    size: (u32, u32),
}

impl NativePopupSurface {
    pub(crate) fn open(
        owner: HWND,
        id: String,
        rect: Rect,
        soft_mode: bool,
        font: FontConfig,
        dpi_scale: f32,
        theme: y901_ui::theme::Theme,
    ) -> Result<Self, String> {
        if !popup_class_ready() {
            return Err("RegisterClassExW(Y901PopupSurfaceClass) failed".into());
        }
        let w = rect.w.round().max(1.0) as u32;
        let h = rect.h.round().max(1.0) as u32;
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        if instance.is_null() {
            return Err("GetModuleHandleW failed".into());
        }
        let class_name = wide("Y901PopupSurfaceClass");
        let title = wide("");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                w as i32,
                h as i32,
                owner,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err("CreateWindowExW(popup) failed".into());
        }
        register_owner(hwnd, owner);

        let built = (|| -> Result<Self, String> {
            if soft_mode {
                let (engine, cell) =
                    crate::window::build_soft_font_engine(font.family(), font.size())?;
                let mut soft = y901_render::soft::SoftBackend::new(w, h, engine, cell, Some(theme))
                    .map_err(|e| format!("popup soft backend init failed: {e}"))?;
                soft.set_dpi_scale(dpi_scale);
                Ok(Self {
                    hwnd,
                    id,
                    d3d: None,
                    soft: Some(soft),
                    size: (w, h),
                })
            } else {
                let mut d3d = unsafe { D3dBackend::new(hwnd, w, h, theme, &font) }
                    .map_err(|e| format!("popup D3D11 init failed: {e}"))?;
                d3d.set_dpi_scale(dpi_scale);
                Ok(Self {
                    hwnd,
                    id,
                    d3d: Some(d3d),
                    soft: None,
                    size: (w, h),
                })
            }
        })();
        match built {
            Ok(mut surface) => {
                surface.show_at(owner, rect)?;
                Ok(surface)
            }
            Err(e) => {
                unregister_owner(hwnd);
                unsafe {
                    DestroyWindow(hwnd);
                }
                Err(e)
            }
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn set_rect(&mut self, owner: HWND, rect: Rect) -> Result<(), String> {
        self.show_at(owner, rect)
    }

    fn show_at(&mut self, owner: HWND, rect: Rect) -> Result<(), String> {
        let mut origin = POINT { x: 0, y: 0 };
        if unsafe { ClientToScreen(owner, &mut origin) } == 0 {
            return Err("ClientToScreen(owner) failed".into());
        }
        let w = rect.w.round().max(1.0) as u32;
        let h = rect.h.round().max(1.0) as u32;
        if (w, h) != self.size {
            let resized = if let Some(d3d) = self.d3d.as_mut() {
                unsafe { d3d.resize(w, h) }
            } else if let Some(soft) = self.soft.as_mut() {
                soft.resize(w, h)
            } else {
                false
            };
            if !resized {
                return Err(format!("popup resize failed: {w}x{h}"));
            }
            self.size = (w, h);
        }
        let x = origin.x + rect.x.round() as i32;
        let y = origin.y + rect.y.round() as i32;
        let ok = unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )
        };
        if ok == 0 {
            return Err("SetWindowPos(popup) failed".into());
        }
        Ok(())
    }

    pub(crate) fn render(&mut self, tree: &mut UiTree) -> Result<(), String> {
        let (w, h) = self.size;
        if let Some(d3d) = self.d3d.as_mut() {
            d3d.begin();
            d3d.set_dirty_bounds(None);
            if !tree.render_native_popup(&self.id, d3d) {
                return Err(format!("native popup not renderable: {}", self.id));
            }
            let _ = unsafe { d3d.present(self.hwnd, w, h, 1) }?;
            return Ok(());
        }
        if let Some(soft) = self.soft.as_mut() {
            soft.begin_frame();
            soft.clear();
            if !tree.render_native_popup(&self.id, soft) {
                return Err(format!("native popup not renderable: {}", self.id));
            }
            crate::window::gdi_present(self.hwnd, soft.pixels(), soft.width(), soft.height());
            return Ok(());
        }
        Err("native popup has no renderer".into())
    }
}

impl Drop for NativePopupSurface {
    fn drop(&mut self) {
        self.d3d = None;
        self.soft = None;
        unregister_owner(self.hwnd);
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}
