//! 私有 XKB keymap 解析与 evdev → `y901_ui::Key` 翻译。
//!
//! Wayland 的 `wl_keyboard.key` 是 Linux evdev keycode，不含布局信息；布局由
//! compositor 通过 `wl_keyboard.keymap`（XKB 文本）下发。本模块在纯 Rust 中解析
//! 该文本，选择 layout group 与 level，应用 CapsLock 规则，并保留一份确定的
//! US 后备用于 compositor 尚未下发 keymap 或 keymap 不可解析的情况。
//!
//! 解析失败时整体回退 US，不尝试“修复”或重新分词 keymap；一旦收到可解析的
//! keymap，则只信任该 keymap，未映射的物理键返回 `None`，不会偷偷回退 US。

use std::collections::HashMap;

use y901_ui::{Key, Modifiers};

use crate::keysym::{is_alpha_pair, keysym_from_name, keysym_to_key, uppercase_keysym};

/// Wayland `wl_keyboard.keymap` 可接受的最大文本长度。
pub(crate) const MAX_KEYMAP_BYTES: usize = 8 * 1024 * 1024;

const MAX_KEYMAP_TOKENS: usize = 500_000;
const MAX_TYPES: usize = 2048;
const MAX_XKB_KEYCODE: u32 = 1024;
const MAX_GROUPS: usize = 8;
const MAX_LEVELS: usize = 32;
const XKB_KEYCODE_OFFSET: u32 = 8;

const MOD_SHIFT: u32 = 1 << 0;
const MOD_LOCK: u32 = 1 << 1;
const MOD_CONTROL: u32 = 1 << 2;
const MOD_MOD1: u32 = 1 << 3;
const MOD_MOD2: u32 = 1 << 4;
const MOD_MOD3: u32 = 1 << 5;
const MOD_MOD4: u32 = 1 << 6;
const MOD_MOD5: u32 = 1 << 7;
const MOD_EFFECTIVE_MASK: u32 = 0xFF;

const MOD_ALT: u32 = MOD_MOD1;
const MOD_NUMLOCK: u32 = MOD_MOD2;
const MOD_LEVEL5: u32 = MOD_MOD3;
const MOD_SUPER: u32 = MOD_MOD4;
const MOD_LEVEL3: u32 = MOD_MOD5;

/// XKB keymap 解析错误。
///
/// 所有错误都按 fail-closed 处理：调用方丢弃该 keymap 并回退内置 US 映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeymapError {
    /// 输入超过 [`MAX_KEYMAP_BYTES`]。
    TooLarge,
    /// 基础语法、括号或语句结构畸形。
    InvalidSyntax,
    /// 输入包含 `include`；本解析器只接受 compositor 已展开的文本 keymap。
    UnsupportedInclude,
    /// 顶层出现未知/不支持的 XKB section。
    UnsupportedSection,
    /// group 选择器超出 1..=8。
    UnsupportedGroup,
    /// level 选择器为 0 或超过支持范围。
    UnsupportedLevel,
    /// token、key、type 或 level 数量超过本模块的有界上限。
    LimitExceeded,
    /// 空 keymap 或解析后没有任何可用 key 定义。
    Empty,
    /// 字节流不是严格 UTF-8。
    InvalidUtf8,
}

/// 一次 `wl_keyboard.modifiers` 事件的完整状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModifierState {
    depressed: u32,
    latched: u32,
    locked: u32,
    group: u32,
}

impl ModifierState {
    /// 记录 compositor 给出的 XKB 修饰掩码与当前 group。
    pub(crate) fn new(depressed: u32, latched: u32, locked: u32, group: u32) -> Self {
        Self {
            depressed,
            latched,
            locked,
            group,
        }
    }

    fn effective(self) -> u32 {
        (self.depressed | self.latched | self.locked) & MOD_EFFECTIVE_MASK
    }

    /// 转换为框架公开的 `Modifiers`。
    ///
    /// 只从按住/锁存状态提取 Shift/Ctrl/Alt；CapsLock 是锁定态，不能冒充 Shift。
    pub(crate) fn framework(self) -> Modifiers {
        let active = (self.depressed | self.latched) & MOD_EFFECTIVE_MASK;
        Modifiers {
            shift: active & MOD_SHIFT != 0,
            ctrl: active & MOD_CONTROL != 0,
            alt: active & MOD_ALT != 0,
        }
    }

    fn group(self) -> usize {
        self.group as usize
    }
}

/// 一个按键的翻译结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TranslatedKey {
    /// 框架按键。
    pub(crate) key: Key,
    /// 若该键产生可打印字符，附带字符；控件仍通过 `Key::Char` 消费。
    pub(crate) character: Option<char>,
}

/// 把已选出的 keysym 译成框架按键。
pub(crate) fn translate_keysym(keysym: u32) -> Option<TranslatedKey> {
    if keysym == 0 {
        return None;
    }
    let key = keysym_to_key(keysym)?;
    Some(TranslatedKey {
        key,
        character: match key {
            Key::Char(character) => Some(character),
            _ => None,
        },
    })
}

/// 解析一个 XKB 文本 keymap。
#[derive(Clone, Debug)]
pub(crate) struct XkbKeymap {
    keys: HashMap<u32, KeyEntry>,
}

impl XkbKeymap {
    /// 解析 compositor 下发的完整 XKB keymap 文本。
    pub(crate) fn parse(source: &str) -> Result<Self, KeymapError> {
        if source.is_empty() {
            return Err(KeymapError::Empty);
        }
        if source.len() > MAX_KEYMAP_BYTES {
            return Err(KeymapError::TooLarge);
        }
        let tokens = lex(source)?;
        if tokens.is_empty() {
            return Err(KeymapError::Empty);
        }
        Parser { tokens, pos: 0 }.parse_keymap()
    }

    fn keysym(&self, evdev_keycode: u32, modifiers: ModifierState) -> Option<u32> {
        let xkb_keycode = evdev_keycode.checked_add(XKB_KEYCODE_OFFSET)?;
        if xkb_keycode > MAX_XKB_KEYCODE {
            return None;
        }
        let entry = self.keys.get(&xkb_keycode)?;
        let group = entry
            .groups
            .get(modifiers.group())
            .and_then(Option::as_ref)
            .or_else(|| entry.groups.first().and_then(Option::as_ref))?;
        group.resolve(modifiers.effective())
    }
}

/// 解析并消费一串物理键：优先使用已解析的 keymap，缺失时使用内置 US 后备。
///
/// 只要存在有效 keymap，就绝不回退 US：未映射的物理键返回 `None`。
pub(crate) fn resolve_keysym(
    keymap: Option<&XkbKeymap>,
    evdev_keycode: u32,
    modifiers: ModifierState,
) -> Option<u32> {
    match keymap {
        Some(keymap) => keymap.keysym(evdev_keycode, modifiers),
        None => us_fallback_keysym(evdev_keycode, modifiers),
    }
}

/// 将 `wl_keyboard.keymap` fd 读取出的字节解码为文本。
///
/// Wayland 允许在 `size` 末尾包含一个 NUL 终止符；只去掉末尾 NUL，并保持
/// 严格 UTF-8 校验，不做 lossy 替换。
pub(crate) fn decode_keymap_bytes(mut bytes: Vec<u8>) -> Result<String, KeymapError> {
    if bytes.is_empty() {
        return Err(KeymapError::Empty);
    }
    if bytes.len() > MAX_KEYMAP_BYTES {
        return Err(KeymapError::TooLarge);
    }
    if bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.is_empty() {
        return Err(KeymapError::Empty);
    }
    String::from_utf8(bytes).map_err(|_| KeymapError::InvalidUtf8)
}

#[derive(Clone, Debug, Default)]
struct KeyEntry {
    groups: Vec<Option<KeyGroup>>,
}

#[derive(Clone, Debug)]
struct KeyGroup {
    type_def: KeyType,
    symbols: Vec<u32>,
}

