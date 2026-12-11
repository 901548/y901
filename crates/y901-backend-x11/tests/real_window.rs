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

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use y901_backend_x11::conn::{Connection, PointerGrabStatus, PUT_IMAGE_MAX_BYTES};
use y901_backend_x11::encode::{
    encode_change_property, encode_configure_window, encode_create_gc, encode_create_window,
    encode_destroy_window, encode_intern_atom, encode_map_window, encode_send_event,
    encode_set_input_focus, encode_set_selection_owner, synth_key_event, ConfigureMask,
    CreateWindowArgs, GcMask, PropMode, ValueMask, WindowClass,
};
use y901_backend_x11::window::{CreateArgs, CursorShape, X11Window};
use y901_backend_x11::X11Event;
use y901_runtime::runtime::frame_step;
use y901_runtime::window::WindowBackend;
use y901_runtime::{EventSource, Host, Presenter, RawEvent, WindowAttributes};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Command, Constraints, Cursor, EventPhase, EventResult, MouseButton, PopupFocusOwner,
    PopupHosting, PopupPointerOwner, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, TextStyle,
    UiEvent, UiTree, Widget,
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

fn wait_for_viewable(sender: &mut Connection, wid: u32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match sender.get_window_attributes(wid) {
            Ok(attributes) if attributes.map_state == 2 => return,
            Ok(_) => {}
            Err(error) => panic!("等待窗口 0x{wid:X} 可绘制时失去窗口：{error}"),
        }
        if std::time::Instant::now() >= deadline {
            panic!("等待窗口 0x{wid:X} 进入 Viewable 状态超时");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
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
            writeln!(f, "{secs}\t{test_name}\t{reason}")
                .unwrap_or_else(|e| panic!("无法写入测试跳过标记 {}：{e}", path.display()));
        }
        // 写不进去必须失败：静默通过会让“没跑”伪装成“通过”。
        Err(e) => panic!("无法打开测试跳过标记 {}：{e}", path.display()),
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
    c.flush().expect("flush");
    let errs = c.sync().expect("sync");
    assert!(errs.is_empty(), "CreateWindow/MapWindow 报错：{errs:?}");
    // 有 WM 时 MapWindow 只进 MapRequest；客户窗口要等 reparent/map 完成才
    // 进入 Viewable。旧测试在这里紧跟 SetInputFocus，会在 Openbox 尚未完成
    // reparent 时拿到 BadMatch。
    wait_for_viewable(&mut c, wid);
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

/// `Presenter::present` 只接受与当前客户区完全一致的尺寸。
///
/// 旧实现把超大尺寸裁到客户区后仍返回成功，调用方无法发现帧与 viewport
/// 已经不一致；这里用一个“只小一像素”的尺寸，确保旧实现会静默成功。
#[test]
fn presenter_rejects_buffer_size_mismatch() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 200, 120, "present-size-mismatch");
    let pixels = vec![0u8; 200 * 120 * 4];

    let error = w
        .present(&pixels, 199, 120)
        .expect_err("宽度不一致必须失败，不能静默裁剪");
    assert!(error.contains("不一致"), "错误应说明尺寸不一致：{error}");
    assert_eq!(w.size(), (200, 120), "失败不能修改本地尺寸");

    let error = w
        .present(&pixels, 200, 119)
        .expect_err("高度不一致必须失败，不能静默裁剪");
    assert!(error.contains("不一致"), "错误应说明尺寸不一致：{error}");

    w.present(&pixels, 200, 120)
        .expect("尺寸一致时仍应正常上屏");
}

/// `Presenter::resize` 拒绝 0 与 u16 溢出，且失败不推进本地尺寸。
#[test]
fn presenter_resize_rejects_zero_and_overflow() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 200, 120, "present-resize-invalid");
    let original = w.size();

    assert!(w.resize(0, 120).is_err(), "0 宽必须拒绝");
    assert!(w.resize(200, 0).is_err(), "0 高必须拒绝");
    assert!(
        w.resize(u32::from(u16::MAX) + 1, 120).is_err(),
        "宽度溢出必须拒绝"
    );
    assert!(
        w.resize(200, u32::from(u16::MAX) + 1).is_err(),
        "高度溢出必须拒绝"
    );
    assert_eq!(w.size(), original, "所有非法请求都不得推进本地尺寸");

    let _ = w.poll(20);
    w.resize(240, 160)
        .expect("合法 resize 必须同时更新 X11 drawable");
    assert_eq!(w.size(), (240, 160));
    assert_eq!((w.soft().width(), w.soft().height()), (240, 160));
    w.present(&vec![0u8; 240 * 160 * 4], 240, 160)
        .expect("新尺寸上屏应成功");

    let mut probe = Connection::connect(&d).expect("连接几何探针");
    let (_, pixels) = probe
        .get_image(w.wid, 0, 0, 240, 160)
        .expect("合法 resize 后 drawable 必须已是 240x160");
    assert_eq!(pixels.len(), 240 * 160 * 4);
}

/// `Presenter::resize` 不仅要改 drawable，还要把固定尺寸窗口的
/// `WM_NORMAL_HINTS` 同步到新客户区；否则后续 WM 仍会按旧 min=max 夹取。
#[test]
fn presenter_resize_updates_fixed_window_size_hints() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut w = create_window_retry(&d, 200, 120, "present-resize-hints");
    w.apply_window_attributes(WindowAttributes::new().with_resizable(false))
        .expect("先设置固定尺寸约束");
    w.resize(240, 160)
        .expect("合法 resize 必须同时更新 drawable 与尺寸提示");
    assert_eq!(w.size(), (240, 160));

    let mut probe = Connection::connect(&d).expect("连接属性探针");
    let property = intern_atom(&mut probe, b"WM_NORMAL_HINTS");
    let (format, data) = probe
        .get_property(w.wid, property, 0, 0, 18, false)
        .expect("读取 WM_NORMAL_HINTS");
    assert_eq!(format, 32, "WM_NORMAL_HINTS 必须是 32 位数组");
    assert!(
        data.len() >= 9 * 4,
        "尺寸提示至少包含 flags/current/min/max"
    );
    let word = |index: usize| {
        u32::from_le_bytes(
            data[index * 4..index * 4 + 4]
                .try_into()
                .expect("4 字节属性项"),
        )
    };
    const PMIN_SIZE: u32 = 1 << 4;
    const PMAX_SIZE: u32 = 1 << 5;
    assert_eq!(word(0) & (PMIN_SIZE | PMAX_SIZE), PMIN_SIZE | PMAX_SIZE);
    assert_eq!(
        (word(5), word(6)),
        (240, 160),
        "min_size 必须随 resize 更新"
    );
    assert_eq!(
        (word(7), word(8)),
        (240, 160),
        "max_size 必须随 resize 更新"
    );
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
    // 16..20=child（0）；20/22=root-x/y，24/26=event-x/y，28=state。
    ev[20..22].copy_from_slice(&(event_x as u16).to_le_bytes());
    ev[22..24].copy_from_slice(&(event_y as u16).to_le_bytes());
    ev[24..26].copy_from_slice(&(event_x as u16).to_le_bytes());
    ev[26..28].copy_from_slice(&(event_y as u16).to_le_bytes());
    ev[28..30].copy_from_slice(&state.to_le_bytes());
    ev[30] = 1; // same-screen
    ev
}

