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

/// 指针身份。
///
/// 一个窗口内稳定、跨帧复用；鼠标主指针固定为 [`PointerId::MOUSE`]，
/// 触摸/手写笔等额外指针由平台分配非零 id。捕获、取消和手势所有权都按
/// 这个身份区分，因此两根手指同时按住不会互相覆盖。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PointerId(u64);

impl PointerId {
    /// 鼠标主指针；传统 `Mouse*` 事件也归一化到它。
    pub const MOUSE: Self = Self(0);

    /// 用平台分配的原始 id 构造。
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// 原始 id。
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl Default for PointerId {
    fn default() -> Self {
        Self::MOUSE
    }
}

/// 指针设备类型。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerKind {
    /// 鼠标（默认）。
    #[default]
    Mouse,
    /// 触摸屏。
    Touch,
    /// 手写笔。
    Pen,
}

impl PointerKind {
    /// 是否具有悬停能力（鼠标与手写笔通常有，触摸没有）。
    pub const fn supports_hover(self) -> bool {
        matches!(self, Self::Mouse | Self::Pen)
    }
}

/// 焦点变化来源。
///
/// 用于 `:focus-visible` 语义：键盘遍历与程序化聚焦显示焦点环，指针按下
/// 引发的聚焦默认不显示（文本插入符仍由控件自己的 `focused` 状态决定）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusSource {
    /// 指针输入（点击/触摸）引发的聚焦。
    Pointer,
    /// 键盘遍历（Tab / Shift+Tab 等）引发的聚焦。
    Keyboard,
    /// 应用代码、RPC 或无障碍动作引发的聚焦。
    Programmatic,
}

impl FocusSource {
    /// 该来源是否应让焦点环可见。
    pub const fn shows_focus_ring(self) -> bool {
        !matches!(self, Self::Pointer)
    }
}

/// 控件间拖放的数据。
///
/// 与 [`UiEvent::FileDrop`] 的区别：`FileDrop` 表示**外部**文件进入窗口；
/// 本类型表示窗口**内部**的拖拽手势（列表项重排、看板卡片、树节点移动等）。
///
/// 设计约束：
/// - 只在 UI 线程内传递；`data` 额外要求 `Send + Sync`，便于应用把它
///   放进跨线程任务而不触发 lint；
/// - 必须提供稳定的 `kind`，目标控件据此决定是否接受（例如 `"list-item"`）；
/// - 携带的 `data` 是**任意类型**，只有源与目标约定的代码能解读；
/// - `Clone` 是必要的：一次会话里树会多次把同一 payload 送给不同目标。
#[derive(Clone)]
pub struct DragPayload {
    /// 载荷类型标识（应用自定义，例如 `"list-item"` / `"tab"`）。
    pub kind: String,
    /// 载荷本体（源控件与目标控件约定的私有类型）。
    pub data: std::sync::Arc<dyn std::any::Any + Send + Sync>,
}

impl DragPayload {
    /// 构造载荷。
    pub fn new<T: std::any::Any + Send + Sync + 'static>(kind: impl Into<String>, data: T) -> Self {
        Self {
            kind: kind.into(),
            data: std::sync::Arc::new(data),
        }
    }

    /// 尝试把载荷解码成具体类型；类型不匹配返回 `None`。
    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.data.downcast_ref::<T>()
    }
}

impl std::fmt::Debug for DragPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DragPayload")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl PartialEq for DragPayload {
    /// 只比较类型标识：载荷本体是任意 `Any`，没有通用相等语义。
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

/// 控件的放置目标声明。
///
/// 默认 `None`：控件不接收拖放事件。返回 `Some` 时树会在拖拽经过该控件时
/// 派发 `DragEnter` / `DragOver` / `DragLeave` / `Drop`。
///
/// `accepts` 只做**类型协商**；真正的业务校验（索引范围、权限等）应在
/// `Drop` 里做，并返回 `Ignored` 拒绝本次放置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTarget {
    /// 接受的载荷类型（与 [`DragPayload::kind`] 精确匹配）。
    pub accepts: Vec<String>,
}

