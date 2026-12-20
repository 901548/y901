//! X11 事件的**字节层解码**。
//!
//! 事件固定 32 字节；第 0 字节是码。超过 32 字节的事件（如 `GenericEvent`）本轮不支持。

use crate::event_code;
use crate::{get_u16, get_u32};

/// 由 ICCCM `WM_STATE` 与 EWMH `_NET_WM_STATE` 推导窗口状态。
///
/// 纯函数：调用方负责读取属性，本函数只解释值。`wm_state == 3` 是
/// `IconicState`（最小化），它优先于 EWMH 标记；否则
/// `_NET_WM_STATE_MAXIMIZED_VERT` 与 `_NET_WM_STATE_MAXIMIZED_HORZ`
/// 同时存在才算最大化（只有一边是平铺，不是最大化）。
///
/// 放在本模块而不是 `window`：`window` 只在 unix 上编译，而这段判定
/// 与平台调用无关，放在这里才能在任意宿主机上直接单测。
pub fn window_state_from_properties(
    wm_state: Option<u32>,
    net_wm_state_atoms: &[u32],
    maximized_vert: u32,
    maximized_horz: u32,
) -> y901_runtime::WindowState {
    if wm_state == Some(3) {
        return y901_runtime::WindowState::Minimized;
    }
    if net_wm_state_atoms.contains(&maximized_vert) && net_wm_state_atoms.contains(&maximized_horz)
    {
        y901_runtime::WindowState::Maximized
    } else {
        y901_runtime::WindowState::Normal
    }
}

