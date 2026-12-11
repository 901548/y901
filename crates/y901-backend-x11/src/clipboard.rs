//! X11 剪贴板（Selections 协议）—— **独立线程 + 自己的连接 + 隐藏窗口**。
//!
//! ## 为什么必须独立线程
//!
//! X11 剪贴板不是"读写共享内存"，而是**事件驱动的协议**：
//! 拥有 selection 的窗口必须在**它自己的事件循环里**实时应答 `SelectionRequest`。
//! 而业务代码会在任意时刻调 `get_text` / `set_text`。
//! 把它嵌进主循环会污染 runtime 契约（还会让"粘贴"延迟一帧）。
//!
//! 所以：专用线程拿一个**独立的 X 连接**，建一个 1×1 隐藏窗口当 owner，
//! 主线程通过 channel 与它通信。这是 alacritty / wezterm 的标准做法。
//!
//! ## 支持两个 selection
//!
//! - `CLIPBOARD`：Ctrl+C / Ctrl+V 的那个（跨应用复制粘贴）
//! - `PRIMARY`：选中即复制（Linux 惯例，中键粘贴用它）

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::conn::Connection;

/// 所有剪贴板操作（含等待 SelectionNotify 与上层等待 worker 回执）共用同一上限。
const CLIPBOARD_OPERATION_TIMEOUT: Duration = Duration::from_millis(500);
/// 等待 SelectionNotify 时每片最多阻塞这么久，保证能及时观察 Quit/新命令。
const FETCH_POLL_SLICE_MS: u32 = 10;
/// 独立 requestor 窗口的 XID 偏移；owner 窗口使用 0x30。
const REQUEST_WINDOW_OFFSET: u32 = 0x40;

/// 两个 selection 的标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// 常规剪贴板
    Clipboard,
    /// 选中即复制
    Primary,
}

/// 向剪贴板线程发的命令。
enum Cmd {
    /// 设置文本并抢占 selection（reply = 是否成功）
    Set {
        /// 哪个 selection
        which: Selection,
        /// 要写入的文本
        text: String,
        /// 调用方建立的统一 deadline；排队过久时不得再改写剪贴板。
        deadline: Instant,
        /// 回执通道
        reply: Sender<Result<(), String>>,
    },
    /// 读取文本
    Get {
        /// 哪个 selection
        which: Selection,
        /// 回执通道
        reply: Sender<Result<String, String>>,
        /// 调用方建立的统一 deadline；worker 绝不能比它等得更久。
        deadline: Instant,
    },
    /// 让线程退出（关窗口、关连接）
    Quit,
}

/// X11 剪贴板句柄：对外只暴露 `get_text` / `set_text`。
pub struct X11Clipboard {
    tx: Sender<Cmd>,
    /// worker 线程句柄。Drop 明确 detach：UI 线程不能等待可能卡在
    /// SelectionNotify/D-Bus 的 I/O；worker 仍持有自己的 X 连接，收到 Quit
    /// 后负责释放连接。
    worker: Option<JoinHandle<()>>,
}

impl X11Clipboard {
    /// 启动剪贴板线程。
    ///
    /// 输入：`display`（如 `":99"`）。
    /// 失败：`Err` 当连接不上（这时剪贴板不可用，但不影响 UI）。
    pub fn start(display: &str) -> Result<Self, String> {
        // 先在主线程完成连接与建窗，这样失败能当场告诉调用方
        let mut conn = Connection::connect(display)?;
        let info = conn.info().clone();
        let wid = info.resource_id_base | 0x30;
        let request_wid = info.resource_id_base | REQUEST_WINDOW_OFFSET;

        // 1x1 隐藏窗口（不 Map）：只用来持有 selection 与存放属性
        send_hidden_window_create(&mut conn, wid, info.root)?;
        // 读取请求使用独立 requestor 窗口；超时后可以销毁它，迟到
        // SelectionNotify 因 requestor 不匹配而不会再污染下一次粘贴。
        send_hidden_window_create(&mut conn, request_wid, info.root)?;
        conn.flush()?;
        let errs = conn.sync()?;
        if !errs.is_empty() {
            return Err(format!("剪贴板隐藏窗口创建失败：{errs:?}"));
        }

        let (tx, rx) = channel();
        let handle = std::thread::Builder::new()
            .name("y901-clipboard".to_string())
            .spawn(move || {
                clipboard_thread(
                    conn,
                    wid,
                    request_wid,
                    info.root,
                    info.resource_id_base,
                    info.resource_id_mask,
                    rx,
                )
            })
            .map_err(|e| format!("剪贴板线程启动失败：{e}"))?;
        Ok(Self {
            tx,
            worker: Some(handle),
        })
    }

