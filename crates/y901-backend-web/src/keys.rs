//! DOM 事件 → [`y901_ui::Key`] / [`MouseButton`] / [`Modifiers`] 的**纯函数**映射。
//!
//! 这一层是整个 S2 里唯一能脱离浏览器验证的部分：不碰 DOM、不碰 wasm，
//! 因此每个分支都能用本机 `cargo test` 钉死。DOM 接线（P1 起）只负责把
//! 事件字段取出来喂给这些函数。
//!
//! **与桌面后端同构**：映射目标与 `y901-backend-win32` 的 `vk_to_key`
//! （`window.rs:245`）一致 —— 特殊键 → `Key::{Enter, Escape, …}`，
//! 可打印字符 → `Key::Char`，其余 → `None`（由调用方决定是否降级为
//! `Key::Unknown`，映射层不替它编造按键）。
//!
//! 三条约定，都写进了单测：
//!
//! 1. **特殊键按 `KeyboardEvent.code` 识别**，因为它与键盘布局无关；
//!    `code` 也对不上时才看 `key`。
//! 2. **可打印字符取自 `KeyboardEvent.key`**（已过布局/IME 归一），
//!    且必须是**单个 char**；控制字符与多字符（如 `"Dead"`、`"Unidentified"`）一律不算字符。
//! 3. **`Meta`（⌘/Win）在 DOM 层折叠成 ctrl**：框架没有 meta 位，
//!    而 macOS 的 Cmd+A/C/V/Z 必须走与 Ctrl 相同的组件协议。

use y901_ui::{Key, Modifiers, MouseButton, PointerId, PointerKind, Shortcut, UiEvent};

/// `KeyboardEvent.code` + `KeyboardEvent.key` → [`Key`]。
///
/// 返回 `None` 表示"这个键框架不认识"，调用方（P1 的监听器）应当**丢弃**
/// 而不是伪造一个 `Key::Char('\0')`。
pub fn key_from_dom(code: &str, key: &str) -> Option<Key> {
    // 1) 特殊键：优先按 code（布局无关）。
    if let Some(k) = special_key(code) {
        return Some(k);
    }
    // 2) 功能键 F1..F24：`code` 形如 "F12"。
    if let Some(n) = function_key(code) {
        return Some(Key::Function(n));
    }
    // 3) 可打印字符：取 key 的单字符形式（空格单独处理，避免 '\u{20}' 歧义）。
    if key == " " {
        return Some(Key::Char(' '));
    }
    if let Some(c) = single_printable_char(key) {
        return Some(Key::Char(c));
    }
    None
}

/// `KeyboardEvent.key` → 要作为 `RawEvent::Char` 提交的字符。
///
/// 与 [`key_from_dom`] 分开：一个按键既要产生 `KeyDown`（供快捷键/焦点用），
/// 可打印时还要产生 `Char`（供 `TextInput` 插入）。是否真的发 `Char`
/// 取决于修饰键（Ctrl/Alt 组合不该插入文本），那一步在调用方。
pub fn char_from_dom(key: &str) -> Option<char> {
    if key == " " {
        return Some(' ');
    }
    single_printable_char(key)
}

/// `MouseEvent.button` → [`MouseButton`]。
///
/// DOM 规范：`0` 主键（左）、`1` 中键、`2` 次键（右）、`3/4` 侧键。
/// 侧键框架没有对应语义，返回 `None`。
pub fn button_from_dom(button: i16) -> Option<MouseButton> {
    match button {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Middle),
        2 => Some(MouseButton::Right),
        _ => None,
    }
}

/// `PointerEvent.pointerId` → [`PointerId`]。
///
/// DOM 的 `pointerId` 由浏览器分配且可能为 0；框架把 0 保留给传统鼠标主指针
/// [`PointerId::MOUSE`]，因此整体加一避开它。同一根手指的 down/move/up/cancel
/// 经过同一映射得到相同身份。
pub fn pointer_id_from_dom(id: i32) -> PointerId {
    PointerId::new(u64::from(id as u32) + 1)
}

/// `PointerEvent.pointerType` → [`PointerKind`]。
///
/// 未知类型（包括空串）按鼠标处理：比丢掉事件更安全，传统控件路径仍然可用。
pub fn pointer_kind_from_dom(pointer_type: &str) -> PointerKind {
    match pointer_type {
        "touch" => PointerKind::Touch,
        "pen" => PointerKind::Pen,
        _ => PointerKind::Mouse,
    }
}

/// 四个 DOM 修饰键布尔 → [`Modifiers`]。
///
/// 框架的 `Modifiers` 没有 meta 字段；macOS 上的 Cmd 是**命令修饰键**，
/// 与 Ctrl 在框架快捷键语义中同义。DOM 层在这里折叠，组件仍然只读 `ctrl`。
/// 这不会影响普通输入：是否允许 `keydown` 进入框架由
/// [`should_send_keydown`] 单独判断。
pub fn mods_from_event(ctrl: bool, shift: bool, alt: bool, meta: bool) -> Modifiers {
    Modifiers {
        ctrl: ctrl || meta,
        shift,
        alt,
    }
}

/// `WheelEvent.deltaY` → 框架的 `RawEvent::Wheel.delta`。
///
/// **符号相反**：DOM 里 `deltaY > 0` 表示向下滚，框架约定 `delta` 正数表示向上。
pub fn wheel_delta_from_dom(delta_y: f64, delta_mode: u32, page_px: f32) -> f32 {
    // 非有限值（部分浏览器在合成事件里给 NaN）按 0 处理，避免污染滚动累加。
    if !delta_y.is_finite() {
        return 0.0;
    }
    // **按 `deltaMode` 归一化到像素，再折算成框架 delta**：
    //
    // | deltaMode | 浏览器给的值 | 换算 |
    // |---|---|---|
    // | 0 | 像素（Chrome/Edge 默认） | 直接用 |
    // | 1 | 行（**Firefox 默认**） | × 40 px/行 |
    // | 2 | 页 | × 视口高度 |
    //
    // 最后乘 1.2：浏览器一格约 100 px，框架一格约 120（与 win32 `WHEEL_DELTA` 同量级）。
    // 不做这步的话，Firefox（3 行）会比 Chrome（100 px）慢一个数量级以上。
    let px = match delta_mode {
        1 => delta_y * LINE_PX,
        2 => delta_y * page_px.max(1.0) as f64,
        _ => delta_y,
    };
    -(px as f32) * PX_PER_DELTA_UNIT
}

/// 一行滚动的像素当量（浏览器行模式换算用；Chrome 行模式约 40 px/行）。
pub const LINE_PX: f64 = 40.0;

/// 像素 → 框架 delta 的系数：浏览器一格约 100 px，框架一格 120。
pub const PX_PER_DELTA_UNIT: f32 = 1.2;

