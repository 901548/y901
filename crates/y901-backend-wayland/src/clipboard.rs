//! Wayland 剪贴板 selection 状态机与拖放纯函数。
//!
//! # 为什么需要进程内路由
//!
//! Wayland 的 selection 绑定在获得键盘焦点的客户端连接上：
//!
//! - 新 selection 只会发送给当前获得键盘焦点的客户端；
//! - `wl_data_device.set_selection` 必须携带该客户端最近收到的输入 serial；
//! - 本后端的每个窗口拥有独立连接，因此不能由一个无窗口的后台连接伪造
//!   serial 或读取 selection。
//!
//! [`ClipboardHub`] 在进程内登记所有 `wl_data_device` 窗口，把同步的
//! `y901_shell::clipboard::Clipboard` 调用路由到当前获得键盘焦点的窗口。
//! 窗口事件循环负责真正发送 `wl_data_device.set_selection`、应答
//! `wl_data_source.send` 与发起 `wl_data_offer.receive`。
//!
//! # 边界
//!
//! - 只支持 UTF-8 文本 selection，不处理图像、富文本或 `PRIMARY`；
//! - 写入在窗口下一次事件循环推进时提交给 compositor，接口返回时本地缓存
//!   已立即可读；
//! - 读取由后台线程从 pipe 读取，单次上限 [`MAX_CLIPBOARD_BYTES`]；
//! - 没有键盘焦点窗口时 fail closed，不伪造 serial，也不回退到 XWayland。

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use y901_runtime::Waker;

/// 写入 selection 时向接收方声明的 MIME 类型，按通用性从高到低排列。
pub(crate) const CLIPBOARD_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// 单次剪贴板读写的字节上限（16 MiB）。
pub(crate) const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;

/// 等待异步 selection 读取完成的默认上限。
const REMOTE_READ_TIMEOUT: Duration = Duration::from_millis(500);

/// 后台 pipe 读取的总时限，避免异常提供方不关闭写端导致线程长期阻塞。
const REMOTE_PIPE_TIMEOUT: Duration = Duration::from_secs(5);

/// 窗口事件循环需要向 compositor 发起的一次 `wl_data_offer.receive`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FetchRequest {
    pub(crate) generation: u64,
    pub(crate) mime: String,
}

/// 待窗口事件循环应用的 `wl_data_device.set_selection` 命令。
#[derive(Clone, Debug)]
pub(crate) struct PendingSet {
    pub(crate) text: Arc<str>,
    pub(crate) serial: u32,
    pub(crate) generation: u64,
}

#[derive(Debug)]
struct OwnedText {
    generation: u64,
    text: Arc<str>,
}

#[derive(Debug)]
enum RemoteState {
    Unknown,
    Empty,
    Unsupported,
    PendingOffer {
        generation: u64,
        mime: Option<String>,
    },
    Loading {
        generation: u64,
    },
    Ready {
        text: String,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug)]
struct BridgeInner {
    focused: bool,
    last_serial: Option<u32>,
    next_generation: u64,
    owned: Option<OwnedText>,
    pending_set: Option<PendingSet>,
    remote: RemoteState,
    selection_seen: bool,
}

/// 进程内全部 Wayland 窗口共享的剪贴板路由表。
pub(crate) struct ClipboardHub {
    inner: Mutex<HubInner>,
}

#[derive(Default)]
struct HubInner {
    next_id: u64,
    windows: HashMap<u64, Weak<ClipboardBridge>>,
    active: Option<u64>,
}

/// 单个 Wayland 窗口的剪贴板桥。
///
/// 窗口线程通过它取出待提交的 `set_selection` 命令、报告 selection 事件并
/// 完成异步读取；应用线程通过 [`ClipboardHub`] 读取当前焦点窗口的状态。
pub(crate) struct ClipboardBridge {
    id: u64,
    hub: Weak<ClipboardHub>,
    waker: Arc<dyn Waker>,
    inner: Mutex<BridgeInner>,
    ready: Condvar,
}