    /// 读取（`None` = 线程已退出）。
    pub fn get(&self, which: Selection) -> Result<String, String> {
        let (tx, rx) = channel();
        let deadline = Instant::now() + CLIPBOARD_OPERATION_TIMEOUT;
        self.tx
            .send(Cmd::Get {
                which,
                reply: tx,
                deadline,
            })
            .map_err(|_| "剪贴板线程已退出".to_string())?;
        recv_until(rx, deadline, "读剪贴板超时（owner 未响应）")
    }

    /// 写入。
    pub fn set(&self, which: Selection, text: &str) -> Result<(), String> {
        let (tx, rx) = channel();
        let deadline = Instant::now() + CLIPBOARD_OPERATION_TIMEOUT;
        self.tx
            .send(Cmd::Set {
                which,
                text: text.to_string(),
                deadline,
                reply: tx,
            })
            .map_err(|_| "剪贴板线程已退出".to_string())?;
        recv_until(rx, deadline, "写剪贴板超时")
    }
}

impl Drop for X11Clipboard {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(worker) = self.worker.take() {
            // 明确 detach：Drop 可能运行在 UI 线程，不能因为 I/O 卡住而等待。
            // worker 持有唯一下层的 Connection；它看到 Quit 或请求被取消后会
            // 自行退出并关闭连接。
            drop(worker);
        }
    }
}

/// 在 deadline 内等待 worker 回执；get/set 共用同一个上限。
fn recv_until<T>(
    rx: Receiver<Result<T, String>>,
    deadline: Instant,
    timeout_msg: &str,
) -> Result<T, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(timeout_msg.to_string());
    }
    match rx.recv_timeout(remaining) {
        Ok(result) => result,
        Err(_) => Err(timeout_msg.to_string()),
    }
}

/// 发送隐藏 InputOnly 窗口的 CreateWindow；调用方负责 flush/sync。
fn send_hidden_window_create(conn: &mut Connection, wid: u32, root: u32) -> Result<(), String> {
    conn.send(&crate::encode::encode_create_window(
        &crate::encode::CreateWindowArgs {
            wid,
            parent: root,
            x: -10,
            y: -10,
            width: 1,
            height: 1,
            border_width: 0,
            class: crate::encode::WindowClass::InputOnly,
            visual: 0,
            values: &[(crate::encode::ValueMask::EventMask, 0x0)],
        },
    ))
}

/// 为下一次读取分配新的 requestor XID；旧窗口销毁后仍保留唯一的 requestor
/// 身份，使迟到的 SelectionNotify 无法被下一次请求误认。
fn next_request_window_id(base: u32, mask: u32, next_offset: &mut u32) -> u32 {
    let limit = (mask & !0x3f).max(REQUEST_WINDOW_OFFSET);
    let offset = *next_offset;
    *next_offset = if offset >= limit {
        REQUEST_WINDOW_OFFSET
    } else {
        offset + 1
    };
    base | (offset & mask)
}

