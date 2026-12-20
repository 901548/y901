//! 键盘：keycode → keysym → `y901_ui::Key` / `char`。
//!
//! ## 为什么要两步
//!
//! X11 的 `KeyPress` 事件只告诉你 **keycode**（一个物理键位的编号，如 38）。
//! 它是**布局相关**的：keycode 38 在 US 布局上是 `a`，在德语布局上可能是 `a` 也可能不是。
//! 所以必须先向服务器要 **keyboard mapping 表**（keycode → keysym），
//! 再把 keysym 译成字符/功能键。
//!
//! ## 覆盖范围
//!
//! ASCII 32~126、Latin-1 可打印区（`0xA0..=0xFF`，即 `é`/`ü` 等）、
//! EuroSign，以及 Enter / Backspace / Tab / Escape / 方向键
//! （+ Delete/Home/End/PageUp/PageDown）。
//!
//! **不做**：dead-key / Compose 状态机（keysym 被识别为死键时直接丢弃，
//! 由 IBus 等输入法框架处理），非 Latin-1 布局的预编辑映射。

use y901_ui::Key;

/// 一张 keyboard mapping 表：keycode → 若干个 keysym（按修饰键分列）。
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    /// 本表的第一个 keycode（通常 8）
    pub first_keycode: u8,
    /// 每个 keycode 有几个 keysym（通常 2~7）
    pub keysyms_per_keycode: u8,
    /// 扁平存储：`keysyms[i * keysyms_per_keycode + col]`
    pub keysyms: Vec<u32>,
}

impl Keymap {
    /// 取某个 keycode 在指定列上的 keysym。
    pub fn keysym(&self, keycode: u8, col: usize) -> Option<u32> {
        if self.keysyms_per_keycode == 0 {
            return None;
        }
        let idx = keycode.checked_sub(self.first_keycode)? as usize;
        let per = self.keysyms_per_keycode as usize;
        if col >= per {
            return None;
        }
        self.keysyms.get(idx * per + col).copied()
    }

    /// 按修饰键选列：Shift 选 level 2，AltGr（Mod5）选 level 3，
    /// 两者同时按下选 level 4。
    ///
    /// XKB 的 group 0 列顺序是 `[base, shift, altgr, shift+altgr]`。
    /// 之前只读列 0/1，导致 AltGr 字符（`€`、`@` 在部分布局上）
    /// 被映射成 base 列的键，既输不出字符，也会给 IBus 传错 keyval。
    pub fn keysym_for_level(&self, keycode: u8, shift: bool, altgr: bool) -> Option<u32> {
        let col = usize::from(shift) + 2 * usize::from(altgr);
        self.keysym(keycode, col).or_else(|| {
            // 有些旧 keymap 只有 2 列：AltGr 组合退回 base/shift，
            // 至少保持修饰键前的行为，不产生错误字符。
            if altgr {
                self.keysym(keycode, usize::from(shift))
            } else {
                None
            }
        })
    }

    /// 取"普通"与"Shift"两列的 keysym（列 0/1）。
    pub fn plain_and_shift(&self, keycode: u8) -> (Option<u32>, Option<u32>) {
        (self.keysym(keycode, 0), self.keysym(keycode, 1))
    }

    /// 统计：表里有多少个可输出 ASCII 可打印字符的键位。
    pub fn ascii_coverage(&self) -> usize {
        if self.keysyms_per_keycode == 0 {
            return 0;
        }
        // 只遍历**表里真正存在**的 keycode 数（len / per），
        // 而不是猜 256 个——猜大了既浪费又容易把表尾的 0 当成有效键。
        let n_keycodes = self.keysyms.len() / self.keysyms_per_keycode as usize;
        let mut n = 0;
        for idx in 0..n_keycodes {
            let ks = self.keysyms[idx * self.keysyms_per_keycode as usize];
            if (0x20..=0x7E).contains(&ks) {
                n += 1;
            }
        }
        n
    }
}