impl ClipboardHub {
    /// 创建独立的路由表（生产使用进程级单例，测试可构造隔离实例）。
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(HubInner::default()),
        })
    }

    /// 登记一个拥有 `wl_data_device` 的窗口。
    pub(crate) fn register(self: &Arc<Self>, waker: Arc<dyn Waker>) -> Arc<ClipboardBridge> {
        let bridge = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.next_id = inner.next_id.wrapping_add(1).max(1);
            let id = inner.next_id;
            let bridge = Arc::new(ClipboardBridge {
                id,
                hub: Arc::downgrade(self),
                waker,
                inner: Mutex::new(BridgeInner {
                    focused: false,
                    last_serial: None,
                    next_generation: 0,
                    owned: None,
                    pending_set: None,
                    remote: RemoteState::Unknown,
                    selection_seen: false,
                }),
                ready: Condvar::new(),
            });
            inner.windows.insert(id, Arc::downgrade(&bridge));
            bridge
        };
        bridge
    }

    fn unregister(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.windows.remove(&id);
        if inner.active == Some(id) {
            inner.active = None;
        }
    }

    fn mark_focused(&self, id: u64, focused: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if focused {
            inner.active = Some(id);
        } else if inner.active == Some(id) {
            inner.active = None;
        }
    }

    fn active_bridge(&self) -> Option<Arc<ClipboardBridge>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let id = inner.active?;
        let bridge = inner.windows.get(&id).and_then(Weak::upgrade);
        if bridge.is_none() {
            inner.windows.remove(&id);
            inner.active = None;
        }
        bridge
    }

    /// 读取当前焦点窗口对应的 selection 文本。
    pub(crate) fn get_text(&self) -> Result<String, String> {
        let bridge = self
            .active_bridge()
            .ok_or_else(|| "Wayland 剪贴板不可用：没有获得键盘焦点的 Wayland 窗口".to_string())?;
        bridge.read_text(REMOTE_READ_TIMEOUT)
    }

    /// 将文本写入当前焦点窗口对应的 selection。
    pub(crate) fn set_text(&self, text: &str) -> Result<(), String> {
        if text.len() > MAX_CLIPBOARD_BYTES {
            return Err(format!(
                "Wayland 剪贴板文本过大：{} 字节（上限 {}）",
                text.len(),
                MAX_CLIPBOARD_BYTES
            ));
        }
        let bridge = self
            .active_bridge()
            .ok_or_else(|| "Wayland 剪贴板不可用：没有获得键盘焦点的 Wayland 窗口".to_string())?;
        bridge.enqueue_set(text)
    }
}

fn next_generation(inner: &mut BridgeInner) -> u64 {
    inner.next_generation = inner.next_generation.wrapping_add(1);
    if inner.next_generation == 0 {
        inner.next_generation = 1;
    }
    inner.next_generation
}

impl ClipboardBridge {
    /// 更新键盘焦点。
    ///
    /// 失焦时清除远端 selection 缓存，这是 Wayland 协议对 `wl_data_offer`
    /// 有效期的要求；本窗口自己拥有的 data source 不随失焦销毁，因为进程
    /// 仍可能是系统 selection 的所有者，必须继续应答其他客户端的读取。
    pub(crate) fn set_focused(&self, focused: bool) {
        if focused {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.focused = true;
            drop(inner);
            if let Some(hub) = self.hub.upgrade() {
                hub.mark_focused(self.id, true);
            }
        } else {
            if let Some(hub) = self.hub.upgrade() {
                hub.mark_focused(self.id, false);
            }
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.focused = false;
            inner.last_serial = None;
            // 尚未提交给 compositor 的写入依赖失焦前的输入 serial，必须丢弃；
            // 已经创建 wl_data_source 的写入则要继续保留，因为进程仍是 selection
            // 所有者，必须继续应答其他客户端。
            if let Some(pending) = inner.pending_set.take() {
                if inner
                    .owned
                    .as_ref()
                    .is_some_and(|owned| owned.generation == pending.generation)
                {
                    inner.owned = None;
                }
            }
            next_generation(&mut inner);
            inner.remote = RemoteState::Unknown;
            inner.selection_seen = false;
            self.ready.notify_all();
        }
    }

