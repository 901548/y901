//! **IBus 客户端**（纯 Rust：`rustbus`，无 C 依赖）。
//!
//! ## 为什么不用 zbus（实测记录）
//!
//! IBus 发出的信号**违反 D-Bus 规范**：`sender` 字段填的是**知名名** `org.freedesktop.IBus`，
//! 而规范要求必须是唯一名（`:1.x`）。libdbus（Python）宽容，zbus 严格：
//! zbus 5.19 与 4.4 都在 `message/fields.rs` 里 `expect("Invalid field reconstruction")`
//! **直接 panic**，把连接执行器线程打死 ⇒ 一条信号也收不到。
//! `rustbus` 不校验该字段，实测能完整解出 `CommitText` / `UpdatePreeditText`（含 55 万字符的候选表）。
//!
//! ## 线程模型（`RpcConn` 不能跨线程共享）
//!
//! ```text
//! 主线程                       连接线程
//!   filter_key   ── Cmd::Key ──►   ProcessKeyEvent → 回 SyncSender<bool>
//!   set_cursor   ── Cmd::Cursor ─► SetCursorLocation
//!   take_events  ◄─ ImeEvent ────  CommitText / UpdatePreeditText（mpsc）
//! ```
//! 所有对主线程的接口都**非阻塞**：`filter_key` 用 `recv_timeout`（超时按 `Forward` 处理，
//! 宁可英文可用也不吞键），`take_events` 用 `try_recv`。
//!
//! ## 载荷格式
//!
//! 信号里的文本是 IBus 序列化对象：
//! `Variant(Struct(['IBusText', {}, '你好', Variant(Struct(['IBusAttrList', {}, []]))]))`
//! ⇒ 取其中**第三个字段**（`Base::String`），并跳过 `IBus*` 类名与空串。

use std::sync::mpsc::{channel, Receiver, Sender, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustbus::connection::rpc_conn::RpcConn;
use rustbus::connection::Timeout;
use rustbus::message_builder::{MarshalledMessage, MessageBuilder};
use rustbus::params::{Base, Container, Param};
use y901_ui::{CompositionAttribute, CompositionAttributeRange, TextStoreSnapshot};

use super::{push_event, ImeClient, ImeEvent, KeyOutcome};

/// IBus 服务名 / 根对象 / 上下文接口。
const SERVICE: &str = "org.freedesktop.IBus";
const ROOT: &str = "/org/freedesktop/IBus";
const IFACE: &str = "org.freedesktop.IBus.InputContext";
const SERVICE_IFACE: &str = "org.freedesktop.IBus.Service";
/// IBus `IBusCapabilite` 能力位（与上游 `ibus/ibusshare.h` 一致）。
///
/// 只声明本客户端真正处理的三项：预编辑文本、焦点与 surrounding-text。
/// 不声明候选表/辅助文本能力，避免让引擎误以为客户端会渲染 lookup table。
const IBUS_CAP_PREEDIT_TEXT: u32 = 1 << 0;
const IBUS_CAP_FOCUS: u32 = 1 << 3;
const IBUS_CAP_SURROUNDING_TEXT: u32 = 1 << 5;
const CAPS: u32 = IBUS_CAP_PREEDIT_TEXT | IBUS_CAP_FOCUS | IBUS_CAP_SURROUNDING_TEXT;

/// 一次 IBus 连接调用的超时（信号轮询也用这个粒度，保证主循环不被卡住）。
const POLL_MS: u64 = 10;
/// 关闭/焦点控制调用的短超时。它们都是 best-effort，不能把 UI 线程或
/// worker 拖进完整的两秒 D-Bus 等待。
const CONTROL_TIMEOUT: Duration = Duration::from_millis(200);

/// 主线程 → 连接线程的命令。
enum Cmd {
    /// 把按键交给 IBus；`reply` 回 `true` = 输入法已处理（调用方不得再发 `KeyDown`）。
    Key {
        keyval: u32,
        keycode: u32,
        state: u32,
        pressed: bool,
        reply: SyncSender<bool>,
    },
    /// 候选窗位置（输入框光标所在的屏幕坐标）。
    Cursor { x: i32, y: i32, w: i32, h: i32 },
    /// 只读 surrounding-text 与选区（`cursor`/`anchor` 为 IBus 字符索引）。
    SurroundingText {
        text: String,
        cursor: u32,
        anchor: u32,
    },
    /// 输入框获得焦点。
    FocusIn,
    /// 输入框失去焦点。
    FocusOut,
    /// 应用内 owner 切换：取消旧控件组合态，但不改变 IBus 全局焦点。
    Reset,
    /// 显式销毁 InputContext 后退出连接线程。
    ///
    /// `reply` 仅用于真实 IBus 回归确认 `Service.Destroy` 成功；普通 Drop
    /// 不等待回复，避免关闭路径多一次主线程阻塞。
    Shutdown { reply: Option<SyncSender<bool>> },
}

/// 一次发送给 IBus 的 surrounding-text 载荷。
///
/// 值模型只接受校验后的 UTF-8 窗口与字节偏移；IBus `SetSurroundingText`
/// 使用 Unicode 标量索引，因此转换在平台边界完成并固定为 `u32`。
#[derive(Clone, Debug, PartialEq, Eq)]
struct SurroundingText {
    text: String,
    cursor: u32,
    anchor: u32,
}

/// 最近一次发送给 IBus 的载荷及对应只读快照。
///
/// 载荷相同但修订号变化时只刷新快照，不重复调用 `SetSurroundingText`。
#[derive(Clone, Debug)]
struct SurroundingContext {
    snapshot: TextStoreSnapshot,
    payload: SurroundingText,
}

/// 连接线程交给主线程的原始信号；快照在 `take_events` 时由主线程绑定。
#[derive(Clone, Debug, PartialEq, Eq)]
enum IbusSignal {
    Preedit {
        text: String,
        cursor: Option<usize>,
        attributes: Vec<CompositionAttributeRange>,
    },
    Commit(String),
    DeleteSurroundingText {
        offset_chars: i32,
        count_chars: u32,
    },
}

/// 把只读文本存储快照转换成 IBus 载荷；任何契约不满足都返回 `None`。
///
/// - 仅可编辑正文且显式声明 surrounding-text 能力才可发送；
/// - 选区偏移必须完整落在快照窗口内且位于 UTF-8 字符边界；
/// - 窗口内偏移（UTF-8 字节）转换为字符索引，溢出时 fail closed。
fn surrounding_text_payload(snapshot: &TextStoreSnapshot) -> Option<SurroundingText> {
    if !snapshot.is_editable() || !snapshot.capabilities().surrounding_text {
        return None;
    }
    let text = snapshot.text();
    let window_start = snapshot.window_start();
    let selection = snapshot.selection();
    let cursor = selection.cursor().checked_sub(window_start)?;
    let anchor = selection.anchor().checked_sub(window_start)?;
    if cursor > text.len() || anchor > text.len() {
        return None;
    }
    if !text.is_char_boundary(cursor) || !text.is_char_boundary(anchor) {
        return None;
    }
    let cursor = u32::try_from(text[..cursor].chars().count()).ok()?;
    let anchor = u32::try_from(text[..anchor].chars().count()).ok()?;
    Some(SurroundingText {
        text: text.to_string(),
        cursor,
        anchor,
    })
}

/// IBus 输入法客户端。
pub struct IbusIme {
    tx: Sender<Cmd>,
    rx: Receiver<IbusSignal>,
    ctx_path: String,
    thread: Option<JoinHandle<()>>,
    last_surrounding: Option<SurroundingContext>,
    composition_active: bool,
}

impl IbusIme {
    /// 连接 IBus 并创建输入上下文。
    ///
    /// `engine` 为空串表示沿用 IBus 当前默认引擎；建议传 `"libpinyin"`。
    /// 返回 `Err` 表示 IBus 不可用（未运行 / 无 `ibus` 命令 / 报文异常），调用方应降级为 `NoIme`。
    pub fn connect(engine: &str) -> Result<Self, String> {
        Self::connect_with_initial_focus(engine, true)
    }

    /// 为原生弹层创建**不抢占**全局焦点的独立输入上下文。
    ///
    /// 每个原生表面使用独立 D-Bus 连接与 InputContext；只有树把 IME owner
    /// 交到该层后，窗口层才调用 `FocusIn`。这样主窗口上下文不会在弹层
    /// 创建时被动失焦，也不会出现多个上下文同时争抢焦点。
    pub fn connect_unfocused(engine: &str) -> Result<Self, String> {
        Self::connect_with_initial_focus(engine, false)
    }

    fn connect_with_initial_focus(engine: &str, initial_focus: bool) -> Result<Self, String> {
        let addr = ibus_address()?;
        // **连接与上下文都建立成功后才起线程**：失败路径一律不产生半死不活的状态。
        let mut conn = connect_ibus_bus(&addr)?;
        let ctx_path = create_context(&mut conn, engine, initial_focus)?;
        let ctx_for_thread = ctx_path.clone();
        let (tx, cmd_rx) = channel::<Cmd>();
        let (evt_tx, rx) = channel::<IbusSignal>();
        let thread = std::thread::Builder::new()
            .name("y901-ibus".to_string())
            .spawn(move || conn_loop(conn, ctx_for_thread, cmd_rx, evt_tx))
            .map_err(|e| format!("IBus 线程启动失败：{e}"))?;
        Ok(Self {
            tx,
            rx,
            ctx_path,
            thread: Some(thread),
            last_surrounding: None,
            composition_active: false,
        })
    }

    /// 上下文对象路径（日志用）。
    pub fn context_path(&self) -> &str {
        &self.ctx_path
    }

    fn send(&self, cmd: Cmd) {
        // 线程已退出时静默丢弃：主循环绝不能因此 panic。
        let _ = self.tx.send(cmd);
    }

    #[cfg(test)]
    fn shutdown(&mut self, reply: Option<SyncSender<bool>>) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        if self.tx.send(Cmd::Shutdown { reply }).is_err() {
            drop(thread);
            return;
        }
        let _ = thread.join();
    }

    /// Drop 专用：请求 worker 清理，但不在 UI 线程等待。
    fn shutdown_detached(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        let _ = self.tx.send(Cmd::Shutdown { reply: None });
        // JoinHandle 被 drop 后线程 detach。worker 仍拥有自己的 RpcConn，
        // 收到 Shutdown 并完成短超时清理后由线程自身释放连接。
        drop(thread);
    }

    #[cfg(test)]
    fn shutdown_for_test(&mut self) -> bool {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.shutdown(Some(reply_tx));
        reply_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or(false)
    }
}