/// 轮换 requestor 窗口。先建立新窗口，再销毁旧窗口；旧 SelectionNotify
/// 即使仍在 socket 队列里，也会因为 requestor 不匹配被 `fetch_text` 忽略。
fn rotate_request_window(
    conn: &mut Connection,
    root: u32,
    base: u32,
    mask: u32,
    old_wid: u32,
    next_offset: &mut u32,
) -> Result<u32, String> {
    let new_wid = next_request_window_id(base, mask, next_offset);
    send_hidden_window_create(conn, new_wid, root)?;
    // 只建立请求顺序，不同步等待服务器确认。失败粘贴后若在这里做
    // `sync()`，X server 或 selection owner 的异常会把 worker 卡住 5 秒，
    // 后续复制/粘贴和 Quit 都会被无谓地排队；新 requestor 的 XID 已经唯一，
    // 旧 SelectionNotify 即使迟到也不会再匹配下一次请求。
    if let Err(error) = conn.send(&crate::encode::encode_destroy_window(old_wid)) {
        eprintln!("[y901] 剪贴板旧 requestor 窗口销毁请求失败：{error}");
    }
    if let Err(error) = conn.flush() {
        return Err(format!("剪贴板 requestor 轮换 flush 失败：{error}"));
    }
    Ok(new_wid)
}

/// 把 fetch 期间到达的主线程命令取到 pending 队列。
///
/// 返回 `true` 表示当前 Selection 请求应立刻让路给新命令；`Quit` 也走这条
/// 路径，从而不必等完整个 owner 超时。
fn take_commands_during_fetch(rx: &Receiver<Cmd>, pending: &mut VecDeque<Cmd>) -> bool {
    let mut observed = false;
    loop {
        match rx.try_recv() {
            Ok(cmd) => {
                pending.push_back(cmd);
                observed = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                observed = true;
                break;
            }
        }
    }
    observed
}

/// 线程主体：自己的 X 连接，领导一个极小的事件循环。
fn clipboard_thread(
    mut conn: Connection,
    wid: u32,
    mut request_wid: u32,
    root: u32,
    base: u32,
    resource_mask: u32,
    rx: Receiver<Cmd>,
) {
    let Some(atoms) = Atoms::intern(&mut conn) else {
        return;
    };
    // 本地保存我们拥有的文本（哪个 selection 归我，就存哪个）
    let mut owned_clip: Option<String> = None;
    let mut owned_prim: Option<String> = None;
    let mut pending = VecDeque::new();
    let mut next_request_offset = REQUEST_WINDOW_OFFSET + 1;

    loop {
        // 先处理命令（不阻塞）。fetch_text 让路时也会把新命令放入 pending，
        // 因此一次失败的粘贴不能挡住后续复制/粘贴。
        loop {
            match rx.try_recv() {
                Ok(cmd) => pending.push_back(cmd),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            }
        }
        if let Some(cmd) = pending.pop_front() {
            match cmd {
                Cmd::Quit => return,
                Cmd::Set {
                    which,
                    text,
                    deadline,
                    reply,
                } => {
                    if Instant::now() >= deadline {
                        let _ = reply.send(Err("写剪贴板超时（命令排队过久）".to_string()));
                        continue;
                    }
                    let sel = match which {
                        Selection::Clipboard => atoms.clipboard,
                        Selection::Primary => atoms.primary,
                    };
                    if let Err(error) =
                        conn.send(&crate::encode::encode_set_selection_owner(wid, sel, 0))
                    {
                        let _ = reply.send(Err(error));
                        continue;
                    }
                    // 不静默：若没刷出去，服务器不会建立 owner，
                    // 后续 get_text 会读到空——不能让调用方误以为成功。
                    if let Err(error) = conn.flush() {
                        eprintln!("[y901] 剪贴板设置 owner 后 flush 失败：{error}");
                        let _ = reply.send(Err(format!("写剪贴板失败：{error}")));
                        continue;
                    }
                    match which {
                        Selection::Clipboard => owned_clip = Some(text),
                        Selection::Primary => owned_prim = Some(text),
                    }
                    // 写请求已经到达服务器后无法回滚；但调用方已超时/取消时
                    // 不能再伪报成功，否则应用会误以为平台状态仍是旧值。
                    if Instant::now() >= deadline {
                        let _ = reply.send(Err(
                            "写剪贴板超时（请求已发送，平台状态可能已改变）".to_string()
                        ));
                        continue;
                    }
                    let _ = reply.send(Ok(()));
                }
                Cmd::Get {
                    which,
                    reply,
                    deadline,
                } => {
                    let res = fetch_text(FetchRequest {
                        conn: &mut conn,
                        atoms: &atoms,
                        wid: request_wid,
                        which,
                        clip: owned_clip.as_deref(),
                        prim: owned_prim.as_deref(),
                        deadline,
                        rx: &rx,
                        pending: &mut pending,
                    });
                    let failed = res.is_err();
                    let _ = reply.send(res);
                    if failed {
                        match rotate_request_window(
                            &mut conn,
                            root,
                            base,
                            resource_mask,
                            request_wid,
                            &mut next_request_offset,
                        ) {
                            Ok(new_wid) => request_wid = new_wid,
                            Err(error) => {
                                eprintln!("[y901] 剪贴板 requestor 轮换失败：{error}");
                                return;
                            }
                        }
                    }
                }
            }
            continue;
        }

        // 再等事件（10ms 超时，保证命令能及时被看到）
        let pkt = match conn.try_next_packet(10) {
            Ok(Some(pkt)) => pkt,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("[y901] 剪贴板 X 连接读取失败，worker 退出：{error}");
                return;
            }
        };
        // **必须屏蔽最高位**：send_event 标志（我们自己用 SendEvent 发的 SelectionNotify 就是 159 而不是 31）
        match pkt[0] & 0x7F {
            crate::event_code::SELECTION_REQUEST => {
                serve_request(
                    &mut conn,
                    &atoms,
                    &pkt,
                    owned_clip.as_deref(),
                    owned_prim.as_deref(),
                );
            }
            crate::event_code::SELECTION_CLEAR => {
                // 被别人抢走了：清掉本地副本（否则会把旧内容当成"当前剪贴板"）
                let sel = le32(&pkt, 8);
                if sel == atoms.clipboard {
                    owned_clip = None;
                } else if sel == atoms.primary {
                    owned_prim = None;
                }
            }
            _ => {}
        }
    }
}

