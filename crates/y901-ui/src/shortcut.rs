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
            UiEvent::Key { .. } => self.matches_trigger(event),
            UiEvent::KeyRepeat { .. } => self.allow_repeat && self.matches_trigger(event),
            _ => false,
        }
    }

    /// 键位与修饰键是否匹配，忽略 [`Self::repeat`] 门控。
    ///
    /// 仅供 action trace 解释 `KeyRepeat` 为何被重复抑制，不参与实际派发。
    pub(crate) fn matches_trigger(&self, event: &UiEvent) -> bool {
        match event {
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                self.matches_parts(*key, *modifiers)
            }
            _ => false,
        }
    }

    /// 两条绑定是否争夺同一个按键。
    ///
    /// 修饰键必须完全一致；ASCII 字母按大小写不敏感比较，与
    /// [`Self::matches`] 的判定口径一致。`Key::Unknown` 永远不算冲突。
    pub fn conflicts_with(&self, other: &Self) -> bool {
        self.modifiers == other.modifiers && self.key_matches(other.key)
    }

    fn matches_parts(&self, key: Key, modifiers: Modifiers) -> bool {
        self.modifiers == modifiers && self.key_matches(key)
    }

    fn key_matches(&self, key: Key) -> bool {
        if self.key == Key::Unknown || key == Key::Unknown {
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

impl std::fmt::Display for Shortcut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut first = true;
        for (pressed, label) in [
            (self.modifiers.ctrl, "Ctrl"),
            (self.modifiers.shift, "Shift"),
            (self.modifiers.alt, "Alt"),
        ] {
            if pressed {
                if !first {
                    f.write_str("+")?;
                }
                f.write_str(label)?;
                first = false;
            }
        }
        if !first {
            f.write_str("+")?;
        }
        match self.key {
            Key::Char(c) if c.is_ascii_alphabetic() => {
                write!(f, "{}", c.to_ascii_uppercase())
            }
            key => write!(f, "{key}"),
        }
    }
}

/// 注册表里两条争夺同一键位的绑定。
///
/// [`ShortcutConflict`] 只描述事实，不会修改注册表：树的派发规则仍是
/// **按注册顺序取第一条匹配项**。应用可在启动时读取
/// [`crate::UiTree::shortcut_conflicts`] 并用它输出日志或开发者警告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutConflict {
    /// 较早注册的绑定下标。
    pub first: usize,
    /// 较晚注册的绑定下标。
    pub second: usize,
    /// 发生冲突的按键（取自较早注册的绑定）。
    pub key: Key,
    /// 发生冲突的修饰键（取自较早注册的绑定）。
    pub modifiers: Modifiers,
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

    #[test]
    fn display_uses_stable_human_labels() {
        let all = Shortcut::new(
            Key::Char('s'),
            Modifiers {
                ctrl: true,
                shift: true,
                alt: true,
            },
            save(),
        );
        assert_eq!(all.to_string(), "Ctrl+Shift+Alt+S");
        assert_eq!(Shortcut::plain(Key::Enter, save()).to_string(), "Enter");
        assert_eq!(Shortcut::plain(Key::Function(4), save()).to_string(), "F4");
        assert_eq!(
            Shortcut::ctrl(Key::Char(' '), save()).to_string(),
            "Ctrl+Space"
        );
    }

    #[test]
    fn conflicts_require_same_modifiers_and_trigger() {
        let ctrl_s = Shortcut::ctrl(Key::Char('s'), save());
        let ctrl_upper_s = Shortcut::ctrl(Key::Char('S'), save());
        let ctrl_shift_s = Shortcut::ctrl_shift(Key::Char('S'), save());
        assert!(ctrl_s.conflicts_with(&ctrl_upper_s));
        assert!(!ctrl_s.conflicts_with(&ctrl_shift_s));
        assert!(!Shortcut::plain(Key::Unknown, save())
            .conflicts_with(&Shortcut::plain(Key::Unknown, save())));
    }
}