fn configure_window(
    sender: &mut Connection,
    wid: u32,
    values: &[(ConfigureMask, u32)],
) -> (i16, i16) {
    let root = sender.info().root;
    let before = sender
        .translate_coordinates(wid, root, 0, 0)
        .expect("查询 ConfigureWindow 前客户区原点");
    let wm_check = intern_atom(sender, b"_NET_SUPPORTING_WM_CHECK");
    let has_wm = sender
        .get_property_all(root, wm_check, 0, false, 1024)
        .map(|(_, data)| data.chunks_exact(4).any(|word| word != [0, 0, 0, 0]))
        .unwrap_or(false);

    if has_wm {
        let atom = intern_atom(sender, b"_NET_MOVERESIZE_WINDOW");
        let mut flags = 10u32 | (1 << 12); // StaticGravity | source=application
        let (mut x, mut y, mut w, mut h) = (0u32, 0u32, 0u32, 0u32);
        for (mask, value) in values {
            match mask {
                ConfigureMask::X => {
                    flags |= 1 << 8;
                    x = *value;
                }
                ConfigureMask::Y => {
                    flags |= 1 << 9;
                    y = *value;
                }
                ConfigureMask::Width => {
                    flags |= 1 << 10;
                    w = *value;
                }
                ConfigureMask::Height => {
                    flags |= 1 << 11;
                    h = *value;
                }
                _ => panic!("该测试 helper 只支持 EWMH 的 X/Y/Width/Height：{mask:?}"),
            }
        }
        let event = y901_backend_x11::encode::client_message_event(wid, atom, [flags, x, y, w, h]);
        sender
            .send(&encode_send_event(root, (1 << 20) | (1 << 19), &event))
            .expect("发送 _NET_MOVERESIZE_WINDOW");
    } else {
        sender
            .send(&encode_configure_window(wid, values))
            .expect("发送 ConfigureWindow");
    }
    sender.flush().expect("flush ConfigureWindow");
    let errors = sender.sync().expect("sync ConfigureWindow");
    assert!(errors.is_empty(), "ConfigureWindow 报错：{errors:?}");

    let has_position = values
        .iter()
        .any(|(mask, _)| matches!(mask, ConfigureMask::X | ConfigureMask::Y));
    if !has_position {
        return sender
            .translate_coordinates(wid, root, 0, 0)
            .expect("查询 ConfigureWindow 后的客户区原点");
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let now = sender
            .translate_coordinates(wid, root, 0, 0)
            .expect("查询 ConfigureWindow 后的客户区原点");
        if now != before {
            return now;
        }
        if std::time::Instant::now() >= deadline {
            panic!("等待 WM 移动窗口超时：原点仍为 {before:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// UnmapWindow：opcode 10，length=2（含请求头），窗口 ID 在字节 4-7。
fn unmap_window(sender: &mut Connection, wid: u32) {
    let mut request = [0u8; 8];
    request[0] = 10;
    request[2..4].copy_from_slice(&2u16.to_le_bytes());
    request[4..8].copy_from_slice(&wid.to_le_bytes());
    sender.send(&request).expect("发送 UnmapWindow");
    sender.flush().expect("flush UnmapWindow");
    let errors = sender.sync().expect("sync UnmapWindow");
    assert!(errors.is_empty(), "UnmapWindow 报错：{errors:?}");
}

/// 把真实指针移动到根窗口指定位置。
///
/// 回归测试不能只发合成 `MotionNotify`：`QueryPointer` 读的是服务器里的真实
/// 指针位置，必须先让指针真的到位，才能验证窗口移动后的重新命中。
fn warp_pointer(sender: &mut Connection, dst_window: u32, x: i16, y: i16) {
    // WarpPointer: opcode 41, length 6, src-window=0, dst-window, src-x/y/width/height,
    // dst-x/y。src-window=None 时按 dst-window 的绝对坐标移动。
    let mut request = Vec::with_capacity(24);
    request.push(41);
    request.push(0);
    request.extend_from_slice(&6u16.to_le_bytes());
    request.extend_from_slice(&0u32.to_le_bytes());
    request.extend_from_slice(&dst_window.to_le_bytes());
    request.extend_from_slice(&0i16.to_le_bytes());
    request.extend_from_slice(&0i16.to_le_bytes());
    request.extend_from_slice(&0u16.to_le_bytes());
    request.extend_from_slice(&0u16.to_le_bytes());
    request.extend_from_slice(&x.to_le_bytes());
    request.extend_from_slice(&y.to_le_bytes());
    sender.send(&request).expect("发送 WarpPointer");
    sender.flush().expect("flush WarpPointer");
    let errors = sender.sync().expect("sync WarpPointer");
    assert!(errors.is_empty(), "WarpPointer 报错：{errors:?}");
}

fn xtest_opcode(sender: &mut Connection) -> u8 {
    sender
        .query_extension(b"XTEST")
        .expect("查询 XTEST 扩展")
        .expect("Xvfb 未提供 XTEST 扩展；禁止用 XSendEvent 冒充真实抓取回归")
}

fn xtest_fake_input(
    sender: &mut Connection,
    opcode: u8,
    event_type: u8,
    detail: u8,
    root: u32,
    root_x: i16,
    root_y: i16,
) {
    // XTestFakeInput：36 字节，length=9（含 4 字节请求头）；type/detail 后是
    // time/root，rootX/rootY 在 24..28。
    let mut request = [0u8; 36];
    request[0] = opcode;
    request[1] = 2;
    request[2..4].copy_from_slice(&9u16.to_le_bytes());
    request[4] = event_type;
    request[5] = detail;
    request[12..16].copy_from_slice(&root.to_le_bytes());
    request[24..26].copy_from_slice(&root_x.to_le_bytes());
    request[26..28].copy_from_slice(&root_y.to_le_bytes());
    sender.send(&request).expect("发送 XTestFakeInput");
    sender.flush().expect("flush XTestFakeInput");
    let errors = sender.sync().expect("sync XTestFakeInput");
    assert!(errors.is_empty(), "XTestFakeInput 报错：{errors:?}");
}

fn xtest_motion(sender: &mut Connection, opcode: u8, root: u32, x: i16, y: i16) {
    xtest_fake_input(sender, opcode, 6, 0, root, x, y);
}

fn xtest_button(
    sender: &mut Connection,
    opcode: u8,
    root: u32,
    pressed: bool,
    button: u8,
    x: i16,
    y: i16,
) {
    // XTest 的按键请求同样带 root 坐标；传 0,0 会把指针瞬移到原点再按下。
    xtest_fake_input(
        sender,
        opcode,
        if pressed { 4 } else { 5 },
        button,
        root,
        x,
        y,
    );
}

/// XTest 按键状态属于整个 X server，不会随窗口/连接销毁而复位。
/// 使用独立连接在 Drop 中释放，保证断言失败时也不会把按键泄漏给后续测试。
struct HeldXTestButton {
    display: String,
    opcode: u8,
    root: u32,
    button: u8,
    x: i16,
    y: i16,
}

impl HeldXTestButton {
    fn press(
        display: &str,
        sender: &mut Connection,
        opcode: u8,
        root: u32,
        button: u8,
        x: i16,
        y: i16,
    ) -> Self {
        xtest_button(sender, opcode, root, true, button, x, y);
        Self {
            display: display.to_string(),
            opcode,
            root,
            button,
            x,
            y,
        }
    }
}

impl Drop for HeldXTestButton {
    fn drop(&mut self) {
        let Ok(mut sender) = Connection::connect(&self.display) else {
            return;
        };
        xtest_button(
            &mut sender,
            self.opcode,
            self.root,
            false,
            self.button,
            self.x,
            self.y,
        );
    }
}

fn poll_mouse_move(window: &mut X11Window, expected: Pos) -> Vec<RawEvent> {
    let mut batch = Vec::new();
    for _ in 0..20 {
        let events = window.poll(50);
        let hit = events.iter().any(|event| {
            matches!(
                event,
                RawEvent::MouseMove { x, y }
                    if (*x - expected.x).abs() < 0.5 && (*y - expected.y).abs() < 0.5
            )
        });
        batch.extend(events);
        if hit {
            return batch;
        }
    }
    panic!("未收到坐标 {expected:?} 的 MouseMove，已收集：{batch:?}");
}

fn pointer_grab_is_available(sender: &mut Connection, wid: u32) -> bool {
    for _ in 0..40 {
        match sender.grab_pointer(wid).expect("观察连接请求指针抓取") {
            PointerGrabStatus::Success => {
                sender.ungrab_pointer().expect("观察连接释放指针抓取");
                return true;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("指针抓取状态异常：{status:?}"),
        }
    }
    false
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

    let mut sender = Connection::connect(&d).expect("发送端连接");

    // 真实 WM 可能在 MapWindow 后立即给新窗口焦点；不能用“刚建窗必须无焦点”
    // 作为前置。这里统一走公开的 EWMH 聚焦路径，再验证 FocusIn 语义。
    focus_main_window_ime(&mut w, &mut sender);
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

    let stealer = focus_external_window(&d, &mut sender, "focus external");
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

    drop(stealer);
    focus_main_window_ime(&mut w, &mut sender);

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

/// WM 可能在 IME 安装前就把输入焦点给窗口；此后不会再有新的 FocusIn。
/// `set_ime` 必须查询服务器当前焦点并补一次 `focus_in`，热替换也要先结束旧
/// 上下文再激活新上下文，不能停在 `ime_focused=false`。
#[test]
fn ime_installed_after_focus_restores_focus_without_a_new_focus_event() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, 240, 160, "late ime focus");
    drain_initial_window_events(&mut window);

    focus_main_window_ime(&mut window, &mut observer);
    assert!(
        window.ime_focused(),
        "前置：窗口应在安装 IME 前已获得 X input focus"
    );
    drain_initial_window_events(&mut window);

    let first = RecordingIme::default();
    let first_events = Arc::clone(&first.focus_events);
    window.set_ime(Box::new(first));
    assert!(window.ime_focused(), "安装 IME 后必须立即恢复焦点状态");
    assert_eq!(
        *first_events
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        vec![true],
        "安装 IME 必须补一次 focus_in，不能等待新的 FocusIn"
    );

    let second = RecordingIme::default();
    let second_events = Arc::clone(&second.focus_events);
    window.set_ime(Box::new(second));
    assert!(window.ime_focused(), "热替换 IME 后必须保持焦点状态");
    assert_eq!(
        *first_events
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        vec![true, false],
        "热替换前必须结束旧上下文"
    );
    assert_eq!(
        *second_events
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        vec![true],
        "新上下文必须在已聚焦窗口上立即 focus_in"
    );

    drain_initial_window_events(&mut window);
    assert!(window.ime_focused(), "后续空轮询不得清掉 IME 焦点");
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

/// 验收：所有光标形状都能真正创建并应用到窗口（服务器无错误）。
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
        y901_backend_x11::window::CursorShape::ResizeHorizontal,
        y901_backend_x11::window::CursorShape::ResizeVertical,
        y901_backend_x11::window::CursorShape::Grab,
        y901_backend_x11::window::CursorShape::Default,
    ] {
        w.set_cursor(shape).expect("设置光标");
        eprintln!("[x11] 光标已切换：{shape:?}");
    }

    // 再切一次相同形状（鹂等路径，不应发请求也不应报错）
    w.set_cursor(y901_backend_x11::window::CursorShape::Default)
        .expect("鹂等设置");

    // 关键语义：**光标创建失败不能影响窗口可用**。
    // 错误属于 `w` 自己的连接；必须用同一连接同步，另开 probe 连接看不到这些错误。
    let errs = w.sync_errors_for_test().expect("同步窗口自己的连接");
    assert!(errs.is_empty(), "光标操作报错：{errs:?}");
    assert_eq!(
        w.cursor_shape_for_test(),
        y901_backend_x11::window::CursorShape::Default,
        "最后一次请求应记录为 Default"
    );
    if let Some(applied) = w.cursor_applied_shape_for_test() {
        assert_eq!(
            applied,
            y901_backend_x11::window::CursorShape::Default,
            "有 cursor 资源时，实际应用值也必须同步"
        );
    }

    // 资源失败时请求值仍可记录，但实际应用值必须明确为 None，不能伪报成功。
    w.drop_cursor_resources_for_test();
    w.set_cursor(y901_backend_x11::window::CursorShape::Text)
        .expect("资源失败不应影响窗口可用");
    assert_eq!(
        w.cursor_shape_for_test(),
        y901_backend_x11::window::CursorShape::Text,
        "诊断仍应保留请求形状"
    );
    assert_eq!(
        w.cursor_applied_shape_for_test(),
        None,
        "cursor 资源不可用时不得把请求值伪报为实际值"
    );
    eprintln!("[x11] ✅ 所有光标形状应用成功，服务器无错误");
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

/// 回归：缩放变化时，已经打开的原生弹层也必须换掉旧字体引擎。
#[test]
fn runtime_scale_change_rebuilds_open_native_popup() {
    let _g = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let _scale_env = EnvGuard::remove("Y901_X11_SCALE");
    let _dpi_env = EnvGuard::remove("Y901_DPI");

    let mut w = create_window_retry(&d, W, H, "popup rescale test");
    for _ in 0..20 {
        if w.poll(10).is_empty() {
            break;
        }
    }

    let popup_scales = Arc::new(Mutex::new(Vec::new()));
    w.set_soft_factory(recording_popup_soft_factory(Arc::clone(&popup_scales)));
    w.set_rescale_factory(
        1.0,
        Box::new(|scale: f32| {
            let nw = (W as f32 * scale).round() as u16;
            let nh = (H as f32 * scale).round() as u16;
            Ok(soft_for(nw, nh, 15.0 * scale))
        }),
    );

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), w.soft());
    assert!(tree.open_popup(
        Box::new(PopupTestMenu { rect: Rect::ZERO }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), w.soft());
    w.render_tree(&mut tree).expect("创建原生弹层");

    let initial_wid = w.native_popup_wid_for_test().expect("初始弹层窗口");
    assert_ne!(initial_wid, w.wid, "弹层必须是独立 X11 窗口");
    let before = w
        .native_popup_font_metrics_for_test()
        .expect("初始弹层字体度量");
    assert!((before.3 - 1.0).abs() < 0.001, "初始 DPI 应为 1.0");
    assert_eq!(
        popup_scales
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_slice(),
        &[1.0],
        "弹层首次创建应只调用一次 1.0 配方"
    );

    let mut c = Connection::connect(&d).expect("连接");
    let info = c.info().clone();
    let property = intern_atom(&mut c, b"RESOURCE_MANAGER");
    let backup = c
        .get_property(info.root, property, 31, 0, 1 << 14, false)
        .ok()
        .map(|(_, data)| data);
    // 先把基线固定为 96，避免共享 Xvfb 上残留的 Xft.dpi 让 refresh 误判“没变化”。
    set_root_string(&mut c, info.root, property, b"Xft.dpi: 96\n");
    assert_eq!(
        w.refresh_scale_now(),
        None,
        "96 DPI 相对当前 1.0 不应触发重建"
    );
    set_root_string(&mut c, info.root, property, b"Xft.dpi: 120\n");

    assert_eq!(w.refresh_scale_now(), Some((400, 250)));
    assert_eq!(
        w.native_popup_wid_for_test(),
        None,
        "缩放变化必须先销毁旧弹层，防止继续使用旧字体引擎"
    );

    w.relayout(&mut tree);
    w.render_tree(&mut tree).expect("按新缩放重建原生弹层");
    let new_wid = w.native_popup_wid_for_test().expect("重建后的弹层窗口");
    assert_ne!(new_wid, w.wid, "重建后的弹层仍必须是独立 X11 窗口");
    let after = w
        .native_popup_font_metrics_for_test()
        .expect("重建后弹层字体度量");
    assert!((after.3 - 1.25).abs() < 0.001, "弹层 DPI 应为 1.25");
    assert!(
        after.2 > before.2,
        "弹层字体像素尺寸必须随缩放变大：{} -> {}",
        before.2,
        after.2
    );
    assert!(
        popup_scales
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&1.25),
        "重建必须调用 1.25 的软后端配方"
    );

    set_root_string(
        &mut c,
        info.root,
        property,
        backup.as_deref().unwrap_or(b""),
    );
    eprintln!("[x11] 原生弹层运行期缩放重建通过");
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
    let root = info.root;
    wait_for_viewable(&mut source, target.wid);
    let target_origin = source
        .translate_coordinates(target.wid, root, 0, 0)
        .expect("查询 XDND 目标窗口根坐标");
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
    let position_root = (target_origin.0 + 10, target_origin.1 + 20);
    let position_ev = y901_backend_x11::encode::client_message_event(
        target.wid,
        position,
        // data[2] 低 16 位 = 根坐标 x，高 16 位 = 根坐标 y。
        // 目标窗口在真实 WM 下会被重父化到 frame，不能假设客户区在根原点。
        [
            source_wid,
            0,
            (position_root.0 as u16 as u32) | ((position_root.1 as u16 as u32) << 16),
            0,
            0,
        ],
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

    fn event(&mut self, ctx: &mut y901_ui::EventCtx, event: &y901_ui::UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { .. } => {
                ctx.set_pointer_capture(self.id().to_string());
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => {
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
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

#[derive(Clone)]
struct PointerProbe {
    downs: Rc<Cell<u32>>,
    ups: Rc<Cell<u32>>,
    losses: Rc<Cell<u32>>,
    moves: Rc<RefCell<Vec<Pos>>>,
    leaves: Rc<Cell<u32>>,
    open: Rc<Cell<bool>>,
}

impl Default for PointerProbe {
    fn default() -> Self {
        Self {
            downs: Rc::default(),
            ups: Rc::default(),
            losses: Rc::default(),
            moves: Rc::default(),
            leaves: Rc::default(),
            open: Rc::new(Cell::new(true)),
        }
    }
}

struct PointerProbeWidget {
    id: &'static str,
    desired: Size,
    rect: Rect,
    probe: PointerProbe,
}

impl PointerProbeWidget {
    fn new(id: &'static str, desired: Size, probe: PointerProbe) -> Self {
        Self {
            id,
            desired,
            rect: Rect::ZERO,
            probe,
        }
    }
}

impl Widget for PointerProbeWidget {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(self.desired)
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn is_open(&self) -> bool {
        self.probe.open.get()
    }

    fn event(&mut self, ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { .. } => {
                self.probe
                    .downs
                    .set(self.probe.downs.get().saturating_add(1));
                ctx.set_pointer_capture(self.id().to_string());
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => {
                self.probe.ups.set(self.probe.ups.get().saturating_add(1));
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            UiEvent::MouseMove { pos } => {
                self.probe.moves.borrow_mut().push(*pos);
                EventResult::Handled
            }
            UiEvent::MouseLeave => {
                self.probe
                    .leaves
                    .set(self.probe.leaves.get().saturating_add(1));
                EventResult::Ignored
            }
            _ => EventResult::Ignored,
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.probe
            .losses
            .set(self.probe.losses.get().saturating_add(1));
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(50, 80, 110));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct NativeStackPopup {
    id: &'static str,
    rect: Rect,
}

impl Widget for NativeStackPopup {
    fn id(&self) -> &str {
        self.id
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

    fn event(&mut self, ctx: &mut y901_ui::EventCtx, event: &y901_ui::UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { .. } => {
                ctx.set_pointer_capture(self.id().to_string());
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => {
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(48, 52, 64));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

type PopupTrace = Rc<RefCell<Vec<(&'static str, EventPhase, &'static str)>>>;

fn popup_pointer_action(event: &UiEvent) -> Option<&'static str> {
    match event {
        UiEvent::MouseDown { .. } => Some("down"),
        UiEvent::MouseUp { .. } => Some("up"),
        _ => None,
    }
}

struct PopupTargetItem {
    rect: Rect,
    trace: PopupTrace,
}

impl Widget for PopupTargetItem {
    fn id(&self) -> &str {
        "menu.item"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(80.0, 24.0))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> EventResult {
        let Some(action) = popup_pointer_action(event) else {
            return EventResult::Ignored;
        };
        self.trace
            .borrow_mut()
            .push(("menu.item", ctx.phase, action));
        ctx.allow_propagation();
        EventResult::Handled
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(70, 110, 150));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct PopupTargetMenu {
    rect: Rect,
    children: Vec<Box<dyn Widget>>,
    trace: PopupTrace,
}

impl PopupTargetMenu {
    fn new(trace: PopupTrace) -> Self {
        Self {
            rect: Rect::ZERO,
            children: vec![Box::new(PopupTargetItem {
                rect: Rect::ZERO,
                trace: trace.clone(),
            })],
            trace,
        }
    }
}

impl Widget for PopupTargetMenu {
    fn id(&self) -> &str {
        "menu"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, 80.0))
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        let child_rect = Rect::new(rect.x + 8.0, rect.y + 24.0, 80.0, 24.0);
        for child in &mut self.children {
            let size = cache.measure(
                child.as_mut(),
                metrics,
                Constraints::loose(child_rect.size()),
            );
            child.arrange(
                Rect::new(child_rect.x, child_rect.y, size.w, size.h),
                metrics,
                cache,
            );
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn event(&mut self, ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> EventResult {
        let Some(action) = popup_pointer_action(event) else {
            return EventResult::Ignored;
        };
        if action == "down" {
            // 捕获实际被按下的子控件（冒泡阶段 ctx.target 仍是 menu.item），
            // 这样 MouseUp 的 Capture→Target→Bubble 路径仍覆盖该子控件。
            let target = ctx.target.clone();
            ctx.set_pointer_capture(target);
        } else {
            ctx.release_pointer_capture();
        }
        self.trace.borrow_mut().push(("menu", ctx.phase, action));
        ctx.allow_propagation();
        EventResult::Handled
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(48, 52, 64));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

/// 指针在左半区要 I 型、右半区要手型，用来证明 `after_frame` 使用了最新位置。
struct CursorTestRoot {
    rect: Rect,
}

impl Widget for CursorTestRoot {
    fn id(&self) -> &str {
        "cursor-root"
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

    fn cursor_at(&self, pos: Pos) -> Cursor {
        if pos.x < W as f32 / 2.0 {
            Cursor::Text
        } else {
            Cursor::Pointer
        }
    }
}

/// 可聚焦的 IME 测试控件：收到组字事件时把候选点钉在自身左上角偏移处。
struct ImeField {
    id: &'static str,
    desired: Size,
    rect: Rect,
}

impl ImeField {
    const CANDIDATE_DX: f32 = 5.0;
    const CANDIDATE_DY: f32 = 9.0;

    fn candidate(&self) -> Pos {
        Pos::new(
            self.rect.x + Self::CANDIDATE_DX,
            self.rect.y + Self::CANDIDATE_DY,
        )
    }
}

impl Widget for ImeField {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(self.desired)
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn focusable(&self) -> bool {
        true
    }

    fn event(&mut self, ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Compose(_) => {
                ctx.set_ime_candidate(self.candidate());
                EventResult::Redraw
            }
            UiEvent::MouseDown { .. } => {
                ctx.set_pointer_capture(self.id().to_string());
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => {
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(30, 36, 44));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

/// 主树根：持有一个固定的主输入框，用来验证弹层关闭后的焦点恢复与 IME。
struct ImeTestRoot {
    rect: Rect,
    children: Vec<Box<dyn Widget>>,
}

impl Widget for ImeTestRoot {
    fn id(&self) -> &str {
        "ime-root"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(W as f32, H as f32))
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        let child_rect = Rect::new(rect.x + 20.0, rect.y + 24.0, 120.0, 40.0);
        for child in &mut self.children {
            let size = child.measure(metrics, Constraints::loose(child_rect.size()), cache);
            child.arrange(
                Rect::new(child_rect.x, child_rect.y, size.w, size.h),
                metrics,
                cache,
            );
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn event(&mut self, _ctx: &mut y901_ui::EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(18, 20, 26));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

/// 原生弹层整块都是手型，和底层根控件的 I 型形成明确对比。
struct CursorPopupMenu {
    rect: Rect,
}

impl Widget for CursorPopupMenu {
    fn id(&self) -> &str {
        "cursor-popup"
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

    fn event(&mut self, _ctx: &mut y901_ui::EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(48, 52, 64));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }

    fn cursor_at(&self, _pos: Pos) -> Cursor {
        Cursor::Pointer
    }
}

type ImePositions = Arc<Mutex<Vec<(i32, i32, i32, i32)>>>;
type ImeFocusEvents = Arc<Mutex<Vec<bool>>>;
type ImeResets = Arc<Mutex<u32>>;
type ImeKeys = Arc<Mutex<Vec<u32>>>;

#[derive(Clone, Default)]
struct RecordingIme {
    positions: ImePositions,
    focus_events: ImeFocusEvents,
    resets: ImeResets,
    keys: ImeKeys,
}

impl y901_backend_x11::ime::ImeClient for RecordingIme {
    fn available(&self) -> bool {
        true
    }

    fn filter_key(
        &mut self,
        _keyval: u32,
        keycode: u32,
        _state: u32,
    ) -> y901_backend_x11::ime::KeyOutcome {
        self.keys
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(keycode);
        y901_backend_x11::ime::KeyOutcome::Forward
    }

    fn set_cursor_location(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.positions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((x, y, w, h));
    }

    fn focus_in(&mut self) {
        self.focus_events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(true);
    }

    fn focus_out(&mut self) {
        self.focus_events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(false);
    }

    fn reset(&mut self) {
        *self
            .resets
            .lock()
            .unwrap_or_else(|error| error.into_inner()) += 1;
    }

    fn take_events(&mut self) -> Vec<y901_backend_x11::ime::ImeEvent> {
        Vec::new()
    }
}

/// 独立弹层 IME 工厂的最小可观测替身。
///
/// 每个 factory 调用代表一个真实 InputContext；队列、焦点、候选和 Drop
/// 都按 context 编号记录，测试据此证明没有串层。
type PopupImePosition = (usize, i32, i32, i32, i32);

#[derive(Default)]
struct PopupImeHarnessLog {
    created: Mutex<Vec<usize>>,
    focus: Mutex<Vec<(usize, bool)>>,
    resets: Mutex<Vec<usize>>,
    keys: Mutex<Vec<(usize, u32)>>,
    positions: Mutex<Vec<PopupImePosition>>,
    dropped: Mutex<Vec<usize>>,
}

type PopupImeQueue = Arc<Mutex<VecDeque<y901_backend_x11::ime::ImeEvent>>>;

struct IsolatedPopupIme {
    id: usize,
    log: Arc<PopupImeHarnessLog>,
    queue: PopupImeQueue,
    consume_keys: bool,
}

impl y901_backend_x11::ime::ImeClient for IsolatedPopupIme {
    fn available(&self) -> bool {
        true
    }

    fn filter_key(
        &mut self,
        _keyval: u32,
        keycode: u32,
        _state: u32,
    ) -> y901_backend_x11::ime::KeyOutcome {
        self.log
            .keys
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((self.id, keycode));
        if self.consume_keys {
            y901_backend_x11::ime::KeyOutcome::Consumed
        } else {
            y901_backend_x11::ime::KeyOutcome::Forward
        }
    }

    fn set_cursor_location(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.log
            .positions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((self.id, x, y, w, h));
    }

    fn focus_in(&mut self) {
        self.log
            .focus
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((self.id, true));
    }

    fn focus_out(&mut self) {
        self.log
            .focus
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((self.id, false));
    }

    fn reset(&mut self) {
        self.log
            .resets
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(self.id);
    }

    fn take_events(&mut self) -> Vec<y901_backend_x11::ime::ImeEvent> {
        self.queue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain(..)
            .collect()
    }
}

impl Drop for IsolatedPopupIme {
    fn drop(&mut self) {
        self.log
            .dropped
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(self.id);
    }
}

#[derive(Clone)]
struct IsolatedPopupImeHarness {
    log: Arc<PopupImeHarnessLog>,
    queues: Arc<Mutex<Vec<PopupImeQueue>>>,
    next: Arc<Mutex<usize>>,
    fail_ids: Vec<usize>,
    consume_keys: bool,
}

impl IsolatedPopupImeHarness {
    fn new(fail_ids: Vec<usize>, consume_keys: bool) -> Self {
        Self {
            log: Arc::new(PopupImeHarnessLog::default()),
            queues: Arc::new(Mutex::new(Vec::new())),
            next: Arc::new(Mutex::new(0)),
            fail_ids,
            consume_keys,
        }
    }

    fn factory(&self) -> y901_backend_x11::window::PopupImeFactory {
        let log = Arc::clone(&self.log);
        let queues = Arc::clone(&self.queues);
        let next = Arc::clone(&self.next);
        let fail_ids = self.fail_ids.clone();
        let consume_keys = self.consume_keys;
        Box::new(move || {
            let mut next_id = next.lock().unwrap_or_else(|error| error.into_inner());
            let id = *next_id;
            *next_id += 1;
            if fail_ids.contains(&id) {
                return Err(format!("POPUP_IME_FAIL_{id}"));
            }
            let queue = Arc::new(Mutex::new(VecDeque::new()));
            queues
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(Arc::clone(&queue));
            log.created
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(id);
            Ok(Box::new(IsolatedPopupIme {
                id,
                log: Arc::clone(&log),
                queue,
                consume_keys,
            }))
        })
    }

    fn queue(&self, id: usize) -> PopupImeQueue {
        Arc::clone(
            self.queues
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(id)
                .unwrap_or_else(|| panic!("missing popup IME context {id}")),
        )
    }

    fn push_event(&self, id: usize, event: y901_backend_x11::ime::ImeEvent) {
        self.queue(id)
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push_back(event);
    }

    fn created(&self) -> Vec<usize> {
        self.log
            .created
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn focus(&self) -> Vec<(usize, bool)> {
        self.log
            .focus
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn keys(&self) -> Vec<(usize, u32)> {
        self.log
            .keys
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn positions(&self) -> Vec<PopupImePosition> {
        self.log
            .positions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn dropped(&self) -> Vec<usize> {
        self.log
            .dropped
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

struct ImeHost {
    position: (f32, f32),
}

/// 只转发 `UiTree::take_pending_ime()`，用来证明后端没有自己缓存陈旧坐标。
#[derive(Default)]
struct PendingImeHost {
    seen: Vec<Pos>,
}

impl Host for PendingImeHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn ime_position(&mut self, tree: &mut UiTree) -> Option<(f32, f32)> {
        let pos = tree.take_pending_ime()?;
        self.seen.push(pos);
        Some((pos.x, pos.y))
    }
}

impl Host for ImeHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn ime_position(&mut self, _tree: &mut UiTree) -> Option<(f32, f32)> {
        Some(self.position)
    }
}

struct TestHost;

impl Host for TestHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

#[derive(Default)]
struct CloseCountingHost {
    requests: usize,
    approve: bool,
}

impl Host for CloseCountingHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        self.requests += 1;
        self.approve
    }
}

/// 回归：`after_frame` 必须用最近一次鼠标位置查询控件光标，并真正切换系统光标。
#[test]
fn after_frame_uses_last_pointer_for_the_system_cursor() {
    let (_g, mut sender) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "cursor routing");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(CursorTestRoot { rect: Rect::ZERO }));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let mut host = TestHost;
    let root = sender.info().root;
    let origin = sender
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询客户区原点");

    for (x, y, expected) in [
        (W / 4, H / 2, CursorShape::Text),
        (W * 3 / 4, H / 2, CursorShape::Pointer),
    ] {
        // 真实 WM 会在重父化后设置 `pointer_refresh_pending`，`after_frame`
        // 必须用服务器真实指针位置。若这里只发合成 MotionNotify，下一次
        // QueryPointer 会把测试坐标覆盖掉。
        warp_pointer(&mut sender, root, origin.0 + x as i16, origin.1 + y as i16);

        let mut received = false;
        for _ in 0..20 {
            if window.poll(50).iter().any(|event| {
                matches!(
                    event,
                    RawEvent::MouseMove { x: got_x, y: got_y }
                        if (*got_x - x as f32).abs() < 0.5 && (*got_y - y as f32).abs() < 0.5
                )
            }) {
                received = true;
                break;
            }
        }
        assert!(received, "未收到 ({x}, {y}) 的 MouseMove");

        window.after_frame(&mut tree, &mut host);
        assert_eq!(
            window.cursor_shape_for_test(),
            expected,
            "({x}, {y}) 应按控件命中结果切换光标"
        );
    }
}

/// 回归：窗口在静止指针下移动后，必须 QueryPointer 重新计算客户区命中。
#[test]
fn stationary_pointer_is_recomputed_after_window_move() {
    let (_g, mut sender) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "stationary pointer after move");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(CursorTestRoot { rect: Rect::ZERO }));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let mut host = TestHost;
    let root = sender.info().root;
    let origin = sender
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询初始客户区原点");

    // 指针放在右半区：旧客户区坐标命中手型。
    let pointer_root = (origin.0 + (W as i16 * 3 / 4), origin.1 + H as i16 / 2);
    warp_pointer(&mut sender, root, pointer_root.0, pointer_root.1);
    let pointer = sender.query_pointer(window.wid).expect("QueryPointer");
    assert!(pointer.same_screen, "Xvfb 单屏应 same-screen");
    assert!(
        (pointer.win_x - (W as i16 * 3 / 4)).abs() <= 1
            && (pointer.win_y - H as i16 / 2).abs() <= 1,
        "WarpPointer 后客户区坐标应正确，实际 {pointer:?}"
    );

    let mut got_motion = false;
    for _ in 0..20 {
        if window
            .poll(50)
            .iter()
            .any(|event| matches!(event, RawEvent::MouseMove { .. }))
        {
            got_motion = true;
            break;
        }
    }
    assert!(got_motion, "WarpPointer 应产生 MotionNotify");
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.cursor_shape_for_test(),
        CursorShape::Pointer,
        "移动前指针在右半区应命中手型"
    );

    // 只移动窗口，不再移动指针。新客户区 x≈80，仍应在左半区命中 I 型。
    let new_origin = configure_window(
        &mut sender,
        window.wid,
        &[
            (ConfigureMask::X, (origin.0 + 160) as u32),
            (ConfigureMask::Y, (origin.1 + 20) as u32),
        ],
    );
    assert_ne!(new_origin, origin, "前提：窗口必须真的移动");
    let events = window.poll(100);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RawEvent::MouseMove { .. })),
        "窗口移动不应被当成指针移动；否则回归测不到 QueryPointer"
    );
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.cursor_shape_for_test(),
        CursorShape::Text,
        "静止指针必须按新客户区坐标重新命中左半区"
    );
}

/// 回归：Host 给出的客户区 IME 候选点必须换算成根窗口坐标再交给 IBus。
#[test]
fn after_frame_routes_ime_candidate_to_root_coordinates() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "IME cursor routing");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let mut host = ImeHost {
        position: (12.0, 34.0),
    };

    window.after_frame(&mut tree, &mut host);

    let got = positions
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last()
        .copied();
    assert_eq!(
        got,
        Some((origin.0 as i32 + 12, origin.1 as i32 + 34, 1, 1)),
        "IME 候选点必须从客户区坐标换算为根窗口坐标"
    );
}

fn last_ime_position(positions: &ImePositions) -> Option<(i32, i32, i32, i32)> {
    positions
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last()
        .copied()
}

fn expected_ime(origin: (i16, i16), pos: Pos) -> (i32, i32, i32, i32) {
    (
        origin.0 as i32 + pos.x.round() as i32,
        origin.1 as i32 + pos.y.round() as i32,
        1,
        1,
    )
}

fn native_popup_soft_factory() -> y901_backend_x11::window::SoftFactory {
    Box::new(|w, h, scale| {
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    })
}

fn two_native_ime_popups(window: &X11Window) -> UiTree {
    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "ime.base",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 130.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "ime.top",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 110.0, H as f32 - 40.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(matches!(
        tree.native_popup_stack()
            .expect("两层层原生弹层栈")
            .layers
            .as_slice(),
        [base, top] if base.id == "ime.base" && top.id == "ime.top" && base.native && top.native
    ));
    assert!(tree.set_focus(Some("ime.base".into())).is_ok());
    tree
}

fn focus_main_window_ime(window: &mut X11Window, _observer: &mut Connection) {
    // 裸 Xvfb 没有 WM，`SetInputFocus` 足够；Openbox 等真实 WM 会维护自己的
    // active window，直接改焦点可能被策略改回。走产品公开的 `request_focus`
    // （EWMH `_NET_ACTIVE_WINDOW` + SetInputFocus 回退）才符合两种环境。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut last_error = String::new();
    loop {
        match window.request_focus() {
            Ok(()) => {
                for _ in 0..10 {
                    let _ = window.poll(20);
                    if window.ime_focused() {
                        return;
                    }
                }
            }
            Err(error) => last_error = error,
        }
        if std::time::Instant::now() >= deadline {
            panic!("主窗口未取得 IME 焦点：{last_error}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// 用第二个受管窗口制造真实的外部失焦。
///
/// Openbox 等 WM 不把 root 当作可激活的普通应用窗口；直接 `SetInputFocus(root)`
/// 会被 WM 的 last-focus 策略改回。第二个客户窗口能同时覆盖裸 Xvfb 和真实 WM。
fn focus_external_window(display: &str, observer: &mut Connection, title: &str) -> X11Window {
    let mut other = create_window_retry(display, 80, 60, title);
    drain_initial_window_events(&mut other);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let last_error = match other.request_focus() {
            Ok(()) => {
                let focus = observer
                    .get_input_focus()
                    .expect("查询外部窗口 input focus");
                if focus.focus == other.wid {
                    return other;
                }
                format!("焦点仍为 0x{:X}", focus.focus)
            }
            Err(error) => error,
        };
        if std::time::Instant::now() >= deadline {
            panic!("外部窗口未取得焦点：{last_error}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn recording_popup_soft_factory(
    scales: Arc<Mutex<Vec<f32>>>,
) -> y901_backend_x11::window::SoftFactory {
    Box::new(move |w, h, scale| {
        scales
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(scale);
        let mut soft = soft_for(w as u16, h as u16, 15.0 * scale);
        soft.set_dpi_scale(scale);
        Ok(soft)
    })
}

/// 回归：焦点在原生弹层内时，IME 候选点跟着主窗口移动/缩放，不能复用旧原点缓存。
#[test]
fn ime_in_native_popup_follows_owner_move_and_resize() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup IME owner geometry");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.ime"));
    assert!(
        tree.native_popup_surface().is_some(),
        "前提：测试弹层必须被判定为原生表面"
    );
    window.set_soft_factory(native_popup_soft_factory());

    let mut host = PendingImeHost::default();
    window.render_tree(&mut tree).expect("创建原生弹层");
    assert!(window.native_popup_wid_for_test().is_some());
    tree.dispatch(&UiEvent::Compose("中".into()));
    window.after_frame(&mut tree, &mut host);

    let first_rect = tree.popup_rect("popup.ime").expect("弹层矩形");
    let first_pos = Pos::new(
        first_rect.x + ImeField::CANDIDATE_DX,
        first_rect.y + ImeField::CANDIDATE_DY,
    );
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询初始原点");
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, first_pos)),
        "弹层内 IME 必须使用主窗口客户区原点"
    );

    // 只移动、不改变尺寸：旧的 configure_decision 会在清缓存前提前 return。
    let new_x = origin.0 + 41;
    let new_y = origin.1 + 27;
    let moved_origin = configure_window(
        &mut observer,
        window.wid,
        &[
            (ConfigureMask::X, new_x as u32),
            (ConfigureMask::Y, new_y as u32),
        ],
    );
    assert_ne!(moved_origin, origin, "前提：窗口必须真的移动了");
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _ = window.poll(100);
    window
        .render_tree(&mut tree)
        .expect("移动后刷新原生表面几何");

    tree.dispatch(&UiEvent::Compose("文".into()));
    window.after_frame(&mut tree, &mut host);
    let moved_rect = tree.popup_rect("popup.ime").expect("移动后的弹层矩形");
    let moved_pos = Pos::new(
        moved_rect.x + ImeField::CANDIDATE_DX,
        moved_rect.y + ImeField::CANDIDATE_DY,
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(moved_origin, moved_pos)),
        "主窗口同尺寸移动后，IME 不能继续使用旧原点"
    );

    // 再改变尺寸与位置：缩放路径也必须刷新原点。
    let resized_origin = configure_window(
        &mut observer,
        window.wid,
        &[
            (ConfigureMask::X, (moved_origin.0 + 13) as u32),
            (ConfigureMask::Y, (moved_origin.1 + 17) as u32),
            (ConfigureMask::Width, (W + 48) as u32),
            (ConfigureMask::Height, (H + 32) as u32),
        ],
    );
    assert!(
        window
            .poll(100)
            .iter()
            .any(|event| matches!(event, RawEvent::Resize { .. })),
        "缩放必须产生 Resize 事件"
    );
    assert_eq!(window.size(), (W + 48, H + 32));
    window.relayout(&mut tree);
    window
        .render_tree(&mut tree)
        .expect("缩放后刷新原生表面几何");
    window.after_frame(&mut tree, &mut host);

    tree.dispatch(&UiEvent::Compose("字".into()));
    window.after_frame(&mut tree, &mut host);
    let resized_rect = tree.popup_rect("popup.ime").expect("缩放后的弹层矩形");
    let resized_pos = Pos::new(
        resized_rect.x + ImeField::CANDIDATE_DX,
        resized_rect.y + ImeField::CANDIDATE_DY,
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(resized_origin, resized_pos)),
        "主窗口缩放后，IME 必须使用新的客户区原点"
    );
}

/// P1b IME 时序：新原生表面要到 render 才创建。同帧打开弹层并发布候选点时，
/// after_frame 必须把 pending 留在树里；render 提交表面后下一帧才消费。
#[test]
fn native_popup_open_and_ime_anchor_same_frame_defers_pending_until_surface_ready() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup open plus IME transition");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.ime"));
    window.set_soft_factory(native_popup_soft_factory());

    tree.dispatch(&UiEvent::Compose("中".into()));
    let mut host = PendingImeHost::default();
    window.after_frame(&mut tree, &mut host);
    assert!(
        last_ime_position(&positions).is_none(),
        "表面尚未创建时不得把候选点投到主窗口或旧位置"
    );
    assert!(host.seen.is_empty(), "过渡帧不得调用 Host 消费 pending IME");

    window.render_tree(&mut tree).expect("渲染创建原生表面");
    assert!(window.native_popup_wid_for_test().is_some());
    window.after_frame(&mut tree, &mut host);

    let rect = tree.popup_rect("popup.ime").expect("弹层矩形");
    let candidate = Pos::new(
        rect.x + ImeField::CANDIDATE_DX,
        rect.y + ImeField::CANDIDATE_DY,
    );
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口原点");
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, candidate)),
        "表面创建并提交 generation 后必须消费同帧保留的 pending IME"
    );
    assert!(host.seen.is_empty(), "原生 owner 路径不得回退 Host");
}

/// runtime 顺序是 after_frame → render。主窗口刚移动时表面 pos 尚未刷新，
/// 候选点必须从当前主窗口 origin + 同帧 layer rect 换算，不能复用旧 pos。
#[test]
fn native_popup_ime_after_main_move_before_surface_rerender_uses_fresh_origin() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup IME move before rerender");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建原生表面");
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);

    let before = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("移动前主窗口原点");
    let moved_origin = configure_window(
        &mut observer,
        window.wid,
        &[
            (ConfigureMask::X, (before.0 + 37) as u32),
            (ConfigureMask::Y, (before.1 + 29) as u32),
        ],
    );
    assert_ne!(moved_origin, before, "前提：主窗口必须真的移动");
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _ = window.poll(100);

    tree.dispatch(&UiEvent::Compose("文".into()));
    window.after_frame(&mut tree, &mut host);
    let rect = tree.popup_rect("popup.ime").expect("弹层矩形");
    let candidate = Pos::new(
        rect.x + ImeField::CANDIDATE_DX,
        rect.y + ImeField::CANDIDATE_DY,
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(moved_origin, candidate)),
        "render 更新表面 pos 之前，IME 仍必须使用新的主窗口 origin"
    );

    window.render_tree(&mut tree).expect("移动后追赶表面几何");
}

/// 稳定帧的 IME 候选点必须直接消费 `NativePopupStack.ime_anchor`，
/// 不能再依赖可选的 `Host::ime_position` 二次换算。
#[test]
fn native_popup_ime_uses_owner_local_anchor_without_host_cache() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup owner-local IME anchor");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.ime"));

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建原生弹层");
    assert!(window.native_popup_wid_for_test().is_some());

    tree.dispatch(&UiEvent::Compose("中".into()));
    let stack = tree.native_popup_stack().expect("原生弹层快照");
    let anchor = stack.ime_anchor.expect("弹层 IME 候选");
    assert_eq!(
        (anchor.rect.x, anchor.rect.y),
        (ImeField::CANDIDATE_DX, ImeField::CANDIDATE_DY),
        "树必须发布 owner-local 候选点"
    );

    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);

    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口原点");
    let rect = tree.popup_rect("popup.ime").expect("弹层矩形");
    let screen_pos = Pos::new(
        rect.x + ImeField::CANDIDATE_DX,
        rect.y + ImeField::CANDIDATE_DY,
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, screen_pos)),
        "稳定帧必须按 owner layer 矩形换算候选点，不能依赖 Host 缓存"
    );
}