/// 把 keysym 译成 `y901_ui::Key`。
///
/// 返回：`Some(Key)` 表示这是一个"有意义的键"；`None` 表示本轮不支持。
///
/// 为什么把 ASCII 可打印字符也是 `Key::Char`：y901 的 `Key` 枚举里
/// `Char(char)` 就是"字符键"的表达方式，与 Win32 路径保持一致。
pub fn keysym_to_key(keysym: u32) -> Option<Key> {
    // Latin-1 可打印区：keysym 值直接等于 Unicode 码点。
    // 0xA0 是 NBSP，仍是合法可输入字符；0xAD 是软连字符，输入法/排版层
    // 会决定是否可见，这里仍按字符上报。
    if let Some(c) = keysym_to_char(keysym) {
        return Some(Key::Char(c));
    }
    Some(match keysym {
        0xFF0D | 0xFF8D => Key::Enter, // Return / KP_Enter
        0xFF08 => Key::Backspace,
        0xFF09 | 0xFE20 => Key::Tab, // Tab / ISO_Left_Tab
        0xFF1B => Key::Escape,
        0xFFFF => Key::Delete,
        0xFF51 => Key::Left,
        0xFF52 => Key::Up,
        0xFF53 => Key::Right,
        0xFF54 => Key::Down,
        0xFF50 => Key::Home,
        0xFF57 => Key::End,
        0xFF55 => Key::PageUp,
        0xFF56 => Key::PageDown,
        0xFFBE..=0xFFC9 => Key::Function((keysym - 0xFFBE + 1) as u8), // F1..F12
        0xFFE1 | 0xFFE2 | 0xFFE3 | 0xFFE4 | 0xFFE9 | 0xFFEA => return None, // 修饰键本身不产生字符
        // dead-key keysym（dead_grave..dead_greek）。没有 Compose 状态机时
        // 不能把它们当成普通字符插入；交给 IBus 或直接丢弃。
        0xFE50..=0xFE5F => return None,
        _ => return None,
    })
}

/// 从 keysym 取字符（仅当它是可打印字符时）。
pub fn keysym_to_char(keysym: u32) -> Option<char> {
    match keysym {
        0x20..=0x7E | 0xA0..=0xFF => char::from_u32(keysym),
        // EuroSign 在多数欧洲布局上是 AltGr+E，不在 Latin-1 区。
        0x20AC => Some('€'),
        _ => None,
    }
}

/// X11 修饰键位掩码 → `y901_ui::Modifiers`。
///
/// 位定义（X11 规范 §5.2）：Shift=1<<0, Lock=1<<1, Control=1<<2, Mod1(Alt)=1<<3。
/// **X11 keysym → IBus keyval**。
///
/// 为何是恒等映射：IBus 的 `keyval` 直接用 X11 keysym
/// （`IBUS_KEY_a = 0x61`、`IBUS_KEY_Left = 0xFF51`……两者取值完全一致），
/// 所以不需要另写一张表，复用 `Keymap` 查出来的 keysym 即可。
pub fn ibus_keyval(keysym: u32) -> u32 {
    keysym
}

/// **X11 `state` 位 → IBus modifier 位**。
///
/// 两者对于前几位的定义恰好相同：
/// `Shift=1<<0`、`Lock=1<<1`、`Control=1<<2`、`Mod1=1<<3`、`Mod4=1<<6`。
/// 需要做的只是**按位清掉鼠标键状态**（X11 把按住的按键也放在
/// `state` 的高位），否则 IBus 会看到奇怪的按键状态。
pub fn ibus_state(state: u16) -> u32 {
    // 鼠标按键位：Button1..5 = 1<<8 .. 1<<12；只保留真正的修饰键
    (state as u32) & 0x00FF
}

