//! dispatch 路径的分配计数基准（审查 #18 的 tree.rs 候选）。
//!
//! **并行安全**：计数器是线程局部的，`--include-ignored` 并行跑时别的用例
//! 的分配不会记到本用例头上；任意 `--test-threads` 都可复现。
//!
//! 跑法：
//! ```text
//! cargo test -p y901-ui --release --test perf_dispatch_alloc -- --ignored --nocapture
//! ```
//!
//! 回答一个问题：**一次事件派发（dispatch）分配多少次？** 其中多少来自
//! `focus.clone()` / `id.to_string()` / `path.clone()` 这三类。
//!
//! 为什么用计数分配器而不是 profiler：本轮只需要"每帧 N 次"这个量级数字，
//! 计数分配器没有采样误差、可复现，且不需要符号化堆栈。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// 线程局部计数器：每个 libtest 用例跑在自己的线程上，测量窗口只统计当前
// 线程的分配，避免并行时把别的用例或测试框架的分配算进来。
// `const` 初始化不分配（避免 GlobalAlloc 重入）；`try_with` 兼容 TLS 销毁期。
thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.alloc(layout)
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

use y901_ui::{
    Constraints, EventCtx, EventResult, Flex, Key, Modifiers, Rect, RenderCtx, Semantics, Size,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
        Size::new(t.chars().count() as f32 * 8.0, 16.0)
    }
    fn line_height(&self, _s: &TextStyle) -> f32 {
        16.0
    }
    fn scale(&self) -> f32 {
        1.0
    }
}

struct Leaf {
    id: String,
    rect: Rect,
}

impl Widget for Leaf {
    fn id(&self) -> &str {
        &self.id
    }
    fn focusable(&self) -> bool {
        true
    }
    fn measure(
        &mut self,
        _m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        c.constrain(Size::new(40.0, 20.0))
    }
    fn arrange(
        &mut self,
        r: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = r;
    }
    fn rect(&self) -> Rect {
        self.rect
    }
    fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
        EventResult::Handled
    }
    fn render(&mut self, _c: &mut dyn RenderCtx) {}
    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn flat(n: usize) -> Box<dyn Widget> {
    let mut col = Flex::column("root");
    for i in 0..n {
        col = col.push(Box::new(Leaf {
            id: format!("f{i}"),
            rect: Rect::ZERO,
        }));
    }
    Box::new(col)
}

/// 一次 `dispatch` 的分配次数（100 节点树，键盘事件，取 1000 次平均）。
#[test]
#[ignore = "基准：--ignored --nocapture"]
fn dispatch_allocs_per_event() {
    let mut tree = UiTree::new(flat(100));
    tree.layout(Size::new(400.0, 400.0), &Mono);

    // 预热：首次 dispatch 会建立 focus/索引等一次性状态
    let ev = UiEvent::Key {
        key: Key::Char('a'),
        modifiers: Modifiers::default(),
    };
    for _ in 0..10 {
        let _ = tree.dispatch(&ev);
    }

    let _ = take_allocs();
    const N: usize = 1000;
    for _ in 0..N {
        let _ = tree.dispatch(&ev);
    }
    let total = take_allocs();
    eprintln!(
        "[dispatch] 100 节点树，键盘事件：每帧 {:.2} 次分配（{N} 次共 {total} 次）",
        total as f64 / N as f64
    );
    // 键盘 dispatch 已优化到接近零分配：不能再用 `total > 0` 证明计数器接通
    // （0 是期望值，不是故障）。这里钉住"平均每事件少于 1 次"的回归上限。
    assert!(
        total < N,
        "键盘 dispatch 分配次数应保持低水位，实测 {total} 次 / {N} 事件"
    );
}