/// 焦点属于下层 Overlay popup、栈顶另有一个原生 popup 时，候选点仍必须
/// 使用下层 owner 的矩形，不能被栈顶原生表面替换或丢弃。
#[test]
fn native_popup_ime_lower_overlay_owner_ignores_native_top() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup lower overlay IME anchor");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.lower.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(20.0, 30.0, 10.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "popup.top",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("popup.lower.ime".into())).is_ok());
    assert_eq!(tree.focus(), Some("popup.lower.ime"));
    assert_eq!(
        tree.popups()
            .iter()
            .map(|popup| (popup.id(), popup.is_native()))
            .collect::<Vec<_>>(),
        [("popup.lower.ime", false), ("popup.top", true)]
    );

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建栈顶原生弹层");
    assert_eq!(window.native_popup_id_for_test(), Some("popup.top"));

    tree.dispatch(&UiEvent::Compose("下".into()));
    let stack = tree.native_popup_stack().expect("双层快照");
    assert_eq!(
        stack.focus_owner,
        PopupFocusOwner::Popup("popup.lower.ime".to_string())
    );
    let anchor = stack.ime_anchor.expect("下层 owner 候选点");
    assert_eq!(
        anchor.owner,
        PopupFocusOwner::Popup("popup.lower.ime".into())
    );
    assert_eq!(
        (anchor.rect.x, anchor.rect.y),
        (ImeField::CANDIDATE_DX, ImeField::CANDIDATE_DY)
    );

    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);

    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口原点");
    let lower_rect = tree
        .popup_rect("popup.lower.ime")
        .expect("下层 Overlay 矩形");
    let screen_pos = Pos::new(
        lower_rect.x + ImeField::CANDIDATE_DX,
        lower_rect.y + ImeField::CANDIDATE_DY,
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, screen_pos)),
        "候选点必须使用焦点 owner 的 Overlay 矩形，不能改用栈顶原生表面"
    );
}

/// IME owner 从 Main 进入弹层、再回到 Main 时，只重置同一 IBus
/// InputContext 的本地组合态；不能伪造成 OS 失焦，也不能重复 Reset。
#[test]
fn native_popup_ime_owner_change_resets_without_global_focus_loss() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup IME local focus reset");
    drain_initial_window_events(&mut window);

    let recording = RecordingIme::default();
    let resets = Arc::clone(&recording.resets);
    let focus_events = Arc::clone(&recording.focus_events);
    window.set_ime(Box::new(recording));
    focus_main_window_ime(&mut window, &mut observer);
    focus_events
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());

    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        *resets.lock().unwrap_or_else(|error| error.into_inner()),
        0,
        "初始 Main owner 不应产生 Reset"
    );

    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.ime"));
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        *resets.lock().unwrap_or_else(|error| error.into_inner()),
        1,
        "Main -> Popup owner 切换必须取消旧组合态"
    );

    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        *resets.lock().unwrap_or_else(|error| error.into_inner()),
        1,
        "owner 未变化的稳定帧不得重复 Reset"
    );

    assert!(tree.set_focus(None).is_ok());
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        *resets.lock().unwrap_or_else(|error| error.into_inner()),
        2,
        "Popup -> Main owner 切换必须再次取消弹层组合态"
    );
    assert!(
        window.ime_focused(),
        "本地 owner 切换不能退化为 OS/IBus 全局失焦"
    );
    assert!(
        focus_events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "本地 owner 切换不得调用 FocusOut/FocusIn"
    );
}

/// M2：两个原生弹层各有独立 InputContext；焦点切换只 FocusOut 旧层、
/// FocusIn 新层，候选点进入当前 owner 自己的上下文。
#[test]
fn native_popup_ime_contexts_are_per_layer_and_follow_focus() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "isolated popup IME contexts");
    drain_initial_window_events(&mut window);

    let main = RecordingIme::default();
    let main_focus = Arc::clone(&main.focus_events);
    let main_positions = Arc::clone(&main.positions);
    window.set_ime(Box::new(main));
    let popup_ime = IsolatedPopupImeHarness::new(Vec::new(), false);
    window.set_popup_ime_factory(popup_ime.factory());
    focus_main_window_ime(&mut window, &mut observer);
    main_focus
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();

    let mut tree = two_native_ime_popups(&window);
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建两个独立 IME 层");

    assert_eq!(
        popup_ime.created(),
        vec![0, 1],
        "每个原生表面必须各创建一次 InputContext"
    );
    assert_eq!(window.native_popup_ime_context_count_for_test(), 2);
    assert_eq!(
        popup_ime.focus().last(),
        Some(&(0, true)),
        "初始 focus_owner=base，只能 FocusIn base 上下文"
    );
    assert_eq!(
        main_focus
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last(),
        Some(&false),
        "进入弹层 owner 后主上下文必须 FocusOut"
    );

    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("主窗口原点");
    tree.dispatch(&UiEvent::Compose("中".into()));
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    let base_rect = tree.popup_rect("ime.base").expect("base 矩形");
    assert_eq!(
        popup_ime.positions().last().copied(),
        Some((
            0,
            origin.0 as i32 + (base_rect.x + ImeField::CANDIDATE_DX).round() as i32,
            origin.1 as i32 + (base_rect.y + ImeField::CANDIDATE_DY).round() as i32,
            1,
            1,
        )),
        "base 候选点必须进入 context 0"
    );
    assert!(
        main_positions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "弹层候选不得进入主上下文"
    );

    assert!(tree.set_focus(Some("ime.top".into())).is_ok());
    window.render_tree(&mut tree).expect("焦点切到 top");
    let focus = popup_ime.focus();
    assert!(
        focus.contains(&(0, false)),
        "base 失焦必须显式 FocusOut：{focus:?}"
    );
    assert_eq!(
        focus.last(),
        Some(&(1, true)),
        "top 获得 owner 后必须 FocusIn context 1：{focus:?}"
    );

    tree.dispatch(&UiEvent::Compose("文".into()));
    window.after_frame(&mut tree, &mut host);
    let top_rect = tree.popup_rect("ime.top").expect("top 矩形");
    assert_eq!(
        popup_ime.positions().last().copied(),
        Some((
            1,
            origin.0 as i32 + (top_rect.x + ImeField::CANDIDATE_DX).round() as i32,
            origin.1 as i32 + (top_rect.y + ImeField::CANDIDATE_DY).round() as i32,
            1,
            1,
        )),
        "top 候选点必须进入 context 1"
    );

    assert!(tree.set_focus(None).is_ok());
    window.render_tree(&mut tree).expect("焦点回主窗口");
    assert_eq!(
        popup_ime.focus().last(),
        Some(&(1, false)),
        "回主窗口必须 FocusOut 最后一个弹层上下文"
    );
    assert_eq!(
        main_focus
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last(),
        Some(&true),
        "焦点回 Main 必须恢复主上下文"
    );
}

/// M2：按键与 Commit/Preedit 只从当前 owner 上下文取；非 owner 队列在
/// 切回前丢弃，不能跨层提交。
#[test]
fn native_popup_ime_keys_and_events_never_cross_layers() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "isolated popup IME routing");
    drain_initial_window_events(&mut window);

    let main = RecordingIme::default();
    let main_keys = Arc::clone(&main.keys);
    window.set_ime(Box::new(main));
    let popup_ime = IsolatedPopupImeHarness::new(Vec::new(), true);
    window.set_popup_ime_factory(popup_ime.factory());
    focus_main_window_ime(&mut window, &mut observer);

    let mut tree = two_native_ime_popups(&window);
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建双上下文");
    let base_wid = window
        .native_popup_wid_for_id_for_test("ime.base")
        .expect("base WID");
    let top_wid = window
        .native_popup_wid_for_id_for_test("ime.top")
        .expect("top WID");

    popup_ime.push_event(
        0,
        y901_backend_x11::ime::ImeEvent::Commit("BASE_ONLY".into()),
    );
    popup_ime.push_event(
        1,
        y901_backend_x11::ime::ImeEvent::Commit("TOP_STALE".into()),
    );
    let events = window.poll(50);
    let committed: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            RawEvent::Ime {
                text,
                composition: false,
                ..
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        committed,
        vec!["BASE_ONLY"],
        "非 owner 的 TOP_STALE 不得提交"
    );

    let kc = (window.keymap().first_keycode..=window.keymap().first_keycode.saturating_add(200))
        .find(|kc| window.keymap().keysym(*kc, 0) == Some(0x61))
        .expect("键盘表里应有 'a'");
    let top_key = synth_key_event(top_wid, kc, 0, 10, 12, true);
    observer
        .send(&encode_send_event(top_wid, 0x0000_0001, &top_key))
        .expect("发送非 owner 弹层 KeyPress");
    observer.flush().expect("flush non-owner KeyPress");
    let non_owner_events = window.poll(50);
    assert!(
        non_owner_events.iter().any(|event| matches!(
            event,
            RawEvent::KeyDown {
                key: y901_ui::Key::Char('a'),
                ..
            }
        )),
        "非 owner 弹层的按键只能放行为普通 KeyDown"
    );
    assert!(
        popup_ime.keys().is_empty(),
        "非 owner 弹层按键不得进入 context 1"
    );

    let base_key = synth_key_event(base_wid, kc, 0, 10, 12, true);
    observer
        .send(&encode_send_event(base_wid, 0x0000_0001, &base_key))
        .expect("发送 owner 弹层 KeyPress");
    observer.flush().expect("flush owner KeyPress");
    let owner_events = window.poll(50);
    assert!(
        !owner_events.iter().any(|event| matches!(
            event,
            RawEvent::KeyDown {
                key: y901_ui::Key::Char('a'),
                ..
            }
        )),
        "IME 已消费的 owner 按键不得再发 KeyDown"
    );
    assert_eq!(
        popup_ime.keys(),
        vec![(0, kc as u32)],
        "只有当前 owner context 0 能收到按键"
    );
    assert!(
        main_keys
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "弹层按键不得串到主上下文"
    );

    assert!(tree.set_focus(Some("ime.top".into())).is_ok());
    window.render_tree(&mut tree).expect("切到 top 上下文");
    popup_ime.push_event(1, y901_backend_x11::ime::ImeEvent::Commit("TOP_NEW".into()));
    let events = window.poll(50);
    let committed: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            RawEvent::Ime {
                text,
                composition: false,
                ..
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        committed,
        vec!["TOP_NEW"],
        "切回 owner 前必须丢弃旧的 TOP_STALE，只提交新事件"
    );
}

/// M2：关闭/外部销毁只释放对应层的上下文；旧队列中的文本不得在
/// 关闭后重新出现在主事件流。
#[test]
fn native_popup_ime_contexts_are_released_on_close_and_destroy() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "release popup IME contexts");
    drain_initial_window_events(&mut window);

    let main = RecordingIme::default();
    let main_focus = Arc::clone(&main.focus_events);
    window.set_ime(Box::new(main));
    let popup_ime = IsolatedPopupImeHarness::new(Vec::new(), false);
    window.set_popup_ime_factory(popup_ime.factory());
    focus_main_window_ime(&mut window, &mut observer);

    let mut tree = two_native_ime_popups(&window);
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建双上下文");
    popup_ime.push_event(
        0,
        y901_backend_x11::ime::ImeEvent::Commit("STALE_ON_CLOSE".into()),
    );

    assert_eq!(tree.close_native_popups(), 2);
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    window.render_tree(&mut tree).expect("关闭全部原生层");
    assert_eq!(window.native_popup_ime_context_count_for_test(), 0);
    assert_eq!(
        popup_ime.dropped(),
        vec![1, 0],
        "按从顶到底关闭，两个独立上下文都必须 Drop"
    );
    assert_eq!(
        main_focus
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last(),
        Some(&true),
        "关闭全部原生层后主上下文必须恢复 FocusIn"
    );
    assert!(
        !window.poll(50).iter().any(|event| matches!(
            event,
            RawEvent::Ime {
                text,
                composition: false,
                ..
            } if text == "STALE_ON_CLOSE"
        )),
        "关闭后旧 context 的 Commit 不得复活"
    );

    // 外部 DestroyNotify：只释放被销毁的那一层，另一层仍可用。
    let mut tree = two_native_ime_popups(&window);
    window.render_tree(&mut tree).expect("重建双上下文");
    let top_wid = window
        .native_popup_wid_for_id_for_test("ime.top")
        .expect("top WID");
    observer
        .send(&encode_destroy_window(top_wid))
        .expect("外部销毁 top");
    observer.flush().expect("flush DestroyWindow");
    for _ in 0..20 {
        let _ = window.poll(20);
        if window.native_popup_wid_for_id_for_test("ime.top").is_none() {
            break;
        }
    }
    assert_eq!(
        window.native_popup_ime_context_count_for_test(),
        1,
        "外部销毁 top 只能释放 top 的 InputContext"
    );
    assert!(
        window.native_popup_ime_available_for_id_for_test("ime.base"),
        "base 上下文必须继续存在"
    );
    assert!(
        popup_ime.focus().contains(&(3, false)),
        "外部销毁前必须对重建后的 top 上下文 FocusOut"
    );
}