/// 应答一个 `SelectionRequest`。
fn serve_request(
    conn: &mut Connection,
    atoms: &Atoms,
    pkt: &[u8; 32],
    clip: Option<&str>,
    prim: Option<&str>,
) {
    let owner = le32(pkt, 8);
    let requestor = le32(pkt, 12);
    let selection = le32(pkt, 16);
    let target = le32(pkt, 20);
    let property = le32(pkt, 24);
    let _ = owner;
    let Some(text) = (if selection == atoms.clipboard {
        clip
    } else if selection == atoms.primary {
        prim
    } else {
        None
    }) else {
        send_notify(conn, requestor, selection, target, 0);
        return;
    };

    // TARGETS：告诉对方"我能提供哪些格式"
    if target == atoms.targets {
        let mut data = Vec::with_capacity(12);
        for a in [atoms.targets, atoms.utf8, atoms.text, 31u32] {
            data.extend_from_slice(&a.to_le_bytes());
        }
        // 不静默：写属性失败时对方拿不到数据，
        // **不能再发 SelectionNotify**（那会让对方去读一个不存在的属性）。
        if let Err(e) = conn.send(&crate::encode_change_property(
            requestor,
            property,
            4, // ATOM（X11 预定义原子）
            32,
            crate::encode::PropMode::Replace,
            &data,
        )) {
            eprintln!("[y901] 剪贴板 TARGETS 响应失败：{e}");
            return;
        }
        if let Err(e) = conn.flush() {
            eprintln!("[y901] 剪贴板 TARGETS 响应 flush 失败：{e}");
            return;
        }
        send_notify(conn, requestor, selection, target, property);
        return;
    }

    // 文本类型：UTF8_STRING / TEXT / STRING（都按 UTF-8 发，现代应用都能接）
    if target == atoms.utf8 || target == atoms.text || target == 31 {
        // 同 TARGETS：写属性或 flush 失败就不发 SelectionNotify。
        if let Err(e) = conn.send(&crate::encode_change_property(
            requestor,
            property,
            atoms.utf8,
            8,
            crate::encode::PropMode::Replace,
            text.as_bytes(),
        )) {
            eprintln!("[y901] 剪贴板文本响应失败：{e}");
            return;
        }
        if let Err(e) = conn.flush() {
            eprintln!("[y901] 剪贴板文本响应 flush 失败：{e}");
            return;
        }
        send_notify(conn, requestor, selection, target, property);
        return;
    }

    // 不支持的格式：property = 0 表示拒绝
    send_notify(conn, requestor, selection, target, 0);
}

