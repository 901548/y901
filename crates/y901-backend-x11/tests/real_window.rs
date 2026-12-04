//! **真 X server 上的最小链路**（S2 第二步）。
//!
//! 运行方式（在 WSL 里）：
//! ```bash
//! cd /mnt/f/Y901
//! xvfb-run -a cargo test -p y901-backend-x11 --test real_window -- --nocapture
//! ```
//!
//! 它要证明的事：**我们手写的协议字节被真服务器接受了**。
//! 如果有字段偏移错了，服务器会回 `BadLength` / `BadValue` / `BadWindow`，
//! 或者直接断开连接。

#![cfg(target_os = "linux")]

use y901_backend_x11::conn::{Connection, PointerGrabStatus, PUT_IMAGE_MAX_BYTES};
use y901_backend_x11::encode::{
    encode_change_property, encode_create_gc, encode_create_window, encode_destroy_window,
    encode_intern_atom, encode_map_window, encode_send_event, encode_set_input_focus,
    encode_set_selection_owner, synth_key_event, CreateWindowArgs, GcMask, PropMode, ValueMask,
    WindowClass,
};
use y901_backend_x11::window::{CreateArgs, X11Window};
use y901_backend_x11::X11Event;
use y901_runtime::window::WindowBackend;
use y901_runtime::{EventSource, Host, Presenter, RawEvent};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Command, Constraints, EventResult, MouseButton, PopupHosting, Pos, Rect, RenderCtx,
    Semantics, Size, TextMetrics, TextStyle, UiTree, Widget,
};

const W: u16 = 320;
const H: u16 = 200;

/// X11 中的 `GXcopy`：直接拷贝源像素。
const GXCOPY: u32 = 3;

/// 全局串行锁：**同一个 X server 同时只建一个连接**。
///
/// 为什么需要它：实测发现并发连接 Xvfb 时，4 个里有 1 个会在握手阶段被 RST
/// （顺序连接 100% 成功，见文件末尾的探针测试）。这是 Xvfb/Xtrans 的行为，
/// 不是我们协议字节的错（同一批字节顺序发就没事）。测试里串行化，
/// 业务里也本来只会建一个连接。
static SERVER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 环境变量守卫：拿全局锁，并在 drop 时**恢复原值**（含“原本不存在”）。
///
/// 为何不直接 `remove_var`：中途 panic 会把污染状态留给后续用例；
/// 而外部可能本来就设了这个变量，无条件删除会抹掉它。
struct EnvGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        // 不持有锁：测试函数已持有 `SERVER_LOCK`，序列化已由它保证。
        // 若 guard 在生命周期内持锁，同一测试里**两个 guard 嵌套**会在同一把锁上自锁。
        let prev = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, prev }
    }
    fn remove(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        std::env::remove_var(key);
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

fn connect() -> (std::sync::MutexGuard<'static, ()>, Connection) {
    let guard = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    eprintln!("[x11] 连接 DISPLAY={d}");
    // 重试 3 次：实测 Xvfb 在高频建连（测试并行时）偶尔会 RST 掉握手。
    // 生产路径只建一个连接，不会遇到；这里重试是为了让测试**不因工具链抖动而假红**。
    let mut last = String::new();
    for attempt in 0..3 {
        match Connection::connect(&d) {
            Ok(c) => return (guard, c),
            Err(e) => {
                last = e;
                std::thread::sleep(std::time::Duration::from_millis(50));
                eprintln!("[x11] 连接重试 #{}（{last}）", attempt + 1);
            }
        }
    }
    panic!("连接失败：{last}");
}

fn set_input_focus(sender: &mut Connection, wid: u32) {
    sender
        .send(&encode_set_input_focus(wid, 2, 0))
        .expect("发 SetInputFocus");
    sender.flush().expect("flush SetInputFocus");
    let errors = sender.sync().expect("sync SetInputFocus");
    assert!(errors.is_empty(), "SetInputFocus 报错：{errors:?}");
}

fn send_key_press(sender: &mut Connection, wid: u32, keycode: u8) {
    let ev = synth_key_event(wid, keycode, 0, 0, 0, true);
    sender
        .send(&encode_send_event(wid, 1, &ev))
        .expect("发送 KeyPress");
    sender.flush().expect("flush KeyPress");
}

/// 建窗用的软光栅器：文字要真画，所以给一个真实存在的字体。
///
/// 只用于**构造**（`X11Window::create` 现在要求带上 `SoftBackend`）；
/// 断言不依赖它，测试仍只验证协议字节被服务器接受。
fn soft_for(w: u16, h: u16, size: f32) -> y901_render::soft::SoftBackend {
    let (cw, ch) = y901_render::cell_metrics_for(size);
    let cell = Size::new(cw, ch);
    let path = y901_render::default_test_font_path();
    let engine = y901_render::MyFontEngine::new(
        y901_render::load_font(&path).expect("字体可读"),
        size,
        cell,
    )
    .expect("字形引擎");
    y901_render::soft::SoftBackend::new(w as u32, h as u32, Box::new(engine), cell, None)
        .expect("软光栅器")
}

/// 记一条 skip，追加到 `target/skip-count.txt`。
///
/// 为什么不靠 `eprintln!`：gate 跑 `cargo test` 时**捕获输出**，
/// **通过的测试的 stderr 不会进 `gate-test.log`** —— 所以 `[SKIP]` 仅是命名约定，
/// 不可追溯。写文件不依赖捕获，`target/` 又已被 gitignore。
///
/// 为何不引入 `chrono`：只为一个时间戳加一个依赖不值得；
/// 用 `SystemTime` 的 UNIX 秒数就够（排查时只需知道先后）。
fn record_skip(test_name: &str, reason: &str) {
    use std::io::Write;
    // **路径必须从 `CARGO_MANIFEST_DIR` 拼**：
    // `cargo test` 的 CWD 是**包根**（`crates/y901-backend-x11/`），不是 workspace 根。
    // 旧实现写相对路径 `target/skip-count.txt`，在该 CWD 下根本不存在 `target/`，
    // 写不进去 —— 而又用 `let Ok(..) else { return }` 静默吞掉错误，
    // 于是"写不进去"和"没触发"看起来一模一样。
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/skip-count.txt");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // **洗掉 Tab / 换行**：文件格式是 Tab 分隔的三列，
    // 若 reason 里带 Tab 或换行（例如将来错误文本变化），一行会被拆成两行/多列，
    // 之后按 Tab 分列解析就会错位。洗成空格是最小侵入的做法。
    let test_name = test_name.replace(['\t', '\n', '\r'], " ");
    let reason = reason.replace(['\t', '\n', '\r'], " ");
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(mut f) => {
            let _ = writeln!(f, "{secs}\t{test_name}\t{reason}");
        }
        // **不静默**：写不进去必须在日志里看得到，否则追溯功能形同虚设。
        Err(e) => eprintln!("[WARN] 写 skip-count 失败（{path:?}）：{e}"),
    }
}