/// M2：某个弹层 context 创建失败时不得把该层输入回退到主上下文；
/// 其它弹层上下文仍独立工作。
#[test]
fn native_popup_ime_context_failure_does_not_fall_back_to_main() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup IME context failure");
    drain_initial_window_events(&mut window);

    let main = RecordingIme::default();
    let main_keys = Arc::clone(&main.keys);
    window.set_ime(Box::new(main));
    let popup_ime = IsolatedPopupImeHarness::new(vec![1], true);
    window.set_popup_ime_factory(popup_ime.factory());
    focus_main_window_ime(&mut window, &mut observer);

    let mut tree = two_native_ime_popups(&window);
    assert!(tree.set_focus(Some("ime.top".into())).is_ok());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建含失败层的双表面");
    assert_eq!(
        window.native_popup_ime_context_count_for_test(),
        1,
        "工厂只应为 base 建立上下文"
    );
    assert!(
        !window.native_popup_ime_available_for_id_for_test("ime.top"),
        "top 必须保持无 InputContext"
    );

    tree.dispatch(&UiEvent::Compose("失败层".into()));
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    assert!(
        popup_ime.positions().is_empty(),
        "失败层候选不得回退到主上下文或其它弹层"
    );

    let top_wid = window
        .native_popup_wid_for_id_for_test("ime.top")
        .expect("top WID");
    let kc = (window.keymap().first_keycode..=window.keymap().first_keycode.saturating_add(200))
        .find(|kc| window.keymap().keysym(*kc, 0) == Some(0x61))
        .expect("键盘表里应有 'a'");
    let top_key = synth_key_event(top_wid, kc, 0, 10, 12, true);
    observer
        .send(&encode_send_event(top_wid, 0x0000_0001, &top_key))
        .expect("发送失败层 KeyPress");
    observer.flush().expect("flush failure-layer KeyPress");
    let events = window.poll(50);
    assert!(
        events.iter().any(|event| matches!(
            event,
            RawEvent::KeyDown {
                key: y901_ui::Key::Char('a'),
                ..
            }
        )),
        "无上下文层必须按无 IME 放行按键"
    );
    assert!(
        main_keys
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "失败层按键绝不能串入主上下文"
    );
    assert!(
        popup_ime.keys().is_empty(),
        "失败层按键也不得串入 base 上下文"
    );

    assert!(tree.set_focus(Some("ime.base".into())).is_ok());
    window.render_tree(&mut tree).expect("切到可用 base 上下文");
    popup_ime.push_event(
        0,
        y901_backend_x11::ime::ImeEvent::Commit("BASE_STILL_WORKS".into()),
    );
    let events = window.poll(50);
    assert!(
        events.iter().any(|event| matches!(
            event,
            RawEvent::Ime {
                text,
                composition: false,
                ..
            } if text == "BASE_STILL_WORKS"
        )),
        "一个 context 创建失败不得影响其它弹层"
    );
}

/// 回归：指针静止时，原生弹层出现/消失也必须重新按遮挡关系更新系统光标。
#[test]
fn stationary_pointer_cursor_tracks_native_popup_coverage() {
    let (_g, mut sender) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "stationary popup cursor");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(CursorTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let mut host = TestHost;

    let root = sender.info().root;
    let origin = sender
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询客户区原点");
    let (px, py) = (60, 170);
    warp_pointer(
        &mut sender,
        root,
        origin.0 + px as i16,
        origin.1 + py as i16,
    );
    let mut received = false;
    for _ in 0..20 {
        if window.poll(50).iter().any(|event| {
            matches!(
                event,
                RawEvent::MouseMove { x, y }
                    if (*x - px as f32).abs() < 0.5 && (*y - py as f32).abs() < 0.5
            )
        }) {
            received = true;
            break;
        }
    }
    assert!(received, "未收到静止指针的前置 MouseMove");
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.cursor_shape_for_test(),
        CursorShape::Text,
        "底层控件在指针位置应是 I 型"
    );

    window.set_soft_factory(native_popup_soft_factory());
    assert!(tree.open_popup(
        Box::new(CursorPopupMenu { rect: Rect::ZERO }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.native_popup_surface().is_some());

    // 不再发送 MotionNotify：只靠开合后的重命中更新光标。
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.cursor_shape_for_test(),
        CursorShape::Pointer,
        "指针静止时打开弹层也必须切到弹层光标"
    );
    window.render_tree(&mut tree).expect("创建原生弹层");
    assert_eq!(
        window.native_popup_cursor_shape_for_test(),
        Some(CursorShape::Pointer),
        "独立弹层窗口也必须收到同一光标形状"
    );
    let errors = window.sync_errors_for_test().expect("同步光标请求");
    assert!(
        errors.is_empty(),
        "给独立弹层窗口设置 cursor 不得报错：{errors:?}"
    );

    assert_eq!(tree.close_native_popups(), 1);
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.cursor_shape_for_test(),
        CursorShape::Text,
        "指针静止时关闭弹层必须恢复底层控件光标"
    );
    window.render_tree(&mut tree).expect("销毁原生弹层");
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert_eq!(window.native_popup_cursor_shape_for_test(), None);
}

/// 回归：弹层关闭与组字发生在同一轮时，不能把弹层里的候选点再提交给 IME。
#[test]
fn native_popup_close_discards_stale_pending_ime() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup stale IME");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());

    let mut host = PendingImeHost::default();
    window.after_frame(&mut tree, &mut host);
    window.render_tree(&mut tree).expect("创建原生弹层");
    assert!(window.native_popup_wid_for_test().is_some());

    tree.dispatch(&UiEvent::Compose("旧".into()));
    assert_eq!(tree.close_native_popups(), 1);
    assert_eq!(tree.focus(), Some("main.ime"));
    window.after_frame(&mut tree, &mut host);
    assert!(
        host.seen.is_empty(),
        "弹层关闭后的同轮 after_frame 不得消费旧候选点"
    );
    assert_eq!(
        last_ime_position(&positions),
        None,
        "关闭路径不得产生任何陈旧 IME 定位"
    );

    window.render_tree(&mut tree).expect("销毁原生弹层");
    tree.dispatch(&UiEvent::Compose("新".into()));
    window.after_frame(&mut tree, &mut host);
    let main_rect = tree.rect_of("main.ime").expect("主输入框矩形");
    let main_pos = Pos::new(
        main_rect.x + ImeField::CANDIDATE_DX,
        main_rect.y + ImeField::CANDIDATE_DY,
    );
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口原点");
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, main_pos)),
        "弹层关闭后，主树的新候选点必须正常定位"
    );
}

/// 回归：弹层关闭帧即使 Host 会返回缓存坐标，也不能让旧候选重新定位。
#[test]
fn native_popup_close_does_not_use_cached_host_ime() {
    let (_g, _observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup cached IME");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());

    let mut host = ImeHost {
        position: (7.0, 9.0),
    };
    window.after_frame(&mut tree, &mut host);
    window.render_tree(&mut tree).expect("创建原生弹层");
    assert!(window.native_popup_wid_for_test().is_some());

    tree.dispatch(&UiEvent::Compose("旧".into()));
    assert_eq!(tree.close_native_popups(), 1);
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        last_ime_position(&positions),
        None,
        "关闭帧不得调用缓存型 Host 重提旧 IME 坐标"
    );
}

/// 回归：关闭弹层的同一帧里，主树新控件上报的候选点不能被当作旧候选丢掉。
#[test]
fn native_popup_close_keeps_same_frame_focus_ime() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup same-frame IME");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());

    let mut host = PendingImeHost::default();
    window.after_frame(&mut tree, &mut host);
    window.render_tree(&mut tree).expect("创建原生弹层");

    tree.dispatch(&UiEvent::Compose("旧".into()));
    assert_eq!(tree.close_native_popups(), 1);
    assert_eq!(tree.focus(), Some("main.ime"));
    // 覆盖旧候选：同一帧里主输入框已经上报了新位置。
    tree.dispatch(&UiEvent::Compose("新".into()));
    window.after_frame(&mut tree, &mut host);

    let main_rect = tree.rect_of("main.ime").expect("主输入框矩形");
    let main_pos = Pos::new(
        main_rect.x + ImeField::CANDIDATE_DX,
        main_rect.y + ImeField::CANDIDATE_DY,
    );
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口原点");
    assert!(
        host.seen.is_empty(),
        "新候选由后端直接提交，不应再交给 Host 消费"
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, main_pos)),
        "同帧主树新候选必须保留并立即定位"
    );
}

/// 回归：候选坐标即使恰好落在当前焦点矩形内，只要它属于非焦点弹层，
/// 关闭/切换帧仍必须按 owner 丢弃，不能复活坐标启发式。
#[test]
fn native_popup_transition_discards_ime_from_non_focus_owner_inside_focus_rect() {
    let (_g, _observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup mismatched IME owner");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());

    // 下层弹层保持窗口内绘制；它的候选点故意落进主输入框焦点矩形。
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.nonfocus",
            desired: Size::new(80.0, 20.0),
            rect: Rect::ZERO,
        }),
        Rect::new(20.0, 30.0, 10.0, 10.0),
    ));
    // 栈顶弹层越出窗口，成为唯一的原生表面。
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "popup.top",
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(
        tree.native_popup_surface().is_some(),
        "前提：栈顶必须被选中为原生表面"
    );
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());

    let nonfocus_rect = tree.popup_rect("popup.nonfocus").expect("非焦点弹层矩形");
    let focus_rect = tree.rect_of("main.ime").expect("主输入框矩形");
    let forged = Pos::new(
        nonfocus_rect.x + ImeField::CANDIDATE_DX,
        nonfocus_rect.y + ImeField::CANDIDATE_DY,
    );
    assert!(
        focus_rect.contains(forged),
        "前提：伪造候选必须落在焦点矩形内，旧坐标启发式才会误收：{forged:?} / {focus_rect:?}"
    );

    assert!(tree
        .dispatch_to("popup.nonfocus", &UiEvent::Compose("不属于当前焦点".into()))
        .is_handled());
    let stack = tree.native_popup_stack().expect("诊断栈");
    assert_eq!(stack.focus_owner, PopupFocusOwner::Main);
    assert!(
        stack.ime_anchor.is_none(),
        "树侧必须拒绝发布非焦点 owner 的候选"
    );

    window.set_soft_factory(native_popup_soft_factory());
    let mut host = PendingImeHost::default();
    window.after_frame(&mut tree, &mut host);
    window.render_tree(&mut tree).expect("创建原生表面");
    assert_eq!(
        window.native_popup_id_for_test(),
        Some("popup.top"),
        "前提：当前原生表面必须是栈顶弹层"
    );

    assert!(tree.close_popup("popup.top"));
    window.after_frame(&mut tree, &mut host);

    assert!(
        host.seen.is_empty(),
        "关闭/切换帧不得调用 Host 消费缓存坐标"
    );
    assert_eq!(
        last_ime_position(&positions),
        None,
        "候选坐标虽命中焦点矩形，但 owner 不匹配，必须丢弃"
    );
}

/// 回归：原生创建失败回退 Overlay 时，先丢弃旧表面候选；下一次组字按 Overlay 定位。
#[test]
fn fallback_overlay_discards_stale_ime_and_uses_owner_coordinates() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup fallback IME");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
    let root = observer.info().root;

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let natural = tree.popup_rect("popup.ime").expect("自然弹层矩形");
    assert!(
        natural.y + natural.h > H as f32,
        "前提：自然摆放必须越出窗口，才会请求原生表面"
    );

    let mut host = PendingImeHost::default();
    tree.dispatch(&UiEvent::Compose("回".into()));
    window.after_frame(&mut tree, &mut host);
    assert!(host.seen.is_empty(), "原生表面尚未建立时先不要提交候选点");

    // 未注入 soft factory：render 必须回退窗口内 Overlay，而不是留下原生窗口。
    window.render_tree(&mut tree).expect("回退 Overlay");
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert_eq!(tree.popup_hosting(), PopupHosting::InWindow);
    assert_eq!(tree.popup_rect("popup.ime"), Some(natural));

    window.relayout(&mut tree);
    let overlay = tree.popup_rect("popup.ime").expect("Overlay 矩形");
    assert_ne!(overlay, natural, "回退后必须按视口重新夹取位置");
    window.after_frame(&mut tree, &mut host);
    assert!(
        host.seen.is_empty(),
        "回退过渡帧不得提交仍指向旧原生矩形的候选点"
    );
    assert_eq!(
        last_ime_position(&positions),
        None,
        "回退过渡帧不得产生任何 IME 定位"
    );

    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口原点");
    tree.dispatch(&UiEvent::Compose("盖".into()));
    window.after_frame(&mut tree, &mut host);
    let overlay_pos = Pos::new(
        overlay.x + ImeField::CANDIDATE_DX,
        overlay.y + ImeField::CANDIDATE_DY,
    );
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(origin, overlay_pos)),
        "回退 Overlay 后 IME 必须使用主窗口原点与夹取后的浮层位置"
    );
}

/// 单层越界场景：只有栈顶被 `native` 后缀选中时只建一个表面；关闭它后
/// 下层仍留在窗口内 Overlay 绘制，不得被顺手升级成原生表面。
#[test]
fn native_popup_stack_single_clipped_layer_keeps_lower_overlay() {
    let (_g, _observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup stack p0 single top");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.base",
            rect: Rect::ZERO,
        }),
        Rect::new(20.0, 30.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.top",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let stack = tree.native_popup_stack().expect("双层诊断栈");
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| (layer.id.as_str(), layer.native))
            .collect::<Vec<_>>(),
        [("stack.base", false), ("stack.top", true)],
        "布局只能把越界后缀中的栈顶标为 native"
    );

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("双弹层渲染");
    assert!(window.native_popup_wid_for_test().is_some());
    assert_eq!(window.native_popup_id_for_test(), Some("stack.top"));
    assert_eq!(
        window.native_popup_rect_for_test(),
        tree.popup_rect("stack.top"),
        "原生窗口必须只对应栈顶"
    );
    assert!(
        !window.native_popup_pointer_grabbed_for_test(),
        "pointer_owner=Main 时原生层不得抢占指针抓取"
    );
    assert!(
        !window.native_popup_keyboard_wanted_for_test()
            && !window.native_popup_keyboard_grabbed_for_test(),
        "无可聚焦控件的弹层不得抓取键盘"
    );
    assert_eq!(window.native_popup_create_count_for_test(), 1);
    window.render_tree(&mut tree).expect("同一栈的稳定帧");
    assert_eq!(
        window.native_popup_create_count_for_test(),
        1,
        "generation 与健康状况未变时不得重建原生窗口"
    );

    assert!(tree.close_popup("stack.top"));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.render_tree(&mut tree).expect("关闭栈顶后渲染");
    assert_eq!(
        window.native_popup_wid_for_test(),
        None,
        "剩余层仍在窗口内，不能把 Overlay 层伪装成原生接管"
    );
    assert_eq!(
        window.native_popup_create_count_for_test(),
        1,
        "关闭唯一的 native 顶层后不得再创建表面"
    );
}

/// 模态栈必须整栈回退；模态关闭后，下一个满足连续后缀的越界层
/// 仍应能正常恢复原生托管。
#[test]
fn native_popup_stack_modal_falls_back_and_can_restore() {
    let (_g, _observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup stack p0 modal");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.base",
            rect: Rect::ZERO,
        }),
        Rect::new(20.0, 30.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("窗口内弹层渲染");
    assert_eq!(window.native_popup_create_count_for_test(), 0);

    let anchor = Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0);
    assert!(tree.open_modal_popup(
        Box::new(NativeStackPopup {
            id: "stack.modal",
            rect: Rect::ZERO,
        }),
        anchor,
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let modal_stack = tree.native_popup_stack().expect("模态诊断栈");
    assert!(modal_stack.modal_present);
    assert!(
        modal_stack.layers.iter().all(|layer| !layer.native),
        "模态层存在时 UI 必须清掉整栈 native 标志"
    );
    window.render_tree(&mut tree).expect("模态弹层渲染");
    assert_eq!(
        window.native_popup_wid_for_test(),
        None,
        "P0 检测到模态时必须整栈留在主窗口"
    );
    assert_eq!(window.native_popup_id_for_test(), None);
    assert_eq!(
        window.native_popup_create_count_for_test(),
        0,
        "模态期间不得创建原生窗口"
    );
    assert_eq!(
        tree.popup_hosting(),
        PopupHosting::NativeWhenClipped,
        "模态只能临时回退，不能永久关闭原生宿主"
    );

    assert!(tree.close_popup("stack.modal"));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.after",
            rect: Rect::ZERO,
        }),
        anchor,
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let restored_stack = tree.native_popup_stack().expect("模态关闭后的栈");
    assert_eq!(
        restored_stack
            .layers
            .iter()
            .map(|layer| (layer.id.as_str(), layer.native))
            .collect::<Vec<_>>(),
        [("stack.base", false), ("stack.after", true)],
        "关闭模态后应重新选出单个 native 栈顶"
    );
    window.render_tree(&mut tree).expect("关闭模态后恢复");
    assert!(window.native_popup_wid_for_test().is_some());
    assert_eq!(window.native_popup_id_for_test(), Some("stack.after"));
    assert_eq!(
        window.native_popup_create_count_for_test(),
        1,
        "关闭模态后的下一帧应恢复一次原生窗口"
    );
}

/// P1b：三层连续 native 后缀必须各自建窗、保持 sibling 顺序，并且只有
/// `focus_owner` / `pointer_owner` 对应表面分别持有键盘/指针抓取。
#[test]
fn native_popup_stack_p1b_manages_three_surfaces_with_distinct_owners() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup stack p1b multilayers");
    drain_initial_window_events(&mut window);

    let recording = RecordingIme::default();
    let positions = Arc::clone(&recording.positions);
    window.set_ime(Box::new(recording));

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "stack.base",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 130.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.middle",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 110.0, H as f32 - 40.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.top",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 90.0, H as f32 - 30.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let stack = tree.native_popup_stack().expect("多层诊断栈");
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| (layer.id.as_str(), layer.native))
            .collect::<Vec<_>>(),
        [
            ("stack.base", true),
            ("stack.middle", true),
            ("stack.top", true)
        ],
        "三个越界层都应进入连续 native 后缀"
    );
    assert!(tree.set_focus(Some("stack.base".into())).is_ok());
    let top_rect = tree.popup_rect("stack.top").expect("栈顶矩形");
    assert!(tree
        .dispatch(&UiEvent::MouseDown {
            pos: Pos::new(top_rect.x + 10.0, top_rect.y + 10.0),
            button: MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        })
        .is_handled());

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("三层原生表面渲染");
    assert_eq!(
        window.native_popup_order_for_test(),
        vec![
            "stack.base".to_string(),
            "stack.middle".to_string(),
            "stack.top".to_string()
        ]
    );
    assert_eq!(
        window.native_popup_count_for_test(),
        3,
        "连续 native 后缀必须创建三层表面"
    );

    let base_wid = window
        .native_popup_wid_for_id_for_test("stack.base")
        .expect("base WID");
    let middle_wid = window
        .native_popup_wid_for_id_for_test("stack.middle")
        .expect("middle WID");
    let top_wid = window
        .native_popup_wid_for_id_for_test("stack.top")
        .expect("top WID");
    assert_ne!(base_wid, middle_wid);
    assert_ne!(middle_wid, top_wid);
    let root = observer.info().root;
    let children = observer
        .query_tree(root)
        .expect("QueryTree 根窗口")
        .children;
    let base_index = children
        .iter()
        .position(|wid| *wid == base_wid)
        .expect("base child");
    let middle_index = children
        .iter()
        .position(|wid| *wid == middle_wid)
        .expect("middle child");
    let top_index = children
        .iter()
        .position(|wid| *wid == top_wid)
        .expect("top child");
    assert!(
        base_index < middle_index && middle_index < top_index,
        "sibling 顺序必须从底到顶为 base/middle/top，实际 {children:?}"
    );

    assert!(
        window.native_popup_keyboard_wanted_for_id_for_test("stack.base"),
        "focus_owner 必须指向 base"
    );
    assert!(
        !window.native_popup_keyboard_wanted_for_id_for_test("stack.middle"),
        "middle 不是 focus_owner，不得要求键盘焦点"
    );
    assert!(
        !window.native_popup_keyboard_wanted_for_id_for_test("stack.top"),
        "top 不是 focus_owner，不得要求键盘焦点"
    );
    assert!(
        window.native_popup_keyboard_grabbed_for_id_for_test("stack.base"),
        "只有 focus_owner 对应层可以抓键盘"
    );
    assert!(
        !(window.native_popup_keyboard_grabbed_for_id_for_test("stack.middle")
            || window.native_popup_keyboard_grabbed_for_id_for_test("stack.top")),
        "非 focus_owner 不得抓键盘"
    );
    assert!(
        window.native_popup_pointer_grabbed_for_id_for_test("stack.top"),
        "pointer_owner 必须指向捕获指针的 top"
    );
    assert!(
        !(window.native_popup_pointer_grabbed_for_id_for_test("stack.base")
            || window.native_popup_pointer_grabbed_for_id_for_test("stack.middle")),
        "非 pointer_owner 不得抓指针"
    );
    assert_eq!(
        observer
            .grab_pointer(window.wid)
            .expect("观察连接复核指针唯一"),
        PointerGrabStatus::AlreadyGrabbed,
        "多层栈只能有一个指针抓取"
    );
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("观察连接复核键盘唯一"),
        PointerGrabStatus::AlreadyGrabbed,
        "多层栈只能有一个键盘抓取"
    );
    observer.ungrab_pointer().expect("观察连接释放指针");
    observer.ungrab_keyboard().expect("观察连接释放键盘");

    // IME owner 是下层原生表面 base，不是栈顶 top。候选点必须用 base
    // 自己的根坐标 + owner-local anchor，不能套用 top 或主窗口原点。
    tree.dispatch(&UiEvent::Compose("中".into()));
    let ime_anchor = tree
        .native_popup_stack()
        .expect("多层诊断栈")
        .ime_anchor
        .expect("base 的 IME 候选");
    assert_eq!(
        ime_anchor.owner,
        PopupFocusOwner::Popup("stack.base".to_string())
    );
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    let base_root = observer
        .translate_coordinates(base_wid, root, 0, 0)
        .expect("base 根坐标");
    assert_eq!(
        last_ime_position(&positions),
        Some(expected_ime(
            base_root,
            Pos::new(ime_anchor.rect.x, ime_anchor.rect.y)
        )),
        "IME 候选必须使用下层 owner 表面的根坐标"
    );
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询 base input focus")
            .focus,
        base_wid,
        "只有 focus_owner 表面可以持有 X input focus"
    );

    let restack_before = window.native_popup_restack_count_for_test();
    let absolute_before = observer
        .translate_coordinates(base_wid, root, 0, 0)
        .expect("移动前 base 根坐标");
    let moved_origin = configure_window(
        &mut observer,
        window.wid,
        &[(ConfigureMask::X, 31), (ConfigureMask::Y, 23)],
    );
    assert_ne!(moved_origin, (0, 0), "前提：主窗口必须真的移动");
    let _ = window.poll(100);
    window.relayout(&mut tree);
    window
        .render_tree(&mut tree)
        .expect("主窗口移动后的表面几何");
    let mut absolute_after = absolute_before;
    for _ in 0..20 {
        absolute_after = observer
            .translate_coordinates(base_wid, root, 0, 0)
            .expect("移动后 base 根坐标");
        if absolute_after != absolute_before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_ne!(absolute_after, absolute_before, "表面必须跟随 owner 移动");
    assert_eq!(
        window.native_popup_restack_count_for_test(),
        restack_before,
        "纯几何更新不得隐式 restack"
    );

    let base_token = window
        .native_popup_token_for_id_for_test("stack.base")
        .expect("base token");
    let middle_token = window
        .native_popup_token_for_id_for_test("stack.middle")
        .expect("middle token");
    assert!(tree.close_popup("stack.top"));
    window.render_tree(&mut tree).expect("逐层关闭 top");
    assert_eq!(window.native_popup_count_for_test(), 2);
    assert_eq!(window.native_popup_wid_for_id_for_test("stack.top"), None);
    assert!(
        observer.query_pointer(top_wid).is_err(),
        "关闭 top 后旧 XID 必须失效"
    );
    assert!(
        !window.native_popup_pointer_grabbed_for_test(),
        "关闭持有 pointer_owner 的 top 必须释放指针抓取"
    );
    let mut pointer_released = false;
    for _ in 0..20 {
        match observer
            .grab_pointer(window.wid)
            .expect("关闭 top 后观察连接请求指针抓取")
        {
            PointerGrabStatus::Success => {
                pointer_released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("关闭 top 后的指针抓取状态异常：{status:?}"),
        }
    }
    assert!(pointer_released, "逐层关闭必须释放 top 的指针抓取");
    observer.ungrab_pointer().expect("观察连接释放指针抓取");
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("关闭 top 后复核 base 键盘抓取"),
        PointerGrabStatus::AlreadyGrabbed,
        "base 仍是 focus_owner，键盘抓取不得被顶层关闭连带释放"
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.base"),
        Some(base_token)
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.middle"),
        Some(middle_token)
    );

    assert!(tree.close_popup("stack.middle"));
    window.render_tree(&mut tree).expect("逐层关闭 middle");
    assert_eq!(window.native_popup_count_for_test(), 1);
    assert_eq!(
        window.native_popup_wid_for_id_for_test("stack.middle"),
        None
    );
    assert!(
        observer.query_pointer(middle_wid).is_err(),
        "关闭 middle 后旧 XID 必须失效"
    );
    assert!(!window.native_popup_pointer_grabbed_for_test());
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("关闭 middle 后复核 base 键盘抓取"),
        PointerGrabStatus::AlreadyGrabbed,
        "只关闭非 focus_owner 层时 base 键盘抓取必须保持"
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.base"),
        Some(base_token)
    );

    assert!(tree.close_popup("stack.base"));
    window.render_tree(&mut tree).expect("逐层关闭 base");
    assert_eq!(window.native_popup_count_for_test(), 0);
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert!(
        observer.query_pointer(base_wid).is_err(),
        "关闭最后一个表面后旧 XID 必须失效"
    );
    let mut keyboard_released = false;
    for _ in 0..20 {
        match observer
            .grab_keyboard(window.wid)
            .expect("关闭 base 后观察连接请求键盘抓取")
        {
            PointerGrabStatus::Success => {
                keyboard_released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("关闭 base 后的键盘抓取状态异常：{status:?}"),
        }
    }
    assert!(keyboard_released, "关闭最后一个表面必须释放键盘抓取");
    observer.ungrab_keyboard().expect("观察连接释放键盘抓取");
    assert_eq!(
        tree.popup_hosting(),
        PopupHosting::NativeWhenClipped,
        "逐层关闭不是失败回退，不应永久切回 InWindow"
    );
}

