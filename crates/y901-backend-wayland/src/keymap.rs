//! evdev keycode → `y901_ui::Key` 的最小映射。
//!
//! Wayland 的 `wl_keyboard.key` 是 Linux evdev keycode，不含布局信息；
//! 布局由 compositor 通过 `wl_keyboard.keymap`（XKB 文本）下发。
//!
//! 本模块先提供一张**US 布局**的确定性映射，作为没有 xkbcommon 时的
//! 安全后备；完整 XKB 布局/死键/Compose 仍由后续运行期适配器补齐。
//! 这不是“Wayland 键盘已完成”的声明：它只保证基础窗口交互可用。

use y901_ui::{Key, Modifiers};

/// 一个按键的翻译结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TranslatedKey {
    /// 框架按键。
    pub(crate) key: Key,
    /// 若该键产生可打印字符，附带字符；控件仍通过 `Key::Char` 消费。
    pub(crate) character: Option<char>,
}

/// 把 evdev keycode 翻译成框架按键。
///
/// `pressed` 只用于判断是否需要输出字符；修饰键本身返回 `None`，
/// 与 X11 后端一致（修饰状态由独立的 modifiers 事件维护）。
pub(crate) fn translate(keycode: u32, mods: Modifiers, caps_lock: bool) -> Option<TranslatedKey> {
    let shifted = mods.shift ^ caps_lock;
    let key = match keycode {
        1 => Key::Escape,
        2..=11 => digit_key(keycode, mods.shift),
        12 => punct('-', '_', mods.shift),
        13 => punct('=', '+', mods.shift),
        14 => Key::Backspace,
        15 => Key::Tab,
        16..=25 => letter_key(keycode, shifted),
        26 => punct('[', '{', mods.shift),
        27 => punct(']', '}', mods.shift),
        28 | 96 => Key::Enter,
        30..=38 => letter_key(keycode, shifted),
        39 => punct(';', ':', mods.shift),
        40 => punct('\'', '"', mods.shift),
        41 => punct('`', '~', mods.shift),
        43 => punct('\\', '|', mods.shift),
        44..=50 => letter_key(keycode, shifted),
        51 => punct(',', '<', mods.shift),
        52 => punct('.', '>', mods.shift),
        53 => punct('/', '?', mods.shift),
        55 => Key::Char('*'),
        57 => Key::Char(' '),
        59..=68 => Key::Function((keycode - 58) as u8),
        71..=73 => Key::Char((b'7' + (keycode - 71) as u8) as char),
        74 => Key::Char('-'),
        75..=77 => Key::Char((b'4' + (keycode - 75) as u8) as char),
        78 => Key::Char('+'),
        79..=81 => Key::Char((b'1' + (keycode - 79) as u8) as char),
        82 => Key::Char('0'),
        83 => Key::Char('.'),
        87 => Key::Function(11),
        88 => Key::Function(12),
        98 => Key::Char('/'),
        102 => Key::Home,
        103 => Key::Up,
        104 => Key::PageUp,
        105 => Key::Left,
        106 => Key::Right,
        107 => Key::End,
        108 => Key::Down,
        109 => Key::PageDown,
        110 => Key::Unknown,
        111 => Key::Delete,
        116 => Key::Char('='),
        117 => Key::Char('+'),
        121 => Key::Char(','),
        183..=194 => Key::Function((keycode - 182) as u8),
        // 纯修饰键：不生成 KeyDown/KeyUp，状态由 wl_keyboard.modifiers 维护。
        29 | 42 | 54 | 56 | 97 | 100 | 125 | 126 => return None,
        // 其余功能键/媒体键/厂商键暂不映射；不要伪造 Char。
        _ => return None,
    };
    let character = match key {
        Key::Char(c) => Some(c),
        _ => None,
    };
    Some(TranslatedKey { key, character })
}

fn digit_key(keycode: u32, shift: bool) -> Key {
    const PLAIN: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];
    const SHIFTED: [char; 10] = ['!', '@', '#', '$', '%', '^', '&', '*', '(', ')'];
    let index = (keycode - 2) as usize;
    Key::Char(if shift { SHIFTED[index] } else { PLAIN[index] })
}