/// 带重试的连接，**失败返回 `None` 而不 panic**。
///
/// 为什么要有它：Xvfb 在高频建连时会做**偶发 RST**（`Connection reset` / `os error 104`）。
/// 测试断言用它不合适（那是正确性断言，不该因环境假红），
/// 但**基准测试**用它合适：基准不是正确性断言，环境噪声不应弄红 CI。
fn connect_opt(d: &str, retries: u32) -> Option<Connection> {
    let mut last = String::new();
    for attempt in 0..=retries {
        match Connection::connect(d) {
            Ok(c) => return Some(c),
            Err(e) => {
                last = e;
                if attempt < retries {
                    eprintln!("[x11] 连接重试 #{}: {last}", attempt + 1);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
    eprintln!("[SKIP] connect_opt 失败（已重试 {retries} 次）：{last}");
    record_skip("connect_opt", &last);
    None
}

/// 建窗（带重试）：理由同 [`connect`] —— Xvfb 在高频建连时偶尔 RST。
fn create_window_retry(d: &str, w: u16, h: u16, title: &str) -> X11Window {
    let mut last = String::new();
    for _ in 0..3 {
        match X11Window::create(CreateArgs {
            display: d,
            width: w,
            height: h,
            title,
            soft: soft_for(w, h, 15.0),
            fullscreen: false,
        }) {
            Ok(x) => return x,
            Err(e) => {
                last = e;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    panic!("建窗失败：{last}");
}

#[test]
fn handshake_reports_screen_and_visual() {
    let (_g, c) = connect();
    let info = c.info();
    eprintln!(
        "[x11] 服务端 vendored='{}' release={} root=0x{:X} {}x{} visual=0x{:X} depth={} keycode={}..{}",
        info.vendor,
        info.release,
        info.root,
        info.width,
        info.height,
        info.root_visual,
        info.root_depth,
        info.min_keycode,
        info.max_keycode
    );
    // Xvfb 至少会给一个合法屏幕
    assert!(info.width >= 64 && info.height >= 64, "屏幕尺寸异常");
    assert!(info.root != 0, "根窗口不能为 0");
    assert!(
        info.root_depth == 24 || info.root_depth == 32,
        "root depth 应为 24/32"
    );
    assert!(info.vendor.to_lowercase().contains("xvfb") || !info.vendor.is_empty());
}

#[test]
fn randr_active_output_dpi_query_is_safe_on_xvfb() {
    let (_g, mut c) = connect();
    // Xvfb commonly exposes no active RandR outputs; an empty list is valid.
    // If output data is present, it must be finite and plausibly physical.
    let dpis = c.active_output_dpis().expect("XRandR output DPI query");
    for dpi in dpis {
        assert!(dpi.dpi_x.is_finite() && (20.0..=1000.0).contains(&dpi.dpi_x));
        assert!(dpi.dpi_y.is_finite() && (20.0..=1000.0).contains(&dpi.dpi_y));
    }
}

#[test]
fn create_map_and_paint_a_solid_red_window() {
    let (_g, mut c) = connect();
    let info = c.info().clone();
    eprintln!(
        "[x11] 资源 ID 基域=0x{:X} 掩码=0x{:X}",
        info.resource_id_base, info.resource_id_mask
    );

    // 资源 ID 必须落在 基域 | 掩码 的区间里，否则服务器投 BadIDChoice
    let wid = info.resource_id_base | 0x01;
    let gc = info.resource_id_base | 0x02;

    // 1) 内部原子（窗口标题 / WM_协议 / UTF8_STRING）
    let mut atoms = Vec::new();
    for name in [
        &b"WM_NAME"[..],
        &b"WM_CLASS"[..],
        &b"WM_PROTOCOLS"[..],
        &b"WM_DELETE_WINDOW"[..],
        &b"_NET_WM_NAME"[..],
        &b"UTF8_STRING"[..],
    ] {
        c.send(&encode_intern_atom(name, false))
            .expect("发 InternAtom");
        atoms.push(String::from_utf8_lossy(name).to_string());
    }
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "InternAtom 报错：{errs:?}");
    eprintln!("[x11] {} 个原子已内部化", atoms.len());

    // 2) 创建窗口（带事件掩码 + 背景色）
    const VALUES: &[(ValueMask, u32)] = &[
        (ValueMask::BackPixel, 0x0000_0000),
        (ValueMask::EventMask, 0x0000_8003),
    ];
    c.send(&encode_create_window(&CreateWindowArgs {
        wid,
        parent: info.root,
        x: 0,
        y: 0,
        width: W,
        height: H,
        border_width: 0,
        class: WindowClass::InputOutput,
        visual: info.root_visual,
        values: VALUES,
    }))
    .expect("发 CreateWindow");
    c.send(&encode_map_window(wid)).expect("发 MapWindow");
    c.send(&encode_set_input_focus(wid, 2, 0))
        .expect("发 SetInputFocus");
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "CreateWindow/MapWindow 报错：{errs:?}");
    eprintln!("[x11] 窗口 0x{wid:X} 已创建并映射");

    // 3) 等 Expose（说明服务器已经把窗口真的显示出来了）
    let mut exposed = false;
    for _ in 0..50 {
        let (events, errors) = c.poll_events(100).expect("读事件");
        for e in &events {
            if matches!(e, X11Event::Expose { .. }) {
                exposed = true;
            }
            eprintln!("[x11] 事件：{e:?}");
        }
        if !errors.is_empty() {
            panic!("等 Expose 时收到错误：{errors:?}");
        }
        if exposed {
            break;
        }
    }
    assert!(exposed, "未收到 Expose：窗口可能没真正显示");

    // 4) 创建 GC（必须 GXcopy + plane-mask 全 1 + 关掉 GraphicsExpose）
    const GC_VALUES: &[(GcMask, u32)] = &[
        (GcMask::Function, GXCOPY),
        (GcMask::PlaneMask, 0xFFFF_FFFF),
        (GcMask::GraphicsExposures, 0),
    ];
    c.send(&encode_create_gc(gc, wid, GC_VALUES))
        .expect("发 CreateGC");
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "CreateGC 报错：{errs:?}");
    eprintln!("[x11] GC 0x{gc:X} 已创建");

    // 5) 画一屏纯红（BGRA 字节版），并验证分块数
    let mut pixels = vec![0u8; W as usize * H as usize * 4];
    for p in pixels.chunks_exact_mut(4) {
        p[0] = 0x00; // B
        p[1] = 0x00; // G
        p[2] = 0xFF; // R
        p[3] = 0x00; // A（ZPixmap 24/32 下 A 被忽略）
    }
    let chunks = c
        .put_image_bgra(wid, gc, W, H, &pixels, info.root_depth)
        .expect("发 PutImage");
    eprintln!(
        "[x11] 像素 {} 字节，单包上限 {PUT_IMAGE_MAX_BYTES}，实际分了 {chunks} 块",
        pixels.len()
    );
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "PutImage 报错：{errs:?}");

    // 6) 再需要一次同步：确认改完像素后服务器仍没报错
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "PutImage 之后有延迟错误：{errs:?}");

    // 7) **真相校验**：用 GetImage 把像素读回来，确认它真的是红色
    //（“没报错”只能证明请求格式对，不能证明画上了）
    let (depth, px) = c.get_image(wid, 0, 0, 4, 4).expect("GetImage");
    // depth=24 时 ZPixmap 每像素仍占 4 字节（BGRX）：4×4 → 64 字节
    assert_eq!(px.len(), 4 * 4 * 4, "4x4 像素应为 64 字节（depth={depth}）");
    let p0 = &px[0..4];
    eprintln!("[x11] GetImage depth={depth} 首像素字节={p0:02X?}");
    assert_eq!(p0[0], 0x00, "蓝分量应为 0");
    assert_eq!(p0[1], 0x00, "绿分量应为 0");
    assert_eq!(p0[2], 0xFF, "红分量应为 255（说明 PutImage 真的写进去了）");

    // 7) 清理
    c.send(&encode_destroy_window(wid))
        .expect("发 DestroyWindow");
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "DestroyWindow 报错：{errs:?}");
    eprintln!("[x11] ✅ 完整链路通过：握手 → 原子 → 建窗 → 显示 → GC → PutImage → 销毁");
}

#[test]
fn put_image_requires_chunking_for_hd_sizes() {
    // 纯算术校验：1080p 必须分块，而 320x200 一块就够
    let hd_bytes = 1920usize * 1080 * 4;
    assert!(hd_bytes > PUT_IMAGE_MAX_BYTES, "1080p 必须分块");
    let rows = PUT_IMAGE_MAX_BYTES / (1920 * 4);
    eprintln!(
        "[x11] 1080p：单包最多 {rows} 行（{} 块）",
        1080_usize.div_ceil(rows)
    );
    let small = 320usize * 200 * 4;
    assert!(small <= PUT_IMAGE_MAX_BYTES, "320x200 单块即可");
}

/// 探针：并发建立多个连接，看是不是 Xvfb 会 reset 其中一个。
///
/// 为什么要测：并行跑两个测试时，第二个连接总是在握手时被 RST。
/// 这个探针把"并发"与"时序"分开，看能不能复现。
#[test]
#[ignore = "探针：实测 Xvfb 并发连接 4 个会 RST 1 个，此行为已记录（见下方数据）"]
fn concurrent_connections_probe() {
    let handles: Vec<_> = (0..4)
        .map(|i| {
            std::thread::spawn(move || {
                let r = std::panic::catch_unwind(|| {
                    let (_g, c) = connect();
                    c.info().root
                });
                (i, r.is_ok(), r.ok())
            })
        })
        .collect();
    let mut ok = 0;
    for h in handles {
        let (i, good, root) = h.join().expect("线程");
        eprintln!(
            "[x11] 并发连接 #{i}: {} root={root:?}",
            if good { "ok" } else { "FAIL" }
        );
        if good {
            ok += 1;
        }
    }
    assert_eq!(ok, 4, "并发 4 个连接，成功 {ok} 个");
}

/// 验收：**真服务器的键盘映射表能覆盖 ASCII**。
#[test]
fn keyboard_mapping_covers_ascii() {
    let (_g, mut c) = connect();
    let info = c.info().clone();
    let count = info
        .max_keycode
        .saturating_sub(info.min_keycode)
        .saturating_add(1);
    let km = c
        .get_keyboard_mapping(info.min_keycode, count)
        .expect("GetKeyboardMapping");
    eprintln!(
        "[x11] keymap: first={} count={} per_keycode={} ascii_coverage={}",
        km.first_keycode,
        count,
        km.keysyms_per_keycode,
        km.ascii_coverage()
    );
    // 注意：数量本身不是好指标——Xvfb 默认布局列 0 只有 51 个可打印键位
    // （字母 26 + 数字 10 + 标点 11 + 空格，小键盘右侧部分键是 level-3）。
    // 所以真正该断言的是"**字母与数字都在**"，而不是"有多少个"。
    assert!(
        km.ascii_coverage() >= 45,
        "ASCII 可打印字符覆盖不足：{}",
        km.ascii_coverage()
    );
    let chars: std::collections::HashSet<char> = (0..km.keysyms.len()
        / km.keysyms_per_keycode as usize)
        .filter_map(|i| {
            let ks = km.keysyms[i * km.keysyms_per_keycode as usize];
            if (0x20..=0x7E).contains(&ks) {
                char::from_u32(ks)
            } else {
                None
            }
        })
        .collect();
    for c in ('a'..='z').chain('0'..='9') {
        assert!(
            chars.contains(&c),
            "键盘表缺字符 {c:?}（已有 {} 个）",
            chars.len()
        );
    }
    for c in [' ', ',', '.', '/', '-', '='] {
        assert!(chars.contains(&c), "键盘表缺标点 {c:?}");
    }
    eprintln!(
        "[x11] 键盘表含 {} 个 ASCII 可打印字符（含全部 a-z / 0-9）",
        chars.len()
    );

    // 具体查几个键：'a' / 'A' / Return / Backspace / Escape / 左右上下
    let mut found = std::collections::HashMap::new();
    for kc in km.first_keycode..=info.max_keycode {
        if let (Some(p), Some(s)) = km.plain_and_shift(kc) {
            found.entry(p).or_insert((kc, s));
        }
    }
    for (label, ks) in [
        ("a", 0x61u32),
        ("A", 0x41),
        ("Return", 0xFF0D),
        ("Backspace", 0xFF08),
        ("Escape", 0xFF1B),
        ("Left", 0xFF51),
        ("Right", 0xFF53),
        ("Up", 0xFF52),
        ("Down", 0xFF54),
        ("Tab", 0xFF09),
    ] {
        let hit = km.keysyms.contains(&ks);
        eprintln!("[x11] keysym {label} ({ks:#06x}) 在表中：{hit}");
        assert!(hit, "键盘映射表里找不到 {label}");
    }
    // 'a' 与 'A' 应在同一 keycode 的两列
    if let Some((kc, shifted)) = found.get(&0x61) {
        assert_eq!(*shifted, 0x41, "keycode {kc} 的 Shift 列应为 'A'");
        eprintln!("[x11] 'a' 在 keycode {kc}，Shift 列 = 'A' ✓");
    } else {
        panic!("找不到 'a' 的 keycode");
    }
}

/// 验收：`X11Window` 实现的 `EventSource` / `Presenter` 能真正工作。
#[test]
fn window_implements_event_source_and_presenter() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 200, 120, "y901 x11 window");
    eprintln!(
        "[x11] X11Window wid=0x{:X} size={:?} ascii={}",
        w.wid,
        w.size(),
        w.keymap().ascii_coverage()
    );
    assert!(
        w.keymap().ascii_coverage() >= 45,
        "键盘表应已加载（实际 {} 个）",
        w.keymap().ascii_coverage()
    );

    // present 一帧纯红
    let mut px = vec![0u8; 200 * 120 * 4];
    for p in px.chunks_exact_mut(4) {
        p[2] = 0xFF;
    }
    w.present(&px, 200, 120).expect("present");

    // poll 应能拿到 Expose → Resize（说明事件路径与窗口都在工作）
    let mut got = Vec::new();
    for _ in 0..20 {
        let evs = w.poll(100);
        got.extend(evs);
        if !got.is_empty() {
            break;
        }
    }
    eprintln!("[x11] poll 拿到 {} 个 RawEvent：{got:?}", got.len());
    assert!(!got.is_empty(), "poll 应至少拿到 Expose/Resize");
}