/// `a11y` feature：每个原生表面各有一个独立 adapter，根矩形跟随表面，
/// 关闭一层只释放该层的 adapter，不能在其它层留下可复用的旧根。
#[cfg(feature = "a11y")]
#[test]
fn native_popup_atspi_adapters_are_per_surface_and_lifecycle_scoped() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup a11y roots");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "a11y.base",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 130.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "a11y.top",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 110.0, H as f32 - 40.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let stack = tree.native_popup_stack().expect("a11y 双层诊断栈");
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| (layer.id.as_str(), layer.native))
            .collect::<Vec<_>>(),
        [("a11y.base", true), ("a11y.top", true)]
    );
    assert!(tree.set_focus(Some("a11y.base".into())).is_ok());

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("a11y 双层渲染");
    assert_eq!(
        window.native_popup_a11y_adapter_count_for_test(),
        2,
        "每个原生表面必须有独立 adapter"
    );

    let base_root = window
        .native_popup_a11y_root_id_for_test("a11y.base")
        .expect("base AT-SPI 根");
    let top_root = window
        .native_popup_a11y_root_id_for_test("a11y.top")
        .expect("top AT-SPI 根");
    assert_eq!(base_root, top_root, "各 adapter 使用同一个稳定合成根 id");
    assert!(
        !base_root.contains("a11y.base") && !base_root.contains("a11y.top"),
        "根 id 不能拼接动态弹层 id"
    );
    assert!(window
        .native_popup_a11y_node_count_for_test("a11y.base")
        .is_some_and(|count| count > 0));
    assert!(window
        .native_popup_a11y_node_count_for_test("a11y.top")
        .is_some_and(|count| count > 0));

    let base_wid = window
        .native_popup_wid_for_id_for_test("a11y.base")
        .expect("base WID");
    let root = observer.info().root;
    let base_origin = observer
        .translate_coordinates(base_wid, root, 0, 0)
        .expect("base 根坐标");
    let bounds = window
        .native_popup_a11y_bounds_for_test("a11y.base")
        .expect("base AT-SPI bounds");
    let rect = window
        .native_popup_rect_for_id_for_test("a11y.base")
        .expect("base 弹层矩形");
    assert_eq!(
        (bounds.x, bounds.y),
        (base_origin.0 as f32, base_origin.1 as f32)
    );
    assert_eq!((bounds.w, bounds.h), (rect.w.round(), rect.h.round()));
    assert_eq!(
        window.native_popup_a11y_focused_for_test("a11y.base"),
        Some(true)
    );
    assert_eq!(
        window.native_popup_a11y_focused_for_test("a11y.top"),
        Some(false)
    );

    assert!(tree.close_popup("a11y.top"));
    window.render_tree(&mut tree).expect("关闭顶层后渲染");
    assert_eq!(
        window.native_popup_a11y_adapter_count_for_test(),
        1,
        "关闭一层只能释放该层的 adapter"
    );
    assert!(
        window
            .native_popup_a11y_root_id_for_test("a11y.top")
            .is_none(),
        "关闭后的表面不得留下旧 AT-SPI 根"
    );
    assert!(window
        .native_popup_a11y_root_id_for_test("a11y.base")
        .is_some());

    assert_eq!(tree.close_native_popups(), 1);
    window.render_tree(&mut tree).expect("关闭全部后渲染");
    assert_eq!(window.native_popup_a11y_adapter_count_for_test(), 0);
}

/// 外部销毁当前原生表面后，后端只注销旧 token；下一次 sync 应重建
/// 同 id 表面并生成新 token，旧事件/旧 Drop 不能影响新登记。
#[test]
fn native_popup_surface_rebuilds_with_a_new_token_after_external_destroy() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup external destroy");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.destroy",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建原生表面");

    let old_wid = window.native_popup_wid_for_test().expect("旧表面");
    let old_token = window.native_popup_token_for_test().expect("旧 token");
    assert_eq!(window.native_popup_create_count_for_test(), 1);

    observer
        .send(&encode_destroy_window(old_wid))
        .expect("外部销毁旧表面");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "外部销毁报错：{errors:?}");

    let mut retired = false;
    for _ in 0..20 {
        let _ = window.poll(20);
        if window.native_popup_wid_for_test().is_none() {
            retired = true;
            break;
        }
    }
    assert!(retired, "外部 DestroyNotify 必须收口旧表面");
    assert_eq!(window.native_popup_token_for_test(), None);
    assert_eq!(
        window.native_popup_create_count_for_test(),
        1,
        "收口后到下一帧 sync 前不得自动重建"
    );

    window.render_tree(&mut tree).expect("同 id 表面重建");
    let new_wid = window.native_popup_wid_for_test().expect("新表面");
    let new_token = window.native_popup_token_for_test().expect("新 token");
    assert_ne!(
        old_token, new_token,
        "同 XID/id 重建也必须生成新的表面 token"
    );
    assert_eq!(window.native_popup_id_for_test(), Some("stack.destroy"));
    assert_eq!(window.native_popup_create_count_for_test(), 2);
    if old_wid == new_wid {
        eprintln!("[x11] 外部销毁后服务器复用了 XID：{old_wid}");
    }

    let _ = window.poll(20);
    assert_eq!(
        window.native_popup_token_for_test(),
        Some(new_token),
        "重复收口不得清掉已重建的新表面登记"
    );
    assert_eq!(window.native_popup_create_count_for_test(), 2);
}

/// P1b：三层原生栈只丢失中间层时，只重建该层；其余两层的 WID/token、
/// z-order 与焦点/指针 owner 必须原样保留。重建层再次被外部销毁时，
/// 同一 generation 的重建预算已用完，必须整栈回退且不泄漏 XID/grab。
#[test]
fn native_popup_stack_p1b_external_destroy_rebuilds_only_lost_layer_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup stack p1b external destroy");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "stack.base",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 130.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.middle",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 110.0, H as f32 - 40.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.top",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 90.0, H as f32 - 30.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(
        tree.native_popup_stack()
            .expect("三层诊断栈")
            .layers
            .iter()
            .all(|layer| layer.native),
        "三层都必须进入连续 native 后缀"
    );
    assert!(tree.set_focus(Some("stack.base".into())).is_ok());
    let top_rect = tree.popup_rect("stack.top").expect("栈顶矩形");
    assert!(tree
        .dispatch(&UiEvent::MouseDown {
            pos: Pos::new(top_rect.x + 10.0, top_rect.y + 10.0),
            button: MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        })
        .is_handled());

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("三层原生表面");
    assert_eq!(
        window.native_popup_order_for_test(),
        vec![
            "stack.base".to_string(),
            "stack.middle".to_string(),
            "stack.top".to_string()
        ]
    );
    assert_eq!(window.native_popup_count_for_test(), 3);
    assert_eq!(window.native_popup_create_count_for_test(), 3);

    let base_wid = window
        .native_popup_wid_for_id_for_test("stack.base")
        .expect("base WID");
    let middle_wid = window
        .native_popup_wid_for_id_for_test("stack.middle")
        .expect("middle WID");
    let top_wid = window
        .native_popup_wid_for_id_for_test("stack.top")
        .expect("top WID");
    let base_token = window
        .native_popup_token_for_id_for_test("stack.base")
        .expect("base token");
    let middle_token = window
        .native_popup_token_for_id_for_test("stack.middle")
        .expect("middle token");
    let top_token = window
        .native_popup_token_for_id_for_test("stack.top")
        .expect("top token");
    let root = observer.info().root;
    let children = observer
        .query_tree(root)
        .expect("QueryTree 根窗口")
        .children;
    let base_index = children
        .iter()
        .position(|wid| *wid == base_wid)
        .expect("初始 base child");
    let middle_index = children
        .iter()
        .position(|wid| *wid == middle_wid)
        .expect("初始 middle child");
    let top_index = children
        .iter()
        .position(|wid| *wid == top_wid)
        .expect("初始 top child");
    assert!(
        base_index < middle_index && middle_index < top_index,
        "初始 sibling 顺序必须 base < middle < top"
    );

    observer
        .send(&encode_destroy_window(middle_wid))
        .expect("外部销毁 middle");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "外部销毁 middle 报错：{errors:?}");

    let mut retired = false;
    for _ in 0..20 {
        let _ = window.poll(20);
        if window
            .native_popup_wid_for_id_for_test("stack.middle")
            .is_none()
        {
            retired = true;
            break;
        }
    }
    assert!(retired, "外部 DestroyNotify 必须只收口 middle");
    assert_eq!(window.native_popup_count_for_test(), 2);
    assert_eq!(
        window.native_popup_wid_for_id_for_test("stack.base"),
        Some(base_wid),
        "base WID 不得被连带重建"
    );
    assert_eq!(
        window.native_popup_wid_for_id_for_test("stack.top"),
        Some(top_wid),
        "top WID 不得被连带重建"
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.base"),
        Some(base_token)
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.top"),
        Some(top_token)
    );
    assert_eq!(
        window.native_popup_create_count_for_test(),
        3,
        "收口到下一帧 sync 前不得自动重建"
    );

    window.render_tree(&mut tree).expect("只重建 middle");
    assert_eq!(window.native_popup_count_for_test(), 3);
    let rebuilt_middle_wid = window
        .native_popup_wid_for_id_for_test("stack.middle")
        .expect("重建 middle WID");
    let rebuilt_middle_token = window
        .native_popup_token_for_id_for_test("stack.middle")
        .expect("重建 middle token");
    assert_ne!(
        rebuilt_middle_token, middle_token,
        "重建层必须获得新的表面 token"
    );
    if rebuilt_middle_wid == middle_wid {
        eprintln!("[x11] 外部销毁后服务器复用了 middle XID：{middle_wid}");
    }
    assert_eq!(
        window.native_popup_wid_for_id_for_test("stack.base"),
        Some(base_wid)
    );
    assert_eq!(
        window.native_popup_wid_for_id_for_test("stack.top"),
        Some(top_wid)
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.base"),
        Some(base_token)
    );
    assert_eq!(
        window.native_popup_token_for_id_for_test("stack.top"),
        Some(top_token)
    );
    assert_eq!(window.native_popup_create_count_for_test(), 4);

    let children = observer
        .query_tree(root)
        .expect("重建后 QueryTree 根窗口")
        .children;
    let rebuilt_middle_index = children
        .iter()
        .position(|wid| *wid == rebuilt_middle_wid)
        .expect("重建 middle child");
    let base_index = children
        .iter()
        .position(|wid| *wid == base_wid)
        .expect("重建后 base child");
    let top_index = children
        .iter()
        .position(|wid| *wid == top_wid)
        .expect("重建后 top child");
    assert!(
        base_index < rebuilt_middle_index && rebuilt_middle_index < top_index,
        "重建后 sibling 顺序必须恢复为 base < middle < top，实际 {children:?}"
    );

    assert!(
        window.native_popup_keyboard_wanted_for_id_for_test("stack.base")
            && window.native_popup_keyboard_grabbed_for_id_for_test("stack.base"),
        "重建 middle 不得把 base 的键盘焦点串层"
    );
    assert!(
        !window.native_popup_keyboard_wanted_for_id_for_test("stack.middle")
            && !window.native_popup_keyboard_grabbed_for_id_for_test("stack.middle")
            && !window.native_popup_keyboard_wanted_for_id_for_test("stack.top")
            && !window.native_popup_keyboard_grabbed_for_id_for_test("stack.top"),
        "只有 focus_owner=base 可以持有键盘焦点"
    );
    assert!(
        window.native_popup_pointer_grabbed_for_id_for_test("stack.top")
            && !window.native_popup_pointer_grabbed_for_id_for_test("stack.base")
            && !window.native_popup_pointer_grabbed_for_id_for_test("stack.middle"),
        "重建 middle 不得把 pointer_owner=top 的指针抓取串层"
    );
    assert_eq!(
        observer
            .get_input_focus()
            .expect("重建后查询 input focus")
            .focus,
        base_wid
    );
    assert_eq!(
        observer
            .grab_pointer(window.wid)
            .expect("重建后复核指针唯一"),
        PointerGrabStatus::AlreadyGrabbed
    );
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("重建后复核键盘唯一"),
        PointerGrabStatus::AlreadyGrabbed
    );

    observer
        .send(&encode_destroy_window(rebuilt_middle_wid))
        .expect("再次外部销毁重建层");
    observer.flush().expect("flush 第二次 DestroyWindow");
    let errors = observer.sync().expect("sync 第二次 DestroyWindow");
    assert!(errors.is_empty(), "第二次销毁报错：{errors:?}");

    let mut fell_back = false;
    for _ in 0..20 {
        let _ = window.poll(20);
        window
            .render_tree(&mut tree)
            .expect("重建层二次丢失后的回退帧");
        if window.native_popup_count_for_test() == 0
            && tree.popup_hosting() == PopupHosting::InWindow
        {
            fell_back = true;
            break;
        }
    }
    assert!(
        fell_back,
        "同一 generation 内重建层再次外部丢失必须整栈回退 InWindow"
    );
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert_eq!(window.native_popup_token_for_test(), None);
    assert_eq!(tree.popups().len(), 3, "失败回退不得关闭业务浮层");
    assert_xid_gone(&mut observer, base_wid, "base");
    assert_xid_gone(&mut observer, top_wid, "top");
    assert_xid_gone(&mut observer, rebuilt_middle_wid, "重建 middle");

    let mut keyboard_released = false;
    let mut pointer_released = false;
    for _ in 0..20 {
        if !keyboard_released
            && observer
                .grab_keyboard(window.wid)
                .expect("回退后请求键盘抓取")
                == PointerGrabStatus::Success
        {
            keyboard_released = true;
            observer.ungrab_keyboard().expect("释放观察连接键盘");
        }
        if !pointer_released
            && observer
                .grab_pointer(window.wid)
                .expect("回退后请求指针抓取")
                == PointerGrabStatus::Success
        {
            pointer_released = true;
            observer.ungrab_pointer().expect("释放观察连接指针");
        }
        if keyboard_released && pointer_released {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(keyboard_released, "整栈回退必须释放所有键盘抓取");
    assert!(pointer_released, "整栈回退必须释放所有指针抓取");
}

/// P1b：多表面创建过程中任意一层失败必须销毁本帧已建表面并整栈回退，
/// 不能留下半原生半 Overlay 的可见栈。
#[test]
fn native_popup_stack_p1b_second_surface_create_failure_rolls_back_whole_stack() {
    let (_g, _observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup stack p1b create failure");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.base",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 130.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.middle",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 110.0, H as f32 - 40.0, 20.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(NativeStackPopup {
            id: "stack.top",
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 90.0, H as f32 - 30.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree
        .native_popup_stack()
        .expect("三层诊断栈")
        .layers
        .iter()
        .all(|layer| layer.native));

    let calls = Rc::new(RefCell::new(0u32));
    let counter = Rc::clone(&calls);
    window.set_soft_factory(Box::new(move |w, h, scale| {
        let mut count = counter.borrow_mut();
        *count += 1;
        if *count == 2 {
            return Err("注入：第二层软光栅器创建失败".to_string());
        }
        drop(count);
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    }));
    window
        .render_tree(&mut tree)
        .expect("第二层失败后的整栈回退帧");

    assert_eq!(*calls.borrow(), 2, "必须在尝试创建第二层时注入失败");
    assert_eq!(
        window.native_popup_create_count_for_test(),
        1,
        "第一层已创建，失败后必须销毁"
    );
    assert_eq!(window.native_popup_count_for_test(), 0);
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert_eq!(window.native_popup_token_for_test(), None);
    assert_eq!(
        tree.popup_hosting(),
        PopupHosting::InWindow,
        "结构失败必须整栈回退窗口内 Overlay"
    );
    assert_eq!(tree.popups().len(), 3, "回退不得关闭业务浮层");
}

/// P2 收口：焦点 owner 表面被外部销毁后，如果重建失败导致整栈回退，
/// 且 X focus 已落到 root/None，必须显式还给主窗口；不能留给外部焦点。
#[test]
fn native_popup_focus_owner_external_destroy_fallback_restores_main_focus() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup focused external destroy fallback");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.ime"));
    assert_eq!(
        tree.native_popup_stack().expect("焦点弹层栈").focus_owner,
        PopupFocusOwner::Popup("popup.ime".into())
    );

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建焦点弹层");
    let popup_wid = window.native_popup_wid_for_test().expect("焦点弹层 HWND");
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询焦点弹层 input focus")
            .focus,
        popup_wid
    );

    window.set_soft_factory(Box::new(|_w, _h, _scale| {
        Err("注入：焦点弹层外部销毁后的重建失败".to_string())
    }));
    observer
        .send(&encode_destroy_window(popup_wid))
        .expect("外部销毁焦点弹层");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "外部销毁焦点弹层报错：{errors:?}");

    let mut retired = false;
    for _ in 0..20 {
        let _ = window.poll(20);
        if window.native_popup_count_for_test() == 0 {
            retired = true;
            break;
        }
    }
    assert!(retired, "外部 DestroyNotify 必须移除失效焦点表面");

    tree.invalidate_all();
    window
        .render_tree(&mut tree)
        .expect("重建失败后的整栈回退帧");
    assert_eq!(window.native_popup_count_for_test(), 0);
    assert_eq!(
        tree.popup_hosting(),
        PopupHosting::InWindow,
        "焦点表面重建失败必须整栈回退"
    );
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询回退后的 input focus")
            .focus,
        window.wid,
        "焦点 owner 丢失并回退后，root/None focus 必须显式还给主窗口"
    );
}

/// P2：焦点 owner 表面外部丢失后，即使还没进入 render/fallback，
/// `after_frame` 的帧边界也必须把 root/None focus 还给主窗口。
#[test]
fn native_popup_focus_restore_retries_at_frame_boundary_without_render() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup focus frame-boundary restore");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(ImeTestRoot {
        rect: Rect::ZERO,
        children: vec![Box::new(ImeField {
            id: "main.ime",
            desired: Size::new(120.0, 40.0),
            rect: Rect::ZERO,
        })],
    }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.set_focus(Some("main.ime".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.ime",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(30.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.ime"));

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建焦点弹层");
    let popup_wid = window.native_popup_wid_for_test().expect("焦点弹层 XID");
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询焦点弹层 input focus")
            .focus,
        popup_wid
    );

    observer
        .send(&encode_destroy_window(popup_wid))
        .expect("外部销毁焦点弹层");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "外部销毁焦点弹层报错：{errors:?}");

    let mut retired = false;
    for _ in 0..20 {
        let _ = window.poll(20);
        if window.native_popup_count_for_test() == 0 {
            retired = true;
            break;
        }
    }
    assert!(retired, "外部 DestroyNotify 必须移除失效焦点表面");

    // 刻意不调用 render/fallback：只给 after_frame 一次帧边界机会。
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询帧边界恢复后的 input focus")
            .focus,
        window.wid,
        "after_frame 必须独立执行 pending 焦点恢复"
    );
}

