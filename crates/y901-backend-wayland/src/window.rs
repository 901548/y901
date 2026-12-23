//! Wayland 顶层窗口（实验性）。
//!
//! 只负责平台层：`xdg-shell` 生命周期、`wl_shm` 像素上屏、`wl_seat`
//! 指针/键盘输入，以及机会式的文本输入/拖放协议。UI 树与渲染仍由
//! `y901-runtime` / `y901-ui` / `SoftBackend` 承担。

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wayrs_client::global::GlobalExt;
use wayrs_client::object::Proxy;
use wayrs_client::protocol::*;
use wayrs_client::{Connection, EventCtx, IoMode};
use wayrs_protocols::fractional_scale_v1::{
    wp_fractional_scale_v1, WpFractionalScaleManagerV1, WpFractionalScaleV1,
};
use wayrs_protocols::presentation_time::{
    wp_presentation, wp_presentation_feedback, WpPresentation, WpPresentationFeedback,
};
use wayrs_protocols::text_input_unstable_v3::{
    zwp_text_input_v3, ZwpTextInputManagerV3, ZwpTextInputV3,
};
use wayrs_protocols::viewporter::{WpViewport, WpViewporter};
use wayrs_protocols::xdg_shell::{
    xdg_surface, xdg_toplevel, xdg_wm_base, XdgSurface, XdgToplevel, XdgWmBase,
};

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{Host, Options, RawEvent, Waker, WindowAttributes, WindowEvent};
use y901_ui::theme::Theme;
use y901_ui::{Cursor, Key, MouseButton, Pos, Size, UiTree};

use crate::compose::{ComposeFeed, ComposeState};
use crate::cursor::{self, CursorTheme};
use crate::keymap::{self, ModifierState, XkbKeymap};
use crate::keysym;
use crate::shm::ShmBuffer;

/// Wayland 后端能力探测摘要（诊断/测试用）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WaylandCapabilities {
    pub(crate) compositor_version: u32,
    pub(crate) xdg_wm_base_version: u32,
    pub(crate) seat: bool,
    pub(crate) pointer: bool,
    pub(crate) keyboard: bool,
    pub(crate) viewporter: bool,
    pub(crate) fractional_scale: bool,
    pub(crate) presentation: bool,
    pub(crate) presentation_clock_id: Option<u32>,
    pub(crate) presentation_presented: u64,
    pub(crate) presentation_discarded: u64,
    pub(crate) presentation_last_latency_ns: Option<u64>,
    pub(crate) presentation_last_refresh_ns: Option<u32>,
    pub(crate) presentation_last_sequence: u64,
    pub(crate) presentation_last_flags: u32,
    pub(crate) text_input: bool,
    pub(crate) data_device: bool,
    pub(crate) pointer_focused: bool,
    pub(crate) keyboard_focused: bool,
    pub(crate) maximized: bool,
    pub(crate) keymap_bytes: usize,
    pub(crate) clipboard_mime_types: usize,
    pub(crate) cursor_shape: Option<Cursor>,
    pub(crate) frames_acknowledged: u64,
    pub(crate) configure_acks: u64,
}

/// 键盘重复状态：Wayland compositor 不替客户端发重复按键。
#[derive(Clone, Copy, Debug)]
struct RepeatState {
    keycode: u32,
    next_at: Instant,
    rate_hz: i32,
}

/// 一次成功投递的文件拖放。
#[derive(Debug)]
struct FileDropResult {
    paths: Vec<std::path::PathBuf>,
    x: f32,
    y: f32,
}

#[derive(Debug)]
struct OwnedClipboardSource {
    source: WlDataSource,
    text: Arc<str>,
    generation: u64,
}

/// 协议事件回调与窗口线程之间的共享状态。
struct State {
    events: Vec<RawEvent>,
    configure_serial: Option<u32>,
    toplevel_configure: Option<(i32, i32, Vec<u8>)>,
    close_requested: bool,
    frame_acknowledged: u64,
    released: Vec<wayrs_client::core::ObjectId>,
    configure_ack_count: u64,
    fatal_error: Option<String>,

    output_scale: i32,
    fractional_scale: Option<f32>,
    scale: f32,

    capabilities: WaylandCapabilities,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    pointer_focus: bool,
    pointer_enter_serial: Option<u32>,
    cursor_applied: Option<Cursor>,
    cursor_error_shape: Option<Cursor>,
    keyboard_focus: bool,
    last_pointer: Option<(f32, f32)>,
    keyboard_mods: ModifierState,
    keymap: Option<XkbKeymap>,
    compose: ComposeState,
    compose_pressed: HashSet<u32>,
    pressed_keys: HashMap<u32, Option<Key>>,
    repeat: Option<RepeatState>,
    repeat_rate_hz: i32,
    repeat_delay_ms: i32,
    keymap_bytes: usize,

    presentation_clock_id: Option<u32>,
    presentation_presented: u64,
    presentation_discarded: u64,
    presentation_last_latency_ns: Option<u64>,
    presentation_last_refresh_ns: Option<u32>,
    presentation_last_sequence: u64,
    presentation_last_flags: u32,
    presentation_pending: HashMap<wayrs_client::core::ObjectId, Option<u64>>,

    text_input: Option<ZwpTextInputV3>,
    text_input_enabled: bool,
    ime_epoch: u64,
    ime_composition_active: bool,
    pending_preedit: Option<String>,
    pending_commit: Option<String>,

    offers: HashMap<wayrs_client::core::ObjectId, WlDataOffer>,
    offer_mimes: HashMap<wayrs_client::core::ObjectId, Vec<String>>,
    selection_offer: Option<WlDataOffer>,
    selection_mimes: Vec<String>,
    dnd_offer: Option<WlDataOffer>,
    dnd_mimes: Vec<String>,
    dnd_position: (f32, f32),
    drop_tx: mpsc::Sender<FileDropResult>,

    clipboard: Option<Arc<crate::clipboard::ClipboardBridge>>,
    clipboard_sources: HashMap<wayrs_client::core::ObjectId, OwnedClipboardSource>,
}

impl State {
    fn new(drop_tx: mpsc::Sender<FileDropResult>) -> Self {
        Self {
            events: Vec::new(),
            configure_serial: None,
            toplevel_configure: None,
            close_requested: false,
            frame_acknowledged: 0,
            released: Vec::new(),
            configure_ack_count: 0,
            fatal_error: None,
            output_scale: 1,
            fractional_scale: None,
            scale: 1.0,
            capabilities: WaylandCapabilities::default(),
            pointer: None,
            keyboard: None,
            pointer_focus: false,
            pointer_enter_serial: None,
            cursor_applied: None,
            cursor_error_shape: None,
            keyboard_focus: false,
            last_pointer: None,
            keyboard_mods: ModifierState::default(),
            keymap: None,
            compose: ComposeState::new(),
            compose_pressed: HashSet::new(),
            pressed_keys: HashMap::new(),
            repeat: None,
            repeat_rate_hz: 25,
            repeat_delay_ms: 600,
            keymap_bytes: 0,
            presentation_clock_id: None,
            presentation_presented: 0,
            presentation_discarded: 0,
            presentation_last_latency_ns: None,
            presentation_last_refresh_ns: None,
            presentation_last_sequence: 0,
            presentation_last_flags: 0,
            presentation_pending: HashMap::new(),
            text_input: None,
            text_input_enabled: false,
            ime_epoch: 1,
            ime_composition_active: false,
            pending_preedit: None,
            pending_commit: None,
            offers: HashMap::new(),
            offer_mimes: HashMap::new(),
            selection_offer: None,
            selection_mimes: Vec::new(),
            dnd_offer: None,
            dnd_mimes: Vec::new(),
            dnd_position: (0.0, 0.0),
            drop_tx,
            clipboard: None,
            clipboard_sources: HashMap::new(),
        }
    }

    fn effective_scale(&self) -> f32 {
        self.fractional_scale
            .filter(|scale| scale.is_finite() && *scale >= 1.0)
            .unwrap_or_else(|| self.output_scale.max(1) as f32)
    }

    fn push_event(&mut self, event: RawEvent) {
        self.events.push(event);
    }
}

/// 当前线程的 Wayland 连接与所有协议对象。
struct ProtocolObjects {
    compositor: WlCompositor,
    shm: WlShm,
    xdg_wm_base: XdgWmBase,
    seat: Option<WlSeat>,
    viewporter: Option<WpViewporter>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    presentation: Option<WpPresentation>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    data_device_manager: Option<WlDataDeviceManager>,
    data_device: Option<WlDataDevice>,
    outputs: Vec<WlOutput>,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
}

struct CursorSurface {
    surface: WlSurface,
    buffer: ShmBuffer,
    hotspot_x: i32,
    hotspot_y: i32,
}

/// 跨线程唤醒：向 pipe 写一个字节，使 `poll` 立即返回。
struct WakePipe {
    read: OwnedFd,
    write: OwnedFd,
}

impl WakePipe {
    fn new() -> Result<Self, String> {
        let mut fds = [0i32; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return Err(format!(
                "Wayland 唤醒 pipe 创建失败：{}",
                io::Error::last_os_error()
            ));
        }
        Ok(Self {
            read: unsafe { OwnedFd::from_raw_fd(fds[0]) },
            write: unsafe { OwnedFd::from_raw_fd(fds[1]) },
        })
    }