/// 给请求方发 `SelectionNotify`。
fn send_notify(conn: &mut Connection, requestor: u32, selection: u32, target: u32, property: u32) {
    let mut ev = [0u8; 32];
    ev[0] = crate::event_code::SELECTION_NOTIFY;
    ev[4..8].copy_from_slice(&0u32.to_le_bytes()); // time
    ev[8..12].copy_from_slice(&requestor.to_le_bytes());
    ev[12..16].copy_from_slice(&selection.to_le_bytes());
    ev[16..20].copy_from_slice(&target.to_le_bytes());
    ev[20..24].copy_from_slice(&property.to_le_bytes());
    // 不静默：SelectionNotify 是"已备好，去读吧"的唯一信号，发不出就是请求失败。
    if let Err(e) = conn.send(&crate::encode::encode_send_event(requestor, 0, &ev)) {
        eprintln!("[y901] 剪贴板 SelectionNotify 发送失败：{e}");
        return;
    }
    if let Err(e) = conn.flush() {
        eprintln!("[y901] 剪贴板 SelectionNotify flush 失败：{e}");
    }
}

struct FetchRequest<'a> {
    conn: &'a mut Connection,
    atoms: &'a Atoms,
    wid: u32,
    which: Selection,
    clip: Option<&'a str>,
    prim: Option<&'a str>,
    deadline: Instant,
    rx: &'a Receiver<Cmd>,
    pending: &'a mut VecDeque<Cmd>,
}

/// 请求并读取剪贴板文本（阻塞直到 `SelectionNotify` 或超时）。
fn fetch_text(request: FetchRequest<'_>) -> Result<String, String> {
    let FetchRequest {
        conn,
        atoms,
        wid,
        which,
        clip,
        prim,
        deadline,
        rx,
        pending,
    } = request;
    let sel = match which {
        Selection::Clipboard => atoms.clipboard,
        Selection::Primary => atoms.primary,
    };
    if Instant::now() >= deadline {
        return Err("等待 SelectionNotify 超时".to_string());
    }
    if std::env::var_os("Y901_CLIP_TRACE").is_some() {
        eprintln!(
            "[x11] ConvertSelection sel={sel:#x} target={:#x} prop={:#x}",
            atoms.utf8, atoms.property
        );
    }
    conn.send(&crate::encode::encode_convert_selection(
        wid,
        sel,
        atoms.utf8,
        atoms.property,
        0,
    ))?;
    conn.flush()?;

    // 只用调用方传入的 deadline（get/set 共用 500ms 上限）。等待切片必须短，
    // 这样 Quit/新的 Get/Set 能立即取消旧请求，而不是拖到 owner 超时。
    while std::time::Instant::now() < deadline {
        if take_commands_during_fetch(rx, pending) {
            return Err("剪贴板请求被新的命令取消".to_string());
        }
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(FETCH_POLL_SLICE_MS as u128) as u32;
        if remaining_ms == 0 {
            break;
        }
        let pkt = match conn.try_next_packet(remaining_ms) {
            Ok(Some(pkt)) => pkt,
            Ok(None) => continue,
            Err(error) => {
                return Err(format!("等待 SelectionNotify 时读取 X11 事件失败：{error}"));
            }
        };
        if std::env::var_os("Y901_CLIP_TRACE").is_some() {
            eprintln!(
                "[x11] 收到包 code={} requestor={:#x} sel={:#x} prop={:#x}",
                pkt[0],
                le32(&pkt, 8),
                le32(&pkt, 12),
                le32(&pkt, 20)
            );
        }
        // **关键**：如果 selection 的 owner 就是我们自己，服务器会把
        // ConvertSelection 转成 SelectionRequest 发回给我们 ——
        // 而我们正在这里等 SelectionNotify。不先应答就是**自己等自己**。
        let code = pkt[0] & 0x7F;
        if code == crate::event_code::SELECTION_REQUEST {
            serve_request(conn, atoms, &pkt, clip, prim);
            continue;
        }
        if code != crate::event_code::SELECTION_NOTIFY {
            continue;
        }
        // 超时或让路后旧 requestor 窗口可能还有迟到事件。只接受本次请求
        // requestor + selection + target 完全匹配的 notify。
        if le32(&pkt, 8) != wid || le32(&pkt, 12) != sel || le32(&pkt, 16) != atoms.utf8 {
            continue;
        }
        let property = le32(&pkt, 20);
        if property == 0 {
            return Err("剪贴板为空或 owner 拒绝提供 UTF8 文本".to_string());
        }
        // 剪贴板内容由**别的进程**决定，没有协议上界：必须读全（`get_property_all`
        // 会自动处理 `bytes_after`），并且达到上限时**显式报错**而不是返回半截文本。
        let (_, data) = conn.get_property_all_until(wid, property, 0, true, deadline, 4 << 20)?;
        return String::from_utf8(data).map_err(|e| format!("剪贴板内容不是合法 UTF-8：{e}"));
    }
    Err("等待 SelectionNotify 超时".to_string())
}

