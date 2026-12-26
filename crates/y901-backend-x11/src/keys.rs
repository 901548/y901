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
//! Unicode keysym（`0x0100_0000 | codepoint`）、旧式非 Latin-1 keysym
//! （希腊文/西里尔文/泰文等）、数字键盘字符，以及 Enter / Backspace /
//! Tab / Escape / 方向键（+ Delete/Home/End/PageUp/PageDown/F1~F24）。
//!
//! dead-key / Compose 状态机在同 crate 的私有 `compose` 模块中；本模块
//! 只负责识别死键前缀并解释 keysym。多 group 布局由同 crate 的 `xkb` 模块
//! 处理，本层保留 core keyboard mapping 的列选择与回退。

#[cfg(any(unix, test))]
use std::collections::HashMap;
#[cfg(any(unix, test))]
use std::sync::OnceLock;
use y901_ui::Key;

/// X11 `Multi_key`（Compose 前缀键）的 keysym。
pub(crate) const MULTI_KEY: u32 = 0xFF20;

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

    /// 按 Shift / AltGr（Mod5）选择第 1 个 XKB group 的 keysym。
    ///
    /// XKB 通过 core `GetKeyboardMapping` 暴露的列布局不是简单的
    /// `[base, shift, altgr, shift+altgr]`：前四列是
    /// `[G1L1, G1L2, G2L1, G2L2]`，G1 的第 3/4 级在列 4/5。
    /// 单 group 布局会把 G1 镜像到 G2 槽位（列 2/3 与 0/1 相同），
    /// 因此这里按表结构选择列；旧式 4 列表仍按紧凑布局解释。
    pub fn keysym_for_level(&self, keycode: u8, shift: bool, altgr: bool) -> Option<u32> {
        let per = self.keysyms_per_keycode as usize;
        if per == 0 {
            return None;
        }
        let base = |shifted: bool| -> Option<u32> {
            if shifted {
                self.keysym(keycode, 1)
                    .filter(|&keysym| keysym != 0)
                    .or_else(|| self.keysym(keycode, 0))
            } else {
                self.keysym(keycode, 0)
            }
        };
        if !altgr {
            return base(shift);
        }
        if per <= 4 {
            return self
                .keysym(keycode, 2 + usize::from(shift))
                .or_else(|| base(shift));
        }
        if !self.has_xkb_level3_columns() {
            return base(shift);
        }
        let level3 = self.keysym(keycode, 4).unwrap_or(0);
        let selected = if shift {
            self.keysym(keycode, 5).unwrap_or(0)
        } else {
            level3
        };
        if selected != 0 {
            return Some(selected);
        }
        if level3 == 0 {
            base(shift)
        } else {
            Some(0)
        }
    }

    /// XKB core map 是否把 G1 的第 3/4 级放在列 4/5。
    ///
    /// 单 group 布局会把 G1 镜像进 G2 槽位（列 2/3 与 0/1 相同）；
    /// 多个 group 且存在宽于两级的 group 时，G1 的扩展列也位于 4/5。
    /// 完整 group 切换由同 crate 的 `xkb` 模块处理，不在本层范围内。
    fn has_xkb_level3_columns(&self) -> bool {
        let per = self.keysyms_per_keycode as usize;
        if per < 4 {
            return false;
        }
        if per >= 8 {
            return true;
        }
        let rows = self.keysyms.len() / per;
        rows > 0
            && (0..rows).all(|row| {
                let start = row * per;
                self.keysyms[start + 2] == self.keysyms[start]
                    && self.keysyms[start + 3] == self.keysyms[start + 1]
            })
    }

    /// 按完整 X11 `state` 选 keysym：Shift / AltGr 之外还应用 CapsLock。
    ///
    /// CapsLock 只翻转可打印字母键的大小写，不把 `1` 变成 `!`；这与
    /// XKB 的语义一致。完整 group（布局）切换由同 crate 的 `xkb` 模块负责，
    /// 不在 core keyboard mapping 的这一列选择中。
    #[cfg(any(unix, test))]
    pub(crate) fn keysym_for_state(&self, keycode: u8, state: u16) -> Option<u32> {
        let shift = state & 0x01 != 0;
        let caps = state & 0x02 != 0;
        let altgr = altgr_from_state(state);
        let selected = self.keysym_for_level(keycode, shift, altgr)?;
        if !caps || !is_alphabetic_key(selected) {
            return Some(selected);
        }
        let toggled = self.keysym_for_level(keycode, !shift, altgr);
        if toggled.is_some_and(is_alphabetic_key) {
            toggled
        } else {
            Some(selected)
        }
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
    if is_compose_prefix_keysym(keysym) {
        return None;
    }
    Some(match keysym {
        0xFF0D | 0xFF8D => Key::Enter, // Return / KP_Enter
        0xFF08 => Key::Backspace,
        0xFF09 | 0xFF89 | 0xFE20 => Key::Tab, // Tab / KP_Tab / ISO_Left_Tab
        0xFF1B => Key::Escape,
        0xFFFF | 0xFF9F => Key::Delete,   // Delete / KP_Delete
        0xFF51 | 0xFF96 => Key::Left,     // Left / KP_Left
        0xFF52 | 0xFF97 => Key::Up,       // Up / KP_Up
        0xFF53 | 0xFF98 => Key::Right,    // Right / KP_Right
        0xFF54 | 0xFF99 => Key::Down,     // Down / KP_Down
        0xFF50 | 0xFF95 => Key::Home,     // Home / KP_Home
        0xFF57 | 0xFF9C => Key::End,      // End / KP_End
        0xFF55 | 0xFF9A => Key::PageUp,   // PageUp / KP_Page_Up
        0xFF56 | 0xFF9B => Key::PageDown, // PageDown / KP_Page_Down
        0xFFBE..=0xFFD5 => Key::Function((keysym - 0xFFBE + 1) as u8), // F1..F24
        0xFFE1 | 0xFFE2 | 0xFFE3 | 0xFFE4 | 0xFFE9 | 0xFFEA => return None, // 修饰键本身不产生字符
        _ => return None,
    })
}

