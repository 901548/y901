//! XKB/X11 keysym 名称与字符/框架按键之间的私有转换。
//!
//! 该模块只服务 Wayland 后端的键盘翻译与 Compose 状态机，不构成公共 API。

use std::collections::HashMap;
use std::sync::OnceLock;

use y901_ui::Key;

use crate::keysym_data::{LEGACY_UNICODE, NAMED_KEYSYMS};

/// X11 `Multi_key`（Compose 前缀键）的 keysym。
pub(crate) const MULTI_KEY: u32 = 0xFF20;

/// keysym 名称（不含 `XK_` 前缀）→ wire value。
pub(crate) fn keysym_from_name(name: &str) -> Option<u32> {
    if name == "NoSymbol" || name == "VoidSymbol" {
        return Some(0);
    }
    if let Some(hex) = name.strip_prefix('U') {
        if (4..=6).contains(&hex.len()) && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            let codepoint = u32::from_str_radix(hex, 16).ok()?;
            if codepoint <= 0x10_FFFF && !(0xD800..=0xDFFF).contains(&codepoint) {
                return Some(0x0100_0000 | codepoint);
            }
            return None;
        }
    }
    named_keysym_map().get(name).copied()
}

fn named_keysym_map() -> &'static HashMap<String, u32> {
    static NAMES: OnceLock<HashMap<String, u32>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut map = HashMap::with_capacity(2200);
        let mut value = 0u32;
        let mut previous = String::new();
        for line in NAMED_KEYSYMS.lines() {
            let mut fields = line.splitn(3, ',');
            let (Some(delta), Some(prefix_len), Some(suffix)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (Ok(delta), Ok(prefix_len)) =
                (u32::from_str_radix(delta, 16), prefix_len.parse::<usize>())
            else {
                continue;
            };
            let Some(next_value) = value.checked_add(delta) else {
                continue;
            };
            if prefix_len > previous.len() || !previous.is_char_boundary(prefix_len) {
                continue;
            }
            value = next_value;
            previous.truncate(prefix_len);
            previous.push_str(suffix);
            map.insert(previous.clone(), value);
        }
        map
    })
}

/// 把 keysym 译成 `y901_ui::Key`。
///
/// 返回 `None` 表示这不是一个可交给控件的按键（修饰键、死键、未知符号等）。
pub(crate) fn keysym_to_key(keysym: u32) -> Option<Key> {
    if let Some(character) = keysym_to_char(keysym) {
        return Some(Key::Char(character));
    }
    if is_compose_prefix_keysym(keysym) {
        return None;
    }
    Some(match keysym {
        0xFF0D | 0xFF8D => Key::Enter,
        0xFF08 => Key::Backspace,
        0xFF09 | 0xFF89 | 0xFE20 => Key::Tab,
        0xFF1B => Key::Escape,
        0xFFFF | 0xFF9F => Key::Delete,
        0xFF51 | 0xFF96 => Key::Left,
        0xFF52 | 0xFF97 => Key::Up,
        0xFF53 | 0xFF98 => Key::Right,
        0xFF54 | 0xFF99 => Key::Down,
        0xFF50 | 0xFF95 => Key::Home,
        0xFF57 | 0xFF9C => Key::End,
        0xFF55 | 0xFF9A => Key::PageUp,
        0xFF56 | 0xFF9B => Key::PageDown,
        0xFFBE..=0xFFD5 => Key::Function((keysym - 0xFFBE + 1) as u8),
        0xFFE1 | 0xFFE2 | 0xFFE3 | 0xFFE4 | 0xFFE9 | 0xFFEA => return None,
        _ => return None,
    })
}

/// 从 keysym 取可打印字符。
pub(crate) fn keysym_to_char(keysym: u32) -> Option<char> {
    match keysym {
        0x20..=0x7E | 0xA0..=0xFF => char::from_u32(keysym),
        0x20AC => Some('€'),
        0xFF80 => Some(' '),
        0xFFAA => Some('*'),
        0xFFAB => Some('+'),
        0xFFAC => Some(','),
        0xFFAD => Some('-'),
        0xFFAE => Some('.'),
        0xFFAF => Some('/'),
        0xFFB0..=0xFFB9 => char::from_u32(u32::from(b'0') + (keysym - 0xFFB0)),
        0xFFBD => Some('='),
        0x0100_0000..=0x0110_FFFF => {
            let codepoint = keysym & 0x00FF_FFFF;
            char::from_u32(codepoint).filter(|ch| !ch.is_control())
        }
        _ => legacy_keysym_to_char(keysym),
    }
}

