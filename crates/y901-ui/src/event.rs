//! 事件模型。
//!
//! 框架定义"发生了什么"，组件决定"要不要处理"，
//! 平台层（Win32）只负责把消息翻译成 `UiEvent`。

use crate::geometry::Pos;

/// 与平台无关的按键码。
///
/// 没有直接用 Windows VK，也没有用 winit 的码表：框架必须能跑在任何后端上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// 字符键。用 `Key::Char(' ')` 表示空格（没有单独的 Space 变体）。
    Char(char),
    /// 回车。
    Enter,
    /// Esc。
    Escape,
    /// 退格。
    Backspace,
    /// Tab；焦点遍历与组件自处理的分歧点。
    Tab,
    /// Delete。
    Delete,
    /// 上方向键。
    Up,
    /// 下方向键。
    Down,
    /// 左方向键。
    Left,
    /// 右方向键。
    Right,
    /// Home。
    Home,
    /// End。
    End,
    /// PageUp。
    PageUp,
    /// PageDown。
    PageDown,
    /// 功能键 F1..F24。
    Function(u8),
    /// 无法识别的键；组件应忽略而不是当成 Char。
    Unknown,
}

impl Key {
    /// 按住不放时是否应连续生效。
    ///
    /// 只有"导航 / 增量编辑"键允许重复：方向键、翻页、Home/End、退格、删除与空格。
    /// 字符输入由独立的 [`UiEvent::Text`] 驱动；Enter、Tab、Escape、功能键
    /// 都是一次性动作，组件的重复事件处理必须显式忽略，否则长按会重复提交
    /// 命令或反复开关浮层。
    pub const fn is_repeatable(self) -> bool {
        matches!(
            self,
            Key::Backspace
                | Key::Delete
                | Key::Up
                | Key::Down
                | Key::Left
                | Key::Right
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
                | Key::Char(' ')
        )
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Char(' ') => f.write_str("Space"),
            Self::Char(c) => write!(f, "{c}"),
            Self::Enter => f.write_str("Enter"),
            Self::Escape => f.write_str("Esc"),
            Self::Backspace => f.write_str("Backspace"),
            Self::Tab => f.write_str("Tab"),
            Self::Delete => f.write_str("Delete"),
            Self::Up => f.write_str("Up"),
            Self::Down => f.write_str("Down"),
            Self::Left => f.write_str("Left"),
            Self::Right => f.write_str("Right"),
            Self::Home => f.write_str("Home"),
            Self::End => f.write_str("End"),
            Self::PageUp => f.write_str("PageUp"),
            Self::PageDown => f.write_str("PageDown"),
            Self::Function(n) => write!(f, "F{n}"),
            Self::Unknown => f.write_str("Unknown"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// 修饰键状态。用结构体而不是位标志：组件读 `mods.ctrl` 比读掩码直观。
pub struct Modifiers {
    /// Shift 是否按下。
    pub shift: bool,
    /// Ctrl 是否按下。
    pub ctrl: bool,
    /// Alt 是否按下。
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 鼠标键。
pub enum MouseButton {
    /// 左键。
    Left,
    /// 右键；右键菜单与 `ContextMenu` 依赖它。
    Right,
    /// 中键（通常用于自动滚动）。
    Middle,
}

/// 浏览器文件拖放能提供的文件元数据。
///
/// 桌面后端能给出真实绝对路径，浏览器出于安全模型**只给 `File` 元数据**，
/// 不给路径。因此 [`UiEvent::FileDrop`] 同时携带 `paths` 与 `files`：
/// 桌面通常填 `paths`，浏览器填 `files`，消费方按自己关心的字段读取。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedFile {
    /// 文件名（不含目录）。
    pub name: String,
    /// 字节数。
    pub size: u64,
    /// MIME 类型；浏览器可能给空串（未知类型）。
    pub mime: String,
}

/// 框架事件。
#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    /// 按键（**只有键码与修饰键**；键入的文本请用 `Text` 事件）。
    ///
    /// 为什么不含 `text`：可打印字符必须等 IME/键盘布局翻译完成，而那时机由后端
    /// 决定（`WM_CHAR` / `XLookupString` / DOM `keydown` 之后的 `input`），所以
    /// 文本走单独的 `UiEvent::Text`。旧文档写着"`text` 是翻译后的可打印文本"，
    /// 但结构体里没有这个字段 —— 按文档实现后端的人会卡住。
    Key {
        /// 按下的键值。
        key: Key,
        /// 当时的修饰键。
        modifiers: Modifiers,
    },
    /// 按键长按产生的自动重复。
    ///
    /// 与第一次 [`UiEvent::Key`] 分开，让组件能区分“按一下”和“按住不放”。
    /// 文本输入仍只消费 `Text`，不会因为重复事件重复插入字符。
    KeyRepeat {
        /// 自动重复的键值。
        key: Key,
        /// 当时的修饰键。
        modifiers: Modifiers,
    },
    /// 按键释放。
    KeyUp {
        /// 松开的键值。
        key: Key,
        /// 松开时的修饰键。
        modifiers: Modifiers,
    },
    /// 文本输入（IME 提交、粘贴、RPC 注入都走这里）。
    Text(String),
    /// 文件拖放（桌面从资源管理器拖入，浏览器从系统拖入）。
    ///
    /// 桌面通常填 `paths`；浏览器只填 `files`，因为浏览器安全模型不提供绝对路径。
    /// `pos` 是松手时的客户区坐标（用于命中目标控件）。框架只负责路由，
    /// 不解释路径或文件内容。
    FileDrop {
        /// 桌面平台能提供的绝对路径；浏览器为空。
        paths: Vec<std::path::PathBuf>,
        /// 浏览器平台能提供的文件元数据；桌面可为空。
        files: Vec<DroppedFile>,
        /// 松手位置（客户区坐标），用于命中目标控件。
        pos: Pos,
    },
    /// 滚轮：正数向上。
    Wheel {
        /// 滚动量；正数向上。
        delta: f32,
        /// 滚轮发生位置，决定滚哪个容器。
        pos: Pos,
        /// 滚轮时的修饰键（Ctrl+滚轮常用来缩放）。
        mods: Modifiers,
    },
    /// 鼠标按下。
    MouseDown {
        /// 按下位置（客户区坐标）。
        pos: Pos,
        /// 哪个键。
        button: MouseButton,
        /// 按下时的修饰键（Ctrl/Shift+点击的多选手势依赖它）。
        modifiers: Modifiers,
    },
    /// 鼠标进入节点（由树在命中目标变化时派发）。
    ///
    /// 为什么单独成事件而不是让控件自己比 `is_hovered`：
    /// 控件需要在**进入的瞬间**做一次动作（启动延时、播放动画），
    /// 那是个瞬时事实，不是可轮询的状态。
    MouseEnter,
    /// 鼠标离开节点（由树在命中目标变化时派发）。
    MouseLeave,
    /// 鼠标抬起。
    MouseUp {
        /// 抬起位置。
        pos: Pos,
        /// 哪个键。
        button: MouseButton,
        /// 抬起时的修饰键。
        modifiers: Modifiers,
    },
    /// 指针移动；驱动 hover、拖拽与光标形状。
    MouseMove {
        /// 当前位置。
        pos: Pos,
    },
    /// 获得/失去焦点。
    Focus(bool),
    /// 视口尺寸变化。
    Resize,
    /// 每帧心跳：组件用它做非阻塞轮询（后台数据、动画等）。
    Tick,
    /// 动作：由命令路由或 RPC 投递给某个节点。
    /// `name` 的语义只有组件自己知道，框架不解释。
    Action {
        /// 动作名（组件自定义）。
        name: String,
        /// 动作参数。
        args: crate::json::Json,
    },
    /// IME 组合串变化（预编辑文字）。空串表示组合结束。
    ///
    /// 组合串**不是**已提交的输入：组件应把它画成临时覆盖层，
    /// 绝不能写进正文。
    Compose(String),
}

/// 事件所处的路由阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventPhase {
    /// 捕获：根 → 目标的父节点。容器可以在这里拦截（如 Modal 吞掉外部点击）。
    Capture,
    /// 目标：事件真正命中的节点。
    #[default]
    Target,
    /// 冒泡：目标的父 → 根。
    Bubble,
}

/// 指针捕获请求：组件通过它告诉框架"接下来的移动都给我"。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PointerCapture {
    /// 捕获指针：之后所有移动/抬起都强制发给该节点，直到 `Release`。为什么需要：拖拽滑块时指针会离开控件，没有捕获就会"跟丢"。
    Capture(String),
    /// 释放指针捕获。
    Release,
}

/// 事件处理结果。多个组件的结果会按"最强者"合并。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventResult {
    /// 没兴趣，继续往上冒泡。
    #[default]
    Ignored,
    /// 已处理，阻止冒泡。
    Handled,
    /// 已处理，且需要重绘。
    Redraw,
    /// 已处理，且需要重新布局（尺寸可能变了）。
    Relayout,
}

impl EventResult {
    /// 合并两个结果：取更强的标志（Handled/Relayout/Redraw 依次累积）。
    pub fn merge(self, other: EventResult) -> EventResult {
        self.max(other)
    }

    /// 是否已被处理（含 Redraw / Relayout）。
    pub fn is_handled(self) -> bool {
        self != EventResult::Ignored
    }

    /// 是否需要重绘。
    pub fn needs_redraw(self) -> bool {
        self >= EventResult::Redraw
    }

    /// 是否需要重新布局（布局失效 + 重绘）。
    pub fn needs_relayout(self) -> bool {
        self == EventResult::Relayout
    }
}