    fn as_raw_fds(&self) -> (i32, i32) {
        (self.read.as_raw_fd(), self.write.as_raw_fd())
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n =
                unsafe { libc::read(self.read.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Waker for WakePipe {
    fn wake(&self) {
        let byte = 1u8;
        loop {
            let written =
                unsafe { libc::write(self.write.as_raw_fd(), (&byte as *const u8).cast(), 1) };
            if written >= 0 {
                return;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return;
            }
        }
    }
}

/// 原生 Wayland 顶层窗口。
pub(crate) struct WaylandWindow {
    conn: Connection<State>,
    state: State,
    objects: ProtocolObjects,
    wake: Arc<WakePipe>,
    drop_rx: mpsc::Receiver<FileDropResult>,

    logical_width: u32,
    logical_height: u32,
    width: u32,
    height: u32,
    scale: f32,
    buffer_scale: i32,
    use_viewport: bool,
    configured: bool,
    fullscreen: bool,
    maximized: bool,
    terminated: bool,
    forced_close: bool,
    theme_mode: Option<y901_ui::theme::ThemeMode>,
    window_attributes: WindowAttributes,

    soft: SoftBackend,
    font: y901_runtime::FontConfig,
    theme: Option<Theme>,
    buffers: [Option<ShmBuffer>; 2],
    /// resize 前仍可能被 compositor 使用的 buffer。收到 `release` 后再销毁，
    /// 避免在 compositor 读取共享内存时 munmap 造成 use-after-free。
    retired_buffers: Vec<ShmBuffer>,
    next_buffer: usize,
    cursor_theme: CursorTheme,
    cursor_surfaces: [Option<CursorSurface>; cursor::CURSOR_SHAPE_COUNT],
    cursor_scale: u32,
}

const MAX_SURFACE_DIM: u32 = 16384;
const MAX_PENDING_PRESENTATION_FEEDBACK: usize = 64;

impl WaylandWindow {
    /// 创建顶层窗口。失败时不 panic，返回可读错误。
    pub(crate) fn create(options: &Options) -> Result<Self, String> {
        options.window_attributes().validate()?;
        if options.window_attributes().position().is_some()
            || options.window_attributes().clears_position()
        {
            return Err("Wayland 原生后端不支持客户端指定顶层窗口位置".to_string());
        }

        let mut conn = Connection::<State>::connect().map_err(|error| {
            format!(
                "无法连接原生 Wayland compositor（WAYLAND_DISPLAY/XDG_RUNTIME_DIR：{error}）。\
                 XWayland 会话请使用默认 X11 后端"
            )
        })?;
        conn.blocking_roundtrip()
            .map_err(|error| format!("Wayland 初始 roundtrip 失败：{error}"))?;
        let wake = Arc::new(WakePipe::new()?);

        let compositor = conn
            .bind_singleton::<WlCompositor>(4)
            .map_err(|error| format!("Wayland 缺少 wl_compositor v4：{error}"))?;
        let shm = conn
            .bind_singleton::<WlShm>(1)
            .map_err(|error| format!("Wayland 缺少 wl_shm：{error}"))?;
        let xdg_wm_base = conn
            .bind_singleton::<XdgWmBase>(1..=5)
            .map_err(|error| format!("Wayland 缺少 xdg_wm_base：{error}"))?;
        conn.set_callback_for(xdg_wm_base, |ctx: EventCtx<State, XdgWmBase>| {
            if let xdg_wm_base::Event::Ping(serial) = ctx.event {
                ctx.proxy.pong(ctx.conn, serial);
            }
        });

        let seat = conn.bind_singleton::<WlSeat>(1..=7).ok();
        let viewporter = conn.bind_singleton::<WpViewporter>(1).ok();
        // fractional-scale-v1 必须与 viewporter 一起使用：没有 viewport 时
        // 无法把分数缩放的物理 buffer 映射回逻辑表面。
        let fractional_manager =
            viewporter.and_then(|_| conn.bind_singleton::<WpFractionalScaleManagerV1>(1).ok());
        let presentation = conn.bind_singleton::<WpPresentation>(1..=2).ok();
        let text_input_manager = conn.bind_singleton::<ZwpTextInputManagerV3>(1).ok();
        let data_device_manager = conn.bind_singleton::<WlDataDeviceManager>(1..=3).ok();
        if let Some(presentation) = presentation {
            conn.set_callback_for(presentation, |ctx: EventCtx<State, WpPresentation>| {
                if let wp_presentation::Event::ClockId(clock_id) = ctx.event {
                    ctx.state.presentation_clock_id = Some(clock_id);
                }
            });
        }

        let (drop_tx, drop_rx) = mpsc::channel::<FileDropResult>();
        let mut state = State::new(drop_tx);
        state.capabilities.compositor_version = compositor.version();
        state.capabilities.xdg_wm_base_version = xdg_wm_base.version();
        state.capabilities.seat = seat.is_some();
        state.capabilities.viewporter = viewporter.is_some();
        state.capabilities.fractional_scale = fractional_manager.is_some();
        state.capabilities.presentation = presentation.is_some();
        state.capabilities.text_input = text_input_manager.is_some();
        state.capabilities.data_device = data_device_manager.is_some();

        // 枚举所有 wl_output，取最大整数缩放作为后备。
        let output_globals: Vec<_> = conn
            .globals()
            .iter()
            .filter(|global| global.is::<WlOutput>())
            .cloned()
            .collect();
        let mut outputs = Vec::with_capacity(output_globals.len());
        for global in output_globals {
            let Ok(output) = global.bind_with_cb::<WlOutput, State, _>(&mut conn, 1..=3, |ctx| {
                if let wl_output::Event::Scale(factor) = ctx.event {
                    if factor > ctx.state.output_scale {
                        ctx.state.output_scale = factor;
                    }
                }
            }) else {
                continue;
            };
            outputs.push(output);
        }

        if let Some(seat) = seat {
            conn.set_callback_for(seat, seat_callback);
        }

        let (surface, xdg_surface, toplevel) =
            create_shell_objects(&mut conn, &compositor, &xdg_wm_base);
        conn.set_callback_for(xdg_surface, |ctx: EventCtx<State, XdgSurface>| {
            if let xdg_surface::Event::Configure(serial) = ctx.event {
                ctx.state.configure_serial = Some(serial);
            }
        });
        conn.set_callback_for(toplevel, |ctx: EventCtx<State, XdgToplevel>| {
            match ctx.event {
                xdg_toplevel::Event::Configure(xdg_toplevel::ConfigureArgs {
                    width,
                    height,
                    states,
                }) => {
                    ctx.state.toplevel_configure = Some((width, height, states));
                }
                xdg_toplevel::Event::Close => {
                    ctx.state.close_requested = true;
                }
                xdg_toplevel::Event::ConfigureBounds { .. }
                | xdg_toplevel::Event::WmCapabilities { .. }
                | _ => {}
            }
        });

        // 创建 data device 与 text input（若 seat 可用）。
        let data_device = match (data_device_manager, seat) {
            (Some(manager), Some(seat)) => {
                let device = manager.get_data_device(&mut conn, seat);
                conn.set_callback_for(device, data_device_callback);
                Some(device)
            }
            _ => None,
        };
        if data_device.is_some() {
            let waker: Arc<dyn Waker> = wake.clone();
            state.clipboard = Some(crate::clipboard::global_hub().register(waker));
        }
        let text_input = match (text_input_manager, seat) {
            (Some(manager), Some(seat)) => {
                let input = manager.get_text_input(&mut conn, seat);
                conn.set_callback_for(input, text_input_callback);
                Some(input)
            }
            _ => None,
        };
        state.text_input = text_input;
        state.capabilities.text_input = text_input.is_some();
        state.capabilities.data_device = data_device.is_some();

        let viewport = viewporter.map(|manager| manager.get_viewport(&mut conn, surface));
        if let Some(viewport) = viewport {
            conn.set_callback_for(viewport, |_ctx: EventCtx<State, WpViewport>| {});
        }
        let fractional = fractional_manager.map(|manager| {
            let handle = manager.get_fractional_scale(&mut conn, surface);
            conn.set_callback_for(handle, |ctx: EventCtx<State, WpFractionalScaleV1>| {
                if let wp_fractional_scale_v1::Event::PreferredScale(scale) = ctx.event {
                    let scale = (scale as f32 / 120.0).max(0.5);
                    ctx.state.fractional_scale = Some(scale);
                    ctx.state.scale = ctx.state.effective_scale();
                }
            });
            handle
        });

        // 初始窗口属性。
        let requested_logical = options
            .window_attributes()
            .constrain_size(options.width(), options.height());
        let initial_logical = requested_logical;

        let title = std::ffi::CString::new(options.title())
            .unwrap_or_else(|_| std::ffi::CString::new("y901").expect("static title"));
        toplevel.set_title(&mut conn, title);
        toplevel.set_app_id(
            &mut conn,
            std::ffi::CString::new("y901").expect("static app id"),
        );
        apply_size_constraints(
            &mut conn,
            toplevel,
            options.window_attributes(),
            initial_logical,
        );
        if options.fullscreen_enabled() {
            toplevel.set_fullscreen(&mut conn, None);
        }

        // 初始 commit 触发 configure。
        conn.flush(IoMode::Blocking)
            .map_err(|error| format!("Wayland 初始 flush 失败：{error}"))?;
        surface.commit(&mut conn);
        conn.flush(IoMode::Blocking)
            .map_err(|error| format!("Wayland 初始 surface commit 失败：{error}"))?;

        // 等初始 configure；多数 compositor 在 roundtrip 前后就会给出。
        for _ in 0..10 {
            let _ = conn.blocking_roundtrip();
            conn.dispatch_events(&mut state);
            if state.configure_serial.is_some() {
                break;
            }
        }

        let configured = state.configure_serial.is_some();
        let mut logical_width = requested_logical.0;
        let mut logical_height = requested_logical.1;
        let mut initial_maximized = false;
        let mut initial_fullscreen = options.fullscreen_enabled();
        if let Some(serial) = state.configure_serial.take() {
            xdg_surface.ack_configure(&mut conn, serial);
            state.configure_ack_count += 1;
            if let Some((w, h, states)) = state.toplevel_configure.take() {
                if w > 0 && h > 0 {
                    logical_width = w as u32;
                    logical_height = h as u32;
                }
                let (maximized, fullscreen) = decode_toplevel_states(&states);
                initial_maximized = maximized;
                initial_fullscreen = fullscreen;
            }
        }

        let scale = state.effective_scale();
        state.scale = scale;
        let buffer_scale = if viewport.is_some() {
            1
        } else {
            state.output_scale.max(1)
        };
        let (physical_width, physical_height) =
            physical_dimensions(logical_width, logical_height, scale)?;

        let font = options.font_ref().cloned().unwrap_or_default();
        let theme = options.resolved_theme(y901_ui::theme::SystemTheme::LIGHT);
        let soft = build_soft(physical_width, physical_height, scale, &font, theme)?;

        if let Some(viewport) = viewport {
            viewport.set_destination(
                &mut conn,
                logical_width.min(i32::MAX as u32) as i32,
                logical_height.min(i32::MAX as u32) as i32,
            );
        }
        xdg_surface.set_window_geometry(
            &mut conn,
            0,
            0,
            logical_width.min(i32::MAX as u32) as i32,
            logical_height.min(i32::MAX as u32) as i32,
        );
        surface.set_buffer_scale(&mut conn, buffer_scale);
        conn.flush(IoMode::Blocking)
            .map_err(|error| format!("Wayland 初始 geometry flush 失败：{error}"))?;

        conn.dispatch_events(&mut state);

        let mut capabilities = state.capabilities;
        capabilities.pointer = state.pointer.is_some();
        capabilities.keyboard = state.keyboard.is_some();

        let window = Self {
            conn,
            state,
            objects: ProtocolObjects {
                compositor,
                shm,
                xdg_wm_base,
                seat,
                viewporter,
                fractional_manager,
                presentation,
                text_input_manager,
                data_device_manager,
                data_device,
                outputs,
                surface,
                xdg_surface,
                toplevel,
                viewport,
                fractional,
            },
            wake,
            drop_rx,
            logical_width,
            logical_height,
            width: physical_width,
            height: physical_height,
            scale,
            buffer_scale,
            use_viewport: viewport.is_some(),
            configured,
            fullscreen: initial_fullscreen,
            maximized: initial_maximized,
            terminated: false,
            forced_close: false,
            theme_mode: options.theme_mode_ref(),
            window_attributes: options.window_attributes(),
            soft,
            font,
            theme,
            buffers: [None, None],
            retired_buffers: Vec::new(),
            next_buffer: 0,
            cursor_theme: CursorTheme::from_env(),
            cursor_surfaces: std::array::from_fn(|_| None),
            cursor_scale: cursor::cursor_scale(scale),
        };
        eprintln!(
            "[y901] Wayland 后端就绪：逻辑 {}x{} 物理 {}x{} scale={:.2} buffer_scale={} viewport={} seat={} pointer={} keyboard={} text_input={} data_device={}",
            logical_width,
            logical_height,
            physical_width,
            physical_height,
            scale,
            buffer_scale,
            window.use_viewport,
            capabilities.seat,
            capabilities.pointer,
            capabilities.keyboard,
            capabilities.text_input,
            capabilities.data_device,
        );
        Ok(window)
    }

    pub(crate) fn soft_mut(&mut self) -> &mut SoftBackend {
        &mut self.soft
    }

    pub(crate) fn waker(&self) -> Arc<dyn Waker> {
        Arc::clone(&self.wake) as Arc<dyn Waker>
    }

    pub(crate) fn capabilities(&self) -> WaylandCapabilities {
        let mut caps = self.state.capabilities;
        caps.pointer = self.state.pointer.is_some();
        caps.keyboard = self.state.keyboard.is_some();
        caps.pointer_focused = self.state.pointer_focus;
        caps.keyboard_focused = self.state.keyboard_focus;
        caps.maximized = self.maximized;
        caps.keymap_bytes = self.state.keymap_bytes;
        caps.clipboard_mime_types = self.state.selection_mimes.len();
        caps.frames_acknowledged = self.state.frame_acknowledged;
        caps.configure_acks = self.state.configure_ack_count;
        caps.presentation_clock_id = self.state.presentation_clock_id;
        caps.presentation_presented = self.state.presentation_presented;
        caps.presentation_discarded = self.state.presentation_discarded;
        caps.presentation_last_latency_ns = self.state.presentation_last_latency_ns;
        caps.presentation_last_refresh_ns = self.state.presentation_last_refresh_ns;
        caps.presentation_last_sequence = self.state.presentation_last_sequence;
        caps.presentation_last_flags = self.state.presentation_last_flags;
        caps.cursor_shape = self.state.cursor_applied;
        caps
    }

    fn flush(&mut self) -> Result<(), String> {
        match self.conn.flush(IoMode::NonBlocking) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => {
                self.fail(format!("Wayland flush 失败：{error}"));
                Err(format!("Wayland flush 失败：{error}"))
            }
        }
    }

    fn fail(&mut self, message: String) {
        eprintln!("[y901] {message}");
        self.terminated = true;
        self.forced_close = true;
        self.state.fatal_error.get_or_insert(message);
    }

    /// 应用新的逻辑尺寸与缩放，返回是否产生了 Resize。
    fn apply_logical_size(
        &mut self,
        logical_width: u32,
        logical_height: u32,
        scale: f32,
    ) -> Result<bool, String> {
        let logical_width = logical_width.max(1);
        let logical_height = logical_height.max(1);
        let scale = if scale.is_finite() && scale >= 1.0 {
            scale
        } else {
            1.0
        };
        let (physical_width, physical_height) =
            physical_dimensions(logical_width, logical_height, scale)?;
        let scale_changed = (self.scale - scale).abs() > 0.001;
        let size_changed = physical_width != self.width || physical_height != self.height;
        self.logical_width = logical_width;
        self.logical_height = logical_height;
        self.scale = scale;
        self.width = physical_width;
        self.height = physical_height;
        if !self.use_viewport {
            self.buffer_scale = scale.round().max(1.0) as i32;
        }
        if scale_changed {
            self.soft = build_soft(
                physical_width,
                physical_height,
                scale,
                &self.font,
                self.theme,
            )?;
        } else if size_changed {
            self.soft.resize(physical_width, physical_height);
        }
        if size_changed {
            self.retire_buffers();
        }
        if let Some(viewport) = self.objects.viewport {
            viewport.set_destination(
                &mut self.conn,
                logical_width.min(i32::MAX as u32) as i32,
                logical_height.min(i32::MAX as u32) as i32,
            );
        }
        self.objects.xdg_surface.set_window_geometry(
            &mut self.conn,
            0,
            0,
            logical_width.min(i32::MAX as u32) as i32,
            logical_height.min(i32::MAX as u32) as i32,
        );
        self.objects
            .surface
            .set_buffer_scale(&mut self.conn, self.buffer_scale);
        self.flush()?;
        Ok(size_changed || scale_changed)
    }

    fn retire_buffers(&mut self) {
        for slot in &mut self.buffers {
            if let Some(buffer) = slot.take() {
                if buffer.busy {
                    self.retired_buffers.push(buffer);
                } else {
                    let mut buffer = buffer;
                    buffer.destroy(&mut self.conn);
                }
            }
        }
    }

    fn destroy_buffers(&mut self) {
        for slot in &mut self.buffers {
            if let Some(mut buffer) = slot.take() {
                buffer.destroy(&mut self.conn);
            }
        }
        for mut buffer in self.retired_buffers.drain(..) {
            buffer.destroy(&mut self.conn);
        }
    }

    fn ensure_buffers(&mut self) -> Result<(), String> {
        let stale = self.buffers.iter().any(|slot| match slot {
            Some(buffer) => !buffer.matches(self.width, self.height),
            None => false,
        });
        if stale {
            self.retire_buffers();
        }
        if self.buffers.iter().all(|slot| slot.is_some()) {
            return Ok(());
        }
        let shm = self.objects.shm;
        for index in 0..2 {
            if self.buffers[index].is_none() {
                let buffer = ShmBuffer::new(&mut self.conn, &shm, self.width, self.height)?;
                if let Some(buffer) = buffer.wl_buffer() {
                    self.conn
                        .set_callback_for(buffer, |ctx: EventCtx<State, WlBuffer>| {
                            let wl_buffer::Event::Release = ctx.event;
                            ctx.state.released.push(ctx.proxy.id());
                        });
                }
                self.buffers[index] = Some(buffer);
            }
        }
        Ok(())
    }

    fn physical_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn take_free_buffer(&mut self) -> Option<usize> {
        for offset in 0..2 {
            let index = (self.next_buffer + offset) % 2;
            if self.buffers[index]
                .as_ref()
                .is_some_and(|buffer| !buffer.busy)
            {
                self.next_buffer = (index + 1) % 2;
                return Some(index);
            }
        }
        None
    }

    fn apply_clipboard_commands(&mut self) {
        let Some(bridge) = self.state.clipboard.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(command) = bridge.take_pending_set() else {
            return;
        };
        let (Some(manager), Some(device)) =
            (self.objects.data_device_manager, self.objects.data_device)
        else {
            bridge.fail_set(
                command.generation,
                "Wayland 剪贴板不可写：wl_data_device 不可用".to_string(),
            );
            return;
        };

        let source = manager.create_data_source(&mut self.conn);
        self.conn.set_callback_for(source, data_source_callback);
        for mime in crate::clipboard::CLIPBOARD_MIME_TYPES {
            source.offer(
                &mut self.conn,
                std::ffi::CString::new(mime).expect("static clipboard mime"),
            );
        }
        device.set_selection(&mut self.conn, Some(source), command.serial);
        self.state.clipboard_sources.insert(
            source.id(),
            OwnedClipboardSource {
                source,
                text: command.text,
                generation: command.generation,
            },
        );
    }

    fn start_pending_clipboard_fetch(&mut self) {
        let Some(bridge) = self.state.clipboard.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(request) = bridge.request_fetch() else {
            return;
        };
        let Some(offer) = self.state.selection_offer else {
            bridge.finish_remote_read(
                request.generation,
                Err("Wayland selection offer 已失效".to_string()),
            );
            return;
        };
        let Ok(mime) = std::ffi::CString::new(request.mime) else {
            bridge.finish_remote_read(
                request.generation,
                Err("Wayland selection MIME 含 NUL 字节".to_string()),
            );
            return;
        };
        match create_pipe() {
            Ok((read_fd, write_fd)) => {
                offer.receive(&mut self.conn, mime, write_fd);
                crate::clipboard::spawn_remote_read(read_fd, bridge, request.generation);
            }
            Err(error) => {
                bridge.finish_remote_read(
                    request.generation,
                    Err(format!("创建 Wayland 剪贴板读取 pipe 失败：{error}")),
                );
            }
        }
    }

    fn destroy_clipboard_sources(&mut self) {
        for (_, entry) in self.state.clipboard_sources.drain() {
            entry.source.destroy(&mut self.conn);
        }
    }

    fn process_state(&mut self) -> Vec<RawEvent> {
        self.apply_clipboard_commands();

        let mut raws = std::mem::take(&mut self.state.events);

        while let Ok(drop) = self.drop_rx.try_recv() {
            raws.push(RawEvent::FileDrop {
                paths: drop.paths,
                files: Vec::new(),
                x: drop.x,
                y: drop.y,
            });
        }

        // 释放的 buffer 变为可复用。
        let released = std::mem::take(&mut self.state.released);
        for id in released {
            let mut matched = false;
            for buffer in self.buffers.iter_mut().flatten() {
                if buffer
                    .wl_buffer()
                    .is_some_and(|wl_buffer| wl_buffer.id() == id)
                {
                    buffer.mark_released();
                    matched = true;
                }
            }
            if matched {
                continue;
            }
            if let Some(index) = self.retired_buffers.iter().position(|buffer| {
                buffer
                    .wl_buffer()
                    .is_some_and(|wl_buffer| wl_buffer.id() == id)
            }) {
                let mut buffer = self.retired_buffers.swap_remove(index);
                buffer.destroy(&mut self.conn);
            }
        }

        // xdg configure：ack 并应用最终尺寸/状态。
        if let Some(serial) = self.state.configure_serial.take() {
            self.objects
                .xdg_surface
                .ack_configure(&mut self.conn, serial);
            self.state.configure_ack_count += 1;
            self.configured = true;
            let toplevel = self.state.toplevel_configure.take();
            let mut logical = (self.logical_width, self.logical_height);
            if let Some((width, height, states)) = toplevel {
                if width > 0 && height > 0 {
                    logical = (width as u32, height as u32);
                }
                let (maximized, fullscreen) = decode_toplevel_states(&states);
                self.maximized = maximized;
                self.fullscreen = fullscreen;
            }
            let scale = self.state.effective_scale();
            let previous_scale = self.scale;
            match self.apply_logical_size(logical.0, logical.1, scale) {
                Ok(changed) => {
                    if (self.scale - previous_scale).abs() > 0.001 {
                        raws.push(RawEvent::Window {
                            event: WindowEvent::ScaleChanged(self.scale),
                        });
                    }
                    if changed {
                        raws.push(RawEvent::Resize {
                            w: self.width,
                            h: self.height,
                        });
                    }
                }
                Err(error) => {
                    self.fail(format!("Wayland configure 应用失败：{error}"));
                }
            }
        } else {
            // scale 可能在 configure 之外变化（fractional/output）。
            let scale = self.state.effective_scale();
            if (scale - self.scale).abs() > 0.001 {
                let logical = (self.logical_width, self.logical_height);
                match self.apply_logical_size(logical.0, logical.1, scale) {
                    Ok(_) => {
                        raws.push(RawEvent::Window {
                            event: WindowEvent::ScaleChanged(scale),
                        });
                        raws.push(RawEvent::Resize {
                            w: self.width,
                            h: self.height,
                        });
                    }
                    Err(error) => {
                        self.fail(format!("Wayland scale 应用失败：{error}"));
                    }
                }
            }
        }

        if self.state.close_requested {
            self.state.close_requested = false;
            raws.push(RawEvent::Close);
        }

        if let Some(error) = self.state.fatal_error.take() {
            self.fail(error);
        }

        self.start_pending_clipboard_fetch();
        let _ = self.flush();
        raws
    }

    fn next_repeat_due(&self) -> Option<Instant> {
        self.state
            .repeat
            .filter(|repeat| repeat.rate_hz > 0)
            .map(|repeat| repeat.next_at)
    }

    fn emit_due_repeats(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        emit_repeat(&mut self.state, now, out);
    }
    fn destroy_cursor_surfaces(&mut self) {
        for slot in &mut self.cursor_surfaces {
            if let Some(mut cursor) = slot.take() {
                cursor.surface.destroy(&mut self.conn);
                cursor.buffer.destroy(&mut self.conn);
            }
        }
    }

    fn sync_cursor_scale(&mut self) {
        let target_scale = cursor::cursor_scale(self.scale);
        if self.cursor_scale == target_scale {
            return;
        }
        if self.state.pointer_focus {
            if let (Some(pointer), Some(serial)) =
                (self.state.pointer, self.state.pointer_enter_serial)
            {
                pointer.set_cursor(&mut self.conn, serial, None, 0, 0);
            }
        }
        self.destroy_cursor_surfaces();
        self.cursor_scale = target_scale;
        self.state.cursor_applied = None;
        self.state.cursor_error_shape = None;
    }

    fn create_cursor_surface(
        &mut self,
        image: &cursor::CursorImage,
        params: cursor::CursorSurfaceParams,
    ) -> Result<CursorSurface, String> {
        let surface = self.objects.compositor.create_surface(&mut self.conn);
        let mut buffer =
            match ShmBuffer::new(&mut self.conn, &self.objects.shm, image.width, image.height) {
                Ok(buffer) => buffer,
                Err(error) => {
                    surface.destroy(&mut self.conn);
                    return Err(error);
                }
            };
        if let Err(error) = buffer.copy_from(&image.pixels) {
            buffer.destroy(&mut self.conn);
            surface.destroy(&mut self.conn);
            return Err(error);
        }
        surface.set_buffer_scale(&mut self.conn, params.buffer_scale);
        surface.attach(&mut self.conn, buffer.wl_buffer(), 0, 0);
        surface.damage_buffer(
            &mut self.conn,
            0,
            0,
            image.width.min(i32::MAX as u32) as i32,
            image.height.min(i32::MAX as u32) as i32,
        );
        surface.commit(&mut self.conn);
        Ok(CursorSurface {
            surface,
            buffer,
            hotspot_x: params.hotspot_x,
            hotspot_y: params.hotspot_y,
        })
    }

    fn apply_cursor(&mut self, tree: &mut UiTree) {
        if self.terminated {
            return;
        }
        self.sync_cursor_scale();
        if !self.state.pointer_focus {
            return;
        }
        let (Some(pointer), Some(serial), Some((x, y))) = (
            self.state.pointer,
            self.state.pointer_enter_serial,
            self.state.last_pointer,
        ) else {
            return;
        };
        let shape = tree.cursor_at(Pos::new(x, y));
        let index = cursor::cursor_index(shape);
        if self.state.cursor_error_shape == Some(shape) {
            return;
        }
        if self.state.cursor_applied == Some(shape) && self.cursor_surfaces[index].is_some() {
            return;
        }
        if self.cursor_surfaces[index].is_none() {
            let logical_size = self.cursor_theme.logical_size();
            let requested_size = logical_size.saturating_mul(self.cursor_scale);
            let image = self.cursor_theme.image(shape, requested_size).clone();
            let params = cursor::cursor_surface_params(&image, logical_size, self.cursor_scale);
            match self.create_cursor_surface(&image, params) {
                Ok(surface) => self.cursor_surfaces[index] = Some(surface),
                Err(error) => {
                    eprintln!(
                        "[y901] Wayland 创建 {shape:?} 光标表面失败，保持上一个光标：{error}"
                    );
                    self.state.cursor_error_shape = Some(shape);
                    return;
                }
            }
        }
        let Some(surface) = self.cursor_surfaces[index].as_ref() else {
            return;
        };
        let (cursor_surface, hotspot_x, hotspot_y) =
            (surface.surface, surface.hotspot_x, surface.hotspot_y);
        pointer.set_cursor(
            &mut self.conn,
            serial,
            Some(cursor_surface),
            hotspot_x,
            hotspot_y,
        );
        self.state.cursor_applied = Some(shape);
    }
}

impl WindowBackend for WaylandWindow {
    fn debug_waker(&self) -> Option<Arc<dyn Waker>> {
        Some(self.waker())
    }

    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        if self.terminated {
            return Some(Vec::new());
        }
        let mut early = self.process_state();
        if !early.is_empty() {
            return Some(early);
        }

        let now = Instant::now();
        if let Some(due) = self.next_repeat_due() {
            if due <= now {
                self.emit_due_repeats(now, &mut early);
                if !early.is_empty() {
                    return Some(early);
                }
            }
        }

        // 计算本次 poll 超时：wait_ms 与键盘重复截止取较小值。
        let mut timeout_ms = wait_ms;
        if let Some(due) = self.next_repeat_due() {
            let until = due.saturating_duration_since(Instant::now());
            let cap = until.as_millis().min(u32::MAX as u128) as u32;
            timeout_ms = timeout_ms.min(cap);
        }

        let (wake_read, _) = self.wake.as_raw_fds();
        let conn_fd = self.conn.as_raw_fd();
        let mut fds = [
            libc::pollfd {
                fd: conn_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_read,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                timeout_ms.min(i32::MAX as u32) as i32,
            )
        };
        if rc < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                self.fail(format!("Wayland poll 失败：{error}"));
            }
        } else {
            if fds[1].revents & libc::POLLIN != 0 {
                self.wake.drain();
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
                match self.conn.recv_events(IoMode::NonBlocking) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => {
                        self.fail(format!("Wayland 事件读取失败：{error}"));
                    }
                }
            }
        }

