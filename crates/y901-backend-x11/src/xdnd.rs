//! **XDND（X11 拖放）接收端**：协议常量、纯函数解析与事件构造。
//!
//! ## 为什么 Linux 侧一直缺"拖文件进来"
//!
//! Win32 有 `WM_DROPFILES`（系统直接给路径列表），X11 **没有对应的核心协议**：
//! 拖放是 freedesktop 的 **XDND** 约定，靠 `ClientMessage` + `Selection` 两次往返完成。
//! 因此这块必须自己实现，不能"调个 API"。
//!
//! ## 接收一次拖放要走的四步
//!
//! ```text
//!  drag source                    我们的窗口
//!  ─────────────                  ──────────
//!   ① XdndEnter      ──────────▶  记下源窗口与支持的格式（`text/uri-list`？）
//!   ② XdndPosition   ──────────▶  回 XdndStatus（接受/拒绝 + 占位矩形）
//!   ③ XdndDrop       ──────────▶  ConvertSelection(XdndSelection → text/uri-list)
//!                    ◀──────────  SelectionNotify（数据已写进我们的属性）
//!                                  读属性 → 解析 URI 列表 → 发 FileDrop
//!                    ◀──────────  XdndFinished（告诉源：成功/失败）
//! ```
//!
//! ## 本模块的边界
//!
//! 这里只做**与连接无关**的部分：常量、URI 列表解析、`XdndStatus` / `XdndFinished`
//! 的 32 字节事件构造。真正的收发在 `window.rs`（需要 `Connection`）。
//! 这样切分的好处是：**解析与字节布局能在没有 X 服务器的机器上单测**（Windows 上就跑）。
//!
//! 参考：freedesktop.org《XDND Protocol》（版本 5）。

use std::time::{Duration, Instant};

/// 我们声明的 XDND 协议版本（5 是当前标准；版本 ≥ 4 才支持 `XdndFinished` 回执）。
pub const XDND_VERSION: u32 = 5;

/// 我们接受的拖放数据格式：文件 URI 列表（`\r\n` 分隔的 `file://` URI）。
pub const MIME_URI_LIST: &str = "text/uri-list";

/// 没有进入 drop 阶段时，空闲会话的兜底清理上限。
///
/// 指针停在目标窗口上不动时，源不会持续发 `XdndPosition`；不能按短超时
/// 取消，否则用户停一会儿再松手就会丢 drop。新会话的 `XdndEnter` 会立即
/// 替换旧会话，这里只负责最终回收失去源的空闲状态。
pub(crate) const XDND_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// `XdndDrop` 到 `SelectionNotify` 的等待上限。
///
/// 源可能崩溃、拒绝转换或永远不回 SelectionNotify；没有上限会让 sentinel
/// 状态和隐藏 requestor 窗口永久残留。
pub(crate) const XDND_DROP_TIMEOUT: Duration = Duration::from_secs(5);

/// XDND 隐藏 requestor 窗口的 XID 偏移起点。
///
/// 主窗口连接已占用 `0x01`/`0x02`、`0x10..0x18`（MIT-SHM）和 `0x20`
/// （光标字体）；从 `0x40` 开始按 0x40 步进轮换，避免与这些资源冲突。
#[cfg(any(unix, test))]
pub(crate) const XDND_REQUESTOR_OFFSET_START: u32 = 0x40;

/// XDND 用到的原子名（由 `window.rs` 在启动时 intern）。
///
/// 为什么集中列在这里：intern 失败要在**一处**报清楚，而不是散落在事件处理里。
pub mod atom_name {
    /// 窗口属性：声明"我能接收拖放"，值是协议版本。
    pub const AWARE: &[u8] = b"XdndAware";
    /// 源 → 目标：拖入窗口。
    pub const ENTER: &[u8] = b"XdndEnter";
    /// 源 → 目标：指针位置变化。
    pub const POSITION: &[u8] = b"XdndPosition";
    /// 目标 → 源：接受/拒绝。
    pub const STATUS: &[u8] = b"XdndStatus";
    /// 源 → 目标：放下。
    pub const DROP: &[u8] = b"XdndDrop";
    /// 源 → 目标：拖出窗口 / 取消本次拖放。
    pub const LEAVE: &[u8] = b"XdndLeave";
    /// 目标 → 源：完成回执。
    pub const FINISHED: &[u8] = b"XdndFinished";
    /// 源拥有的 selection：目标通过它取数据。
    pub const SELECTION: &[u8] = b"XdndSelection";
    /// `XdndEnter` 的附加属性名：多于 3 种格式时，完整列表在这个属性里。
    pub const TYPE_LIST: &[u8] = b"XdndTypeList";
    /// 我们请求的数据格式原子名。
    pub const URI_LIST: &[u8] = b"text/uri-list";
    /// `XdndFinished` 里回填的动作：copy。
    pub const ACTION_COPY: &[u8] = b"XdndActionCopy";
}