    /// 记录本连接最近收到的输入 serial。
    pub(crate) fn update_serial(&self, serial: u32) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.last_serial = Some(serial);
    }

    fn enqueue_set(&self, text: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.focused {
            return Err("Wayland 剪贴板不可写：当前窗口没有键盘焦点".to_string());
        }
        let Some(serial) = inner.last_serial else {
            return Err("Wayland 剪贴板不可写：尚未收到可用的输入 serial".to_string());
        };
        let generation = next_generation(&mut inner);
        let text: Arc<str> = Arc::from(text);
        inner.owned = Some(OwnedText {
            generation,
            text: Arc::clone(&text),
        });
        inner.pending_set = Some(PendingSet {
            text,
            serial,
            generation,
        });
        // 旧 selection 的异步读取可能仍在进行；bump generation 并回到未知态，
        // 避免它在新 selection 生效后覆盖本地刚写入的内容。
        inner.remote = RemoteState::Unknown;
        inner.selection_seen = true;
        self.ready.notify_all();
        drop(inner);
        self.waker.wake();
        Ok(())
    }

    /// 取走窗口下一步需要提交给 compositor 的写入命令。
    pub(crate) fn take_pending_set(&self) -> Option<PendingSet> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.pending_set.take()
    }

    /// 窗口无法提交写入命令时撤销乐观缓存，避免后续读取返回未生效内容。
    pub(crate) fn fail_set(&self, generation: u64, message: String) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner
            .owned
            .as_ref()
            .is_some_and(|owned| owned.generation == generation)
        {
            inner.owned = None;
            inner.remote = RemoteState::Failed { message };
            self.ready.notify_all();
        }
    }

    /// 收到新的 selection MIME 列表。
    ///
    /// 若本窗口仍持有乐观写入缓存，先只记录 `PendingOffer`，不立即调用
    /// `receive`：compositor 可能把本窗口自己的 selection 回显回来，此时读取
    /// 会等待本窗口自己的 `wl_data_source.send`，在 UI 线程同步读取时可能
    /// 造成自锁。等本窗口 data source 收到 `cancelled` 后再读取，外部 selection
    /// 必然伴随该事件。
    pub(crate) fn on_selection(&self, mimes: &[String]) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.selection_seen = true;
        let generation = next_generation(&mut inner);
        let mime = preferred_text_mime(mimes);
        inner.remote = if inner.owned.is_some() || mime.is_some() {
            RemoteState::PendingOffer { generation, mime }
        } else {
            RemoteState::Unsupported
        };
        self.ready.notify_all();
    }

    /// 收到 `wl_data_device.selection(null)`。
    pub(crate) fn on_selection_cleared(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.selection_seen = true;
        inner.owned = None;
        next_generation(&mut inner);
        inner.remote = RemoteState::Empty;
        self.ready.notify_all();
    }

    /// 本窗口创建的数据源被 compositor 取消（被替换或 selection 被清空）。
    pub(crate) fn on_owned_cancelled(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner
            .owned
            .as_ref()
            .is_some_and(|owned| owned.generation == generation)
        {
            inner.owned = None;
            self.ready.notify_all();
        }
    }

    /// 若当前待处理 selection 包含可读文本，则转入 `Loading` 并返回请求。
    pub(crate) fn request_fetch(&self) -> Option<FetchRequest> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.owned.is_some() {
            return None;
        }
        let (generation, mime) = match &inner.remote {
            RemoteState::PendingOffer { generation, mime } => (*generation, mime.clone()),
            _ => return None,
        };
        match mime {
            Some(mime) => {
                inner.remote = RemoteState::Loading { generation };
                self.ready.notify_all();
                Some(FetchRequest { generation, mime })
            }
            None => {
                inner.remote = RemoteState::Unsupported;
                self.ready.notify_all();
                None
            }
        }
    }

    /// 后台 pipe 读取完成；过期 generation 的结果会被丢弃。
    pub(crate) fn finish_remote_read(&self, generation: u64, result: Result<String, String>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            inner.remote,
            RemoteState::Loading { generation: current } if current == generation
        ) {
            inner.remote = match result {
                Ok(text) => RemoteState::Ready { text },
                Err(message) => RemoteState::Failed { message },
            };
            self.ready.notify_all();
        }
    }

    fn read_text(&self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if !inner.focused {
                return Err("Wayland 剪贴板不可用：当前窗口没有键盘焦点".to_string());
            }
            if let Some(owned) = &inner.owned {
                return Ok(owned.text.to_string());
            }
            match &inner.remote {
                RemoteState::Ready { text } => return Ok(text.clone()),
                RemoteState::Failed { message } => return Err(message.clone()),
                RemoteState::Unsupported => {
                    return Err("Wayland 剪贴板提供方不提供 UTF-8 文本".to_string());
                }
                RemoteState::Empty => return Ok(String::new()),
                RemoteState::Unknown => {
                    return Err(if inner.selection_seen {
                        "Wayland 剪贴板 selection 仍在同步".to_string()
                    } else {
                        "Wayland 剪贴板尚未同步 selection".to_string()
                    });
                }
                RemoteState::Loading { .. } | RemoteState::PendingOffer { .. } => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err("读取 Wayland 剪贴板超时（提供方未响应）".to_string());
                    }
                    let (guard, _) = self
                        .ready
                        .wait_timeout(inner, deadline.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner());
                    inner = guard;
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn test_has_serial(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_serial
            .is_some()
    }

    #[cfg(test)]
    pub(crate) fn test_remote_ready_text(&self) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &inner.remote {
            RemoteState::Ready { text } => Some(text.clone()),
            _ => None,
        }
    }
}