impl DropTarget {
    /// 接受指定类型。
    pub fn accepting(kind: impl Into<String>) -> Self {
        Self {
            accepts: vec![kind.into()],
        }
    }

    /// 追加一个可接受类型。
    pub fn also(mut self, kind: impl Into<String>) -> Self {
        self.accepts.push(kind.into());
        self
    }

    /// 是否接受该载荷。
    pub fn accepts(&self, payload: &DragPayload) -> bool {
        self.accepts.iter().any(|kind| kind == &payload.kind)
    }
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

/// 滚动输入的来源。
///
/// 事件模型只区分语义来源，不绑定具体平台 API；平台层负责把滚轮、
/// 触控板、触摸拖动、键盘与程序调用翻译成同一套 [`ScrollDelta`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollSource {
    /// 传统滚轮（离散档位）。
    #[default]
    Wheel,
    /// 触控板双指滚动（通常为精确像素增量）。
    Trackpad,
    /// 触摸拖动（通常为精确像素增量）。
    Touch,
    /// 键盘滚动（方向键 / PageUp / PageDown 等）。
    Keyboard,
    /// 代码或无障碍动作触发的程序化滚动。
    Programmatic,
}

impl ScrollSource {
    /// 是否通常提供连续的像素级增量（触控板 / 触摸）。
    pub const fn is_precise(self) -> bool {
        matches!(self, Self::Trackpad | Self::Touch)
    }
}

/// 滚动增量（逻辑像素）。
///
/// 方向与 [`UiEvent::Wheel`] 一致：`y > 0` 表示向文档顶部滚动
/// （滚动容器的 `offset` 减小），`x > 0` 表示向内容左侧滚动。
/// 非有限值视为无滚动。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollDelta {
    /// 水平方向增量（像素）。
    pub x: f32,
    /// 垂直方向增量（像素）。
    pub y: f32,
}

impl ScrollDelta {
    /// 构造滚动增量（逻辑像素）。
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// 仅垂直方向的滚动增量。
    pub const fn vertical(y: f32) -> Self {
        Self { x: 0.0, y }
    }

