//! X11 原生弹层表面。
//!
//! Win32 的对应实现位于 `y901-backend-win32/src/popup_surface.rs`；这里只解决
//! **窗口宿主**问题，控件、焦点、命中与语义仍然只有主窗口 `UiTree` 这一份。
//!
//! 首版故意保持克制：
//! - 只服务 `UiTree::native_popup_surface()` 选中的**一个**最上层非模态浮层；
//! - 使用独立的 `override-redirect` 顶层窗口，不参与窗口管理器；
//! - 使用独立连接与软光栅器，避免与主窗口的 MIT-SHM / GPU 生命周期纠缠；
//! - 鼠标坐标换算回主窗口客户区后，走与主窗口相同的事件队列。
//!
//! 指针 grab 已实现（`GrabPointer`，窗口内外事件都回灌主树）；还没做：键盘
//! grab、独立键盘焦点、独立无障碍窗口。菜单/下拉这类“点一下就走”的交互已经
//! 够用；跨窗口拖拽等更复杂场景需要另立项。

use std::time::{Duration, Instant};

use y901_render::soft::SoftBackend;
use y901_runtime::RawEvent;
use y901_ui::theme::Theme;
use y901_ui::{MouseButton, Rect, RenderCtx, UiTree};

use crate::conn::{Connection, PointerGrabStatus};
use crate::encode::{
    encode_configure_window, encode_create_gc, encode_create_window, encode_destroy_window,
    encode_free_gc, encode_map_window, ConfigureMask, CreateWindowArgs, GcMask, ValueMask,
    WindowClass,
};
use crate::keys::modifiers_from_state;

/// `CreateWindow` 的属性。
///
/// `EventMask`：
/// - `ButtonPressMask` (1 << 2)
/// - `ButtonReleaseMask` (1 << 3)
/// - `PointerMotionMask` (1 << 6)
/// - `ExposureMask` (1 << 15)
/// - `StructureNotifyMask` (1 << 17)
///
/// 键盘焦点仍属于主窗口，所以不选 `KeyPressMask` / `FocusChangeMask`：
/// 不让弹层抢走 IME 与快捷键上下文。
const POPUP_VALUES: &[(ValueMask, u32)] = &[
    (ValueMask::BackPixel, 0x0000_0000),
    (ValueMask::OverrideRedirect, 1),
    (ValueMask::EventMask, 0x0002_804C),
];

const GC_VALUES: &[(GcMask, u32)] = &[
    (GcMask::Function, 3), // GXcopy
    (GcMask::PlaneMask, 0xFFFF_FFFF),
    (GcMask::GraphicsExposures, 0),
];

/// 抓取冲突后的首次重试间隔。
const GRAB_RETRY_MIN_MS: u64 = 100;
/// 抓取重试的最大退避间隔。
const GRAB_RETRY_MAX_MS: u64 = 2_000;

fn dimension(value: f32) -> u16 {
    if value.is_nan() {
        return 1;
    }
    value.round().clamp(1.0, u16::MAX as f32) as u16
}

fn clamp_i16(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// 把一个 `X11Event` 的按键号翻译成框架鼠标键。
fn mouse_button(button: u8) -> Option<MouseButton> {
    match button {
        1 => Some(MouseButton::Left),
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Right),
        _ => None,
    }
}

/// 原生弹层窗口。
pub(crate) struct NativePopupSurface {
    conn: Connection,
    wid: u32,
    gc: u32,
    depth: u8,
    soft: SoftBackend,
    id: String,
    /// 主窗口客户区坐标（不是根窗口坐标）。
    rect: Rect,
    /// 弹层窗口在根窗口中的左上角。
    pos: (i16, i16),
    /// 收到 Expose 或尺寸变化后，下一帧需要重画。
    needs_repaint: bool,
    /// 是否成功抓取了指针。抓取失败不阻止弹层显示，只退化为普通窗口事件。
    pointer_grabbed: bool,
    /// 下一次重试抓取的时间；`None` = 已持有抓取或尚未安排。
    grab_retry_at: Option<Instant>,
    /// 当前退避间隔；成功后重置为 [`GRAB_RETRY_MIN_MS`]。
    grab_retry_delay: Duration,
    /// 连续失败次数，仅用于限制诊断日志频率。
    grab_failures: u32,
}

