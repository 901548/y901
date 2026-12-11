//! 浏览器剪贴板桥：把 DOM 的 `copy` / `paste` 事件接成"同步可读"的文本缓存。
//!
//! ## 为什么不能直接照搬桌面
//!
//! 桌面（Win32 / X11）的剪贴板是**同步 API**：`OpenClipboard` / selection 应答可以
//! 在任意时刻读写。浏览器的 `navigator.clipboard` 是 **Promise**，而且读还要权限 +
//! 用户手势；`y901-widgets` 的 `Clipboard` trait 是同步的，跨不过这道坎。
//!
//! ## 做法：缓存 + 事件
//!
//! | 方向 | 机制 |
//! |---|---|
//! | 读（Ctrl+V） | `window` 上监听 `paste`：`event.clipboardData.getData('text/plain')` |
//! | 写（Ctrl+C） | `navigator.clipboard.writeText`，失败回退 `document.execCommand('copy')` |
//!
//! **时序是关键**：浏览器的 `copy` / `paste` 事件在 `keydown` 的默认动作里触发，
//! 而框架把 `RawEvent::KeyDown` 排队到**下一帧**才派发给控件 ——
//! 所以 `paste` 写进缓存**一定早于**控件读缓存，Ctrl+V 拿得到新内容。
//! Ctrl+C 反过来：控件在帧内调 `set_text` 时，`copy` 事件早就过去了，
//! 因此写系统剪贴板**必须在 `set_text` 里立刻做**（不能"攒到 copy 事件"）。
//!
//! ## 与桌面不同的可观测行为（如实记）
//!
//! 1. 浏览器不允许在用户没按 Ctrl+V 时读系统剪贴板 —— 首次粘贴前 `get_text` 返回 `Err`；
//! 2. `execCommand('copy')` 已废弃（但 Chrome/Firefox/Safari 仍支持），失败时静默；
//! 3. 非安全上下文（`file://`、http 且非 localhost）拿不到 `navigator.clipboard`，
//!    此时只能靠 `execCommand` 回退。

use std::cell::RefCell;

/// 剪贴板里传输的 MIME 类型（纯文本）。
pub const MIME_TEXT: &str = "text/plain";

// 进程内剪贴板缓存（wasm 单线程，用 `thread_local` 即可）。
//
// 为什么不是 `static Mutex`：`RefCell` 在单线程下更轻，也不需要 `Send`；
// 而这个缓存的**唯一**使用者是 DOM 回调与控件（都在同一线程）。
thread_local! {
    static CACHE: RefCell<Cache> = const { RefCell::new(Cache::new()) };
}

/// 缓存内容。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Cache {
    /// 最近一次已知的剪贴板文本（`None` = 还没读到过）。
    text: Option<String>,
    /// 是否来自一次 `paste` 事件（用于诊断"这次粘贴是不是外部内容"）。
    from_paste: bool,
}

impl Cache {
    const fn new() -> Self {
        Self {
            text: None,
            from_paste: false,
        }
    }
}

/// 控件写入剪贴板（`set_text`）。
///
/// **同时**更新进程内缓存与系统剪贴板：前者保证同一页面内的复制粘贴立刻生效，
/// 后者让别的应用也能粘贴到（浏览器允许 `writeText` / `execCommand` 时才成功）。
pub fn set_text(text: &str) {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.text = Some(text.to_string());
        c.from_paste = false;
    });
    write_out(text);
}

/// 控件读取剪贴板（`get_text`）。
///
/// 返回 `None` = 浏览器还没给过我们内容（用户尚未在本页按过 Ctrl+V，且本页也
/// 没复制过东西）。**不要**在这里尝试异步读：同步 trait 等不到 Promise。
pub fn get_text() -> Option<String> {
    CACHE.with(|c| c.borrow().text.clone())
}

/// 上一次内容是否来自 `paste` 事件（诊断用）。
pub fn last_was_paste() -> bool {
    CACHE.with(|c| c.borrow().from_paste)
}

/// 清空缓存（`dispose()` 时调用：热重启不能把上一实例的剪贴板内容带进新实例）。
pub fn reset() {
    CACHE.with(|c| *c.borrow_mut() = Cache::new());
}

/// `paste` 事件到达：把系统剪贴板内容登记进缓存。
///
/// 只在事件确实带文本时覆盖；空串也要登记（用户可能粘贴空内容，此时"读到空"
/// 与"从没读过"语义不同 —— 前者应当插入失败而不是报错）。
pub(crate) fn store_pasted(text: String) {
    let text = normalize_pasted_line_endings(text);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.text = Some(text);
        c.from_paste = true;
    });
}

/// `cut` 事件到达：登记即将由浏览器删除的选区文本。
///
/// `cut` 事件自身负责写系统剪贴板，因此这里只更新同步缓存，不能再次调用
/// `write_out`。选区文本仍按粘贴边界规则归一化，保证随后框架 `Ctrl+V`
/// 读到的内容与 `paste` 路径一致。
pub(crate) fn store_cut(text: String) {
    let text = normalize_pasted_line_endings(text);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.text = Some(text);
        c.from_paste = false;
    });
}