/// HiDPI 安全版滚轮换算：画布高度是**设备像素**，视口页高是 **CSS 像素**。
///
/// 返回框架滚轮单位（与 Win32 `WHEEL_DELTA` 同量级）。这里只负责把设备像素
/// 画布高度还原成 CSS 页高，**不再乘 `dpr`**：`ScrollView` 等控件会按
/// `Metrics::scale()` 应用一次 DPI 缩放。旧实现把 delta 先乘 `dpr`，控件又
/// 乘一遍，Retina 屏上滚轮速度被放大 `dpr²` 倍。
pub fn wheel_delta_from_dom_device(
    delta_y: f64,
    delta_mode: u32,
    canvas_h_phys: f32,
    dpr: f32,
) -> f32 {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let page_px = if canvas_h_phys.is_finite() {
        canvas_h_phys.max(1.0) / scale
    } else {
        1.0
    };
    wheel_delta_from_dom(delta_y, delta_mode, page_px)
}

/// **DOM 像素坐标 → UI 树坐标**的 Y 转换（仅 Y）。
///
/// 现在**不需要镜像**：软后端缓冲、`present` 的行序、`ImageData` 都是**自上而下**，
/// UI 树的 y 与 DOM 的 `offsetY` 本来就是同一个方向，直接取用即可。
///
/// 历史坑：曾经 `present` 按行翻转整帧（画面上下镜像），为了点击不出错，
/// 这里就得跟着做 `height - 1 - y` 的反向映射。两层错误互相掩盖：
/// 页面是倒的、但点击位置"看起来对"，于是谁都没发现，文字的高低不齐却一直存在。
/// 现在两端统一为自上而下，这条转换只剩"越界钳制"。
pub fn to_ui_y(height: f32, y_dom: f32) -> f32 {
    // 非有限值不要污染命中测试：取 0（画布顶部）作为安全值。
    if !height.is_finite() || !y_dom.is_finite() {
        return 0.0;
    }
    y_dom.clamp(0.0, (height - 1.0).max(0.0))
}

/// **把一次指针事件换算成框架坐标**（设备像素，已钳制到画布内）。
///
/// 三个输入各有来历，缺一不可：
/// - `dpr`：DOM 给的是 **CSS 像素**，而布局/命中测试全程是**设备像素**
///   （与 win32 / X11 一致：布局在物理像素上，字号乘 `dpi_scale`）；
/// - `canvas_h_phys`：画布高度（设备像素），用于 y 方向越界钳制；
/// - `css_x/css_y`：`PointerEvent.offsetX/offsetY`。
///
/// 为什么钳制 x：指针捕获（`setPointerCapture`）期间事件会被路由回 canvas，
/// 此时 `offsetX` 可以是负值或超过画布宽 —— 不钳制的话，拖动滑块移出右边界会把
/// 命中测试带到"不存在的列"，控件按负数算进度，表现就是"拖到头后数值乱跳"。
pub fn pointer_pos(
    dpr: f32,
    canvas_w_phys: f32,
    canvas_h_phys: f32,
    css_x: f32,
    css_y: f32,
) -> (f32, f32) {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let (x, y) = (css_x * scale, css_y * scale);
    if !x.is_finite() || !y.is_finite() {
        return (0.0, 0.0);
    }
    let w_max = (canvas_w_phys - 1.0).max(0.0);
    let h_max = (canvas_h_phys - 1.0).max(0.0);
    (
        x.clamp(0.0, w_max),
        to_ui_y(canvas_h_phys, y).clamp(0.0, h_max),
    )
}

/// 一次 DOM `keydown` 的修饰键快照。
///
/// 打包成结构体，避免多参数调用点漏填或错位；判定语义见
/// [`should_send_keydown`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeydownModifiers {
    /// Ctrl 或已折叠的 Meta/⌘。
    pub ctrl: bool,
    /// DOM Alt 修饰键。
    pub alt: bool,
    /// 原始 DOM Meta/⌘；[`mods_from_event`] 同时把它折叠进 [`Self::ctrl`]。
    pub meta: bool,
    /// DOM `getModifierState("AltGraph")`，用于识别 AltGr 字符输入。
    pub alt_graph: bool,
}

/// **统一键盘闸门**：决定一次 DOM `keydown` 是否变成 `RawEvent::KeyDown`。
///
/// 判据只看事实而非内部“组字标志”：
/// - 焦点不在 canvas / 隐藏 input → 不接，避免抢页面其它输入框的键；
/// - `isComposing` → 不接，键归输入法；
/// - Space → 接，并 `preventDefault()`，用于按钮/复选框键盘激活；
/// - 带 Alt / AltGr 的可打印字符 → 不接，只由 `input` 提交，避免 AltGr 双写；
/// - 无 Ctrl / Meta 的可打印字符 → 不接，只由 `input` 提交；
/// - 其余（Backspace、方向键、Tab、Enter、Cmd/Ctrl+字母等）→ 接。
///
/// `code` 是 DOM `KeyboardEvent.code`；`printable` 表示该键已有可打印字符，
/// 字符正文由后续 `input` 事件提交。返回 `true` 时调用方应发送
/// [`RawEvent::KeyDown`](y901_runtime::RawEvent::KeyDown) 并按需
/// `preventDefault()`。
pub fn should_send_keydown(
    focus_ours: bool,
    is_composing: bool,
    code: &str,
    printable: bool,
    mods: KeydownModifiers,
) -> bool {
    // 焦点不在 Y901（页面其它输入框 / body）时，连 Tab/Backspace 的默认行为
    // 也不能拦：否则嵌入页面后键盘用户无法正常离开或编辑其它控件。
    if !focus_ours {
        return false;
    }
    // 组字中：键归输入法（否则拼音会被当成删字）
    if is_composing {
        return false;
    }
    // Space 是"可打印字符"，但框架把它当作按钮/复选框的键盘激活键。
    // keydown 已 preventDefault，隐藏 input 不会再插入空格，因此这里必须放行。
    if code == "Space" {
        return true;
    }
    // AltGr / macOS Option 产生的是可打印字符（@、€、é…），字符由 input 提交。
    // 若再发 KeyDown，TextInput 会把同一个字符插两次。
    if printable && (mods.alt || mods.alt_graph) {
        return false;
    }
    // 无命令修饰键的可打印字符：由 `input` 事件提交（避免双字）。
    // Meta 与 Ctrl 一样是命令修饰键（macOS Cmd+A/C/V/Z）。
    if printable && !mods.ctrl && !mods.meta {
        return false;
    }
    true
}

/// 一次 Web `keydown` 的同步路由结果。
///
/// 两个布尔值共同决定后续动作，不能只依据其中一个：
/// - [`Self::prevent_default`]：是否调用 `KeyboardEvent.preventDefault()`；
/// - [`Self::forward`]：是否把事件排入队列、交给下一帧的 `UiTree`。
///
/// `{ prevent_default: false, forward: false }` 表示浏览器独占该组合，
/// UiTree 不应再看到它。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeydownGate {
    /// 是否阻止浏览器默认动作。
    pub prevent_default: bool,
    /// 是否把事件送入 UiTree。
    pub forward: bool,
}