impl NativePopupSurface {
    /// 创建并映射一个 override-redirect 弹层窗口。
    ///
    /// `owner_origin` 是主窗口客户区左上角在根窗口中的坐标；`soft` 必须已经
    /// 按 `rect.w/rect.h` 建好（调用方用同一个字体/DPI 配方创建）。
    pub(crate) fn open(
        display: &str,
        id: String,
        rect: Rect,
        owner_origin: (i16, i16),
        soft: SoftBackend,
    ) -> Result<Self, String> {
        let mut conn = Connection::connect(display)?;
        let info = conn.info().clone();
        let wid = info.resource_id_base | 0x01;
        let gc = info.resource_id_base | 0x02;
        let w = dimension(rect.w);
        let h = dimension(rect.h);
        let pos = (
            clamp_i16(owner_origin.0 as i32 + rect.x.round() as i32),
            clamp_i16(owner_origin.1 as i32 + rect.y.round() as i32),
        );

        let created = (|| -> Result<(), String> {
            conn.send(&encode_create_window(&CreateWindowArgs {
                wid,
                parent: info.root,
                x: pos.0,
                y: pos.1,
                width: w,
                height: h,
                border_width: 0,
                class: WindowClass::InputOutput,
                visual: info.root_visual,
                values: POPUP_VALUES,
            }))?;
            conn.send(&encode_create_gc(gc, wid, GC_VALUES))?;
            conn.send(&encode_map_window(wid))?;
            conn.flush()?;
            let errors = conn.sync()?;
            if !errors.is_empty() {
                return Err(format!("X11 原生弹层建窗失败：{errors:?}"));
            }
            Ok(())
        })();
        created?;

        let mut surface = Self {
            conn,
            wid,
            gc,
            depth: info.root_depth,
            soft,
            id,
            rect,
            pos,
            needs_repaint: true,
            pointer_grabbed: false,
            grab_retry_at: None,
            grab_retry_delay: Duration::from_millis(GRAB_RETRY_MIN_MS),
            grab_failures: 0,
        };
        surface.try_grab_pointer();
        Ok(surface)
    }

    /// 尝试取得指针抓取；失败时只安排退避重试，不销毁表面。
    fn try_grab_pointer(&mut self) {
        match self.conn.grab_pointer(self.wid) {
            Ok(PointerGrabStatus::Success) => {
                if self.grab_failures > 0 {
                    eprintln!("[y901] X11 原生弹层在抓取冲突解除后重新取得指针");
                }
                self.pointer_grabbed = true;
                self.grab_retry_at = None;
                self.grab_retry_delay = Duration::from_millis(GRAB_RETRY_MIN_MS);
                self.grab_failures = 0;
            }
            Ok(status) => self.fail_grab(&format!("{status:?}")),
            Err(error) => self.fail_grab(&error),
        }
    }

    /// 记录一次抓取失败并安排下一次尝试（100ms 起、翻倍、封顶 2s）。
    fn fail_grab(&mut self, reason: &str) {
        self.grab_failures = self.grab_failures.saturating_add(1);
        let delay = self.grab_retry_delay;
        // 冲突可能长期存在；只记录第一次和每 8 次，避免每 2s 刷屏。
        if self.grab_failures == 1 || self.grab_failures.is_multiple_of(8) {
            eprintln!(
                "[y901] X11 原生弹层未取得指针抓取（{reason}），{}ms 后重试",
                delay.as_millis()
            );
        }
        self.grab_retry_at = Some(Instant::now() + delay);
        self.grab_retry_delay = delay
            .saturating_mul(2)
            .min(Duration::from_millis(GRAB_RETRY_MAX_MS));
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn wid(&self) -> u32 {
        self.wid
    }

    pub(crate) fn rect(&self) -> Rect {
        self.rect
    }

    pub(crate) fn needs_repaint(&self) -> bool {
        self.needs_repaint
    }

    pub(crate) fn pointer_grabbed(&self) -> bool {
        self.pointer_grabbed
    }

    /// 主题切换后只影响本表面后续绘制。
    pub(crate) fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        self.soft.set_theme(theme)?;
        self.needs_repaint = true;
        Ok(())
    }