fn letter_key(keycode: u32, shifted: bool) -> Key {
    // evdev 的字母键在 QWERTY 顺序上分成三段：16..=25 是 q..p，
    // 30..=38 是 a..l，44..=50 是 z..m。
    let (base, offset) = match keycode {
        16..=25 => (b'q', keycode - 16),
        30..=38 => (b'a', keycode - 30),
        44..=50 => (b'z', keycode - 44),
        _ => unreachable!("letter_key called with non-letter evdev code"),
    };
    let lower = (base + offset as u8) as char;
    Key::Char(if shifted {
        lower.to_ascii_uppercase()
    } else {
        lower
    })
}

fn punct(plain: char, shifted: char, shift: bool) -> Key {
    Key::Char(if shift { shifted } else { plain })
}

/// 根据 `wl_keyboard.modifiers` 的 XKB 掩码得到框架修饰键。
///
/// XKB 的实时修饰掩码由 compositor 给出；这里只关心 Shift/Ctrl/Alt。
/// `depressed | latched` 都算按下，`locked` 只影响 CapsLock。
pub(crate) fn modifiers_from_xkb(depressed: u32, latched: u32) -> (Modifiers, bool) {
    // XKB 标准修饰索引：Shift=0, Lock=1, Control=2, Mod1=3(Alt), Mod4=6(Super)。
    let active = depressed | latched;
    (
        Modifiers {
            shift: active & (1 << 0) != 0,
            ctrl: active & (1 << 2) != 0,
            alt: active & (1 << 3) != 0,
        },
        active & (1 << 1) != 0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_shift_follow_us_layout() {
        let none = Modifiers::default();
        assert_eq!(
            translate(30, none, false).map(|k| k.key),
            Some(Key::Char('a'))
        );
        assert_eq!(
            translate(
                30,
                Modifiers {
                    shift: true,
                    ..none
                },
                false
            )
            .map(|k| k.key),
            Some(Key::Char('A'))
        );
        assert_eq!(
            translate(30, none, true).map(|k| k.key),
            Some(Key::Char('A'))
        );
        assert_eq!(
            translate(
                30,
                Modifiers {
                    shift: true,
                    ..none
                },
                true
            )
            .map(|k| k.key),
            Some(Key::Char('a'))
        );
    }

    #[test]
    fn digits_and_symbols_use_shifted_variants() {
        let none = Modifiers::default();
        assert_eq!(
            translate(2, none, false).map(|k| k.key),
            Some(Key::Char('1'))
        );
        assert_eq!(
            translate(
                2,
                Modifiers {
                    shift: true,
                    ..none
                },
                false
            )
            .map(|k| k.key),
            Some(Key::Char('!'))
        );
        assert_eq!(
            translate(53, none, false).map(|k| k.key),
            Some(Key::Char('/'))
        );
        assert_eq!(
            translate(
                53,
                Modifiers {
                    shift: true,
                    ..none
                },
                false
            )
            .map(|k| k.key),
            Some(Key::Char('?'))
        );
    }

    #[test]
    fn navigation_and_function_keys_are_not_characters() {
        let none = Modifiers::default();
        assert_eq!(translate(103, none, false).map(|k| k.key), Some(Key::Up));
        assert_eq!(
            translate(59, none, false).map(|k| k.key),
            Some(Key::Function(1))
        );
        assert_eq!(
            translate(111, none, false).map(|k| k.key),
            Some(Key::Delete)
        );
    }

    #[test]
    fn pure_modifiers_do_not_emit_keys() {
        let none = Modifiers::default();
        for code in [29, 42, 54, 56, 97, 100, 125, 126] {
            assert_eq!(translate(code, none, false), None, "code {code}");
        }
    }

    #[test]
    fn xkb_mask_maps_shift_control_alt_and_caps() {
        let (mods, caps) = modifiers_from_xkb((1 << 0) | (1 << 2) | (1 << 3), 0);
        assert!(mods.shift && mods.ctrl && mods.alt);
        assert!(!caps);

        let (mods, caps) = modifiers_from_xkb(0, (1 << 1) | (1 << 2));
        assert!(mods.ctrl);
        assert!(!mods.shift);
        assert!(caps);
    }
}