/// `XdndEnter` 的解析结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnterInfo {
    /// 拖放源窗口（后续 `XdndStatus` / `XdndFinished` 都发给它）。
    pub source: u32,
    /// 源使用的协议版本（`data[1]` 高 8 位）。
    pub version: u32,
    /// 是否有 `XdndTypeList` 属性（`true` = 格式列表在属性里，`data[2..4]` 不可信）。
    pub has_type_list: bool,
}

/// 解析 `XdndEnter` 的 `data[5]`。
///
/// 规范布局：`data[0]` = 源窗口，`data[1]` 高 8 位 = 协议版本、bit 0 =
/// `XdndTypeList` 标志，其余位保留；`data[2..=4]` = 最多三个格式原子。
pub fn parse_enter(data: [u32; 5]) -> EnterInfo {
    EnterInfo {
        source: data[0],
        version: (data[1] >> 24) & 0xFF,
        has_type_list: (data[1] & 1) != 0,
    }
}

/// `XdndEnter` 里**内联**携带的格式原子（最多 3 个；没有的用 0 表示）。
///
/// 有 type list 属性时这三个值不可信，调用方应改读属性（见 [`crate::xdnd`] 的模块文档）。
pub fn inline_types(data: [u32; 5]) -> Vec<u32> {
    [data[2], data[3], data[4]]
        .into_iter()
        .filter(|a| *a != 0)
        .collect()
}

/// `XdndPosition` 的解析结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct PositionInfo {
    /// 拖放源窗口。
    pub source: u32,
    /// 根窗口坐标（`data[2]` 高 16 位 = x，低 16 位 = y）。
    pub root: (i16, i16),
    /// 取数据用的时间戳。
    pub time: u32,
    /// 源请求的 action 原子。
    pub action: u32,
}

/// 解析 `XdndPosition` 的 `data[5]`。
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn parse_position(data: [u32; 5]) -> PositionInfo {
    PositionInfo {
        source: data[0],
        root: (
            (data[2] >> 16) as u16 as i16,
            (data[2] & 0xFFFF) as u16 as i16,
        ),
        time: data[3],
        action: data[4],
    }
}

/// X11 服务器时间戳是否不早于 `previous`。
///
/// X11 时间戳是 32 位毫秒计数并会回绕；用有符号差比较，可正确处理回绕。
/// `0` 是 `CurrentTime`（未知时间），不能据此判定陈旧，保守接受。
pub(crate) fn x11_time_is_not_older(candidate: u32, previous: u32) -> bool {
    candidate == 0 || previous == 0 || (candidate.wrapping_sub(previous) as i32) >= 0
}

/// 一次等待 `SelectionNotify` 的请求身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingDrop {
    /// 本次 drop 专用的隐藏 requestor 窗口。
    pub requestor: u32,
    /// `XdndDrop` 携带的时间戳（继续传给 `ConvertSelection`）。
    pub time: u32,
    /// 放弃等待并回复 `XdndFinished(false)` 的最后期限。
    pub deadline: Instant,
}

/// 需要通知源失败并销毁隐藏 requestor 的一次 drop。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DroppedRequest {
    pub source: u32,
    pub version: u32,
    pub requestor: u32,
}

/// `XdndPosition` 的会话处理结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PositionResponse {
    /// 来源不匹配、时间戳陈旧或正在等待 drop 数据；不更新状态也不回执。
    Ignore,
    /// 应发送 `XdndStatus`；`accepted` 决定 accept 位与 action 字段。
    Respond { accepted: bool },
}

/// `XdndDrop` 的会话处理结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropDecision {
    /// 没有匹配会话、来源不匹配或已有待完成 drop。
    Ignore,
    /// 格式/action 不允许，或 drop 时间戳比已接受的位置更旧。
    Fail { source: u32, version: u32 },
    /// 允许发起 `ConvertSelection`，调用方需创建 requestor 并登记 pending。
    Request {
        source: u32,
        version: u32,
        time: u32,
    },
}