impl Drop for IbusIme {
    fn drop(&mut self) {
        self.shutdown_detached();
    }
}

impl ImeClient for IbusIme {
    fn available(&self) -> bool {
        true
    }

    fn filter_key(&mut self, keyval: u32, keycode: u32, state: u32, pressed: bool) -> KeyOutcome {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel::<bool>(1);
        self.send(Cmd::Key {
            keyval,
            keycode,
            state,
            pressed,
            reply: reply_tx,
        });
        // 20ms 足够本地 D-Bus 往返；超时按 Forward 处理（不吞键、不卡主循环）。
        match reply_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(true) => KeyOutcome::Consumed,
            _ => KeyOutcome::Forward,
        }
    }

    fn set_cursor_location(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.send(Cmd::Cursor { x, y, w, h });
    }

    fn set_surrounding_text(&mut self, snapshot: Option<&TextStoreSnapshot>) {
        // 组合期间预编辑串尚未提交，旧 surrounding-text 仍对应正文；此时发送
        // 新快照会截断输入法上下文。事件观察到组合结束后下一帧会补齐。
        if self.composition_active {
            return;
        }
        let Some(snapshot) = snapshot else {
            self.clear_surrounding_text();
            return;
        };
        let Some(payload) = surrounding_text_payload(snapshot) else {
            self.clear_surrounding_text();
            return;
        };
        let changed = self
            .last_surrounding
            .as_ref()
            .map(|context| &context.payload)
            != Some(&payload);
        if changed {
            self.send(Cmd::SurroundingText {
                text: payload.text.clone(),
                cursor: payload.cursor,
                anchor: payload.anchor,
            });
        }
        self.last_surrounding = Some(SurroundingContext {
            snapshot: snapshot.clone(),
            payload,
        });
    }

    fn focus_in(&mut self) {
        self.last_surrounding = None;
        self.composition_active = false;
        self.send(Cmd::FocusIn);
    }

    fn focus_out(&mut self) {
        self.last_surrounding = None;
        self.composition_active = false;
        self.send(Cmd::FocusOut);
    }

    fn reset(&mut self) {
        self.composition_active = false;
        self.send(Cmd::Reset);
        self.clear_surrounding_text();
    }

    fn take_events(&mut self) -> Vec<ImeEvent> {
        let mut events = Vec::new();
        while let Ok(signal) = self.rx.try_recv() {
            let event = match signal {
                IbusSignal::Preedit {
                    text,
                    cursor,
                    attributes,
                } => ImeEvent::Preedit {
                    text,
                    cursor,
                    attributes,
                },
                IbusSignal::Commit(text) => ImeEvent::Commit(text),
                IbusSignal::DeleteSurroundingText {
                    offset_chars,
                    count_chars,
                } => {
                    let Some(context) = self.last_surrounding.as_ref() else {
                        continue;
                    };
                    ImeEvent::DeleteSurroundingText {
                        snapshot: context.snapshot.clone(),
                        offset_chars,
                        count_chars,
                    }
                }
            };
            match &event {
                ImeEvent::Preedit { text, .. } => {
                    self.composition_active = !text.is_empty();
                }
                ImeEvent::Commit(_) => {
                    self.composition_active = false;
                }
                ImeEvent::DeleteSurroundingText { .. } => {}
            }
            push_event(&mut events, event);
        }
        events
    }
}