        self.conn.dispatch_events(&mut self.state);
        let mut raws = self.process_state();
        let now = Instant::now();
        self.emit_due_repeats(now, &mut raws);
        if raws.is_empty() && self.terminated {
            Some(Vec::new())
        } else {
            Some(raws)
        }
    }

    fn take_forced_close(&mut self) -> bool {
        std::mem::take(&mut self.forced_close)
    }

    fn ime_event_is_current(&self, epoch: u64) -> bool {
        epoch == 0 || (epoch == self.state.ime_epoch && !self.terminated)
    }

    fn viewport(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn dpi_scale(&self) -> f32 {
        self.scale
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        if self.terminated {
            return;
        }
        let (width, height) = self.physical_size();
        self.soft.resize(width, height);
        tree.layout(Size::new(width as f32, height as f32), &self.soft);
        tree.invalidate_all();
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        if let Some(error) = self.state.fatal_error.clone() {
            return Err(error);
        }
        if self.terminated {
            return Err("Wayland 窗口已终止，无法渲染".to_string());
        }
        if !self.configured {
            return Ok(RenderOutcome::RetryScheduled {
                after: Duration::from_millis(4),
            });
        }
        if tree.dirty().is_empty() {
            return Ok(RenderOutcome::Skipped);
        }
        self.ensure_buffers()?;
        let Some(index) = self.take_free_buffer() else {
            return Ok(RenderOutcome::RetryScheduled {
                after: Duration::from_millis(4),
            });
        };

        tree.invalidate_all();
        self.soft.clear();
        tree.render(&mut self.soft);

        let (width, height) = (self.soft.width(), self.soft.height());
        let pixels = self.soft.pixels();
        let buffer = self.buffers[index]
            .as_mut()
            .ok_or_else(|| "Wayland buffer 槽位为空".to_string())?;
        buffer.copy_from(pixels)?;
        buffer.mark_busy();
        let wl_buffer = buffer
            .wl_buffer()
            .ok_or_else(|| "Wayland wl_buffer 已销毁".to_string())?;

        self.objects
            .surface
            .attach(&mut self.conn, Some(wl_buffer), 0, 0);
        self.objects.surface.damage_buffer(
            &mut self.conn,
            0,
            0,
            width.min(i32::MAX as u32) as i32,
            height.min(i32::MAX as u32) as i32,
        );
        let callback = self.objects.surface.frame(&mut self.conn);
        self.conn
            .set_callback_for(callback, |ctx: EventCtx<State, WlCallback>| {
                let wl_callback::Event::Done(_) = ctx.event;
                ctx.state.frame_acknowledged = ctx.state.frame_acknowledged.saturating_add(1);
            });
        if let Some(presentation) = self.objects.presentation {
            if self.state.presentation_pending.len() < MAX_PENDING_PRESENTATION_FEEDBACK {
                let submitted = self
                    .state
                    .presentation_clock_id
                    .and_then(presentation_clock_now_ns);
                let feedback = presentation.feedback(&mut self.conn, self.objects.surface);
                self.state
                    .presentation_pending
                    .insert(feedback.id(), submitted);
                self.conn
                    .set_callback_for(feedback, presentation_feedback_callback);
            }
        }
        self.objects.surface.commit(&mut self.conn);
        self.flush()?;
        Ok(RenderOutcome::Presented)
    }

    fn set_fullscreen(&mut self, on: bool) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法切换全屏".to_string());
        }
        if self.fullscreen == on {
            return Ok(());
        }
        if on {
            self.objects.toplevel.set_fullscreen(&mut self.conn, None);
        } else {
            self.objects.toplevel.unset_fullscreen(&mut self.conn);
        }
        self.fullscreen = on;
        self.objects.surface.commit(&mut self.conn);
        self.flush()
    }

    fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法切换主题".to_string());
        }
        self.theme = Some(theme);
        self.soft.set_theme(theme)
    }

    fn take_system_theme_update(&mut self) -> Option<Theme> {
        if self.theme_mode != Some(y901_ui::theme::ThemeMode::System) {
            return None;
        }
        // Wayland 没有跨 compositor 的系统主题协议；不伪造更新。
        None
    }

    fn request_focus(&mut self) -> Result<(), String> {
        Err("request_focus: Wayland 协议不允许客户端主动抢占焦点".to_string())
    }

    fn apply_window_attributes(&mut self, attributes: WindowAttributes) -> Result<(), String> {
        if self.terminated {
            return Err("Wayland 窗口已终止，无法更新属性".to_string());
        }
        attributes.validate()?;
        if attributes.position().is_some() || attributes.clears_position() {
            return Err("Wayland 原生后端不支持客户端指定顶层窗口位置".to_string());
        }
        self.window_attributes = self.window_attributes.merged(attributes);
        apply_size_constraints(
            &mut self.conn,
            self.objects.toplevel,
            self.window_attributes,
            (self.logical_width, self.logical_height),
        );
        self.objects.surface.commit(&mut self.conn);
        self.flush()
    }

    fn after_frame(&mut self, tree: &mut UiTree, host: &mut dyn Host) {
        if let Some(input) = self.state.text_input {
            let position = host.ime_position(tree);
            let want = self.state.keyboard_focus && position.is_some();
            if want != self.state.text_input_enabled {
                if want {
                    input.set_content_type(
                        &mut self.conn,
                        zwp_text_input_v3::ContentHint::None,
                        zwp_text_input_v3::ContentPurpose::Normal,
                    );
                    input.enable(&mut self.conn);
                } else {
                    input.disable(&mut self.conn);
                    cancel_ime_composition(&mut self.state);
                }
                input.commit(&mut self.conn);
                self.state.text_input_enabled = want;
            }
            if want {
                if let Some((x, y)) = position {
                    let x = (x / self.scale).round() as i32;
                    let y = (y / self.scale).round() as i32;
                    input.set_cursor_rectangle(&mut self.conn, x, y, 1, 1);
                    input.commit(&mut self.conn);
                }
            }
        }
        self.apply_cursor(tree);
        let _ = self.flush();
    }
}