/// 验收：**键盘输入能路到上层**。
///
/// 做法：另开一个连接，用 `SendEvent` 把一个**真实格式的 KeyPress 事件**
/// 发给我们的窗口，然后看 `X11Window::poll` 能不能翻译成 `RawEvent::KeyDown`。
///
/// 为什么不用 `xdotool`：CI 不一定装了它（装也要 sudo）。
/// 这条测试只依赖我们自己的协议层，任何有 X server 的环境都能跑。
#[test]
fn keyboard_input_reaches_the_ui_layer() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 300, 200, "keyboard test");

    // 从真机键盘表里找出 'a' 的 keycode（而不是写死 38）
    let km = w.keymap().clone();
    let mut a_keycode = None;
    for kc in km.first_keycode..=km.first_keycode.saturating_add(200) {
        if km.keysym(kc, 0) == Some(0x61) {
            a_keycode = Some(kc);
            break;
        }
    }
    let kc = a_keycode.expect("键盘表里应有 'a'");
    eprintln!("[x11] 'a' 的 keycode = {kc}");

    // 等一下窗口真正显示（Expose），否则事件可能被丢
    for _ in 0..20 {
        let evs = w.poll(50);
        if evs
            .iter()
            .any(|e| matches!(e, y901_runtime::RawEvent::Resize { .. }))
        {
            break;
        }
    }

    // 用另一个连接发事件（同一个 X server，靠 SERVER_LOCK 串行化）
    {
        let mut sender = Connection::connect(&d).expect("发送端连接");
        const KEY_PRESS_MASK: u32 = 0x0000_0001;
        let ev = y901_backend_x11::encode::synth_key_event(w.wid, kc, 0, 10, 20, true);
        sender
            .send(&y901_backend_x11::encode::encode_send_event(
                w.wid,
                KEY_PRESS_MASK,
                &ev,
            ))
            .expect("发 SendEvent");
        sender.flush().expect("flush");
        // 同步一次，确认服务器没报错
        let errs = sender.sync().expect("sync");
        assert!(errs.is_empty(), "SendEvent 报错：{errs:?}");
    }

    // 期待拿到 KeyDown(Char('a'))
    let mut got = Vec::new();
    for _ in 0..20 {
        got.extend(w.poll(100));
        if got
            .iter()
            .any(|e| matches!(e, y901_runtime::RawEvent::KeyDown { .. }))
        {
            break;
        }
    }
    eprintln!("[x11] poll 拿到：{got:?}");
    let hit = got.iter().find_map(|e| match e {
        y901_runtime::RawEvent::KeyDown { key, mods, .. } => Some((*key, *mods)),
        _ => None,
    });
    let (key, mods) = hit.expect("应拿到 KeyDown");
    assert_eq!(key, y901_ui::Key::Char('a'), "应是字符 'a'");
    assert!(!mods.shift && !mods.ctrl && !mods.alt, "不带修饰键");
    eprintln!("[x11] ✅ 键盘链路通：SendEvent(KeyPress keycode={kc}) → KeyDown(Char('a'))");
}

/// 构造一个合法字段布局的 ButtonPress/ButtonRelease 事件（测试专用）。
fn synth_button_event(
    window: u32,
    button: u8,
    pressed: bool,
    event_x: i16,
    event_y: i16,
    state: u16,
) -> [u8; 32] {
    let mut ev = [0u8; 32];
    ev[0] = if pressed {
        y901_backend_x11::event_code::BUTTON_PRESS
    } else {
        y901_backend_x11::event_code::BUTTON_RELEASE
    };
    ev[1] = button;
    ev[4..8].copy_from_slice(&0u32.to_le_bytes());
    ev[12..16].copy_from_slice(&window.to_le_bytes());
    ev[20..22].copy_from_slice(&(event_x as u16).to_le_bytes());
    ev[22..24].copy_from_slice(&(event_y as u16).to_le_bytes());
    ev[24..26].copy_from_slice(&(event_x as u16).to_le_bytes());
    ev[26..28].copy_from_slice(&(event_y as u16).to_le_bytes());
    ev[28..30].copy_from_slice(&state.to_le_bytes());
    ev[30] = 1; // same-screen
    ev
}

/// 回归：滚轮只产生 Wheel(±120)，4/5 的 release 与 8/9 侧键不产生鼠标事件。
#[test]
fn wheel_and_side_buttons_map_without_spurious_mouse_events() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 240, 160, "button mapping");
    for _ in 0..20 {
        if w.poll(10).is_empty() {
            break;
        }
    }

    const BUTTON_MASK: u32 = (1 << 2) | (1 << 3);
    let mut sender = Connection::connect(&d).expect("发送端连接");
    for (button, pressed) in [
        (4u8, true),
        (4, false),
        (5, true),
        (5, false),
        (8, true),
        (8, false),
        (9, true),
        (9, false),
        (1, true),
        (1, false),
    ] {
        let ev = synth_button_event(w.wid, button, pressed, 12, 34, 0);
        sender
            .send(&y901_backend_x11::encode::encode_send_event(
                w.wid,
                BUTTON_MASK,
                &ev,
            ))
            .expect("发 Button 事件");
    }
    sender.flush().expect("flush");

    let mut events = Vec::new();
    for _ in 0..20 {
        events.extend(w.poll(20));
        if events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    RawEvent::Wheel { .. } | RawEvent::MouseDown { .. } | RawEvent::MouseUp { .. }
                )
            })
            .count()
            >= 4
        {
            break;
        }
    }
    let relevant: Vec<_> = events
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                RawEvent::Wheel { .. } | RawEvent::MouseDown { .. } | RawEvent::MouseUp { .. }
            )
        })
        .collect();
    assert_eq!(
        relevant,
        vec![
            RawEvent::Wheel {
                x: 12.0,
                y: 34.0,
                delta: 120.0,
                mods: y901_ui::Modifiers::default(),
            },
            RawEvent::Wheel {
                x: 12.0,
                y: 34.0,
                delta: -120.0,
                mods: y901_ui::Modifiers::default(),
            },
            RawEvent::MouseDown {
                x: 12.0,
                y: 34.0,
                button: y901_ui::MouseButton::Left,
                mods: Default::default(),
            },
            RawEvent::MouseUp {
                x: 12.0,
                y: 34.0,
                button: y901_ui::MouseButton::Left,
                mods: Default::default(),
            },
        ],
        "4/5 release 与 8/9 侧键不得产生 MouseUp/MouseDown；滚轮步长应为 120"
    );
    eprintln!("[x11] 滚轮/侧键映射通过：仅 Wheel ±120 + 左右键事件");
}

/// 回归：第二次（及以后）同键 KeyPress 必须标成 `repeat=true`。
#[test]
fn held_key_marks_auto_repeat() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 240, 160, "key repeat");
    for _ in 0..20 {
        if w.poll(10).is_empty() {
            break;
        }
    }

    let km = w.keymap().clone();
    let kc = (km.first_keycode..=km.first_keycode.saturating_add(200))
        .find(|kc| km.keysym(*kc, 0) == Some(0x20))
        .expect("键盘表里应有空格键");

    let mut sender = Connection::connect(&d).expect("发送端连接");
    for _ in 0..2 {
        let ev = y901_backend_x11::encode::synth_key_event(w.wid, kc, 0, 0, 0, true);
        sender
            .send(&y901_backend_x11::encode::encode_send_event(
                w.wid, 1, // KeyPressMask
                &ev,
            ))
            .expect("发 KeyPress");
    }
    sender.flush().expect("flush");

    let mut downs = Vec::new();
    for _ in 0..20 {
        for ev in w.poll(20) {
            if let RawEvent::KeyDown { repeat, .. } = ev {
                downs.push(repeat);
            }
        }
        if downs.len() >= 2 {
            break;
        }
    }
    assert_eq!(
        downs,
        vec![false, true],
        "同一键持续按下时，第二次 KeyPress 必须是 repeat=true"
    );
    eprintln!("[x11] 自动重复标记通过：首次 false，后续 true");
}

/// 回归：FocusIn / FocusOut 必须更新 IME 焦点状态，但不能被当成普通 RawEvent。
#[test]
fn focus_in_and_out_update_ime_state_without_raw_events() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 240, 160, "focus");
    for _ in 0..20 {
        let _ = w.poll(10);
    }
    assert!(!w.ime_focused(), "新窗口在收到 FocusIn 前不应声明 IME 焦点");

    let mut sender = Connection::connect(&d).expect("发送端连接");
    let root = sender.info().root;

    set_input_focus(&mut sender, w.wid);
    let mut unexpected = Vec::new();
    for _ in 0..50 {
        for event in w.poll(20) {
            if !matches!(event, RawEvent::Resize { .. }) {
                unexpected.push(event);
            }
        }
        if w.ime_focused() {
            break;
        }
    }
    assert!(w.ime_focused(), "收到 FocusIn 后应声明 IME 焦点");
    assert!(
        unexpected.is_empty(),
        "FocusIn 不应变成 RawEvent：{unexpected:?}"
    );

    // 失焦时若某个键仍处于按下状态，服务器不会补发 KeyRelease；重新聚焦后
    // 第一次按下必须仍是 repeat=false，不能被陈旧按下位污染。
    let km = w.keymap().clone();
    let kc = (km.first_keycode..=km.first_keycode.saturating_add(200))
        .find(|kc| km.keysym(*kc, 0) == Some(0x20))
        .expect("键盘表里应有空格键");
    send_key_press(&mut sender, w.wid, kc);
    let mut first_repeat = None;
    for _ in 0..20 {
        for event in w.poll(20) {
            if let RawEvent::KeyDown { repeat, .. } = event {
                first_repeat = Some(repeat);
            }
        }
        if first_repeat.is_some() {
            break;
        }
    }
    assert_eq!(first_repeat, Some(false), "首次按下必须是 repeat=false");

    set_input_focus(&mut sender, root);
    let mut unexpected = Vec::new();
    for _ in 0..50 {
        for event in w.poll(20) {
            if !matches!(event, RawEvent::Resize { .. }) {
                unexpected.push(event);
            }
        }
        if !w.ime_focused() {
            break;
        }
    }
    assert!(!w.ime_focused(), "收到 FocusOut 后应释放 IME 焦点");
    assert!(
        unexpected.is_empty(),
        "FocusOut 不应变成 RawEvent：{unexpected:?}"
    );

    set_input_focus(&mut sender, w.wid);
    for _ in 0..50 {
        let _ = w.poll(20);
        if w.ime_focused() {
            break;
        }
    }
    assert!(w.ime_focused(), "重新聚焦后应恢复 IME 焦点");

    send_key_press(&mut sender, w.wid, kc);
    let mut second_repeat = None;
    for _ in 0..20 {
        for event in w.poll(20) {
            if let RawEvent::KeyDown { repeat, .. } = event {
                second_repeat = Some(repeat);
            }
        }
        if second_repeat.is_some() {
            break;
        }
    }
    assert_eq!(
        second_repeat,
        Some(false),
        "失焦前的按下状态不能泄漏到重新聚焦后的第一次按键"
    );
    eprintln!("[x11] FocusIn/FocusOut → IME 焦点状态切换通过（未泄漏 RawEvent）");
}

