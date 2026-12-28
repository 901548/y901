//! 平台无关的**系统剪贴板**。
//!
//! ## 三个平台的实现差异很大
//!
//! | 平台 | 机制 | 形态 |
//! |---|---|---|
//! | Windows | `OpenClipboard` / `SetClipboardData(CF_UNICODETEXT)` | 同步 API |
//! | Linux | X11 Selections（`SelectionRequest` 必须实时应答） | **必须独立线程** |
//! | Linux 原生 Wayland | `wl_data_device` selection（路由到当前焦点窗口） | 同步外观 + 窗口事件循环提交 |
//! | macOS | `NSPasteboard` | 本轮未实现 |
//!
//! 业务层只看到 `Clipboard` trait，不知道上面这些差异。

use std::sync::Arc;

/// 系统剪贴板接口。
///
/// 为什么是 `&self` 而不是 `&mut self`：三个平台的实现都是"内部可变"（线程句柄 / 系统调用），
/// 对外取 `&self` 让它能被 `Arc` 共享到 UI 与后台线程。
pub trait Clipboard: Send + Sync {
    /// 读取剪贴板文本（UTF-8）。
    fn get_text(&self) -> Result<String, String>;

    /// 写入剪贴板文本（UTF-8）。
    fn set_text(&self, text: &str) -> Result<(), String>;
}

/// 拿到当前平台的系统剪贴板。
///
/// 失败不会 panic：实现不能启动时返回一个**总是报错的剪贴板**，
/// 让 UI 的 Ctrl+V 失败而不是崩。
pub fn system_clipboard() -> Arc<dyn Clipboard> {
    #[cfg(target_os = "windows")]
    {
        // 这里也保留一个可选的纯内存实现入口（便于测试与无剪贴板环境）
        if std::env::var_os("Y901_NO_CLIPBOARD").is_some() {
            return Arc::new(NullClipboard(
                "剪贴板已被 Y901_NO_CLIPBOARD 禁用".to_string(),
            ));
        }
        Arc::new(win::WinClipboard)
    }
    #[cfg(target_os = "linux")]
    {
        match linux::LinuxClipboard::start() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("[y901] 剪贴板不可用：{e}");
                Arc::new(NullClipboard(e))
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        Arc::new(wasm::WasmClipboard)
    }
    #[cfg(all(
        not(any(target_os = "windows", target_os = "linux")),
        not(target_arch = "wasm32")
    ))]
    {
        Arc::new(NullClipboard("当前平台剪贴板待实现".to_string()))
    }
}

/// **浏览器剪贴板**：读走 DOM `paste` 事件缓存，写走同步 `execCommand("copy")`。
///
/// 为什么不是一个真正的系统级实现：浏览器的剪贴板 API 是异步 + 需权限 + 需用户手势，
/// 而 [`Clipboard`] trait 是同步的。桥接细节与**可观测差异**见
/// `y901_backend_web::web_clipboard` 的模块文档（含时序图：为什么 Ctrl+V 拿得到、
/// Ctrl+C 必须同步写）。
#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::Clipboard;

    /// 浏览器剪贴板（无内部状态，内容存在 `web_clipboard` 的 thread-local 缓存里）。
    pub struct WasmClipboard;

    impl Clipboard for WasmClipboard {
        fn get_text(&self) -> Result<String, String> {
            y901_backend_web::web_clipboard::get_text().ok_or_else(|| {
                "浏览器剪贴板只在用户按 Ctrl+V 时可见（读不到系统里已有的内容）".to_string()
            })
        }

        fn set_text(&self, text: &str) -> Result<(), String> {
            // 缓存 + 尽力写系统剪贴板（execCommand 同步路径，失败静默）。
            y901_backend_web::web_clipboard::set_text(text);
            Ok(())
        }
    }
}