fn legacy_keysym_to_char(keysym: u32) -> Option<char> {
    let key = u16::try_from(keysym).ok()?;
    let packed = LEGACY_UNICODE
        .binary_search_by_key(&key, |entry| (entry >> 16) as u16)
        .ok()
        .map(|index| LEGACY_UNICODE[index])?;
    char::from_u32(packed & 0xFFFF).filter(|ch| !ch.is_control())
}

fn char_to_keysym(ch: char) -> u32 {
    let codepoint = ch as u32;
    match codepoint {
        0x20..=0x7E | 0xA0..=0xFF => codepoint,
        0x20AC => 0x20AC,
        _ => {
            if let Some(entry) = LEGACY_UNICODE
                .iter()
                .find(|entry| *entry & 0xFFFF == codepoint)
            {
                entry >> 16
            } else {
                0x0100_0000 | codepoint
            }
        }
    }
}

/// 模拟 XKB 的 CapsLock 大写变换：只把选中符号转成大写形态，不切换为小写。
pub(crate) fn uppercase_keysym(keysym: u32) -> u32 {
    let Some(character) = keysym_to_char(keysym) else {
        return keysym;
    };
    let upper = if character == 'ß' {
        'ẞ'
    } else {
        let mut iter = character.to_uppercase();
        let first = iter.next().unwrap_or(character);
        if iter.next().is_some() || first == character {
            return keysym;
        }
        first
    };
    char_to_keysym(upper)
}

/// 是否为 X11/XKB dead-key keysym。
pub(crate) fn is_dead_key_keysym(keysym: u32) -> bool {
    matches!(
        keysym,
        0xFE50..=0xFE6F | 0xFE80..=0xFE8C | 0xFE90..=0xFE93
    )
}

/// 是否启动或延续 Compose 序列。
pub(crate) fn is_compose_prefix_keysym(keysym: u32) -> bool {
    keysym == MULTI_KEY || is_dead_key_keysym(keysym)
}

/// 是否为不参与文本输入的修饰/锁定类 keysym。
pub(crate) fn is_modifier_keysym(keysym: u32) -> bool {
    matches!(
        keysym,
        0xFE01..=0xFE13 | 0xFF14 | 0xFF7E | 0xFF7F | 0xFFE1..=0xFFEE
    )
}

/// 两个 keysym 是否构成大小写字母对（用于推断 XKB 自动类型）。
pub(crate) fn is_alpha_pair(first: u32, second: u32) -> bool {
    let (Some(a), Some(b)) = (keysym_to_char(first), keysym_to_char(second)) else {
        return false;
    };
    if a == b || !a.is_alphabetic() || !b.is_alphabetic() {
        return false;
    }
    uppercase_char(a).is_some_and(|upper| upper == b)
        || uppercase_char(b).is_some_and(|upper| upper == a)
}