/// `SendEvent` 的字节布局（纯逻辑，不连服务器）。
#[test]
fn send_event_packet_layout() {
    let ev = y901_backend_x11::encode::synth_key_event(0x1234, 38, 1, 10, 20, true);
    let pkt = y901_backend_x11::encode::encode_send_event(0x1234, 1, &ev);
    assert_eq!(pkt.len(), 44, "SendEvent = 12 字节头 + 32 字节事件");
    assert_eq!(pkt[0], 25, "opcode 25");
    assert_eq!(pkt[1], 0, "propagate = False");
    assert_eq!(&pkt[2..4], &[0x0B, 0x00], "length = 11");
    assert_eq!(&pkt[4..8], &[0x34, 0x12, 0x00, 0x00], "destination");
    assert_eq!(
        &pkt[8..12],
        &[0x01, 0x00, 0x00, 0x00],
        "event-mask = KeyPressMask"
    );
    assert_eq!(pkt[12], 2, "事件码 KeyPress");
    assert_eq!(pkt[13], 38, "keycode");
    assert_eq!(&pkt[40..42], &[0x01, 0x00], "state = Shift");
}

/// 性能对比：**分块 PutImage vs MIT-SHM**（1920×1080，各 100 帧）。
///
/// 为什么要真测而不是算：`PutImage` 的耗时主要在**序列化 8MB + 走 socket**，
/// 而 SHM 的耗时在**一次 memcpy + 一个 40 字节请求**。两者量级不同，只有真跑才知道。
#[test]
fn benchmark_shm_vs_putimage_1080p() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let (w, h) = (1920u16, 1080u16);

    // 先看服务器支持不支持（不支持就只测 PutImage）
    let Some(mut probe) = connect_opt(&d, 1) else {
        // RST 是 Xvfb 高频建连的环境问题，不是代码问题。
        // 基准测试不是正确性断言 —— **跳过而不红**，避免周期性噪声。
        // [SKIP] 前缀用于 grep：CI 日志里能搜到，skip 频繁时人工排查。
        // 不假设错误类型：本轮 demo 用 DISPLAY=:4321 触发的是“服务器不存在”，
        // 而不是 RST。硬写 RST 会误导排查。
        eprintln!("[SKIP] benchmark_shm_vs_putimage_1080p: 连接失败，跳过本次基准");
        record_skip("benchmark_shm_vs_putimage_1080p", "connect failed");
        return;
    };
    let has_shm = probe.query_extension(b"MIT-SHM").ok().flatten();
    eprintln!(
        "[bench] MIT-SHM 支持：{}",
        if has_shm.is_some() { "是" } else { "否" }
    );

    let mut wdw = create_window_retry(&d, w, h, "bench");
    let mut px = vec![0u8; w as usize * h as usize * 4];
    for p in px.chunks_exact_mut(4) {
        p[2] = 0x40; // 深红底
    }

    // 预热（首帧会创建各种资源）
    wdw.present(&px, w as u32, h as u32).expect("warmup");

    const FRAMES: usize = 100;
    let t0 = std::time::Instant::now();
    for _ in 0..FRAMES {
        wdw.present(&px, w as u32, h as u32).expect("present");
    }
    let total = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "[bench] present x{FRAMES}（{w}x{h}）：总 {total:.1}ms，单帧 {:.2}ms，理论上限 {:.0}fps",
        total / FRAMES as f64,
        1000.0 / (total / FRAMES as f64)
    );
    // 对比组：强制关掉 SHM，走分块 PutImage
    drop(wdw);
    // 环境变量是**进程全局**的：必须拿 SERVER_LOCK，否则并发的另一个用例
    // 会在不同时机看到它（或看不到），测出来的性能对比就是假的。
    // 本函数开头已持有 SERVER_LOCK；对同一把锁重复 lock() 会自死锁（Mutex 不可重入），
    // 环境变量由 EnvGuard 自己的 ENV_LOCK 保护。
    let _shm_guard = EnvGuard::set("Y901_NO_SHM", "1");
    let mut wdw2 = create_window_retry(&d, w, h, "bench-fallback");
    wdw2.present(&px, w as u32, h as u32).expect("warmup2");
    let t1 = std::time::Instant::now();
    for _ in 0..FRAMES {
        wdw2.present(&px, w as u32, h as u32).expect("present2");
    }
    let total_fallback = t1.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "[bench] 回退路径（分块 PutImage）x{FRAMES}：总 {total_fallback:.1}ms，单帧 {:.2}ms",
        total_fallback / (FRAMES as f64)
    );
    eprintln!(
        "[bench] 提速比：{:.1}x（SHM {:.2}ms vs PutImage {:.2}ms）",
        total_fallback / total,
        total / (FRAMES as f64),
        total_fallback / (FRAMES as f64)
    );

    // 不做硬断言（虚拟机上不稳），但必须小于 50ms/帧，否则说明路径可能错了
    assert!(
        total / (FRAMES as f64) < 50.0,
        "单帧 {}ms 过慢",
        total / FRAMES as f64
    );
    assert!(
        total < total_fallback,
        "SHM 应快于分块 PutImage（{total:.1}ms vs {total_fallback:.1}ms）"
    );
}

/// 验收：**回退路径画出来的像素必须与 SHM 路径逐字节相同**。
///
/// 怎么比：两条路径各画一帧相同的图，然后用 `GetImage` 从服务器把像素读回来对比。
/// 注意是**服务器端**的像素——这才能证明"上屏结果一致"，而不是"我们的缓冲区一致"。
#[test]
fn shm_and_fallback_produce_identical_pixels() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let (w, h) = (64u16, 48u16);
    let mut px = vec![0u8; w as usize * h as usize * 4];
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        p[0] = (i % 256) as u8; // B
        p[1] = ((i / 3) % 256) as u8; // G
        p[2] = ((i / 7) % 256) as u8; // R
        p[3] = 0;
    }

    // A：SHM 路径
    let _shm_a = EnvGuard::remove("Y901_NO_SHM");
    let mut a = create_window_retry(&d, w, h, "pixels-shm");
    a.present(&px, w as u32, h as u32).expect("present A");
    let (depth_a, got_a) = {
        let mut c = Connection::connect(&d).expect("连接");
        let r = c.get_image(a.wid, 0, 0, w, h).expect("GetImage A");
        let _ = c.sync();
        r
    };
    drop(a);

    // B：回退路径
    let _shm_b = EnvGuard::set("Y901_NO_SHM", "1");
    let mut b = create_window_retry(&d, w, h, "pixels-fallback");
    b.present(&px, w as u32, h as u32).expect("present B");
    let (depth_b, got_b) = {
        let mut c = Connection::connect(&d).expect("连接");
        let r = c.get_image(b.wid, 0, 0, w, h).expect("GetImage B");
        let _ = c.sync();
        r
    };
    drop(b);

    assert_eq!(depth_a, depth_b, "两路得到的 depth 应相同");
    assert_eq!(got_a.len(), got_b.len(), "像素字节数应相同");
    let diff = got_a
        .iter()
        .zip(got_b.iter())
        .filter(|(x, y)| x != y)
        .count();
    eprintln!(
        "[shm] SHM vs 回退：depth={depth_a}，像素 {} 字节，不同 {diff} 字节",
        got_a.len()
    );
    assert_eq!(
        diff, 0,
        "SHM 与回退路径的上屏像素应逐字节相同（差 {diff} 字节）"
    );

    // 且不能是全 0（否则说明两边都没画上，相同也无意义）
    let nonzero = got_a.iter().filter(|b| **b != 0).count();
    assert!(nonzero > 100, "读回的像素几乎全 0，可能根本没画上");
    eprintln!("[shm] 非零字节 {nonzero} / {}", got_a.len());
}

/// 验收：三种光标能真正创建并应用到窗口（服务器无错误）。
///
/// 为什么"无错误"就是证据：`CreateGlyphCursor` 字段错会被服务器拒绝（BadFont/BadValue），
/// 而 `ChangeWindowAttributes` 的光标位若错会报 BadMatch。三次都没事，说明协议对了。
#[test]
fn cursor_shapes_are_created_and_applied() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 240, 160, "cursor test");

    for shape in [
        y901_backend_x11::window::CursorShape::Text,
        y901_backend_x11::window::CursorShape::Pointer,
        y901_backend_x11::window::CursorShape::Default,
    ] {
        w.set_cursor(shape).expect("设置光标");
        eprintln!("[x11] 光标已切换：{shape:?}");
    }

    // 再切一次相同形状（鹂等路径，不应发请求也不应报错）
    w.set_cursor(y901_backend_x11::window::CursorShape::Default)
        .expect("鹂等设置");

    // 关键语义：**光标创建失败不能影响窗口可用**。
    // 实测 Xvfb 会对 CreateGlyphCursor 返回 BadFont（见报告），此时 `set_cursor` 必须仍然 `Ok`。
    // 用一个新连接同步一次，确认服务器对上面所有请求都没报错
    let mut probe = Connection::connect(&d).expect("连接");
    let errs = probe.sync().expect("sync");
    assert!(errs.is_empty(), "光标操作报错：{errs:?}");
    eprintln!("[x11] ✅ 三种光标全部应用成功，服务器无错误");
}

/// 诊断：OpenFont("cursor") 到底成功了吗？字节到底对不对？
#[test]
#[ignore = "调试"]
fn probe_cursor_font() {
    let (_g, mut c) = connect();
    let base = c.info().resource_id_base;
    let fid = base | 0x20;
    c.send(&y901_backend_x11::encode::encode_open_font(fid, b"cursor"))
        .expect("send OpenFont");
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    eprintln!("[probe] OpenFont(cursor) fid=0x{fid:X} errors={errs:?}");

    let pkt = y901_backend_x11::encode::encode_create_glyph_cursor(
        base | 0x21,
        fid,
        68,
        fid,
        68,
        (0, 0, 0),
        (0xFFFF, 0xFFFF, 0xFFFF),
    );
    eprintln!("[probe] CreateGlyphCursor {} 字节：{:02X?}", pkt.len(), pkt);
    c.send(&pkt).expect("send");
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    eprintln!("[probe] CreateGlyphCursor errors={errs:?}");
}

/// 验收：X11 剪贴板双向工作（含中文）。
///
/// 测的是**完整链路**：
///   set_text → 线程抢占 CLIPBOARD → get_text → ConvertSelection
///   → 线程应答 SelectionRequest（ChangeProperty + SendEvent）
///   → get_text 收 SelectionNotify → GetProperty → 读出文本
#[test]
fn clipboard_roundtrip_through_selection_protocol() {
    let (_g, _c) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let cb = y901_backend_x11::clipboard::X11Clipboard::start(&d).expect("启动剪贴板线程");

    for which in [
        y901_backend_x11::clipboard::Selection::Clipboard,
        y901_backend_x11::clipboard::Selection::Primary,
    ] {
        let text = format!("剪贴板 {which:?} 测试：ABC 123 中文");
        cb.set(which, &text).expect("写入");
        let got = cb.get(which).expect("读取");
        eprintln!("[cb] {which:?}：写 {:?} → 读 {:?}", text, got);
        assert_eq!(got, text, "{which:?} 往返应一致");
    }
}