/// P1a：键盘抓取、X input focus 与 IME 生命周期跟随
/// `NativePopupStack.focus_owner`，且主窗口因焦点进入弹层而收到 FocusOut
/// 时不得关闭弹层或结束 IME 焦点。
#[test]
fn native_popup_keyboard_focus_follows_tree_and_retains_main_focus_out() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup keyboard focus");
    drain_initial_window_events(&mut window);

    let recording = RecordingIme::default();
    let focus_events = Arc::clone(&recording.focus_events);
    window.set_ime(Box::new(recording));
    focus_main_window_ime(&mut window, &mut observer);
    focus_events
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.focus",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.focus"));
    assert_eq!(
        tree.native_popup_stack()
            .expect("keyboard-focused popup stack")
            .focus_owner,
        PopupFocusOwner::Popup("popup.focus".to_string())
    );

    window.set_soft_factory(Box::new(|w, h, scale| {
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    }));
    window.render_tree(&mut tree).expect("键盘焦点弹层渲染");
    let popup_wid = window
        .native_popup_wid_for_test()
        .expect("键盘焦点弹层必须是原生窗口");
    assert!(window.native_popup_keyboard_wanted_for_test());
    assert!(window.native_popup_keyboard_grabbed_for_test());
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询弹层 input focus")
            .focus,
        popup_wid
    );
    assert_eq!(
        window.native_popup_keyboard_focus_requests_for_test(),
        Some(1)
    );
    assert_eq!(
        window.native_popup_keyboard_grab_attempts_for_test(),
        Some(1)
    );

    window.render_tree(&mut tree).expect("稳定键盘焦点帧");
    assert_eq!(
        window.native_popup_keyboard_focus_requests_for_test(),
        Some(1),
        "generation 与 focus 状态不变时不得重复 SetInputFocus"
    );
    assert_eq!(
        window.native_popup_keyboard_grab_attempts_for_test(),
        Some(1),
        "generation 与 focus 状态不变时不得重复 GrabKeyboard"
    );
    assert!(window.native_popup_keyboard_grabbed_for_test());

    // SetInputFocus 已在弹层连接同步完成；主连接此时应收到 FocusOut。
    // 查询到焦点属于本弹层后，IME 焦点必须保持，且 after_frame 不得关闭弹层。
    for _ in 0..20 {
        let _ = window.poll(20);
    }
    assert!(
        window.ime_focused(),
        "焦点进入本窗口的原生弹层时不能调用 IME focus_out"
    );
    assert!(
        !focus_events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&false),
        "主窗口 FocusOut -> 原生弹层 FocusIn 不应产生 IME focus_out"
    );
    let mut host = TestHost;
    window.after_frame(&mut tree, &mut host);
    assert_eq!(window.native_popup_id_for_test(), Some("popup.focus"));
    assert_eq!(tree.popups().len(), 1, "内部焦点转移不得关闭弹层");

    assert!(tree.set_focus(None).is_ok());
    window.render_tree(&mut tree).expect("焦点回主窗口后渲染");
    assert!(!window.native_popup_keyboard_wanted_for_test());
    assert!(!window.native_popup_keyboard_grabbed_for_test());
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询主窗口 input focus")
            .focus,
        window.wid,
        "树焦点回 Main 后必须把 X input focus 还给主窗口"
    );
    assert_eq!(
        window.native_popup_keyboard_focus_requests_for_test(),
        Some(2),
        "恢复主窗口焦点必须且只能再发一次 SetInputFocus"
    );
    assert_eq!(
        window.native_popup_keyboard_grab_attempts_for_test(),
        Some(1)
    );
}

/// P1a 发布级回归：弹层已稳定取得键盘焦点后，若 X input focus 被切到根窗口，
/// 弹层自身收到的 FocusOut 必须经主连接复核并走既有 dismiss 通路；内部
/// Popup -> Main 转移不得误关闭。
#[test]
fn native_popup_external_focus_after_popup_owns_focus_closes_surface() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup external focus");
    drain_initial_window_events(&mut window);

    let recording = RecordingIme::default();
    let focus_events = Arc::clone(&recording.focus_events);
    window.set_ime(Box::new(recording));
    focus_main_window_ime(&mut window, &mut observer);
    focus_events
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(ImeField {
            id: "popup.external-focus",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), Some("popup.external-focus"));

    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("键盘焦点弹层渲染");
    let popup_wid = window
        .native_popup_wid_for_test()
        .expect("键盘焦点弹层必须是原生窗口");
    assert!(window.native_popup_keyboard_wanted_for_test());
    assert!(window.native_popup_keyboard_grabbed_for_test());
    assert_eq!(
        observer
            .get_input_focus()
            .expect("查询弹层 input focus")
            .focus,
        popup_wid
    );

    let mut host = TestHost;
    for _ in 0..20 {
        let _ = window.poll(20);
    }
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.native_popup_id_for_test(),
        Some("popup.external-focus"),
        "主窗口 FocusOut 因焦点进入本弹层时不得关闭"
    );
    assert!(window.ime_focused(), "内部转移不得结束 IME 焦点");

    // Popup -> Main 仍属于本窗口内部转移，弹层自身 FocusOut 不能被误判。
    set_input_focus(&mut observer, window.wid);
    for _ in 0..20 {
        let _ = window.poll(20);
    }
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        window.native_popup_id_for_test(),
        Some("popup.external-focus"),
        "弹层 -> 主窗口的内部焦点转移不得关闭弹层"
    );
    assert!(window.ime_focused());

    set_input_focus(&mut observer, popup_wid);
    for _ in 0..20 {
        let _ = window.poll(20);
    }
    window.after_frame(&mut tree, &mut host);
    assert_eq!(
        observer
            .get_input_focus()
            .expect("复核弹层重新取得 input focus")
            .focus,
        popup_wid
    );
    assert_eq!(
        window.native_popup_id_for_test(),
        Some("popup.external-focus")
    );

    let _stealer = focus_external_window(&d, &mut observer, "popup external focus stealer");

    let mut dismissed = false;
    for _ in 0..20 {
        let _ = window.poll(20);
        window.after_frame(&mut tree, &mut host);
        if tree.native_popup_surface().is_none() {
            dismissed = true;
            break;
        }
    }
    assert!(
        dismissed,
        "弹层 FocusOut -> root 外部失焦必须经 dismiss 通路关闭原生栈"
    );
    assert!(
        !window.ime_focused(),
        "外部失焦必须结束 IME 焦点，不能停留在弹层"
    );
    assert_eq!(
        focus_events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last(),
        Some(&false),
        "外部失焦必须真实调用 IME focus_out"
    );

    window.render_tree(&mut tree).expect("外部失焦后的清理解码");
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert_eq!(window.native_popup_id_for_test(), None);
    assert_eq!(window.native_popup_token_for_test(), None);
    assert!(!window.native_popup_keyboard_wanted_for_test());
    assert!(!window.native_popup_keyboard_grabbed_for_test());
    assert!(!window.native_popup_pointer_grabbed_for_test());

    // XID 已销毁：对旧窗口发 QueryPointer 必须得到协议错误，而不是继续可用。
    assert!(
        observer.query_pointer(popup_wid).is_err(),
        "外部失焦关闭后旧 popup XID 不应仍然有效"
    );

    let mut pointer_released = false;
    for _ in 0..20 {
        match observer
            .grab_pointer(window.wid)
            .expect("外部失焦后观察连接请求抓取")
        {
            PointerGrabStatus::Success => {
                pointer_released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("外部失焦后的抓取状态异常：{status:?}"),
        }
    }
    assert!(pointer_released, "外部失焦关闭必须释放弹层指针抓取");
    observer.ungrab_pointer().expect("观察连接释放指针抓取");
    let mut keyboard_released = false;
    for _ in 0..20 {
        match observer
            .grab_keyboard(window.wid)
            .expect("外部失焦后观察连接请求键盘抓取")
        {
            PointerGrabStatus::Success => {
                keyboard_released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("外部失焦后的键盘抓取状态异常：{status:?}"),
        }
    }
    assert!(keyboard_released, "外部失焦关闭必须释放弹层键盘抓取");
    observer.ungrab_keyboard().expect("观察连接释放键盘抓取");

    // 残留事件或重复轮询不得二次收口、复活表面或重新请求焦点。
    let _ = window.poll(20);
    window.after_frame(&mut tree, &mut host);
    window.render_tree(&mut tree).expect("幂等清理帧");
    assert_eq!(window.native_popup_wid_for_test(), None);
    assert_eq!(window.native_popup_token_for_test(), None);
    assert_eq!(
        window.native_popup_create_count_for_test(),
        1,
        "外部失焦关闭后不得在同一树状态下重建"
    );
}

/// 无焦点的 Tooltip 类弹层保持 Main 键盘所有权，不抓键盘也不抢 input focus。
#[test]
fn native_popup_without_focusable_content_keeps_main_keyboard_focus() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup tooltip focus");
    drain_initial_window_events(&mut window);

    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PopupTestMenu { rect: Rect::ZERO }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(tree.focus(), None);
    assert_eq!(
        tree.native_popup_stack()
            .expect("tooltip stack")
            .focus_owner,
        PopupFocusOwner::Main
    );
    window.set_soft_factory(Box::new(|w, h, scale| {
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    }));
    window.render_tree(&mut tree).expect("无焦点弹层渲染");
    let popup_wid = window
        .native_popup_wid_for_test()
        .expect("无焦点弹层仍应显示");
    assert!(!window.native_popup_keyboard_wanted_for_test());
    assert!(!window.native_popup_keyboard_grabbed_for_test());
    assert_eq!(
        window.native_popup_keyboard_focus_requests_for_test(),
        Some(0)
    );
    assert_eq!(
        window.native_popup_keyboard_grab_attempts_for_test(),
        Some(0)
    );
    assert_ne!(
        observer
            .get_input_focus()
            .expect("查询 Tooltip 帧的 input focus")
            .focus,
        popup_wid,
        "无焦点弹层不得抢走键盘 input focus"
    );
    assert_eq!(
        observer
            .grab_keyboard(window.wid)
            .expect("观察连接请求键盘抓取"),
        PointerGrabStatus::Success,
        "无焦点弹层不得占用全局键盘抓取"
    );
    observer.ungrab_keyboard().expect("观察连接释放键盘抓取");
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
    // `NativePopupStack.pointer_owner` 默认是 Main；只有浮层内真实发起捕获
    // 后才允许后端 GrabPointer。用一次弹层内 MouseDown 建立该前置条件。
    assert!(tree
        .dispatch(&UiEvent::MouseDown {
            pos: Pos::new(rect.x + 10.0, rect.y + 10.0),
            button: MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        })
        .is_handled());
    window.render_tree(&mut tree).expect("主窗口与原生弹层渲染");
    let popup_wid = window
        .native_popup_wid_for_test()
        .expect("应创建独立原生弹层窗口");
    assert_ne!(popup_wid, window.wid, "弹层必须是独立 X11 窗口");
    assert_eq!(window.native_popup_rect_for_test(), Some(rect));
    assert!(
        window.native_popup_pointer_grabbed_for_test(),
        "pointer_owner=Popup 命中后应由该层抓取指针"
    );
    assert!(
        !window.native_popup_keyboard_wanted_for_test()
            && !window.native_popup_keyboard_grabbed_for_test(),
        "没有可聚焦内容的弹层不得抓取键盘"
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
        PointerGrabStatus::Success,
        "无焦点弹层不得占用全局键盘抓取"
    );
    observer.ungrab_keyboard().expect("观察连接释放键盘抓取");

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

    // 即使无焦点 Tooltip 不抢键盘抓取，显式送到弹层窗口的按键也必须交回
    // 主窗口，用同一张 keymap 翻译成 RawEvent。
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

    // 主窗口先拿到焦点，再交给另一个受管窗口，真实 X server 会依次投递 FocusIn / FocusOut。
    // `after_frame` 只关闭离开主窗口的原生浮层，不误伤仍在窗口内的 Overlay。
    window.request_focus().expect("主窗口应取得焦点");
    let _stealer = focus_external_window(&d, &mut observer, "popup cleans up stealer");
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
    eprintln!("[x11] 原生弹层：几何 / 指针抓取 / 内外鼠标与按键回灌 / 失焦关闭 / 关闭清理均通过");
}

fn poll_popup_mouse_event(window: &mut X11Window, expected: Pos, down: bool) -> Vec<RawEvent> {
    let mut batch: Vec<RawEvent> = Vec::new();
    for _ in 0..20 {
        let events = window.poll(50);
        let hit = events.iter().any(|event| {
            let (x, y, button) = match event {
                RawEvent::MouseDown { x, y, button, .. } if down => (*x, *y, *button),
                RawEvent::MouseUp { x, y, button, .. } if !down => (*x, *y, *button),
                _ => return false,
            };
            button == MouseButton::Left
                && (x - expected.x).abs() < 0.5
                && (y - expected.y).abs() < 0.5
        });
        batch.extend(events);
        if hit {
            return batch;
        }
    }
    panic!(
        "未收到坐标 {expected:?} 的{}事件，已收集：{batch:?}",
        if down { " MouseDown " } else { " MouseUp " }
    );
}

/// 真 X server 上验证：原生弹层的独立表面收到局部坐标后，事件会换算回主窗口
/// 客户区坐标，并由 `UiTree` 命中浮层内最深的真实子控件，而不是只投给浮层根。
#[test]
fn native_popup_child_receives_pointer_in_owner_coordinates() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup child routing");
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let trace: PopupTrace = Rc::new(RefCell::new(Vec::new()));
    let mut tree = UiTree::new(Box::new(PopupTestRoot { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PopupTargetMenu::new(trace.clone())),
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

    // 子控件位于菜单局部 (8,24)，尺寸 80x24；选其内部点 (48,36)。
    let popup_local = Pos::new(48.0, 36.0);
    let owner = Pos::new(rect.x + popup_local.x, rect.y + popup_local.y);
    assert_eq!(
        tree.hit_test(owner),
        Some("menu.item".to_string()),
        "主树命中测试必须能进入原生浮层子控件"
    );

    trace.borrow_mut().clear();
    let press = synth_button_event(
        popup_wid,
        1,
        true,
        popup_local.x as i16,
        popup_local.y as i16,
        0,
    );
    observer
        .send(&encode_send_event(popup_wid, 0, &press))
        .expect("发送浮层子控件 ButtonPress");
    observer.flush().expect("flush 浮层子控件 ButtonPress");
    let down_batch = poll_popup_mouse_event(&mut window, owner, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down_batch,
        std::time::Duration::ZERO,
    )
    .expect("子控件 MouseDown 帧");
    {
        let seen = trace.borrow();
        assert!(
            seen.iter().any(|(id, phase, action)| {
                *id == "menu.item" && *phase == EventPhase::Target && *action == "down"
            }),
            "menu.item 必须收到 Target MouseDown，实际 {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(id, phase, _)| { *id == "menu" && *phase == EventPhase::Capture }),
            "menu 必须在 Capture 阶段看到事件，实际 {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(id, phase, _)| { *id == "menu" && *phase == EventPhase::Bubble }),
            "menu 必须在 Bubble 阶段看到事件，实际 {seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|(id, phase, _)| *id == "menu" && *phase == EventPhase::Target),
            "浮层根不能成为唯一 Target，实际 {seen:?}"
        );
    }

    trace.borrow_mut().clear();
    let release = synth_button_event(
        popup_wid,
        1,
        false,
        popup_local.x as i16,
        popup_local.y as i16,
        0,
    );
    observer
        .send(&encode_send_event(popup_wid, 0, &release))
        .expect("发送浮层子控件 ButtonRelease");
    observer.flush().expect("flush 浮层子控件 ButtonRelease");
    let up_batch = poll_popup_mouse_event(&mut window, owner, false);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &up_batch,
        std::time::Duration::ZERO,
    )
    .expect("子控件 MouseUp 帧");
    assert!(
        trace.borrow().iter().any(|(id, phase, action)| {
            *id == "menu.item" && *phase == EventPhase::Target && *action == "up"
        }),
        "menu.item 必须收到 Target MouseUp，实际 {:?}",
        trace.borrow()
    );

    // 点击浮层外：坐标同样从弹层局部坐标换算回主窗口，非模态浮层应关闭。
    trace.borrow_mut().clear();
    let outside_local = Pos::new(-7.0, -9.0);
    let outside_owner = Pos::new(rect.x + outside_local.x, rect.y + outside_local.y);
    let outside_press = synth_button_event(
        popup_wid,
        1,
        true,
        outside_local.x as i16,
        outside_local.y as i16,
        0,
    );
    observer
        .send(&encode_send_event(popup_wid, 0, &outside_press))
        .expect("发送浮层外 ButtonPress");
    observer.flush().expect("flush 浮层外 ButtonPress");
    let outside_batch = poll_popup_mouse_event(&mut window, outside_owner, true);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &outside_batch,
        std::time::Duration::ZERO,
    )
    .expect("浮层外点击帧");
    assert!(!tree.has_popup(), "点击浮层外必须关闭非模态浮层");
    assert!(
        trace.borrow().is_empty(),
        "浮层外点击不得再进入已关闭的子控件，实际 {:?}",
        trace.borrow()
    );

    window.render(&mut tree).expect("关闭后渲染应清理浮层");
    assert!(
        window.native_popup_wid_for_test().is_none(),
        "浮层关闭后必须销毁独立窗口"
    );
    let mut released = false;
    for _ in 0..20 {
        match observer
            .grab_pointer(window.wid)
            .expect("关闭浮层后观察连接抓取")
        {
            PointerGrabStatus::Success => {
                released = true;
                break;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            status => panic!("关闭浮层后的抓取状态异常：{status:?}"),
        }
    }
    assert!(released, "浮层销毁时必须释放它持有的指针抓取");
    observer.ungrab_pointer().expect("观察连接释放指针抓取");
    eprintln!(
        "[x11] 原生浮层子控件：局部坐标回灌 / menu.item Target / 根非唯一 Target / 外部关闭清理均通过"
    );
}

/// 主窗口按下后进入原生弹层：主连接必须持有真实抓取，Motion/Release
/// 仍以主窗口客户区坐标回灌同一 UiTree；抬起后由帧边界同步释放抓取。
#[test]
fn main_pointer_grab_routes_drag_across_native_popup() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "main pointer grab across popup");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let main_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.drag",
        Size::new(W as f32, H as f32),
        main_probe.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    // 弹层必须已经存在。`UiTree::open_popup` 会把“新浮层打断旧捕获”作为
    // 既有语义；在按下之后再开层，测试验证的就不再是跨窗口拖拽，而是
    // 浮层打开时的主动失捕获。
    let popup_probe = PointerProbe::default();
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "popup.drag",
            Size::new(120.0, 80.0),
            popup_probe.clone(),
        )),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.render_tree(&mut tree).expect("创建弹层表面");
    let popup_rect = tree.popup_rect("popup.drag").expect("弹层矩形");
    assert!(window.native_popup_wid_for_test().is_some());
    let mut host = TestHost;

    let press = Pos::new(20.0, 20.0);
    assert!(
        press.x < popup_rect.x || press.y < popup_rect.y,
        "前提：起拖点必须在弹层之外，实际弹层 {popup_rect:?}"
    );
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press, true);
    assert!(
        window.main_pointer_grabbed_for_test(),
        "主窗口 MouseDown 后必须持有 GrabPointer"
    );
    assert_eq!(
        down.iter()
            .filter(|event| matches!(event, RawEvent::MouseDown { .. }))
            .count(),
        1,
        "XTest 预置 Motion 后，本次按下只能产生一次 MouseDown：{down:?}"
    );
    assert!(
        !down
            .iter()
            .any(|event| matches!(event, RawEvent::MouseUp { .. })),
        "按下批次不得混入释放：{down:?}"
    );
    // `UiTree` 现有语义会：(1) 点开非模态浮层外部时关闭浮层；
    // (2) `open_popup` 取消旧捕获。因此“浮层已打开后再从主窗口起拖”
    // 不能走普通 `dispatch` 重放按下事件。这里直接给主树目标建立捕获，
    // 只验证 X11 跨窗口抓取是否把后续 Motion/Release 回灌给同一 UiTree；
    // 普通主树命中与浮层打开取消捕获已有独立 UI 回归。
    assert!(tree
        .dispatch_to(
            "main.drag",
            &UiEvent::MouseDown {
                pos: press,
                button: MouseButton::Left,
                modifiers: y901_ui::Modifiers::default(),
            },
        )
        .is_handled());
    assert_eq!(main_probe.downs.get(), 1);

    let target = Pos::new(popup_rect.x + 10.0, popup_rect.y + 12.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + target.x.round() as i16,
        origin.1 + target.y.round() as i16,
    );
    let moved = poll_mouse_move(&mut window, target);
    assert!(
        moved.iter().any(|event| matches!(
            event,
            RawEvent::MouseMove { x, y }
                if (*x - target.x).abs() < 0.5 && (*y - target.y).abs() < 0.5
        )),
        "主抓取必须把弹层上方的 Motion 以主窗口坐标回灌：{moved:?}"
    );
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &moved,
        std::time::Duration::ZERO,
    )
    .expect("跨窗口 MouseMove 帧");
    let last_move = main_probe
        .moves
        .borrow()
        .last()
        .copied()
        .expect("主捕获目标必须收到跨窗口 MouseMove");
    assert!(
        (last_move.x - target.x).abs() < 0.5 && (last_move.y - target.y).abs() < 0.5,
        "同一 UiTree 的捕获目标必须收到主窗口坐标，实际 {last_move:?}"
    );
    assert_eq!(popup_probe.downs.get(), 0);
    assert_eq!(popup_probe.ups.get(), 0);
    assert!(popup_probe.moves.borrow().is_empty());

    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + target.x.round() as i16,
        origin.1 + target.y.round() as i16,
    );
    let up = poll_popup_mouse_event(&mut window, target, false);
    assert!(
        window.main_pointer_grabbed_for_test(),
        "MouseUp 只登记待释放，事件阶段不得清本地 grabbed"
    );
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &up,
        std::time::Duration::ZERO,
    )
    .expect("主窗口 MouseUp 帧");
    assert!(
        !window.main_pointer_grabbed_for_test(),
        "after_frame 的 Ungrab+Sync 成功后必须释放跨客户区抓取"
    );
    assert_eq!(main_probe.ups.get(), 1, "捕获目标必须恰好收到一次 MouseUp");
    assert_eq!(popup_probe.ups.get(), 0, "弹层不得收到主捕获的 MouseUp");
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "手势结束后不得残留任何客户端指针抓取"
    );
    eprintln!("[x11] 主窗口→原生弹层：真实抓取与坐标回灌通过");
}