fn cancel_ime_composition(state: &mut State) {
    if !state.ime_composition_active {
        return;
    }
    state.ime_composition_active = false;
    state.ime_epoch = state.ime_epoch.wrapping_add(1).max(1);
    let epoch = state.ime_epoch;
    state.push_event(RawEvent::Ime {
        text: String::new(),
        composition: true,
        epoch,
    });
}

fn reset_key_state(state: &mut State) {
    state.pressed_keys.clear();
    state.repeat = None;
    state.compose.reset();
    state.compose_pressed.clear();
}

fn reset_modifiers(state: &mut State) {
    state.keyboard_mods = ModifierState::default();
}

fn clear_selection_offer(conn: &mut Connection<State>, state: &mut State) {
    if let Some(offer) = state.selection_offer.take() {
        offer.destroy(conn);
        state.offers.remove(&offer.id());
        state.offer_mimes.remove(&offer.id());
    }
    state.selection_mimes.clear();
    if let Some(bridge) = &state.clipboard {
        bridge.set_focused(false);
    }
}

impl Drop for WaylandWindow {
    fn drop(&mut self) {
        if let Some(bridge) = self.state.clipboard.take() {
            bridge.set_focused(false);
        }
        if let Some(offer) = self.state.selection_offer.take() {
            offer.destroy(&mut self.conn);
        }
        if let Some(offer) = self.state.dnd_offer.take() {
            offer.destroy(&mut self.conn);
        }
        self.destroy_clipboard_sources();
        if self.state.pointer_focus {
            if let (Some(pointer), Some(serial)) =
                (self.state.pointer, self.state.pointer_enter_serial)
            {
                pointer.set_cursor(&mut self.conn, serial, None, 0, 0);
            }
        }
        self.destroy_cursor_surfaces();

        if let Some(viewport) = self.objects.viewport.take() {
            viewport.destroy(&mut self.conn);
        }
        if let Some(fractional) = self.objects.fractional.take() {
            fractional.destroy(&mut self.conn);
        }
        if let Some(presentation) = self.objects.presentation.take() {
            presentation.destroy(&mut self.conn);
        }
        self.objects.toplevel.destroy(&mut self.conn);
        self.objects.xdg_surface.destroy(&mut self.conn);
        self.objects.surface.destroy(&mut self.conn);
        self.destroy_buffers();

        if let Some(pointer) = self.state.pointer.take() {
            if pointer.version() >= 3 {
                pointer.release(&mut self.conn);
            }
        }
        if let Some(keyboard) = self.state.keyboard.take() {
            if keyboard.version() >= 3 {
                keyboard.release(&mut self.conn);
            }
        }
        if let Some(text_input) = self.state.text_input.take() {
            text_input.destroy(&mut self.conn);
        }
        if let Some(device) = self.objects.data_device.take() {
            if device.version() >= 2 {
                device.release(&mut self.conn);
            }
        }
        if let Some(manager) = self.objects.text_input_manager.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(manager) = self.objects.fractional_manager.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(manager) = self.objects.viewporter.take() {
            manager.destroy(&mut self.conn);
        }
        if let Some(seat) = self.objects.seat.take() {
            if seat.version() >= 5 {
                seat.release(&mut self.conn);
            }
        }
        for output in self.objects.outputs.drain(..) {
            if output.version() >= 3 {
                output.release(&mut self.conn);
            }
        }
        self.objects.xdg_wm_base.destroy(&mut self.conn);
        let _ = self.conn.flush(IoMode::NonBlocking);
    }
}

fn create_shell_objects<D>(
    conn: &mut Connection<D>,
    compositor: &WlCompositor,
    xdg_wm_base: &XdgWmBase,
) -> (WlSurface, XdgSurface, XdgToplevel) {
    let surface = compositor.create_surface(conn);
    let xdg_surface = xdg_wm_base.get_xdg_surface(conn, surface);
    let toplevel = xdg_surface.get_toplevel(conn);
    (surface, xdg_surface, toplevel)
}

fn physical_dimensions(width: u32, height: u32, scale: f32) -> Result<(u32, u32), String> {
    let scale = if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    };
    let physical_width = ((width as f64) * scale as f64).round() as u32;
    let physical_height = ((height as f64) * scale as f64).round() as u32;
    let physical_width = physical_width.max(1);
    let physical_height = physical_height.max(1);
    if physical_width > MAX_SURFACE_DIM || physical_height > MAX_SURFACE_DIM {
        return Err(format!(
            "Wayland 表面尺寸过大：{physical_width}x{physical_height}（上限 {MAX_SURFACE_DIM}）"
        ));
    }
    Ok((physical_width, physical_height))
}

fn apply_size_constraints<D>(
    conn: &mut Connection<D>,
    toplevel: XdgToplevel,
    attributes: WindowAttributes,
    current_logical: (u32, u32),
) {
    let (min_width, min_height, max_width, max_height) = if attributes.resizable() == Some(false) {
        let (w, h) = (
            current_logical.0.min(i32::MAX as u32) as i32,
            current_logical.1.min(i32::MAX as u32) as i32,
        );
        (w, h, w, h)
    } else {
        let min = attributes.min_size();
        let max = attributes.max_size();
        (
            min.map_or(0, |size| size.width().min(i32::MAX as u32) as i32),
            min.map_or(0, |size| size.height().min(i32::MAX as u32) as i32),
            max.map_or(0, |size| size.width().min(i32::MAX as u32) as i32),
            max.map_or(0, |size| size.height().min(i32::MAX as u32) as i32),
        )
    };
    toplevel.set_min_size(conn, min_width, min_height);
    toplevel.set_max_size(conn, max_width, max_height);
}

fn seat_callback(ctx: EventCtx<State, WlSeat>) {
    if let wl_seat::Event::Capabilities(capabilities) = ctx.event {
        ctx.state.capabilities.seat = true;
        let pointer = capabilities.contains(wl_seat::Capability::Pointer);
        let keyboard = capabilities.contains(wl_seat::Capability::Keyboard);

        if pointer && ctx.state.pointer.is_none() {
            let handle = ctx.proxy.get_pointer(ctx.conn);
            ctx.conn.set_callback_for(handle, pointer_callback);
            ctx.state.pointer = Some(handle);
        } else if !pointer {
            if let Some(handle) = ctx.state.pointer.take() {
                if handle.version() >= 3 {
                    handle.release(ctx.conn);
                }
                ctx.state.pointer_focus = false;
                ctx.state.pointer_enter_serial = None;
                ctx.state.cursor_applied = None;
                ctx.state.cursor_error_shape = None;
                ctx.state.last_pointer = None;
            }
        }

        if keyboard && ctx.state.keyboard.is_none() {
            let handle = ctx.proxy.get_keyboard(ctx.conn);
            ctx.conn.set_callback_for(handle, keyboard_callback);
            ctx.state.keyboard = Some(handle);
        } else if !keyboard {
            if let Some(handle) = ctx.state.keyboard.take() {
                if handle.version() >= 3 {
                    handle.release(ctx.conn);
                }
                ctx.state.keyboard_focus = false;
                reset_key_state(ctx.state);
                reset_modifiers(ctx.state);
                ctx.state.keymap = None;
                ctx.state.keymap_bytes = 0;
                ctx.state.ime_epoch = ctx.state.ime_epoch.wrapping_add(1).max(1);
                if let Some(input) = ctx.state.text_input {
                    if ctx.state.text_input_enabled {
                        input.disable(ctx.conn);
                        input.commit(ctx.conn);
                        ctx.state.text_input_enabled = false;
                    }
                }
                cancel_ime_composition(ctx.state);
                ctx.state.pending_preedit = None;
                ctx.state.pending_commit = None;
                clear_selection_offer(ctx.conn, ctx.state);
            }
        }
    }
}