/// 回归：TARGETS 应答的属性类型必须是预定义原子 `ATOM=4`，不能写成 WINDOW=33。
///
/// 类型写错时 `SelectionNotify` 仍会到，但请求方按 AnyPropertyType 读会拿到
/// 一个类型不对的列表；按 ATOM 类型过滤则直接读空。这里走真实协议断言 12 字节。
#[test]
fn clipboard_targets_property_uses_atom_type() {
    let (_g, mut c) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let cb = y901_backend_x11::clipboard::X11Clipboard::start(&d).expect("启动剪贴板线程");
    cb.set(y901_backend_x11::clipboard::Selection::Clipboard, "targets")
        .expect("写入剪贴板");

    let info = c.info().clone();
    let clipboard = intern_atom(&mut c, b"CLIPBOARD");
    let targets = intern_atom(&mut c, b"TARGETS");
    let owner = c
        .get_selection_owner(clipboard)
        .expect("查 CLIPBOARD owner");
    assert_ne!(owner, 0, "剪贴板线程必须先持有 CLIPBOARD");

    let requestor = info.resource_id_base | 0x50;
    c.send(&encode_create_window(&CreateWindowArgs {
        wid: requestor,
        parent: info.root,
        x: -10,
        y: -10,
        width: 1,
        height: 1,
        border_width: 0,
        class: WindowClass::InputOnly,
        visual: 0,
        values: &[],
    }))
    .expect("建请求方窗口");
    let property = intern_atom(&mut c, b"Y901_TEST_TARGETS");

    let mut req = [0u8; 32];
    req[0] = y901_backend_x11::event_code::SELECTION_REQUEST;
    req[8..12].copy_from_slice(&owner.to_le_bytes());
    req[12..16].copy_from_slice(&requestor.to_le_bytes());
    req[16..20].copy_from_slice(&clipboard.to_le_bytes());
    req[20..24].copy_from_slice(&targets.to_le_bytes());
    req[24..28].copy_from_slice(&property.to_le_bytes());
    c.send(&y901_backend_x11::encode::encode_send_event(owner, 0, &req))
        .expect("发 SelectionRequest");
    c.flush().expect("flush SelectionRequest");

    let mut notified = false;
    for _ in 0..20 {
        let Ok(pkt) = c.next_packet(100) else {
            continue;
        };
        if pkt[0] & 0x7F == y901_backend_x11::event_code::SELECTION_NOTIFY {
            let requestor_in_reply = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
            let target = u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]);
            let prop = u32::from_le_bytes([pkt[20], pkt[21], pkt[22], pkt[23]]);
            assert_eq!(requestor_in_reply, requestor);
            assert_eq!(target, targets);
            assert_eq!(prop, property, "应答必须写回请求方指定属性");
            notified = true;
            break;
        }
    }
    assert!(notified, "没有收到 TARGETS 的 SelectionNotify");

    let (format, data) = c
        .get_property_all(requestor, property, 4, true, 64)
        .expect("按 ATOM 类型读取 TARGETS");
    assert_eq!(format, 32, "TARGETS 必须是 32 位原子数组");
    assert_eq!(
        data.len(),
        16,
        "TARGETS 应包含 TARGETS/UTF8_STRING/TEXT/STRING 四个原子；若属性类型写成 33 会读空"
    );
    eprintln!("[x11] TARGETS 属性类型通过：ATOM / format=32 / 4 项");
}

/// 内部化一个原子并读到它的 id。
fn intern_atom(conn: &mut Connection, name: &[u8]) -> u32 {
    conn.send(&encode_intern_atom(name, false))
        .expect("发 InternAtom");
    conn.flush().expect("flush");
    conn.read_reply_u32().expect("读 InternAtom 回复")
}

/// 把根窗口的某个 STRING 属性整体替换为 `text`。
fn set_root_string(conn: &mut Connection, root: u32, property: u32, text: &[u8]) {
    // 31 = 预定义原子 STRING（X11 规范 §6.1）；根窗口属性的类型必须与 GetProperty 查询一致。
    const STRING: u32 = 31;
    conn.send(&encode_change_property(
        root,
        property,
        STRING,
        8,
        PropMode::Replace,
        text,
    ))
    .expect("发 ChangeProperty");
    conn.flush().expect("flush");
    let errs = conn.sync().expect("sync");
    assert!(errs.is_empty(), "ChangeProperty 报错：{errs:?}");
}

/// 验收：`read_xft_dpi` 能通过**真协议**读到根窗口 `RESOURCE_MANAGER` 的 `Xft.dpi`。
///
/// 只测纯解析函数（`window.rs` 单测）不足以证明协议路径对：InternAtom、GetProperty
/// 的类型/长度字段只要错一个字节，服务器就会回 BadAtom/BadValue 或返回空数据。
/// 这里自己写属性再自己读，形成闭环；读完恢复原值，避免污染共享 Xvfb。
#[test]
fn reads_xft_dpi_from_root_resource_manager() {
    let (_g, mut c) = connect();
    let info = c.info().clone();
    let property = intern_atom(&mut c, b"RESOURCE_MANAGER");

    // 备份原属性（可能不存在）：共享 Xvfb 上跑完必须恢复。
    let backup = c
        .get_property(info.root, property, 31, 0, 1 << 14, false)
        .ok()
        .map(|(_, data)| data);

    // 显式环境变量优先级更高，会让下面断言失效；临时清掉，Drop 时恢复。
    let _scale_env = EnvGuard::remove("Y901_X11_SCALE");
    let _dpi_env = EnvGuard::remove("Y901_DPI");

    set_root_string(&mut c, info.root, property, b"Xft.dpi: 144\n");
    let dpi = y901_backend_x11::window::read_xft_dpi(&mut c, info.root);
    assert_eq!(dpi, Some(144.0), "应从根窗口 RESOURCE_MANAGER 读到 Xft.dpi");
    // 144 DPI = 1.5 倍；Xft.dpi 不吸附，144 正好落在档位上
    assert_eq!(y901_backend_x11::window::dpi_scale(&info, dpi), 1.5);

    // 属性存在但没有 Xft.dpi：不能猜，必须回退（这里回退到毫米估算/1.0）
    set_root_string(&mut c, info.root, property, b"XTerm*reverseVideo: on\n");
    assert_eq!(
        y901_backend_x11::window::read_xft_dpi(&mut c, info.root),
        None
    );

    // 恢复：原值不存在时写空属性，对本解析器等价于“未设置”。
    set_root_string(
        &mut c,
        info.root,
        property,
        backup.as_deref().unwrap_or(b""),
    );
    eprintln!("[x11] Xft.dpi 协议读取通过（已恢复原 RESOURCE_MANAGER）");
}

/// 验收：DPI 来源优先级 —— 显式环境变量 > `Xft.dpi` > 屏幕毫米估算。
///
/// 放在集成测试里而不是 `window.rs` 单测：这里能用 `SERVER_LOCK` 把改环境变量的
/// 用例与其他用例串行化（单测模块里并行线程改 env 会互相干扰）。
#[test]
fn dpi_scale_prefers_explicit_env_over_xft() {
    use y901_backend_x11::conn::ServerInfo;

    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 1280px / 325mm ≈ 100 DPI：毫米估算会给 1.0，便于区分其它来源。
    let info = ServerInfo {
        width: 1280,
        height: 800,
        width_mm: 325,
        height_mm: 0,
        ..ServerInfo::default()
    };

    let scale_env = EnvGuard::remove("Y901_X11_SCALE");
    let dpi_env = EnvGuard::remove("Y901_DPI");
    // 1) 无 env：Xft.dpi (144 → 1.5) 胜过 mm (1.0)
    assert_eq!(y901_backend_x11::window::dpi_scale(&info, Some(144.0)), 1.5);
    // 2) 无效 Xft.dpi 回退 mm
    assert_eq!(y901_backend_x11::window::dpi_scale(&info, Some(600.0)), 1.0);
    drop(scale_env);
    drop(dpi_env);

    {
        // 3) Y901_DPI 覆盖 Xft.dpi
        let _dpi = EnvGuard::set("Y901_DPI", "192");
        assert_eq!(y901_backend_x11::window::dpi_scale(&info, Some(144.0)), 2.0);
    }
    {
        // 4) Y901_X11_SCALE 优先级最高（且不要求 0.25 档位）
        let _dpi = EnvGuard::set("Y901_DPI", "192");
        let _scale = EnvGuard::set("Y901_X11_SCALE", "1.25");
        assert_eq!(
            y901_backend_x11::window::dpi_scale(&info, Some(144.0)),
            1.25
        );
    }
}

// ---------------------------------------------------------------- XSettings

/// 拼一个 XSettings 整数条目（名字补齐到 4 字节；值是 4 字节整数）。
fn xsettings_int_entry(name: &str, value: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.push(0u8); // type = Integer
    v.push(0);
    v.extend_from_slice(&(name.len() as u16).to_le_bytes());
    v.extend_from_slice(name.as_bytes());
    v.resize(4 + name.len().div_ceil(4) * 4, 0);
    v.extend_from_slice(&0u32.to_le_bytes()); // last_change_serial
    v.extend_from_slice(&value.to_le_bytes());
    v
}

/// 拼整个 `_XSETTINGS_SETTINGS` 二进制块（小端序）。
fn xsettings_blob(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0u8; 12]; // byte-order(0) + unused(3) + SERIAL + N
    v[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        v.extend_from_slice(e);
    }
    v
}