/// 弹层捕获后拖回主窗口：Motion/Release 仍由弹层连接回灌同一树；
/// MouseUp 解捕获后旧目标不得再收到第二次抬起。
#[test]
fn popup_pointer_grab_drags_back_to_main_and_clears_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup pointer grab back to main");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let popup_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.target",
        Size::new(W as f32, H as f32),
        PointerProbe::default(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "popup.capture",
            Size::new(120.0, 80.0),
            popup_probe.clone(),
        )),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建弹层表面");
    assert!(window.native_popup_wid_for_test().is_some());
    let popup_rect = tree.popup_rect("popup.capture").expect("弹层矩形");

    let press_local = Pos::new(10.0, 12.0);
    let press_owner = Pos::new(popup_rect.x + press_local.x, popup_rect.y + press_local.y);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press_owner, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("弹层 MouseDown 帧");
    assert_eq!(popup_probe.downs.get(), 1);
    assert!(
        window.native_popup_pointer_grabbed_for_test(),
        "弹层捕获必须取得独立 X11 指针抓取"
    );
    assert!(!window.main_pointer_grabbed_for_test());

    let main_target = Pos::new(18.0, 22.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + main_target.x.round() as i16,
        origin.1 + main_target.y.round() as i16,
    );
    let moved = poll_mouse_move(&mut window, main_target);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &moved,
        std::time::Duration::ZERO,
    )
    .expect("拖回主窗口的 MouseMove 帧");
    let last_move = popup_probe
        .moves
        .borrow()
        .last()
        .copied()
        .expect("捕获目标必须收到 MouseMove");
    assert!(
        (last_move.x - main_target.x).abs() < 0.5 && (last_move.y - main_target.y).abs() < 0.5,
        "弹层抓取拖回主窗口后必须回灌主窗口坐标，实际 {last_move:?}"
    );

    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + main_target.x.round() as i16,
        origin.1 + main_target.y.round() as i16,
    );
    let up = poll_popup_mouse_event(&mut window, main_target, false);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &up,
        std::time::Duration::ZERO,
    )
    .expect("弹层 MouseUp 帧");
    assert_eq!(popup_probe.ups.get(), 1);
    assert!(
        !window.native_popup_pointer_grabbed_for_test(),
        "MouseUp 解捕获后弹层必须释放 GrabPointer"
    );
    assert!(!window.main_pointer_grabbed_for_test());

    let stray_up = [RawEvent::MouseUp {
        x: 5.0,
        y: 5.0,
        button: MouseButton::Left,
        mods: y901_ui::Modifiers::default(),
    }];
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &stray_up,
        std::time::Duration::ZERO,
    )
    .expect("后续普通 MouseUp 帧");
    assert_eq!(
        popup_probe.ups.get(),
        1,
        "捕获结束后不得把第二次 MouseUp 投给旧目标"
    );
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "弹层手势结束后不得残留抓取"
    );
    eprintln!("[x11] 原生弹层→主窗口：抓取回灌、单次抬起与释放通过");
}

/// 捕获期间弹层被外部销毁：平台只发一次 lost 回调并清空半完成手势，
/// 不合成 MouseUp，后续普通点击仍可建立新手势。
#[test]
fn external_popup_destroy_cancels_pointer_gesture_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup external destroy during drag");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let popup_probe = PointerProbe::default();
    let main_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.after.destroy",
        Size::new(W as f32, H as f32),
        main_probe.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "popup.destroy",
            Size::new(120.0, 80.0),
            popup_probe.clone(),
        )),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建弹层表面");
    let popup_wid = window.native_popup_wid_for_test().expect("原生弹层 WID");
    let popup_rect = tree.popup_rect("popup.destroy").expect("弹层矩形");

    let press_local = Pos::new(10.0, 12.0);
    let press_owner = Pos::new(popup_rect.x + press_local.x, popup_rect.y + press_local.y);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press_owner, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("弹层 MouseDown 帧");
    assert!(window.native_popup_pointer_grabbed_for_test());

    observer
        .send(&encode_destroy_window(popup_wid))
        .expect("外部销毁捕获中的弹层");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "DestroyWindow 报错：{errors:?}");
    let events = window.poll(50);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &events,
        std::time::Duration::ZERO,
    )
    .expect("外部销毁收尾帧");
    assert_eq!(
        popup_probe.losses.get(),
        1,
        "外部销毁必须恰好通知一次 pointer_capture_lost"
    );
    assert_eq!(popup_probe.ups.get(), 0, "平台不得合成 MouseUp");
    assert!(!window.native_popup_pointer_grabbed_for_test());
    assert!(!window.main_pointer_grabbed_for_test());
    window.after_frame(&mut tree, &mut host);
    assert_eq!(popup_probe.losses.get(), 1, "重复 after_frame 不得重复通知");
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "外部销毁后不得残留抓取"
    );
    // 外部销毁发生在物理按键仍按下时；服务器按键状态不会因窗口销毁自动
    // 复位。这里释放物理按键并丢弃读到的 Release，避免下一个 XTest 按下
    // 被服务器当成重复按下。树不会看到这次 Release。
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    let _ = window.poll(50);
    assert_eq!(popup_probe.ups.get(), 0, "清理物理按键不得投递给树");

    assert!(tree.close_popup("popup.destroy"));
    let _ = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    );
    xtest_motion(&mut observer, xtest, root, origin.0 + 12, origin.1 + 14);
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + 12,
        origin.1 + 14,
    );
    let next_down = poll_popup_mouse_event(&mut window, Pos::new(12.0, 14.0), true);
    assert!(window.main_pointer_grabbed_for_test());
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &next_down,
        std::time::Duration::ZERO,
    )
    .expect("新手势 MouseDown 帧");
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + 12,
        origin.1 + 14,
    );
    let next_up = poll_popup_mouse_event(&mut window, Pos::new(12.0, 14.0), false);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &next_up,
        std::time::Duration::ZERO,
    )
    .expect("新手势 MouseUp 帧");
    assert_eq!(main_probe.downs.get(), 1);
    assert_eq!(main_probe.ups.get(), 1);
    assert!(!window.main_pointer_grabbed_for_test());
    assert!(pointer_grab_is_available(&mut observer, window.wid));
    eprintln!("[x11] 捕获中外部销毁：单次 lost、无伪造 MouseUp、新手势可恢复");
}

/// 外部失焦与弹层销毁走同一收尾：先通知树结束手势，再关闭表面；
/// 不重复回调，也不把焦点/抓取留在失效 owner。
#[test]
fn external_focus_loss_cancels_popup_pointer_gesture_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "popup external focus during drag");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);
    focus_main_window_ime(&mut window, &mut observer);
    std::thread::sleep(std::time::Duration::from_millis(10));
    drain_initial_window_events(&mut window);

    let popup_probe = PointerProbe::default();
    let main_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.after.focus",
        Size::new(W as f32, H as f32),
        main_probe.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "popup.focus.loss",
            Size::new(120.0, 80.0),
            popup_probe.clone(),
        )),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建弹层表面");
    assert!(window.native_popup_wid_for_test().is_some());
    let popup_rect = tree.popup_rect("popup.focus.loss").expect("弹层矩形");
    let press_local = Pos::new(10.0, 12.0);
    let press_owner = Pos::new(popup_rect.x + press_local.x, popup_rect.y + press_local.y);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press_owner, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("失焦前 MouseDown 帧");
    assert!(window.native_popup_pointer_grabbed_for_test());

    let stealer = focus_external_window(&d, &mut observer, "drag external focus");
    std::thread::sleep(std::time::Duration::from_millis(10));
    for _ in 0..10 {
        let _ = window.poll(10);
    }
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("外部失焦收尾帧");
    assert_eq!(
        popup_probe.losses.get(),
        1,
        "外部失焦必须恰好通知一次 pointer_capture_lost"
    );
    assert_eq!(popup_probe.ups.get(), 0, "失焦取消不得伪造 MouseUp");
    assert!(!window.native_popup_pointer_grabbed_for_test());
    assert!(!window.main_pointer_grabbed_for_test());
    window.after_frame(&mut tree, &mut host);
    assert_eq!(popup_probe.losses.get(), 1, "失焦收尾必须幂等");
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "失焦取消后不得残留抓取"
    );
    // 失焦发生在物理按键仍按下时；先复位服务器按键状态并丢弃 Release，
    // 否则下一次 XTest 按下会被服务器视为重复按下。
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + press_owner.x as i16,
        origin.1 + press_owner.y as i16,
    );
    let _ = window.poll(50);
    assert_eq!(popup_probe.ups.get(), 0, "清理物理按键不得投递给树");

    focus_main_window_ime(&mut window, &mut observer);
    std::thread::sleep(std::time::Duration::from_millis(10));
    drain_initial_window_events(&mut window);
    // 辅助窗口在裸 Xvfb 中默认落在 (0,0)，在 Openbox 下也可能被 WM 放到与
    // 主窗口重叠的位置；只要它还映射着，后续 XTest 点击就可能命中它。失焦
    // 场景已经成立，这里取消映射，确保新手势回到主窗口。
    unmap_window(&mut observer, stealer.wid);
    drain_initial_window_events(&mut window);
    xtest_motion(&mut observer, xtest, root, origin.0 + 12, origin.1 + 14);
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + 12,
        origin.1 + 14,
    );
    let next_down = poll_popup_mouse_event(&mut window, Pos::new(12.0, 14.0), true);
    assert!(window.main_pointer_grabbed_for_test());
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &next_down,
        std::time::Duration::ZERO,
    )
    .expect("失焦后的新手势 MouseDown 帧");
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + 12,
        origin.1 + 14,
    );
    let next_up = poll_popup_mouse_event(&mut window, Pos::new(12.0, 14.0), false);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &next_up,
        std::time::Duration::ZERO,
    )
    .expect("失焦后的新手势 MouseUp 帧");
    assert_eq!(main_probe.downs.get(), 1);
    assert_eq!(main_probe.ups.get(), 1);
    assert!(pointer_grab_is_available(&mut observer, window.wid));
    eprintln!("[x11] 捕获中外部失焦：单次 lost、不重复 MouseUp、新手势可恢复");
}

/// 双层 z-order：只有最上层可捕获；上层出现会解除下层 grab，
/// 关闭上层后释放其 grab，下层/主窗口不继承失效捕获。
#[test]
fn native_popup_z_order_owns_capture_and_releases_on_close() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "native popup z-order capture");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let base_probe = PointerProbe::default();
    let top_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "z.main",
        Size::new(W as f32, H as f32),
        PointerProbe::default(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "z.base",
            Size::new(120.0, 80.0),
            base_probe.clone(),
        )),
        Rect::new(W as f32 - 130.0, H as f32 - 50.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建底层弹层");
    assert!(window.native_popup_wid_for_id_for_test("z.base").is_some());
    let base_rect = tree.popup_rect("z.base").expect("底层矩形");
    let mut host = TestHost;

    let base_local = Pos::new(10.0, 12.0);
    let base_owner = Pos::new(base_rect.x + base_local.x, base_rect.y + base_local.y);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + base_owner.x as i16,
        origin.1 + base_owner.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + base_owner.x as i16,
        origin.1 + base_owner.y as i16,
    );
    let base_down = poll_popup_mouse_event(&mut window, base_owner, true);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &base_down,
        std::time::Duration::ZERO,
    )
    .expect("底层捕获帧");
    assert!(window.native_popup_pointer_grabbed_for_id_for_test("z.base"));

    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "z.top",
            Size::new(120.0, 80.0),
            top_probe.clone(),
        )),
        Rect::new(W as f32 - 110.0, H as f32 - 40.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let _ = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("上层出现帧");
    assert_eq!(
        window.native_popup_order_for_test(),
        vec!["z.base".to_string(), "z.top".to_string()]
    );
    assert_eq!(base_probe.losses.get(), 1, "上层打开必须让下层捕获失效一次");
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("z.base"));
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("z.top"));

    // 上层是程序化打开的。先结束底层物理按键，再开始上层的新手势，
    // 避免在同一次 XTest 按键生命周期里伪造第二个 MouseDown。
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + base_owner.x as i16,
        origin.1 + base_owner.y as i16,
    );
    let _ = window.poll(50);
    assert!(window.native_popup_wid_for_id_for_test("z.top").is_some());
    let top_rect = tree.popup_rect("z.top").expect("上层矩形");
    let top_local = Pos::new(9.0, 11.0);
    let top_owner = Pos::new(top_rect.x + top_local.x, top_rect.y + top_local.y);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + top_owner.x as i16,
        origin.1 + top_owner.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + top_owner.x as i16,
        origin.1 + top_owner.y as i16,
    );
    let top_down = poll_popup_mouse_event(&mut window, top_owner, true);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &top_down,
        std::time::Duration::ZERO,
    )
    .expect("上层捕获帧");
    assert!(window.native_popup_pointer_grabbed_for_id_for_test("z.top"));
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("z.base"));
    assert!(!window.main_pointer_grabbed_for_test());

    assert!(tree.close_popup("z.top"));
    let _ = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("关闭上层帧");
    assert_eq!(top_probe.losses.get(), 1, "关闭上层必须通知恰好一次");
    assert!(
        window.native_popup_wid_for_id_for_test("z.top").is_none(),
        "上层表面必须销毁"
    );
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("z.base"));
    assert!(!window.main_pointer_grabbed_for_test());
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "关闭上层后不得残留旧 grab"
    );
    // 关闭发生在物理按键仍按下时；释放只清理服务器按键状态，不重新建立捕获。
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + top_owner.x as i16,
        origin.1 + top_owner.y as i16,
    );
    eprintln!("[x11] 双层 z-order 捕获、失效与关闭释放通过");
}

/// owner 从弹层 A 切到弹层 B 后，A 连接里在切换前排队、尚未读取的
/// Motion/Release 必须被序列栅栏丢弃；否则旧 Up 会结束 B 的新手势。
#[test]
fn stale_old_owner_pointer_events_are_dropped_after_owner_switch() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "stale owner pointer queue");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let probe_a = PointerProbe::default();
    let probe_b = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.stale",
        Size::new(W as f32, H as f32),
        PointerProbe::default(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "stale.a",
            Size::new(120.0, 80.0),
            probe_a.clone(),
        )),
        Rect::new(W as f32 - 20.0, 10.0, 10.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建双层弹层表面");
    let rect_a = tree.popup_rect("stale.a").expect("A 矩形");
    assert!(window.native_popup_wid_for_id_for_test("stale.a").is_some());

    // A 用真实 XTest 按下并取得独立连接上的 grab。
    let press_a = Pos::new(rect_a.x + 10.0, rect_a.y + 12.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press_a.x as i16,
        origin.1 + press_a.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press_a.x as i16,
        origin.1 + press_a.y as i16,
    );
    let down_a = poll_popup_mouse_event(&mut window, press_a, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down_a,
        std::time::Duration::ZERO,
    )
    .expect("A MouseDown 帧");
    assert_eq!(probe_a.downs.get(), 1);
    assert!(window.native_popup_pointer_grabbed_for_id_for_test("stale.a"));
    let moves_a_before = probe_a.moves.borrow().len();
    let stale_dropped_before = window.stale_popup_pointer_events_for_test();

    // 在 A 的 grab 仍有效时产生 Motion/Release，但**不 poll**，让它们留在
    // A 的连接队列里。
    let stale = Pos::new(rect_a.x + 30.0, rect_a.y + 30.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + stale.x as i16,
        origin.1 + stale.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + stale.x as i16,
        origin.1 + stale.y as i16,
    );

    // 新开一层 B 成为栈顶：`open_popup` 按现有 UI 语义摘掉 A 的捕获，随后
    // 把捕获交给 B。下一帧 after_frame 在 owner 切换时同步并栅栏 A 的连接，
    // 切换前已排队的 Motion/Release 应被丢弃。
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "stale.b",
            Size::new(120.0, 80.0),
            probe_b.clone(),
        )),
        Rect::new(10.0, H as f32 - 10.0, 10.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let rect_b = tree.popup_rect("stale.b").expect("B 矩形");
    assert!(tree
        .dispatch_to(
            "stale.b",
            &UiEvent::MouseDown {
                pos: Pos::new(rect_b.x + 10.0, rect_b.y + 12.0),
                button: MouseButton::Left,
                modifiers: y901_ui::Modifiers::default(),
            },
        )
        .is_handled());
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("B owner 切换帧");
    assert!(window.native_popup_wid_for_id_for_test("stale.b").is_some());
    assert!(window.native_popup_pointer_grabbed_for_id_for_test("stale.b"));
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("stale.a"));

    let drained = window.poll(50);
    let stale_dropped_after = window.stale_popup_pointer_events_for_test();
    assert!(
        stale_dropped_after.saturating_sub(stale_dropped_before) >= 2,
        "A 队列中预置的 Motion/Release 必须由序列栅栏计数丢弃，\
         before={stale_dropped_before}, after={stale_dropped_after}"
    );
    assert!(
        !drained.iter().any(|event| match event {
            RawEvent::MouseUp { .. } => true,
            RawEvent::MouseMove { x, y } => {
                (*x - stale.x).abs() < 0.5 && (*y - stale.y).abs() < 0.5
            }
            _ => false,
        }),
        "旧 owner 队列中的 Motion/Up 不得进入新 owner 的事件流：{drained:?}"
    );
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &drained,
        std::time::Duration::ZERO,
    )
    .expect("排空旧 owner 事件帧");
    assert_eq!(probe_a.ups.get(), 0, "旧 owner 不得收到残留 MouseUp");
    assert_eq!(
        probe_a.moves.borrow().len(),
        moves_a_before,
        "旧 owner 不得收到切换前排队的 MouseMove"
    );
    assert_eq!(probe_b.ups.get(), 0, "新 owner 手势不得被旧 Up 结束");
    assert!(
        window.native_popup_pointer_grabbed_for_id_for_test("stale.b"),
        "旧 owner 的 Up 不得释放新 owner 的 grab"
    );
    eprintln!("[x11] owner 切换：旧连接 Motion/Up 被栅栏丢弃通过");
}

/// 普通主树捕获失效且没有任何弹层时，UI epoch 仍必须在正常帧边界被消费。
///
/// 这里刻意使用 `InWindow` + 无 popup，使 `native_popup_stack()` 返回 `None`；
/// epoch 不能依赖 `pointer_owner=Lost` 或非空 layers。
#[test]
fn main_pointer_capture_loss_without_popup_is_acked_by_frame_step() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "main capture loss without popup");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.loss.no.popup",
        Size::new(W as f32, H as f32),
        probe.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::InWindow);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.render_tree(&mut tree).expect("无弹层主窗口初始渲染");

    let press = Pos::new(20.0, 20.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("建立普通主树捕获");
    assert_eq!(probe.downs.get(), 1);
    assert!(window.main_pointer_grabbed_for_test());
    assert!(!tree.has_popup());
    assert_eq!(window.native_popup_count_for_test(), 0);

    probe.open.set(false);
    assert!(
        tree.native_popup_stack().is_none(),
        "InWindow 且无弹层时不得发布 native stack"
    );
    assert!(
        tree.pointer_capture_loss_epoch().is_some(),
        "无弹层时 UI 仍必须发布失效捕获 epoch"
    );

    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("普通帧消费无弹层主树捕获丢失");
    assert_eq!(probe.losses.get(), 1, "pointer_capture_lost 必须恰好一次");
    assert_eq!(tree.pointer_capture_loss_epoch(), None);
    assert_eq!(window.pending_pointer_capture_loss_for_test(), None);
    assert!(!window.main_pointer_grabbed_for_test());
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "epoch 消费后不得残留主窗口 grab"
    );

    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("无弹层 Lost 后稳定帧");
    assert_eq!(probe.losses.get(), 1, "后续帧不得重复回调");

    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let _ = window.poll(50);
    eprintln!("[x11] 无弹层普通主树捕获丢失：正常帧边界 ack 通过");
}

/// 直接调用 `render_tree`（不先走 `after_frame`）也必须消费无弹层的 UI epoch。
#[test]
fn direct_render_tree_acks_main_pointer_capture_loss_without_popup() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "direct render capture loss");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.direct.loss",
        Size::new(W as f32, H as f32),
        probe.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.render_tree(&mut tree).expect("无弹层主窗口初始渲染");

    let press = Pos::new(24.0, 28.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("建立普通主树捕获");
    assert!(window.main_pointer_grabbed_for_test());

    probe.open.set(false);
    assert!(tree.native_popup_stack().is_none());
    assert!(tree.pointer_capture_loss_epoch().is_some());

    window
        .render_tree(&mut tree)
        .expect("直接 render_tree 消费无弹层捕获丢失");
    assert_eq!(probe.losses.get(), 1, "直接 render 必须回调一次");
    assert_eq!(tree.pointer_capture_loss_epoch(), None);
    assert_eq!(window.pending_pointer_capture_loss_for_test(), None);
    assert!(!window.main_pointer_grabbed_for_test());
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "直接 render 收尾后不得残留 grab"
    );

    window
        .render_tree(&mut tree)
        .expect("重复直接 render 必须幂等");
    assert_eq!(probe.losses.get(), 1);

    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let _ = window.poll(50);
    eprintln!("[x11] 无弹层普通主树捕获丢失：直接 render_tree ack 通过");
}