impl Drop for ClipboardBridge {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.unregister(self.id);
        }
    }
}

static GLOBAL_HUB: OnceLock<Arc<ClipboardHub>> = OnceLock::new();

/// 进程级 Wayland 剪贴板路由表。
pub(crate) fn global_hub() -> &'static Arc<ClipboardHub> {
    GLOBAL_HUB.get_or_init(ClipboardHub::new)
}

/// 读取当前焦点 Wayland 窗口的 selection 文本。
pub(crate) fn get_text_global() -> Result<String, String> {
    global_hub().get_text()
}

/// 写入当前焦点 Wayland 窗口的 selection。
pub(crate) fn set_text_global(text: &str) -> Result<(), String> {
    global_hub().set_text(text)
}

/// 从 selection MIME 列表中选择最合适的 UTF-8 文本类型。
pub(crate) fn preferred_text_mime(mimes: &[String]) -> Option<String> {
    let mut best: Option<(u8, &str)> = None;
    for mime in mimes {
        let normalized = mime.trim().to_ascii_lowercase();
        let base = normalized.split(';').next().unwrap_or("").trim();
        let priority = if base == "text/plain" && declares_utf8_charset(&normalized) {
            0
        } else if base == "text/plain" && !normalized.contains("charset=") {
            1
        } else if normalized == "utf8_string" {
            2
        } else {
            continue;
        };
        if best.is_none_or(|(current, _)| priority < current) {
            best = Some((priority, mime.as_str()));
        }
    }
    best.map(|(_, mime)| mime.to_string())
}

fn declares_utf8_charset(normalized: &str) -> bool {
    normalized.split(';').skip(1).any(|part| {
        part.trim()
            .strip_prefix("charset=")
            .is_some_and(|value| value.trim().trim_matches('"').eq_ignore_ascii_case("utf-8"))
    })
}

/// 在后台线程把 selection 文本写入 pipe 并关闭写端。
pub(crate) fn write_pipe_async(fd: OwnedFd, text: Arc<str>) {
    let result = std::thread::Builder::new()
        .name("y901-wayland-clipboard-write".to_string())
        .spawn(move || {
            use std::io::Write;
            let mut file = std::fs::File::from(fd);
            let _ = file.write_all(text.as_bytes());
        });
    if let Err(error) = result {
        eprintln!("[y901] Wayland 剪贴板发送线程启动失败：{error}");
    }
}