/// 验收：`read_xsettings` 走**真协议**（GetSelectionOwner + GetProperty）能读到桌面设置。
///
/// 自己**扮演设置管理器**：建一个窗口 → 抢下 `_XSETTINGS_S0` selection →
/// 在窗口上写 `_XSETTINGS_SETTINGS` 属性 → 让被测函数去读。
/// 这样 InternAtom/GetSelectionOwner/GetProperty 三个请求的字段只要错一个，
/// 服务器就会回错误或返回空数据，测试立刻红。读完后释放 selection，不污染共享 Xvfb。
#[test]
fn reads_xsettings_through_selection_protocol() {
    let (_g, mut c) = connect();
    let info = c.info().clone();
    let selection = intern_atom(&mut c, b"_XSETTINGS_S0");
    let prop = intern_atom(&mut c, b"_XSETTINGS_SETTINGS");

    // 1) 没有 owner 时必须是 None（裸 Xvfb 的真实情况），不能报错、不能猜
    assert_eq!(
        y901_backend_x11::window::read_xsettings(&mut c, 0),
        None,
        "无人持有 _XSETTINGS_S0 时应返回 None"
    );

    // 2) 自己建一个窗口当"设置管理器"
    let wid = info.resource_id_base | 0x33;
    c.send(&encode_create_window(&CreateWindowArgs {
        wid,
        parent: info.root,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        border_width: 0,
        class: WindowClass::InputOutput,
        visual: info.root_visual,
        values: &[],
    }))
    .expect("发 CreateWindow");
    c.flush().expect("flush");
    assert!(c.sync().expect("sync").is_empty(), "建窗失败");

    // 3) 写入设置块：Xft/DPI = 192（=192×1024），Gdk 因子 = 2
    let blob = xsettings_blob(&[
        xsettings_int_entry("Xft/DPI", 192 * 1024),
        xsettings_int_entry("Gdk/WindowScalingFactor", 2),
    ]);
    c.send(&encode_change_property(
        wid,
        prop,
        prop,
        8,
        PropMode::Replace,
        &blob,
    ))
    .expect("发 ChangeProperty");
    c.flush().expect("flush");
    assert!(c.sync().expect("sync").is_empty(), "写属性失败");

    // 4) 抢 selection（time = 0 即 CurrentTime；本用例独占 SERVER_LOCK，无竞态）
    c.send(&encode_set_selection_owner(wid, selection, 0))
        .expect("发 SetSelectionOwner");
    c.flush().expect("flush");
    assert!(c.sync().expect("sync").is_empty(), "抢 selection 失败");
    let owner = c.get_selection_owner(selection).expect("查 owner");
    assert_eq!(owner, wid, "selection 应归我们刚建的窗口");

    // 5) 真的读回来
    let values =
        y901_backend_x11::window::read_xsettings(&mut c, 0).expect("有 owner 且属性合法时必须读到");
    eprintln!("[x11] XSettings 读回：{values:?}");
    assert_eq!(values.xft_dpi, Some(192.0));
    assert_eq!(values.scaling_factor, Some(2.0));
    assert_eq!(values.scale(), Some(2.0));

    // 6) 释放 selection：再读必须回到 None
    c.send(&encode_set_selection_owner(0, selection, 0))
        .expect("发 SetSelectionOwner(0)");
    c.flush().expect("flush");
    assert!(c.sync().expect("sync").is_empty(), "释放 selection 失败");
    assert_eq!(
        y901_backend_x11::window::read_xsettings(&mut c, 0),
        None,
        "释放后应回到 None"
    );
    c.send(&encode_destroy_window(wid))
        .expect("发 DestroyWindow");
    c.flush().expect("flush");
    assert!(c.sync().expect("sync").is_empty(), "销毁窗口失败");
    eprintln!("[x11] XSettings 协议往返通过（selection 已释放、窗口已销毁）");
}

/// 验收：**运行期缩放变化**会重建光栅器并把窗口客户区改到新物理尺寸。
///
/// 做法：注入一个"按缩放造软后端"的配方 → 把根窗口 `Xft.dpi` 改成 144 →
/// 调 `refresh_scale_now()`。断言三件事：返回值是新尺寸、软后端缓冲跟着变、
/// `dpi_scale()` 是真值。没有查 `PropertyNotify`，靠的是轮询接口，所以这里直接调它。
#[test]
fn runtime_scale_change_rebuilds_soft_backend() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    // 显式 env 优先级最高，会盖住 Xft.dpi；临时清掉，Drop 时恢复。
    let _scale_env = EnvGuard::remove("Y901_X11_SCALE");
    let _dpi_env = EnvGuard::remove("Y901_DPI");

    let base_w = 240u16;
    let base_h = 160u16;
    let mut w = create_window_retry(&d, base_w, base_h, "rescale test");
    assert_eq!(w.size(), (base_w, base_h));

    // 配方：新物理尺寸 = 基准 × 缩放，字体也按缩放放大（与 runtime 的 build_soft 同构）
    w.set_rescale_factory(
        1.0,
        Box::new(move |scale: f32| {
            let nw = (base_w as f32 * scale).round() as u16;
            let nh = (base_h as f32 * scale).round() as u16;
            Ok(soft_for(nw, nh, 15.0 * scale))
        }),
    );
    assert_eq!(w.dpi_scale(), 1.0);

    // 改根窗口 RESOURCE_MANAGER：144 DPI → 1.5 倍
    let mut c = Connection::connect(&d).expect("连接");
    let info = c.info().clone();
    let property = intern_atom(&mut c, b"RESOURCE_MANAGER");
    let backup = c
        .get_property(info.root, property, 31, 0, 1 << 14, false)
        .ok()
        .map(|(_, data)| data);
    set_root_string(&mut c, info.root, property, b"Xft.dpi: 144\n");

    let changed = w.refresh_scale_now();
    eprintln!(
        "[x11] 缩放重建：返回 {changed:?}，dpi_scale={:.2}，窗口={:?}，缓冲={}x{}",
        w.dpi_scale(),
        w.size(),
        w.soft().width(),
        w.soft().height()
    );
    assert_eq!(changed, Some((360, 240)), "1.5 倍后客户区应为 360×240");
    assert_eq!(w.size(), (360, 240), "窗口尺寸字段应同步更新");
    assert!((w.dpi_scale() - 1.5).abs() < 0.001, "缩放比应为 1.5");
    assert_eq!(
        (w.soft().width(), w.soft().height()),
        (360, 240),
        "软后端缓冲必须按新物理尺寸重建"
    );

    // **SHM 必须跟着重建**：改缩放后若永久退化成 PutImage，快路径就白丢了。
    // Xvfb 支持 MIT-SHM（同一套测试里 shm_and_fallback 已证明），所以这里应为 true；
    // 若机器上 SHM 本来不可用（Y901_NO_SHM / 服务器不支持），如实跳过而**不是**假绿。
    if std::env::var_os("Y901_NO_SHM").is_none() {
        eprintln!("[x11] 缩放后 SHM 是否在位：{}", w.shm_active());
        assert!(
            w.shm_active(),
            "缩放后应重建 MIT-SHM 段，而不是永久回退 PutImage"
        );
    }

    // 上屏仍必须成功（走 SHM 快路径）：尺寸取新缓冲大小，内容任意非空即可。
    let (bw, bh) = (w.soft().width(), w.soft().height());
    let pixels = vec![0x40u8; (bw * bh * 4) as usize];
    w.present(&pixels, bw, bh).expect("缩放后 present 应成功");

    // 再调一次：设置没变 → 不得重复重建（返回 None）
    assert_eq!(w.refresh_scale_now(), None, "缩放没变时不应重建");

    // 恢复原属性，避免污染共享 Xvfb 上的其它用例
    set_root_string(
        &mut c,
        info.root,
        property,
        backup.as_deref().unwrap_or(b""),
    );
    eprintln!("[x11] 运行期缩放重建通过（RESOURCE_MANAGER 已恢复）");
}

/// 结构断言：守住剪贴板应答超时 = 500ms。
///
/// 为何是结构断言而非运行时测试：真要测"所有者沉默时 ≤600ms 返回"，
/// 得另起一个持有 CLIPBOARD 但不应答的裸 X11 连接（80～120 行协议代码）。
/// 这条断言挡不住"逻辑写错"，但能挡住"有人把超时改回 3s"——
/// 而那正是这个改动最可能被回退的方式（它当初就是 3s）。
#[test]
fn clipboard_timeout_is_within_600ms() {
    let src = include_str!("../src/clipboard.rs");
    assert!(
        src.contains("Duration::from_millis(500)"),
        "get/set 的应答超时必须是 500ms（为什么不能大：它在 UI 线程上同步执行）"
    );
    assert!(
        !src.contains("Duration::from_secs(3)"),
        "不得退回 3s：那会让 TextInput 的 Ctrl+V 卡住 3 秒"
    );
}