/// 外部连接占住指针时，主窗口按下只进入退避；外部释放后必须由帧边界恢复
/// GrabPointer。抬起只登记待释放，Ungrab+Sync 必须等下一次 `after_frame`。
#[test]
fn main_pointer_grab_recovers_on_frame_and_releases_after_sync() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "main pointer grab retry");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);
    let press_root = (origin.0 + 20, origin.1 + 20);

    assert_eq!(
        observer.grab_pointer(window.wid).expect("外部连接占用指针"),
        PointerGrabStatus::Success,
        "测试前提：外部连接必须先持有指针"
    );
    xtest_motion(&mut observer, xtest, root, press_root.0, press_root.1);
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        press_root.0,
        press_root.1,
    );

    window.inject_main_pointer_event_for_test(RawEvent::MouseDown {
        x: 20.0,
        y: 20.0,
        button: MouseButton::Left,
        mods: Default::default(),
    });
    assert!(
        !window.main_pointer_grabbed_for_test(),
        "外部 grab 未释放时主窗口不得误报已取得抓取"
    );

    let mut tree = UiTree::new(Box::new(CursorTestRoot { rect: Rect::ZERO }));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("抓取冲突下的普通帧");

    observer.ungrab_pointer().expect("外部连接释放指针");
    let errors = observer.sync().expect("同步外部 UngrabPointer");
    assert!(errors.is_empty(), "UngrabPointer 报错：{errors:?}");

    let mut recovered = false;
    for _ in 0..100 {
        frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[],
            std::time::Duration::from_millis(16),
        )
        .expect("抓取恢复帧");
        if window.main_pointer_grabbed_for_test() {
            recovered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        recovered,
        "外部释放后，按住状态下的帧边界必须重试并取得 GrabPointer"
    );

    // 物理 Up 由 XTest 产生，经已恢复的主 grab 回到主连接；事件阶段只能
    // 登记待释放，不能清本地 grabbed。
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        press_root.0,
        press_root.1,
    );
    let mut saw_up = false;
    for _ in 0..40 {
        let events = window.poll(50);
        if events
            .iter()
            .any(|event| matches!(event, RawEvent::MouseUp { .. }))
        {
            saw_up = true;
            break;
        }
    }
    assert!(saw_up, "主 grab 期间必须收到物理 MouseUp");
    assert!(
        window.main_pointer_grabbed_for_test(),
        "MouseUp 只能登记待释放，不得在事件阶段清本地 grabbed"
    );
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("帧边界释放主抓取");
    assert!(
        !window.main_pointer_grabbed_for_test(),
        "after_frame 的 Ungrab+Sync 成功后必须清本地 grabbed"
    );
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "主窗口 Up 收尾后指针抓取必须重新可用"
    );

    // 第二个场景：外部 grab 期间物理 Up 根本到不了本连接。冲突解除后
    // QueryPointer 必须发现按钮已松开，不能把残留按键位当成仍在拖动。
    assert_eq!(
        observer
            .grab_pointer(window.wid)
            .expect("外部连接再次占用指针"),
        PointerGrabStatus::Success,
        "测试前提：外部连接必须再次持有指针"
    );
    xtest_motion(&mut observer, xtest, root, press_root.0, press_root.1);
    xtest_button(
        &mut observer,
        xtest,
        root,
        true,
        1,
        press_root.0,
        press_root.1,
    );
    window.inject_main_pointer_event_for_test(RawEvent::MouseDown {
        x: 20.0,
        y: 20.0,
        button: MouseButton::Left,
        mods: Default::default(),
    });
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("外部 grab 下的失败帧");
    assert!(!window.main_pointer_grabbed_for_test());

    // Release 由外部 grab 的 owner 收走；主连接看不到这次 Up。
    xtest_button(
        &mut observer,
        xtest,
        root,
        false,
        1,
        press_root.0,
        press_root.1,
    );
    observer.ungrab_pointer().expect("外部连接第二次释放指针");
    let errors = observer.sync().expect("同步第二次 UngrabPointer");
    assert!(errors.is_empty(), "UngrabPointer 报错：{errors:?}");

    for _ in 0..100 {
        frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &[],
            std::time::Duration::from_millis(16),
        )
        .expect("丢失 Up 后的对账帧");
        assert!(
            !window.main_pointer_grabbed_for_test(),
            "服务器按钮已松开时不得恢复抓取"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "丢失 Up 对账后指针抓取必须保持可用"
    );
    eprintln!("[x11] 主窗口 grab：外部释放后帧重试 / Up 后检查释放 / 丢失 Up 对账通过");
}

/// 正常 `frame_step`（没有外部销毁/失焦事件）里，上层在捕获中变隐藏时
/// 必须由同一帧快照发布 `PopupPointerOwner::Lost`，并完成抓取与手势清理。
#[test]
fn frame_step_driven_lost_snapshot_releases_capture_and_gesture_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "frame step lost snapshot");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let base_probe = PointerProbe::default();
    let top_probe = PointerProbe::default();
    let main_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.lost",
        Size::new(W as f32, H as f32),
        main_probe.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "lost.base",
            Size::new(120.0, 80.0),
            base_probe.clone(),
        )),
        Rect::new(W as f32 - 10.0, 10.0, 10.0, 10.0),
    ));
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "lost.top",
            Size::new(120.0, 80.0),
            top_probe.clone(),
        )),
        Rect::new(W as f32 - 20.0, 10.0, 10.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建双层表面");
    let top_rect = tree.popup_rect("lost.top").expect("上层矩形");

    let press = Pos::new(top_rect.x + 10.0, top_rect.y + 12.0);
    // 捕获期间 UI 不更新 hover；先在按下前建立主窗口 hover，再由真实 XTest
    // 按下建立 top 捕获。Lost 清理时应能沿主树找到旧 hover 目标并派发 Leave。
    assert!(tree
        .dispatch(&UiEvent::MouseMove {
            pos: Pos::new(20.0, 20.0)
        })
        .is_handled());
    assert_eq!(tree.hovered(), Some("main.lost"));
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let _held = HeldXTestButton::press(
        &d,
        &mut observer,
        xtest,
        root,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("上层捕获帧");
    assert!(window.native_popup_pointer_grabbed_for_id_for_test("lost.top"));

    // 只把控件标成隐藏，不调用 tree.close_popup：下一次普通 frame_step
    // 必须从栈快照里发现捕获目标已不可见并产生 Lost。
    top_probe.open.set(false);
    let first_lost = tree.native_popup_stack().expect("pre-frame Lost snapshot");
    assert_eq!(first_lost.pointer_owner, PopupPointerOwner::Lost);
    let loss_epoch = tree
        .pointer_capture_loss_epoch()
        .expect("pre-frame Lost epoch");
    // debug / 宿主 / render 之前的额外查询不能提前消费 Lost；否则 after_frame
    // 只能看到 Main，平台 grab 会永久残留。
    assert_eq!(
        tree.native_popup_stack()
            .expect("repeated pre-frame snapshot")
            .pointer_owner,
        PopupPointerOwner::Lost
    );
    let debug = tree.debug_snapshot_json();
    assert_eq!(
        debug
            .get("nativeStack")
            .and_then(|stack| stack.get("pointerCaptureLossEpoch"))
            .and_then(|epoch| epoch.as_f64()),
        Some(loss_epoch as f64)
    );
    assert_eq!(top_probe.losses.get(), 0, "只读查询不得提前回调控件");
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("隐藏上层后的普通回落帧");
    assert_eq!(
        top_probe.losses.get(),
        1,
        "Lost 必须恰好通知一次 pointer_capture_lost"
    );
    assert_eq!(top_probe.ups.get(), 0, "Lost 不得伪造 MouseUp");
    // 旧 hover 是仍可见的主树目标，清理时必须真实收到一次 MouseLeave。
    assert!(tree.hovered().is_none(), "Lost 必须清空 hover 链");
    assert!(
        main_probe.leaves.get() >= 1,
        "Lost 必须给仍可见的旧 hover 目标派发 MouseLeave"
    );
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("lost.top"));
    assert!(!window.native_popup_pointer_grabbed_for_id_for_test("lost.base"));
    assert!(!window.main_pointer_grabbed_for_test());
    assert_eq!(window.pending_pointer_capture_loss_for_test(), None);
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "Lost 后不得残留任何 grab"
    );

    // 幂等：后续普通帧不得再次通知。
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("Lost 后稳定帧");
    assert_eq!(top_probe.losses.get(), 1);
    eprintln!("[x11] 普通 frame_step 驱动的 Lost 快照清理通过");
}

/// 外部 `UnmapWindow` 是真实生命周期事件：必须触发一次可幂等消费的 Lost，
/// 清理本地 grab/pointer_wanted，并选择整栈回退 Overlay，不能留下不可见表层。
#[test]
fn external_unmap_falls_back_whole_native_stack_and_clears_pointer_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "external unmap");
    drain_initial_window_events(&mut window);
    let root = observer.info().root;
    let origin = observer
        .translate_coordinates(window.wid, root, 0, 0)
        .expect("查询主窗口客户区原点");
    let xtest = xtest_opcode(&mut observer);

    let popup_probe = PointerProbe::default();
    let mut tree = UiTree::new(Box::new(PointerProbeWidget::new(
        "main.unmap",
        Size::new(W as f32, H as f32),
        PointerProbe::default(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert!(tree.open_popup(
        Box::new(PointerProbeWidget::new(
            "unmap.popup",
            Size::new(120.0, 80.0),
            popup_probe.clone(),
        )),
        Rect::new(W as f32 - 20.0, 10.0, 10.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    window.set_soft_factory(native_popup_soft_factory());
    window.render_tree(&mut tree).expect("创建原生弹层");
    let popup_wid = window.native_popup_wid_for_test().expect("原生弹层 XID");
    let rect = tree.popup_rect("unmap.popup").expect("弹层矩形");

    let press = Pos::new(rect.x + 10.0, rect.y + 12.0);
    xtest_motion(
        &mut observer,
        xtest,
        root,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let _held = HeldXTestButton::press(
        &d,
        &mut observer,
        xtest,
        root,
        1,
        origin.0 + press.x as i16,
        origin.1 + press.y as i16,
    );
    let down = poll_popup_mouse_event(&mut window, press, true);
    let mut host = TestHost;
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &down,
        std::time::Duration::ZERO,
    )
    .expect("建立弹层指针捕获");
    assert!(window.native_popup_pointer_grabbed_for_test());

    unmap_window(&mut observer, popup_wid);
    // UnmapNotify 由弹层自己的连接接收；poll 只做生命周期收口，不合成 MouseUp。
    let events = window.poll(200);
    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &events,
        std::time::Duration::ZERO,
    )
    .expect("Unmap 后整栈回退帧");

    assert_eq!(popup_probe.losses.get(), 1, "Unmap 必须恰好 Lost 一次");
    assert_eq!(popup_probe.ups.get(), 0, "Unmap 不得伪造 MouseUp");
    assert_eq!(
        window.native_popup_wid_for_test(),
        None,
        "外部 Unmap 必须整栈回退，不能保留不可见表层"
    );
    assert_eq!(tree.popup_hosting(), PopupHosting::InWindow);
    assert!(!window.native_popup_pointer_grabbed_for_test());
    assert!(!window.main_pointer_grabbed_for_test());
    assert_eq!(window.pending_pointer_capture_loss_for_test(), None);
    assert!(
        pointer_grab_is_available(&mut observer, window.wid),
        "Unmap 后不得残留 grab"
    );

    frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    )
    .expect("Unmap 后稳定帧");
    assert_eq!(popup_probe.losses.get(), 1, "重复帧不得再次 Lost");
    eprintln!("[x11] 外部 UnmapNotify 整栈回退与一次 Lost 通过");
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
        Box::new(ImeField {
            id: "menu.focus",
            desired: Size::new(120.0, 80.0),
            rect: Rect::ZERO,
        }),
        Rect::new(W as f32 - 40.0, H as f32 - 10.0, 20.0, 10.0),
    ));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    assert_eq!(
        tree.focus(),
        Some("menu.focus"),
        "可聚焦弹层应自动获得树焦点"
    );
    window.set_soft_factory(Box::new(|w, h, scale| {
        let mut soft = soft_for(w as u16, h as u16, 15.0);
        soft.set_dpi_scale(scale);
        Ok(soft)
    }));
    let popup_rect = tree.popup_rect("menu.focus").expect("焦点弹层矩形");
    assert!(tree
        .dispatch(&UiEvent::MouseDown {
            pos: Pos::new(popup_rect.x + 10.0, popup_rect.y + 10.0),
            button: MouseButton::Left,
            modifiers: y901_ui::Modifiers::default(),
        })
        .is_handled());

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
    assert!(
        window.native_popup_keyboard_wanted_for_test(),
        "抓取冲突不能让后端放弃树请求的键盘焦点"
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

fn drain_initial_window_events(window: &mut X11Window) {
    for _ in 0..20 {
        if window.poll(10).is_empty() {
            break;
        }
    }
}

fn assert_xid_gone(observer: &mut Connection, wid: u32, label: &str) {
    for _ in 0..20 {
        if observer.query_pointer(wid).is_err() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{label} 的 XID 0x{wid:X} 仍然有效");
}

fn wait_for_root_children(observer: &mut Connection, root: u32, expected: &[u32], label: &str) {
    let mut actual = Vec::new();
    for _ in 0..100 {
        actual = observer
            .query_tree(root)
            .expect("查询根窗口 children")
            .children;
        if actual == expected {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{label} 后 root children 未回基线：expected={expected:?}, actual={actual:?}");
}

fn close_test_tree(window: &X11Window) -> UiTree {
    let mut tree = UiTree::new(Box::new(CursorTestRoot { rect: Rect::ZERO }));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    tree
}

fn send_wm_delete(conn: &mut Connection, wid: u32) {
    let wm_protocols = intern_atom(conn, b"WM_PROTOCOLS");
    let wm_delete = intern_atom(conn, b"WM_DELETE_WINDOW");
    let event =
        y901_backend_x11::encode::client_message_event(wid, wm_protocols, [wm_delete, 0, 0, 0, 0]);
    conn.send(&encode_send_event(wid, 0, &event))
        .expect("发 WM_DELETE_WINDOW");
    conn.flush().expect("flush WM_DELETE_WINDOW");
    let errors = conn.sync().expect("sync WM_DELETE_WINDOW");
    assert!(errors.is_empty(), "WM_DELETE_WINDOW 报错：{errors:?}");
}

fn kill_client(conn: &mut Connection, resource: u32) {
    // XKillClient(opcode 113)：2 个 4 字节单位，payload 是目标客户端拥有的任一资源。
    let mut request = [0u8; 8];
    request[0] = 113;
    request[2..4].copy_from_slice(&2u16.to_le_bytes());
    request[4..8].copy_from_slice(&resource.to_le_bytes());
    conn.send(&request).expect("发 KillClient");
    conn.flush().expect("flush KillClient");
    let errors = conn.sync().expect("sync KillClient");
    assert!(errors.is_empty(), "KillClient 报错：{errors:?}");
}

/// 外部 DestroyWindow 是不可否决终止：旧 `EventSource::poll` 不得返回 Close，
/// runtime 也不得询问 Host 是否允许关闭。
#[test]
fn external_destroy_forces_close_without_asking_host() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "external destroy");
    drain_initial_window_events(&mut window);

    let mut tree = close_test_tree(&window);
    let mut host = CloseCountingHost::default();

    observer
        .send(&encode_destroy_window(window.wid))
        .expect("发外部 DestroyWindow");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "DestroyWindow 报错：{errors:?}");

    let mut saw_forced = false;
    for _ in 0..20 {
        let events = window.poll(100);
        assert!(
            !events.iter().any(|event| matches!(event, RawEvent::Close)),
            "外部 Destroy 不得伪装成普通 Close：{events:?}"
        );
        let stats = frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &events,
            std::time::Duration::from_millis(16),
        )
        .expect("forced close 帧不应渲染失败");
        assert_eq!(
            host.requests, 0,
            "外部 Destroy 后不得调用 Host::on_close_request"
        );
        if stats.forced_close {
            saw_forced = true;
            break;
        }
    }
    assert!(saw_forced, "外部 Destroy 必须产生 FrameStats::forced_close");
    eprintln!("[x11] 外部 Destroy → forced close，Host 关闭询问次数 = 0");
}

/// `take_forced_close` 是一次性读：首次 true，取走后必须恢复 false。
#[test]
fn forced_close_flag_is_taken_exactly_once() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "forced close once");
    drain_initial_window_events(&mut window);

    observer
        .send(&encode_destroy_window(window.wid))
        .expect("发外部 DestroyWindow");
    observer.flush().expect("flush DestroyWindow");
    let errors = observer.sync().expect("sync DestroyWindow");
    assert!(errors.is_empty(), "DestroyWindow 报错：{errors:?}");

    let mut forced = false;
    for _ in 0..20 {
        let events = window.poll(100);
        assert!(
            !events.iter().any(|event| matches!(event, RawEvent::Close)),
            "EventSource::poll 兼容路径不得把 Destroy 伪装成 Close：{events:?}"
        );
        if window.take_forced_close() {
            forced = true;
            break;
        }
    }
    assert!(forced, "外部 Destroy 后 take_forced_close 首次必须为 true");
    assert!(
        !window.take_forced_close(),
        "take_forced_close 取走一次后必须清标记"
    );
    let error = window
        .apply_window_attributes(WindowAttributes::new().with_min_size(400, 300))
        .expect_err("取走 forced_close 通知后，终止态仍必须拒绝属性更新");
    assert!(
        error.contains("已终止"),
        "必须返回稳定的终止态错误，而不是再次向死窗口发请求：{error}"
    );
    assert!(
        window.poll(0).is_empty(),
        "终止态下 EventSource::poll 不得再次读取连接"
    );
    assert!(
        window
            .wait_events(0)
            .expect("终止态 wait_events 仍返回 Some（已结束，不是超时）")
            .is_empty(),
        "终止态下 wait_events 不得产生新事件"
    );
    let mut tree = close_test_tree(&window);
    let error = window
        .render(&mut tree)
        .expect_err("终止态下不得再尝试渲染/上屏");
    assert!(
        error.contains("已终止"),
        "渲染入口必须返回稳定的终止态错误：{error}"
    );
    eprintln!("[x11] take_forced_close 首次 true、再次 false");
}

/// WM_DELETE_WINDOW 仍是可否决请求：先拒绝、再批准，不设置 forced close。
#[test]
fn wm_delete_window_remains_cancellable() {
    let (_g, mut observer) = connect();
    let root = observer.info().root;
    let children_before = observer
        .query_tree(root)
        .expect("记录 root children 基线")
        .children;
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "wm delete cancellable");
    let window_xid = window.wid;
    drain_initial_window_events(&mut window);

    let mut tree = close_test_tree(&window);
    let mut host = CloseCountingHost {
        requests: 0,
        approve: false,
    };

    send_wm_delete(&mut observer, window.wid);
    let mut got_close = false;
    for _ in 0..20 {
        let events = window.poll(100);
        if events.iter().any(|event| matches!(event, RawEvent::Close)) {
            got_close = true;
            break;
        }
    }
    assert!(got_close, "WM_DELETE_WINDOW 必须产生普通 RawEvent::Close");
    assert!(
        !window.take_forced_close(),
        "普通关闭请求不得置 forced close"
    );

    let rejected = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[RawEvent::Close],
        std::time::Duration::from_millis(16),
    )
    .expect("否决关闭的帧不应失败");
    assert!(rejected.close_requested);
    assert!(!rejected.close_approved);
    assert!(!rejected.forced_close);
    assert_eq!(host.requests, 1, "Host 应被询问一次");

    host.approve = true;
    send_wm_delete(&mut observer, window.wid);
    let mut got_close_again = false;
    for _ in 0..20 {
        let events = window.poll(100);
        if events.iter().any(|event| matches!(event, RawEvent::Close)) {
            got_close_again = true;
            break;
        }
    }
    assert!(got_close_again, "第二次 WM_DELETE_WINDOW 仍应产生 Close");

    let approved = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[RawEvent::Close],
        std::time::Duration::from_millis(16),
    )
    .expect("批准关闭的帧不应失败");
    assert!(approved.close_requested);
    assert!(approved.close_approved);
    assert!(!approved.forced_close);
    assert_eq!(host.requests, 2, "第二次关闭请求也应询问 Host");

    // 真实 runtime 批准后会退出循环并 drop/join 窗口；这里用 drop 等价收口，
    // 验证批准不是“只返回 true”，主窗口资源确实离开 X server。
    drop(window);
    assert_xid_gone(&mut observer, window_xid, "WM_DELETE_WINDOW 批准后的主窗口");
    wait_for_root_children(
        &mut observer,
        root,
        &children_before,
        "WM_DELETE_WINDOW 批准关闭",
    );
    assert!(
        pointer_grab_is_available(&mut observer, root),
        "批准关闭并回收窗口后指针抓取必须可用"
    );
    eprintln!("[x11] WM_DELETE_WINDOW：先否决后批准；关闭后 XID / root children / grab 均清理");
}

/// 目标客户端被 KillClient 后，socket 不可恢复；必须走 forced close 而非普通 Close。
#[test]
fn unrecoverable_connection_error_forces_close() {
    let (_g, mut observer) = connect();
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = create_window_retry(&d, W, H, "killed client");
    drain_initial_window_events(&mut window);

    let mut tree = close_test_tree(&window);
    let mut host = CloseCountingHost::default();
    kill_client(&mut observer, window.wid);

    let mut saw_forced = false;
    for _ in 0..40 {
        let events = window
            .wait_events(100)
            .expect("连接断开会走 forced_close，wait_events 不得返回 None");
        assert!(
            !events.iter().any(|event| matches!(event, RawEvent::Close)),
            "连接断开不得伪装成普通 Close：{events:?}"
        );
        let stats = frame_step(
            &mut window,
            &mut tree,
            &mut host,
            &events,
            std::time::Duration::from_millis(16),
        )
        .expect("forced close 帧不应渲染失败");
        assert_eq!(
            host.requests, 0,
            "连接断开后不得调用 Host::on_close_request"
        );
        if stats.forced_close {
            saw_forced = true;
            break;
        }
    }
    assert!(
        saw_forced,
        "KillClient 断线必须产生 FrameStats::forced_close"
    );
    assert!(
        !window.take_forced_close(),
        "frame_step 已消费 forced close，标记不得残留"
    );
    eprintln!("[x11] KillClient 断线 → forced close，未产生 RawEvent::Close");
}