/// 同步判定 keydown 时可读取的 UiTree 事实。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyDefaultPolicy {
    /// UiTree 当前是否有框架焦点。
    pub has_focus: bool,
    /// 当前焦点是否为文本编辑控件（`Role::is_text_editing()`）。
    ///
    /// 该角色已实现 `Ctrl+Home/End` 的文首/文末语义；只有这种焦点下
    /// 才阻止这两个组合的浏览器默认动作。
    pub text_editing: bool,
    /// `UiTree::tab_consumed(shift, ctrl)` 的结果：树是否消费本次 Tab。
    ///
    /// 未消费时 Tab 必须完整留给浏览器焦点遍历；消费时才阻止默认动作并转发。
    pub tab_consumed: bool,
}

/// 判定一次已通过 `should_send_keydown` 的 keydown 应如何路由。
///
/// 浏览器默认动作发生在 `keydown` 返回后，而框架把事件排到下一帧才
/// `UiTree::dispatch()`；因此这里只能依据 **UiTree 当前可同步读取的事实**
///（快捷键表、焦点、文本编辑角色、Tab 是否被消费），不能读取下一次
/// dispatch 的 `EventResult`。
///
/// 固定优先级如下：
///
/// 1. 非 `Key` / `KeyRepeat`：不阻止、不转发；
/// 2. 文本编辑手势：Ctrl+A/C/V 不阻止、转发，保留原生全选与剪贴板；
///    Ctrl/Cmd+X、Ctrl/Cmd+Z/Y 与 `Ctrl+Backspace/Delete` 阻止默认、转发。
///    剪切、撤销/重做与按词删除只由框架执行一次；普通 Backspace/Delete
///    继续走第 7 类，同样阻止默认并由框架唯一执行；
/// 3. 命中已注册快捷键：阻止、转发。快捷键按**键位 + 修饰键**判断，
///    `Key` 与 `KeyRepeat` 使用同一口径；自动重复是否产生命令仍由
///    `Shortcut::repeat` 在 dispatch 层决定；
/// 4. 未注册快捷键的浏览器语义导航组合（`Alt+Left/Right`、
///    `Ctrl+PageUp/PageDown`）：不阻止、**不转发**；
/// 5. Tab：完全跟随 `policy.tab_consumed`；
/// 6. 无框架焦点：不阻止、转发；
/// 7. 既有导航/激活键：阻止、转发。`Ctrl+Home/End` 只有在文本编辑
///    角色（`TextInput` / `TextArea` / `NumberInput` 已实现文首/文末
///    语义）下才阻止；其他角色放行浏览器默认动作，避免吞掉未实现的键；
/// 8. 其他：不阻止、转发。
///
/// 第 4 类的 `forward=false` 与 `prevent_default=false` 同等重要：若仍把
/// 事件送入 UiTree，控件可能在浏览器执行后退/前进或切换标签之前先处理同一
/// 组合，造成双动作。快捷键检查必须先于该类，这样用户显式注册的
/// `Alt+Left` 等绑定可以覆盖浏览器默认，而不是被静默吞掉。
///
/// 浏览器接管范围只包含上述精确组合；不扩大到 Alt+其他键，也不为
/// macOS 的 `Cmd+Left/Right` 行首/行尾语义新增分支（框架尚未实现）。
pub(crate) fn keydown_gate(
    event: &UiEvent,
    shortcuts: &[Shortcut],
    policy: KeyDefaultPolicy,
) -> KeydownGate {
    let (key, mods) = match event {
        UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
            (*key, *modifiers)
        }
        _ => return KeydownGate::default(),
    };

    // 文本编辑手势先于快捷键匹配：即使应用注册了 Ctrl+C/V/X/Z，
    // 焦点在文本控件时也必须走控件协议，而不是应用级命令。
    // Ctrl+C/V/A 仍保留浏览器原生链路；剪贴板读取依赖 paste 事件同步缓存。
    // 撤销/重做例外：框架持有自己的 undo 栈，浏览器原生 undo/redo 会先改
    // hidden proxy 并产生全文快照，随后框架再执行一次，消费两步历史。因此
    // Z/Y 必须阻止默认动作，只把 KeyDown 转发给 TextInput/TextArea。
    if policy.text_editing && is_text_history_gesture(key, mods) {
        return KeydownGate {
            prevent_default: true,
            forward: true,
        };
    }

    // 剪切同理：TextInput/TextArea 已在框架内实现“复制选区 + 删除 + 记一次
    // 撤销”。若继续放行原生 cut，浏览器与框架会各删一次、各写一次剪贴板；
    // 缓冲与 DOM 选区一旦有偏差还可能产生第二条历史。让框架成为唯一权威路径，
    // 窗口级 cut 监听只服务右键菜单等非键盘原生 cut。
    if policy.text_editing && is_text_cut_gesture(key, mods) {
        return KeydownGate {
            prevent_default: true,
            forward: true,
        };
    }

    // 按词删除已由 TextInput/TextArea 实现。浏览器原生按词删除会先改隐藏
    // 代理并产生全文快照，随后框架再删一次；必须让框架成为唯一权威路径。
    if policy.text_editing && is_text_word_delete_gesture(key, mods) {
        return KeydownGate {
            prevent_default: true,
            forward: true,
        };
    }

    // 其余 Ctrl+A/C/V 继续保留浏览器原生动作：Ctrl+V 依赖 paste 事件同步
    // 剪贴板，Ctrl+C 依赖原生 copy，Ctrl+A 依赖原生全选。
    if policy.text_editing && is_text_editing_gesture(key, mods) {
        return KeydownGate {
            prevent_default: false,
            forward: true,
        };
    }

    // 默认动作只看键位是否绑定；即使这是 KeyRepeat，也不能交给
    // `Shortcut::matches` 的 repeat 门禁，否则默认 `repeat=false` 的
    // Ctrl+S 在长按时会重新打开浏览器保存页。命令派发仍有独立门禁。
    let binding_event = UiEvent::Key {
        key,
        modifiers: mods,
    };
    if shortcuts
        .iter()
        .any(|shortcut| shortcut.matches(&binding_event))
    {
        return KeydownGate {
            prevent_default: true,
            forward: true,
        };
    }

    // 浏览器后退/前进与标签切换必须完整交给浏览器：阻止默认会让导航失效，
    // 继续转发又可能让控件与浏览器各执行一次。
    if is_browser_semantic_navigation(key, mods) {
        return KeydownGate::default();
    }

    // Tab/Shift+Tab 是否由树消费必须同步读取；未消费时连转发也要关闭，
    // 否则控件会在浏览器焦点遍历之外再处理一次。
    if key == Key::Tab {
        return KeydownGate {
            prevent_default: policy.tab_consumed,
            forward: policy.tab_consumed,
        };
    }

    if !policy.has_focus {
        return KeydownGate {
            prevent_default: false,
            forward: true,
        };
    }

    if matches!(
        key,
        Key::Char(' ')
            | Key::Backspace
            | Key::Delete
            | Key::Up
            | Key::Down
            | Key::Left
            | Key::Right
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
    ) {
        // Ctrl+Home/End 的“文首/文末”语义只有文本编辑控件实现。焦点在
        // 按钮/列表等角色上时，阻止默认动作只会让按键变成无响应；放行浏览器
        // 默认滚动更符合“未实现就不拦截”的边界。
        if is_text_document_edge(key, mods) && !policy.text_editing {
            return KeydownGate {
                prevent_default: false,
                forward: true,
            };
        }
        return KeydownGate {
            prevent_default: true,
            forward: true,
        };
    }

    KeydownGate {
        prevent_default: false,
        forward: true,
    }
}