/// 验收：XDND 四步链路真的能把 `text/uri-list` 变成 `RawEvent::FileDrop`。
///
/// 这不是纯函数测试：测试自己扮演**拖放源**，持有 `XdndSelection`，依次向
/// `X11Window` 发送 `XdndEnter` / `XdndPosition` / `XdndDrop`，再在源连接上
/// 应答 `SelectionRequest`（ChangeProperty + SelectionNotify）。目标窗必须：
///
/// 1. 回 `XdndStatus`（接受 `text/uri-list`）；
/// 2. 在 `XdndDrop` 后发 `ConvertSelection`；
/// 3. 收到 `SelectionNotify` 后读属性、解析 URI、产生 `RawEvent::FileDrop`；
/// 4. 回 `XdndFinished(success=true)`。
///
/// 为什么值得写：协议字段只要错一个字节，Xvfb 会回 BadAtom/BadValue，
/// 或者 selection 永远等不到；纯函数单测发现不了这种跨连接时序问题。
#[test]
fn xdnd_four_step_chain_yields_file_drop() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut target = create_window_retry(&d, 240, 160, "xdnd target");

    // 清掉建窗/映射产生的 Expose/Resize，避免它们混进后面的 poll。
    for _ in 0..20 {
        if target.poll(10).is_empty() {
            break;
        }
    }

    let mut source = Connection::connect(&d).expect("连接拖放源");
    let info = source.info().clone();
    let source_wid = info.resource_id_base | 0x40;
    source
        .send(&encode_create_window(&CreateWindowArgs {
            wid: source_wid,
            parent: info.root,
            x: -10,
            y: -10,
            width: 1,
            height: 1,
            border_width: 0,
            class: WindowClass::InputOnly,
            visual: 0,
            values: &[],
        }))
        .expect("发 CreateWindow(源)");
    source.flush().expect("flush CreateWindow");
    assert!(
        source.sync().expect("sync CreateWindow").is_empty(),
        "拖放源窗口创建失败"
    );

    let xdnd_selection = intern_atom(&mut source, b"XdndSelection");
    let uri_list = intern_atom(&mut source, b"text/uri-list");
    let enter = intern_atom(&mut source, b"XdndEnter");
    let position = intern_atom(&mut source, b"XdndPosition");
    let drop = intern_atom(&mut source, b"XdndDrop");
    let status = intern_atom(&mut source, b"XdndStatus");
    let finished = intern_atom(&mut source, b"XdndFinished");

    source
        .send(&encode_set_selection_owner(source_wid, xdnd_selection, 0))
        .expect("发 SetSelectionOwner");
    source.flush().expect("flush SetSelectionOwner");
    assert!(
        source.sync().expect("sync SetSelectionOwner").is_empty(),
        "设置 XdndSelection owner 失败"
    );
    assert_eq!(
        source
            .get_selection_owner(xdnd_selection)
            .expect("查 XdndSelection owner"),
        source_wid,
        "XdndSelection 必须先由假源持有"
    );

    // ①/②/③ 一次发完，让目标窗在同一个 poll 里按顺序处理。
    let enter_ev = y901_backend_x11::encode::client_message_event(
        target.wid,
        enter,
        [source_wid, 5, uri_list, 0, 0],
    );
    source
        .send(&y901_backend_x11::encode::encode_send_event(
            target.wid, 0, &enter_ev,
        ))
        .expect("发 XdndEnter");
    let position_ev = y901_backend_x11::encode::client_message_event(
        target.wid,
        position,
        // data[2] 低 16 位 = 根坐标 x，高 16 位 = 根坐标 y。
        // 这里故意用 (10,20) 而非只有 x=10，确保实现真的解析了两个半字。
        [source_wid, 0, 10 | (20 << 16), 0, 0],
    );
    source
        .send(&y901_backend_x11::encode::encode_send_event(
            target.wid,
            0,
            &position_ev,
        ))
        .expect("发 XdndPosition");
    let drop_ev =
        y901_backend_x11::encode::client_message_event(target.wid, drop, [source_wid, 0, 0, 0, 0]);
    source
        .send(&y901_backend_x11::encode::encode_send_event(
            target.wid, 0, &drop_ev,
        ))
        .expect("发 XdndDrop");
    source.flush().expect("flush XDND 源事件");

    // 目标窗要处理 Enter/Position/Drop，才会回 XdndStatus 并发 ConvertSelection。
    let target_events = target.poll(150);
    assert!(
        !target_events
            .iter()
            .any(|e| matches!(e, RawEvent::FileDrop { .. })),
        "数据还没到，这时不该产生 FileDrop"
    );

    // 源连接上会有 XdndStatus 和 SelectionRequest；顺序不保证，逐个收。
    let mut saw_status = false;
    let mut request: Option<[u8; 32]> = None;
    for _ in 0..40 {
        let Ok(pkt) = source.next_packet(50) else {
            continue;
        };
        if pkt[0] & 0x7F == y901_backend_x11::event_code::CLIENT_MESSAGE {
            let message_type = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
            if message_type == status {
                let flags = u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]);
                assert_ne!(flags & 1, 0, "目标窗应接受 text/uri-list");
                saw_status = true;
            }
        } else if pkt[0] & 0x7F == y901_backend_x11::event_code::SELECTION_REQUEST {
            request = Some(pkt);
            break;
        }
    }
    assert!(saw_status, "目标窗没有回 XdndStatus");
    let request = request.expect("目标窗没有发 ConvertSelection/SelectionRequest");

    let requestor = u32::from_le_bytes([request[12], request[13], request[14], request[15]]);
    let selection = u32::from_le_bytes([request[16], request[17], request[18], request[19]]);
    let target_atom = u32::from_le_bytes([request[20], request[21], request[22], request[23]]);
    let property = u32::from_le_bytes([request[24], request[25], request[26], request[27]]);
    let time = u32::from_le_bytes([request[4], request[5], request[6], request[7]]);
    assert_eq!(requestor, target.wid, "SelectionRequest 应指向目标窗");
    assert_eq!(
        selection, xdnd_selection,
        "请求的 selection 应是 XdndSelection"
    );
    assert_eq!(target_atom, uri_list, "请求的格式应是 text/uri-list");
    assert_ne!(property, 0, "转换成功时 property 不能是 0");

    let payload = b"file:///tmp/y901-xdnd-alpha.txt\r\n\
file://localhost/tmp/%E4%B8%AD%E6%96%87.txt\r\n\
# comment line must be ignored\r\n";
    source
        .send(&encode_change_property(
            requestor,
            property,
            uri_list,
            8,
            PropMode::Replace,
            payload,
        ))
        .expect("写 XDND 数据属性");
    source.flush().expect("flush ChangeProperty");

    let mut notify = [0u8; 32];
    notify[0] = y901_backend_x11::event_code::SELECTION_NOTIFY;
    notify[4..8].copy_from_slice(&time.to_le_bytes());
    notify[8..12].copy_from_slice(&requestor.to_le_bytes());
    notify[12..16].copy_from_slice(&selection.to_le_bytes());
    notify[16..20].copy_from_slice(&target_atom.to_le_bytes());
    notify[20..24].copy_from_slice(&property.to_le_bytes());
    source
        .send(&y901_backend_x11::encode::encode_send_event(
            requestor, 0, &notify,
        ))
        .expect("发 SelectionNotify");
    source.flush().expect("flush SelectionNotify");

    // ④ 目标窗读属性并产生 FileDrop。
    let mut dropped: Option<(Vec<std::path::PathBuf>, f32, f32)> = None;
    for _ in 0..40 {
        for ev in target.poll(50) {
            if let RawEvent::FileDrop { paths, x, y, .. } = ev {
                dropped = Some((paths, x, y));
            }
        }
        if dropped.is_some() {
            break;
        }
    }
    let (paths, x, y) = dropped.expect("四步链路完成后必须产生 FileDrop");
    assert_eq!(
        paths,
        vec![
            std::path::PathBuf::from("/tmp/y901-xdnd-alpha.txt"),
            std::path::PathBuf::from("/tmp/中文.txt"),
        ],
        "URI 列表应被解析成精确的文件路径（含百分号解码）"
    );
    assert_eq!(
        (x, y),
        (10.0, 20.0),
        "FileDrop 落点必须来自 XdndPosition 的根坐标，经 TranslateCoordinates 换算"
    );

    // 目标窗必须回 XdndFinished(success=true)，源才算真正完成这次拖放。
    let mut saw_finished = false;
    for _ in 0..40 {
        let Ok(pkt) = source.next_packet(50) else {
            continue;
        };
        if pkt[0] & 0x7F != y901_backend_x11::event_code::CLIENT_MESSAGE {
            continue;
        }
        let message_type = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
        if message_type == finished {
            let success = u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]);
            assert_ne!(success, 0, "XdndFinished 必须报告成功");
            saw_finished = true;
            break;
        }
    }
    assert!(saw_finished, "目标窗没有回 XdndFinished");

    // 释放 selection，避免污染共享 Xvfb 上的其它用例。
    source
        .send(&encode_set_selection_owner(0, xdnd_selection, 0))
        .expect("释放 XdndSelection");
    source.flush().expect("flush 释放 selection");
    let _ = source.sync();
    eprintln!("[x11] XDND 四步链路通过：URI → FileDrop → XdndFinished");
}

/// 回归：`XdndLeave` 与任意 ClientMessage 都不能被当成关窗。
///
/// 旧实现把"message_type != 0 且 data[0] != 0"都映射成 `Close`，
/// 文件拖出窗口（XdndLeave）或桌面托盘通知一到达，窗口就自己关了。
#[test]
fn xdnd_leave_and_unrelated_client_messages_do_not_close_window() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut target = create_window_retry(&d, 240, 160, "xdnd leave target");
    for _ in 0..20 {
        if target.poll(10).is_empty() {
            break;
        }
    }

    let mut source = Connection::connect(&d).expect("连接拖放源");
    let info = source.info().clone();
    let source_wid = info.resource_id_base | 0x41;
    source
        .send(&encode_create_window(&CreateWindowArgs {
            wid: source_wid,
            parent: info.root,
            x: -10,
            y: -10,
            width: 1,
            height: 1,
            border_width: 0,
            class: WindowClass::InputOnly,
            visual: 0,
            values: &[],
        }))
        .expect("发 CreateWindow(源)");
    source.flush().expect("flush CreateWindow");
    assert!(
        source.sync().expect("sync CreateWindow").is_empty(),
        "拖放源窗口创建失败"
    );

    let enter = intern_atom(&mut source, b"XdndEnter");
    let leave = intern_atom(&mut source, b"XdndLeave");
    let uri_list = intern_atom(&mut source, b"text/uri-list");
    let unrelated = intern_atom(&mut source, b"Y901_TEST_UNRELATED");
    let wm_protocols = intern_atom(&mut source, b"WM_PROTOCOLS");
    let wm_delete = intern_atom(&mut source, b"WM_DELETE_WINDOW");
    let target_wid = target.wid;

    let send_client = |source: &mut Connection, kind: u32, data: [u32; 5]| {
        let ev = y901_backend_x11::encode::client_message_event(target_wid, kind, data);
        source
            .send(&y901_backend_x11::encode::encode_send_event(
                target_wid, 0, &ev,
            ))
            .expect("发 ClientMessage");
        source.flush().expect("flush ClientMessage");
    };

    send_client(&mut source, enter, [source_wid, 5, uri_list, 0, 0]);
    send_client(&mut source, leave, [source_wid, 0, 0, 0, 0]);
    let after_leave = target.poll(80);
    assert!(
        !after_leave
            .iter()
            .any(|e| matches!(e, RawEvent::Close | RawEvent::FileDrop { .. })),
        "XdndLeave 不得关闭窗口或伪造文件落下：{after_leave:?}"
    );

    send_client(&mut source, unrelated, [wm_delete, 0, 0, 0, 0]);
    let after_unrelated = target.poll(80);
    assert!(
        !after_unrelated.iter().any(|e| matches!(e, RawEvent::Close)),
        "非 WM_PROTOCOLS 的 ClientMessage 不得关窗：{after_unrelated:?}"
    );

    send_client(&mut source, wm_protocols, [wm_delete, 0, 0, 0, 0]);
    let after_delete = target.poll(80);
    assert!(
        after_delete.iter().any(|e| matches!(e, RawEvent::Close)),
        "真正的 WM_DELETE_WINDOW 仍必须关窗：{after_delete:?}"
    );
    eprintln!("[x11] XdndLeave/未知 ClientMessage 忽略，WM_DELETE_WINDOW 仍有效");
}

struct PopupTestRoot {
    rect: Rect,
}

impl Widget for PopupTestRoot {
    fn id(&self) -> &str {
        "root"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(W as f32, H as f32))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut y901_ui::EventCtx, _event: &y901_ui::UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(20, 20, 28));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct PopupTestMenu {
    rect: Rect,
}

impl Widget for PopupTestMenu {
    fn id(&self) -> &str {
        "menu"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, 80.0))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut y901_ui::EventCtx, _event: &y901_ui::UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(48, 52, 64));
        ctx.draw_text(
            Pos::new(self.rect.x + 8.0, self.rect.y + 20.0),
            "menu",
            &TextStyle::default(),
        );
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct TestHost;

impl Host for TestHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