/// 解码出的事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X11Event {
    /// 需要重绘的区域（字节 4-7 窗口，8-15 矩形，16-17 待重绘个数）
    Expose {
        /// 目标窗口
        window: u32,
        /// 区域 x
        x: u16,
        /// 区域 y
        y: u16,
        /// 区域宽
        width: u16,
        /// 区域高
        height: u16,
        /// 后续还有多少个 Expose 待处理
        count: u16,
    },
    /// 窗口尺寸/位置变化
    ConfigureNotify {
        /// 事件序列号（用于区分请求前排队的旧事件与请求后的真实结果）
        sequence: u16,
        /// 事件接收窗口
        event: u32,
        /// 发生变化的窗口
        window: u32,
        /// 上方兄弟窗口（0 = 顶层）
        above_sibling: u32,
        /// x
        x: i16,
        /// y
        y: i16,
        /// 宽
        width: u16,
        /// 高
        height: u16,
        /// 边框宽
        border_width: u16,
        /// 是否绕过窗口管理器
        override_redirect: bool,
    },
    /// 按键（含释放）
    Key {
        /// `true` = 按下，`false` = 释放
        pressed: bool,
        /// keycode（需要后续 `GetKeyboardMapping` 才能变成 keysym）
        keycode: u8,
        /// 事件窗口
        event: u32,
        /// 修饰键位掩码（Shift=1, Lock=2, Ctrl=4, Mod1=8 …）
        state: u16,
        /// 窗口内 x
        event_x: i16,
        /// 窗口内 y
        event_y: i16,
    },
    /// 鼠标按键（含释放）
    Button {
        /// `true` = 按下，`false` = 释放
        pressed: bool,
        /// 1=左 2=中 3=右 4/5=滚轮 8/9=侧键
        button: u8,
        /// 事件窗口
        event: u32,
        /// 修饰键位掩码
        state: u16,
        /// 窗口内 x
        event_x: i16,
        /// 窗口内 y
        event_y: i16,
        /// 根窗口 x（真实指针事件用；合成事件可能为任意值）
        root_x: i16,
        /// 根窗口 y
        root_y: i16,
        /// 服务器事件序列号，用于 owner 切换后的旧队列过滤
        sequence: u16,
        /// `SendEvent` 合成事件。测试注入保留本地坐标兼容路径。
        synthetic: bool,
    },
    /// 鼠标移动
    Motion {
        /// 事件窗口
        event: u32,
        /// 修饰键位掩码
        state: u16,
        /// 窗口内 x
        event_x: i16,
        /// 窗口内 y
        event_y: i16,
        /// 根窗口 x
        root_x: i16,
        /// 根窗口 y
        root_y: i16,
        /// 服务器事件序列号
        sequence: u16,
        /// `SendEvent` 合成事件
        synthetic: bool,
    },
    /// 键盘焦点进入/离开窗口（`FocusIn` / `FocusOut`）。
    Focus {
        /// `true` = FocusIn，`false` = FocusOut。
        focused: bool,
        /// 事件窗口
        event: u32,
    },
    /// 窗口关闭（可能来自 `WM_DELETE_WINDOW` 的 ClientMessage 或 DestroyNotify）
    Destroy {
        /// 事件窗口
        event: u32,
        /// 被销毁的窗口
        window: u32,
    },
    /// 窗口被外部取消映射（`UnmapNotify`）。
    Unmapped {
        /// 事件窗口
        event: u32,
        /// 被取消映射的窗口
        window: u32,
    },
    /// 窗口被映射（`MapNotify`）。
    Mapped {
        /// 事件窗口
        event: u32,
        /// 被映射的窗口
        window: u32,
    },
    /// 窗口属性变化（`PropertyNotify`）。
    Property {
        /// 事件窗口
        window: u32,
        /// 发生变化的属性原子
        atom: u32,
        /// 0 = NewValue，1 = Deleted
        state: u8,
    },
    /// **SelectionNotify（事件码 31）**：一次 `ConvertSelection` 的结果。
    ///
    /// 谁需要它：XDND 拖放要先把 `XdndSelection` 转成 `text/uri-list`
    ///（两次往返的第二步），转换完成后服务器发这个事件，然后才去读属性。
    /// 剪贴板那条路走的是自己的连接（`clipboard.rs`），不经过这里。
    SelectionNotify {
        /// 请求方窗口（通常是我们的窗口自己）。
        requestor: u32,
        /// 被转换的 selection（XDND 下是 `XdndSelection`）。
        selection: u32,
        /// 目标格式（XDND 下是 `text/uri-list`）。
        target: u32,
        /// 数据被写进了哪个属性（**0 = 转换失败**，此时不要读属性）。
        property: u32,
        /// 转换时用的时间戳。
        time: u32,
    },
    /// 客户端消息（窗口管理器通知，如 `WM_DELETE_WINDOW`）
    ClientMessage {
        /// 事件窗口
        window: u32,
        /// 消息类型原子
        message_type: u32,
        /// `format`（8/16/32）
        format: u8,
        /// 数据（按 `format` 解释）
        data: [u32; 5],
    },
    /// 键盘映射变化（`MappingNotify`，事件码 34）。
    MappingNotify {
        /// 请求类型：0 = Modifier，1 = Keyboard，2 = Pointer
        request: u8,
        /// 第一个变化的 keycode
        first_keycode: u8,
        /// 变化的 keycode 数量
        count: u8,
    },
    /// 本轮不关心的事件（保留码与原始字节，方便调试）
    Unknown {
        /// 事件码
        code: u8,
    },
}

