//! 应用级快捷键绑定。
//!
//! 快捷键不是独立控件：焦点控件先收到键盘事件，只有它返回 `Ignored`
//! 时 [`crate::UiTree`] 才匹配注册表并产生 [`crate::Command`]。因此
//! 文本框的 `Ctrl+C` / `Ctrl+V` 等编辑手势不会被全局快捷键抢走；而
//! `Ctrl+S`、`F1` 这类应用动作可以在任意焦点下生效。
//!
//! 修饰键采用**精确匹配**：`Ctrl+S` 不会吞掉 `Ctrl+Shift+S`。字符键的
//! ASCII 字母不区分大小写，避免平台把 `Ctrl+Shift+S` 报成 `Char('S')`
//! 或 `Char('s')` 时绑定失效。

use crate::command::Command;
use crate::event::{Key, Modifiers, UiEvent};

/// 一条快捷键绑定：按键 + 修饰键 + 待发出的命令。
///
/// 同一个按键可以注册多条绑定；树按注册顺序选择第一条匹配项。
#[derive(Clone, Debug, PartialEq)]
pub struct Shortcut {
    key: Key,
    modifiers: Modifiers,
    allow_repeat: bool,
    command: Command,
}

impl Shortcut {
    /// 构造一条快捷键。
    pub fn new(key: Key, modifiers: Modifiers, command: Command) -> Self {
        Self {
            key,
            modifiers,
            allow_repeat: false,
            command,
        }
    }

    /// 无修饰键的快捷键。
    pub fn plain(key: Key, command: Command) -> Self {
        Self::new(key, Modifiers::default(), command)
    }

    /// 仅按住 Ctrl 的快捷键。
    pub fn ctrl(key: Key, command: Command) -> Self {
        Self::new(
            key,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
            command,
        )
    }

    /// 仅按住 Alt 的快捷键。
    pub fn alt(key: Key, command: Command) -> Self {
        Self::new(
            key,
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            command,
        )
    }

    /// 同时按住 Ctrl 与 Shift 的快捷键。
    pub fn ctrl_shift(key: Key, command: Command) -> Self {
        Self::new(
            key,
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::default()
            },
            command,
        )
    }

    /// 是否允许长按重复触发；默认关闭。
    ///
    /// 保存、关闭、切换面板等一次性动作应保持关闭；方向键类连续动作可开启。
    pub fn repeat(mut self, allow: bool) -> Self {
        self.allow_repeat = allow;
        self
    }

    /// 绑定的按键。
    pub fn key(&self) -> Key {
        self.key
    }

    /// 绑定的修饰键。
    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// 是否允许长按重复触发。
    pub fn repeats(&self) -> bool {
        self.allow_repeat
    }

    /// 匹配成功后要发出的命令。
    pub fn command(&self) -> &Command {
        &self.command
    }

    /// 这条绑定是否匹配一个键盘事件。
    ///
    /// `UiEvent::KeyRepeat` 只有在 [`Self::repeat`] 开启时才匹配。
    pub fn matches(&self, event: &UiEvent) -> bool {
        match event {
            UiEvent::Key { key, modifiers } => self.matches_parts(*key, *modifiers),
            UiEvent::KeyRepeat { key, modifiers } => {
                self.allow_repeat && self.matches_parts(*key, *modifiers)
            }
            _ => false,
        }
    }

    fn matches_parts(&self, key: Key, modifiers: Modifiers) -> bool {
        if self.key == Key::Unknown || key == Key::Unknown || self.modifiers != modifiers {
            return false;
        }
        if self.key == key {
            return true;
        }
        match (self.key, key) {
            (Key::Char(a), Key::Char(b)) => {
                a.is_ascii_alphabetic() && b.is_ascii_alphabetic() && a.eq_ignore_ascii_case(&b)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;

    fn save() -> Command {
        Command::app("save", Json::Null)
    }

    #[test]
    fn matches_key_with_exact_modifiers() {
        let shortcut = Shortcut::ctrl(Key::Char('s'), save());
        assert!(shortcut.matches(&UiEvent::Key {
            key: Key::Char('s'),
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        }));
        assert!(!shortcut.matches(&UiEvent::Key {
            key: Key::Char('s'),
            modifiers: Modifiers::default(),
        }));
        assert!(!shortcut.matches(&UiEvent::Key {
            key: Key::Char('s'),
            modifiers: Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::default()
            },
        }));
    }

    #[test]
    fn ascii_letters_ignore_case_without_ignoring_shift() {
        let shortcut = Shortcut::ctrl_shift(Key::Char('s'), save());
        assert!(shortcut.matches(&UiEvent::Key {
            key: Key::Char('S'),
            modifiers: Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::default()
            },
        }));
        assert!(!shortcut.matches(&UiEvent::Key {
            key: Key::Char('S'),
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        }));
    }

    #[test]
    fn repeat_is_opt_in() {
        let once = Shortcut::ctrl(Key::Char('s'), save());
        let repeat = Shortcut::ctrl(Key::Char('s'), save()).repeat(true);
        let event = UiEvent::KeyRepeat {
            key: Key::Char('s'),
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        };
        assert!(!once.matches(&event));
        assert!(repeat.matches(&event));
    }

    #[test]
    fn unknown_keys_never_match() {
        let shortcut = Shortcut::plain(Key::Unknown, save());
        assert!(!shortcut.matches(&UiEvent::Key {
            key: Key::Unknown,
            modifiers: Modifiers::default(),
        }));
    }
}