/// IBus 的释放标志（`IBUS_RELEASE_MASK`）。
///
/// 之前 X11 只在 KeyPress 时调用 `ProcessKeyEvent`，IBus 引擎看不到
/// 释放事件，修饰键跟踪与切换键可能错乱。释放事件必须带这个高位。
pub const IBUS_RELEASE_MASK: u32 = 1 << 30;

/// 把 `state` 与按下/释放方向合成 IBus 的 modifier 位。
pub fn ibus_state_for_event(state: u16, pressed: bool) -> u32 {
    let base = ibus_state(state);
    if pressed {
        base
    } else {
        base | IBUS_RELEASE_MASK
    }
}

/// 从 X11 `state` 判断 AltGr 是否按下。
///
/// 标准 XKB 把 `ISO_Level3_Shift` 放在 Mod5（`1 << 7`）。
pub fn altgr_from_state(state: u16) -> bool {
    state & 0x80 != 0
}

/// 从 X11 `state` 位提取平台无关的 `Modifiers`（Shift / Ctrl / Alt）。
pub fn modifiers_from_state(state: u16) -> y901_ui::Modifiers {
    y901_ui::Modifiers {
        shift: state & 0x01 != 0,
        ctrl: state & 0x04 != 0,
        alt: state & 0x08 != 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keymap(cols: &[[u32; 4]]) -> Keymap {
        let mut keysyms = Vec::with_capacity(cols.len() * 4);
        for row in cols {
            keysyms.extend_from_slice(row);
        }
        Keymap {
            first_keycode: 8,
            keysyms_per_keycode: 4,
            keysyms,
        }
    }

    #[test]
    fn latin1_keysyms_map_to_chars() {
        assert_eq!(keysym_to_char(0xE9), Some('é'));
        assert_eq!(keysym_to_key(0xE9), Some(Key::Char('é')));
        assert_eq!(keysym_to_char(0xFC), Some('ü'));
        assert_eq!(keysym_to_char(0x20AC), Some('€'));
        assert_eq!(keysym_to_char(0xA0), Some('\u{00A0}'));
    }

    #[test]
    fn dead_keys_do_not_produce_characters() {
        for dead in 0xFE50..=0xFE5F {
            assert_eq!(keysym_to_char(dead), None, "keysym {dead:#x}");
            assert_eq!(keysym_to_key(dead), None, "keysym {dead:#x}");
        }
    }

    #[test]
    fn altgr_selects_level3_column() {
        // base='e', shift='E', altgr='€', shift+altgr=0。
        let map = keymap(&[[0x65, 0x45, 0x20AC, 0]]);
        assert_eq!(map.keysym_for_level(8, false, false), Some(0x65));
        assert_eq!(map.keysym_for_level(8, true, false), Some(0x45));
        assert_eq!(map.keysym_for_level(8, false, true), Some(0x20AC));
        assert_eq!(map.keysym_for_level(8, true, true), Some(0));
    }

    #[test]
    fn altgr_falls_back_when_keymap_has_only_two_columns() {
        let map = Keymap {
            first_keycode: 8,
            keysyms_per_keycode: 2,
            keysyms: vec![0x65, 0x45],
        };
        assert_eq!(map.keysym_for_level(8, false, true), Some(0x65));
        assert_eq!(map.keysym_for_level(8, true, true), Some(0x45));
    }

    #[test]
    fn altgr_state_uses_mod5() {
        assert!(!altgr_from_state(0));
        assert!(altgr_from_state(0x80));
        assert!(altgr_from_state(0x81));
    }

    #[test]
    fn release_events_set_ibus_release_mask() {
        assert_eq!(ibus_state_for_event(0x01, true), 0x01);
        assert_eq!(ibus_state_for_event(0x01, false), 0x01 | IBUS_RELEASE_MASK);
        // 鼠标位必须被清掉，但释放位保留。
        assert_eq!(
            ibus_state_for_event(0x01 | (1 << 8), false),
            0x01 | IBUS_RELEASE_MASK
        );
    }
}