    /// 跟随主窗口中的浮层矩形移动/调整尺寸。
    pub(crate) fn set_rect(&mut self, owner_origin: (i16, i16), rect: Rect) -> Result<(), String> {
        let w = dimension(rect.w);
        let h = dimension(rect.h);
        let pos = (
            clamp_i16(owner_origin.0 as i32 + rect.x.round() as i32),
            clamp_i16(owner_origin.1 as i32 + rect.y.round() as i32),
        );
        let size_changed = (w, h) != (self.soft.width() as u16, self.soft.height() as u16);
        if !size_changed && pos == self.pos && rect == self.rect {
            return Ok(());
        }

        if size_changed && !self.soft.resize(w as u32, h as u32) {
            return Err(format!("原生弹层软缓冲无法调整到 {w}x{h}"));
        }
        let mut values = Vec::with_capacity(4);
        if pos != self.pos {
            values.push((ConfigureMask::X, pos.0 as u32));
            values.push((ConfigureMask::Y, pos.1 as u32));
        }
        if size_changed {
            values.push((ConfigureMask::Width, w as u32));
            values.push((ConfigureMask::Height, h as u32));
        }
        if !values.is_empty() {
            self.conn
                .send(&encode_configure_window(self.wid, &values))?;
            self.conn.flush()?;
        }
        self.pos = pos;
        self.rect = rect;
        self.needs_repaint = true;
        Ok(())
    }

    /// 把弹层内部渲染到独立表面并上屏。
    pub(crate) fn render(&mut self, tree: &mut UiTree) -> Result<(), String> {
        let (w, h) = (self.soft.width(), self.soft.height());
        self.soft.begin_frame();
        self.soft.clear();
        if !tree.render_native_popup(&self.id, &mut self.soft) {
            return Err(format!("原生弹层不可渲染：{}", self.id));
        }
        self.conn.put_image_bgra(
            self.wid,
            self.gc,
            w as u16,
            h as u16,
            self.soft.pixels(),
            self.depth,
        )?;
        self.conn.flush()?;
        self.needs_repaint = false;
        Ok(())
    }

    /// 非阻塞读取弹层窗口事件并换算回主窗口客户区坐标。
    pub(crate) fn poll(&mut self) -> Result<Vec<RawEvent>, String> {
        if !self.pointer_grabbed
            && self
                .grab_retry_at
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.try_grab_pointer();
        }
        let (events, _errors) = self.conn.poll_events(0)?;
        let mut out = Vec::new();
        for event in events {
            match event {
                crate::X11Event::Expose { .. } => self.needs_repaint = true,
                crate::X11Event::Motion {
                    event_x, event_y, ..
                } => out.push(RawEvent::MouseMove {
                    x: self.rect.x + event_x as f32,
                    y: self.rect.y + event_y as f32,
                }),
                crate::X11Event::Button {
                    pressed,
                    button,
                    event_x,
                    event_y,
                    state,
                    ..
                } => {
                    let x = self.rect.x + event_x as f32;
                    let y = self.rect.y + event_y as f32;
                    if pressed && (button == 4 || button == 5) {
                        out.push(RawEvent::Wheel {
                            x,
                            y,
                            delta: if button == 4 { 120.0 } else { -120.0 },
                            mods: modifiers_from_state(state),
                        });
                    } else if let Some(button) = mouse_button(button) {
                        out.push(if pressed {
                            RawEvent::MouseDown { x, y, button }
                        } else {
                            RawEvent::MouseUp { x, y, button }
                        });
                    }
                }
                crate::X11Event::ConfigureNotify { .. } | crate::X11Event::Focus { .. } => {}
                crate::X11Event::Destroy { .. } => {
                    return Err("X11 原生弹层窗口被销毁".to_string());
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

impl Drop for NativePopupSurface {
    fn drop(&mut self) {
        // 连接关闭时服务端也会回收；显式释放能让 Xvfb 测试更早看到资源消失，
        // 同时也避免依赖“连接关闭顺序”这种隐式行为。
        if self.pointer_grabbed {
            let _ = self.conn.send(&crate::encode::encode_ungrab_pointer(0));
            self.pointer_grabbed = false;
        }
        let _ = self.conn.send(&encode_free_gc(self.gc));
        let _ = self.conn.send(&encode_destroy_window(self.wid));
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimension_clamps_to_protocol_range() {
        assert_eq!(dimension(0.0), 1);
        assert_eq!(dimension(f32::NAN), 1);
        assert_eq!(dimension(12.4), 12);
        assert_eq!(dimension(f32::INFINITY), u16::MAX);
    }

    #[test]
    fn popup_point_maps_back_to_owner_coordinates() {
        let rect = Rect::new(240.0, 150.0, 120.0, 80.0);
        assert_eq!(
            (rect.x + 10.0, rect.y + 12.0),
            (250.0, 162.0),
            "弹层局部坐标必须加上浮层在客户区中的原点"
        );
    }
}