/// 兼容包装：只返回 [`KeydownGate::prevent_default`]。
///
/// 新调用点应使用 [`keydown_gate`]，以便同时决定是否转发事件。
#[allow(dead_code)]
pub(crate) fn should_prevent_default(
    event: &UiEvent,
    shortcuts: &[Shortcut],
    policy: KeyDefaultPolicy,
) -> bool {
    keydown_gate(event, shortcuts, policy).prevent_default
}

/// 浏览器原生语义组合；必须使用精确修饰键，避免扩大接管范围。
fn is_browser_semantic_navigation(key: Key, mods: Modifiers) -> bool {
    match key {
        Key::Left | Key::Right => mods.alt && !mods.ctrl && !mods.shift,
        Key::PageUp | Key::PageDown => mods.ctrl && !mods.alt && !mods.shift,
        _ => false,
    }
}

fn is_text_document_edge(key: Key, mods: Modifiers) -> bool {
    mods.ctrl && matches!(key, Key::Home | Key::End)
}

fn is_text_editing_gesture(key: Key, mods: Modifiers) -> bool {
    if !mods.ctrl {
        return false;
    }
    matches!(key, Key::Char('a' | 'A' | 'c' | 'C' | 'v' | 'V'))
}

fn is_text_cut_gesture(key: Key, mods: Modifiers) -> bool {
    mods.ctrl && matches!(key, Key::Char('x' | 'X'))
}

fn is_text_word_delete_gesture(key: Key, mods: Modifiers) -> bool {
    mods.ctrl && matches!(key, Key::Backspace | Key::Delete)
}

fn is_text_history_gesture(key: Key, mods: Modifiers) -> bool {
    mods.ctrl && matches!(key, Key::Char('z' | 'Z' | 'y' | 'Y'))
}

/// `compositionend` 已经提交过 `committed` 时，紧随的 `input` 是否应丢弃。
///
/// 浏览器可能先发 compositionend、再为同一个值发 input。只吞"非空且完全相等"
/// 的那一次，避免 `你` 被提交两遍；下一次真正输入相同字符时，keydown 会清标记。
pub fn is_duplicate_commit(committed: &str, text: &str) -> bool {
    !committed.is_empty() && committed == text
}

/// `keyup` 的闸门：焦点属于我们且不在输入法组字中。
///
/// 与 `keydown` 不同，**可打印字符的释放也要上报**：组件可能用它结束
/// “按住说话/按住加速/按键手势”等状态。字符正文仍只由 `input` 提交。
pub fn should_send_keyup(focus_ours: bool, is_composing: bool) -> bool {
    focus_ours && !is_composing
}

/// **窗口重新获得焦点时，是否要把焦点还给隐藏 input**。
///
/// 两个条件同时满足才抢焦点，否则会在用户正在地址栏打字时被抢回来：
///
/// 1. **用户至少交互过一次**（点过 canvas）—— 否则页面刚打开就抢焦点，
///    会阻止用户使用地址栏 / 搜索框；
/// 2. **blur 发生时焦点本来在我们的 input 上** —— 若用户主动点了别的元素，
///    就不该把焦点抢回来。
///
/// 抽成纯函数的理由：这两个条件的组合就是容易写错的地方，而 DOM 回调在 native 下跑不了。
pub fn should_refocus(interacted: bool, input_had_focus_on_blur: bool) -> bool {
    interacted && input_had_focus_on_blur
}

/// 特殊键表：`(code, Key)`。
fn special_key(code: &str) -> Option<Key> {
    let k = match code {
        "Enter" | "NumpadEnter" => Key::Enter,
        "Escape" => Key::Escape,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Delete" => Key::Delete,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        _ => return None,
    };
    Some(k)
}

/// `"F1"`..`"F24"` → `Key::Function(n)`；越界或不匹配返回 `None`。
fn function_key(code: &str) -> Option<u8> {
    let digits = code.strip_prefix('F')?;
    // 只接受纯数字，避免 "F"、"Fox" 之类被误判。
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u8 = digits.parse().ok()?;
    (1..=24).contains(&n).then_some(n)
}