/// 会话超时清理结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExpireOutcome {
    /// 尚未超时。
    None,
    /// 空闲会话已过期，调用方丢弃整个会话即可，无需协议回执。
    SessionExpired,
    /// drop 等待超时，调用方必须回复失败并销毁 requestor 窗口。
    PendingDropExpired(DroppedRequest),
}

/// 一次 XDND 拖放会话的状态机（与 X 连接无关，可跨平台单测）。
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct Session {
    source: u32,
    version: u32,
    accept: bool,
    action_copy: bool,
    drop_pos: (f32, f32),
    last_position_time: Option<u32>,
    last_activity: Instant,
    pending_drop: Option<PendingDrop>,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl Session {
    pub(crate) fn new(info: EnterInfo, accept: bool, now: Instant) -> Self {
        Self {
            source: info.source,
            version: info.version,
            accept,
            // v0/v1 没有 action 字段，默认就是 copy。
            action_copy: info.version < 2,
            drop_pos: (0.0, 0.0),
            last_position_time: None,
            last_activity: now,
            pending_drop: None,
        }
    }

    pub(crate) fn source(&self) -> u32 {
        self.source
    }

    pub(crate) fn version(&self) -> u32 {
        self.version
    }

    pub(crate) fn drop_pos(&self) -> (f32, f32) {
        self.drop_pos
    }

    pub(crate) fn set_drop_pos(&mut self, pos: (f32, f32)) {
        self.drop_pos = pos;
    }

    pub(crate) fn pending_drop(&self) -> Option<PendingDrop> {
        self.pending_drop
    }

    /// 处理 `XdndPosition`；陈旧的时间戳必须先于坐标/action 更新被拒绝，
    /// 否则乱序消息会让 drop 落在旧位置。
    pub(crate) fn position(
        &mut self,
        info: PositionInfo,
        now: Instant,
        action_copy_atom: u32,
    ) -> PositionResponse {
        if self.pending_drop.is_some() || info.source != self.source {
            return PositionResponse::Ignore;
        }
        if self
            .last_position_time
            .is_some_and(|previous| !x11_time_is_not_older(info.time, previous))
        {
            return PositionResponse::Ignore;
        }
        if info.time != 0 {
            self.last_position_time = Some(info.time);
        }
        self.last_activity = now;
        self.action_copy = self.version < 2 || info.action == action_copy_atom;
        PositionResponse::Respond {
            accepted: self.accept && self.action_copy,
        }
    }

    /// 校验 `XdndDrop` 是否仍属于当前会话且可以继续请求数据。
    pub(crate) fn prepare_drop(&mut self, source: u32, time: u32, now: Instant) -> DropDecision {
        if self.pending_drop.is_some() || source != self.source {
            return DropDecision::Ignore;
        }
        if !(self.accept && self.action_copy) {
            return DropDecision::Fail {
                source: self.source,
                version: self.version,
            };
        }
        if self
            .last_position_time
            .is_some_and(|previous| time != 0 && !x11_time_is_not_older(time, previous))
        {
            return DropDecision::Fail {
                source: self.source,
                version: self.version,
            };
        }
        self.last_activity = now;
        DropDecision::Request {
            source: self.source,
            version: self.version,
            time,
        }
    }

    /// 登记已发出的 `ConvertSelection` 请求。成功返回 `true`。
    pub(crate) fn start_drop(
        &mut self,
        source: u32,
        requestor: u32,
        time: u32,
        now: Instant,
    ) -> bool {
        if self.pending_drop.is_some() || source != self.source || requestor == 0 {
            return false;
        }
        self.pending_drop = Some(PendingDrop {
            requestor,
            time,
            deadline: now + XDND_DROP_TIMEOUT,
        });
        true
    }

    /// 清理待完成 drop，返回其 requestor；`SelectionNotify` 或失败路径使用。
    pub(crate) fn take_pending_drop(&mut self) -> Option<PendingDrop> {
        self.pending_drop.take()
    }

    pub(crate) fn expire(&mut self, now: Instant) -> ExpireOutcome {
        if let Some(pending) = self.pending_drop {
            if now >= pending.deadline {
                self.pending_drop = None;
                return ExpireOutcome::PendingDropExpired(DroppedRequest {
                    source: self.source,
                    version: self.version,
                    requestor: pending.requestor,
                });
            }
            return ExpireOutcome::None;
        }
        if now.saturating_duration_since(self.last_activity) >= XDND_SESSION_IDLE_TIMEOUT {
            return ExpireOutcome::SessionExpired;
        }
        ExpireOutcome::None
    }
}

/// 为本轮 drop 分配新的隐藏 requestor XID。
///
/// 每次 drop 使用不同 requestor，迟到的 `SelectionNotify` 即使仍被留在
/// socket 队列中，也会因 requestor 不匹配被忽略，不会结束下一次拖放。
#[cfg(any(unix, test))]
pub(crate) fn next_requestor_window_id(base: u32, mask: u32, next_offset: &mut u32) -> u32 {
    let start = XDND_REQUESTOR_OFFSET_START;
    let limit = (mask & !0x3f).max(start);
    let offset = (*next_offset).clamp(start, limit);
    let mut next = offset.saturating_add(0x40);
    if next >= limit {
        next = start;
    }
    *next_offset = next;
    base | (offset & mask)
}

/// 一组格式原子里有没有我们想要的（`text/uri-list`）。
pub fn supports_uri_list(types: &[u32], uri_list_atom: u32) -> bool {
    uri_list_atom != 0 && types.contains(&uri_list_atom)
}

/// 构造 32 字节的 `XdndStatus`（目标 → 源）。
///
/// `accept` 决定源是否显示"可放下"光标；`rect` 是"占位矩形"（
/// `w`/`h` 为 0 表示不关心），源会据此避免光标闪烁。该兼容入口不携带
/// action 原子；实际 XDND 会话使用 [`encode_status_with_action`]。
///
/// 布局（规范 §XdndStatus）：`data[0]` = 目标窗口（我们），
/// `data[1]` = flags（bit0 = 接受，bit1 = 继续接收 position），
/// `data[2]` = `(x << 16) | y`，`data[3]` = `(w << 16) | h`，`data[4]` =
/// 接受的动作原子。
pub fn encode_status(
    message_type: u32,
    source: u32,
    target: u32,
    accept: bool,
    rect: Option<(i32, i32, u16, u16)>,
) -> [u8; 32] {
    encode_status_with_action(message_type, source, target, accept, accept, rect, 0)
}

/// 构造带显式 action 与 position 偏好的 `XdndStatus`。
///
/// 空矩形 `(0, 0, 0, 0)` 表示源在鼠标移动时可以继续发送 `XdndPosition`；
/// 拒绝时应把 `action` 设为 0（`None`）。
pub fn encode_status_with_action(
    message_type: u32,
    source: u32,
    target: u32,
    accept: bool,
    want_position: bool,
    rect: Option<(i32, i32, u16, u16)>,
    action: u32,
) -> [u8; 32] {
    let mut flags = 0u32;
    if accept {
        flags |= 1;
    }
    if want_position {
        flags |= 2;
    }
    let (x, y, w, h) = rect.unwrap_or((0, 0, 0, 0));
    let position = (((x as i16 as u16) as u32) << 16) | (y as i16 as u16) as u32;
    let size = ((w as u32) << 16) | (h as u32);
    crate::encode::client_message_event(
        source,
        message_type,
        [target, flags, position, size, action],
    )
}

/// 构造 32 字节的 `XdndFinished`（目标 → 源）。
///
/// 布局（规范 §XdndFinished）：`data[0]` = 目标窗口（我们），
/// `data[1]` = bit0 表示成功，`data[2]` = 执行的动作原子；失败时动作必须是
/// `None`（0）。
///
/// 该入口按 v5 布局编码；v2..=4 的旧源会忽略新增字段，见
/// `encode_finished_for_version`。
pub fn encode_finished(
    message_type: u32,
    source: u32,
    target: u32,
    success: bool,
    action_copy: u32,
) -> [u8; 32] {
    let action = if success { action_copy } else { 0 };
    crate::encode::client_message_event(
        source,
        message_type,
        [target, u32::from(success), action, 0, 0],
    )
}

/// 按源协议版本编码 `XdndFinished`。
///
/// `XdndFinished` 从 v2 开始存在；v5 才定义 success/action 字段，因此旧源
/// 只收到全零的保留字段。v0/v1 没有完成回执，返回 `None`。
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn encode_finished_for_version(
    message_type: u32,
    source: u32,
    target: u32,
    version: u32,
    success: bool,
    action_copy: u32,
) -> Option<[u8; 32]> {
    if version < 2 {
        return None;
    }
    if version < 5 {
        return Some(crate::encode::client_message_event(
            source,
            message_type,
            [target, 0, 0, 0, 0],
        ));
    }
    Some(encode_finished(
        message_type,
        source,
        target,
        success,
        action_copy,
    ))
}

/// **百分号解码**（URI → 字节）。
///
/// 只处理 `%XX`；非法序列（`%` 后面不是两位十六进制）原样保留 —— 宁可得到一个
/// 带 `%` 的路径，也不要静默丢掉整条 URI。
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1]);
            let lo = hex_val(bytes[i + 2]);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    // URI 里的一般是 UTF-8；非法字节用替换字符（路径仍然可读，不会整条丢掉）。
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 解析 `text/uri-list` 载荷（RFC 2483）。
///
/// 规则（逐条都有单测）：
/// 1. 行分隔符 `\r\n` 或 `\n`；
/// 2. `#` 开头是注释，忽略；
/// 3. 只接受 `file://` 形式；**主机部分必须为空或 `localhost`**
///    （`file://server/share` 是远程挂载，本机不保证可读，丢弃；
///    `http://…` 之类不是文件路径，丢弃）；
/// 4. 百分号解码。
///
/// 返回**字符串路径**而不是 `PathBuf`：`PathBuf` 在非 unix 平台的语义不同，
/// 而本模块要能在 Windows 上跑单测。调用方（`window.rs`）再转成 `PathBuf`。
pub fn parse_uri_list(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    for raw in text.split(['\r', '\n']) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("file://") else {
            continue; // 非文件 URI
        };
        // `file:///path` → host 为空；`file://localhost/path` → host = localhost。
        let (host, path) = match rest.find('/') {
            Some(pos) => (&rest[..pos], &rest[pos..]),
            None => (rest, ""), // 没有路径部分：不是有效文件
        };
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            continue; // 远程主机：本机不保证能读
        }
        if path.is_empty() {
            continue;
        }
        out.push(percent_decode(path));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- XdndEnter 解析 ----

    #[test]
    fn enter_reports_source_version_and_type_list_flag() {
        // data[1] 高 8 位 = 版本，bit 0 = XdndTypeList，其余位保留。
        let info = parse_enter([0x0abc, (5 << 24) | 1, 0x11, 0x22, 0x33]);
        assert_eq!(info.source, 0x0abc);
        assert_eq!(info.version, 5, "版本必须取自 data[1] 高 8 位");
        assert!(info.has_type_list, "data[1] bit 0 = 有 type list 属性");

        let info = parse_enter([0x0abc, (4 << 24) | 0x00FF_FFFE, 0, 0, 0]);
        assert_eq!(info.version, 4);
        assert!(!info.has_type_list, "保留位不得被误判为 type list 标志");
    }

    #[test]
    fn enter_without_type_list_keeps_inline_types() {
        let info = parse_enter([1, 5 << 24, 0x11, 0x22, 0x33]);
        assert!(!info.has_type_list);
        assert_eq!(
            inline_types([1, 5 << 24, 0x11, 0x22, 0x33]),
            vec![0x11, 0x22, 0x33]
        );
    }

    #[test]
    fn inline_types_drop_zero_slots() {
        // 少于 3 种格式时，空槽是 0，不能被当成有效原子。
        assert_eq!(inline_types([1, 5 << 24, 0x11, 0, 0]), vec![0x11]);
        assert!(inline_types([1, 5 << 24, 0, 0, 0]).is_empty());
    }

    #[test]
    fn supports_uri_list_matches_exact_atom() {
        assert!(supports_uri_list(&[7, 9], 9));
        assert!(!supports_uri_list(&[7, 9], 8));
        // 原子 0 是"还没 intern 成功"：不能因为列表里有 0 就误判支持。
        assert!(!supports_uri_list(&[0], 0));
    }

    // ---- XdndStatus 字节布局 ----

    #[test]
    fn status_encodes_accept_and_rect() {
        let ev = encode_status_with_action(
            0x5000,
            0xAAAA,
            0xBBBB,
            true,
            true,
            Some((10, -20, 300, 200)),
            0xC0DE,
        );
        assert_eq!(ev[0], 33, "事件类型必须是 ClientMessage");
        assert_eq!(ev[1], 32, "format 必须是 32");
        let word = |o: usize| u32::from_ne_bytes([ev[o], ev[o + 1], ev[o + 2], ev[o + 3]]);
        assert_eq!(word(4), 0xAAAA, "destination = 源窗口");
        assert_eq!(word(8), 0x5000, "message_type");
        assert_eq!(word(12), 0xBBBB, "data[0] = 目标窗口（我们）");
        assert_eq!(word(16) & 0b11, 0b11, "flags: 接受 + 继续接收 position");
        assert_eq!(word(20) >> 16, 10, "data[2] 高 16 位 = 矩形 x");
        assert_eq!(
            (word(20) & 0xFFFF) as u16 as i16,
            -20,
            "data[2] 低 16 位 = 矩形 y"
        );
        assert_eq!(word(24) >> 16, 300, "data[3] 高 16 位 = 矩形宽");
        assert_eq!(word(24) & 0xFFFF, 200, "data[3] 低 16 位 = 矩形高");
        assert_eq!(word(28), 0xC0DE, "data[4] = 接受的动作原子");
    }

    #[test]
    fn status_without_rect_uses_empty_rect_and_accept_action() {
        let ev = encode_status_with_action(1, 2, 3, true, true, None, 0xC0DE);
        let flags = u32::from_ne_bytes([ev[16], ev[17], ev[18], ev[19]]);
        assert_eq!(flags, 3, "接受并希望继续接收 position");
        let position = u32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
        let size = u32::from_ne_bytes([ev[24], ev[25], ev[26], ev[27]]);
        let action = u32::from_ne_bytes([ev[28], ev[29], ev[30], ev[31]]);
        assert_eq!((position, size), (0, 0), "不提供矩形时必须是空矩形");
        assert_eq!(action, 0xC0DE);
    }

    #[test]
    fn status_reject_clears_accept_flag() {
        let ev = encode_status_with_action(1, 2, 3, false, true, None, 0);
        let flags = u32::from_ne_bytes([ev[16], ev[17], ev[18], ev[19]]);
        assert_eq!(flags, 2, "拒绝时不置 accept，但仍可请求后续 position");
        let action = u32::from_ne_bytes([ev[28], ev[29], ev[30], ev[31]]);
        assert_eq!(action, 0, "拒绝时 action 必须是 None");
    }

    #[test]
    fn legacy_status_wrapper_packs_fields_without_action() {
        let ev = encode_status(1, 2, 3, true, None);
        let flags = u32::from_ne_bytes([ev[16], ev[17], ev[18], ev[19]]);
        let action = u32::from_ne_bytes([ev[28], ev[29], ev[30], ev[31]]);
        assert_eq!(flags, 3);
        assert_eq!(action, 0);
    }

    #[test]
    fn position_parses_root_coordinates_timestamp_and_action() {
        let packed = ((1234u32) << 16) | (-56i16 as u16 as u32);
        let info = parse_position([0x1234, 0, packed, 0xDEAD_BEEF, 0xC0DE]);
        assert_eq!(info.source, 0x1234);
        assert_eq!(info.root, (1234, -56));
        assert_eq!(info.time, 0xDEAD_BEEF);
        assert_eq!(info.action, 0xC0DE);
    }

    // ---- XdndFinished ----

    #[test]
    fn finished_reports_success_and_action() {
        let ev = encode_finished(0x6000, 0xAAAA, 0xBBBB, true, 0xC0DE);
        let word = |o: usize| u32::from_ne_bytes([ev[o], ev[o + 1], ev[o + 2], ev[o + 3]]);
        assert_eq!(word(4), 0xAAAA, "destination = 源窗口");
        assert_eq!(word(8), 0x6000, "message_type");
        assert_eq!(word(12), 0xBBBB, "data[0] = 目标窗口");
        assert_eq!(word(16), 1, "data[1] 低 bit = 成功");
        assert_eq!(word(20), 0xC0DE, "data[2] = action 原子");
    }

    #[test]
    fn finished_failure_sets_zero() {
        let ev = encode_finished(1, 2, 3, false, 0);
        let word = |o: usize| u32::from_ne_bytes([ev[o], ev[o + 1], ev[o + 2], ev[o + 3]]);
        assert_eq!(word(16), 0);
        assert_eq!(word(20), 0, "失败时 action 必须是 None");
    }

    #[test]
    fn finished_is_version_gated_and_clears_v5_fields_for_old_sources() {
        assert!(encode_finished_for_version(1, 2, 3, 1, true, 0xC0DE).is_none());

        let legacy = encode_finished_for_version(1, 2, 3, 2, true, 0xC0DE).unwrap();
        let word =
            |ev: &[u8; 32], o: usize| u32::from_ne_bytes([ev[o], ev[o + 1], ev[o + 2], ev[o + 3]]);
        assert_eq!(word(&legacy, 12), 3);
        assert_eq!(word(&legacy, 16), 0);
        assert_eq!(word(&legacy, 20), 0);

        let modern = encode_finished_for_version(1, 2, 3, 5, false, 0xC0DE).unwrap();
        assert_eq!(word(&modern, 16), 0);
        assert_eq!(word(&modern, 20), 0);
    }

    // ---- 百分号解码 ----

    #[test]
    fn percent_decode_handles_utf8_and_plus() {
        // `%2B` = '+'，不能被当成空格（URI 列表不用 form 编码）。
        assert_eq!(percent_decode("%2B"), "+");
        // 中文路径：UTF-8 三字节 → 百分号编码。
        assert_eq!(percent_decode("%E4%BD%A0.txt"), "你.txt");
        assert_eq!(percent_decode("%2F"), "/", "转义后的斜杠要还原");
    }

    #[test]
    fn percent_decode_keeps_invalid_sequences() {
        // 非法序列不吞字符：宁可留下 `%`，也不要静默丢整条路径。
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%4"), "%4");
    }

    // ---- URI 列表解析 ----

    #[test]
    fn parses_crlf_separated_file_uris() {
        let payload = b"file:///tmp/a.txt\r\nfile:///tmp/b%20c.txt\r\n";
        assert_eq!(
            parse_uri_list(payload),
            vec!["/tmp/a.txt".to_string(), "/tmp/b c.txt".to_string()]
        );
    }

    #[test]
    fn parses_with_lf_only_and_comments() {
        let payload = b"# comment\nfile:///tmp/x\n\n";
        assert_eq!(parse_uri_list(payload), vec!["/tmp/x".to_string()]);
    }

    #[test]
    fn accepts_localhost_host_form() {
        assert_eq!(
            parse_uri_list(b"file://localhost/tmp/y"),
            vec!["/tmp/y".to_string()]
        );
    }

    /// 远程主机与 http 链接必须被丢掉 —— 拿一个 `server/share` 当本地路径会读失败，
    /// 静默产生"拖进去什么都没发生"的体验。
    #[test]
    fn rejects_remote_hosts_and_non_file_uris() {
        assert!(parse_uri_list(b"file://server/share/a.txt").is_empty());
        assert!(parse_uri_list(b"http://example.com/a.txt").is_empty());
        assert!(parse_uri_list(b"file://").is_empty());
    }

    #[test]
    fn garbage_input_yields_nothing_and_never_panics() {
        assert!(parse_uri_list(b"").is_empty());
        assert!(parse_uri_list(b"\x00\xff\xfe").is_empty());
        assert!(parse_uri_list(b"file:///\x00bad").len() <= 1); // 不 panic 即可
    }

    // ---- XDND 会话状态机 ----

    fn new_session(now: Instant) -> Session {
        Session::new(
            EnterInfo {
                source: 0x100,
                version: 5,
                has_type_list: false,
            },
            true,
            now,
        )
    }

    fn position(source: u32, time: u32, action: u32) -> PositionInfo {
        PositionInfo {
            source,
            root: (10, 20),
            time,
            action,
        }
    }

    #[test]
    fn x11_time_order_handles_wraparound_and_current_time() {
        assert!(x11_time_is_not_older(101, 100));
        assert!(x11_time_is_not_older(100, 100));
        assert!(!x11_time_is_not_older(99, 100));

        assert!(
            x11_time_is_not_older(5, u32::MAX - 5),
            "wrap must stay fresh"
        );
        assert!(
            !x11_time_is_not_older(u32::MAX - 5, 5),
            "reverse wrap is stale"
        );

        assert!(
            x11_time_is_not_older(0, 100),
            "CurrentTime cannot prove staleness"
        );
        assert!(
            x11_time_is_not_older(100, 0),
            "unknown previous time is accepted"
        );
    }

    #[test]
    fn position_rejects_older_timestamps_before_updating_action() {
        let t0 = Instant::now();
        let mut session = new_session(t0);
        assert_eq!(
            session.position(position(0x100, 500, 7), t0, 7),
            PositionResponse::Respond { accepted: true }
        );
        assert_eq!(
            session.position(position(0x100, 450, 9), t0, 7),
            PositionResponse::Ignore
        );
        assert_eq!(
            session.position(position(0x100, 500, 9), t0, 7),
            PositionResponse::Respond { accepted: false },
            "被拒绝的旧 position 不能覆盖 action 状态"
        );
        assert_eq!(
            session.position(position(0x100, 600, 7), t0, 7),
            PositionResponse::Respond { accepted: true }
        );
        assert_eq!(
            session.position(position(0x999, 700, 7), t0, 7),
            PositionResponse::Ignore,
            "其他源的 position 必须忽略"
        );
    }

    #[test]
    fn drop_rejects_stale_timestamp_and_unsupported_action() {
        let t0 = Instant::now();
        let mut session = new_session(t0);
        assert_eq!(
            session.position(position(0x100, 100, 7), t0, 7),
            PositionResponse::Respond { accepted: true }
        );
        assert_eq!(
            session.prepare_drop(0x100, 90, t0),
            DropDecision::Fail {
                source: 0x100,
                version: 5
            },
            "drop 时间不能早于已经接受的位置"
        );

        assert_eq!(
            session.position(position(0x100, 200, 8), t0, 7),
            PositionResponse::Respond { accepted: false }
        );
        assert_eq!(
            session.prepare_drop(0x100, 210, t0),
            DropDecision::Fail {
                source: 0x100,
                version: 5
            }
        );

        assert_eq!(
            session.prepare_drop(0x999, 210, t0),
            DropDecision::Ignore,
            "其他源的 drop 不得结束当前会话"
        );
    }

    #[test]
    fn legacy_source_defaults_to_copy_without_action_atom() {
        let now = Instant::now();
        let mut session = Session::new(
            EnterInfo {
                source: 0x100,
                version: 1,
                has_type_list: false,
            },
            true,
            now,
        );
        assert_eq!(
            session.position(position(0x100, 0, 0), now, 7),
            PositionResponse::Respond { accepted: true }
        );
        assert_eq!(
            session.prepare_drop(0x100, 0, now),
            DropDecision::Request {
                source: 0x100,
                version: 1,
                time: 0
            }
        );
    }

    #[test]
    fn pending_drop_is_single_shot_and_expires_with_receipt() {
        let t0 = Instant::now();
        let mut session = new_session(t0);
        assert!(session.start_drop(0x100, 0x4040, 123, t0));
        assert_eq!(
            session.position(position(0x100, 130, 7), t0, 7),
            PositionResponse::Ignore,
            "等待 SelectionNotify 时不得用 position 改写 drop 状态"
        );
        assert_eq!(
            session.prepare_drop(0x100, 123, t0),
            DropDecision::Ignore,
            "同一次 drop 不能被重复发起"
        );
        assert_eq!(
            session.expire(t0 + XDND_DROP_TIMEOUT),
            ExpireOutcome::PendingDropExpired(DroppedRequest {
                source: 0x100,
                version: 5,
                requestor: 0x4040
            })
        );
        assert_eq!(session.pending_drop(), None);
        assert_eq!(
            session.expire(t0 + XDND_DROP_TIMEOUT + Duration::from_millis(1)),
            ExpireOutcome::None,
            "已过期的 pending drop 只回执一次"
        );
    }

    #[test]
    fn idle_session_expires_without_changing_pending_drop_timeout() {
        let t0 = Instant::now();
        let mut session = new_session(t0);
        assert_eq!(
            session.expire(t0 + XDND_SESSION_IDLE_TIMEOUT - Duration::from_millis(1)),
            ExpireOutcome::None
        );
        assert_eq!(
            session.expire(t0 + XDND_SESSION_IDLE_TIMEOUT),
            ExpireOutcome::SessionExpired
        );
    }

    #[test]
    fn requestor_window_ids_rotate_inside_the_client_mask() {
        let base = 0x2000;
        let mask = 0x1F_FFFF;
        let mut next = XDND_REQUESTOR_OFFSET_START;
        let first = next_requestor_window_id(base, mask, &mut next);
        let second = next_requestor_window_id(base, mask, &mut next);
        assert_ne!(first, second);
        assert_eq!(first, base | XDND_REQUESTOR_OFFSET_START);
        assert_eq!(second, base | (XDND_REQUESTOR_OFFSET_START + 0x40));
        assert_eq!(first & !mask, base & !mask);

        let mut near_end = mask & !0x3f;
        let last = next_requestor_window_id(base, mask, &mut near_end);
        let wrapped = next_requestor_window_id(base, mask, &mut near_end);
        assert_ne!(last, wrapped);
        assert_eq!(wrapped, base | XDND_REQUESTOR_OFFSET_START);
    }
}