fn uppercase_char(character: char) -> Option<char> {
    if character == 'ß' {
        return Some('ẞ');
    }
    let mut iter = character.to_uppercase();
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_and_unicode_keysyms_map_to_chars() {
        assert_eq!(keysym_to_char(0xE9), Some('é'));
        assert_eq!(keysym_to_key(0xE9), Some(Key::Char('é')));
        assert_eq!(keysym_to_char(0xFC), Some('ü'));
        assert_eq!(keysym_to_char(0x20AC), Some('€'));
        assert_eq!(keysym_to_char(0xA0), Some('\u{00A0}'));
        assert_eq!(keysym_to_char(0x0100_0041), Some('A'));
        assert_eq!(keysym_to_char(0x0100_03A9), Some('Ω'));
        assert_eq!(keysym_to_char(0x0100_0007), None);
        assert_eq!(keysym_to_char(0x0111_0000), None);
    }

    #[test]
    fn legacy_keysyms_decode_non_latin_scripts() {
        assert_eq!(keysym_to_char(0x06C1), Some('а'));
        assert_eq!(keysym_to_char(0x07E1), Some('α'));
        assert_eq!(keysym_to_char(0x07D9), Some('Ω'));
        assert_eq!(keysym_to_char(0x05C7), Some('ا'));
        assert_eq!(keysym_to_char(0x0DA1), Some('ก'));
        assert_eq!(keysym_to_char(0xFFFF_FFFF), None);
    }

    #[test]
    fn names_resolve_standard_and_unicode_forms() {
        assert_eq!(keysym_from_name("dead_acute"), Some(0xFE51));
        assert_eq!(keysym_from_name("Greek_omega"), Some(0x07F9));
        assert_eq!(keysym_from_name("Greek_OMEGA"), Some(0x07D9));
        assert_eq!(keysym_from_name("Multi_key"), Some(MULTI_KEY));
        assert_eq!(keysym_from_name("U20AC"), Some(0x0100_20AC));
        assert_eq!(keysym_from_name("U1F600"), Some(0x0101_F600));
        assert_eq!(keysym_from_name("NoSymbol"), Some(0));
        assert_eq!(keysym_from_name("U110000"), None);
    }

    #[test]
    fn navigation_function_and_keypad_keysyms_map_to_keys() {
        assert_eq!(keysym_to_key(0xFF1B), Some(Key::Escape));
        assert_eq!(keysym_to_key(0xFF0D), Some(Key::Enter));
        assert_eq!(keysym_to_key(0xFF08), Some(Key::Backspace));
        assert_eq!(keysym_to_key(0xFF09), Some(Key::Tab));
        assert_eq!(keysym_to_key(0xFE20), Some(Key::Tab));
        assert_eq!(keysym_to_key(0xFF51), Some(Key::Left));
        assert_eq!(keysym_to_key(0xFF52), Some(Key::Up));
        assert_eq!(keysym_to_key(0xFF53), Some(Key::Right));
        assert_eq!(keysym_to_key(0xFF54), Some(Key::Down));
        assert_eq!(keysym_to_key(0xFF50), Some(Key::Home));
        assert_eq!(keysym_to_key(0xFF57), Some(Key::End));
        assert_eq!(keysym_to_key(0xFF55), Some(Key::PageUp));
        assert_eq!(keysym_to_key(0xFF56), Some(Key::PageDown));
        assert_eq!(keysym_to_key(0xFFFF), Some(Key::Delete));
        assert_eq!(keysym_to_key(0xFFBE), Some(Key::Function(1)));
        assert_eq!(keysym_to_key(0xFFC9), Some(Key::Function(12)));
        assert_eq!(keysym_to_key(0xFFCA), Some(Key::Function(13)));
        assert_eq!(keysym_to_key(0xFFD5), Some(Key::Function(24)));
        assert_eq!(keysym_to_key(0xFFD6), None);
        assert_eq!(keysym_to_char(0xFFB7), Some('7'));
        assert_eq!(keysym_to_key(0xFFB7), Some(Key::Char('7')));
    }

    #[test]
    fn dead_keys_and_modifiers_do_not_emit_keys() {
        for keysym in [0xFE50..=0xFE6F, 0xFE80..=0xFE8C, 0xFE90..=0xFE93]
            .into_iter()
            .flatten()
            .chain(std::iter::once(MULTI_KEY))
        {
            assert_eq!(keysym_to_char(keysym), None, "keysym {keysym:#x}");
            assert_eq!(keysym_to_key(keysym), None, "keysym {keysym:#x}");
            assert!(is_compose_prefix_keysym(keysym), "keysym {keysym:#x}");
        }
        assert!(!is_compose_prefix_keysym(0xFE94));
        for keysym in [0xFFE1, 0xFFE3, 0xFFE9, 0xFE03, 0xFE11, 0xFF7E, 0xFF7F] {
            assert!(is_modifier_keysym(keysym), "keysym {keysym:#x}");
        }
        assert!(!is_modifier_keysym(0x61));
        assert!(!is_modifier_keysym(0xFE20), "ISO_Left_Tab 是导航键");
    }

    #[test]
    fn caps_transform_uppercases_selected_keysym() {
        assert_eq!(uppercase_keysym(0x61), 0x41);
        assert_eq!(uppercase_keysym(0x41), 0x41);
        assert_eq!(uppercase_keysym(0x20AC), 0x20AC);
        assert_eq!(uppercase_keysym(0x07F9), 0x07D9);
        assert_eq!(uppercase_keysym(0xFE51), 0xFE51);
        assert_eq!(
            uppercase_keysym('ß' as u32),
            keysym_from_name("U1E9E").expect("U1E9E keysym")
        );
    }

    #[test]
    fn alpha_pair_detection_handles_latin2_and_greek() {
        assert!(is_alpha_pair('a' as u32, 'A' as u32));
        assert!(is_alpha_pair(0x07E1, 0x07C1));
        assert!(is_alpha_pair('æ' as u32, 'Æ' as u32));
        assert!(!is_alpha_pair('1' as u32, '!' as u32));
        assert!(!is_alpha_pair(0x20AC, 0x20AC));
        assert!(!is_alpha_pair('a' as u32, 'B' as u32));
    }
}