/// 从 keysym 取字符（仅当它是可打印字符时）。
pub fn keysym_to_char(keysym: u32) -> Option<char> {
    match keysym {
        0x20..=0x7E | 0xA0..=0xFF => char::from_u32(keysym),
        // EuroSign 在多数欧洲布局上是 AltGr+E，不在 Latin-1 区。
        0x20AC => Some('€'),
        // 数字键盘字符。NumLock 开启时服务器给的是 KP_* keysym，
        // 不是 ASCII 列；不做这步会出现“小键盘打不出数字”。
        0xFF80 => Some(' '), // KP_Space
        0xFFAA => Some('*'), // KP_Multiply
        0xFFAB => Some('+'), // KP_Add
        0xFFAC => Some(','), // KP_Separator
        0xFFAD => Some('-'), // KP_Subtract
        0xFFAE => Some('.'), // KP_Decimal
        0xFFAF => Some('/'), // KP_Divide
        0xFFB0..=0xFFB9 => char::from_u32(u32::from(b'0') + (keysym - 0xFFB0)),
        0xFFBD => Some('='), // KP_Equal
        // X11 Unicode keysym：`0x01000000 | Unicode 码点`。
        0x0100_0000..=0x0110_FFFF => {
            let codepoint = keysym & 0x00FF_FFFF;
            char::from_u32(codepoint).filter(|ch| !ch.is_control())
        }
        _ => legacy_keysym_to_char(keysym),
    }
}

/// 是否为 X11 dead-key keysym。
///
/// 范围来自 `keysymdef.h`：`dead_grave..dead_currency`（`0xFE50..=0xFE6F`）、
/// 各语言组合死键（`0xFE80..=0xFE8C`）与下划线类死键
/// （`0xFE90..=0xFE93`）；区间之间的空档没有定义。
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
///
/// Compose 组字期间按下 Shift/Ctrl/Alt 等修饰键不能取消序列：例如
/// `dead_acute` 之后按 Shift 再按 `E` 仍应得到 `É`。
#[cfg(any(unix, test))]
pub(crate) fn is_modifier_keysym(keysym: u32) -> bool {
    matches!(
        keysym,
        0xFE01..=0xFE13 | 0xFF14 | 0xFF7E | 0xFF7F | 0xFFE1..=0xFFEE
    )
}