impl IbusIme {
    /// 清空已发送给 IBus 的 surrounding-text；未发送过时不产生额外 D-Bus 调用。
    fn clear_surrounding_text(&mut self) {
        if self.last_surrounding.take().is_some() {
            self.send(Cmd::SurroundingText {
                text: String::new(),
                cursor: 0,
                anchor: 0,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 连接与线程
// ---------------------------------------------------------------------------

/// 连接 IBus 的私有总线（地址形如 `unix:abstract=/home/x/.cache/ibus/dbus-xxx`）。
///
/// 注意：`get_session_bus_path()` 只读 `DBUS_SESSION_BUS_ADDRESS`，因此先临时设环境变量再还原。
/// 这一步是 rustbus 的公开入口里唯一能解析 `unix:abstract=` 的办法（其内部函数未导出）。
fn connect_ibus_bus(addr: &str) -> Result<RpcConn, String> {
    let saved = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", addr) };
    let unix = rustbus::connection::get_session_bus_path();
    match saved {
        Some(v) => unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", v) },
        None => unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") },
    }
    let unix = unix.map_err(|e| format!("IBus 地址解析失败（{addr}）：{e}"))?;
    let mut conn = RpcConn::connect_to_path(unix, Timeout::Duration(Duration::from_secs(2)))
        .map_err(|e| format!("IBus 连接失败：{e}"))?;
    // 私有总线同样需要 Hello 握手，否则 IBus 不认我们的唯一名。
    call_simple(
        &mut conn,
        "Hello",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "org.freedesktop.DBus",
        |_| {},
    )
    .map_err(|e| format!("IBus Hello 失败：{e}"))?;
    // 让连接线程的 refill 不阻塞太久。
    Ok(conn)
}

/// 取 IBus 私有总线地址：`IBUS_ADDRESS` → `ibus address` → bus 目录文件。
fn ibus_address() -> Result<String, String> {
    if let Ok(a) = std::env::var("IBUS_ADDRESS") {
        let a = a.trim();
        if !a.is_empty() {
            return Ok(a.to_string());
        }
    }
    // 命令查询的是当前 session 的权威地址；缓存目录会同时保留多个 DISPLAY
    // 的历史文件，先扫目录可能拿到已关闭 daemon 的 stale address。
    let out = std::process::Command::new("ibus").arg("address").output();
    if let Ok(out) = out {
        if out.status.success() {
            let addr = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !addr.is_empty() {
                return Ok(addr);
            }
        }
    }
    if let Some(dir) = home_config_ibus_dir() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.ends_with("-unix-0") {
                    if let Ok(text) = std::fs::read_to_string(e.path()) {
                        if let Some(line) =
                            text.lines().find_map(|l| l.strip_prefix("IBUS_ADDRESS="))
                        {
                            let line = line.trim();
                            if !line.is_empty() {
                                return Ok(line.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    Err("无法执行 `ibus address` 且未找到可用 bus 缓存文件".into())
}

fn home_config_ibus_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::Path::new(&home).join(".config/ibus/bus"))
}

/// 发一个"无参数/可带参数"的方法调用并等回复（错误转字符串）。
fn call_simple(
    conn: &mut RpcConn,
    member: &str,
    path: &str,
    iface: &str,
    dest: &str,
    build: impl FnOnce(&mut MarshalledMessage),
) -> Result<Vec<Param<'static, 'static>>, String> {
    call_simple_with_timeout(
        conn,
        member,
        path,
        iface,
        dest,
        Duration::from_secs(2),
        build,
    )
}

/// 与 [`call_simple`] 相同，但允许调用方指定等待上限。
fn call_simple_with_timeout(
    conn: &mut RpcConn,
    member: &str,
    path: &str,
    iface: &str,
    dest: &str,
    timeout: Duration,
    build: impl FnOnce(&mut MarshalledMessage),
) -> Result<Vec<Param<'static, 'static>>, String> {
    let mut msg = MessageBuilder::new()
        .call(member)
        .on(path)
        .with_interface(iface)
        .at(dest)
        .build();
    build(&mut msg);
    let serial = conn
        .send_message(&mut msg)
        .map_err(|e| format!("{member} 发送失败：{e}"))?
        .write_all()
        .map_err(|(_, e)| format!("{member} 写入失败（无法 Display 已丢弃 context）：{e}"))?;
    let reply = conn
        .wait_response(serial, Timeout::Duration(timeout))
        .map_err(|e| format!("{member} 无回复：{e}"))?;
    let parsed = reply
        .unmarshall_all()
        .map_err(|e| format!("{member} 回复解析失败：{e}"))?;
    Ok(parsed.params)
}

/// 创建输入上下文并完成能力/引擎初始化，返回上下文路径。
///
/// `initial_focus` 仅用于兼容主窗口既有行为；弹层上下文必须传 `false`，
/// 等 owner 切换时再显式 `FocusIn`。
fn create_context(conn: &mut RpcConn, engine: &str, initial_focus: bool) -> Result<String, String> {
    let params = call_simple(
        conn,
        "CreateInputContext",
        ROOT,
        "org.freedesktop.IBus",
        SERVICE,
        |m| {
            m.body.push_param("y901").ok();
        },
    )?;
    let ctx = params
        .iter()
        .find_map(|p| match p {
            Param::Base(Base::ObjectPath(s)) => Some(s.clone()),
            _ => None,
        })
        .ok_or_else(|| "CreateInputContext 未返回对象路径".to_string())?;

    let _ = call_simple(conn, "SetCapabilities", &ctx, IFACE, SERVICE, |m| {
        m.body.push_param(CAPS).ok();
    });
    if !engine.is_empty() {
        let _ = call_simple(conn, "SetEngine", &ctx, IFACE, SERVICE, |m| {
            m.body.push_param(engine).ok();
        });
    }
    if initial_focus {
        // 部分 IBus 版本会回 "does not support focus"；不致命，ProcessKeyEvent 仍可用。
        let _ = call_simple(conn, "FocusIn", &ctx, IFACE, SERVICE, |_| {});
    }
    Ok(ctx)
}

/// 连接线程主循环：处理命令（按键/焦点/候选位置）并把信号转成事件。
fn conn_loop(
    mut conn: RpcConn,
    ctx_path: String,
    cmd_rx: Receiver<Cmd>,
    evt_tx: Sender<IbusSignal>,
) {
    loop {
        // 1) 先处理主线程命令（非阻塞）
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                Cmd::Key {
                    keyval,
                    keycode,
                    state,
                    pressed,
                    reply,
                } => {
                    let state = if pressed {
                        state
                    } else {
                        state | crate::keys::IBUS_RELEASE_MASK
                    };
                    let handled = call_simple(
                        &mut conn,
                        "ProcessKeyEvent",
                        &ctx_path,
                        IFACE,
                        SERVICE,
                        |m| {
                            m.body.push_param(keyval).ok();
                            m.body.push_param(keycode).ok();
                            m.body.push_param(state).ok();
                        },
                    )
                    .ok()
                    .and_then(|params| {
                        params.iter().find_map(|p| match p {
                            Param::Base(Base::Boolean(b)) => Some(*b),
                            _ => None,
                        })
                    })
                    .unwrap_or(false);
                    let _ = reply.send(handled);
                }
                Cmd::Cursor { x, y, w, h } => {
                    let _ = call_simple_with_timeout(
                        &mut conn,
                        "SetCursorLocation",
                        &ctx_path,
                        IFACE,
                        SERVICE,
                        CONTROL_TIMEOUT,
                        |m| {
                            m.body.push_param(x).ok();
                            m.body.push_param(y).ok();
                            m.body.push_param(w).ok();
                            m.body.push_param(h).ok();
                        },
                    );
                }
                Cmd::SurroundingText {
                    text,
                    cursor,
                    anchor,
                } => {
                    let _ = call_simple_with_timeout(
                        &mut conn,
                        "SetSurroundingText",
                        &ctx_path,
                        IFACE,
                        SERVICE,
                        CONTROL_TIMEOUT,
                        |m| {
                            m.body.push_param(text.as_str()).ok();
                            m.body.push_param(cursor).ok();
                            m.body.push_param(anchor).ok();
                        },
                    );
                }
                Cmd::FocusIn => {
                    let _ = call_simple_with_timeout(
                        &mut conn,
                        "FocusIn",
                        &ctx_path,
                        IFACE,
                        SERVICE,
                        CONTROL_TIMEOUT,
                        |_| {},
                    );
                }
                Cmd::FocusOut => {
                    let _ = call_simple_with_timeout(
                        &mut conn,
                        "FocusOut",
                        &ctx_path,
                        IFACE,
                        SERVICE,
                        CONTROL_TIMEOUT,
                        |_| {},
                    );
                }
                Cmd::Reset => {
                    let _ = call_simple_with_timeout(
                        &mut conn,
                        "Reset",
                        &ctx_path,
                        IFACE,
                        SERVICE,
                        CONTROL_TIMEOUT,
                        |_| {},
                    );
                }
                Cmd::Shutdown { reply } => {
                    let destroyed = call_simple_with_timeout(
                        &mut conn,
                        "Destroy",
                        &ctx_path,
                        SERVICE_IFACE,
                        SERVICE,
                        CONTROL_TIMEOUT,
                        |_| {},
                    )
                    .is_ok();
                    if let Some(reply) = reply {
                        let _ = reply.send(destroyed);
                    }
                    return;
                }
            }
        }

        // 2) 收信号：短超时轮询，保证主循环节奏（refill 会阻塞最多 timeout）
        let deadline = Instant::now() + Duration::from_millis(POLL_MS);
        // 单次非阻塞轮询（不循环：读完即进第 3 步消费队列）
        let _ = conn.refill_once(Timeout::Duration(Duration::from_millis(2)));

        // 3) 取出已到达的信号（refill_once 内部已入队，这里逐条消费）
        while let Some(sig) = conn.try_get_signal() {
            let member = sig.dynheader.member.clone().unwrap_or_default();
            let parsed = match sig.unmarshall_all() {
                Ok(p) => p,
                Err(_) => continue,
            };
            match member.as_str() {
                "CommitText" => {
                    if let Some(text) = text_of(&parsed.params) {
                        if !text.is_empty() && evt_tx.send(IbusSignal::Commit(text)).is_err() {
                            return;
                        }
                    }
                }
                "UpdatePreeditText" | "UpdatePreeditTextWithMode" => {
                    if let Some((text, cursor, attributes)) = preedit_of(&parsed.params) {
                        if evt_tx
                            .send(IbusSignal::Preedit {
                                text,
                                cursor,
                                attributes,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
                "HidePreeditText" => {
                    if evt_tx
                        .send(IbusSignal::Preedit {
                            text: String::new(),
                            cursor: None,
                            attributes: Vec::new(),
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                "DeleteSurroundingText" => {
                    if let Some((offset_chars, count_chars)) = delete_surrounding_of(&parsed.params)
                    {
                        if evt_tx
                            .send(IbusSignal::DeleteSurroundingText {
                                offset_chars,
                                count_chars,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
                _ => {}
            }
        }

        if Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

// ---------------------------------------------------------------------------
// 文本提取
// ---------------------------------------------------------------------------

/// 从信号参数里取 IBus 文本对象的正文。
///
/// 结构：`Variant(Struct(['IBusText', {..}, '你好', Variant(Struct(['IBusAttrList', ..]))]))`。
/// 规则与 M1 一致：**跳过 `IBus*` 类名与空串**，取第一个真正的字符串。
fn text_of(params: &[Param<'_, '_>]) -> Option<String> {
    params.iter().find_map(find_text)
}

/// 提取 `UpdatePreeditText` / `UpdatePreeditTextWithMode` 的文本、光标与属性。
///
/// IBus 信号参数按接口定义固定为 `(IBusText, u32 cursor_pos, bool visible)`；
/// `cursor_pos` 是**字符索引**，这里立即换算成 UTF-8 字节偏移，避免把字符数
/// 当成字节数切坏多字节文本。`IBusText` 内的 `IBusAttrList` 会解析为 UTF-8
/// 字节区间；未知属性类型和畸形区间会被保守忽略。
fn preedit_of(
    params: &[Param<'_, '_>],
) -> Option<(String, Option<usize>, Vec<CompositionAttributeRange>)> {
    let text = text_of(params)?;
    let cursor = params
        .get(1)
        .and_then(param_u32)
        .map(|char_offset| char_offset_to_byte(&text, char_offset as usize));
    let attributes = ibus_attributes(&text, params);
    Some((text, cursor, attributes))
}

fn param_u32(param: &Param<'_, '_>) -> Option<u32> {
    match param {
        Param::Base(Base::Uint32(value)) => Some(*value),
        Param::Base(Base::Int32(value)) => u32::try_from(*value).ok(),
        Param::Base(Base::Uint16(value)) => Some(u32::from(*value)),
        Param::Base(Base::Int16(value)) => u32::try_from(*value).ok(),
        _ => None,
    }
}

/// 严格提取 IBus `DeleteSurroundingText(gint offset, guint n_chars)` 参数。
///
/// 只接受恰好两个参数且类型分别为 `Int32`/`Uint32`；任何变体、数量错误、
/// 零长度或类型强转都 fail closed，不猜测其他 ABI 形态。
fn delete_surrounding_of(params: &[Param<'_, '_>]) -> Option<(i32, u32)> {
    let [offset, count] = params else {
        return None;
    };
    let offset_chars = match offset {
        Param::Base(Base::Int32(value)) => *value,
        _ => return None,
    };
    let count_chars = match count {
        Param::Base(Base::Uint32(value)) if *value > 0 => *value,
        _ => return None,
    };
    Some((offset_chars, count_chars))
}

fn ibus_attributes(text: &str, params: &[Param<'_, '_>]) -> Vec<CompositionAttributeRange> {
    let mut raw = Vec::new();
    for param in params {
        collect_ibus_attributes(param, &mut raw);
    }
    raw.into_iter()
        .filter_map(|(kind, value, start_index, end_index)| {
            let attribute = match kind {
                1 if value == 0 => return None,
                1 if value == 4 => CompositionAttribute::UnderlineError,
                1 => CompositionAttribute::Underline,
                2 => CompositionAttribute::Foreground(value),
                3 => CompositionAttribute::Background(value),
                _ => return None,
            };
            let start = char_offset_to_byte(text, start_index as usize);
            let end = char_offset_to_byte(text, end_index as usize);
            (start < end).then_some(CompositionAttributeRange {
                start,
                end,
                attribute,
            })
        })
        .collect()
}

fn collect_ibus_attributes(param: &Param<'_, '_>, out: &mut Vec<(u32, u32, u32, u32)>) {
    match param {
        Param::Base(_) => {}
        Param::Container(Container::Variant(variant)) => {
            collect_ibus_attributes(&variant.value, out)
        }
        Param::Container(Container::Struct(fields)) => {
            collect_ibus_attributes_fields(fields, out);
        }
        Param::Container(Container::StructRef(fields)) => {
            collect_ibus_attributes_fields(fields, out);
        }
        Param::Container(Container::Array(array)) => {
            for value in &array.values {
                collect_ibus_attributes(value, out);
            }
        }
        Param::Container(Container::ArrayRef(array)) => {
            for value in array.values {
                collect_ibus_attributes(value, out);
            }
        }
        Param::Container(Container::Dict(dict)) => {
            for value in dict.map.values() {
                collect_ibus_attributes(value, out);
            }
        }
        Param::Container(Container::DictRef(dict)) => {
            for value in dict.map.values() {
                collect_ibus_attributes(value, out);
            }
        }
    }
}

fn collect_ibus_attributes_fields(fields: &[Param<'_, '_>], out: &mut Vec<(u32, u32, u32, u32)>) {
    if matches!(
        fields.first(),
        Some(Param::Base(Base::String(name))) if name == "IBusAttribute"
    ) {
        let mut values = Vec::new();
        for field in fields.iter().skip(2) {
            collect_numeric_parameters(field, &mut values);
        }
        if values.len() >= 4 {
            out.push((values[0], values[1], values[2], values[3]));
        }
        return;
    }
    for field in fields {
        collect_ibus_attributes(field, out);
    }
}

fn collect_numeric_parameters(param: &Param<'_, '_>, out: &mut Vec<u32>) {
    match param {
        Param::Base(value) => {
            if let Some(number) = match value {
                Base::Uint32(value) => Some(*value),
                Base::Int32(value) => u32::try_from(*value).ok(),
                Base::Uint16(value) => Some(u32::from(*value)),
                Base::Int16(value) => u32::try_from(*value).ok(),
                _ => None,
            } {
                out.push(number);
            }
        }
        Param::Container(Container::Variant(variant)) => {
            collect_numeric_parameters(&variant.value, out)
        }
        Param::Container(Container::Struct(fields)) => {
            collect_numeric_fields(fields, out);
        }
        Param::Container(Container::StructRef(fields)) => {
            collect_numeric_fields(fields, out);
        }
        Param::Container(Container::Array(array)) => {
            for value in &array.values {
                collect_numeric_parameters(value, out);
            }
        }
        Param::Container(Container::ArrayRef(array)) => {
            for value in array.values {
                collect_numeric_parameters(value, out);
            }
        }
        Param::Container(Container::Dict(dict)) => {
            for value in dict.map.values() {
                collect_numeric_parameters(value, out);
            }
        }
        Param::Container(Container::DictRef(dict)) => {
            for value in dict.map.values() {
                collect_numeric_parameters(value, out);
            }
        }
    }
}

fn collect_numeric_fields(fields: &[Param<'_, '_>], out: &mut Vec<u32>) {
    for field in fields {
        collect_numeric_parameters(field, out);
    }
}

/// 字符索引 → UTF-8 字节偏移；越界钳制到串尾，落在代理项等异常位置时
/// 回退到最近的合法字符边界。
pub(crate) fn char_offset_to_byte(text: &str, char_offset: usize) -> usize {
    text.char_indices()
        .nth(char_offset)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

fn find_text(p: &Param<'_, '_>) -> Option<String> {
    match p {
        Param::Base(Base::String(s)) => {
            if s.is_empty() || s.starts_with("IBus") {
                None
            } else {
                Some(s.clone())
            }
        }
        Param::Base(_) => None,
        Param::Container(c) => find_text_in_container(c),
    }
}

fn find_text_in_container(c: &Container<'_, '_>) -> Option<String> {
    match c {
        Container::Variant(v) => find_text(&v.value),
        Container::Struct(fields) => fields.iter().find_map(find_text),
        Container::StructRef(fields) => fields.iter().find_map(find_text),
        Container::Array(arr) => arr.values.iter().find_map(find_text),
        Container::ArrayRef(arr) => arr.values.iter().find_map(find_text),
        Container::Dict(d) => d.map.values().find_map(find_text),
        Container::DictRef(d) => d.map.values().find_map(find_text),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        char_offset_to_byte, delete_surrounding_of, find_text, preedit_of,
        surrounding_text_payload, Cmd, IbusIme, IbusSignal, SurroundingContext, CAPS,
        IBUS_CAP_FOCUS, IBUS_CAP_PREEDIT_TEXT, IBUS_CAP_SURROUNDING_TEXT,
    };
    use crate::ime::ImeClient;
    use rustbus::params::{Array, Base, Container, Dict, Param, Variant};
    use rustbus::signature::Type;
    use std::sync::mpsc::channel;
    use y901_ui::{
        CompositionAttribute, CompositionAttributeRange, DocumentSelection, TextStoreCapabilities,
        TextStoreRevision, TextStoreSnapshot,
    };

    fn boxed_variant(value: Param<'static, 'static>) -> Param<'static, 'static> {
        Param::Container(Container::Variant(Box::new(Variant {
            sig: Type::parse_description("v")
                .expect("sig")
                .into_iter()
                .next()
                .expect("one type"),
            value,
        })))
    }

    fn signature(description: &str) -> Type {
        Type::parse_description(description)
            .expect("sig")
            .into_iter()
            .next()
            .expect("one type")
    }

    fn empty_dict() -> Param<'static, 'static> {
        Param::Container(Container::Dict(Dict {
            key_sig: rustbus::signature::Base::String,
            value_sig: signature("v"),
            map: std::collections::HashMap::new(),
        }))
    }

    fn ibus_attribute(
        kind: u32,
        value: u32,
        start: u32,
        end: u32,
        boxed_numbers: bool,
    ) -> Param<'static, 'static> {
        let number = |value: u32| {
            let param = Param::Base(Base::Uint32(value));
            if boxed_numbers {
                boxed_variant(param)
            } else {
                param
            }
        };
        Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusAttribute".into())),
            empty_dict(),
            number(kind),
            number(value),
            number(start),
            number(end),
        ]))
    }

    fn ibus_text_with_attributes(
        text: &str,
        attributes: Vec<Param<'static, 'static>>,
    ) -> Param<'static, 'static> {
        let attr_list = Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusAttrList".into())),
            empty_dict(),
            Param::Container(Container::Array(Array {
                element_sig: signature("v"),
                values: attributes.into_iter().map(boxed_variant).collect(),
            })),
        ]));
        Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusText".into())),
            empty_dict(),
            Param::Base(Base::String(text.into())),
            boxed_variant(attr_list),
        ]))
    }

    /// IBus 文本对象：`('IBusText', {}, '你好', Variant(...))`
    /// 提取规则：跳过 `IBus*` 类名与空串，取第一个真字符串。
    #[test]
    fn extracts_text_from_ibus_object() {
        let attrs = boxed_variant(Param::Base(Base::String("IBusAttrList".into())));
        let text_obj = Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusText".into())),
            Param::Base(Base::String(String::new())),
            Param::Base(Base::String("NIHAO_PLACEHOLDER".into())),
            attrs,
        ]));
        let params = [boxed_variant(text_obj)];
        assert_eq!(find_text(&params[0]), Some("NIHAO_PLACEHOLDER".to_string()));
    }

    /// 空文本（组字取消 / HidePreeditText）必须返回 None，否则会误提交空串。
    #[test]
    fn empty_text_is_none() {
        let obj = Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusText".into())),
            Param::Base(Base::String(String::new())),
        ]));
        assert_eq!(find_text(&obj), None);
    }

    #[test]
    fn preedit_extracts_text_and_character_cursor_as_utf8_bytes() {
        let text_obj = Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusText".into())),
            Param::Base(Base::String(String::new())),
            Param::Base(Base::String("\u{4E2D}a".into())),
        ]));
        let params = [
            boxed_variant(text_obj),
            Param::Base(Base::Uint32(1)),
            Param::Base(Base::Boolean(true)),
        ];
        assert_eq!(
            preedit_of(&params),
            Some(("\u{4E2D}a".to_string(), Some(3), Vec::new())),
            "IBus 的字符光标必须换算成 UTF-8 字节偏移"
        );
        assert_eq!(char_offset_to_byte("\u{4E2D}a", 0), 0);
        assert_eq!(char_offset_to_byte("\u{4E2D}a", 1), 3);
        assert_eq!(char_offset_to_byte("\u{4E2D}a", 2), 4);
        assert_eq!(char_offset_to_byte("\u{4E2D}a", 99), 4);
    }

    #[test]
    fn preedit_without_numeric_cursor_keeps_none() {
        let text_obj = Param::Container(Container::Struct(vec![
            Param::Base(Base::String("IBusText".into())),
            Param::Base(Base::String("ni".into())),
        ]));
        assert_eq!(
            preedit_of(&[boxed_variant(text_obj)]),
            Some(("ni".to_string(), None, Vec::new()))
        );
    }

    #[test]
    fn preedit_extracts_attribute_ranges_and_drops_unknown_or_invalid_ones() {
        let text_obj = ibus_text_with_attributes(
            "\u{4E2D}a\u{1F600}",
            vec![
                ibus_attribute(1, 1, 0, 2, true),
                ibus_attribute(1, 4, 1, 2, false),
                ibus_attribute(2, 0x0012_3456, 1, 3, true),
                ibus_attribute(3, 0x0065_4321, 2, 3, true),
                ibus_attribute(99, 7, 0, 1, true),
                ibus_attribute(1, 1, 7, 8, true),
                ibus_attribute(1, 0, 0, 1, true),
            ],
        );
        let params = [
            boxed_variant(text_obj),
            Param::Base(Base::Uint32(2)),
            Param::Base(Base::Boolean(true)),
        ];
        assert_eq!(
            preedit_of(&params),
            Some((
                "\u{4E2D}a\u{1F600}".to_string(),
                Some(4),
                vec![
                    CompositionAttributeRange {
                        start: 0,
                        end: 4,
                        attribute: CompositionAttribute::Underline,
                    },
                    CompositionAttributeRange {
                        start: 3,
                        end: 4,
                        attribute: CompositionAttribute::UnderlineError,
                    },
                    CompositionAttributeRange {
                        start: 3,
                        end: 8,
                        attribute: CompositionAttribute::Foreground(0x0012_3456),
                    },
                    CompositionAttributeRange {
                        start: 4,
                        end: 8,
                        attribute: CompositionAttribute::Background(0x0065_4321),
                    },
                ],
            )),
            "IBus 字符索引必须换算为 UTF-8 字节区间；非法/未知属性不得伪造"
        );
    }

    /// 值模型以 UTF-8 字节与字素边界为准；IBus `SetSurroundingText` 需要
    /// 相对窗口起点的**字符索引**，并且必须保留选区方向。
    #[test]
    fn surrounding_text_payload_uses_window_relative_character_offsets() {
        let document = "\u{524D}\u{7F00}e\u{0301}\u{4E2D}x\u{540E}";
        // "前" 0..3, "缀" 3..6, "e\u{0301}" 6..9, "中" 9..12, "x" 12..13, "后" 13..16
        assert_eq!(document.len(), 16);
        let selection = DocumentSelection::new(9, 13);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(3),
            document,
            6..16,
            selection,
            true,
            false,
            capabilities,
        )
        .expect("窗口包含完整选区且两端都是字素边界");

        let payload = surrounding_text_payload(&snapshot).expect("可编辑 surrounding 快照");
        assert_eq!(payload.text, "e\u{0301}\u{4E2D}x\u{540E}");
        assert_eq!(payload.anchor, 2, "anchor 相对窗口起点是 2 个标量");
        assert_eq!(
            payload.cursor, 4,
            "cursor 位于 x 之后，相对窗口起点是 4 个标量"
        );

        let reversed = DocumentSelection::new(13, 9);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(4),
            document,
            6..16,
            reversed,
            true,
            false,
            capabilities,
        )
        .expect("反向选区同样合法");
        let payload = surrounding_text_payload(&snapshot).expect("可编辑 surrounding 快照");
        assert_eq!(payload.anchor, 4);
        assert_eq!(payload.cursor, 2);
    }

