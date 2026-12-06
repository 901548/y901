//! 终端渲染的零分配回归。
//!
//! 这里有两层防线：
//!
//! 1. **真实计数**：线程局部的 `GlobalAlloc` 计数器直接测量测试线程在
//!    `draw_char` 与 `TerminalWidget::render` 热路径上的堆分配次数。
//!    计数器用 `const` 初始化且只统计当前线程，默认并行测试时不会把别的
//!    用例的分配算进来。
//! 2. **结构断言**：即使某次运行恰好没有触发分配，源码也必须禁止在逐格
//!    渲染路径里出现 `to_string()`，并要求逐格绘制继续走 `draw_char`。
//!
//! 两层缺一不可：运行时计数能抓住真正的分配，结构检查则防止实现被改回
//! "每格构造一个 String" 而不被非分配路径偶然掩盖。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// 线程局部计数器：libtest 的每个用例跑在自己的线程上。`const` 初始化不分配，
// `try_with` 兼容 TLS 销毁期，避免 GlobalAlloc 重入。
thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.alloc_zeroed(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn take_allocs() -> usize {
    ALLOCS.with(|c| c.replace(0))
}

use y901_extras::TerminalWidget;
use y901_ui::{Color, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle, Widget};

const COLS: usize = 80;
const ROWS: usize = 24;
const CELL_COUNT: usize = COLS * ROWS;
const CELL_W: f32 = 8.0;
const CELL_H: f32 = 16.0;
const VIEW_W: f32 = COLS as f32 * CELL_W;
const VIEW_H: f32 = ROWS as f32 * CELL_H;

/// 只记账、不分配任何堆内存的渲染上下文。
///
/// `draw_char` 使用 `RenderCtx` 的默认实现：栈上 `[u8; 4]` 编码 UTF-8 后
/// 调用这里的 `draw_text`，因此测到的是真正逐格路径。
struct ZeroAllocCtx {
    size: Size,
    draws: usize,
    fills: usize,
    clip_depth: usize,
}

impl ZeroAllocCtx {
    const fn new(size: Size) -> Self {
        Self {
            size,
            draws: 0,
            fills: 0,
            clip_depth: 0,
        }
    }

    fn reset_counters(&mut self) {
        self.draws = 0;
        self.fills = 0;
        self.clip_depth = 0;
    }
}

impl TextMetrics for ZeroAllocCtx {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * CELL_W, CELL_H)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        CELL_H
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for ZeroAllocCtx {
    fn size(&self) -> Size {
        self.size
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {
        self.fills += 1;
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.draws += 1;
        self.measure_text(text, style).w
    }

    fn push_clip(&mut self, _rect: Rect) {
        self.clip_depth += 1;
    }

    fn pop_clip(&mut self) {
        self.clip_depth = self.clip_depth.saturating_sub(1);
    }
}

#[test]
fn draw_char_is_zero_alloc() {
    let glyphs = ['A', '中', '🙂'];
    let mut chars = Vec::with_capacity(CELL_COUNT);
    for i in 0..CELL_COUNT {
        chars.push(glyphs[i % glyphs.len()]);
    }
    assert_eq!(chars.len(), 1920);
    let ascii = chars.iter().filter(|ch| ch.is_ascii()).count();
    let cjk = chars.iter().filter(|ch| **ch == '中').count();
    let emoji = chars.iter().filter(|ch| **ch == '🙂').count();

    let mut ctx = ZeroAllocCtx::new(Size::new(VIEW_W, VIEW_H));
    let style = TextStyle::fg(Color::WHITE);
    let _ = take_allocs();

    for (i, &ch) in chars.iter().enumerate() {
        let col = i % COLS;
        let row = i / COLS;
        ctx.draw_char(
            Pos::new(col as f32 * CELL_W, row as f32 * CELL_H),
            ch,
            &style,
        );
    }
    let alloc_count = take_allocs();

    eprintln!(
        "{{\"case\":\"draw_char_80x24\",\"width\":{COLS},\"height\":{ROWS},\"draws\":{},\"alloc_count\":{alloc_count},\"ascii\":{ascii},\"cjk\":{cjk},\"emoji\":{emoji}}}",
        ctx.draws
    );
    assert_eq!(ctx.draws, CELL_COUNT, "每个预构造字符都应走到 draw_text");
    assert_eq!(
        alloc_count, 0,
        "默认 draw_char 必须零堆分配，实测 {alloc_count} 次"
    );
}

#[test]
fn terminal_frame_is_zero_alloc() {
    let mut term = TerminalWidget::new("terminal", COLS as u16, ROWS as u16).read_only();

    // 先在测量窗口外完成 VT 解析与全部 String 构造。
    const LINE: &str = "ASCII abc 中文🙂 unicode 🚀 0123456789 | ";
    let mut vt = String::with_capacity(LINE.len() * ROWS * 2);
    for _ in 0..ROWS {
        vt.push_str(LINE);
        vt.push_str(LINE);
        vt.push_str("\r\n");
    }
    term.feed_vt_for_test(vt.as_bytes());
    term.set_layout_for_test(
        Rect::new(0.0, 0.0, VIEW_W, VIEW_H),
        Size::new(CELL_W, CELL_H),
    );

    let mut ctx = ZeroAllocCtx::new(Size::new(VIEW_W, VIEW_H));

    // 预热一次，随后清空计数；第二帧才是被测帧。
    term.render(&mut ctx);
    ctx.reset_counters();
    let _ = take_allocs();

    term.render(&mut ctx);
    let alloc_count = take_allocs();

    eprintln!(
        "{{\"case\":\"terminal_frame_80x24\",\"width\":{COLS},\"height\":{ROWS},\"draws\":{},\"fills\":{},\"clip_depth\":{},\"alloc_count\":{alloc_count}}}",
        ctx.draws, ctx.fills, ctx.clip_depth
    );
    assert!(ctx.draws > 0, "测试终端应至少绘制一个非空格字符");
    assert_eq!(ctx.clip_depth, 0, "render 必须把 push_clip/pop_clip 配平");
    assert_eq!(
        alloc_count, 0,
        "TerminalWidget 渲染热路径必须零堆分配，实测 {alloc_count} 次"
    );
}

#[test]
fn terminal_render_has_no_to_string() {
    let src = include_str!("../src/terminal.rs");

    // 切出 render 方法体：从 "fn render(" 到下一个顶层方法（4 空格缩进 + "fn "）
    let start = src.find("fn render(").expect("terminal::render 存在");
    let rest = &src[start..];
    let end = rest[1..]
        .find("\n    fn ")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let body = &rest[..end];

    assert!(
        !body.contains("to_string()"),
        "渲染路径不得逐字符分配，body:\n{body}"
    );
    assert!(
        body.contains("draw_char"),
        "每格单字符必须走 draw_char（零堆分配），body:\n{body}"
    );
}