/// 单个可打印字符；控制字符（含 `\t`、`\r`、`\u{7f}`）与多字符一律 `None`。
fn single_printable_char(key: &str) -> Option<char> {
    let mut it = key.chars();
    let c = it.next()?;
    if it.next().is_some() {
        return None;
    }
    if c.is_control() {
        return None;
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{Command, Json};

    fn mods(ctrl: bool, alt: bool, meta: bool, alt_graph: bool) -> KeydownModifiers {
        KeydownModifiers {
            ctrl,
            alt,
            meta,
            alt_graph,
        }
    }

    // ---- key_from_dom：特殊键 ----

    #[test]
    fn maps_special_keys_by_code() {
        assert_eq!(key_from_dom("Enter", "Enter"), Some(Key::Enter));
        assert_eq!(key_from_dom("NumpadEnter", "Enter"), Some(Key::Enter));
        assert_eq!(key_from_dom("Escape", "Escape"), Some(Key::Escape));
        assert_eq!(key_from_dom("Backspace", "Backspace"), Some(Key::Backspace));
        assert_eq!(key_from_dom("Tab", "Tab"), Some(Key::Tab));
        assert_eq!(key_from_dom("Delete", "Delete"), Some(Key::Delete));
    }

    #[test]
    fn maps_arrow_keys_by_code() {
        assert_eq!(key_from_dom("ArrowUp", "ArrowUp"), Some(Key::Up));
        assert_eq!(key_from_dom("ArrowDown", "ArrowDown"), Some(Key::Down));
        assert_eq!(key_from_dom("ArrowLeft", "ArrowLeft"), Some(Key::Left));
        assert_eq!(key_from_dom("ArrowRight", "ArrowRight"), Some(Key::Right));
    }

    #[test]
    fn maps_navigation_keys_by_code() {
        assert_eq!(key_from_dom("Home", "Home"), Some(Key::Home));
        assert_eq!(key_from_dom("End", "End"), Some(Key::End));
        assert_eq!(key_from_dom("PageUp", "PageUp"), Some(Key::PageUp));
        assert_eq!(key_from_dom("PageDown", "PageDown"), Some(Key::PageDown));
    }

    // ---- key_from_dom：功能键 ----

    #[test]
    fn maps_function_keys_within_range() {
        assert_eq!(key_from_dom("F1", "F1"), Some(Key::Function(1)));
        assert_eq!(key_from_dom("F12", "F12"), Some(Key::Function(12)));
        assert_eq!(key_from_dom("F24", "F24"), Some(Key::Function(24)));
    }

    #[test]
    fn rejects_out_of_range_or_malformed_function_keys() {
        assert_eq!(key_from_dom("F0", "F0"), None);
        assert_eq!(key_from_dom("F25", "F25"), None);
        assert_eq!(key_from_dom("Fox", "Fox"), None);
        // 只有 code 是 "F"、key 是单字符时，它不是功能键而是字母 F
        assert_eq!(key_from_dom("KeyF", "F"), Some(Key::Char('F')));
    }

    // ---- key_from_dom：字符键 ----

    #[test]
    fn maps_printable_characters_from_key() {
        assert_eq!(key_from_dom("KeyA", "a"), Some(Key::Char('a')));
        assert_eq!(key_from_dom("Digit8", "8"), Some(Key::Char('8')));
        // 非 ASCII 也走同一条路（中文输入法提交的字符）
        assert_eq!(key_from_dom("KeyA", "设"), Some(Key::Char('设')));
    }

    #[test]
    fn maps_space_to_explicit_space_char() {
        // 空格在 Key 里有专门约定：Key::Char(' ')
        assert_eq!(key_from_dom("Space", " "), Some(Key::Char(' ')));
    }

    #[test]
    fn code_wins_over_key_for_special_keys() {
        // 小键盘回车：code 是 NumpadEnter，key 是 "Enter"，两者都指向 Enter
        assert_eq!(key_from_dom("NumpadEnter", "Enter"), Some(Key::Enter));
        // 反例保护：code 已识别为特殊键时，即使 key 是单字符也不应变成 Char
        assert_eq!(key_from_dom("Enter", "a"), Some(Key::Enter));
    }

    #[test]
    fn rejects_non_printable_and_multi_char_keys() {
        assert_eq!(key_from_dom("ControlLeft", "Control"), None);
        assert_eq!(key_from_dom("ShiftLeft", "Shift"), None);
        assert_eq!(key_from_dom("Unidentified", "Unidentified"), None);
        assert_eq!(key_from_dom("Dead", "Dead"), None);
        assert_eq!(key_from_dom("", ""), None);
    }

    #[test]
    fn rejects_control_characters() {
        // DOM 在部分组合下会把 key 给成 "\t" 之类的单个控制字符
        assert_eq!(key_from_dom("Weird", "\t"), None);
        assert_eq!(key_from_dom("Weird", "\u{7f}"), None);
    }

    // ---- char_from_dom ----

    #[test]
    fn char_from_dom_matches_key_mapping_for_printables() {
        assert_eq!(char_from_dom("a"), Some('a'));
        assert_eq!(char_from_dom("8"), Some('8'));
        assert_eq!(char_from_dom("设"), Some('设'));
        assert_eq!(char_from_dom(" "), Some(' '));
    }

    #[test]
    fn char_from_dom_ignores_named_keys() {
        assert_eq!(char_from_dom("Enter"), None);
        assert_eq!(char_from_dom("ArrowUp"), None);
        assert_eq!(char_from_dom("Shift"), None);
    }

    // ---- button_from_dom ----

    #[test]
    fn maps_primary_middle_secondary_buttons() {
        assert_eq!(button_from_dom(0), Some(MouseButton::Left));
        assert_eq!(button_from_dom(1), Some(MouseButton::Middle));
        assert_eq!(button_from_dom(2), Some(MouseButton::Right));
    }

    #[test]
    fn rejects_side_buttons() {
        // 浏览器后退/前进键：框架没有对应语义，宁可丢弃也不当成左右键
        assert_eq!(button_from_dom(3), None);
        assert_eq!(button_from_dom(4), None);
        assert_eq!(button_from_dom(-1), None);
    }

    // ---- pointer identity / kind ----

    #[test]
    fn dom_pointer_ids_never_collide_with_legacy_mouse_pointer() {
        assert_ne!(pointer_id_from_dom(0), PointerId::MOUSE);
        assert_ne!(pointer_id_from_dom(1), PointerId::MOUSE);
        assert_eq!(pointer_id_from_dom(5), pointer_id_from_dom(5));
        assert_ne!(pointer_id_from_dom(5), pointer_id_from_dom(6));
    }

    #[test]
    fn pointer_kind_maps_touch_and_pen_and_defaults_to_mouse() {
        assert_eq!(pointer_kind_from_dom("touch"), PointerKind::Touch);
        assert_eq!(pointer_kind_from_dom("pen"), PointerKind::Pen);
        assert_eq!(pointer_kind_from_dom("mouse"), PointerKind::Mouse);
        assert_eq!(pointer_kind_from_dom(""), PointerKind::Mouse);
        assert_eq!(pointer_kind_from_dom("unknown"), PointerKind::Mouse);
    }

    // ---- mods_from_event ----

    #[test]
    fn maps_modifier_flags_independently() {
        assert_eq!(
            mods_from_event(false, false, false, false),
            Modifiers::default()
        );
        let m = mods_from_event(true, true, true, false);
        assert!(m.ctrl && m.shift && m.alt);
        let only_shift = mods_from_event(false, true, false, false);
        assert!(only_shift.shift && !only_shift.ctrl && !only_shift.alt);
    }

    #[test]
    fn meta_is_folded_into_ctrl_for_macos_shortcuts() {
        // 框架没有 meta 位；Cmd+A/C/V/Z 必须与 Ctrl 走同一条组件协议。
        let m = mods_from_event(false, false, false, true);
        assert!(m.ctrl && !m.shift && !m.alt);
    }

    // ---- wheel_delta_from_dom ----
    // `deltaMode` 按 W3C DOM WheelEvent 规范解释：
    // 0 = DOM_DELTA_PIXEL（直接取数）、1 = DOM_DELTA_LINE（×每行像素）、
    // 2 = DOM_DELTA_PAGE（×可视高度）；最后统一 ×`PX_PER_DELTA_UNIT`（浏览器一格
    // ≈100px，框架一格 ≈120）。之前一律按像素取数，Firefox 的行模式滚轮会慢 ~40 倍。
    const VIEWPORT_PX: f32 = 900.0;
    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn wheel_delta_is_negated_per_pixel() {
        // DOM 向下为正；框架向上为正；像素模式只差符号与 1.2 的格子换算。
        assert!(approx(wheel_delta_from_dom(100.0, 0, VIEWPORT_PX), -120.0));
        assert!(approx(wheel_delta_from_dom(-100.0, 0, VIEWPORT_PX), 120.0));
    }

    #[test]
    fn wheel_delta_of_non_finite_values_is_zero() {
        assert_eq!(wheel_delta_from_dom(f64::NAN, 0, VIEWPORT_PX), 0.0);
        assert_eq!(wheel_delta_from_dom(f64::INFINITY, 0, VIEWPORT_PX), 0.0);
    }

    #[test]
    fn line_mode_delta_is_scaled_to_pixels() {
        // 3 行 × 40px/行 = 120px → 120 × 1.2 = 144
        let expect = -((3.0 * LINE_PX) as f32) * PX_PER_DELTA_UNIT;
        assert!(approx(wheel_delta_from_dom(3.0, 1, VIEWPORT_PX), expect));
    }

    #[test]
    fn page_mode_delta_is_scaled_to_viewport() {
        // 向上翻一页（deltaY=-1）→ 正值，等于 --视口高 × 1.2
        let expect = VIEWPORT_PX * PX_PER_DELTA_UNIT;
        assert!(approx(wheel_delta_from_dom(-1.0, 2, VIEWPORT_PX), expect));
    }

    #[test]
    fn unknown_delta_mode_falls_back_to_pixels() {
        assert!(approx(wheel_delta_from_dom(100.0, 7, VIEWPORT_PX), -120.0));
    }

    #[test]
    fn page_mode_uses_css_page_height_and_does_not_reapply_dpr() {
        // 设备像素高 1800 / dpr 2 = CSS 页高 900；向上翻一页只折算 900×1.2，
        // DPI 缩放由控件按 Metrics::scale() 应用一次，这里不得再乘 dpr。
        let expect = VIEWPORT_PX * PX_PER_DELTA_UNIT;
        assert!(approx(
            wheel_delta_from_dom_device(-1.0, 2, 1800.0, 2.0),
            expect
        ));
        assert!(approx(
            wheel_delta_from_dom_device(-1.0, 2, 1800.0, 2.0),
            wheel_delta_from_dom(-1.0, 2, VIEWPORT_PX)
        ));
        // 像素模式与 dpr 无关：-100px → +120 框架单位。
        assert!(approx(
            wheel_delta_from_dom_device(-100.0, 0, 1800.0, 2.0),
            120.0
        ));
        assert!(approx(
            wheel_delta_from_dom_device(-100.0, 0, 900.0, 1.0),
            120.0
        ));
    }

    // ---- compositionend → input 去重 ----

    #[test]
    fn duplicate_composition_commit_is_matched_exactly_once() {
        assert!(is_duplicate_commit("你", "你"));
        assert!(!is_duplicate_commit("你", "你你"));
        assert!(!is_duplicate_commit("", "你"));
        assert!(!is_duplicate_commit("你", ""));
    }

    // ---- to_ui_y ----

    #[test]
    fn top_of_canvas_maps_to_top_of_ui() {
        // 画面与 DOM 同向：offsetY = 0 就是 UI 的第 0 行。
        assert!((to_ui_y(600.0, 0.0) - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn bottom_of_canvas_maps_to_last_ui_row() {
        assert!((to_ui_y(600.0, 599.0) - 599.0).abs() < f32::EPSILON);
    }

    #[test]
    fn mapping_is_identity_inside_the_canvas() {
        let h = 600.0;
        for y in [0.0_f32, 1.0, 100.0, 299.0, 300.0, 599.0] {
            assert!(
                (to_ui_y(h, y) - y).abs() < f32::EPSILON,
                "y={y} 应原样映射（不镜像）"
            );
        }
    }

    #[test]
    fn out_of_range_values_are_clamped_or_safe() {
        // 鼠标拖出画布时 offsetY 可能超出范围：钳制到 [0, height-1]。
        assert_eq!(to_ui_y(600.0, 900.0), 599.0);
        assert_eq!(to_ui_y(600.0, -20.0), 0.0);
        assert_eq!(to_ui_y(f32::NAN, 10.0), 0.0);
        assert_eq!(to_ui_y(600.0, f32::NAN), 0.0);
    }

    // ---- should_refocus（window focus/blur）----

    #[test]
    fn refocus_when_user_was_typing_in_our_input() {
        assert!(should_refocus(true, true));
    }

    #[test]
    fn never_refocus_before_the_user_touched_the_canvas() {
        // 页面刚打开：不能抢焦点
        assert!(!should_refocus(false, false));
        assert!(!should_refocus(false, true));
    }

    #[test]
    fn do_not_refocus_when_focus_had_already_moved_elsewhere() {
        // 用户点了地址栏 / 其他元素
        assert!(!should_refocus(true, false));
    }

    // ---- should_send_keydown（统一闸门）----

    #[test]
    fn control_keys_pass() {
        assert!(should_send_keydown(
            true,
            false,
            "Backspace",
            false,
            mods(false, false, false, false)
        ));
        assert!(should_send_keydown(
            true,
            false,
            "Delete",
            false,
            mods(false, false, false, false)
        ));
        assert!(should_send_keydown(
            true,
            false,
            "ArrowLeft",
            false,
            mods(false, false, false, false)
        ));
        assert!(should_send_keydown(
            true,
            false,
            "Tab",
            false,
            mods(false, false, false, false)
        ));
        // Space 虽是单字符，但必须作为键盘激活键进入框架。
        assert!(should_send_keydown(
            true,
            false,
            "Space",
            true,
            mods(false, false, false, false)
        ));
    }

    #[test]
    fn printable_keys_are_left_to_the_input_event() {
        assert!(!should_send_keydown(
            true,
            false,
            "KeyA",
            true,
            mods(false, false, false, false)
        ));
        // 但 Ctrl+字母要接（Ctrl+A / Ctrl+C / Ctrl+V）
        assert!(should_send_keydown(
            true,
            false,
            "KeyA",
            true,
            mods(true, false, false, false)
        ));
        assert!(should_send_keydown(
            true,
            false,
            "KeyV",
            true,
            mods(true, false, false, false)
        ));
        // Cmd+A/C/V 在 DOM 层折叠为 ctrl，也必须接。
        assert!(should_send_keydown(
            true,
            false,
            "KeyA",
            true,
            mods(false, false, true, false)
        ));
    }

    #[test]
    fn altgr_and_option_are_left_to_the_input_event() {
        // AltGr 同时报 ctrl+alt；若发 KeyDown，TextInput 会和 input 各插一次。
        assert!(!should_send_keydown(
            true,
            false,
            "KeyE",
            true,
            mods(true, true, false, true)
        ));
        // macOS Option+E 产生带重音的字符，同样只由 input 提交。
        assert!(!should_send_keydown(
            true,
            false,
            "KeyE",
            true,
            mods(false, true, false, false)
        ));
    }

    #[test]
    fn nothing_passes_while_composing() {
        // 真正组字中：Backspace 归输入法（删拼音），不能变成删正文
        assert!(!should_send_keydown(
            true,
            true,
            "Backspace",
            false,
            mods(false, false, false, false)
        ));
        assert!(!should_send_keydown(
            true,
            true,
            "ArrowLeft",
            false,
            mods(false, false, false, false)
        ));
    }

    #[test]
    fn backspace_works_again_as_soon_as_the_event_says_composition_ended() {
        // "删不掉"回归的直接守卫：compositionend 之后的事件 isComposing=false
        assert!(should_send_keydown(
            true,
            false,
            "Backspace",
            false,
            mods(false, false, false, false)
        ));
    }

    #[test]
    fn keys_from_other_focus_do_not_pass() {
        assert!(!should_send_keydown(
            false,
            false,
            "Tab",
            false,
            mods(false, false, false, false)
        ));
        assert!(!should_send_keydown(
            false,
            false,
            "Backspace",
            false,
            mods(false, false, false, false)
        ));
        assert!(!should_send_keydown(
            false,
            false,
            "KeyV",
            true,
            mods(true, false, false, false)
        ));
    }

    // ---- keydown_gate（DOM 默认动作 / UiTree 转发闸门）----

    fn ctrl_mods() -> Modifiers {
        mods_from_event(true, false, false, false)
    }

    fn alt_mods() -> Modifiers {
        mods_from_event(false, false, true, false)
    }

    fn save_shortcut() -> Shortcut {
        Shortcut::ctrl(Key::Char('s'), Command::app("save", Json::Null))
    }

    fn focused() -> KeyDefaultPolicy {
        KeyDefaultPolicy {
            has_focus: true,
            ..KeyDefaultPolicy::default()
        }
    }

    fn key_event(key: Key, mods: Modifiers) -> UiEvent {
        UiEvent::Key {
            key,
            modifiers: mods,
        }
    }

    fn repeat_event(key: Key, mods: Modifiers) -> UiEvent {
        UiEvent::KeyRepeat {
            key,
            modifiers: mods,
        }
    }

    fn assert_gate(
        event: &UiEvent,
        shortcuts: &[Shortcut],
        policy: KeyDefaultPolicy,
        prevent_default: bool,
        forward: bool,
    ) {
        assert_eq!(
            keydown_gate(event, shortcuts, policy),
            KeydownGate {
                prevent_default,
                forward,
            },
            "event={event:?}, policy={policy:?}"
        );
    }

    #[test]
    fn non_key_events_are_neither_forwarded_nor_prevented() {
        let keyup = UiEvent::KeyUp {
            key: Key::Left,
            modifiers: Modifiers::default(),
        };
        assert_gate(&keyup, &[], focused(), false, false);
        assert_gate(&UiEvent::Text("x".into()), &[], focused(), false, false);
    }

    #[test]
    fn unregistered_keys_forward_without_preventing_default() {
        let shortcuts = [save_shortcut()];
        assert_gate(
            &key_event(Key::Char('k'), ctrl_mods()),
            &shortcuts,
            KeyDefaultPolicy::default(),
            false,
            true,
        );
        assert_gate(
            &key_event(Key::Char('k'), ctrl_mods()),
            &shortcuts,
            focused(),
            false,
            true,
        );
        assert_gate(
            &key_event(Key::Char('s'), ctrl_mods()),
            &[],
            focused(),
            false,
            true,
        );
        assert_gate(
            &key_event(Key::Char('k'), Modifiers::default()),
            &shortcuts,
            focused(),
            false,
            true,
        );

        for key in [
            Key::Char(' '),
            Key::Backspace,
            Key::Delete,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
        ] {
            assert_gate(
                &key_event(key, Modifiers::default()),
                &shortcuts,
                KeyDefaultPolicy::default(),
                false,
                true,
            );
        }
    }

    #[test]
    fn registered_shortcuts_and_focused_navigation_prevent_and_forward() {
        assert_gate(
            &key_event(Key::Char('s'), ctrl_mods()),
            &[save_shortcut()],
            KeyDefaultPolicy::default(),
            true,
            true,
        );

        for key in [
            Key::Char(' '),
            Key::Backspace,
            Key::Delete,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
        ] {
            assert_gate(
                &key_event(key, Modifiers::default()),
                &[],
                focused(),
                true,
                true,
            );
        }
    }

    #[test]
    fn ctrl_home_end_only_prevent_default_for_text_editing() {
        let non_text = focused();
        let editing = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            ..KeyDefaultPolicy::default()
        };
        let ctrl_shift = mods_from_event(true, true, false, false);

        for key in [Key::Home, Key::End] {
            for modifiers in [ctrl_mods(), ctrl_shift] {
                for event in [key_event(key, modifiers), repeat_event(key, modifiers)] {
                    // 非文本角色没有文首/文末语义：不能吞掉浏览器滚动。
                    assert_gate(&event, &[], non_text, false, true);
                    // 文本编辑控件已实现该语义：阻止默认并交给下一帧处理。
                    assert_gate(&event, &[], editing, true, true);
                }
            }
        }

        // 显式注册的快捷键仍优先于“未实现语义就放行”的兜底。
        assert_gate(
            &key_event(Key::Home, ctrl_mods()),
            &[Shortcut::ctrl(
                Key::Home,
                Command::app("go-start", Json::Null),
            )],
            non_text,
            true,
            true,
        );
    }

    #[test]
    fn registered_shortcut_blocks_default_on_first_and_repeat_keydown() {
        let shortcuts = [save_shortcut()];
        let first = key_event(Key::Char('s'), ctrl_mods());
        let repeat = repeat_event(Key::Char('s'), ctrl_mods());

        assert_gate(&first, &shortcuts, KeyDefaultPolicy::default(), true, true);
        assert_gate(&repeat, &shortcuts, KeyDefaultPolicy::default(), true, true);

        // 默认动作跟随键位注册；命令派发仍尊重 Shortcut::repeat(false)。
        assert!(shortcuts[0].matches(&first));
        assert!(!shortcuts[0].matches(&repeat));
    }

    #[test]
    fn browser_navigation_combos_are_left_entirely_to_browser() {
        let combos = [
            (Key::Left, alt_mods()),
            (Key::Right, alt_mods()),
            (Key::PageUp, ctrl_mods()),
            (Key::PageDown, ctrl_mods()),
        ];
        let policies = [
            KeyDefaultPolicy {
                has_focus: true,
                ..KeyDefaultPolicy::default()
            },
            KeyDefaultPolicy {
                has_focus: true,
                text_editing: true,
                ..KeyDefaultPolicy::default()
            },
        ];

        for (key, modifiers) in combos {
            for policy in policies {
                for event in [key_event(key, modifiers), repeat_event(key, modifiers)] {
                    assert_gate(&event, &[], policy, false, false);
                }
            }
        }

        // 只接管清单中的键位；Alt+其他键仍按普通按键转发。
        assert_gate(
            &key_event(Key::Up, alt_mods()),
            &[],
            KeyDefaultPolicy::default(),
            false,
            true,
        );
    }

    #[test]
    fn registered_alt_left_shortcut_overrides_browser_navigation() {
        let shortcuts = [Shortcut::alt(
            Key::Left,
            Command::app("navigate-back", Json::Null),
        )];

        for event in [
            key_event(Key::Left, alt_mods()),
            repeat_event(Key::Left, alt_mods()),
        ] {
            assert_gate(&event, &shortcuts, focused(), true, true);
        }
    }

    #[test]
    fn tab_gate_follows_tree_consumption_for_first_and_repeat_keydown() {
        let unconsumed = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            tab_consumed: false,
        };
        let consumed = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            tab_consumed: true,
        };

        for modifiers in [
            Modifiers::default(),
            mods_from_event(false, true, false, false),
            ctrl_mods(),
        ] {
            for event in [
                key_event(Key::Tab, modifiers),
                repeat_event(Key::Tab, modifiers),
            ] {
                assert_gate(&event, &[], unconsumed, false, false);
                assert_gate(&event, &[], consumed, true, true);
            }
        }
    }

    #[test]
    fn text_editing_gestures_are_not_stolen_by_global_shortcuts() {
        let shortcuts = [
            Shortcut::ctrl(Key::Char('c'), Command::app("copy", Json::Null)),
            Shortcut::ctrl(Key::Char('v'), Command::app("paste", Json::Null)),
            Shortcut::ctrl(Key::Char('x'), Command::app("cut", Json::Null)),
        ];
        let editing = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            ..KeyDefaultPolicy::default()
        };
        for key in [Key::Char('a'), Key::Char('c'), Key::Char('v')] {
            for event in [key_event(key, ctrl_mods()), repeat_event(key, ctrl_mods())] {
                assert_gate(&event, &shortcuts, editing, false, true);
            }
        }
        for key in [Key::Backspace, Key::Delete] {
            for event in [key_event(key, ctrl_mods()), repeat_event(key, ctrl_mods())] {
                assert_gate(&event, &shortcuts, editing, true, true);
            }
        }
        for event in [
            key_event(Key::Char('x'), ctrl_mods()),
            repeat_event(Key::Char('x'), ctrl_mods()),
        ] {
            assert_gate(&event, &shortcuts, editing, true, true);
        }

        let ctrl_shift_mods = mods_from_event(true, true, false, false);
        let meta_mods = mods_from_event(false, false, false, true);
        let meta_shift_mods = mods_from_event(false, true, false, true);
        for key in [
            Key::Char('z'),
            Key::Char('Z'),
            Key::Char('y'),
            Key::Char('Y'),
        ] {
            for modifiers in [ctrl_mods(), ctrl_shift_mods, meta_mods, meta_shift_mods] {
                for event in [key_event(key, modifiers), repeat_event(key, modifiers)] {
                    assert_gate(&event, &shortcuts, editing, true, true);
                }
            }
        }

        // 保存不是文本编辑手势：文本框聚焦时仍应阻止浏览器保存页面，
        // 让焦点控件忽略后由全局快捷键接管。
        for event in [
            key_event(Key::Char('s'), ctrl_mods()),
            repeat_event(Key::Char('s'), ctrl_mods()),
        ] {
            assert_gate(&event, &[save_shortcut()], editing, true, true);
        }
    }

    #[test]
    fn text_history_gestures_prevent_native_undo_and_still_forward() {
        let editing = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            ..KeyDefaultPolicy::default()
        };
        let ctrl_shift_mods = mods_from_event(true, true, false, false);
        let meta_mods = mods_from_event(false, false, false, true);
        let meta_shift_mods = mods_from_event(false, true, false, true);
        for key in [
            Key::Char('z'),
            Key::Char('Z'),
            Key::Char('y'),
            Key::Char('Y'),
        ] {
            for modifiers in [ctrl_mods(), ctrl_shift_mods, meta_mods, meta_shift_mods] {
                for event in [key_event(key, modifiers), repeat_event(key, modifiers)] {
                    assert_gate(&event, &[], editing, true, true);
                }
            }
        }
    }

    #[test]
    fn non_history_text_editing_gestures_keep_native_defaults() {
        let editing = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            ..KeyDefaultPolicy::default()
        };
        for key in [Key::Char('a'), Key::Char('c'), Key::Char('v')] {
            for event in [key_event(key, ctrl_mods()), repeat_event(key, ctrl_mods())] {
                assert_gate(&event, &[], editing, false, true);
            }
        }
    }

    #[test]
    fn ctrl_word_delete_prevents_native_delete_and_still_forwards() {
        let editing = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            ..KeyDefaultPolicy::default()
        };
        for key in [Key::Backspace, Key::Delete] {
            for modifiers in [ctrl_mods(), Modifiers::default()] {
                for event in [key_event(key, modifiers), repeat_event(key, modifiers)] {
                    // 普通删字走焦点导航分支；按词删字走文本编辑分支。两者都必须
                    // 阻止隐藏代理的原生删除，只让框架执行一次。
                    assert_gate(&event, &[], editing, true, true);
                }
            }
        }
    }

    #[test]
    fn text_cut_gesture_prevents_native_cut_and_still_forwards() {
        let editing = KeyDefaultPolicy {
            has_focus: true,
            text_editing: true,
            ..KeyDefaultPolicy::default()
        };
        let meta_mods = mods_from_event(false, false, false, true);
        for key in [Key::Char('x'), Key::Char('X')] {
            for modifiers in [ctrl_mods(), meta_mods] {
                for event in [key_event(key, modifiers), repeat_event(key, modifiers)] {
                    assert_gate(&event, &[], editing, true, true);
                }
            }
        }
    }

    #[test]
    fn should_prevent_default_remains_a_thin_gate_wrapper() {
        let event = key_event(Key::Char('s'), ctrl_mods());
        let shortcuts = [save_shortcut()];
        let policy = focused();
        let gate = keydown_gate(&event, &shortcuts, policy);

        assert_eq!(
            should_prevent_default(&event, &shortcuts, policy),
            gate.prevent_default
        );
    }

    // ---- should_send_keyup（释放语义）----

    #[test]
    fn keyup_is_delivered_for_printable_and_control_keys() {
        assert!(should_send_keyup(true, false));
    }

    #[test]
    fn keyup_is_isolated_by_focus_and_composition() {
        assert!(!should_send_keyup(false, false), "页面别处的释放不归我们");
        assert!(!should_send_keyup(true, true), "组字期间的释放归输入法");
    }

    // ---- pointer_pos：CSS 像素 → 设备像素 ----

    #[test]
    fn pointer_pos_scales_css_pixels_by_dpr() {
        // dpr=2、画布 800×600 设备像素：CSS 坐标 (100, 50) → 设备像素 (200, 100)。
        assert_eq!(pointer_pos(2.0, 800.0, 600.0, 100.0, 50.0), (200.0, 100.0));
        // dpr=1：恒等。
        assert_eq!(pointer_pos(1.0, 800.0, 600.0, 100.0, 50.0), (100.0, 50.0));
    }

    /// 指针捕获期间 `offsetX/offsetY` 可能落在画布外（负值或越界）：
    /// 必须钳制到 `[0, 尺寸-1]`，否则命中测试会算到不存在的格子。
    #[test]
    fn pointer_pos_clamps_out_of_canvas_coordinates() {
        // 捕获状态下把指针拖到画布左上方（负值）。
        assert_eq!(pointer_pos(1.0, 800.0, 600.0, -40.0, -10.0), (0.0, 0.0));
        // 拖到右下方（越界）。
        assert_eq!(
            pointer_pos(1.0, 800.0, 600.0, 5000.0, 5000.0),
            (799.0, 599.0)
        );
    }

    /// 畸形 dpr / 非有限坐标必须退化成安全值，不能把 NaN 带进命中测试。
    #[test]
    fn pointer_pos_survives_bogus_inputs() {
        assert_eq!(pointer_pos(0.0, 800.0, 600.0, 10.0, 20.0), (10.0, 20.0));
        assert_eq!(
            pointer_pos(f32::NAN, 800.0, 600.0, 10.0, 20.0),
            (10.0, 20.0)
        );
        assert_eq!(pointer_pos(2.0, 800.0, 600.0, f32::NAN, 20.0), (0.0, 0.0));
        // 画布尺寸还是 0（首帧还没同步尺寸）时也不能 panic。
        assert_eq!(pointer_pos(2.0, 0.0, 0.0, 10.0, 20.0), (0.0, 0.0));
    }
}