    #[test]
    fn surrounding_text_payload_fails_closed_without_editable_or_capability() {
        let document = "e\u{0301}x";
        let selection = DocumentSelection::new(0, 3);
        let writable = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let readonly_caps = writable.with_surrounding_text(false);

        let readonly_snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..document.len(),
            selection,
            false,
            false,
            writable,
        )
        .expect("快照捕获只校验结构");
        assert!(
            surrounding_text_payload(&readonly_snapshot).is_none(),
            "只读/密码控件不得发送 surrounding-text"
        );

        let no_capability = TextStoreSnapshot::capture(
            TextStoreRevision::new(2),
            document,
            0..document.len(),
            selection,
            true,
            false,
            readonly_caps,
        )
        .expect("快照捕获只校验结构");
        assert!(
            surrounding_text_payload(&no_capability).is_none(),
            "未协商 surrounding-text 能力时不得发送"
        );
    }

    #[test]
    fn capabilities_declare_only_preedit_focus_and_surrounding() {
        assert_eq!(
            CAPS,
            IBUS_CAP_PREEDIT_TEXT | IBUS_CAP_FOCUS | IBUS_CAP_SURROUNDING_TEXT
        );
        assert_eq!(CAPS, 0b10_1001);
        assert_eq!(CAPS & (1 << 1), 0, "不声明 AUXILIARY_TEXT");
        assert_eq!(CAPS & (1 << 2), 0, "不声明未实现的 LOOKUP_TABLE");
        assert_eq!(CAPS & (1 << 4), 0, "不声明 PROPERTY");
    }

    #[test]
    fn delete_surrounding_parser_requires_exact_signed_offset_and_positive_count() {
        let valid = [Param::Base(Base::Int32(-2)), Param::Base(Base::Uint32(3))];
        assert_eq!(delete_surrounding_of(&valid), Some((-2, 3)));

        let zero = [Param::Base(Base::Int32(0)), Param::Base(Base::Uint32(0))];
        assert_eq!(delete_surrounding_of(&zero), None);

        let unsigned_offset = [Param::Base(Base::Uint32(2)), Param::Base(Base::Uint32(1))];
        assert_eq!(delete_surrounding_of(&unsigned_offset), None);

        let signed_count = [Param::Base(Base::Int32(-1)), Param::Base(Base::Int32(1))];
        assert_eq!(delete_surrounding_of(&signed_count), None);

        assert_eq!(delete_surrounding_of(&valid[..1]), None, "缺参数必须拒绝");
        let extra = [
            Param::Base(Base::Int32(-1)),
            Param::Base(Base::Uint32(1)),
            Param::Base(Base::Boolean(true)),
        ];
        assert_eq!(delete_surrounding_of(&extra), None, "多余参数必须拒绝");
    }

    fn test_snapshot(revision: u64, text: &str, cursor: usize) -> TextStoreSnapshot {
        TextStoreSnapshot::capture(
            TextStoreRevision::new(revision),
            text,
            0..text.len(),
            DocumentSelection::new(cursor, cursor),
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true),
        )
        .expect("测试快照必须合法")
    }

    fn test_context(revision: u64, text: &str, cursor: usize) -> SurroundingContext {
        let snapshot = test_snapshot(revision, text, cursor);
        let payload = surrounding_text_payload(&snapshot).expect("有效载荷");
        SurroundingContext { snapshot, payload }
    }

    fn test_ime(
        rx: std::sync::mpsc::Receiver<IbusSignal>,
        last_surrounding: Option<SurroundingContext>,
    ) -> (IbusIme, std::sync::mpsc::Receiver<Cmd>) {
        let (tx, cmd_rx) = channel();
        (
            IbusIme {
                tx,
                rx,
                ctx_path: "/test/context".to_string(),
                thread: None,
                last_surrounding,
                composition_active: false,
            },
            cmd_rx,
        )
    }

    #[test]
    fn same_surrounding_payload_refreshes_snapshot_without_duplicate_dbus_call() {
        let (evt_tx, evt_rx) = channel::<IbusSignal>();
        let (mut ime, cmd_rx) = test_ime(evt_rx, None);
        let first = test_snapshot(1, "abcd", 4);
        let second = test_snapshot(2, "abcd", 4);
        let moved = test_snapshot(3, "abcd", 2);

        ime.set_surrounding_text(Some(&first));
        match cmd_rx.try_recv().expect("首次必须发送 surrounding-text") {
            Cmd::SurroundingText {
                text,
                cursor,
                anchor,
            } => {
                assert_eq!(text, "abcd");
                assert_eq!((cursor, anchor), (4, 4));
            }
            _ => panic!("应发送 Cmd::SurroundingText"),
        }

        ime.set_surrounding_text(Some(&second));
        assert!(
            cmd_rx.try_recv().is_err(),
            "载荷相同不得重复调用 SetSurroundingText"
        );
        assert_eq!(
            ime.last_surrounding
                .as_ref()
                .expect("缓存仍存在")
                .snapshot
                .revision(),
            TextStoreRevision::new(2),
            "相同载荷仍须刷新修订号快照"
        );

        ime.set_surrounding_text(Some(&moved));
        match cmd_rx.try_recv().expect("光标变化必须重发") {
            Cmd::SurroundingText { cursor, anchor, .. } => {
                assert_eq!((cursor, anchor), (2, 2));
            }
            _ => panic!("应发送 Cmd::SurroundingText"),
        }
        drop(evt_tx);
    }

    #[test]
    fn take_events_binds_snapshot_drops_without_context_and_keeps_delete_order() {
        let snapshot = test_snapshot(5, "abcd", 4);
        let context = test_context(5, "abcd", 4);
        assert_eq!(context.snapshot, snapshot);
        let (evt_tx, evt_rx) = channel::<IbusSignal>();
        let (mut ime, _cmd_rx) = test_ime(evt_rx, Some(context));
        let preedit = IbusSignal::Preedit {
            text: "ni".to_string(),
            cursor: Some(2),
            attributes: Vec::new(),
        };
        evt_tx.send(preedit.clone()).unwrap();
        evt_tx
            .send(IbusSignal::DeleteSurroundingText {
                offset_chars: -2,
                count_chars: 1,
            })
            .unwrap();
        evt_tx.send(preedit.clone()).unwrap();
        evt_tx.send(preedit).unwrap();
        evt_tx.send(IbusSignal::Commit("你".to_string())).unwrap();

        let events = ime.take_events();
        assert_eq!(events.len(), 4, "删除分隔的相同预编辑不得被误去重");
        assert!(matches!(&events[0], crate::ime::ImeEvent::Preedit { text, .. } if text == "ni"));
        assert_eq!(
            events[1],
            crate::ime::ImeEvent::DeleteSurroundingText {
                snapshot,
                offset_chars: -2,
                count_chars: 1,
            }
        );
        assert!(matches!(&events[2], crate::ime::ImeEvent::Preedit { text, .. } if text == "ni"));
        assert_eq!(events[3], crate::ime::ImeEvent::Commit("你".to_string()));
        assert!(!ime.composition_active);

        let (evt_tx, evt_rx) = channel::<IbusSignal>();
        let (mut ime, _cmd_rx) = test_ime(evt_rx, None);
        evt_tx
            .send(IbusSignal::DeleteSurroundingText {
                offset_chars: -1,
                count_chars: 1,
            })
            .unwrap();
        assert!(
            ime.take_events().is_empty(),
            "没有 surrounding 上下文时必须丢弃删除信号"
        );
    }

    /// 显式要求真实 IBus 时，验证两个弹层上下文各自创建独立 InputContext，
    /// 且都能完成 FocusIn/FocusOut 与确定性 Drop。
    ///
    /// 普通 CI 不启动 IBus；定向验收会设置 `Y901_REQUIRE_REAL_IBUS=1`，
    /// 环境缺失时失败而不是伪造通过。
    #[test]
    fn real_ibus_contexts_are_independent_when_required() {
        if std::env::var_os("Y901_REQUIRE_REAL_IBUS").is_none() {
            eprintln!("[SKIP] 未设置 Y901_REQUIRE_REAL_IBUS；跳过真实 IBus 多上下文");
            return;
        }
        let mut first = IbusIme::connect_unfocused("libpinyin").expect("真实 IBus context A");
        let mut second = IbusIme::connect_unfocused("libpinyin").expect("真实 IBus context B");
        assert_ne!(
            first.context_path(),
            second.context_path(),
            "每个弹层必须获得不同 InputContext 对象路径"
        );
        first.focus_in();
        second.focus_in();
        std::thread::sleep(std::time::Duration::from_millis(50));
        first.focus_out();
        second.focus_out();
        assert!(
            first.shutdown_for_test(),
            "context A 必须通过 org.freedesktop.IBus.Service.Destroy 显式销毁"
        );
        assert!(
            second.shutdown_for_test(),
            "context B 必须通过 org.freedesktop.IBus.Service.Destroy 显式销毁"
        );
    }
}