/// 进程内串行锁：剪贴板是**系统全局资源**，同一个测试二进制里的多个用例
/// 并行写它就会互相覆盖（实测 `xvfb-run cargo test -p y901-shell --lib`
/// 20 次里 17 次红，而单用例各跑 10 次全绿）。
///
/// 定义在**模块级**而不是各自测试模块里：`clipboard.rs` 与 `widget_clipboard.rs`
/// 各有一把锁时，两组用例仍然会互相抢占 —— 这正是上一版"加了锁还是偶发红"的原因。
#[cfg(test)]
pub(crate) static CLIPBOARD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 不可用时的兆底：每次调用都报同一个错误。
///
/// wasm32 有真实实现（wasm::WasmClipboard），这里就没人构造它 —— 显式 allow，
/// 免得 cargo check --target wasm32 出现 dead_code 警告污染门禁。
#[allow(dead_code)]
struct NullClipboard(String);

impl Clipboard for NullClipboard {
    fn get_text(&self) -> Result<String, String> {
        Err(self.0.clone())
    }
    fn set_text(&self, _text: &str) -> Result<(), String> {
        Err(self.0.clone())
    }
}

// ============================ Windows ============================
#[cfg(target_os = "windows")]
mod win {
    use super::Clipboard;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };

    /// `CF_UNICODETEXT`
    const CF_UNICODETEXT: u32 = 13;

    /// 进程内互斥：剪贴板是**系统全局单例**，同进程多线程并发访问会把对方手里的
    /// 句柄底下的内存释放掉 → `STATUS_HEAP_CORRUPTION`（实测崩在并行跑两个测试时）。
    static CLIP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Windows 剪贴板句柄（无状态，每次调用开关一次）。
    pub struct WinClipboard;

    /// 持有 `GlobalAlloc` 内存块，直到剪贴板成功接管所有权。
    ///
    /// `SetClipboardData` 只有在成功时才取得 `HGLOBAL` 所有权；任何较早的
    /// 失败返回都必须释放内存。把释放放进 `Drop` 后，所有分支共用同一条
    /// 清理路径，不会再因新增早退路径而泄漏。
    pub(super) struct GlobalClipboardBuffer {
        handle: HGLOBAL,
    }

    impl GlobalClipboardBuffer {
        pub(super) fn new(handle: HGLOBAL) -> Self {
            Self { handle }
        }

        pub(super) fn handle(&self) -> HGLOBAL {
            self.handle
        }

        pub(super) fn disarm(&mut self) {
            self.handle = std::ptr::null_mut();
        }
    }

    impl Drop for GlobalClipboardBuffer {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `handle` 由 `GlobalAlloc` 返回，且尚未成功交给剪贴板；
                // 释放一次即可与分配配对。
                unsafe {
                    let _ = GlobalFree(self.handle);
                }
            }
        }
    }

    impl Clipboard for WinClipboard {
        fn get_text(&self) -> Result<String, String> {
            let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            open_with_retry()?;
            // SAFETY: 剪贴板已打开；句柄属于剪贴板，在 CloseClipboard 之前有效。
            let s = unsafe {
                let h = GetClipboardData(CF_UNICODETEXT);
                if h.is_null() {
                    CloseClipboard();
                    return Ok(String::new()); // 空剪贴板 = 空字符串，不是错误
                }
                let p = windows_sys::Win32::System::Memory::GlobalLock(h) as *const u16;
                if p.is_null() {
                    CloseClipboard();
                    return Err("剪贴板内存锁定失败".to_string());
                }
                // **必须有上界**：`CF_UNICODETEXT` 协议要求 NUL 结尾，
                // 但异常 / 恶意的写入者可能不给 NUL；无界扫描会**越界读（UB）**。
                // `GlobalSize` 返回该内存块的**字节数**（MSDN），除 2 就是 u16 个数上限。
                let max_chars = windows_sys::Win32::System::Memory::GlobalSize(h) / 2;
                let mut len = 0usize;
                // SAFETY：`len < max_chars` 保证读取始终在 `GlobalSize` 指定的分配内；
                // 即使没有 NUL 结尾也不会越界，只会在上界处停下。
                while len < max_chars && *p.add(len) != 0 {
                    len += 1;
                }
                let v = std::slice::from_raw_parts(p, len).to_vec();
                windows_sys::Win32::System::Memory::GlobalUnlock(h);
                CloseClipboard();
                v
            };
            // SAFETY: `s` 是一个独立的 UTF-16 Vec，与剪贴板已无关。
            Ok(String::from_utf16_lossy(&s))
        }

        fn set_text(&self, text: &str) -> Result<(), String> {
            let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = wide.len() * 2;
            open_with_retry()?;
            // SAFETY: 开发剪贴板后才能 Empty/Set；内存与剪贴板生命周期由系统接管。
            let r = unsafe {
                if EmptyClipboard() == 0 {
                    CloseClipboard();
                    return Err(format!(
                        "EmptyClipboard 失败（错误 {}）",
                        std::io::Error::last_os_error()
                    ));
                }
                let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
                if h.is_null() {
                    CloseClipboard();
                    return Err("剪贴板内存分配失败".to_string());
                }
                let mut buffer = GlobalClipboardBuffer::new(h);
                let p = GlobalLock(buffer.handle()) as *mut u16;
                if p.is_null() {
                    let err = std::io::Error::last_os_error();
                    CloseClipboard();
                    return Err(format!("剪贴板内存锁定失败（错误 {err}）"));
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                GlobalUnlock(buffer.handle());
                if SetClipboardData(CF_UNICODETEXT, buffer.handle() as HANDLE).is_null() {
                    let err = std::io::Error::last_os_error();
                    CloseClipboard();
                    return Err(format!("SetClipboardData 失败（错误 {err}）"));
                }
                // 所有权已转移给剪贴板；守卫不得再释放该句柄。
                buffer.disarm();
                CloseClipboard();
                Ok::<(), String>(())
            };
            r
        }
    }

    /// 开剪贴板，失败重试 3 次（间隔 10ms）。
    ///
    /// 为什么需要重试：剪贴板是**全局独占资源**，
    /// 另一个进程正在用时 `OpenClipboard` 会失败，几十毫秒后就好了。
    fn open_with_retry() -> Result<(), String> {
        let mut last = String::new();
        for attempt in 0..3 {
            // SAFETY: 传 null 表示与当前任务关联。
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Ok(());
            }
            last = format!(
                "OpenClipboard 失败（错误 {}）",
                std::io::Error::last_os_error()
            );
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        Err(last)
    }
}