    /// 两个方向都没有有效增量时返回 `true`。
    pub fn is_zero(self) -> bool {
        let x = if self.x.is_finite() { self.x } else { 0.0 };
        let y = if self.y.is_finite() { self.y } else { 0.0 };
        x == 0.0 && y == 0.0
    }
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
    /// 统一滚动输入：滚轮、触控板、触摸拖动等的像素级增量。
    ///
    /// 与 [`UiEvent::Wheel`] 相比，它显式携带 [`ScrollSource`] 与二维
    /// [`ScrollDelta`]，供滚动容器统一处理精确输入；旧后端仍可继续发送
    /// `Wheel`，两个事件在 `ScrollView` 中具有一致的滚动方向。
    Scroll {
        /// 滚动增量（逻辑像素；`y > 0` 向顶部滚动）。
        delta: ScrollDelta,
        /// 事件发生位置（客户区坐标），决定命中哪个滚动容器。
        pos: Pos,
        /// 输入来源。
        source: ScrollSource,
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
    /// 指针按下（鼠标/触摸/手写笔的统一事件族）。
    ///
    /// 与 [`UiEvent::MouseDown`] 的关系：`MouseDown` 只表达主鼠标指针的传统
    /// 输入；`PointerDown` 携带 [`PointerId`] 与 [`PointerKind`]，是规范指针
    /// 输入。没有声明 `Widget::accepts_pointer_events` 的控件会收到树翻译后的
    /// `MouseDown`，因此既有控件无需修改即可兼容。
    PointerDown {
        /// 指针身份。
        pointer: PointerId,
        /// 设备类型。
        kind: PointerKind,
        /// 按下位置（客户区坐标）。
        pos: Pos,
        /// 按下的键；触摸按主键（[`MouseButton::Left`]）处理。
        button: MouseButton,
        /// 按下时的修饰键。
        modifiers: Modifiers,
    },
    /// 指针移动。
    PointerMove {
        /// 指针身份。
        pointer: PointerId,
        /// 设备类型。
        kind: PointerKind,
        /// 当前位置。
        pos: Pos,
    },
    /// 指针抬起。
    PointerUp {
        /// 指针身份。
        pointer: PointerId,
        /// 设备类型。
        kind: PointerKind,
        /// 抬起位置。
        pos: Pos,
        /// 抬起的键。
        button: MouseButton,
        /// 抬起时的修饰键。
        modifiers: Modifiers,
    },
    /// 指针被取消（系统手势、窗口失活、设备断开）。
    ///
    /// 取消**不会**合成 `MouseUp`：树会清掉该指针的捕获并通知捕获持有者
    /// [`crate::Widget::pointer_capture_lost`]，因此不会把半截拖拽/按压误判为
    /// 完成点击。支持指针事件族的控件会直接收到本事件。
    PointerCancel {
        /// 指针身份。
        pointer: PointerId,
        /// 设备类型。
        kind: PointerKind,
        /// 取消时的最后已知位置。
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
    /// 设置文本选区/光标（无障碍平台动作）。
    ///
    /// 偏移是**相对控件当前文本的 UTF-8 字节偏移**，不是 UTF-16 或字符索引。
    /// 只有无障碍桥在把平台 `SetTextSelection` 动作解码后才会发送；普通输入、
    /// IME、鼠标拖拽仍走各自的既有路径。接收控件必须把越界值收敛到文本末尾，
    /// 并把落在字素内部的偏移吸附到合法边界，不得直接切片。
    SetTextSelection {
        /// 选区锚点（UTF-8 字节偏移）。
        anchor: usize,
        /// 选区活动端/光标（UTF-8 字节偏移）。
        focus: usize,
    },
    /// IME 组合串变化（仅文本）。空串表示组合结束。
    ///
    /// 组合串**不是**已提交的输入：组件应把它画成临时覆盖层，
    /// 绝不能写进正文。该旧文本形式继续用于只提供 preedit 字符串的来源。
    Compose(String),
    /// IME 组合快照，包含预编辑文本及可选的光标/选区元数据。
    ///
    /// `Composition::text` 是 UTF-8 文本，光标和选区是相对它的 UTF-8
    /// 字节偏移。后端不能提供元数据时仍应使用 [`UiEvent::Compose`]。
    ComposeSnapshot(crate::text::Composition),
    /// IME 请求删除插入符周围的文档文本。
    ///
    /// 请求已绑定正文修订号、折叠光标、绝对 UTF-8 字节区间与平台世代；
    /// 接收控件必须重新核对当前状态后才能写回，不匹配时 fail closed。
    DeleteSurroundingText(crate::text_store::TextStoreDeleteRequest),
    /// IME 请求原子替换文档中的绝对 UTF-8 字节区间。
    ///
    /// 请求已绑定正文修订号、完整选区（含方向）、绝对半开区间、替换文本与
    /// 平台世代；接收控件必须重新核对当前状态后才能写回，不匹配时 fail
    /// closed。替换文本可能包含敏感输入，诊断轨迹只能记录长度与区间。
    ReplaceTextRange(crate::text_store::TextStoreReplaceRequest),
    /// 拖拽开始：源控件接受了指针拖拽手势。
    ///
    /// 由树在源控件调用 [`EventCtx::begin_drag`](crate::widget::EventCtx::begin_drag)
    /// 后派发，携带本次会话的数据与拖拽位置。只有声明了 `drop_target` 的
    /// 控件会收到后续 `DragEnter` / `DragOver` / `DragLeave`。
    DragStart {
        /// 本次拖拽的数据（只在内存中传递，不序列化）。
        payload: DragPayload,
        /// 当前指针位置（客户区坐标）。
        pos: Pos,
    },
    /// 拖拽过程中指针移动，**只发给源控件**。
    ///
    /// 会话期间源控件不再收到普通 `MouseMove`（手势已由拖放会话接管），
    /// 需要跟随指针绘制预览的源控件必须用本事件更新位置。
    DragMove {
        /// 本次拖拽的数据。
        payload: DragPayload,
        /// 当前指针位置（客户区坐标）。
        pos: Pos,
    },
    /// 指针进入了一个可放置目标。
    DragEnter {
        /// 拖拽数据。
        payload: DragPayload,
        /// 进入位置。
        pos: Pos,
    },
    /// 指针在可放置目标内移动。
    DragOver {
        /// 拖拽数据。
        payload: DragPayload,
        /// 当前位置。
        pos: Pos,
    },
    /// 指针离开可放置目标（进入别的目标或离开全部目标）。
    DragLeave {
        /// 拖拽数据。
        payload: DragPayload,
    },
    /// 指针在目标上松开：目标可以接受或拒绝。
    Drop {
        /// 拖拽数据。
        payload: DragPayload,
        /// 松开位置。
        pos: Pos,
    },
    /// 拖拽会话结束，只派发给源控件。
    ///
    /// 每个 `DragStart` 都恰好对应一次 `DragEnd`：
    /// - `dropped = true`：目标接受了 `Drop`，源可以提交移动/删除；
    /// - `dropped = false`：按 Esc、窗口失活、源控件消失或目标拒绝，
    ///   源必须回滚预览状态。
    ///
    /// 取消**不会**再派发 `Drop`：目标不得把半截手势误判为放置完成。
    DragEnd {
        /// 结束的拖拽数据。
        payload: DragPayload,
        /// 目标是否接受了本次放置。
        dropped: bool,
    },
}

impl UiEvent {
    /// 事件所属的指针身份。
    ///
    /// 传统 `MouseDown/MouseMove/MouseUp` 归一化到 [`PointerId::MOUSE`]；
    /// `Pointer*` 返回携带的身份；其余事件返回 `None`。
    pub fn pointer_id(&self) -> Option<PointerId> {
        match self {
            Self::MouseDown { .. } | Self::MouseMove { .. } | Self::MouseUp { .. } => {
                Some(PointerId::MOUSE)
            }
            Self::PointerDown { pointer, .. }
            | Self::PointerMove { pointer, .. }
            | Self::PointerUp { pointer, .. }
            | Self::PointerCancel { pointer, .. } => Some(*pointer),
            _ => None,
        }
    }

    /// 事件的指针设备类型；非指针事件返回 `None`。
    pub fn pointer_kind(&self) -> Option<PointerKind> {
        match self {
            Self::MouseDown { .. } | Self::MouseMove { .. } | Self::MouseUp { .. } => {
                Some(PointerKind::Mouse)
            }
            Self::PointerDown { kind, .. }
            | Self::PointerMove { kind, .. }
            | Self::PointerUp { kind, .. }
            | Self::PointerCancel { kind, .. } => Some(*kind),
            _ => None,
        }
    }

    /// 是否属于规范指针事件族（`Pointer*`）。
    pub fn is_pointer_event(&self) -> bool {
        matches!(
            self,
            Self::PointerDown { .. }
                | Self::PointerMove { .. }
                | Self::PointerUp { .. }
                | Self::PointerCancel { .. }
        )
    }

    /// 位置类事件（指针/滚轮/拖放）的客户区坐标。
    pub fn position(&self) -> Option<Pos> {
        match self {
            Self::Wheel { pos, .. }
            | Self::Scroll { pos, .. }
            | Self::FileDrop { pos, .. }
            | Self::MouseDown { pos, .. }
            | Self::MouseUp { pos, .. }
            | Self::MouseMove { pos }
            | Self::PointerDown { pos, .. }
            | Self::PointerMove { pos, .. }
            | Self::PointerUp { pos, .. }
            | Self::PointerCancel { pos, .. }
            | Self::DragStart { pos, .. }
            | Self::DragMove { pos, .. }
            | Self::DragEnter { pos, .. }
            | Self::DragOver { pos, .. }
            | Self::Drop { pos, .. } => Some(*pos),
            _ => None,
        }
    }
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

/// 一次事件派发的完整结果。
///
/// `result` 与旧 [`UiTree::dispatch`](crate::UiTree::dispatch) 的返回值一致；
/// `default_prevented` 表示捕获/目标/冒泡任一阶段调用过
/// [`EventCtx::prevent_default`](crate::widget::EventCtx::prevent_default)。
/// 平台层据此决定是否执行宿主默认动作（例如浏览器滚动/右键菜单），
/// 框架自身不解释默认动作内容。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispatchOutcome {
    /// 处理结果（是否 Handled / 需要 Redraw / Relayout）。
    pub result: EventResult,
    /// 默认动作是否被取消。
    pub default_prevented: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Composition;
    use crate::text_edit::DocumentSelection;
    use crate::text_store::{
        TextStoreCapabilities, TextStoreDeleteRequest, TextStoreReplaceRequest, TextStoreRevision,
        TextStoreSnapshot,
    };
    use crate::tree::{debug_event_category, DEBUG_TRACE_CATEGORIES};

    #[test]
    fn every_event_category_is_declared_in_the_shared_allowlist() {
        let pos = Pos::new(1.0, 2.0);
        let payload = DragPayload::new("audit", 0u8);
        let selection = DocumentSelection::new(1, 1);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            "ab",
            0..2,
            selection,
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true),
        )
        .expect("valid audit snapshot");
        let delete =
            TextStoreDeleteRequest::from_wayland(&snapshot, 0, 1, 0).expect("valid delete request");
        let replace = TextStoreReplaceRequest::from_snapshot(&snapshot, 0, 1..1, "x")
            .expect("valid replace request");

        let events = vec![
            UiEvent::Key {
                key: Key::Char('a'),
                modifiers: Modifiers::default(),
            },
            UiEvent::KeyRepeat {
                key: Key::Char('a'),
                modifiers: Modifiers::default(),
            },
            UiEvent::KeyUp {
                key: Key::Char('a'),
                modifiers: Modifiers::default(),
            },
            UiEvent::Text("x".to_string()),
            UiEvent::FileDrop {
                paths: Vec::new(),
                files: vec![DroppedFile {
                    name: "a.txt".to_string(),
                    size: 1,
                    mime: "text/plain".to_string(),
                }],
                pos,
            },
            UiEvent::Wheel {
                delta: 1.0,
                pos,
                mods: Modifiers::default(),
            },
            UiEvent::Scroll {
                delta: ScrollDelta::vertical(1.0),
                pos,
                source: ScrollSource::Wheel,
            },
            UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseEnter,
            UiEvent::MouseLeave,
            UiEvent::MouseUp {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseMove { pos },
            UiEvent::PointerDown {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::PointerMove {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                pos,
            },
            UiEvent::PointerUp {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::PointerCancel {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                pos,
            },
            UiEvent::Focus(true),
            UiEvent::Resize,
            UiEvent::Tick,
            UiEvent::Action {
                name: "audit".to_string(),
                args: crate::json::Json::Null,
            },
            UiEvent::SetTextSelection {
                anchor: 0,
                focus: 1,
            },
            UiEvent::Compose("a".to_string()),
            UiEvent::ComposeSnapshot(Composition::empty()),
            UiEvent::DeleteSurroundingText(delete),
            UiEvent::ReplaceTextRange(replace),
            UiEvent::DragStart {
                payload: payload.clone(),
                pos,
            },
            UiEvent::DragMove {
                payload: payload.clone(),
                pos,
            },
            UiEvent::DragEnter {
                payload: payload.clone(),
                pos,
            },
            UiEvent::DragOver {
                payload: payload.clone(),
                pos,
            },
            UiEvent::DragLeave {
                payload: payload.clone(),
            },
            UiEvent::Drop {
                payload: payload.clone(),
                pos,
            },
            UiEvent::DragEnd {
                payload,
                dropped: true,
            },
        ];

        let mut actual: Vec<&str> = events
            .iter()
            .map(debug_event_category)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        actual.sort_unstable();

        let mut expected: Vec<&str> = DEBUG_TRACE_CATEGORIES
            .iter()
            .copied()
            .filter(|category| *category != "event")
            .collect();
        expected.sort_unstable();
        assert_eq!(
            actual, expected,
            "UiEvent 分类与共享诊断 allowlist 必须保持一一对应"
        );
    }
}