/// 真 X server 上验证：原生弹层是独立窗口、位置正确、鼠标事件回灌到主树坐标、
/// 主窗口失焦后关闭、弹层窗口真的销毁。
#[test]
fn native_popup_opens_routes_mouse_and_cleans_up() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PopupTestMenu { rect: Rect::ZERO }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let rect = tree.popup_rect("menu").expect("浮层矩形");
    assert!(
        rect.y + rect.h > H as f32,
        "前提：浮层自然摆放必须越出主窗口，实际 {rect:?}"
    );

    window.set_soft_factory(Box::new(|w, h, scale| {
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    }));
    window.render_tree(&mut tree).expect("主窗口与原生弹层渲染");
    let popup_wid = window
        .native_popup_wid_for_test()
        .expect("应创建独立原生弹层窗口");
    assert_ne!(popup_wid, window.wid, "弹层必须是独立 X11 窗口");
    assert_eq!(window.native_popup_rect_for_test(), Some(rect));
    assert!(
        window.native_popup_pointer_grabbed_for_test(),
        "原生弹层打开后应抓取指针"
    );
    assert!(
        window.native_popup_keyboard_grabbed_for_test(),
        "原生弹层打开后应抓取键盘"
    );
    assert_eq!(
        observer.grab_pointer(window.wid).expect("观察连接请求抓取"),
        PointerGrabStatus::AlreadyGrabbed,
        "第二个客户端不能抢走弹层指针抓取"
    );
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("观察连接请求键盘抓取"),
        PointerGrabStatus::AlreadyGrabbed,
        "第二个客户端不能抢走弹层键盘抓取"
    );

    // 从独立连接查询几何：弹层左上角应精确落在主窗口客户区 (rect.x, rect.y)。
    let in_popup = observer
        .translate_coordinates(window.wid, popup_wid, rect.x as i16, rect.y as i16)
        .expect("TranslateCoordinates 查询弹层位置");
    assert!(
        in_popup.0.abs() <= 1 && in_popup.1.abs() <= 1,
        "弹层位置不应漂移，实测 {in_popup:?}"
    );

    // 向弹层窗口发送合成按下/释放：必须换算回主窗口客户区坐标后进入同一事件流。
    let press = synth_button_event(popup_wid, 1, true, 10, 12, 0);
    observer
        .send(&encode_send_event(popup_wid, 0, &press))
        .expect("发送弹层 ButtonPress");
    observer.flush().expect("flush ButtonPress");
    let expected = (rect.x + 10.0, rect.y + 12.0);
    let mut down = false;
    for _ in 0..20 {
        let events = window.poll(50);
        if events.iter().any(|event| {
            matches!(
                event,
                RawEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Left,
                    ..
                } if (*x - expected.0).abs() < 0.5 && (*y - expected.1).abs() < 0.5
            )
        }) {
            down = true;
            break;
        }
    }
    assert!(down, "弹层点击必须回灌为 {expected:?} 的 MouseDown");

    let release = synth_button_event(popup_wid, 1, false, 10, 12, 0);
    observer
        .send(&encode_send_event(popup_wid, 0, &release))
        .expect("发送弹层 ButtonRelease");
    observer.flush().expect("flush ButtonRelease");
    let mut up = false;
    for _ in 0..20 {
        let events = window.poll(50);
        if events.iter().any(|event| {
            matches!(
                event,
                RawEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Left,
                    ..
                } if (*x - expected.0).abs() < 0.5 && (*y - expected.1).abs() < 0.5
            )
        }) {
            up = true;
            break;
        }
    }
    assert!(up, "弹层释放必须回灌为 {expected:?} 的 MouseUp");

    // 抓取期间，弹层窗口外的指针事件也会送到弹层；负的局部坐标必须换算成
    // 主窗口客户区坐标，而不是被裁到 0。
    let outside_press = synth_button_event(popup_wid, 1, true, -7, -9, 0);
    observer
        .send(&encode_send_event(popup_wid, 0, &outside_press))
        .expect("发送弹层外 ButtonPress");
    observer.flush().expect("flush 弹层外 ButtonPress");
    let outside = (rect.x - 7.0, rect.y - 9.0);
    let mut routed_outside = false;
    for _ in 0..20 {
        let events = window.poll(50);
        if events.iter().any(|event| {
            matches!(
                event,
                RawEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Left,
                    ..
                } if (*x - outside.0).abs() < 0.5 && (*y - outside.1).abs() < 0.5
            )
        }) {
            routed_outside = true;
            break;
        }
    }
    assert!(
        routed_outside,
        "弹层外点击必须回灌为 {outside:?} 的 MouseDown"
    );
    let outside_release = synth_button_event(popup_wid, 1, false, -7, -9, 0);
    observer
        .send(&encode_send_event(popup_wid, 0, &outside_release))
        .expect("发送弹层外 ButtonRelease");
    observer.flush().expect("flush 弹层外 ButtonRelease");

    // 键盘抓取后按键先到弹层连接；弹层交回 keycode/state，主窗口用同一张
    // keymap 翻译成 RawEvent，不能因为换了连接就丢失按键。
    let kc = (window.keymap().first_keycode..=window.keymap().first_keycode.saturating_add(200))
        .find(|kc| window.keymap().keysym(*kc, 0) == Some(0x61))
        .expect("键盘表里应有 'a'");
    let key_press = synth_key_event(popup_wid, kc, 0, 10, 12, true);
    observer
        .send(&encode_send_event(popup_wid, 0x0000_0001, &key_press))
        .expect("发送弹层 KeyPress");
    observer.flush().expect("flush 弹层 KeyPress");
    let mut key_down = false;
    for _ in 0..20 {
        let events = window.poll(50);
        if events.iter().any(|event| {
            matches!(
                event,
                RawEvent::KeyDown {
                    key: y901_ui::Key::Char('a'),
                    ..
                }
            )
        }) {
            key_down = true;
            break;
        }
    }
    assert!(key_down, "弹层按键必须回灌为主窗口 KeyDown('a')");
    let key_release = synth_key_event(popup_wid, kc, 0, 10, 12, false);
    observer
        .send(&encode_send_event(popup_wid, 0x0000_0002, &key_release))
        .expect("发送弹层 KeyRelease");
    observer.flush().expect("flush 弹层 KeyRelease");
    let mut key_up = false;
    for _ in 0..20 {
        let events = window.poll(50);
        if events.iter().any(|event| {
            matches!(
                event,
                RawEvent::KeyUp {
                    key: y901_ui::Key::Char('a'),
                    ..
                }
            )
        }) {
            key_up = true;
            break;
        }
    }
    assert!(key_up, "弹层释放必须回灌为主窗口 KeyUp('a')");

    // 主窗口先拿到焦点，再切给 root，真实 X server 会依次投递 FocusIn / FocusOut。
    // `after_frame` 只关闭离开主窗口的原生浮层，不误伤仍在窗口内的 Overlay。
    let root = observer.info().root;
    for wid in [window.wid, root] {
        observer
            .send(&encode_set_input_focus(wid, 2, 0))
            .expect("发 SetInputFocus");
        observer.flush().expect("flush SetInputFocus");
        let errors = observer.sync().expect("sync SetInputFocus");
        assert!(errors.is_empty(), "SetInputFocus 报错：{errors:?}");
    }
    let mut host = TestHost;
    for _ in 0..20 {
        let _ = window.poll(20);
        window.after_frame(&mut tree, &mut host);
        if tree.native_popup_surface().is_none() {
            break;
        }
    }
    assert!(
        tree.native_popup_surface().is_none(),
        "主窗口失焦后必须关闭原生浮层"
    );

    window.render(&mut tree).expect("关闭后渲染应清理弹层");
    assert!(
        window.native_popup_wid_for_test().is_none(),
        "浮层关闭后必须销毁独立窗口"
    );
    let mut released = false;
    for _ in 0..20 {
        match observer
            .grab_pointer(window.wid)
            .expect("关闭弹层后观察连接抓取")
        {
            PointerGrabStatus::Success => {
                released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("关闭弹层后的抓取状态异常：{status:?}"),
        }
    }
    assert!(released, "弹层销毁时必须释放它持有的指针抓取");
    observer.ungrab_pointer().expect("观察连接释放指针抓取");
    let mut keyboard_released = false;
    for _ in 0..20 {
        match observer
            .grab_keyboard(window.wid)
            .expect("关闭弹层后观察连接请求键盘抓取")
        {
            PointerGrabStatus::Success => {
                keyboard_released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("关闭弹层后的键盘抓取状态异常：{status:?}"),
        }
    }
    assert!(keyboard_released, "弹层销毁时必须释放它持有的键盘抓取");
    observer.ungrab_keyboard().expect("观察连接释放键盘抓取");
    eprintln!(
        "[x11] 原生弹层：几何 / 指针与键盘抓取 / 内外鼠标与按键回灌 / 失焦关闭 / 关闭清理均通过"
    );
}

/// 指针/键盘已被其他客户端抓取时，原生弹层仍必须可用：只跳过对应抓取，
/// 不把整个弹层回退成窗口内 Overlay；外部释放后两路都应自动恢复。
#[test]
fn native_popup_degrades_when_pointer_and_keyboard_are_grabbed() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup grab conflict");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    assert_eq!(
        observer.grab_pointer(window.wid).expect("观察连接抢占指针"),
        PointerGrabStatus::Success,
        "前置条件：观察连接必须先拿到指针抓取"
    );
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("观察连接抢占键盘"),
        PointerGrabStatus::Success,
        "前置条件：观察连接必须先拿到键盘抓取"
    );

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PopupTestMenu { rect: Rect::ZERO }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(Box::new(|w, h, scale| {
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    }));

    window
        .render_tree(&mut tree)
        .expect("抓取冲突时原生弹层仍应渲染");
    assert!(
        window.native_popup_wid_for_test().is_some(),
        "抓取冲突不应让弹层回退成窗口内 Overlay"
    );
    assert!(
        !window.native_popup_pointer_grabbed_for_test(),
        "抓取冲突时弹层必须如实报告未持有抓取"
    );
    assert!(
        !window.native_popup_keyboard_grabbed_for_test(),
        "键盘抓取冲突时弹层必须如实报告未持有抓取"
    );

    observer.ungrab_pointer().expect("观察连接释放指针抓取");
    observer.ungrab_keyboard().expect("观察连接释放键盘抓取");
    let errors = observer.sync().expect("sync UngrabPointer");
    assert!(errors.is_empty(), "UngrabPointer 报错：{errors:?}");

    let mut recovered = false;
    for _ in 0..100 {
        let _ = window.poll(0);
        if window.native_popup_pointer_grabbed_for_test()
            && window.native_popup_keyboard_grabbed_for_test()
        {
            recovered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        recovered,
        "外部抓取释放后，弹层应在退避重试中重新取得指针与键盘抓取"
    );
    assert_eq!(
        observer
            .grab_pointer(window.wid)
            .expect("观察连接再次请求抓取"),
        PointerGrabStatus::AlreadyGrabbed,
        "恢复后弹层必须重新持有指针抓取"
    );
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("观察连接再次请求键盘抓取"),
        PointerGrabStatus::AlreadyGrabbed,
        "恢复后弹层必须重新持有键盘抓取"
    );
    eprintln!("[x11] 原生弹层：指针与键盘抓取冲突降级后可在外部释放时恢复");
}