// ============================ Linux（X11 / 原生 Wayland） ============================
#[cfg(target_os = "linux")]
mod linux {
    use super::Clipboard;
    use y901_backend_x11::clipboard as x11_bridge;

    enum LinuxClipboardKind {
        X11(x11_bridge::X11Clipboard),
        #[cfg(feature = "wayland")]
        Wayland,
    }

    /// Linux 剪贴板：按与窗口后端相同的规则选择 X11 Selections 或原生 Wayland。
    pub struct LinuxClipboard {
        kind: LinuxClipboardKind,
    }

    impl LinuxClipboard {
        /// 按 `Y901_BACKEND` / `WAYLAND_DISPLAY` / `DISPLAY` 选择实现。
        ///
        /// X11 路径启动独立线程（自己的 X 连接 + 隐藏 1×1 窗口）；Wayland
        /// 路径返回进程内桥接句柄，由当前获得键盘焦点的 Wayland 窗口应答。
        pub fn start() -> Result<Self, String> {
            match crate::configured_linux_backend()? {
                crate::LinuxBackend::X11 => {
                    let display = std::env::var("DISPLAY").unwrap_or_default();
                    if display.is_empty() {
                        return Err("DISPLAY 未设置".to_string());
                    }
                    Ok(Self {
                        kind: LinuxClipboardKind::X11(x11_bridge::X11Clipboard::start(&display)?),
                    })
                }
                crate::LinuxBackend::Wayland => {
                    #[cfg(feature = "wayland")]
                    {
                        Ok(Self {
                            kind: LinuxClipboardKind::Wayland,
                        })
                    }
                    #[cfg(not(feature = "wayland"))]
                    {
                        Err("Y901_BACKEND=wayland，但当前构建未启用 `wayland` feature".to_string())
                    }
                }
            }
        }
    }