fn pointer_callback(ctx: EventCtx<State, WlPointer>) {
    let scale = ctx.state.scale;
    match ctx.event {
        wl_pointer::Event::Enter(wl_pointer::EnterArgs {
            serial,
            surface_x,
            surface_y,
            ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            ctx.state.pointer_focus = true;
            ctx.state.pointer_enter_serial = Some(serial);
            ctx.state.cursor_applied = None;
            ctx.state.cursor_error_shape = None;
            let x = surface_x.as_f32() * scale;
            let y = surface_y.as_f32() * scale;
            ctx.state.last_pointer = Some((x, y));
            ctx.state.push_event(RawEvent::MouseMove { x, y });
        }
        wl_pointer::Event::Leave(_) => {
            ctx.state.pointer_focus = false;
            ctx.state.pointer_enter_serial = None;
            ctx.state.cursor_applied = None;
            ctx.state.cursor_error_shape = None;
        }
        wl_pointer::Event::Motion(wl_pointer::MotionArgs {
            surface_x,
            surface_y,
            ..
        }) => {
            let x = surface_x.as_f32() * scale;
            let y = surface_y.as_f32() * scale;
            ctx.state.last_pointer = Some((x, y));
            ctx.state.push_event(RawEvent::MouseMove { x, y });
        }
        wl_pointer::Event::Button(wl_pointer::ButtonArgs {
            serial,
            button,
            state,
            ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            let Some((x, y)) = ctx.state.last_pointer else {
                return;
            };
            let mouse_button = match button {
                0x110 => MouseButton::Left,
                0x111 => MouseButton::Right,
                0x112 => MouseButton::Middle,
                _ => return,
            };
            let mods = ctx.state.keyboard_mods.framework();
            match state {
                wl_pointer::ButtonState::Pressed => {
                    ctx.state.push_event(RawEvent::MouseDown {
                        x,
                        y,
                        button: mouse_button,
                        mods,
                    });
                }
                wl_pointer::ButtonState::Released => {
                    ctx.state.push_event(RawEvent::MouseUp {
                        x,
                        y,
                        button: mouse_button,
                        mods,
                    });
                }
                _ => {}
            }
        }
        wl_pointer::Event::Axis(wl_pointer::AxisArgs { axis, value, .. }) => {
            if axis != wl_pointer::Axis::VerticalScroll {
                return;
            }
            let Some((x, y)) = ctx.state.last_pointer else {
                return;
            };
            let delta = value.as_f32() * 8.0;
            if delta.abs() < f32::EPSILON {
                return;
            }
            ctx.state.push_event(RawEvent::Wheel {
                x,
                y,
                delta,
                mods: ctx.state.keyboard_mods.framework(),
            });
        }
        _ => {}
    }
}

fn handle_key_press(state: &mut State, keycode: u32, now: Instant) {
    let Some(keysym) = keymap::resolve_keysym(state.keymap.as_ref(), keycode, state.keyboard_mods)
    else {
        return;
    };
    if keysym::is_modifier_keysym(keysym) {
        return;
    }
    let repeat = state.pressed_keys.contains_key(&keycode);
    if state.compose.is_composing() || state.compose.starts_with(keysym) {
        state.pressed_keys.insert(keycode, None);
        state.compose_pressed.insert(keycode);
        state.repeat = None;
        if !repeat {
            match state.compose.feed(keysym) {
                ComposeFeed::Consumed | ComposeFeed::Ignored => {}
                ComposeFeed::Commit(text) => {
                    for character in text.chars() {
                        state.push_event(RawEvent::Char { c: character });
                    }
                }
            }
        }
        return;
    }
    let Some(translated) = keymap::translate_keysym(keysym) else {
        return;
    };
    state.pressed_keys.insert(keycode, Some(translated.key));
    let mods = state.keyboard_mods.framework();
    state.push_event(RawEvent::KeyDown {
        key: translated.key,
        mods,
        repeat,
    });
    if !repeat && state.repeat_rate_hz > 0 {
        let delay = state.repeat_delay_ms.max(0) as u64;
        state.repeat = Some(RepeatState {
            keycode,
            next_at: now + Duration::from_millis(delay),
            rate_hz: state.repeat_rate_hz,
        });
    }
}

fn handle_key_release(state: &mut State, keycode: u32) {
    let compose_consumed = state.compose_pressed.remove(&keycode);
    let pressed_key = state.pressed_keys.remove(&keycode).flatten();
    if state.repeat.is_some_and(|repeat| repeat.keycode == keycode) {
        state.repeat = None;
    }
    if compose_consumed {
        return;
    }
    let key = if let Some(key) = pressed_key {
        key
    } else {
        let Some(keysym) =
            keymap::resolve_keysym(state.keymap.as_ref(), keycode, state.keyboard_mods)
        else {
            return;
        };
        if keysym::is_modifier_keysym(keysym) {
            return;
        }
        let Some(translated) = keymap::translate_keysym(keysym) else {
            return;
        };
        translated.key
    };
    state.push_event(RawEvent::KeyUp {
        key,
        mods: state.keyboard_mods.framework(),
    });
}

fn emit_repeat(state: &mut State, now: Instant, out: &mut Vec<RawEvent>) {
    let Some(repeat) = state.repeat else {
        return;
    };
    if repeat.rate_hz <= 0 || now < repeat.next_at {
        return;
    }
    let interval = Duration::from_secs_f64(1.0 / repeat.rate_hz as f64);
    let keycode = repeat.keycode;
    let mods = state.keyboard_mods.framework();
    let Some(keysym) = keymap::resolve_keysym(state.keymap.as_ref(), keycode, state.keyboard_mods)
    else {
        state.repeat = None;
        return;
    };
    if keysym::is_modifier_keysym(keysym) || keysym::is_compose_prefix_keysym(keysym) {
        state.repeat = None;
        return;
    }
    let Some(translated) = keymap::translate_keysym(keysym) else {
        state.repeat = None;
        return;
    };
    out.push(RawEvent::KeyDown {
        key: translated.key,
        mods,
        repeat: true,
    });
    if let Some(stored) = state.pressed_keys.get_mut(&keycode) {
        *stored = Some(translated.key);
    }
    if let Some(current) = state.repeat.as_mut() {
        let mut next = current.next_at + interval;
        if next <= now {
            next = now + interval;
        }
        current.next_at = next;
    }
}

fn keyboard_callback(ctx: EventCtx<State, WlKeyboard>) {
    match ctx.event {
        wl_keyboard::Event::Keymap(wl_keyboard::KeymapArgs { format, fd, size }) => {
            reset_key_state(ctx.state);
            ctx.state.keymap = None;
            ctx.state.keymap_bytes = 0;
            if format != wl_keyboard::KeymapFormat::XkbV1 {
                return;
            }
            match read_keymap(fd, size as usize) {
                Ok(bytes) => match keymap::decode_keymap_bytes(bytes) {
                    Ok(text) => match XkbKeymap::parse(&text) {
                        Ok(parsed) => {
                            ctx.state.keymap = Some(parsed);
                            ctx.state.keymap_bytes = text.len();
                        }
                        Err(error) => {
                            eprintln!(
                                "[y901] Wayland keymap 解析失败，回退内置 US 映射：{error:?}"
                            );
                        }
                    },
                    Err(error) => {
                        eprintln!("[y901] Wayland keymap 编码无效，回退内置 US 映射：{error:?}");
                    }
                },
                Err(error) => {
                    eprintln!("[y901] 读取 Wayland keymap 失败，回退内置 US 映射：{error}");
                }
            }
        }
        wl_keyboard::Event::Enter(wl_keyboard::EnterArgs { serial, .. }) => {
            ctx.state.keyboard_focus = true;
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
                bridge.set_focused(true);
            }
            reset_key_state(ctx.state);
            reset_modifiers(ctx.state);
            ctx.state.ime_epoch = ctx.state.ime_epoch.wrapping_add(1).max(1);
        }
        wl_keyboard::Event::Leave(_) => {
            ctx.state.keyboard_focus = false;
            clear_selection_offer(ctx.conn, ctx.state);
            reset_key_state(ctx.state);
            reset_modifiers(ctx.state);
            ctx.state.ime_epoch = ctx.state.ime_epoch.wrapping_add(1).max(1);
            if let Some(input) = ctx.state.text_input {
                if ctx.state.text_input_enabled {
                    input.disable(ctx.conn);
                    input.commit(ctx.conn);
                    ctx.state.text_input_enabled = false;
                }
            }
            cancel_ime_composition(ctx.state);
            ctx.state.pending_preedit = None;
            ctx.state.pending_commit = None;
        }
        wl_keyboard::Event::Key(wl_keyboard::KeyArgs {
            serial, key, state, ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            if matches!(state, wl_keyboard::KeyState::Pressed) {
                handle_key_press(ctx.state, key, Instant::now());
            } else if matches!(state, wl_keyboard::KeyState::Released) {
                handle_key_release(ctx.state, key);
            }
        }
        wl_keyboard::Event::Modifiers(wl_keyboard::ModifiersArgs {
            serial,
            mods_depressed,
            mods_latched,
            mods_locked,
            group,
            ..
        }) => {
            if let Some(bridge) = &ctx.state.clipboard {
                bridge.update_serial(serial);
            }
            ctx.state.keyboard_mods =
                ModifierState::new(mods_depressed, mods_latched, mods_locked, group);
        }
        wl_keyboard::Event::RepeatInfo(wl_keyboard::RepeatInfoArgs { rate, delay }) => {
            ctx.state.repeat_rate_hz = rate.max(0);
            ctx.state.repeat_delay_ms = delay.max(0);
            if let Some(repeat) = ctx.state.repeat.as_mut() {
                repeat.rate_hz = rate.max(0);
            }
        }
        _ => {}
    }
}

fn data_device_callback(ctx: EventCtx<State, WlDataDevice>) {
    match ctx.event {
        wl_data_device::Event::DataOffer(id) => {
            ctx.conn
                .set_callback_for(id, |offer_ctx: EventCtx<State, WlDataOffer>| {
                    if let wl_data_offer::Event::Offer(mime_type) = offer_ctx.event {
                        offer_ctx
                            .state
                            .offer_mimes
                            .entry(offer_ctx.proxy.id())
                            .or_default()
                            .push(mime_type.to_string_lossy().into_owned());
                    }
                });
            ctx.state.offers.insert(id.id(), id);
            ctx.state.offer_mimes.insert(id.id(), Vec::new());
        }
        wl_data_device::Event::Selection(id) => {
            if let Some(previous) = ctx.state.selection_offer.take() {
                previous.destroy(ctx.conn);
                ctx.state.offers.remove(&previous.id());
                ctx.state.offer_mimes.remove(&previous.id());
            }
            ctx.state.selection_mimes.clear();
            if let Some(id) = id {
                let Some(offer) = ctx.state.offers.get(&id).copied() else {
                    if let Some(bridge) = &ctx.state.clipboard {
                        bridge.on_selection_cleared();
                    }
                    return;
                };
                let mimes = ctx.state.offer_mimes.remove(&id).unwrap_or_default();
                ctx.state.selection_mimes = mimes.clone();
                ctx.state.selection_offer = Some(offer);
                if let Some(bridge) = &ctx.state.clipboard {
                    bridge.on_selection(&mimes);
                }
            } else if let Some(bridge) = &ctx.state.clipboard {
                bridge.on_selection_cleared();
            }
        }
        wl_data_device::Event::Enter(wl_data_device::EnterArgs {
            serial, x, y, id, ..
        }) => {
            if let Some(previous) = ctx.state.dnd_offer.take() {
                previous.destroy(ctx.conn);
                ctx.state.offers.remove(&previous.id());
                ctx.state.offer_mimes.remove(&previous.id());
            }
            ctx.state.dnd_position = (x.as_f32() * ctx.state.scale, y.as_f32() * ctx.state.scale);
            ctx.state.dnd_mimes = id
                .and_then(|id| {
                    ctx.state.dnd_offer = ctx.state.offers.get(&id).copied();
                    ctx.state.offer_mimes.remove(&id)
                })
                .unwrap_or_default();
            if let (Some(offer), Some(mime)) = (
                ctx.state.dnd_offer,
                preferred_uri_mime(&ctx.state.dnd_mimes),
            ) {
                offer.accept(ctx.conn, serial, Some(mime));
            }
        }
        wl_data_device::Event::Motion(wl_data_device::MotionArgs { x, y, .. }) => {
            ctx.state.dnd_position = (x.as_f32() * ctx.state.scale, y.as_f32() * ctx.state.scale);
        }
        wl_data_device::Event::Leave => {
            if let Some(offer) = ctx.state.dnd_offer.take() {
                offer.destroy(ctx.conn);
                ctx.state.offers.remove(&offer.id());
                ctx.state.offer_mimes.remove(&offer.id());
            }
            ctx.state.dnd_mimes.clear();
        }
        wl_data_device::Event::Drop => {
            if let Some(offer) = ctx.state.dnd_offer.take() {
                ctx.state.offers.remove(&offer.id());
                ctx.state.offer_mimes.remove(&offer.id());
                if let Some(mime) = preferred_uri_mime(&ctx.state.dnd_mimes) {
                    match create_pipe() {
                        Ok((read_fd, write_fd)) => {
                            offer.receive(ctx.conn, mime, write_fd);
                            offer.finish(ctx.conn);
                            offer.destroy(ctx.conn);
                            let tx = ctx.state.drop_tx.clone();
                            let (x, y) = ctx.state.dnd_position;
                            let _ = std::thread::Builder::new()
                                .name("y901-wayland-drop".to_string())
                                .spawn(move || {
                                    let bytes = read_all_fd(read_fd, 1024 * 1024);
                                    let paths = crate::clipboard::uri_list_to_paths(&bytes);
                                    if !paths.is_empty() {
                                        let _ = tx.send(FileDropResult { paths, x, y });
                                    }
                                });
                        }
                        Err(error) => eprintln!("[y901] Wayland 拖放 pipe 失败：{error}"),
                    }
                } else {
                    offer.destroy(ctx.conn);
                }
            }
            ctx.state.dnd_mimes.clear();
        }
        _ => {}
    }
}

fn data_source_callback(ctx: EventCtx<State, WlDataSource>) {
    match ctx.event {
        wl_data_source::Event::Send(args) => {
            let Some(entry) = ctx.state.clipboard_sources.get(&ctx.proxy.id()) else {
                drop(args.fd);
                return;
            };
            crate::clipboard::write_pipe_async(args.fd, Arc::clone(&entry.text));
        }
        wl_data_source::Event::Cancelled => {
            if let Some(entry) = ctx.state.clipboard_sources.remove(&ctx.proxy.id()) {
                ctx.proxy.destroy(ctx.conn);
                if let Some(bridge) = &ctx.state.clipboard {
                    bridge.on_owned_cancelled(entry.generation);
                }
            }
        }
        _ => {}
    }
}

fn text_input_callback(ctx: EventCtx<State, ZwpTextInputV3>) {
    match ctx.event {
        zwp_text_input_v3::Event::Enter { .. } => {
            ctx.state.pending_preedit = None;
            ctx.state.pending_commit = None;
        }
        zwp_text_input_v3::Event::Leave { .. } => {
            ctx.state.pending_preedit = None;
            ctx.state.pending_commit = None;
            cancel_ime_composition(ctx.state);
        }
        zwp_text_input_v3::Event::PreeditString(zwp_text_input_v3::PreeditStringArgs {
            text,
            ..
        }) => {
            ctx.state.pending_preedit = Some(
                text.map(|text| text.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
        zwp_text_input_v3::Event::CommitString(text) => {
            ctx.state.pending_commit = Some(
                text.map(|text| text.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
        zwp_text_input_v3::Event::Done(_) => {
            let epoch = ctx.state.ime_epoch;
            if let Some(text) = ctx.state.pending_preedit.take() {
                ctx.state.ime_composition_active = !text.is_empty();
                ctx.state.push_event(RawEvent::Ime {
                    text,
                    composition: true,
                    epoch,
                });
            }
            if let Some(text) = ctx.state.pending_commit.take() {
                if !text.is_empty() {
                    ctx.state.ime_composition_active = false;
                    ctx.state.push_event(RawEvent::Ime {
                        text,
                        composition: false,
                        epoch,
                    });
                }
            }
        }
        _ => {}
    }
}

fn presentation_feedback_callback(ctx: EventCtx<State, WpPresentationFeedback>) {
    match ctx.event {
        wp_presentation_feedback::Event::SyncOutput(_) => {}
        wp_presentation_feedback::Event::Presented(args) => {
            record_presentation_presented(ctx.state, ctx.proxy.id(), args);
        }
        wp_presentation_feedback::Event::Discarded => {
            record_presentation_discarded(ctx.state, ctx.proxy.id());
        }
        _ => {}
    }
}

fn record_presentation_presented(
    state: &mut State,
    feedback_id: wayrs_client::core::ObjectId,
    args: wp_presentation_feedback::PresentedArgs,
) {
    let submitted = state.presentation_pending.remove(&feedback_id).flatten();
    state.presentation_presented = state.presentation_presented.saturating_add(1);
    state.presentation_last_sequence = ((args.seq_hi as u64) << 32) | args.seq_lo as u64;
    state.presentation_last_flags = u32::from(args.flags);
    state.presentation_last_refresh_ns = Some(args.refresh);
    state.presentation_last_latency_ns = match (
        submitted,
        presentation_timestamp_ns(args.tv_sec_hi, args.tv_sec_lo, args.tv_nsec),
    ) {
        (Some(submitted), Some(presented)) if presented >= submitted => Some(presented - submitted),
        (Some(_), Some(_)) => {
            eprintln!(
                "[y901] Wayland presentation clock 异常：presented 早于提交时间，忽略本次延迟"
            );
            None
        }
        _ => None,
    };
}

fn record_presentation_discarded(state: &mut State, feedback_id: wayrs_client::core::ObjectId) {
    state.presentation_pending.remove(&feedback_id);
    state.presentation_discarded = state.presentation_discarded.saturating_add(1);
}

fn presentation_timestamp_ns(tv_sec_hi: u32, tv_sec_lo: u32, tv_nsec: u32) -> Option<u64> {
    if tv_nsec >= 1_000_000_000 {
        return None;
    }
    let seconds = ((tv_sec_hi as u64) << 32) | tv_sec_lo as u64;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|ns| ns.checked_add(tv_nsec as u64))
}

fn presentation_clock_now_ns(clock_id: u32) -> Option<u64> {
    if clock_id > i32::MAX as u32 {
        return None;
    }
    let mut timestamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_gettime(clock_id as libc::clockid_t, &mut timestamp) };
    if rc != 0
        || timestamp.tv_sec < 0
        || timestamp.tv_nsec < 0
        || timestamp.tv_nsec >= 1_000_000_000
    {
        return None;
    }
    (timestamp.tv_sec as u64)
        .checked_mul(1_000_000_000)?
        .checked_add(timestamp.tv_nsec as u64)
}

fn preferred_uri_mime(mimes: &[String]) -> Option<std::ffi::CString> {
    let mime = mimes
        .iter()
        .find(|mime| mime.split(';').next() == Some("text/uri-list"))
        .cloned()?;
    std::ffi::CString::new(mime).ok()
}

/// 解析 `xdg_toplevel.configure` 的 `states` 数组。
///
/// Wayland 数组是小端/本机字节序的 u32 列表；当前只关心
/// `maximized`(1) 与 `fullscreen`(2) 两个状态位。
fn decode_toplevel_states(states: &[u8]) -> (bool, bool) {
    let mut maximized = false;
    let mut fullscreen = false;
    for chunk in states.chunks_exact(4) {
        match u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) {
            1 => maximized = true,
            2 => fullscreen = true,
            _ => {}
        }
    }
    (maximized, fullscreen)
}

fn create_pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [0i32; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn read_all_fd(fd: OwnedFd, limit: usize) -> Vec<u8> {
    use std::io::Read;
    let mut file = std::fs::File::from(fd);
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = limit.saturating_sub(bytes.len());
                bytes.extend_from_slice(&buf[..n.min(remaining)]);
                if bytes.len() >= limit {
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    bytes
}

fn read_keymap(fd: OwnedFd, size: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    if size == 0 {
        return Err("keymap 大小为 0".to_string());
    }
    if size > keymap::MAX_KEYMAP_BYTES {
        return Err(format!(
            "keymap 大小 {size} 超过上限 {}",
            keymap::MAX_KEYMAP_BYTES
        ));
    }
    let mut file = std::fs::File::from(fd);
    let mut bytes = vec![0u8; size];
    let mut read = 0usize;
    while read < size {
        match file.read(&mut bytes[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("读取 keymap 失败：{error}")),
        }
    }
    if read != size {
        return Err(format!("keymap 截断：期望 {size} 字节，实际 {read} 字节"));
    }
    Ok(bytes)
}

fn build_soft(
    width: u32,
    height: u32,
    dpi_scale: f32,
    font: &y901_runtime::FontConfig,
    theme: Option<Theme>,
) -> Result<SoftBackend, String> {
    let physical_font = (font.size() * dpi_scale).max(1.0);
    let (cw, ch) = y901_render::cell_metrics_for(physical_font);
    let cell = Size::new(cw, ch);
    let family = font.family();
    let primary = y901_render::resolve_font_path(family);
    let mut engine = MyFontEngine::new(y901_render::load_font(&primary)?, physical_font, cell)?
        .with_font_selection(
            y901_ui::FontFamily::new(family),
            y901_ui::FontWeight::NORMAL,
            y901_ui::FontStyle::Normal,
        );
    let mut registered = 0usize;
    for path in y901_render::platform_fallback_paths() {
        if path == primary {
            continue;
        }
        if let Ok(bytes) = y901_render::load_font(&path) {
            if engine.push_fallback(bytes) {
                registered += 1;
            }
        }
    }
    if registered > 0 {
        eprintln!("[y901] Wayland 已注册 {registered} 个回退字体面");
    }
    let engine: Box<dyn y901_render::FontEngine> = Box::new(engine);
    let mut soft = SoftBackend::new(width, height, engine, cell, theme)?;
    soft.set_dpi_scale(dpi_scale);
    Ok(soft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::process::Command as ProcessCommand;

    use y901_ui::layout::LayoutCache;
    use y901_ui::{
        Command, Constraints, Flex, Key, Modifiers, Rect, RenderCtx, TextMetrics, Widget,
    };

    const KEYMAP_TEST_DE: &str = r#"
    xkb_keymap {
        xkb_keycodes "test" {
            <ESC> = 9;
            <AE12> = 21;
            <AD01> = 24;
            <AD03> = 26;
            <LFSH> = 50;
            <RALT> = 108;
        };
        xkb_types "test" {
            virtual_modifiers LevelThree;
            type "ONE_LEVEL" { modifiers= none; };
            type "TWO_LEVEL" { modifiers= Shift; map[Shift]= 2; };
            type "ALPHABETIC" {
                modifiers= Shift+Lock;
                map[Shift]= 2;
                map[Lock]= 2;
            };
            type "FOUR_LEVEL_SEMIALPHABETIC" {
                modifiers= Shift+Lock+LevelThree;
                map[Shift]= 2;
                map[Lock]= 2;
                map[LevelThree]= 3;
                map[Shift+LevelThree]= 4;
                map[Lock+LevelThree]= 3;
                preserve[Lock+LevelThree]= Lock;
                map[Shift+Lock+LevelThree]= 4;
                preserve[Shift+Lock+LevelThree]= Lock;
            };
        };
        xkb_compatibility "test" {};
        xkb_symbols "test" {
            key <ESC> { [ Escape ] };
            key <AE12> { [ dead_acute, dead_grave ] };
            key <AD01> { [ q, Q, at, Greek_OMEGA ] };
            key <AD03> { [ e, E, EuroSign, EuroSign ] };
            key <LFSH> { [ Shift_L ] };
            key <RALT> { type= "ONE_LEVEL", [ ISO_Level3_Shift ] };
        };
    };
    "#;

    const SHIFT: u32 = 1 << 0;
    const LOCK: u32 = 1 << 1;
    const LEVEL3: u32 = 1 << 7;

    fn test_state(keymap: Option<XkbKeymap>) -> State {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.keymap = keymap;
        state.repeat_delay_ms = 0;
        state
    }

    fn click_key(state: &mut State, keycode: u32, now: Instant) {
        handle_key_press(state, keycode, now);
        handle_key_release(state, keycode);
    }

    fn assert_click_char(
        state: &mut State,
        keycode: u32,
        expected: char,
        expected_mods: Modifiers,
    ) {
        state.events.clear();
        let now = Instant::now();
        handle_key_press(state, keycode, now);
        handle_key_release(state, keycode);
        assert_eq!(
            state.events,
            vec![
                RawEvent::KeyDown {
                    key: Key::Char(expected),
                    mods: expected_mods,
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char(expected),
                    mods: expected_mods,
                },
            ]
        );
    }

    struct NoopHost;

    impl Host for NoopHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    struct CursorGrid {
        id: &'static str,
        rect: Rect,
    }

    impl CursorGrid {
        fn new(id: &'static str) -> Self {
            Self {
                id,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for CursorGrid {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.max
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn cursor_at(&self, pos: Pos) -> Cursor {
            let column = (((pos.x - self.rect.x) / (self.rect.w / 3.0).max(1.0)) as usize).min(2);
            let row = usize::from(pos.y >= self.rect.y + self.rect.h * 0.5);
            match (row, column) {
                (0, 0) => Cursor::Default,
                (0, 1) => Cursor::Pointer,
                (0, 2) => Cursor::Text,
                (1, 0) => Cursor::ResizeHorizontal,
                (1, 1) => Cursor::ResizeVertical,
                _ => Cursor::Grab,
            }
        }
    }

    fn xdotool(args: &[&str]) -> String {
        let output = ProcessCommand::new("xdotool")
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("真实 Wayland 光标冒烟需要 xdotool：{error}"));
        assert!(
            output.status.success(),
            "xdotool {:?} 失败：{}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn weston_x11_window() -> (String, u32, u32) {
        let ids = xdotool(&["search", "--onlyvisible", "--class", "Weston Compositor"]);
        let id = ids
            .lines()
            .next()
            .expect("未找到 Weston 的 X11 后端窗口")
            .to_string();
        let geometry = xdotool(&["getwindowgeometry", "--shell", &id]);
        let mut width = None;
        let mut height = None;
        for line in geometry.lines() {
            if let Some(value) = line.strip_prefix("WIDTH=") {
                width = value.trim().parse::<u32>().ok();
            }
            if let Some(value) = line.strip_prefix("HEIGHT=") {
                height = value.trim().parse::<u32>().ok();
            }
        }
        (
            id,
            width.expect("xdotool 未返回 Weston 窗口宽度"),
            height.expect("xdotool 未返回 Weston 窗口高度"),
        )
    }

    fn cursor_base_hotspot(cursor: Cursor) -> (i32, i32) {
        match cursor {
            Cursor::Default => (2, 2),
            Cursor::Pointer => (11, 2),
            Cursor::Text | Cursor::ResizeHorizontal | Cursor::ResizeVertical | Cursor::Grab => {
                (12, 12)
            }
        }
    }

    fn wait_for_cursor_shape(window: &mut WaylandWindow, tree: &mut UiTree, expected: Cursor) {
        let mut host = NoopHost;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待 {expected:?} 光标时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            window.after_frame(tree, &mut host);
            if window.state.pointer_focus
                && window.state.cursor_applied == Some(expected)
                && window.cursor_surfaces[cursor::cursor_index(expected)].is_some()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "4 秒内未应用 {expected:?} 光标：caps={:?} last={:?} applied={:?}",
                window.capabilities(),
                window.state.last_pointer,
                window.state.cursor_applied
            );
        }
        let caps = window.capabilities();
        assert_eq!(caps.cursor_shape, Some(expected));
        let surface = window.cursor_surfaces[cursor::cursor_index(expected)]
            .as_ref()
            .expect("已应用光标必须保留对应表面");
        let target_size = 24u32 * window.cursor_scale;
        assert!(target_size <= 256, "Xvfb 冒烟不应进入 256px 上限");
        assert_eq!(
            (surface.buffer.width, surface.buffer.height),
            (target_size, target_size)
        );
        assert_eq!(
            (surface.hotspot_x, surface.hotspot_y),
            cursor_base_hotspot(expected)
        );
    }

    fn wait_for_frame_ack(window: &mut WaylandWindow) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && window.capabilities().frames_acknowledged == 0 {
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待首帧回调时窗口被强制关闭：{:?}",
                window.capabilities()
            );
        }
        assert!(
            window.capabilities().frames_acknowledged >= 1,
            "3 秒内未收到首帧 frame callback：{:?}",
            window.capabilities()
        );
    }

    fn is_key_or_text_event(event: &RawEvent) -> bool {
        matches!(
            event,
            RawEvent::KeyDown { .. } | RawEvent::KeyUp { .. } | RawEvent::Char { .. }
        )
    }

    fn settle_key_events(window: &mut WaylandWindow, duration: Duration) -> Vec<RawEvent> {
        let deadline = Instant::now() + duration;
        let mut events = Vec::new();
        while Instant::now() < deadline {
            if let Some(batch) = window.wait_events(10) {
                events.extend(batch.into_iter().filter(is_key_or_text_event));
            }
            assert!(
                !window.take_forced_close(),
                "等待键盘事件时窗口被强制关闭：{:?}",
                window.capabilities()
            );
        }
        events
    }

    fn collect_key_events(
        window: &mut WaylandWindow,
        minimum: usize,
        timeout: Duration,
    ) -> Vec<RawEvent> {
        let deadline = Instant::now() + timeout;
        let mut events = Vec::new();
        loop {
            if let Some(batch) = window.wait_events(20) {
                events.extend(batch.into_iter().filter(is_key_or_text_event));
            }
            assert!(
                !window.take_forced_close(),
                "等待键盘事件时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            if events.len() >= minimum
                && window.state.pressed_keys.is_empty()
                && window.state.compose_pressed.is_empty()
            {
                events.extend(settle_key_events(window, Duration::from_millis(60)));
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "等待键盘事件超时：events={events:?} caps={:?}",
                window.capabilities()
            );
        }
    }

    fn wait_for_german_keyboard_focus(window: &mut WaylandWindow) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = window.wait_events(20);
            assert!(
                !window.take_forced_close(),
                "等待键盘焦点时窗口被强制关闭：{:?}",
                window.capabilities()
            );
            if window.state.keyboard_focus
                && window.state.keymap.is_some()
                && window.state.keymap_bytes > 0
                && window
                    .state
                    .keymap
                    .as_ref()
                    .and_then(|keymap| {
                        keymap::resolve_keysym(Some(keymap), 44, ModifierState::default())
                    })
                    .and_then(crate::keysym::keysym_to_char)
                    == Some('y')
            {
                return;
            }
        }
        panic!(
            "5 秒内未获得键盘焦点与 German keymap：caps={:?} keymap_loaded={}",
            window.capabilities(),
            window.state.keymap.is_some()
        );
    }

    fn present_first_frame(window: &mut WaylandWindow, title: &str) {
        let mut tree = UiTree::new(Box::new(Flex::column(title)));
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("首帧渲染失败"),
            RenderOutcome::Presented,
            "{title} 首帧必须真正提交"
        );
    }

    fn clipboard_bridge(window: &WaylandWindow) -> Arc<crate::clipboard::ClipboardBridge> {
        Arc::clone(
            window
                .state
                .clipboard
                .as_ref()
                .expect("窗口没有登记剪贴板桥"),
        )
    }

    #[test]
    fn wake_pipe_notifies_and_drains_repeatedly() {
        let wake = WakePipe::new().expect("创建唤醒 pipe");
        let (read_fd, _) = wake.as_raw_fds();
        let mut fd = libc::pollfd {
            fd: read_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        for _ in 0..3 {
            assert_eq!(unsafe { libc::poll(&mut fd, 1, 0) }, 0);
            wake.wake();
            assert_eq!(
                unsafe { libc::poll(&mut fd, 1, 1000) },
                1,
                "wake 必须让 poll 就绪"
            );
            wake.drain();
            assert_eq!(
                unsafe { libc::poll(&mut fd, 1, 0) },
                0,
                "drain 后不应遗留可读字节"
            );
        }
    }

    #[test]
    fn physical_dimensions_round_and_reject_oversized_surfaces() {
        assert_eq!(physical_dimensions(800, 600, 1.0), Ok((800, 600)));
        assert_eq!(physical_dimensions(800, 600, 1.25), Ok((1000, 750)));
        assert_eq!(physical_dimensions(0, 0, 1.0), Ok((1, 1)));
        assert_eq!(
            physical_dimensions(100, 50, f32::NAN),
            Ok((100, 50)),
            "非法缩放应回退到 1.0，而不是 panic 或产生 0 尺寸"
        );
        assert_eq!(physical_dimensions(16384, 1, 1.0), Ok((16384, 1)));
        let error = physical_dimensions(16385, 1, 1.0).expect_err("必须拒绝超限表面");
        assert!(error.contains("16385"), "{error}");
        assert!(error.contains("16384"), "{error}");
    }

    #[test]
    fn effective_scale_prefers_fractional_then_integer_output() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        state.output_scale = 2;
        assert_eq!(state.effective_scale(), 2.0);

        state.fractional_scale = Some(1.5);
        assert_eq!(state.effective_scale(), 1.5);

        state.fractional_scale = Some(0.5);
        assert_eq!(
            state.effective_scale(),
            2.0,
            "低于 1.0 的 fractional scale 不可信，应回退到 output scale"
        );

        state.output_scale = 0;
        state.fractional_scale = None;
        assert_eq!(state.effective_scale(), 1.0);
    }

    #[test]
    fn toplevel_states_decode_maximized_and_fullscreen() {
        assert_eq!(decode_toplevel_states(&[]), (false, false));

        let maximized = 1u32.to_ne_bytes();
        assert_eq!(decode_toplevel_states(&maximized), (true, false));

        let fullscreen = 2u32.to_ne_bytes();
        assert_eq!(decode_toplevel_states(&fullscreen), (false, true));

        let both = [1u32.to_ne_bytes(), 2u32.to_ne_bytes(), 7u32.to_ne_bytes()].concat();
        assert_eq!(decode_toplevel_states(&both), (true, true));

        assert_eq!(
            decode_toplevel_states(&[1, 0, 0]),
            (false, false),
            "不完整的状态数组应被忽略，而不是越界读取"
        );
    }

    fn test_feedback_id(raw: u32) -> wayrs_client::core::ObjectId {
        wayrs_client::core::ObjectId(
            std::num::NonZeroU32::new(raw).expect("feedback object id 必须非零"),
        )
    }

    #[test]
    fn presentation_timestamp_combines_high_low_seconds_and_validates_nsec() {
        let seconds = (1u64 << 32) | 2;
        assert_eq!(
            presentation_timestamp_ns(1, 2, 3),
            Some(seconds * 1_000_000_000 + 3)
        );
        assert_eq!(presentation_timestamp_ns(0, 0, 0), Some(0));
        assert_eq!(
            presentation_timestamp_ns(0, 1, 1_000_000_000),
            None,
            "tv_nsec 达到 1 秒必须拒绝，而不是接受非法时间戳"
        );
        assert_eq!(
            presentation_timestamp_ns(u32::MAX, u32::MAX, 999_999_999),
            None,
            "溢出 u64 纳秒的时间戳必须返回 None"
        );
    }

    #[test]
    fn presentation_clock_now_reads_monotonic_clock_and_rejects_out_of_range_ids() {
        let now = presentation_clock_now_ns(libc::CLOCK_MONOTONIC as u32)
            .expect("CLOCK_MONOTONIC 必须可读");
        assert!(now > 0);
        assert_eq!(presentation_clock_now_ns(u32::MAX), None);
    }

    #[test]
    fn presentation_feedback_records_presented_and_discarded_stats() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let presented_id = test_feedback_id(10);
        let discarded_id = test_feedback_id(11);
        state.presentation_pending.insert(presented_id, Some(1_000));
        state.presentation_pending.insert(discarded_id, Some(2_000));

        record_presentation_presented(
            &mut state,
            presented_id,
            wp_presentation_feedback::PresentedArgs {
                tv_sec_hi: 0,
                tv_sec_lo: 0,
                tv_nsec: 1_250,
                refresh: 16_666_667,
                seq_hi: 3,
                seq_lo: 7,
                flags: wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock,
            },
        );
        assert_eq!(state.presentation_presented, 1);
        assert_eq!(state.presentation_discarded, 0);
        assert_eq!(state.presentation_last_latency_ns, Some(250));
        assert_eq!(state.presentation_last_refresh_ns, Some(16_666_667));
        assert_eq!(state.presentation_last_sequence, (3u64 << 32) | 7);
        assert_eq!(state.presentation_last_flags, 0x3);
        assert!(!state.presentation_pending.contains_key(&presented_id));

        record_presentation_discarded(&mut state, discarded_id);
        assert_eq!(state.presentation_discarded, 1);
        assert!(state.presentation_pending.is_empty());
    }

    #[test]
    fn presentation_feedback_without_submit_time_keeps_latency_unknown() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let feedback_id = test_feedback_id(12);
        state.presentation_pending.insert(feedback_id, None);

        record_presentation_presented(
            &mut state,
            feedback_id,
            wp_presentation_feedback::PresentedArgs {
                tv_sec_hi: 0,
                tv_sec_lo: 0,
                tv_nsec: 1_000,
                refresh: 0,
                seq_hi: 0,
                seq_lo: 0,
                flags: wp_presentation_feedback::Kind::empty(),
            },
        );
        assert_eq!(state.presentation_presented, 1);
        assert_eq!(state.presentation_last_latency_ns, None);
        assert!(state.presentation_pending.is_empty());
    }

    #[test]
    fn presentation_feedback_rejects_timestamp_earlier_than_submit_time() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let feedback_id = test_feedback_id(13);
        state.presentation_pending.insert(feedback_id, Some(2_000));

        record_presentation_presented(
            &mut state,
            feedback_id,
            wp_presentation_feedback::PresentedArgs {
                tv_sec_hi: 0,
                tv_sec_lo: 0,
                tv_nsec: 1_999,
                refresh: 16_666_667,
                seq_hi: 0,
                seq_lo: 0,
                flags: wp_presentation_feedback::Kind::empty(),
            },
        );
        assert_eq!(state.presentation_presented, 1);
        assert_eq!(state.presentation_last_latency_ns, None);
        assert_eq!(state.presentation_last_refresh_ns, Some(16_666_667));
        assert!(state.presentation_pending.is_empty());
    }

    #[test]
    fn ime_cancel_emits_one_empty_composition_and_advances_epoch() {
        let (tx, _rx) = mpsc::channel();
        let mut state = State::new(tx);
        let before = state.ime_epoch;
        state.ime_composition_active = true;
        cancel_ime_composition(&mut state);
        assert_eq!(state.events.len(), 1);
        assert!(matches!(
            &state.events[0],
            RawEvent::Ime {
                text,
                composition: true,
                epoch,
            } if text.is_empty() && *epoch == before + 1
        ));
        cancel_ime_composition(&mut state);
        assert_eq!(state.events.len(), 1, "取消必须幂等，不能每帧重复排队");
    }

    #[test]
    fn drag_accepts_only_uri_list_mime_types() {
        let uri = preferred_uri_mime(&["text/uri-list;charset=utf-8".to_string()])
            .expect("charset 变体必须被接受");
        assert_eq!(uri.as_bytes(), b"text/uri-list;charset=utf-8");
        assert!(preferred_uri_mime(&["text/plain;charset=utf-8".to_string()]).is_none());
        assert!(preferred_uri_mime(&["image/png".to_string()]).is_none());
    }

    #[test]
    fn keyboard_translates_non_us_layout_with_modifiers() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };

        assert_click_char(&mut state, 16, 'q', none);
        state.keyboard_mods = ModifierState::new(SHIFT, 0, 0, 0);
        assert_click_char(&mut state, 16, 'Q', shift);
        state.keyboard_mods = ModifierState::new(LEVEL3, 0, 0, 0);
        assert_click_char(&mut state, 16, '@', none);
        assert_click_char(&mut state, 18, '€', none);
        state.keyboard_mods = ModifierState::new(SHIFT | LEVEL3, 0, 0, 0);
        assert_click_char(&mut state, 16, 'Ω', shift);
        state.keyboard_mods = ModifierState::new(0, 0, LOCK, 0);
        assert_click_char(&mut state, 16, 'Q', none);
        assert_click_char(&mut state, 18, 'E', none);
        state.keyboard_mods = ModifierState::new(LEVEL3, 0, LOCK, 0);
        assert_click_char(&mut state, 16, '@', none);
        assert_click_char(&mut state, 18, '€', none);
        state.keyboard_mods = ModifierState::new(SHIFT, 0, LOCK, 0);
        assert_click_char(&mut state, 16, 'q', shift);
    }

    #[test]
    fn keyboard_dead_key_compose_commits_and_swallows_releases() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        state.compose = ComposeState::from_test_source(r#"<dead_acute> <e> : "e\u0301""#);
        let now = Instant::now();

        handle_key_press(&mut state, 13, now);
        assert!(state.events.is_empty(), "dead key 不能产生 KeyDown");
        assert!(state.compose.is_composing());
        assert!(state.repeat.is_none(), "dead key 不能进入自动重复");
        assert!(state.compose_pressed.contains(&13));

        handle_key_press(&mut state, 13, now + Duration::from_millis(500));
        assert!(
            state.events.is_empty(),
            "重复按下 dead key 不能重复提交或取消"
        );
        assert!(state.compose.is_composing());

        handle_key_release(&mut state, 13);
        assert!(state.events.is_empty(), "dead key 的 KeyUp 必须被吞掉");
        assert!(state.compose.is_composing(), "释放前缀不能取消序列");
        assert!(!state.compose_pressed.contains(&13));

        handle_key_press(&mut state, 42, now);
        handle_key_release(&mut state, 42);
        assert!(state.events.is_empty(), "修饰键不能生成 KeyDown/KeyUp");
        assert!(state.compose.is_composing(), "修饰键不能取消 Compose");

        handle_key_press(&mut state, 18, now);
        assert_eq!(
            state.events,
            vec![RawEvent::Char { c: 'e' }, RawEvent::Char { c: '\u{0301}' },],
            "多 scalar Compose 结果按顺序逐字符提交，不能产生 KeyDown"
        );
        assert!(state.compose_pressed.contains(&18));
        assert!(!state.compose.is_composing());

        state.events.clear();
        handle_key_release(&mut state, 18);
        assert!(state.events.is_empty(), "Compose 目标键的 KeyUp 必须被吞掉");
        assert!(state.pressed_keys.is_empty());
        assert!(state.compose_pressed.is_empty());
    }

    #[test]
    fn keyboard_compose_cancel_swallows_cancel_key() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        state.compose = ComposeState::from_test_source(r#"<dead_acute> <e> : "é""#);
        let now = Instant::now();

        handle_key_press(&mut state, 13, now);
        handle_key_release(&mut state, 13);
        assert!(state.compose.is_composing());

        handle_key_press(&mut state, 1, now);
        assert!(state.events.is_empty(), "取消序列的 Esc 不能泄漏为 KeyDown");
        assert!(state.compose_pressed.contains(&1));
        assert!(!state.compose.is_composing());
        handle_key_release(&mut state, 1);
        assert!(state.events.is_empty(), "取消键的 KeyUp 也必须被吞掉");
    }

    #[test]
    fn keyboard_uses_us_fallback_only_when_keymap_is_absent() {
        let now = Instant::now();

        let mut fallback = test_state(None);
        click_key(&mut fallback, 30, now);
        assert_eq!(
            fallback.events,
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('a'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('a'),
                    mods: Modifiers::default(),
                },
            ]
        );

        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut mapped = test_state(Some(keymap));
        click_key(&mut mapped, 30, now);
        assert!(
            mapped.events.is_empty(),
            "有效 keymap 下未映射键必须返回空，不得偷偷回退 US"
        );
    }

    #[test]
    fn keyboard_repeat_re_resolves_layout_and_stops_for_dead_keys() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        let now = Instant::now();
        state.repeat_rate_hz = 25;
        state.repeat_delay_ms = 0;

        handle_key_press(&mut state, 16, now);
        assert!(state.repeat.is_some());
        state.events.clear();
        state.keyboard_mods = ModifierState::new(SHIFT | LEVEL3, 0, 0, 0);

        let mut repeat_events = Vec::new();
        emit_repeat(&mut state, now, &mut repeat_events);
        assert_eq!(
            repeat_events,
            vec![RawEvent::KeyDown {
                key: Key::Char('Ω'),
                mods: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                repeat: true,
            }],
            "重复事件必须按当前修饰键重新解析布局"
        );

        handle_key_release(&mut state, 16);
        state.events.clear();
        state.repeat = Some(RepeatState {
            keycode: 13,
            next_at: now,
            rate_hz: 25,
        });
        let mut dead_repeat = Vec::new();
        emit_repeat(&mut state, now, &mut dead_repeat);
        assert!(dead_repeat.is_empty(), "dead key 不能被重复提交");
        assert!(state.repeat.is_none());
    }

    #[test]
    fn keyboard_key_up_keeps_the_translation_from_key_down() {
        let keymap = XkbKeymap::parse(KEYMAP_TEST_DE).expect("测试 keymap 应解析成功");
        let mut state = test_state(Some(keymap));
        let now = Instant::now();
        state.keyboard_mods = ModifierState::new(LEVEL3, 0, 0, 0);

        handle_key_press(&mut state, 18, now);
        assert_eq!(
            state.events,
            vec![RawEvent::KeyDown {
                key: Key::Char('€'),
                mods: Modifiers::default(),
                repeat: false,
            }]
        );

        state.events.clear();
        state.keyboard_mods = ModifierState::default();
        handle_key_release(&mut state, 18);
        assert_eq!(
            state.events,
            vec![RawEvent::KeyUp {
                key: Key::Char('€'),
                mods: Modifiers::default(),
            }],
            "修饰键先于主键释放时，KeyUp 必须沿用 KeyDown 的翻译"
        );
        assert!(state.pressed_keys.is_empty());
    }

    #[test]
    fn read_keymap_requires_exact_bounded_bytes() {
        let bytes = b"xkb_keymap {};\0".to_vec();
        let (mut writer, reader) = UnixStream::pair().expect("创建测试 pipe");
        writer.write_all(&bytes).expect("写入测试 keymap");
        writer.shutdown(Shutdown::Write).expect("关闭写端");
        let fd: OwnedFd = reader.into();
        let read = read_keymap(fd, bytes.len()).expect("应读取完整 keymap");
        assert_eq!(read, bytes);
        assert_eq!(
            keymap::decode_keymap_bytes(read),
            Ok("xkb_keymap {};".to_string())
        );

        let (mut writer, reader) = UnixStream::pair().expect("创建截断 pipe");
        writer.write_all(b"abc").expect("写入截断数据");
        writer.shutdown(Shutdown::Write).expect("关闭写端");
        let fd: OwnedFd = reader.into();
        let error = read_keymap(fd, 5).expect_err("短于 size 的 keymap 必须拒绝");
        assert!(error.contains("截断"), "{error}");

        let (_writer, reader) = UnixStream::pair().expect("创建空 pipe");
        let fd: OwnedFd = reader.into();
        assert!(read_keymap(fd, 0)
            .expect_err("size 为 0 必须拒绝")
            .contains('0'));

        let (_writer, reader) = UnixStream::pair().expect("创建超限 pipe");
        let fd: OwnedFd = reader.into();
        let error =
            read_keymap(fd, keymap::MAX_KEYMAP_BYTES + 1).expect_err("超过上限的 keymap 必须拒绝");
        assert!(error.contains("上限"), "{error}");
    }

    /// 真实 compositor 冒烟测试：建窗、首帧上屏、收到 frame callback。
    ///
    /// 默认忽略；由 `scripts/wayland-smoke.sh` 在 Weston 下显式运行。
    #[test]
    #[ignore = "需要真实 Wayland compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_presents_first_frame_and_acknowledges_callback() {
        let options = Options::new("Y901 Wayland smoke", 320, 200);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        let caps = window.capabilities();
        assert!(caps.configure_acks >= 1, "没有收到初始 configure：{caps:?}");
        assert!(caps.compositor_version >= 1);
        assert!(caps.xdg_wm_base_version >= 1);

        let mut tree = UiTree::new(Box::new(Flex::column("root")));
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();

        let outcome = window.render(&mut tree).expect("首帧渲染失败");
        assert_eq!(
            outcome,
            RenderOutcome::Presented,
            "首帧应真正提交，而不是被跳过或无限重试"
        );

        let caps = window.capabilities();
        assert!(
            caps.presentation,
            "Weston headless 冒烟要求 compositor 提供 wp_presentation：{:?}",
            caps
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let caps = window.capabilities();
            if caps.frames_acknowledged > 0 && caps.presentation_presented > 0 {
                break;
            }
            let events = window.wait_events(50).unwrap_or_default();
            assert!(
                !window.take_forced_close(),
                "等待 frame callback 时窗口被强制关闭：{:?}",
                events
            );
        }
        let caps = window.capabilities();
        assert!(
            caps.frames_acknowledged >= 1,
            "3 秒内未收到 frame callback：{caps:?}"
        );
        assert!(
            caps.presentation_clock_id.is_some(),
            "启用 wp_presentation 后必须收到 clock_id：{caps:?}"
        );
        assert!(
            caps.presentation_presented >= 1,
            "3 秒内未收到 wp_presentation_feedback.presented：{caps:?}"
        );
        assert_eq!(
            caps.presentation_discarded, 0,
            "首帧不应被 compositor 丢弃：{caps:?}"
        );
        assert!(
            caps.presentation_last_refresh_ns.is_some(),
            "presented 后必须记录刷新周期（即使为 0）：{caps:?}"
        );
        assert!(
            caps.presentation_last_latency_ns.is_some(),
            "clock_id 与首帧提交时间齐备时必须计算出呈现延迟：{caps:?}"
        );
        assert!(
            window.state.presentation_pending.is_empty(),
            "presented 后必须清理对应 feedback 待定项"
        );
    }

    /// 需要 compositor 提供 `wl_seat`；Weston headless 后端没有 seat，
    /// 应在 Xvfb + Weston X11 后端下运行。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_exposes_pointer_and_keyboard_when_seat_present() {
        let options = Options::new("Y901 Wayland seat smoke", 320, 200);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let caps = window.capabilities();
            if caps.seat && caps.pointer && caps.keyboard {
                break;
            }
            let _ = window.wait_events(50);
        }
        let caps = window.capabilities();
        assert!(caps.seat, "compositor 未暴露 wl_seat：{caps:?}");
        assert!(
            caps.pointer && caps.keyboard,
            "wl_seat 未同时提供 pointer 与 keyboard 能力：{caps:?}"
        );
    }

    /// 两个独立 Wayland 连接之间的真实剪贴板往返：
    /// 窗口 A 获得焦点并写入 selection，窗口 B 获得焦点的同时读取 A 的 source。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_clipboard_roundtrips_between_focused_windows() {
        let text = "Y901 Wayland 剪贴板跨窗口文本\n第二行";

        let options_a = Options::new("Y901 Wayland clipboard A", 320, 200);
        let mut window_a = WaylandWindow::create(&options_a).expect("创建窗口 A 失败");
        present_first_frame(&mut window_a, "clipboard-a");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let _ = window_a.wait_events(50);
            if window_a.state.keyboard_focus && clipboard_bridge(&window_a).test_has_serial() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "窗口 A 未在 3 秒内获得键盘焦点与输入 serial：{:?}",
                window_a.capabilities()
            );
        }

        crate::clipboard_set_text(text).expect("窗口 A 写入 selection 失败");
        let deadline = Instant::now() + Duration::from_secs(3);
        while window_a.state.clipboard_sources.is_empty() && Instant::now() < deadline {
            let _ = window_a.wait_events(20);
        }
        assert!(
            !window_a.state.clipboard_sources.is_empty(),
            "窗口 A 没有创建 wl_data_source"
        );
        assert_eq!(
            crate::clipboard_get_text(),
            Ok(text.to_string()),
            "窗口 A 本地缓存应立即可读"
        );

        let options_b = Options::new("Y901 Wayland clipboard B", 320, 200);
        let mut window_b = WaylandWindow::create(&options_b).expect("创建窗口 B 失败");
        present_first_frame(&mut window_b, "clipboard-b");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let _ = window_a.wait_events(10);
            let _ = window_b.wait_events(10);
            if !window_a.state.keyboard_focus
                && window_b.state.keyboard_focus
                && window_b.state.selection_offer.is_some()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "窗口 B 未在 3 秒内获得焦点与 selection offer：A={:?} B={:?}",
                window_a.capabilities(),
                window_b.capabilities()
            );
        }
        assert!(
            window_b
                .state
                .selection_mimes
                .iter()
                .any(|mime| mime.eq_ignore_ascii_case("text/plain;charset=utf-8")),
            "窗口 B 未看到 UTF-8 文本 MIME：{:?}",
            window_b.state.selection_mimes
        );

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::clipboard_get_text());
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut result = None;
        while Instant::now() < deadline && result.is_none() {
            let _ = window_a.wait_events(10);
            let _ = window_b.wait_events(10);
            match rx.try_recv() {
                Ok(value) => result = Some(value),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    panic!("剪贴板读取线程意外退出");
                }
            }
        }
        let got = result
            .expect("3 秒内没有完成跨连接剪贴板读取")
            .expect("窗口 B 读取窗口 A 的 selection 失败");
        assert_eq!(got, text, "跨连接剪贴板内容必须逐字节一致");
        assert!(
            window_b.state.clipboard_sources.is_empty(),
            "窗口 B 不应通过本地写入缓存伪造读取结果"
        );
        assert_eq!(
            clipboard_bridge(&window_b)
                .test_remote_ready_text()
                .as_deref(),
            Some(text),
            "窗口 B 的远端 selection 缓存应来自 wl_data_offer.receive"
        );

        let replacement = "窗口 B 接管 selection";
        crate::clipboard_set_text(replacement).expect("窗口 B 写入 selection 失败");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let _ = window_a.wait_events(10);
            let _ = window_b.wait_events(10);
            if !window_b.state.clipboard_sources.is_empty()
                && window_a.state.clipboard_sources.is_empty()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "窗口 B 接管后未在 3 秒内完成 source 创建与 A 的 cancelled 清理：\
                 A_sources={} B_sources={}",
                window_a.state.clipboard_sources.len(),
                window_b.state.clipboard_sources.len()
            );
        }
        assert_eq!(
            crate::clipboard_get_text(),
            Ok(replacement.to_string()),
            "焦点仍在窗口 B，应读取其本地新 selection"
        );
    }

    /// 真实 compositor 冒烟：全屏窗口按区域切换六种内置光标，
    /// 通过 xdotool 注入 X11 指针位置并确认 `wl_pointer.set_cursor` 生效。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor 与 xdotool；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_applies_pointer_cursor_shapes() {
        let options = Options::new("Y901 Wayland cursor smoke", 800, 600).fullscreen(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        assert!(
            window.capabilities().pointer,
            "compositor 未暴露 wl_pointer：{:?}",
            window.capabilities()
        );
        window.cursor_theme = CursorTheme::with_config(Vec::new(), "default", 24);
        window.state.cursor_applied = None;
        window.state.cursor_error_shape = None;

        let mut tree = UiTree::new(Box::new(CursorGrid::new("cursor-grid")));
        let (width, height) = window.viewport();
        tree.layout(Size::new(width as f32, height as f32), window.soft_mut());
        tree.invalidate_all();
        assert_eq!(
            window.render(&mut tree).expect("全屏首帧渲染失败"),
            RenderOutcome::Presented
        );
        wait_for_frame_ack(&mut window);

        let (window_id, x11_width, x11_height) = weston_x11_window();
        assert!(
            x11_width >= 300 && x11_height >= 200,
            "Weston X11 窗口过小：{x11_width}x{x11_height}"
        );
        let columns = [x11_width / 6, x11_width / 2, x11_width - x11_width / 6];
        let rows = [x11_height / 4, x11_height - x11_height / 4];
        let cases = [
            (columns[0], rows[0], Cursor::Default),
            (columns[1], rows[0], Cursor::Pointer),
            (columns[2], rows[0], Cursor::Text),
            (columns[0], rows[1], Cursor::ResizeHorizontal),
            (columns[1], rows[1], Cursor::ResizeVertical),
            (columns[2], rows[1], Cursor::Grab),
        ];
        for (x, y, expected) in cases {
            let x = x.to_string();
            let y = y.to_string();
            xdotool(&["mousemove", "--sync", "--window", &window_id, &x, &y]);
            wait_for_cursor_shape(&mut window, &mut tree, expected);
        }
        assert_eq!(
            window
                .cursor_surfaces
                .iter()
                .filter(|slot| slot.is_some())
                .count(),
            6
        );
    }

    /// 真实 compositor 冒烟：German QWERTZ、AltGr、Dead key/Compose 与 CapsLock。
    ///
    /// 由 `scripts/wayland-smoke.sh` 以 `XKB_DEFAULT_LAYOUT=de` 启动 Weston，
    /// 再通过 xdotool 向 Weston 的 X11 后端注入物理键。
    #[test]
    #[ignore = "需要带 wl_seat 的 compositor 与 xdotool；用 scripts/wayland-smoke.sh 运行"]
    fn wayland_smoke_translates_non_us_keymap_and_dead_keys() {
        let options = Options::new("Y901 Wayland keymap smoke", 800, 600).fullscreen(true);
        let mut window = WaylandWindow::create(&options).expect("创建 Wayland 窗口失败");
        present_first_frame(&mut window, "keymap-de");
        wait_for_frame_ack(&mut window);

        let (window_id, width, height) = weston_x11_window();
        let center_x = (width / 2).to_string();
        let center_y = (height / 2).to_string();
        xdotool(&["windowfocus", "--sync", &window_id]);
        xdotool(&[
            "mousemove",
            "--sync",
            "--window",
            &window_id,
            &center_x,
            &center_y,
        ]);
        xdotool(&["click", "1"]);
        wait_for_german_keyboard_focus(&mut window);
        let _ = settle_key_events(&mut window, Duration::from_millis(120));
        assert!(
            window.state.pressed_keys.is_empty(),
            "聚焦后不应遗留按下的键：{:?}",
            window.state.pressed_keys
        );

        // 通过 X11 keycode 注入物理按键位置；宿主 X server 同样是 German 布局，
        // 因此不能用 "z"/"y" 这类 keysym 名称，否则会先经过宿主布局再映射一次。
        xdotool(&["key", "52"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('y'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('y'),
                    mods: Modifiers::default(),
                },
            ],
            "German QWERTZ 的物理 Z 键应输出 y"
        );

        xdotool(&["key", "29"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('z'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('z'),
                    mods: Modifiers::default(),
                },
            ],
            "German QWERTZ 的物理 Y 键应输出 z"
        );

        xdotool(&["key", "108+26"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('€'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('€'),
                    mods: Modifiers::default(),
                },
            ],
            "AltGr+E 应输出 EuroSign"
        );

        xdotool(&["key", "21"]);
        let dead_key_events = settle_key_events(&mut window, Duration::from_millis(200));
        assert!(
            dead_key_events.is_empty(),
            "dead_acute 本身不能产生 KeyDown/KeyUp/Char：{dead_key_events:?}"
        );
        assert!(
            window.state.compose.is_composing(),
            "dead_acute 应进入 Compose 状态"
        );

        xdotool(&["key", "26"]);
        let composed = collect_key_events(&mut window, 1, Duration::from_secs(3));
        assert_eq!(
            composed,
            vec![RawEvent::Char { c: 'é' }],
            "dead_acute + e 只能提交一个组合字符，且不泄漏 KeyDown/KeyUp"
        );
        assert!(!window.state.compose.is_composing());
        assert!(window.state.pressed_keys.is_empty());
        assert!(window.state.compose_pressed.is_empty());

        xdotool(&["key", "66"]);
        let _ = settle_key_events(&mut window, Duration::from_millis(150));
        xdotool(&["key", "108+24"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('@'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('@'),
                    mods: Modifiers::default(),
                },
            ],
            "CapsLock+AltGr+Q 在 German 布局下应输出 @"
        );

        xdotool(&["key", "50+108+24"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('Ω'),
                    mods: Modifiers {
                        shift: true,
                        ..Modifiers::default()
                    },
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('Ω'),
                    mods: Modifiers::default(),
                },
            ],
            "Shift+CapsLock+AltGr+Q 在 German 布局下应输出 Ω"
        );

        xdotool(&["key", "66"]);
        let _ = settle_key_events(&mut window, Duration::from_millis(150));
        xdotool(&["key", "24"]);
        assert_eq!(
            collect_key_events(&mut window, 2, Duration::from_secs(3)),
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('q'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('q'),
                    mods: Modifiers::default(),
                },
            ],
            "关闭 CapsLock 后 German Q 键应恢复小写"
        );
    }
}
