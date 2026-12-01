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

/// 我们声明的 XDND 协议版本（5 是当前标准；版本 ≥ 4 才支持 `XdndFinished` 回执）。
pub const XDND_VERSION: u32 = 5;

/// 我们接受的拖放数据格式：文件 URI 列表（`\r\n` 分隔的 `file://` URI）。
pub const MIME_URI_LIST: &str = "text/uri-list";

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
    /// 源使用的协议版本（低 8 位有效）。
    pub version: u32,
    /// 是否有 `XdndTypeList` 属性（`true` = 格式列表在属性里，`data[2..4]` 不可信）。
    pub has_type_list: bool,
}

/// 解析 `XdndEnter` 的 `data[5]`。
///
/// 规范布局：`data[0]` = 源窗口，`data[1]` = 版本（高 24 位保留），
/// `data[2..4]` = 最多三个格式原子，`data[4]` 最高位 = 是否有 type list 属性。
pub fn parse_enter(data: [u32; 5]) -> EnterInfo {
    EnterInfo {
        source: data[0],
        version: data[1] & 0xFF,
        has_type_list: (data[4] & 0x8000_0000) != 0,
    }
}

/// `XdndEnter` 里**内联**携带的格式原子（最多 3 个；没有的用 0 表示）。
///
/// 有 type list 属性时这三个值不可信，调用方应改读属性（见 [`crate::xdnd`] 的模块文档）。
pub fn inline_types(data: [u32; 5]) -> Vec<u32> {
    data[2..5 - 1]
        .iter()
        .chain(std::iter::once(&data[4]))
        .copied()
        .take(3)
        .filter(|a| *a != 0)
        .collect()
}

/// 一组格式原子里有没有我们想要的（`text/uri-list`）。
pub fn supports_uri_list(types: &[u32], uri_list_atom: u32) -> bool {
    uri_list_atom != 0 && types.contains(&uri_list_atom)
}

/// 构造 32 字节的 `XdndStatus`（目标 → 源）。
///
/// `accept` 决定源是否显示"可放下"光标；`rect` 是"占位矩形"（
/// `w`/`h` 为 0 表示不关心），源会据此避免光标闪烁。
///
/// 布局（规范 §XdndStatus）：`data[0]` = 目标窗口（我们），
/// `data[1]` = flags（bit0 = 接受，bit1 = 提供了占位矩形），
/// `data[2..3]` = 矩形 x/y，`data[4]` = 宽高各 16 位。
pub fn encode_status(
    message_type: u32,
    source: u32,
    target: u32,
    accept: bool,
    rect: Option<(i32, i32, u16, u16)>,
) -> [u8; 32] {
    let mut flags = 0u32;
    if accept {
        flags |= 1;
    }
    if rect.is_some() {
        flags |= 2;
    }
    let (x, y, w, h) = rect.unwrap_or((0, 0, 0, 0));
    let size = ((w as u32) << 16) | (h as u32);
    crate::encode::client_message_event(
        source,
        message_type,
        [target, flags, x as u32, y as u32, size],
    )
}

/// 构造 32 字节的 `XdndFinished`（目标 → 源）。
///
/// 布局（规范 §XdndFinished）：`data[0]` = 目标窗口（我们），
/// `data[1]` = bit0 表示成功，`data[2]` = 执行的动作原子（`XdndActionCopy`）。
///
/// **版本 < 5 的源不会发 `XdndFinished` 也不会等它**：那时多回一条消息没有副作用
/// （源不认识自己的协议之外的消息，会忽略）。
pub fn encode_finished(
    message_type: u32,
    source: u32,
    target: u32,
    success: bool,
    action_copy: u32,
) -> [u8; 32] {
    crate::encode::client_message_event(
        source,
        message_type,
        [target, u32::from(success), action_copy, 0, 0],
    )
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
        // data[1] 高 24 位是保留位：解析时必须只取低 8 位。
        let info = parse_enter([0x0abc, 0x00FF_0005, 0, 0, 0x8000_0000]);
        assert_eq!(info.source, 0x0abc);
        assert_eq!(info.version, 5, "版本只取低 8 位");
        assert!(info.has_type_list, "data[4] 最高位 = 有 type list 属性");
    }

    #[test]
    fn enter_without_type_list_keeps_inline_types() {
        let info = parse_enter([1, 5, 0x11, 0x22, 0x33]);
        assert!(!info.has_type_list);
        assert_eq!(
            inline_types([1, 5, 0x11, 0x22, 0x33]),
            vec![0x11, 0x22, 0x33]
        );
    }

    #[test]
    fn inline_types_drop_zero_slots() {
        // 少于 3 种格式时，空槽是 0，不能被当成有效原子。
        assert_eq!(inline_types([1, 5, 0x11, 0, 0]), vec![0x11]);
        assert!(inline_types([1, 5, 0, 0, 0]).is_empty());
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
        let ev = encode_status(0x5000, 0xAAAA, 0xBBBB, true, Some((10, -20, 300, 200)));
        assert_eq!(ev[0], 33, "事件类型必须是 ClientMessage");
        assert_eq!(ev[1], 32, "format 必须是 32");
        let word = |o: usize| u32::from_ne_bytes([ev[o], ev[o + 1], ev[o + 2], ev[o + 3]]);
        assert_eq!(word(4), 0xAAAA, "destination = 源窗口");
        assert_eq!(word(8), 0x5000, "message_type");
        assert_eq!(word(12), 0xBBBB, "data[0] = 目标窗口（我们）");
        assert_eq!(word(16) & 0b11, 0b11, "flags: 接受 + 提供占位矩形");
        assert_eq!(word(20) as i32, 10, "矩形 x");
        assert_eq!(word(24) as i32, -20, "矩形 y（可为负）");
        assert_eq!(word(28) >> 16, 300, "矩形宽");
        assert_eq!(word(28) & 0xFFFF, 200, "矩形高");
    }

    #[test]
    fn status_without_rect_only_sets_accept_flag() {
        let ev = encode_status(1, 2, 3, true, None);
        let flags = u32::from_ne_bytes([ev[16], ev[17], ev[18], ev[19]]);
        assert_eq!(flags, 1, "只置 bit0");
        let size = u32::from_ne_bytes([ev[28], ev[29], ev[30], ev[31]]);
        assert_eq!(size, 0, "不提供矩形时宽高必须为 0");
    }

    #[test]
    fn status_reject_clears_accept_flag() {
        let ev = encode_status(1, 2, 3, false, None);
        let flags = u32::from_ne_bytes([ev[16], ev[17], ev[18], ev[19]]);
        assert_eq!(flags, 0, "拒绝时 flags 必须是 0");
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
}