/// 解码失败原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// 不足 32 字节
    TooShort {
        /// 实际长度
        got: usize,
    },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::TooShort { got } => {
                write!(f, "X11 事件需要 32 字节，实际 {got}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// 判断事件序列是否不早于 owner 切换时建立的序列栅栏。
///
/// X11 事件序列是 `u16`，会回绕；按模比较只要两端距离小于半圈即可。
#[cfg(unix)]
pub(crate) fn sequence_at_or_after(sequence: u16, floor: u16) -> bool {
    sequence.wrapping_sub(floor) < 0x8000
}

/// 把 32 字节的事件字节解码成 [`X11Event`]。
///
/// 返回：`Err` 当不足 32 字节。
/// 副作用：无。
///
/// 为什么不做"事件序列号" 校验：序列号在 `XFlush` 时才分配，
/// 编码层拿不到它；放在 S2 第二步的 socket 层更合适。
pub fn decode_event(bytes: &[u8]) -> Result<X11Event, DecodeError> {
    if bytes.len() < 32 {
        return Err(DecodeError::TooShort { got: bytes.len() });
    }
    let synthetic = bytes[0] & 0x80 != 0;
    let code = bytes[0] & 0x7F; // 最高位是"synthetic"标志，必须屏蔽掉
    let ev = |off: usize| get_u32(bytes, off).unwrap_or(0);
    let ev16 = |off: usize| get_u16(bytes, off).unwrap_or(0);
    let sequence = ev16(2);

    Ok(match code {
        event_code::EXPOSE => X11Event::Expose {
            window: ev(4),
            x: ev16(8),
            y: ev16(10),
            width: ev16(12),
            height: ev16(14),
            count: ev16(16),
        },
        event_code::CONFIGURE_NOTIFY => X11Event::ConfigureNotify {
            sequence,
            event: ev(4),
            window: ev(8),
            above_sibling: ev(12),
            x: ev16(16) as i16,
            y: ev16(18) as i16,
            width: ev16(20),
            height: ev16(22),
            border_width: ev16(24),
            override_redirect: bytes[26] != 0,
        },
        event_code::KEY_PRESS | event_code::KEY_RELEASE => X11Event::Key {
            pressed: code == event_code::KEY_PRESS,
            keycode: bytes[1],
            event: ev(12),
            // 核心输入事件布局：16..20=child，20/22=root-x/y，
            // 24/26=event-x/y，28=state，30=same-screen。
            state: ev16(28),
            event_x: ev16(24) as i16,
            event_y: ev16(26) as i16,
        },
        event_code::BUTTON_PRESS | event_code::BUTTON_RELEASE => X11Event::Button {
            pressed: code == event_code::BUTTON_PRESS,
            button: bytes[1],
            event: ev(12),
            state: ev16(28),
            event_x: ev16(24) as i16,
            event_y: ev16(26) as i16,
            root_x: ev16(20) as i16,
            root_y: ev16(22) as i16,
            sequence,
            synthetic,
        },
        event_code::MOTION_NOTIFY => X11Event::Motion {
            event: ev(12),
            state: ev16(28),
            event_x: ev16(24) as i16,
            event_y: ev16(26) as i16,
            root_x: ev16(20) as i16,
            root_y: ev16(22) as i16,
            sequence,
            synthetic,
        },
        event_code::FOCUS_IN | event_code::FOCUS_OUT => X11Event::Focus {
            focused: code == event_code::FOCUS_IN,
            event: ev(4),
        },
        event_code::DESTROY_NOTIFY => X11Event::Destroy {
            event: ev(4),
            window: ev(8),
        },
        event_code::UNMAP_NOTIFY => X11Event::Unmapped {
            event: ev(4),
            window: ev(8),
        },
        event_code::MAP_NOTIFY => X11Event::Mapped {
            event: ev(4),
            window: ev(8),
        },
        event_code::PROPERTY_NOTIFY => X11Event::Property {
            window: ev(4),
            atom: ev(8),
            state: bytes[16],
        },
        event_code::SELECTION_NOTIFY => X11Event::SelectionNotify {
            // 布局（X11 规范 "SelectionNotify"）：
            //   4-7 time / 8-11 requestor / 12-15 selection / 16-19 target /
            //   20-23 property
            //
            // 注意：**不要**把 time 当 requestor。这里曾整体错位一格，纯函数测试
            // 抓不到，只有真实 `ConvertSelection` 往返（XDND）才会暴露。
            requestor: ev(8),
            selection: ev(12),
            target: ev(16),
            property: ev(20),
            time: ev(4),
        },
        event_code::CLIENT_MESSAGE => X11Event::ClientMessage {
            window: ev(4),
            message_type: ev(8),
            format: bytes[1],
            data: [ev(12), ev(16), ev(20), ev(24), ev(28)],
        },
        event_code::MAPPING_NOTIFY => X11Event::MappingNotify {
            request: bytes[4],
            first_keycode: bytes[5],
            count: bytes[6],
        },
        _ => X11Event::Unknown { code },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_notify_fields_match_the_x11_layout() {
        let mut bytes = [0u8; 32];
        bytes[0] = event_code::SELECTION_NOTIFY;
        bytes[4..8].copy_from_slice(&0x1122_3344u32.to_le_bytes()); // time
        bytes[8..12].copy_from_slice(&0x5566_7788u32.to_le_bytes()); // requestor
        bytes[12..16].copy_from_slice(&0x99AA_BBCCu32.to_le_bytes()); // selection
        bytes[16..20].copy_from_slice(&0xDDEE_FF00u32.to_le_bytes()); // target
        bytes[20..24].copy_from_slice(&0x1234_5678u32.to_le_bytes()); // property

        assert_eq!(
            decode_event(&bytes).expect("32 字节事件"),
            X11Event::SelectionNotify {
                requestor: 0x5566_7788,
                selection: 0x99AA_BBCC,
                target: 0xDDEE_FF00,
                property: 0x1234_5678,
                time: 0x1122_3344,
            }
        );
    }

    #[test]
    fn mapping_notify_fields_match_the_x11_layout() {
        let mut bytes = [0u8; 32];
        bytes[0] = event_code::MAPPING_NOTIFY;
        bytes[4] = 1;
        bytes[5] = 8;
        bytes[6] = 248;
        assert_eq!(
            decode_event(&bytes).expect("MappingNotify"),
            X11Event::MappingNotify {
                request: 1,
                first_keycode: 8,
                count: 248,
            }
        );
    }

    #[test]
    fn focus_events_preserve_direction_and_window() {
        let mut bytes = [0u8; 32];
        bytes[4..8].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        bytes[0] = event_code::FOCUS_IN;
        assert_eq!(
            decode_event(&bytes).expect("FocusIn"),
            X11Event::Focus {
                focused: true,
                event: 0x1234_5678,
            }
        );
        bytes[0] = event_code::FOCUS_OUT;
        assert_eq!(
            decode_event(&bytes).expect("FocusOut"),
            X11Event::Focus {
                focused: false,
                event: 0x1234_5678,
            }
        );
    }

    #[test]
    fn unmap_notify_preserves_event_and_window() {
        let mut bytes = [0u8; 32];
        bytes[0] = event_code::UNMAP_NOTIFY;
        bytes[4..8].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&0x5566_7788u32.to_le_bytes());
        assert_eq!(
            decode_event(&bytes).expect("UnmapNotify"),
            X11Event::Unmapped {
                event: 0x1122_3344,
                window: 0x5566_7788,
            }
        );
    }

    #[test]
    fn map_and_property_notify_decode_the_state_inputs() {
        let mut bytes = [0u8; 32];
        bytes[0] = event_code::MAP_NOTIFY;
        bytes[4..8].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&0x5566_7788u32.to_le_bytes());
        assert_eq!(
            decode_event(&bytes).expect("MapNotify"),
            X11Event::Mapped {
                event: 0x1122_3344,
                window: 0x5566_7788,
            }
        );

        // PropertyNotify 布局：4-7 window / 8-11 atom / 12-15 time /
        // 16 state（0 = NewValue，1 = Deleted）。
        let mut bytes = [0u8; 32];
        bytes[0] = event_code::PROPERTY_NOTIFY;
        bytes[4..8].copy_from_slice(&0x0102_0304u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&0x0A0B_0C0Du32.to_le_bytes());
        bytes[16] = 1;
        assert_eq!(
            decode_event(&bytes).expect("PropertyNotify"),
            X11Event::Property {
                window: 0x0102_0304,
                atom: 0x0A0B_0C0D,
                state: 1,
            }
        );
    }

    #[test]
    fn window_state_prefers_iconic_and_requires_both_maximize_axes() {
        let (vert, horz) = (102, 103);
        assert_eq!(
            window_state_from_properties(Some(3), &[vert, horz], vert, horz),
            y901_runtime::WindowState::Minimized,
            "IconicState 是权威最小化信号，不应被残留的 EWMH 标记覆盖"
        );
        assert_eq!(
            window_state_from_properties(Some(1), &[vert, horz], vert, horz),
            y901_runtime::WindowState::Maximized
        );
        assert_eq!(
            window_state_from_properties(Some(1), &[vert], vert, horz),
            y901_runtime::WindowState::Normal,
            "只有一个方向最大化时是平铺，不是最大化"
        );
        assert_eq!(
            window_state_from_properties(Some(1), &[], vert, horz),
            y901_runtime::WindowState::Normal
        );
        assert_eq!(
            window_state_from_properties(None, &[vert, horz], vert, horz),
            y901_runtime::WindowState::Maximized,
            "无窗口管理器时 WM_STATE 不存在，但 EWMH 仍可表达最大化"
        );
        assert_eq!(
            window_state_from_properties(None, &[], vert, horz),
            y901_runtime::WindowState::Normal
        );
    }
}