/// keysym 名称（不含 `XK_` 前缀）→ wire value。
///
/// 供 X11 Compose 文件解析使用；`UXXXX` 形式按 Unicode keysym 规则生成。
#[cfg(any(unix, test))]
pub(crate) fn keysym_from_name(name: &str) -> Option<u32> {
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

#[cfg(any(unix, test))]
fn named_keysym_map() -> &'static HashMap<String, u32> {
    static NAMES: OnceLock<HashMap<String, u32>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut map = HashMap::with_capacity(2200);
        let mut value = 0u32;
        let mut previous = String::new();
        for line in crate::keys_data::NAMED_KEYSYMS.lines() {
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

fn legacy_keysym_to_char(keysym: u32) -> Option<char> {
    let key = u16::try_from(keysym).ok()?;
    let packed = crate::keys_data::LEGACY_UNICODE
        .binary_search_by_key(&key, |entry| (entry >> 16) as u16)
        .ok()
        .map(|index| crate::keys_data::LEGACY_UNICODE[index])?;
    char::from_u32(packed & 0xFFFF).filter(|ch| !ch.is_control())
}

#[cfg(any(unix, test))]
fn is_alphabetic_key(keysym: u32) -> bool {
    keysym_to_char(keysym).is_some_and(char::is_alphabetic)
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

    fn keymap_with_width(rows: &[&[u32]]) -> Keymap {
        let width = rows.first().map_or(0, |row| row.len() as u8);
        let mut keysyms = Vec::new();
        for row in rows {
            assert_eq!(row.len(), width as usize);
            keysyms.extend_from_slice(row);
        }
        Keymap {
            first_keycode: 8,
            keysyms_per_keycode: width,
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
        let dead_keys = [0xFE50..=0xFE6F, 0xFE80..=0xFE8C, 0xFE90..=0xFE93];
        for dead in dead_keys
            .into_iter()
            .flatten()
            .chain(std::iter::once(MULTI_KEY))
        {
            assert_eq!(keysym_to_char(dead), None, "keysym {dead:#x}");
            assert_eq!(keysym_to_key(dead), None, "keysym {dead:#x}");
            assert!(is_compose_prefix_keysym(dead), "keysym {dead:#x}");
        }
        assert!(!is_compose_prefix_keysym(0xFE94));
        assert!(!is_compose_prefix_keysym(0x61));
    }

    #[test]
    fn unicode_keysyms_decode_unicode_scalars() {
        assert_eq!(keysym_to_char(0x0100_0041), Some('A'));
        assert_eq!(keysym_to_key(0x0100_03A9), Some(Key::Char('Ω')));
        assert_eq!(keysym_to_char(0x0100_0416), Some('Ж'));
        assert_eq!(keysym_to_char(0x0101_F600), Some('😀'));
        assert_eq!(keysym_to_char(0x0100_0007), None);
        assert_eq!(keysym_to_char(0x0100_D800), None);
        assert_eq!(keysym_to_char(0x0111_0000), None);
    }

    #[test]
    fn legacy_keysyms_decode_non_latin_scripts() {
        assert_eq!(keysym_to_char(0x06C1), Some('а'));
        assert_eq!(keysym_to_key(0x07E1), Some(Key::Char('α')));
        assert_eq!(keysym_to_char(0x05C7), Some('ا'));
        assert_eq!(keysym_to_char(0x0DA1), Some('ก'));
        assert_eq!(keysym_to_char(0xFFFF_FFFF), None);
    }

    #[test]
    fn keypad_keysyms_produce_characters_and_navigation() {
        for (keysym, ch) in [
            (0xFF80, ' '),
            (0xFFAA, '*'),
            (0xFFAB, '+'),
            (0xFFAC, ','),
            (0xFFAD, '-'),
            (0xFFAE, '.'),
            (0xFFAF, '/'),
            (0xFFB0, '0'),
            (0xFFB9, '9'),
            (0xFFBD, '='),
        ] {
            assert_eq!(keysym_to_char(keysym), Some(ch), "keysym {keysym:#x}");
        }
        for (keysym, key) in [
            (0xFF89, Key::Tab),
            (0xFF95, Key::Home),
            (0xFF96, Key::Left),
            (0xFF97, Key::Up),
            (0xFF98, Key::Right),
            (0xFF99, Key::Down),
            (0xFF9A, Key::PageUp),
            (0xFF9B, Key::PageDown),
            (0xFF9C, Key::End),
            (0xFF9F, Key::Delete),
        ] {
            assert_eq!(keysym_to_key(keysym), Some(key), "keysym {keysym:#x}");
        }
    }

    #[test]
    fn function_keys_cover_f1_through_f24() {
        assert_eq!(keysym_to_key(0xFFBE), Some(Key::Function(1)));
        assert_eq!(keysym_to_key(0xFFC9), Some(Key::Function(12)));
        assert_eq!(keysym_to_key(0xFFCA), Some(Key::Function(13)));
        assert_eq!(keysym_to_key(0xFFD5), Some(Key::Function(24)));
        assert_eq!(keysym_to_key(0xFFD6), None);
    }

    #[test]
    fn keysym_names_resolve_standard_and_unicode_forms() {
        assert_eq!(keysym_from_name("dead_acute"), Some(0xFE51));
        assert_eq!(keysym_from_name("Greek_alpha"), Some(0x07E1));
        assert_eq!(keysym_from_name("Multi_key"), Some(MULTI_KEY));
        assert_eq!(keysym_from_name("U20AC"), Some(0x0100_20AC));
        assert_eq!(keysym_from_name("U1F600"), Some(0x0101_F600));
        assert_eq!(keysym_from_name("U110000"), None);
        assert_eq!(keysym_from_name("ring"), None);
    }

    #[test]
    fn modifier_keysyms_are_distinct_from_navigation() {
        for keysym in [0xFFE1, 0xFFE3, 0xFFE9, 0xFFEB, 0xFE03, 0xFF7E, 0xFF7F] {
            assert!(is_modifier_keysym(keysym), "keysym {keysym:#x}");
        }
        assert!(!is_modifier_keysym(0x61));
        assert!(!is_modifier_keysym(0xFE20), "ISO_Left_Tab 是导航键");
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
    fn xkb_single_group_map_reads_altgr_from_columns_four_and_five() {
        let map = keymap_with_width(&[
            &[0x65, 0x45, 0x65, 0x45, 0x20AC, 0x20AC],
            &[0x61, 0x41, 0x61, 0x41, 0, 0],
            &[0x71, 0x51, 0x71, 0x51, 0xFE51, 0xFE51],
            &[0xFF0D, 0, 0xFF0D, 0, 0, 0],
        ]);
        assert_eq!(map.keysym_for_level(8, false, false), Some(0x65));
        assert_eq!(map.keysym_for_level(8, true, false), Some(0x45));
        assert_eq!(map.keysym_for_level(8, false, true), Some(0x20AC));
        assert_eq!(map.keysym_for_level(8, true, true), Some(0x20AC));
        assert_eq!(map.keysym_for_state(8, 0x80), Some(0x20AC));
        assert_eq!(
            map.keysym_for_level(9, false, true),
            Some(0x61),
            "没有 AltGr 层的键回退到 base"
        );
        assert_eq!(map.keysym_for_level(9, true, true), Some(0x41));
        assert_eq!(map.keysym_for_level(10, false, true), Some(0xFE51));
        assert_eq!(map.keysym_for_state(10, 0x80), Some(0xFE51));
        assert_eq!(
            map.keysym_for_level(11, true, false),
            Some(0xFF0D),
            "ONE_LEVEL 键在 Shift 下仍返回 base"
        );
    }

    #[test]
    fn xkb_multi_group_map_keeps_group_two_out_of_altgr() {
        let map = keymap_with_width(&[
            &[0x65, 0x45, 0x65, 0x45, 0x20AC, 0x20AC],
            &[0x7A, 0x5A, 0x79, 0x59, 0, 0],
        ]);
        assert_eq!(map.keysym_for_level(8, false, true), Some(0x65));
        assert_eq!(map.keysym_for_level(8, true, true), Some(0x45));
        assert_eq!(map.keysym_for_state(8, 0x80), Some(0x65));

        let map = keymap_with_width(&[
            &[0x65, 0x45, 0x79, 0x59, 0x20AC, 0x20AC, 0xFE51, 0xFE51],
            &[0x7A, 0x5A, 0x79, 0x59, 0xFE51, 0xFE51, 0, 0],
        ]);
        assert_eq!(map.keysym_for_level(8, false, true), Some(0x20AC));
        assert_eq!(map.keysym_for_level(8, true, true), Some(0x20AC));
        assert_eq!(map.keysym_for_state(8, 0x80), Some(0x20AC));
    }

    #[test]
    fn xkb_single_group_caps_lock_and_altgr() {
        let map = keymap_with_width(&[
            &[0x65, 0x45, 0x65, 0x45, 0x20AC, 0x20AC],
            &[0x31, 0x21, 0x31, 0x21, 0, 0],
        ]);
        assert_eq!(map.keysym_for_state(8, 0x02), Some(0x45));
        assert_eq!(map.keysym_for_state(8, 0x03), Some(0x65));
        assert_eq!(map.keysym_for_state(8, 0x80), Some(0x20AC));
        assert_eq!(map.keysym_for_state(8, 0x82), Some(0x20AC));
        assert_eq!(map.keysym_for_state(9, 0x82), Some(0x31));
        assert_eq!(map.keysym_for_state(9, 0x83), Some(0x21));
    }

    #[test]
    fn altgr_state_uses_mod5() {
        assert!(!altgr_from_state(0));
        assert!(altgr_from_state(0x80));
        assert!(altgr_from_state(0x81));
    }

    #[test]
    fn caps_lock_toggles_letters_but_not_symbols() {
        let map = keymap(&[[0x61, 0x41, 0, 0], [0x31, 0x21, 0, 0], [0xE9, 0xC9, 0, 0]]);
        assert_eq!(map.keysym_for_state(8, 0), Some(0x61));
        assert_eq!(map.keysym_for_state(8, 0x01), Some(0x41));
        assert_eq!(map.keysym_for_state(8, 0x02), Some(0x41));
        assert_eq!(map.keysym_for_state(8, 0x03), Some(0x61));
        assert_eq!(map.keysym_for_state(9, 0x02), Some(0x31));
        assert_eq!(map.keysym_for_state(9, 0x03), Some(0x21));
        assert_eq!(map.keysym_for_state(10, 0x02), Some(0xC9));
        assert_eq!(map.keysym_for_state(10, 0x03), Some(0xE9));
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