    impl Clipboard for LinuxClipboard {
        fn get_text(&self) -> Result<String, String> {
            match &self.kind {
                LinuxClipboardKind::X11(inner) => inner.get(x11_bridge::Selection::Clipboard),
                #[cfg(feature = "wayland")]
                LinuxClipboardKind::Wayland => y901_backend_wayland::clipboard_get_text(),
            }
        }
        fn set_text(&self, text: &str) -> Result<(), String> {
            match &self.kind {
                LinuxClipboardKind::X11(inner) => inner.set(x11_bridge::Selection::Clipboard, text),
                #[cfg(feature = "wayland")]
                LinuxClipboardKind::Wayland => y901_backend_wayland::clipboard_set_text(text),
            }
        }
    }

    #[cfg(all(test, feature = "wayland"))]
    #[test]
    fn wayland_clipboard_routes_to_backend_and_requires_focus() {
        let clipboard = LinuxClipboard {
            kind: LinuxClipboardKind::Wayland,
        };
        let read_error = clipboard
            .get_text()
            .expect_err("没有焦点窗口时读取必须 fail closed");
        assert!(read_error.contains("焦点"), "{read_error}");
        let write_error = clipboard
            .set_text("x")
            .expect_err("没有焦点窗口时写入必须 fail closed");
        assert!(write_error.contains("焦点"), "{write_error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 进程内串行锁（与 `widget_clipboard` 的用例共用同一把，
    /// 否则两个测试模块并行时仍会互相覆盖剪贴板内容）。
    use crate::clipboard::CLIPBOARD_TEST_LOCK as CLIPBOARD_LOCK;

    /// 写入后重试读取：其他进程可能在我们读之前抢占剪贴板。
    ///
    /// 返回：`Some(true)` = 第几次成功就返回成功；`None` = 环境不支持（`set_text` 失败）。
    fn roundtrip_with_retry(cb: &dyn Clipboard, text: &str) -> Option<bool> {
        for attempt in 0..3 {
            // **每次重试都重新写**：若上一次读之前内容已被其他进程接管，
            // 只重复读是拿不回所有权的（这是旧实现的真缺陷）。
            if cb.set_text(text).is_err() {
                return None; // 环境不支持：不能假装通过，也不能因环境假红
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            match cb.get_text() {
                Ok(got) if got == text => return Some(true),
                Ok(got) => eprintln!(
                    "[clipboard] 第 {} 次读回不匹配: 期望 {:?}，实际 {:?}",
                    attempt + 1,
                    text,
                    got
                ),
                Err(e) => eprintln!("[clipboard] 第 {} 次读取失败: {}", attempt + 1, e),
            }
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        Some(false)
    }

    #[test]
    fn roundtrip_on_supported_platforms() {
        let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cb = system_clipboard();
        let text = "y901 剪贴板测试 ABC 123 中文";
        match roundtrip_with_retry(cb.as_ref(), text) {
            None => eprintln!("[跳过] 本环境剪贴板不可用"),
            Some(true) => {}
            Some(false) => panic!(
                "3 次重试都失败：剪贴板可能被其他进程持续占用（测试本身未断定失败，但环境不可信）"
            ),
        }
    }

    #[test]
    fn get_text_on_empty_clipboard_is_ok_or_err_but_never_panics() {
        let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cb = system_clipboard();
        let _ = cb.get_text();
    }

    #[cfg(windows)]
    #[test]
    fn clipboard_global_guard_disarm_preserves_buffer_for_ownership_transfer() {
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };

        let raw = unsafe { GlobalAlloc(GMEM_MOVEABLE, 16) };
        assert!(!raw.is_null(), "GlobalAlloc must succeed for test buffer");
        let mut buffer = super::win::GlobalClipboardBuffer::new(raw);
        unsafe {
            let ptr = GlobalLock(buffer.handle()) as *mut u8;
            assert!(!ptr.is_null(), "GlobalLock must succeed");
            *ptr = 0x5A;
            GlobalUnlock(buffer.handle());
        }
        let handle = buffer.handle();
        buffer.disarm();
        drop(buffer);
        unsafe {
            let ptr = GlobalLock(handle) as *const u8;
            assert!(!ptr.is_null(), "disarmed buffer must remain valid");
            assert_eq!(*ptr, 0x5A);
            GlobalUnlock(handle);
            assert!(
                GlobalFree(handle).is_null(),
                "test cleanup must release the buffer"
            );
        }
    }
}