/// 在后台线程读取 selection pipe，并回填到对应窗口桥。
pub(crate) fn spawn_remote_read(fd: OwnedFd, bridge: Arc<ClipboardBridge>, generation: u64) {
    let bridge_for_task = Arc::clone(&bridge);
    let result = std::thread::Builder::new()
        .name("y901-wayland-clipboard-read".to_string())
        .spawn(move || {
            let result = read_utf8_pipe(fd, MAX_CLIPBOARD_BYTES);
            bridge_for_task.finish_remote_read(generation, result);
        });
    if let Err(error) = result {
        // 线程未启动时 fd 已在闭包内被丢弃；按失败回填，避免读取端永久等待。
        bridge.finish_remote_read(
            generation,
            Err(format!("Wayland 剪贴板读取线程启动失败：{error}")),
        );
    }
}

/// 有界读取 pipe 并验证 UTF-8。
pub(crate) fn read_utf8_pipe(fd: OwnedFd, limit: usize) -> Result<String, String> {
    read_utf8_pipe_with_timeout(fd, limit, REMOTE_PIPE_TIMEOUT)
}

fn read_utf8_pipe_with_timeout(
    fd: OwnedFd,
    limit: usize,
    timeout: Duration,
) -> Result<String, String> {
    let mut file = std::fs::File::from(fd);
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8192];
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("读取 Wayland 剪贴板 pipe 超时".to_string());
        }
        let mut poll_fd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("轮询 Wayland 剪贴板 pipe 失败：{error}"));
        }
        if ready == 0 {
            return Err("读取 Wayland 剪贴板 pipe 超时".to_string());
        }
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if bytes.len().saturating_add(n) > limit {
                    return Err(format!("Wayland 剪贴板内容超过 {limit} 字节上限"));
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("读取 Wayland 剪贴板 pipe 失败：{error}")),
        }
    }
    String::from_utf8(bytes).map_err(|_| "Wayland 剪贴板内容不是有效 UTF-8".to_string())
}