/// 浏览器 `text/plain` 在 Windows 上通常把换行规范成 CRLF；少数应用还会
/// 提供 CR 或 Unicode 行/段分隔符。框架文本控件统一使用 LF，因此在进入
/// 同步剪贴板缓存时做一次边界归一化。
fn normalize_pasted_line_endings(text: String) -> String {
    if !text
        .chars()
        .any(|ch| matches!(ch, '\r' | '\u{2028}' | '\u{2029}'))
    {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\u{2028}' | '\u{2029}' => out.push('\n'),
            _ => out.push(ch),
        }
    }
    out
}

/// 把文本写进**系统**剪贴板（尽力而为，失败不影响进程内缓存）。
///
/// 两条路，按可靠性排序：
/// 1. `document.execCommand('copy')`：**同步**，不要求 Promise 权限，Chrome/Firefox/Safari 都还支持；
/// 2. `navigator.clipboard.writeText`：标准 API，但要求安全上下文 + 可能要求用户手势，
///    我们在帧内调用时可能拿不到手势 —— 所以只作为回退。
#[cfg(target_arch = "wasm32")]
fn write_out(text: &str) {
    if crate::clipboard_to_system(text) {
        return;
    }
    if let Some(cb) = crate::bindings::navigator_clipboard() {
        // 返回的是 Promise；我们不等它（同步 trait）。但必须挂一次性的 `catch`：
        // 权限拒绝时 Promise 会异步 reject，忽略返回值会留下 unhandled rejection，
        // 在严格策略下污染控制台，也会让降级验收无法区分“安静失败”和“泄漏异常”。
        if let Ok(promise) = cb.write_text(text) {
            let on_rejected =
                wasm_bindgen::closure::Closure::<dyn FnMut(wasm_bindgen::JsValue)>::once_into_js(
                    |_| {},
                );
            let _ = promise.catch(&on_rejected);
        }
    }
}

/// 非 wasm 构建（宿主机单测）里没有 DOM：写系统剪贴板是无操作。
#[cfg(not(target_arch = "wasm32"))]
fn write_out(_text: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这些用例操作的是**进程内缓存**（`thread_local`），彼此共享同一份状态，
    /// 因此必须串行；用一把模块级锁包住，避免并行时互相覆盖。
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_cache<F: FnOnce()>(f: F) {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        f();
        reset();
    }

    #[test]
    fn set_then_get_roundtrips() {
        with_cache(|| {
            assert_eq!(get_text(), None, "初始状态必须是 None（不是空串）");
            set_text("你好，Y901");
            assert_eq!(get_text().as_deref(), Some("你好，Y901"));
        });
    }

    /// 空串与"没读到过"必须能区分开：`None` = 浏览器还没给过内容，
    /// `Some("")` = 用户确实粘贴了空内容。混为一谈会让 Ctrl+V 静默失败。
    #[test]
    fn empty_paste_is_not_the_same_as_never_read() {
        with_cache(|| {
            store_pasted(String::new());
            assert_eq!(get_text().as_deref(), Some(""));
            assert!(last_was_paste());
        });
    }

    /// `paste` 必须覆盖旧内容（用户可能连着粘贴两次不同内容）。
    #[test]
    fn paste_overwrites_previous_text() {
        with_cache(|| {
            set_text("旧内容");
            store_pasted("新内容".to_string());
            assert_eq!(get_text().as_deref(), Some("新内容"));
            assert!(last_was_paste(), "来源标记必须切到 paste");
        });
    }

    #[test]
    fn paste_normalizes_platform_line_endings() {
        with_cache(|| {
            store_pasted("甲\r\n乙\r丙\u{2028}丁\u{2029}戊".to_string());
            assert_eq!(get_text().as_deref(), Some("甲\n乙\n丙\n丁\n戊"));
            assert!(last_was_paste());
        });
    }

    #[test]
    fn cut_normalizes_platform_line_endings_and_clears_paste_flag() {
        with_cache(|| {
            store_pasted("旧的外部内容".to_string());
            assert!(last_was_paste());

            store_cut("甲\r\n乙\r丙\u{2028}丁\u{2029}戊".to_string());

            assert_eq!(get_text().as_deref(), Some("甲\n乙\n丙\n丁\n戊"));
            assert!(!last_was_paste(), "cut 不是 paste，来源标记必须清空");
        });
    }

    /// 控件自己写入后，来源标记必须清掉（否则会被当成"外部粘贴"）。
    #[test]
    fn set_clears_the_paste_flag() {
        with_cache(|| {
            store_pasted("外部".to_string());
            assert!(last_was_paste());
            set_text("本页复制");
            assert!(!last_was_paste());
            assert_eq!(get_text().as_deref(), Some("本页复制"));
        });
    }

    /// `reset` 必须真的清空（热重启后不能继承上一实例的剪贴板内容）。
    #[test]
    fn reset_clears_the_cache() {
        with_cache(|| {
            set_text("x");
            reset();
            assert_eq!(get_text(), None);
            assert!(!last_was_paste());
        });
    }
}
