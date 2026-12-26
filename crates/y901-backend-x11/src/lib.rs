//! # y901-backend-x11 —— S2 第一步：**协议编码层**
//!
//! 本 crate 现阶段只做一件事：把 X11 请求/事件**编码成字节流 / 从字节流解码**。
//! 不碰 socket、不碰 `EventSource`/`Presenter` trait——那些在 S2 第二步。
//!
//! ## 为什么先写编码层
//!
//! 编码是**纯函数**：输入参数 → 输出字节。它可以在没有 X server 的 Windows 机器上
//! 通过"逐字节对比期望值"来验证（golden test），覆盖了整个后端大约 60~70% 的代码量。
//!
//! ## 字节序
//!
//! 只支持 **小端序**（`'l'` = 0x6C）—— x86_64 / aarch64 均为小端序，
//! 大端序客户端（如 s390x）在本地路线不会出现。见文末「未实现清单」。
//!
//! ## 协议基本单位
//!
//! - 所有请求的 `length` 字段都是**4 字节为一个单位**，且**包含 4 字节头**；
//! - 所有请求/响应都必须 4 字节对齐（不够就补 0）；
//! - 事件固定 **32 字节**。

#![deny(missing_docs)]
#[cfg(all(unix, feature = "a11y"))]
/// X11 原生弹层的独立 AT-SPI 根。
mod a11y;
#[cfg(unix)]
/// X11 剪贴板（PRIMARY / CLIPBOARD 选择属主）。
pub mod clipboard;
#[cfg(unix)]
/// X11 Compose / dead-key 状态机（私有）。
mod compose;
#[cfg(unix)]
/// X11 连接、请求发送与响应/事件读取。
pub mod conn;
/// X11 事件与错误包的解码。
pub mod decode;
/// X11 请求与事件的编码。
pub mod encode;
#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
mod font_locator;
#[cfg(unix)]
/// 可选 EGL/GLES3 GPU 渲染后端（内部模块）。
mod gpu;
#[cfg(unix)]
/// **输入法（IME）抽象与 IBus 客户端**：中文输入走这里，不影响框架契约。
pub mod ime;
/// keycode → keysym → 平台无关 `Key` 的映射。
pub mod keys;
/// 生成的私有 X11 keysym 表（无 C 依赖）。
mod keys_data;
#[cfg(unix)]
/// X11 原生弹层表面（override-redirect，实验性）。
mod popup_surface;
/// Minimal raw XRandR protocol for per-output physical DPI discovery.
pub mod randr;
#[cfg(unix)]
/// X11 后端的 `run_loop` 接线。
pub mod runtime;
#[cfg(unix)]
/// MIT-SHM 共享内存优化（可选，失败回退到 PutImage）。
pub mod shm;
#[cfg(test)]
mod test_fonts;
#[cfg(unix)]
/// X11 窗口与事件循环。
pub mod window;
#[cfg(unix)]
/// Xauthority 读取（用于连接需认证的 X server）。
pub mod xauth;
/// **XDND 拖放接收端**：协议常量、URI 列表解析与事件构造（纯函数，宿主机可测）。
pub mod xdnd;
#[cfg(unix)]
/// XInput2（XI2）2.2+ 触控事件私有协议闭环。
mod xinput2;
#[cfg(any(unix, test))]
/// X11 XKEYBOARD（XKB）KeyTypes / KeySyms 私有解析与 group 查表。
mod xkb;

pub use decode::{decode_event, DecodeError, X11Event};
pub use encode::{
    encode_change_property, encode_close_font, encode_configure_window, encode_convert_selection,
    encode_create_gc, encode_create_glyph_cursor, encode_create_window, encode_destroy_window,
    encode_free_cursor, encode_free_gc, encode_get_image, encode_get_input_focus,
    encode_get_keyboard_mapping, encode_get_property, encode_get_selection_owner,
    encode_get_window_attributes, encode_grab_pointer, encode_intern_atom, encode_map_window,
    encode_net_active_window_event, encode_no_operation, encode_open_font, encode_put_image,
    encode_query_extension, encode_query_pointer, encode_send_event, encode_set_input_focus,
    encode_set_selection_owner, encode_setup_request, encode_shm_attach, encode_shm_detach,
    encode_shm_put_image, encode_shm_query_version, encode_translate_coordinates,
    encode_ungrab_pointer, synth_key_event, ConfigureMask, GcMask, GrabPointerArgs, PropMode,
    PutImageArgs, ShmPutImageArgs, ValueMask, WindowClass,
};