/// 把 `text/uri-list`（RFC 2483）解析成本地路径。
///
/// 规则：
/// - 忽略空行与 `#` 注释行；
/// - 只接受 `file://` URI；
/// - 支持 `file:///path` 与 `file://localhost/path`；
/// - 百分号转义按 UTF-8 解码；
/// - 不读取文件系统，也不验证路径是否存在。
pub(crate) fn uri_list_to_paths(bytes: &[u8]) -> Vec<PathBuf> {
    let text = String::from_utf8_lossy(bytes);
    let mut paths = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(path) = file_uri_to_path(line) {
            paths.push(path);
        }
    }
    paths
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // file:///path 的 host 为空；file://localhost/path 允许 localhost。
    let path = if let Some(path) = rest.strip_prefix('/') {
        format!("/{path}")
    } else if let Some(path) = rest.strip_prefix("localhost/") {
        format!("/{path}")
    } else {
        return None;
    };
    let decoded = percent_decode(&path)?;
    if decoded.is_empty() || !decoded.starts_with('/') {
        return None;
    }
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hi = hex(bytes.get(index + 1).copied()?)?;
            let lo = hex(bytes.get(index + 2).copied()?)?;
            out.push((hi << 4) | lo);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::FromRawFd;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct TestWaker {
        wake_count: AtomicUsize,
    }

    impl Waker for TestWaker {
        fn wake(&self) {
            self.wake_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl TestWaker {
        fn count(&self) -> usize {
            self.wake_count.load(Ordering::SeqCst)
        }
    }

    fn raw_pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0i32; 2];
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        assert_eq!(rc, 0, "pipe2 失败：{}", std::io::Error::last_os_error());
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        (read, write)
    }

    fn pipe_with_bytes(bytes: &[u8]) -> OwnedFd {
        let (read, write) = raw_pipe();
        let data = bytes.to_vec();
        std::thread::spawn(move || {
            use std::io::Write;
            let mut file = std::fs::File::from(write);
            let _ = file.write_all(&data);
        });
        read
    }

    fn text_mimes() -> Vec<String> {
        vec![
            "image/png".to_string(),
            "text/plain;charset=UTF-8".to_string(),
            "UTF8_STRING".to_string(),
        ]
    }

    #[test]
    fn parses_absolute_file_uris_and_skips_comments() {
        let paths = uri_list_to_paths(
            b"# comment\r\nfile:///tmp/a.txt\r\n\r\nfile://localhost/tmp/b%20c.txt\r\n",
        );
        assert_eq!(
            paths,
            vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b c.txt")]
        );
    }

    #[test]
    fn ignores_non_file_schemes_and_bad_escapes() {
        assert!(uri_list_to_paths(b"https://example.com/a\r\n").is_empty());
        assert!(uri_list_to_paths(b"file:///tmp/%zz\r\n").is_empty());
        assert!(uri_list_to_paths(b"file://remote/tmp/a\r\n").is_empty());
    }

    #[test]
    fn decodes_utf8_percent_escapes() {
        let paths = uri_list_to_paths("file:///tmp/%E4%B8%AD%E6%96%87.txt".as_bytes());
        assert_eq!(paths, vec![PathBuf::from("/tmp/中文.txt")]);
    }

    #[test]
    fn preferred_text_mime_prioritizes_utf8_charset_and_handles_case() {
        assert_eq!(
            preferred_text_mime(&text_mimes()).as_deref(),
            Some("text/plain;charset=UTF-8")
        );
        assert_eq!(
            preferred_text_mime(&[
                "text/plain;charset=iso-8859-1".to_string(),
                "UTF8_STRING".to_string(),
            ])
            .as_deref(),
            Some("UTF8_STRING"),
            "非 UTF-8 charset 不得越过 UTF8_STRING"
        );
        assert_eq!(
            preferred_text_mime(&["text/plain".to_string()]).as_deref(),
            Some("text/plain")
        );
        assert_eq!(preferred_text_mime(&["image/png".to_string()]), None);
        assert_eq!(preferred_text_mime(&[]), None);
    }

    #[test]
    fn hub_requires_focused_window_and_input_serial() {
        let hub = ClipboardHub::new();
        let waker = Arc::new(TestWaker::default());
        let bridge = hub.register(waker.clone());

        assert!(hub.get_text().is_err(), "未登记焦点窗口时必须 fail closed");
        assert!(hub.set_text("x").is_err());

        bridge.set_focused(true);
        assert!(hub.get_text().is_err(), "没有 selection 时应明确报错");
        assert!(
            hub.set_text("x").is_err(),
            "没有输入 serial 时不得伪造 set_selection"
        );

        bridge.update_serial(7);
        assert_eq!(hub.set_text("你好"), Ok(()));
        let pending = bridge.take_pending_set().expect("必须排队写入命令");
        assert_eq!(&*pending.text, "你好");
        assert_eq!(pending.serial, 7);
        assert_eq!(waker.count(), 1, "写入后必须唤醒窗口事件循环");
    }

    #[test]
    fn hub_routes_to_latest_focus_and_ignores_stale_leave() {
        let hub = ClipboardHub::new();
        let first = hub.register(Arc::new(TestWaker::default()));
        let second = hub.register(Arc::new(TestWaker::default()));

        first.update_serial(11);
        first.set_focused(true);
        assert_eq!(hub.set_text("first"), Ok(()));
        assert_eq!(
            first.take_pending_set().map(|set| set.text.to_string()),
            Some("first".to_string())
        );

        second.update_serial(22);
        second.set_focused(true);
        first.set_focused(false);
        assert_eq!(hub.set_text("second"), Ok(()));
        assert!(
            first.take_pending_set().is_none(),
            "旧窗口迟到的 leave 不得把焦点从新窗口抢走"
        );
        let pending = second.take_pending_set().expect("应路由到第二个窗口");
        assert_eq!(&*pending.text, "second");
        assert_eq!(pending.serial, 22);
    }

    #[test]
    fn remote_selection_roundtrips_and_drops_stale_generations() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);

        bridge.on_selection(&text_mimes());
        let first = bridge.request_fetch().expect("应发起 UTF-8 文本读取");
        assert_eq!(first.mime, "text/plain;charset=UTF-8");

        bridge.on_selection(&["text/plain".to_string()]);
        let second = bridge.request_fetch().expect("新 selection 应重新读取");
        assert_ne!(first.generation, second.generation);

        bridge.finish_remote_read(first.generation, Ok("旧内容".to_string()));
        bridge.finish_remote_read(second.generation, Err("提供方拒绝读取".to_string()));
        assert_eq!(hub.get_text(), Err("提供方拒绝读取".to_string()));

        bridge.on_selection(&text_mimes());
        let third = bridge.request_fetch().expect("第三次读取");
        bridge.finish_remote_read(first.generation, Ok("过期".to_string()));
        assert!(bridge.test_remote_ready_text().is_none());
        bridge.finish_remote_read(third.generation, Ok("新内容".to_string()));
        assert_eq!(hub.get_text(), Ok("新内容".to_string()));

        bridge.finish_remote_read(third.generation, Ok("迟到".to_string()));
        assert_eq!(
            hub.get_text(),
            Ok("新内容".to_string()),
            "已完成后的迟到回调不得覆盖结果"
        );
    }

    #[test]
    fn selection_before_focus_is_preserved_when_focus_arrives() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));

        bridge.on_selection(&text_mimes());
        let request = bridge.request_fetch().expect("selection 事件即可发起读取");
        bridge.finish_remote_read(request.generation, Ok("已预取".to_string()));
        assert!(hub.get_text().is_err(), "焦点尚未到达时不得读取");

        bridge.set_focused(true);
        assert_eq!(bridge.test_remote_ready_text().as_deref(), Some("已预取"));
        assert_eq!(hub.get_text(), Ok("已预取".to_string()));
    }

    #[test]
    fn owned_selection_defers_fetch_until_source_is_cancelled() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);
        bridge.update_serial(31);
        assert_eq!(hub.set_text("本地复制"), Ok(()));
        let set = bridge.take_pending_set().expect("写入命令");

        bridge.on_selection(&text_mimes());
        assert!(
            bridge.request_fetch().is_none(),
            "本窗口仍持有 selection 时不得读取自身回显"
        );
        assert_eq!(hub.get_text(), Ok("本地复制".to_string()));

        bridge.on_owned_cancelled(set.generation);
        let request = bridge.request_fetch().expect("取消后应读取外部 selection");
        bridge.finish_remote_read(request.generation, Ok("外部内容".to_string()));
        assert_eq!(hub.get_text(), Ok("外部内容".to_string()));
    }

    #[test]
    fn stale_owned_cancel_does_not_drop_newer_local_copy() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);
        bridge.update_serial(41);

        assert_eq!(hub.set_text("第一次"), Ok(()));
        let first = bridge.take_pending_set().expect("第一次写入");
        assert_eq!(hub.set_text("第二次"), Ok(()));
        let second = bridge.take_pending_set().expect("第二次写入");
        assert!(first.generation < second.generation);

        bridge.on_owned_cancelled(first.generation);
        assert_eq!(hub.get_text(), Ok("第二次".to_string()));
        bridge.on_owned_cancelled(second.generation);
        assert!(hub.get_text().is_err(), "最新 source 取消后不能返回旧缓存");
    }

    #[test]
    fn focus_loss_discards_unsubmitted_write_but_keeps_active_source() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);
        bridge.update_serial(71);

        assert_eq!(hub.set_text("尚未提交"), Ok(()));
        bridge.set_focused(false);
        assert!(
            bridge.take_pending_set().is_none(),
            "失焦后不得用旧 serial 提交 set_selection"
        );
        bridge.set_focused(true);
        assert!(
            hub.get_text().is_err(),
            "未提交的乐观缓存不能在重新聚焦后复活"
        );

        bridge.update_serial(72);
        assert_eq!(hub.set_text("已经提交"), Ok(()));
        let committed = bridge.take_pending_set().expect("应取出写入命令");
        bridge.set_focused(false);
        bridge.set_focused(true);
        assert_eq!(
            hub.get_text(),
            Ok("已经提交".to_string()),
            "已创建 data source 的 selection 在失焦后仍归本进程所有"
        );
        bridge.on_owned_cancelled(committed.generation);
        assert!(hub.get_text().is_err());
    }

    #[test]
    fn selection_clear_and_focus_loss_invalidate_cached_remote_text() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);

        bridge.on_selection(&text_mimes());
        let request = bridge.request_fetch().expect("读取请求");
        bridge.finish_remote_read(request.generation, Ok("缓存文本".to_string()));
        assert_eq!(hub.get_text(), Ok("缓存文本".to_string()));

        bridge.set_focused(false);
        assert!(hub.get_text().is_err(), "失焦后 selection offer 已失效");
        bridge.set_focused(true);
        assert!(
            hub.get_text().is_err(),
            "重新获得焦点后必须等待新的 selection 事件"
        );

        bridge.on_selection_cleared();
        assert_eq!(hub.get_text(), Ok(String::new()));
    }

    #[test]
    fn unsupported_selection_reports_error_without_fetch() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);

        bridge.on_selection(&["image/png".to_string()]);
        assert!(bridge.request_fetch().is_none());
        let error = hub.get_text().expect_err("非文本 selection 必须明确失败");
        assert!(error.contains("UTF-8"), "{error}");
    }

    #[test]
    fn loading_read_wakes_when_background_result_arrives() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);
        bridge.on_selection(&text_mimes());
        let request = bridge.request_fetch().expect("读取请求");

        let waiting_hub = Arc::clone(&hub);
        let reader = std::thread::spawn(move || waiting_hub.get_text());
        std::thread::sleep(Duration::from_millis(20));
        bridge.finish_remote_read(request.generation, Ok("异步完成".to_string()));
        assert_eq!(
            reader.join().expect("读取线程不得 panic"),
            Ok("异步完成".to_string())
        );
    }

    #[test]
    fn loading_read_has_bounded_timeout() {
        let hub = ClipboardHub::new();
        let bridge = hub.register(Arc::new(TestWaker::default()));
        bridge.set_focused(true);
        bridge.on_selection(&text_mimes());
        let _request = bridge.request_fetch().expect("读取请求");

        let error = bridge
            .read_text(Duration::from_millis(10))
            .expect_err("无人应答时必须超时");
        assert!(error.contains("超时"), "{error}");
        drop(hub);
    }

    #[test]
    fn pending_set_collapses_to_latest_copy_before_window_drains() {
        let hub = ClipboardHub::new();
        let waker = Arc::new(TestWaker::default());
        let bridge = hub.register(waker.clone());
        bridge.set_focused(true);
        bridge.update_serial(51);

        assert_eq!(hub.set_text("旧"), Ok(()));
        assert_eq!(hub.set_text("新"), Ok(()));
        assert_eq!(waker.count(), 2);
        let pending = bridge.take_pending_set().expect("只保留最新一条");
        assert_eq!(&*pending.text, "新");
        assert!(bridge.take_pending_set().is_none());
    }

    #[test]
    fn oversized_set_text_is_rejected() {
        let hub = ClipboardHub::new();
        let waker = Arc::new(TestWaker::default());
        let bridge = hub.register(waker.clone());
        bridge.set_focused(true);
        bridge.update_serial(61);

        let oversized = "x".repeat(MAX_CLIPBOARD_BYTES + 1);
        let error = hub.set_text(&oversized).expect_err("必须拒绝超大文本");
        assert!(error.contains("过大"), "{error}");
        assert_eq!(waker.count(), 0);
        assert!(bridge.take_pending_set().is_none());
    }

    #[test]
    fn read_pipe_validates_utf8_and_size_limit() {
        assert_eq!(
            read_utf8_pipe(pipe_with_bytes("中文".as_bytes()), 64),
            Ok("中文".to_string())
        );
        let invalid =
            read_utf8_pipe(pipe_with_bytes(&[0xff, 0xfe]), 64).expect_err("非法 UTF-8 必须被拒绝");
        assert!(invalid.contains("UTF-8"), "{invalid}");
        let oversized =
            read_utf8_pipe(pipe_with_bytes(b"123456789"), 8).expect_err("超过上限必须被拒绝");
        assert!(oversized.contains("上限"), "{oversized}");
    }

    #[test]
    fn read_pipe_times_out_when_provider_never_closes_write_end() {
        let (read_fd, _write_fd) = raw_pipe();
        let error = read_utf8_pipe_with_timeout(read_fd, 64, Duration::from_millis(20))
            .expect_err("写端不关闭时必须超时");
        assert!(error.contains("超时"), "{error}");
    }
}