impl KeyGroup {
    fn resolve(&self, active: u32) -> Option<u32> {
        let effective = active & self.type_def.modifiers;
        let (level, preserve) = self
            .type_def
            .entries
            .iter()
            .find(|entry| entry.mask == effective)
            .map(|entry| (entry.level, entry.preserve))
            .unwrap_or((0, 0));
        let keysym = self.symbols.get(level).copied().unwrap_or(0);
        if keysym == 0 {
            return None;
        }
        let mut remaining = active & MOD_EFFECTIVE_MASK;
        remaining &= !(self.type_def.modifiers & !preserve);
        Some(if remaining & MOD_LOCK != 0 {
            uppercase_keysym(keysym)
        } else {
            keysym
        })
    }
}

#[derive(Clone, Debug)]
struct KeyType {
    modifiers: u32,
    entries: Vec<TypeEntry>,
}

#[derive(Clone, Copy, Debug)]
struct TypeEntry {
    mask: u32,
    level: usize,
    preserve: u32,
}

impl KeyType {
    fn one_level() -> Self {
        Self {
            modifiers: 0,
            entries: Vec::new(),
        }
    }

    fn two_level() -> Self {
        Self {
            modifiers: MOD_SHIFT,
            entries: vec![TypeEntry {
                mask: MOD_SHIFT,
                level: 1,
                preserve: 0,
            }],
        }
    }

    fn alphabetic() -> Self {
        Self {
            modifiers: MOD_SHIFT | MOD_LOCK,
            entries: vec![
                TypeEntry {
                    mask: MOD_SHIFT,
                    level: 1,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LOCK,
                    level: 1,
                    preserve: 0,
                },
            ],
        }
    }

    fn four_level() -> Self {
        Self {
            modifiers: MOD_SHIFT | MOD_LEVEL3,
            entries: vec![
                TypeEntry {
                    mask: MOD_SHIFT,
                    level: 1,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LEVEL3,
                    level: 2,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_SHIFT | MOD_LEVEL3,
                    level: 3,
                    preserve: 0,
                },
            ],
        }
    }

    fn four_level_alphabetic() -> Self {
        Self {
            modifiers: MOD_SHIFT | MOD_LOCK | MOD_LEVEL3,
            entries: vec![
                TypeEntry {
                    mask: MOD_SHIFT,
                    level: 1,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LOCK,
                    level: 1,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LEVEL3,
                    level: 2,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_SHIFT | MOD_LEVEL3,
                    level: 3,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LOCK | MOD_LEVEL3,
                    level: 3,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_SHIFT | MOD_LOCK | MOD_LEVEL3,
                    level: 2,
                    preserve: 0,
                },
            ],
        }
    }

    fn four_level_semialphabetic() -> Self {
        Self {
            modifiers: MOD_SHIFT | MOD_LOCK | MOD_LEVEL3,
            entries: vec![
                TypeEntry {
                    mask: MOD_SHIFT,
                    level: 1,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LOCK,
                    level: 1,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LEVEL3,
                    level: 2,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_SHIFT | MOD_LEVEL3,
                    level: 3,
                    preserve: 0,
                },
                TypeEntry {
                    mask: MOD_LOCK | MOD_LEVEL3,
                    level: 2,
                    preserve: MOD_LOCK,
                },
                TypeEntry {
                    mask: MOD_SHIFT | MOD_LOCK | MOD_LEVEL3,
                    level: 3,
                    preserve: MOD_LOCK,
                },
            ],
        }
    }
}

fn infer_type(symbols: &[u32]) -> KeyType {
    match symbols.len() {
        0 | 1 => KeyType::one_level(),
        2 => {
            if is_alpha_pair(symbols[0], symbols[1]) {
                KeyType::alphabetic()
            } else {
                KeyType::two_level()
            }
        }
        3 | 4 => {
            if !is_alpha_pair(symbols[0], symbols[1]) {
                return KeyType::four_level();
            }
            let third = symbols.get(2).copied().unwrap_or(0);
            let fourth = symbols.get(3).copied().unwrap_or(0);
            if is_alpha_pair(third, fourth) {
                KeyType::four_level_alphabetic()
            } else {
                KeyType::four_level_semialphabetic()
            }
        }
        // xkbcommon 在序列化时会省略推断类型；超过四层而没有显式 type 的
        // 非标准 key 按保守的 ONE_LEVEL 处理，避免猜测出错误字符。
        _ => KeyType::one_level(),
    }
}

fn us_fallback_keysym(keycode: u32, modifiers: ModifierState) -> Option<u32> {
    let active = modifiers.effective();
    let shift = active & MOD_SHIFT != 0;
    let caps = active & MOD_LOCK != 0;
    let ascii = |plain: char, shifted: char| Some(if shift { shifted } else { plain } as u32);
    let letter = |base: u8, offset: u32| {
        let lower = (base + offset as u8) as char;
        Some(if shift ^ caps {
            lower.to_ascii_uppercase()
        } else {
            lower
        } as u32)
    };
    match keycode {
        1 => Some(0xFF1B),
        2..=11 => {
            const PLAIN: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];
            const SHIFTED: [char; 10] = ['!', '@', '#', '$', '%', '^', '&', '*', '(', ')'];
            let index = (keycode - 2) as usize;
            Some(if shift { SHIFTED[index] } else { PLAIN[index] } as u32)
        }
        12 => ascii('-', '_'),
        13 => ascii('=', '+'),
        14 => Some(0xFF08),
        15 => Some(0xFF09),
        16..=25 => letter(b'q', keycode - 16),
        26 => ascii('[', '{'),
        27 => ascii(']', '}'),
        28 => Some(0xFF0D),
        30..=38 => letter(b'a', keycode - 30),
        39 => ascii(';', ':'),
        40 => ascii('\'', '"'),
        41 => ascii('`', '~'),
        43 => ascii('\\', '|'),
        44..=50 => letter(b'z', keycode - 44),
        51 => ascii(',', '<'),
        52 => ascii('.', '>'),
        53 => ascii('/', '?'),
        55 => Some(0xFFAA),
        57 => Some(' ' as u32),
        59..=68 => Some(0xFFBE + (keycode - 59)),
        71..=73 => Some(0xFFB7 + (keycode - 71)),
        74 => Some(0xFFAD),
        75..=77 => Some(0xFFB4 + (keycode - 75)),
        78 => Some(0xFFAB),
        79..=81 => Some(0xFFB1 + (keycode - 79)),
        82 => Some(0xFFB0),
        83 => Some(0xFFAE),
        86 => ascii('\\', '|'),
        87 => Some(0xFFC8),
        88 => Some(0xFFC9),
        96 => Some(0xFF8D),
        98 => Some(0xFFAF),
        102 => Some(0xFF50),
        103 => Some(0xFF52),
        104 => Some(0xFF55),
        105 => Some(0xFF51),
        106 => Some(0xFF53),
        107 => Some(0xFF57),
        108 => Some(0xFF54),
        109 => Some(0xFF56),
        110 => Some(0xFF63),
        111 => Some(0xFFFF),
        116 => Some(0xFFBD),
        117 => Some(0xFFAB),
        121 => Some(0xFFAC),
        183..=194 => Some(0xFFCA + (keycode - 183)),
        _ => None,
    }
}