/// X11 协议主版本号。
pub const PROTOCOL_MAJOR: u16 = 11;
/// X11 协议次版本号。
pub const PROTOCOL_MINOR: u16 = 0;

/// 请求原语（opcode）。
///
/// 只列出本轮用到的；完整表见 X11 规范第 5 章。
pub mod opcode {
    /// `CreateWindow`
    pub const CREATE_WINDOW: u8 = 1;
    /// `MapWindow`
    pub const MAP_WINDOW: u8 = 8;
    /// `DestroyWindow`
    pub const DESTROY_WINDOW: u8 = 4;
    /// `ConfigureWindow`
    pub const CONFIGURE_WINDOW: u8 = 12;
    /// `SetInputFocus`
    pub const SET_INPUT_FOCUS: u8 = 42;
    /// `GrabPointer`
    pub const GRAB_POINTER: u8 = 26;
    /// `UngrabPointer`
    pub const UNGRAB_POINTER: u8 = 27;
    /// `GrabKeyboard`
    pub const GRAB_KEYBOARD: u8 = 31;
    /// `UngrabKeyboard`
    pub const UNGRAB_KEYBOARD: u8 = 32;
    /// `TranslateCoordinates`
    pub const TRANSLATE_COORDINATES: u8 = 40;
    /// `QueryPointer`
    pub const QUERY_POINTER: u8 = 38;
    /// `CreateGC`
    pub const CREATE_GC: u8 = 55;
    /// `ChangeGC`
    pub const CHANGE_GC: u8 = 56;
    /// `FreeGC`
    pub const FREE_GC: u8 = 60;
    /// `InternAtom`
    pub const INTERN_ATOM: u8 = 16;
    /// `ChangeProperty`
    pub const CHANGE_PROPERTY: u8 = 18;
    /// `GetInputFocus`（用作"强制一次往返"的探针）
    pub const GET_INPUT_FOCUS: u8 = 43;
    /// `PutImage`
    pub const PUT_IMAGE: u8 = 72;
    /// `GetImage`
    pub const GET_IMAGE: u8 = 73;
    /// `GetKeyboardMapping`
    pub const GET_KEYBOARD_MAPPING: u8 = 101;
    /// `SendEvent`
    pub const SEND_EVENT: u8 = 25;
    /// `QueryExtension`
    pub const QUERY_EXTENSION: u8 = 98;
    /// `ChangeWindowAttributes`
    pub const CHANGE_WINDOW_ATTRIBUTES: u8 = 2;
    /// `GetProperty`
    pub const GET_PROPERTY: u8 = 20;
    /// `SetSelectionOwner`
    pub const SET_SELECTION_OWNER: u8 = 22;
    /// `GetSelectionOwner`（用于查 XSettings manager 的窗口）
    pub const GET_SELECTION_OWNER: u8 = 23;
    /// `ConvertSelection`
    pub const CONVERT_SELECTION: u8 = 24;
    /// `OpenFont`
    pub const OPEN_FONT: u8 = 45;
    /// `CloseFont`
    pub const CLOSE_FONT: u8 = 46;
    /// `CreateGlyphCursor`
    pub const CREATE_GLYPH_CURSOR: u8 = 94;
    /// `FreeCursor`
    pub const FREE_CURSOR: u8 = 95;
    /// `NoOperation`
    pub const NO_OPERATION: u8 = 127;
}

/// 事件码（`code`，事件字节 0）。
pub mod event_code {
    /// `KeyPress`
    pub const KEY_PRESS: u8 = 2;
    /// `KeyRelease`
    pub const KEY_RELEASE: u8 = 3;
    /// `ButtonPress`
    pub const BUTTON_PRESS: u8 = 4;
    /// `ButtonRelease`
    pub const BUTTON_RELEASE: u8 = 5;
    /// `MotionNotify`
    pub const MOTION_NOTIFY: u8 = 6;
    /// `FocusIn`
    pub const FOCUS_IN: u8 = 9;
    /// `FocusOut`
    pub const FOCUS_OUT: u8 = 10;
    /// `Expose`
    pub const EXPOSE: u8 = 12;
    /// `DestroyNotify`
    pub const DESTROY_NOTIFY: u8 = 17;
    /// `UnmapNotify`
    pub const UNMAP_NOTIFY: u8 = 18;
    /// `MapNotify`
    pub const MAP_NOTIFY: u8 = 19;
    /// `ConfigureNotify`
    pub const CONFIGURE_NOTIFY: u8 = 22;
    /// `PropertyNotify`
    pub const PROPERTY_NOTIFY: u8 = 28;
    /// `ClientMessage`
    pub const CLIENT_MESSAGE: u8 = 33;
    /// `SelectionClear`
    pub const SELECTION_CLEAR: u8 = 29;
    /// `SelectionRequest`
    pub const SELECTION_REQUEST: u8 = 30;
    /// `SelectionNotify`
    pub const SELECTION_NOTIFY: u8 = 31;
    /// `MappingNotify`（键盘映射/修饰键映射变化）
    pub const MAPPING_NOTIFY: u8 = 34;
}