/// 常用原子（一次预先内部化，后面全用 ID）。
struct Atoms {
    /// `CLIPBOARD`
    clipboard: u32,
    /// `PRIMARY`
    primary: u32,
    /// `TARGETS`
    targets: u32,
    /// `UTF8_STRING`
    utf8: u32,
    /// `TEXT`
    text: u32,
    /// 我们用来存放数据的属性名
    property: u32,
}

impl Atoms {
    fn intern(conn: &mut Connection) -> Option<Self> {
        let get = |conn: &mut Connection, name: &[u8]| -> Option<u32> {
            conn.send(&crate::encode_intern_atom(name, false)).ok()?;
            conn.flush().ok()?;
            conn.read_reply_u32().ok()
        };
        Some(Self {
            clipboard: get(conn, b"CLIPBOARD")?,
            primary: get(conn, b"PRIMARY")?,
            targets: get(conn, b"TARGETS")?,
            utf8: get(conn, b"UTF8_STRING")?,
            text: get(conn, b"TEXT")?,
            property: get(conn, b"Y901_CLIPBOARD")?,
        })
    }
}

/// 小工具：从 32 字节包里读一个小端 u32。
fn le32(b: &[u8; 32], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn fetch_commands_are_queued_and_interrupt_the_wait() {
        let (tx, rx) = channel();
        tx.send(Cmd::Quit).expect("send quit");
        let mut pending = VecDeque::new();

        assert!(take_commands_during_fetch(&rx, &mut pending));
        assert!(matches!(pending.pop_front(), Some(Cmd::Quit)));
    }

    #[test]
    fn recv_until_never_exceeds_the_operation_budget() {
        let (_tx, rx) = channel::<Result<(), String>>();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(25);

        let err = recv_until(rx, deadline, "timeout").expect_err("empty reply must time out");
        assert_eq!(err, "timeout");
        assert!(
            started.elapsed() < CLIPBOARD_OPERATION_TIMEOUT,
            "worker wait must stay within the public operation budget"
        );
    }

    #[test]
    fn recv_until_returns_the_worker_result_without_double_wrapping() {
        let (tx, rx) = channel::<Result<String, String>>();
        tx.send(Ok("clipboard".to_string()))
            .expect("send successful worker reply");

        let value = recv_until(rx, Instant::now() + CLIPBOARD_OPERATION_TIMEOUT, "timeout")
            .expect("worker result must be flattened");
        assert_eq!(value, "clipboard");
    }

    #[test]
    fn requestor_window_ids_rotate_without_reusing_the_owner() {
        let base = 0x2000;
        let mask = 0x1F_FFFF;
        let mut next = REQUEST_WINDOW_OFFSET;
        let first = next_request_window_id(base, mask, &mut next);
        let second = next_request_window_id(base, mask, &mut next);
        assert_ne!(first, second);
        assert_ne!(first & mask, 0x30);
        assert_ne!(second & mask, 0x30);
    }
}