fn modifier_bit(name: &str) -> Option<u32> {
    match name {
        "none" | "None" => Some(0),
        "Shift" | "LFSH" | "RTSH" => Some(MOD_SHIFT),
        "Lock" | "CAPS" | "CapsLock" | "Caps_Lock" => Some(MOD_LOCK),
        "Control" | "LCTL" | "RCTL" | "LControl" | "RControl" | "Control_L" | "Control_R" => {
            Some(MOD_CONTROL)
        }
        "Mod1" | "Alt" | "Meta" | "LAlt" | "RAlt" | "Alt_L" | "Alt_R" | "Meta_L" | "Meta_R" => {
            Some(MOD_ALT)
        }
        "Mod2" | "NumLock" | "NMLK" | "Num_Lock" => Some(MOD_NUMLOCK),
        "Mod3" | "LevelFive" | "ScrollLock" | "SCLK" | "Scroll_Lock" => Some(MOD_LEVEL5),
        "Mod4" | "Super" | "Hyper" | "LWIN" | "RWIN" | "Super_L" | "Super_R" | "Hyper_L"
        | "Hyper_R" => Some(MOD_SUPER),
        "Mod5" | "LevelThree" | "AltGr" | "Mode_switch" | "ISO_Level3_Shift" | "LVL3" => {
            Some(MOD_LEVEL3)
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    KeyName(String),
    Str(String),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Eq,
    Semi,
    Comma,
    Plus,
    Other,
}

fn lex(source: &str) -> Result<Vec<Token>, KeymapError> {
    let mut tokens = Vec::new();
    let mut pos = 0usize;
    let bytes = source.as_bytes();

    while pos < source.len() {
        let ch = source[pos..]
            .chars()
            .next()
            .ok_or(KeymapError::InvalidSyntax)?;
        if ch.is_whitespace() {
            pos += ch.len_utf8();
            continue;
        }
        if bytes[pos] == b'/' && bytes.get(pos + 1) == Some(&b'/') {
            pos += 2;
            while pos < source.len() {
                let next = source[pos..]
                    .chars()
                    .next()
                    .ok_or(KeymapError::InvalidSyntax)?;
                pos += next.len_utf8();
                if next == '\n' {
                    break;
                }
            }
            continue;
        }
        if bytes[pos] == b'/' && bytes.get(pos + 1) == Some(&b'*') {
            pos += 2;
            let mut closed = false;
            while pos < source.len() {
                if bytes[pos] == b'*' && bytes.get(pos + 1) == Some(&b'/') {
                    pos += 2;
                    closed = true;
                    break;
                }
                let next = source[pos..]
                    .chars()
                    .next()
                    .ok_or(KeymapError::InvalidSyntax)?;
                pos += next.len_utf8();
            }
            if !closed {
                return Err(KeymapError::InvalidSyntax);
            }
            continue;
        }

        let token = match ch {
            '{' => {
                pos += 1;
                Token::LBrace
            }
            '}' => {
                pos += 1;
                Token::RBrace
            }
            '[' => {
                pos += 1;
                Token::LBracket
            }
            ']' => {
                pos += 1;
                Token::RBracket
            }
            '(' => {
                pos += 1;
                Token::LParen
            }
            ')' => {
                pos += 1;
                Token::RParen
            }
            '=' => {
                pos += 1;
                Token::Eq
            }
            ';' => {
                pos += 1;
                Token::Semi
            }
            ',' => {
                pos += 1;
                Token::Comma
            }
            '+' => {
                pos += 1;
                Token::Plus
            }
            '<' => {
                pos += 1;
                let start = pos;
                while pos < source.len() {
                    let next = source[pos..]
                        .chars()
                        .next()
                        .ok_or(KeymapError::InvalidSyntax)?;
                    if next == '>' {
                        break;
                    }
                    if next == '<' || next == '"' || next.is_whitespace() {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    pos += next.len_utf8();
                }
                if pos >= source.len() || pos == start {
                    return Err(KeymapError::InvalidSyntax);
                }
                let name = source[start..pos].to_string();
                pos += 1;
                Token::KeyName(name)
            }
            '"' => {
                pos += 1;
                let mut value = String::new();
                let mut closed = false;
                while pos < source.len() {
                    let next = source[pos..]
                        .chars()
                        .next()
                        .ok_or(KeymapError::InvalidSyntax)?;
                    pos += next.len_utf8();
                    match next {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\n' | '\r' => return Err(KeymapError::InvalidSyntax),
                        '\\' => {
                            let escape = source[pos..]
                                .chars()
                                .next()
                                .ok_or(KeymapError::InvalidSyntax)?;
                            pos += escape.len_utf8();
                            match escape {
                                'n' => value.push('\n'),
                                't' => value.push('\t'),
                                'r' => value.push('\r'),
                                '\\' => value.push('\\'),
                                '"' => value.push('"'),
                                other => value.push(other),
                            }
                        }
                        other => value.push(other),
                    }
                }
                if !closed {
                    return Err(KeymapError::InvalidSyntax);
                }
                Token::Str(value)
            }
            ch if ch.is_ascii_alphanumeric() || ch == '_' => {
                let start = pos;
                pos += ch.len_utf8();
                while pos < source.len() {
                    let next = source[pos..]
                        .chars()
                        .next()
                        .ok_or(KeymapError::InvalidSyntax)?;
                    if next.is_ascii_alphanumeric() || next == '_' || next == '.' {
                        pos += next.len_utf8();
                    } else {
                        break;
                    }
                }
                Token::Word(source[start..pos].to_string())
            }
            other => {
                pos += other.len_utf8();
                Token::Other
            }
        };

        if tokens.len() >= MAX_KEYMAP_TOKENS {
            return Err(KeymapError::LimitExceeded);
        }
        tokens.push(token);
    }
    Ok(tokens)
}

#[derive(Default)]
struct RawKeycodes {
    direct: HashMap<String, u32>,
    aliases: HashMap<String, String>,
}

impl RawKeycodes {
    fn resolve(&self, name: &str) -> Option<u32> {
        if let Some(code) = self.direct.get(name) {
            return Some(*code);
        }
        let mut current = name;
        for _ in 0..=MAX_GROUPS {
            let next = self.aliases.get(current)?;
            if let Some(code) = self.direct.get(next) {
                return Some(*code);
            }
            if next == current {
                return None;
            }
            current = next;
        }
        None
    }
}

#[derive(Clone, Debug, Default)]
struct RawGroup {
    type_name: Option<String>,
    symbols: Option<Vec<u32>>,
}

#[derive(Clone, Debug, Default)]
struct RawKey {
    groups: Vec<Option<RawGroup>>,
}

impl RawKey {
    fn group_mut(&mut self, index: usize) -> &mut RawGroup {
        if self.groups.len() <= index {
            self.groups.resize_with(index + 1, || None);
        }
        self.groups[index].get_or_insert_with(RawGroup::default)
    }
}

#[derive(Default)]
struct RawType {
    modifiers_present: bool,
    modifiers: Option<u32>,
    maps: Vec<(u32, usize)>,
    preserves: HashMap<u32, u32>,
    invalid: bool,
}

impl RawType {
    fn set_map(&mut self, mask: u32, level: usize) {
        if let Some(existing) = self.maps.iter_mut().find(|(value, _)| *value == mask) {
            existing.1 = level;
        } else {
            self.maps.push((mask, level));
        }
    }

    fn finish(self) -> Option<KeyType> {
        if self.invalid || !self.modifiers_present {
            return None;
        }
        let modifiers = self.modifiers?;
        let entries = self
            .maps
            .into_iter()
            .map(|(mask, level)| TypeEntry {
                mask,
                level,
                preserve: self.preserves.get(&mask).copied().unwrap_or(0) & modifiers,
            })
            .collect();
        Some(KeyType { modifiers, entries })
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn parse_keymap(mut self) -> Result<XkbKeymap, KeymapError> {
        self.expect_word("xkb_keymap")?;
        self.expect(Token::LBrace)?;

        let mut keycodes = RawKeycodes::default();
        let mut types: HashMap<String, Option<KeyType>> = HashMap::new();
        let mut raw_keys: HashMap<String, RawKey> = HashMap::new();
        let mut saw_symbols = false;

        loop {
            if self.eat(Token::RBrace) {
                break;
            }
            let section = self.next_word()?;
            if section == "include" {
                return Err(KeymapError::UnsupportedInclude);
            }
            if self.peek().is_some_and(Token::is_name) {
                self.pos += 1;
            }
            self.expect(Token::LBrace)?;
            match section.as_str() {
                "xkb_keycodes" => self.parse_keycodes_body(&mut keycodes)?,
                "xkb_types" => self.parse_types_body(&mut types)?,
                "xkb_symbols" => {
                    saw_symbols = true;
                    self.parse_symbols_body(&mut raw_keys)?;
                }
                "xkb_compatibility" | "xkb_geometry" => self.skip_section_body()?,
                _ => return Err(KeymapError::UnsupportedSection),
            }
            self.expect(Token::Semi)?;
        }
        self.expect(Token::Semi)?;
        if self.pos != self.tokens.len() {
            return Err(KeymapError::InvalidSyntax);
        }
        if !saw_symbols || raw_keys.is_empty() {
            return Err(KeymapError::Empty);
        }

        let mut keys: HashMap<u32, KeyEntry> = HashMap::new();
        for (name, raw) in raw_keys {
            let Some(keycode) = keycodes.resolve(&name) else {
                continue;
            };
            let mut resolved_groups: Vec<Option<KeyGroup>> = Vec::new();
            for (index, raw_group) in raw.groups.into_iter().enumerate() {
                let Some(raw_group) = raw_group else {
                    continue;
                };
                let symbols = raw_group.symbols.unwrap_or_default();
                let type_def = match raw_group.type_name {
                    Some(type_name) => match types.get(&type_name) {
                        Some(Some(type_def)) => type_def.clone(),
                        _ => continue,
                    },
                    None => infer_type(&symbols),
                };
                if resolved_groups.len() <= index {
                    resolved_groups.resize_with(index + 1, || None);
                }
                resolved_groups[index] = Some(KeyGroup { type_def, symbols });
            }
            if resolved_groups.is_empty() {
                continue;
            }
            let entry = keys.entry(keycode).or_default();
            merge_groups(&mut entry.groups, resolved_groups);
        }
        if keys.is_empty() {
            return Err(KeymapError::Empty);
        }
        Ok(XkbKeymap { keys })
    }

    fn parse_keycodes_body(&mut self, keycodes: &mut RawKeycodes) -> Result<(), KeymapError> {
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            match token {
                Token::RBrace => {
                    self.pos += 1;
                    return Ok(());
                }
                Token::Word(word) if word == "include" => {
                    return Err(KeymapError::UnsupportedInclude);
                }
                Token::Word(word) if word == "alias" => {
                    self.pos += 1;
                    let from = self.next_key_name()?;
                    self.expect(Token::Eq)?;
                    let to = self.next_key_name()?;
                    self.expect(Token::Semi)?;
                    keycodes.aliases.insert(from, to);
                }
                Token::KeyName(_) => {
                    let name = self.next_key_name()?;
                    self.expect(Token::Eq)?;
                    let code = self.parse_u32()?;
                    self.expect(Token::Semi)?;
                    if code > 0 && code <= MAX_XKB_KEYCODE {
                        keycodes.direct.insert(name, code);
                    }
                }
                _ => self.skip_statement()?,
            }
        }
    }

    fn parse_types_body(
        &mut self,
        types: &mut HashMap<String, Option<KeyType>>,
    ) -> Result<(), KeymapError> {
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            match token {
                Token::RBrace => {
                    self.pos += 1;
                    return Ok(());
                }
                Token::Word(word) if word == "include" => {
                    return Err(KeymapError::UnsupportedInclude);
                }
                Token::Word(word) if word == "type" => {
                    self.pos += 1;
                    let name = self.next_name()?;
                    self.expect(Token::LBrace)?;
                    let parsed = self.parse_type_block()?;
                    if types.len() >= MAX_TYPES && !types.contains_key(&name) {
                        return Err(KeymapError::LimitExceeded);
                    }
                    types.insert(name, parsed);
                }
                _ => self.skip_statement()?,
            }
        }
    }

    fn parse_type_block(&mut self) -> Result<Option<KeyType>, KeymapError> {
        let mut raw = RawType::default();
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            match token {
                Token::RBrace => {
                    self.pos += 1;
                    return Ok(raw.finish());
                }
                Token::Word(word) if word == "include" => {
                    return Err(KeymapError::UnsupportedInclude);
                }
                Token::Word(word) if word == "modifiers" => {
                    self.pos += 1;
                    self.expect(Token::Eq)?;
                    let parsed = self.parse_modifier_expr(Token::Semi)?;
                    self.expect(Token::Semi)?;
                    raw.modifiers_present = true;
                    match parsed {
                        Some(mask) => raw.modifiers = Some(mask),
                        None => raw.invalid = true,
                    }
                }
                Token::Word(word) if word == "map" => {
                    self.pos += 1;
                    self.expect(Token::LBracket)?;
                    let mask = self.parse_modifier_expr(Token::RBracket)?;
                    self.expect(Token::RBracket)?;
                    self.expect(Token::Eq)?;
                    let level = self.parse_level()?;
                    self.expect(Token::Semi)?;
                    match mask {
                        Some(mask) => raw.set_map(mask, level),
                        None => raw.invalid = true,
                    }
                }
                Token::Word(word) if word == "preserve" => {
                    self.pos += 1;
                    self.expect(Token::LBracket)?;
                    let mask = self.parse_modifier_expr(Token::RBracket)?;
                    self.expect(Token::RBracket)?;
                    self.expect(Token::Eq)?;
                    let preserve = self.parse_modifier_expr(Token::Semi)?;
                    self.expect(Token::Semi)?;
                    match (mask, preserve) {
                        (Some(mask), Some(preserve)) => {
                            raw.preserves.insert(mask, preserve);
                        }
                        _ => raw.invalid = true,
                    }
                }
                _ => self.skip_statement()?,
            }
        }
    }

    fn parse_symbols_body(
        &mut self,
        raw_keys: &mut HashMap<String, RawKey>,
    ) -> Result<(), KeymapError> {
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            match token {
                Token::RBrace => {
                    self.pos += 1;
                    return Ok(());
                }
                Token::Word(word) if word == "include" => {
                    return Err(KeymapError::UnsupportedInclude);
                }
                Token::Word(word) if word == "key" => {
                    self.pos += 1;
                    let name = self.next_key_name()?;
                    if raw_keys.len() >= MAX_XKB_KEYCODE as usize && !raw_keys.contains_key(&name) {
                        return Err(KeymapError::LimitExceeded);
                    }
                    self.expect(Token::LBrace)?;
                    let key = raw_keys.entry(name).or_default();
                    self.parse_key_block(key)?;
                    self.expect(Token::Semi)?;
                }
                _ => self.skip_statement()?,
            }
        }
    }

    fn parse_key_block(&mut self, key: &mut RawKey) -> Result<(), KeymapError> {
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            match token {
                Token::RBrace => {
                    self.pos += 1;
                    return Ok(());
                }
                Token::Comma => {
                    self.pos += 1;
                    continue;
                }
                Token::Word(word) if word == "include" => {
                    return Err(KeymapError::UnsupportedInclude);
                }
                Token::LBracket => {
                    self.pos += 1;
                    let symbols = self.parse_symbol_list()?;
                    key.group_mut(0).symbols = Some(symbols);
                }
                Token::Word(word) if word == "symbols" => {
                    self.pos += 1;
                    let group = self.parse_group_selector()?;
                    self.expect(Token::Eq)?;
                    self.expect(Token::LBracket)?;
                    let symbols = self.parse_symbol_list()?;
                    key.group_mut(group).symbols = Some(symbols);
                }
                Token::Word(word) if word == "type" => {
                    self.pos += 1;
                    let group = self.parse_group_selector()?;
                    self.expect(Token::Eq)?;
                    let type_name = self.next_name()?;
                    key.group_mut(group).type_name = Some(type_name);
                }
                _ => self.skip_key_field()?,
            }
            let _ = self.eat(Token::Comma);
        }
    }

    fn parse_symbol_list(&mut self) -> Result<Vec<u32>, KeymapError> {
        let mut symbols = Vec::new();
        if self.eat(Token::RBracket) {
            return Ok(symbols);
        }
        loop {
            let word = match self.next() {
                Some(Token::Word(word)) => word,
                Some(Token::RBracket) => return Ok(symbols),
                _ => return Err(KeymapError::InvalidSyntax),
            };
            if word == "include" {
                return Err(KeymapError::UnsupportedInclude);
            }
            if symbols.len() >= MAX_LEVELS {
                return Err(KeymapError::LimitExceeded);
            }
            symbols.push(keysym_from_name(&word).unwrap_or(0));
            if self.eat(Token::RBracket) {
                return Ok(symbols);
            }
            self.expect(Token::Comma)?;
            if self.eat(Token::RBracket) {
                return Ok(symbols);
            }
        }
    }

    fn parse_group_selector(&mut self) -> Result<usize, KeymapError> {
        if !self.eat(Token::LBracket) {
            return Ok(0);
        }
        let word = self.next_word()?;
        let lower = word.to_ascii_lowercase();
        let digits = lower.strip_prefix("group").unwrap_or(&lower);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(KeymapError::UnsupportedGroup);
        }
        let group = digits
            .parse::<usize>()
            .map_err(|_| KeymapError::UnsupportedGroup)?;
        if group == 0 || group > MAX_GROUPS {
            return Err(KeymapError::UnsupportedGroup);
        }
        self.expect(Token::RBracket)?;
        Ok(group - 1)
    }

    fn parse_modifier_expr(&mut self, stop: Token) -> Result<Option<u32>, KeymapError> {
        let mut mask = 0u32;
        let mut valid = true;
        let mut saw_term = false;
        let mut need_term = true;
        let mut saw_none = false;
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            if token == stop {
                break;
            }
            self.pos += 1;
            match token {
                Token::Word(word) if need_term => {
                    if word.eq_ignore_ascii_case("none") {
                        if saw_term {
                            valid = false;
                        }
                        saw_none = true;
                        saw_term = true;
                        need_term = false;
                    } else if saw_none {
                        valid = false;
                        need_term = false;
                    } else {
                        match modifier_bit(&word) {
                            Some(bit) => mask |= bit,
                            None => valid = false,
                        }
                        saw_term = true;
                        need_term = false;
                    }
                }
                Token::Plus if !need_term && !saw_none => {
                    need_term = true;
                }
                _ => return Err(KeymapError::InvalidSyntax),
            }
        }
        if !saw_term || need_term {
            valid = false;
        }
        Ok(valid.then_some(mask))
    }

    fn parse_level(&mut self) -> Result<usize, KeymapError> {
        let word = self.next_word()?;
        let digits = word
            .strip_prefix("Level")
            .or_else(|| word.strip_prefix("level"))
            .unwrap_or(&word);
        let level = digits
            .parse::<usize>()
            .map_err(|_| KeymapError::InvalidSyntax)?;
        if level == 0 || level > MAX_LEVELS {
            return Err(KeymapError::UnsupportedLevel);
        }
        Ok(level - 1)
    }

    fn skip_statement(&mut self) -> Result<(), KeymapError> {
        let mut brackets = 0usize;
        let mut parens = 0usize;
        let mut braces = 0usize;
        loop {
            let token = self.next().ok_or(KeymapError::InvalidSyntax)?;
            if matches!(&token, Token::Word(word) if word == "include") {
                return Err(KeymapError::UnsupportedInclude);
            }
            match token {
                Token::LBracket => brackets += 1,
                Token::RBracket => {
                    if brackets == 0 {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    brackets -= 1;
                }
                Token::LParen => parens += 1,
                Token::RParen => {
                    if parens == 0 {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    parens -= 1;
                }
                Token::LBrace => braces += 1,
                Token::RBrace => {
                    if braces == 0 {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    braces -= 1;
                }
                Token::Semi if brackets == 0 && parens == 0 && braces == 0 => return Ok(()),
                _ => {}
            }
        }
    }

    fn skip_key_field(&mut self) -> Result<(), KeymapError> {
        let mut brackets = 0usize;
        let mut parens = 0usize;
        let mut braces = 0usize;
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(KeymapError::InvalidSyntax);
            };
            if matches!(&token, Token::Word(word) if word == "include") {
                return Err(KeymapError::UnsupportedInclude);
            }
            if brackets == 0
                && parens == 0
                && braces == 0
                && matches!(token, Token::Comma | Token::RBrace)
            {
                return Ok(());
            }
            self.pos += 1;
            match token {
                Token::LBracket => brackets += 1,
                Token::RBracket => {
                    if brackets == 0 {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    brackets -= 1;
                }
                Token::LParen => parens += 1,
                Token::RParen => {
                    if parens == 0 {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    parens -= 1;
                }
                Token::LBrace => braces += 1,
                Token::RBrace => {
                    if braces == 0 {
                        return Err(KeymapError::InvalidSyntax);
                    }
                    braces -= 1;
                }
                _ => {}
            }
        }
    }

    fn skip_section_body(&mut self) -> Result<(), KeymapError> {
        let mut depth = 1usize;
        while let Some(token) = self.next() {
            if matches!(&token, Token::Word(word) if word == "include") {
                return Err(KeymapError::UnsupportedInclude);
            }
            match token {
                Token::LBrace => depth += 1,
                Token::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err(KeymapError::InvalidSyntax)
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, expected: Token) -> bool {
        if self.peek() == Some(&expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: Token) -> Result<(), KeymapError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(KeymapError::InvalidSyntax)
        }
    }

    fn expect_word(&mut self, expected: &str) -> Result<(), KeymapError> {
        if self.next_word()? == expected {
            Ok(())
        } else {
            Err(KeymapError::InvalidSyntax)
        }
    }

    fn next_word(&mut self) -> Result<String, KeymapError> {
        match self.next() {
            Some(Token::Word(word)) => Ok(word),
            _ => Err(KeymapError::InvalidSyntax),
        }
    }

    fn next_key_name(&mut self) -> Result<String, KeymapError> {
        match self.next() {
            Some(Token::KeyName(name)) => Ok(name),
            _ => Err(KeymapError::InvalidSyntax),
        }
    }

    fn next_name(&mut self) -> Result<String, KeymapError> {
        match self.next() {
            Some(Token::Str(name)) | Some(Token::Word(name)) => Ok(name),
            _ => Err(KeymapError::InvalidSyntax),
        }
    }

    fn parse_u32(&mut self) -> Result<u32, KeymapError> {
        let word = self.next_word()?;
        if let Some(hex) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
            u32::from_str_radix(hex, 16).map_err(|_| KeymapError::InvalidSyntax)
        } else {
            word.parse::<u32>().map_err(|_| KeymapError::InvalidSyntax)
        }
    }
}

impl Token {
    fn is_name(&self) -> bool {
        matches!(self, Token::Str(_) | Token::Word(_))
    }
}

fn merge_groups(dst: &mut Vec<Option<KeyGroup>>, src: Vec<Option<KeyGroup>>) {
    if dst.len() < src.len() {
        dst.resize_with(src.len(), || None);
    }
    for (index, group) in src.into_iter().enumerate() {
        if group.is_some() {
            dst[index] = group;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keysym::{is_compose_prefix_keysym, keysym_from_name, keysym_to_char};

    const DE_TYPES: &str = r#"
        type "ONE_LEVEL" { modifiers = none; };
        type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; };
        type "ALPHABETIC" {
            modifiers = Shift+Lock;
            map[Shift] = Level2;
            map[Lock] = Level2;
        };
        type "FOUR_LEVEL" {
            modifiers = Shift+LevelThree;
            map[Shift] = 2;
            map[LevelThree] = 3;
            map[Shift+LevelThree] = 4;
        };
        type "FOUR_LEVEL_ALPHABETIC" {
            modifiers = Shift+Lock+LevelThree;
            map[Shift] = 2;
            map[Lock] = 2;
            map[LevelThree] = 3;
            map[Shift+LevelThree] = 4;
            map[Lock+LevelThree] = 4;
            map[Shift+Lock+LevelThree] = 3;
        };
        type "FOUR_LEVEL_SEMIALPHABETIC" {
            modifiers = Shift+Lock+LevelThree;
            map[Shift] = 2;
            map[Lock] = 2;
            map[LevelThree] = 3;
            map[Shift+LevelThree] = 4;
            map[Lock+LevelThree] = 3;
            preserve[Lock+LevelThree] = Lock;
            map[Shift+Lock+LevelThree] = 4;
            preserve[Shift+Lock+LevelThree] = Lock;
        };
        type "FOUR_LEVEL_PLUS_LOCK" {
            modifiers = Shift+Lock+LevelThree;
            map[Shift] = 2;
            map[LevelThree] = 3;
            map[Shift+LevelThree] = 4;
            map[Lock] = 5;
            map[Shift+Lock] = 2;
            map[Lock+LevelThree] = 3;
            map[Shift+Lock+LevelThree] = 4;
        };
    "#;

    fn german_keymap() -> XkbKeymap {
        let source = format!(
            r#"
            xkb_keymap {{
                xkb_keycodes "test" {{
                    minimum = 8;
                    maximum = 708;
                    <ESC> = 9;
                    <AE11> = 20;
                    <AE12> = 21;
                    <AD01> = 24;
                    <AD03> = 26;
                    <AD06> = 29;
                    <AC01> = 38;
                    <AB01> = 52;
                    <LFSH> = 50;
                    <RALT> = 108;
                }};
                xkb_types "test" {{
                    virtual_modifiers NumLock,Alt,LevelThree,AltGr;
                    {DE_TYPES}
                }};
                xkb_compatibility "test" {{ }};
                xkb_symbols "test" {{
                    name[Group1]="German";
                    key <ESC> {{ [ Escape ] }};
                    key <AE11> {{
                        type= "FOUR_LEVEL_PLUS_LOCK",
                        symbols[Group1]= [ ssharp, question, backslash, questiondown, U1E9E ]
                    }};
                    key <AE12> {{ [ dead_acute, dead_grave, dead_cedilla, dead_ogonek ] }};
                    key <AD01> {{ [ q, Q, at, Greek_OMEGA ] }};
                    key <AD03> {{ [ e, E, EuroSign, EuroSign ] }};
                    key <AD06> {{ [ z, Z, leftarrow, yen ] }};
                    key <AC01> {{ [ a, A, ae, AE ] }};
                    key <AB01> {{ [ y, Y, guillemotleft, guillemotright ] }};
                    key <LFSH> {{ [ Shift_L ] }};
                    key <RALT> {{ type= "ONE_LEVEL", symbols[Group1]= [ ISO_Level3_Shift ] }};
                }};
            }};
            "#
        );
        XkbKeymap::parse(&source).expect("German test keymap should parse")
    }

    fn mods(depressed: u32, latched: u32, locked: u32, group: u32) -> ModifierState {
        ModifierState::new(depressed, latched, locked, group)
    }

    fn char_at(keymap: &XkbKeymap, code: u32, state: ModifierState) -> Option<char> {
        resolve_keysym(Some(keymap), code, state).and_then(keysym_to_char)
    }

    #[test]
    fn us_fallback_covers_text_navigation_function_and_keypad_keys() {
        let none = ModifierState::default();
        assert_eq!(resolve_keysym(None, 30, none), Some('a' as u32));
        assert_eq!(
            resolve_keysym(None, 30, mods(MOD_SHIFT, 0, 0, 0)),
            Some('A' as u32)
        );
        assert_eq!(
            resolve_keysym(None, 30, mods(0, 0, MOD_LOCK, 0)),
            Some('A' as u32)
        );
        assert_eq!(
            resolve_keysym(None, 30, mods(MOD_SHIFT, 0, MOD_LOCK, 0)),
            Some('a' as u32)
        );
        assert_eq!(resolve_keysym(None, 2, none), Some('1' as u32));
        assert_eq!(
            resolve_keysym(None, 2, mods(MOD_SHIFT, 0, 0, 0)),
            Some('!' as u32)
        );
        assert_eq!(
            translate_keysym(resolve_keysym(None, 103, none).unwrap())
                .unwrap()
                .key,
            Key::Up
        );
        assert_eq!(
            translate_keysym(resolve_keysym(None, 59, none).unwrap())
                .unwrap()
                .key,
            Key::Function(1)
        );
        assert_eq!(
            resolve_keysym(None, 71, none).and_then(keysym_to_char),
            Some('7')
        );
        assert_eq!(resolve_keysym(None, 29, none), None, "修饰键不伪造 Char");
    }

    #[test]
    fn german_xkb_layout_maps_qwertz_altgr_and_caps() {
        let keymap = german_keymap();
        let none = ModifierState::default();
        let shift = mods(MOD_SHIFT, 0, 0, 0);
        let altgr = mods(MOD_LEVEL3, 0, 0, 0);
        let shift_altgr = mods(MOD_SHIFT | MOD_LEVEL3, 0, 0, 0);
        let caps = mods(0, 0, MOD_LOCK, 0);
        let shift_caps = mods(MOD_SHIFT, 0, MOD_LOCK, 0);
        let caps_altgr = mods(MOD_LEVEL3, 0, MOD_LOCK, 0);
        let shift_caps_altgr = mods(MOD_SHIFT | MOD_LEVEL3, 0, MOD_LOCK, 0);

        assert_eq!(char_at(&keymap, 16, none), Some('q'));
        assert_eq!(char_at(&keymap, 16, shift), Some('Q'));
        assert_eq!(char_at(&keymap, 16, altgr), Some('@'));
        assert_eq!(char_at(&keymap, 16, shift_altgr), Some('Ω'));
        assert_eq!(char_at(&keymap, 16, caps), Some('Q'));
        assert_eq!(char_at(&keymap, 16, caps_altgr), Some('@'));
        assert_eq!(char_at(&keymap, 16, shift_caps_altgr), Some('Ω'));
        assert_eq!(char_at(&keymap, 16, shift_caps), Some('q'));

        assert_eq!(char_at(&keymap, 21, none), Some('z'), "QWERTZ: y 键出 z");
        assert_eq!(char_at(&keymap, 44, none), Some('y'), "QWERTZ: z 键出 y");
        assert_eq!(char_at(&keymap, 18, altgr), Some('€'));
        assert_eq!(char_at(&keymap, 18, caps_altgr), Some('€'));
        assert_eq!(char_at(&keymap, 18, shift_caps_altgr), Some('€'));

        assert_eq!(char_at(&keymap, 12, none), Some('ß'));
        assert_eq!(char_at(&keymap, 12, shift), Some('?'));
        assert_eq!(char_at(&keymap, 12, altgr), Some('\\'));
        assert_eq!(char_at(&keymap, 12, shift_altgr), Some('¿'));
        assert_eq!(char_at(&keymap, 12, caps), Some('ẞ'));
        assert_eq!(char_at(&keymap, 12, shift_caps), Some('?'));
        assert_eq!(char_at(&keymap, 12, caps_altgr), Some('\\'));
        assert_eq!(char_at(&keymap, 12, shift_caps_altgr), Some('¿'));

        assert_eq!(char_at(&keymap, 30, none), Some('a'));
        assert_eq!(char_at(&keymap, 30, caps), Some('A'));
        assert_eq!(char_at(&keymap, 30, shift_caps), Some('a'));
        assert_eq!(char_at(&keymap, 30, caps_altgr), Some('Æ'));
        assert_eq!(char_at(&keymap, 30, shift_caps_altgr), Some('æ'));
    }

    #[test]
    fn xkbcommon_serialized_sections_parse_and_translate() {
        let source = r#"
        xkb_keymap {
        xkb_keycodes "(unnamed)" {
            minimum = 8;
            maximum = 708;
            <AE11> = 20;
            <AE12> = 21;
            <AD01> = 24;
            <AD03> = 26;
            <AC01> = 38;
            <LFSH> = 50;
            <RALT> = 108;
            indicator 1 = "Caps Lock";
            alias <LatQ> = <AD01>;
            alias <ALGR> = <RALT>;
        };
        xkb_types "(unnamed)" {
            virtual_modifiers NumLock,Alt,LevelThree,LAlt,RAlt,AltGr,Meta,Super,Hyper;
            type "ONE_LEVEL" {
                modifiers= none;
                level_name[1]= "Any";
            };
            type "FOUR_LEVEL_PLUS_LOCK" {
                modifiers= Shift+Lock+LevelThree;
                map[Shift]= 2;
                map[LevelThree]= 3;
                map[Shift+LevelThree]= 4;
                map[Lock]= 5;
                map[Shift+Lock]= 2;
                map[Lock+LevelThree]= 3;
                map[Shift+Lock+LevelThree]= 4;
                level_name[1]= "Base";
                level_name[2]= "Shift";
                level_name[3]= "Alt Base";
                level_name[4]= "Shift Alt";
                level_name[5]= "Caps";
            };
        };
        xkb_compatibility "(unnamed)" {
            virtual_modifiers NumLock,Alt,LevelThree,AltGr;
            interpret.useModMapMods= AnyLevel;
            interpret.repeat= False;
            interpret Shift_Lock+AnyOf(Shift+Lock) {
                action= LockMods(modifiers=Shift);
            };
            interpret ISO_Level3_Shift+AnyOf(all) {
                virtualModifier= LevelThree;
                useModMapMods=level1;
                action= SetMods(modifiers=LevelThree,clearLocks);
            };
            indicator 1 = "Caps Lock";
            indicator 2 = "Num Lock";
        };
        xkb_symbols "(unnamed)" {
            name[Group1]="German";
            key <AE11> {
                type= "FOUR_LEVEL_PLUS_LOCK",
                symbols[Group1]= [ ssharp, question, backslash, questiondown, U1E9E ]
            };
            key <AE12> { [ dead_acute, dead_grave, dead_cedilla, dead_ogonek ] };
            key <LatQ> { [ q, Q, at, Greek_OMEGA ] };
            key <AD03> { [ e, E, EuroSign, EuroSign ] };
            key <AC01> { [ a, A, ae, AE ] };
            key <LFSH> { [ Shift_L ] };
            key <ALGR> { type= "ONE_LEVEL", symbols[Group1]= [ ISO_Level3_Shift ] };
            modifier_map Shift { <LFSH> };
            modifier_map Mod5 { <ALGR> };
        };
        };
        "#;
        let keymap = XkbKeymap::parse(source).unwrap();
        let none = ModifierState::default();
        let shift = mods(MOD_SHIFT, 0, 0, 0);
        let caps = mods(0, 0, MOD_LOCK, 0);
        let altgr = mods(MOD_LEVEL3, 0, 0, 0);
        let shift_altgr = mods(MOD_SHIFT | MOD_LEVEL3, 0, 0, 0);
        let shift_caps = mods(MOD_SHIFT, 0, MOD_LOCK, 0);
        let caps_altgr = mods(MOD_LEVEL3, 0, MOD_LOCK, 0);
        let shift_caps_altgr = mods(MOD_SHIFT | MOD_LEVEL3, 0, MOD_LOCK, 0);

        assert_eq!(char_at(&keymap, 16, none), Some('q'));
        assert_eq!(char_at(&keymap, 16, shift_altgr), Some('Ω'));
        assert_eq!(char_at(&keymap, 16, caps_altgr), Some('@'));
        assert_eq!(char_at(&keymap, 16, shift_caps), Some('q'));
        assert_eq!(char_at(&keymap, 18, altgr), Some('€'));

        assert_eq!(char_at(&keymap, 12, none), Some('ß'));
        assert_eq!(char_at(&keymap, 12, shift), Some('?'));
        assert_eq!(char_at(&keymap, 12, caps), Some('ẞ'));
        assert_eq!(char_at(&keymap, 12, shift_caps), Some('?'));
        assert_eq!(char_at(&keymap, 12, caps_altgr), Some('\\'));
        assert_eq!(char_at(&keymap, 12, shift_caps_altgr), Some('¿'));

        assert_eq!(char_at(&keymap, 30, none), Some('a'));
        assert_eq!(char_at(&keymap, 30, caps), Some('A'));
        assert_eq!(char_at(&keymap, 30, caps_altgr), Some('Æ'));
        assert_eq!(char_at(&keymap, 30, shift_caps_altgr), Some('æ'));

        let dead_acute = resolve_keysym(Some(&keymap), 13, none).unwrap();
        assert_eq!(dead_acute, keysym_from_name("dead_acute").unwrap());
        assert!(is_compose_prefix_keysym(dead_acute));
        assert_eq!(translate_keysym(dead_acute), None);
    }

    #[test]
    fn dead_keys_are_recognised_but_do_not_emit_plain_keys() {
        let keymap = german_keymap();
        let keysym = resolve_keysym(Some(&keymap), 13, ModifierState::default()).unwrap();
        assert_eq!(keysym, keysym_from_name("dead_acute").unwrap());
        assert!(is_compose_prefix_keysym(keysym));
        assert_eq!(translate_keysym(keysym), None);
    }

    #[test]
    fn omitted_types_are_inferred_and_never_guess_beyond_four_levels() {
        let source = r#"
        xkb_keymap {
            xkb_keycodes "test" {
                <ONE> = 10;
                <TWO> = 11;
                <ALPHA2> = 12;
                <ALPHA4> = 13;
                <SYMS> = 14;
                <FIVE> = 15;
            };
            xkb_types "test" { virtual_modifiers LevelThree; };
            xkb_compatibility "test" { };
            xkb_symbols "test" {
                key <ONE> { [ a ] };
                key <TWO> { [ 1, exclam ] };
                key <ALPHA2> { [ a, A ] };
                key <ALPHA4> { [ a, A, ae, AE ] };
                key <SYMS> { [ 1, exclam, twosuperior, twosuperior ] };
                key <FIVE> { [ a, A, ae, AE, b ] };
            };
        };
        "#;
        let keymap = XkbKeymap::parse(source).unwrap();
        let none = ModifierState::default();
        let shift = mods(MOD_SHIFT, 0, 0, 0);
        let caps = mods(0, 0, MOD_LOCK, 0);
        let altgr = mods(MOD_LEVEL3, 0, 0, 0);
        let shift_altgr = mods(MOD_SHIFT | MOD_LEVEL3, 0, 0, 0);
        let caps_altgr = mods(MOD_LEVEL3, 0, MOD_LOCK, 0);

        assert_eq!(char_at(&keymap, 2, shift), Some('a'));
        assert_eq!(char_at(&keymap, 3, none), Some('1'));
        assert_eq!(char_at(&keymap, 3, shift), Some('!'));
        assert_eq!(char_at(&keymap, 3, caps), Some('1'));
        assert_eq!(char_at(&keymap, 4, shift), Some('A'));
        assert_eq!(char_at(&keymap, 4, caps), Some('A'));
        assert_eq!(char_at(&keymap, 4, shift_altgr), Some('A'));
        assert_eq!(char_at(&keymap, 5, altgr), Some('æ'));
        assert_eq!(char_at(&keymap, 5, caps_altgr), Some('Æ'));
        assert_eq!(char_at(&keymap, 6, shift_altgr), Some('²'));
        assert_eq!(char_at(&keymap, 7, shift), Some('a'));
    }

    #[test]
    fn multi_group_selection_uses_requested_group_and_falls_back_to_group_one() {
        let source = format!(
            r#"
            xkb_keymap {{
                xkb_keycodes "test" {{
                    <AE11> = 20;
                    <AD01> = 24;
                }};
                xkb_types "test" {{ {DE_TYPES} }};
                xkb_compatibility "test" {{ }};
                xkb_symbols "test" {{
                    name[Group1]="US";
                    name[Group2]="German";
                    key <AE11> {{
                        type[Group2]= "FOUR_LEVEL_PLUS_LOCK",
                        symbols[Group1]= [ minus, underscore ],
                        symbols[Group2]= [ ssharp, question, backslash, questiondown, U1E9E ]
                    }};
                    key <AD01> {{
                        symbols[Group1]= [ q, Q ],
                        symbols[Group2]= [ x, X ]
                    }};
                }};
            }};
            "#
        );
        let keymap = XkbKeymap::parse(&source).unwrap();
        assert_eq!(char_at(&keymap, 12, mods(0, 0, 0, 0)), Some('-'));
        assert_eq!(char_at(&keymap, 12, mods(0, 0, 0, 1)), Some('ß'));
        assert_eq!(
            char_at(&keymap, 12, mods(0, 0, 0, 9)),
            Some('-'),
            "越界 group 回退 Group1"
        );
        assert_eq!(char_at(&keymap, 16, mods(0, 0, 0, 1)), Some('x'));
        assert_eq!(char_at(&keymap, 16, mods(0, 0, 0, 2)), Some('q'));
    }

    #[test]
    fn modifier_state_separates_framework_modifiers_from_caps_lock_and_group() {
        let state = mods(MOD_SHIFT | MOD_CONTROL | MOD_ALT, 0, 0, 3);
        let framework = state.framework();
        assert!(framework.shift && framework.ctrl && framework.alt);

        let state = mods(0, MOD_SHIFT, MOD_LOCK, 2);
        let framework = state.framework();
        assert!(framework.shift, "latched Shift 要进入框架修饰键");
        assert!(!framework.ctrl && !framework.alt);
        assert_eq!(state.effective() & MOD_LOCK, MOD_LOCK);
        assert_eq!(state.group(), 2);
    }

    #[test]
    fn unknown_type_disables_only_the_affected_group() {
        let source = r#"
        xkb_keymap {
            xkb_keycodes "test" { <A> = 10; <B> = 11; };
            xkb_compatibility "test" { };
            xkb_symbols "test" {
                key <A> { type= "NO_SUCH_TYPE", symbols[Group1]= [ a, A ] };
                key <B> { [ b, B ] };
            };
        };
        "#;
        let keymap = XkbKeymap::parse(source).unwrap();
        assert_eq!(
            resolve_keysym(Some(&keymap), 2, ModifierState::default()),
            None
        );
        assert_eq!(
            resolve_keysym(Some(&keymap), 3, ModifierState::default()),
            Some('b' as u32)
        );
    }

    #[test]
    fn invalid_or_unsupported_keymaps_fail_closed() {
        assert_eq!(XkbKeymap::parse("").err(), Some(KeymapError::Empty));
        assert_eq!(
            XkbKeymap::parse("xkb_keymap { xkb_symbols \"x\" { include \"base\" }; };").err(),
            Some(KeymapError::UnsupportedInclude)
        );
        assert_eq!(
            XkbKeymap::parse("xkb_keymap { xkb_bogus { }; };").err(),
            Some(KeymapError::UnsupportedSection)
        );
        assert_eq!(
            XkbKeymap::parse("xkb_keymap { xkb_symbols \"x\" { key <A> { [ a, A ] }; };").err(),
            Some(KeymapError::InvalidSyntax)
        );
        assert_eq!(
            XkbKeymap::parse("xkb_keymap { /* unterminated").err(),
            Some(KeymapError::InvalidSyntax)
        );
        let too_large = "a".repeat(MAX_KEYMAP_BYTES + 1);
        assert_eq!(
            XkbKeymap::parse(&too_large).err(),
            Some(KeymapError::TooLarge)
        );
    }

    #[test]
    fn keymap_bytes_require_strict_utf8_and_strip_only_trailing_nul() {
        assert_eq!(
            decode_keymap_bytes(b"xkb_keymap {};\0".to_vec()),
            Ok("xkb_keymap {};".to_string())
        );
        assert!(decode_keymap_bytes(b"xkb_keymap\0{};".to_vec())
            .unwrap()
            .contains('\0'));
        assert_eq!(
            decode_keymap_bytes(vec![0xFF]),
            Err(KeymapError::InvalidUtf8)
        );
        assert_eq!(decode_keymap_bytes(Vec::new()), Err(KeymapError::Empty));
        assert_eq!(decode_keymap_bytes(vec![0]), Err(KeymapError::Empty));
    }

    #[test]
    fn numeric_group_selectors_match_named_groups() {
        let source = r#"
        xkb_keymap {
            xkb_keycodes "test" {
                <AB01> = 52;
                <AC01> = 38;
                <RALT> = 108;
            };
            xkb_types "test" {
                virtual_modifiers LevelThree;
                type "ALPHABETIC" {
                    modifiers= Shift+Lock;
                    map[Shift]= 2;
                    map[Lock]= 2;
                };
                type "FOUR_LEVEL" {
                    modifiers= Shift+LevelThree;
                    map[Shift]= 2;
                    map[LevelThree]= 3;
                    map[Shift+LevelThree]= 4;
                };
            };
            xkb_compatibility "test" {};
            xkb_symbols "test" {
                name[1]= "German";
                key <AB01> {
                    type[1]= "FOUR_LEVEL",
                    symbols[1]= [ y, Y, guillemotright, U203A ]
                };
                key <AC01> {
                    type[1]= "ALPHABETIC",
                    symbols[1]= [ a, A ]
                };
                key <RALT> {
                    type[1]= "FOUR_LEVEL",
                    symbols[1]= [ ISO_Level3_Shift, ISO_Level3_Shift, ISO_Level3_Shift, ISO_Level3_Shift ],
                    actions[1]= [ NoAction(), NoAction(), NoAction(), NoAction() ]
                };
            };
        };
        "#;
        let keymap = XkbKeymap::parse(source).expect("numeric group selectors must parse");
        assert_eq!(char_at(&keymap, 44, ModifierState::default()), Some('y'));
        assert_eq!(char_at(&keymap, 44, mods(MOD_SHIFT, 0, 0, 0)), Some('Y'));
        assert_eq!(
            resolve_keysym(Some(&keymap), 44, mods(MOD_LEVEL3, 0, 0, 0)),
            keysym_from_name("guillemotright")
        );
        assert_eq!(
            resolve_keysym(Some(&keymap), 44, mods(MOD_SHIFT | MOD_LEVEL3, 0, 0, 0)),
            keysym_from_name("U203A")
        );
        assert_eq!(char_at(&keymap, 30, mods(0, 0, MOD_LOCK, 0)), Some('A'));
        assert_eq!(char_at(&keymap, 30, mods(MOD_SHIFT, 0, 0, 0)), Some('A'));
    }

    #[test]
    fn invalid_group_selectors_fail_closed() {
        for selector in ["0", "9", "Group0", "Group9", "+1", "Group+1", "one"] {
            let source = format!(
                r#"
                xkb_keymap {{
                    xkb_keycodes "test" {{ <AC01> = 38; }};
                    xkb_symbols "test" {{
                        key <AC01> {{
                            type[{selector}]= "ONE_LEVEL",
                            symbols[1]= [ a ]
                        }};
                    }};
                }};
                "#
            );
            match XkbKeymap::parse(&source) {
                Err(KeymapError::UnsupportedGroup | KeymapError::InvalidSyntax) => {}
                other => panic!("selector {selector:?}: expected a mapped error, got {other:?}"),
            }
        }
    }
}