/// 将 `n` 向上对齐到 4 字节的倍数。
///
/// 为什么单独抽一个函数：X11 里"补齐"出错是最常见的实现 bug，
/// 它会让后续所有字段错位。抽出来就能被单独测试。
pub fn pad4(n: usize) -> usize {
    (n + 3) & !3
}

/// 把 `src` 追加到 `out`，并补 0 到 4 字节对齐。
pub fn push_padded(out: &mut Vec<u8>, src: &[u8]) {
    out.extend_from_slice(src);
    let pad = pad4(src.len()) - src.len();
    out.extend(std::iter::repeat_n(0u8, pad));
}

/// 向 `out` 写一个 `u16`（小端序）。
#[inline]
pub fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// 向 `out` 写一个 `u32`（小端序）。
#[inline]
pub fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// 从字节串读一个 `u16`（小端序）；越界返回 `None`。
#[inline]
pub fn get_u16(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

/// 从字节串读一个 `u32`（小端序）；越界返回 `None`。
#[inline]
pub fn get_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// 把环境变量里的主题偏好解析为 [`y901_ui::theme::SystemTheme`]。
///
/// X11 本身没有跨桌面统一的主题查询协议；这里只做确定性、可覆盖的
/// 尽力而为读取：
///
/// - `Y901_SYSTEM_THEME`：显式覆盖，支持 `dark` / `light` /
///   `high-contrast`（大小写不敏感，连字符与下划线等价）；
/// - `GTK_THEME`：常见 GTK 桌面设置，如 `Adwaita:dark`、`HighContrast`。
///
/// 两者都无法判定时返回浅色、非高对比度，不 panic。
pub fn parse_system_theme(
    explicit: Option<&str>,
    gtk_theme: Option<&str>,
) -> y901_ui::theme::SystemTheme {
    parse_system_theme_preference(explicit, gtk_theme).unwrap_or(y901_ui::theme::SystemTheme::LIGHT)
}

/// 解析环境变量里的显式主题偏好；无法判定时返回 `None`。
///
/// 与 [`parse_system_theme`] 的区别：本函数不把“没有配置”折叠成浅色，
/// 供上层继续查询 XSettings。
fn parse_system_theme_preference(
    explicit: Option<&str>,
    gtk_theme: Option<&str>,
) -> Option<y901_ui::theme::SystemTheme> {
    let normalized = |value: &str| value.trim().to_ascii_lowercase().replace('_', "-");
    if let Some(value) = explicit {
        match normalized(value).as_str() {
            "dark" => {
                return Some(y901_ui::theme::SystemTheme {
                    dark: true,
                    high_contrast: false,
                })
            }
            "light" => return Some(y901_ui::theme::SystemTheme::LIGHT),
            "high-contrast" | "highcontrast" | "hc" => {
                return Some(y901_ui::theme::SystemTheme {
                    dark: false,
                    high_contrast: true,
                })
            }
            _ => {}
        }
    }
    let gtk = gtk_theme?;
    let gtk = normalized(gtk);
    let high_contrast = gtk.contains("highcontrast") || gtk.contains("high-contrast");
    let dark = gtk.contains("dark") || gtk.contains(":dark");
    Some(y901_ui::theme::SystemTheme {
        dark,
        high_contrast,
    })
}

/// 把环境变量覆盖与 XSettings 主题名合并为一次启动/轮询用快照。
///
/// 优先级：`Y901_SYSTEM_THEME` / `GTK_THEME`（显式覆盖）> XSettings
/// `Gtk/ThemeName` / `Net/ThemeName` > 浅色。
#[cfg(unix)]
pub(crate) fn system_theme_with_xsettings(
    xsettings: Option<crate::window::XSettingsValues>,
) -> y901_ui::theme::SystemTheme {
    let explicit = std::env::var("Y901_SYSTEM_THEME").ok();
    let gtk = std::env::var("GTK_THEME").ok();
    merge_system_theme_preference(
        explicit.as_deref(),
        gtk.as_deref(),
        xsettings.and_then(|values| values.system_theme()),
    )
}

/// 纯函数版本：显式环境覆盖 > XSettings > 浅色。
#[cfg(any(unix, test))]
fn merge_system_theme_preference(
    explicit: Option<&str>,
    gtk_theme: Option<&str>,
    xsettings_theme: Option<y901_ui::theme::SystemTheme>,
) -> y901_ui::theme::SystemTheme {
    parse_system_theme_preference(explicit, gtk_theme)
        .or(xsettings_theme)
        .unwrap_or(y901_ui::theme::SystemTheme::LIGHT)
}

/// 查询当前 Linux/X11 会话的主题偏好（尽力而为，规则见 [`parse_system_theme`]）。
pub fn system_theme() -> y901_ui::theme::SystemTheme {
    let explicit = std::env::var("Y901_SYSTEM_THEME").ok();
    let gtk = std::env::var("GTK_THEME").ok();
    if let Some(preference) = parse_system_theme_preference(explicit.as_deref(), gtk.as_deref()) {
        return preference;
    }
    // 没有显式覆盖时读取 XSettings 主题名。这里只做一次短连接查询；
    // 失败（无 DISPLAY / 无设置管理器 / 精简 Xvfb）静默退回浅色。
    #[cfg(unix)]
    {
        if let Ok(display) = std::env::var("DISPLAY") {
            if !display.is_empty() {
                if let Ok(mut conn) = crate::conn::Connection::connect(&display) {
                    if let Some(values) = crate::window::read_xsettings(&mut conn, 0) {
                        if let Some(theme) = values.system_theme() {
                            return theme;
                        }
                    }
                }
            }
        }
    }
    y901_ui::theme::SystemTheme::LIGHT
}

#[cfg(test)]
mod system_theme_tests {
    use super::{merge_system_theme_preference, parse_system_theme};

    #[test]
    fn explicit_override_wins() {
        assert!(parse_system_theme(Some("dark"), Some("Adwaita")).dark);
        assert!(!parse_system_theme(Some("LIGHT"), Some("Adwaita:dark")).dark);
        assert!(parse_system_theme(Some("high_contrast"), None).high_contrast);
    }

    #[test]
    fn gtk_theme_is_inspected_conservatively() {
        let dark = parse_system_theme(None, Some("Adwaita:dark"));
        assert!(dark.dark);
        assert!(!dark.high_contrast);
        let contrast = parse_system_theme(None, Some("HighContrast"));
        assert!(contrast.high_contrast);
        assert!(!contrast.dark);
        let unknown = parse_system_theme(None, Some("Adwaita"));
        assert!(!unknown.dark);
        assert!(!unknown.high_contrast);
    }

    #[test]
    fn missing_environment_falls_back_to_light() {
        let theme = parse_system_theme(None, None);
        assert!(!theme.dark);
        assert!(!theme.high_contrast);
    }

    #[test]
    fn xsettings_fills_in_when_environment_is_silent() {
        assert_eq!(
            merge_system_theme_preference(None, None, Some(y901_ui::theme::SystemTheme::DARK)),
            y901_ui::theme::SystemTheme::DARK
        );

        assert_eq!(
            merge_system_theme_preference(
                None,
                None,
                Some(y901_ui::theme::SystemTheme {
                    dark: false,
                    high_contrast: true,
                })
            ),
            y901_ui::theme::SystemTheme {
                dark: false,
                high_contrast: true,
            }
        );
    }

    #[test]
    fn explicit_environment_beats_xsettings() {
        let dark = y901_ui::theme::SystemTheme::DARK;
        assert_eq!(
            merge_system_theme_preference(Some("light"), None, Some(dark)),
            y901_ui::theme::SystemTheme::LIGHT,
            "Y901_SYSTEM_THEME 必须压过桌面设置"
        );
        assert_eq!(
            merge_system_theme_preference(None, Some("Adwaita"), Some(dark)),
            y901_ui::theme::SystemTheme::LIGHT,
            "GTK_THEME 也是显式覆盖"
        );
    }
}