#[test]
fn disabled_debug_trace_does_not_allocate_on_dispatch() {
    let mut tree = UiTree::new(flat(100));
    tree.layout(Size::new(400.0, 400.0), &Mono);
    let ev = UiEvent::MouseMove {
        pos: y901_ui::Pos::new(395.0, 395.0),
    };
    for _ in 0..20 {
        let _ = tree.dispatch(&ev);
    }
    assert!(!tree.debug_trace_enabled());

    let _ = take_allocs();
    const N: usize = 1000;
    for _ in 0..N {
        let _ = tree.dispatch(&ev);
    }
    let total = take_allocs();
    assert_eq!(
        total, 0,
        "关闭 debug trace 时 dispatch 热路径必须零分配，实测 {total} 次 / {N} 事件"
    );

    let trace_before = tree.debug_trace_json();
    let _ = tree.dispatch(&ev);
    assert_eq!(
        trace_before,
        tree.debug_trace_json(),
        "关闭状态下 dispatch 不得增长 trace"
    );
}

/// 一次鼠标移动的分配次数（悬停目标变化会走 `focus`/`path` 相关路径）。
#[test]
#[ignore = "基准：--ignored --nocapture"]
fn hover_allocs_per_event() {
    let mut tree = UiTree::new(flat(100));
    tree.layout(Size::new(400.0, 400.0), &Mono);

    let ev = UiEvent::MouseMove {
        pos: y901_ui::Pos::new(20.0, 20.0),
    };
    for _ in 0..10 {
        let _ = tree.dispatch(&ev);
    }
    let _ = take_allocs();
    const N: usize = 1000;
    for _ in 0..N {
        let _ = tree.dispatch(&ev);
    }
    let total = take_allocs();
    eprintln!(
        "[dispatch] 100 节点树，同位置 MouseMove：每帧 {:.2} 次分配",
        total as f64 / N as f64
    );
    assert!(
        total < N,
        "同位置 MouseMove 已优化为零分配，实测 {total} 次 / {N} 事件"
    );
}

/// 分诊：同一只标在**空白处**移动（命中无控件、目标不变）时的分配。
///
/// 与 `hover_allocs_per_event`（命中控件）相减，就能把"命中/目标切换"
/// 相关的分配（`focus.clone()` 与 `ctx.target = id.to_string()`）单独分离出来。
#[test]
#[ignore = "基准：--ignored --nocapture"]
fn hover_blank_area_allocs_per_event() {
    let mut tree = UiTree::new(flat(100));
    tree.layout(Size::new(400.0, 400.0), &Mono);

    let ev = UiEvent::MouseMove {
        pos: y901_ui::Pos::new(395.0, 395.0),
    };
    for _ in 0..10 {
        let _ = tree.dispatch(&ev);
    }
    let _ = take_allocs();
    const N: usize = 1000;
    for _ in 0..N {
        let _ = tree.dispatch(&ev);
    }
    let total = take_allocs();
    eprintln!(
        "[dispatch] 100 节点树，空白处 MouseMove：每帧 {:.2} 次分配",
        total as f64 / N as f64
    );
    assert!(
        total < N,
        "空白处 MouseMove 已优化为零分配，实测 {total} 次 / {N} 事件"
    );
}

/// 有焦点时同一位置的 MouseMove：焦点快照仍会在每个 `EventCtx` 里克隆。
#[test]
#[ignore = "基准：--ignored --nocapture"]
fn hover_with_focus_allocs_per_event() {
    let mut tree = UiTree::new(flat(100));
    tree.layout(Size::new(400.0, 400.0), &Mono);
    assert!(tree.set_focus(Some("f50".to_string())).is_ok());

    let ev = UiEvent::MouseMove {
        pos: y901_ui::Pos::new(20.0, 20.0),
    };
    for _ in 0..10 {
        let _ = tree.dispatch(&ev);
    }
    let _ = take_allocs();
    const N: usize = 1000;
    for _ in 0..N {
        let _ = tree.dispatch(&ev);
    }
    let total = take_allocs();
    eprintln!(
        "[dispatch] 100 节点树，有焦点 MouseMove：每帧 {:.2} 次分配",
        total as f64 / N as f64
    );
    assert!(
        total < N,
        "有焦点 MouseMove 也应保持每事件少于 1 次分配，实测 {total} 次 / {N} 事件"
    );
}
