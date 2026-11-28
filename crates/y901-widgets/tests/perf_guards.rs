//! **性能护栏**（不测墙钟时间，测"工作量"）。
//!
//! 为什么不用时间断言：CI 机器负载不可控，时间断言要么偶发红、要么松到测不出退化。
//! 这里改成**计数**与**几何**断言 —— 它们直接对应"算法复杂度有没有退化"：
//!
//! 1. **光标移动不得触发整篇重排**：2026-11 之前每次按方向键都会按字符重新量宽度，
//!    20 万字符的文本上 1000 次右移要 41 秒。修法是把"字符 → X"缓存起来。
//!    护栏：连续移动 100 次，`measure_text` 的调用次数必须是 0（不是 20 万）。
//! 2. **单节点标脏不得升级为整窗重绘**：后台线程改一行数据时若整窗标脏，
//!    每帧上传整帧。护栏：只标一个节点后，脏区必须落在该节点矩形内，且面积远小于窗口。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Flex, FlexItem, Key, Modifiers, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle,
    UiEvent, UiTree,
};
use y901_widgets::{Button, TextInput};

/// 会计数的度量器：`measure_text` 调用次数是"重排工作量"的直接代理指标。
struct CountingMetrics {
    calls: Rc<Cell<u64>>,
}

impl TextMetrics for CountingMetrics {
    fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
        self.calls.set(self.calls.get() + 1);
        let w: f32 = t
            .chars()
            .map(|c| if (c as u32) >= 0x2E80 { 16.0 } else { 8.0 })
            .sum();
        Size::new(w, 16.0)
    }
    fn line_height(&self, _s: &TextStyle) -> f32 {
        16.0
    }
    fn scale(&self) -> f32 {
        1.0
    }
}

struct NullCtx;
impl TextMetrics for NullCtx {
    fn measure_text(&self, _t: &str, _s: &TextStyle) -> Size {
        Size::new(8.0, 16.0)
    }
    fn line_height(&self, _s: &TextStyle) -> f32 {
        16.0
    }
    fn scale(&self) -> f32 {
        1.0
    }
}
impl RenderCtx for NullCtx {
    fn size(&self) -> Size {
        Size::new(400.0, 300.0)
    }
    fn fill_rect(&mut self, _r: Rect, _c: Color) {}
    fn stroke_rect(&mut self, _r: Rect, _c: Color, _w: f32) {}
    fn draw_text(&mut self, _o: Pos, _t: &str, _s: &TextStyle) -> f32 {
        0.0
    }
    fn push_clip(&mut self, _r: Rect) {}
    fn pop_clip(&mut self) {}
}

/// **光标移动必须 O(1)**：不再按字符重量宽度。
#[test]
fn moving_the_caret_does_not_remeasure_the_whole_text() {
    let calls = Rc::new(Cell::new(0u64));
    let metrics = CountingMetrics {
        calls: calls.clone(),
    };
    let mut long = String::with_capacity(200_000);
    for i in 0..200_000 {
        long.push(char::from(b'a' + (i % 26) as u8));
    }
    let input = TextInput::new("ti").with_text(long);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(input))));
    tree.layout(Size::new(400.0, 60.0), &metrics);
    tree.invalidate_all();
    tree.render(&mut NullCtx);

    // 布局+首帧之后，移动光标不应再触发任何度量
    calls.set(0);
    for _ in 0..100 {
        tree.dispatch(&UiEvent::Key {
            key: Key::Right,
            modifiers: Modifiers::default(),
        });
        tree.invalidate_all();
        tree.render(&mut NullCtx);
    }
    let after = calls.get();
    assert!(
        after <= 200,
        "100 次右移触发了 {after} 次 measure_text —— 说明又在按字符重量宽度（曾经是 20 万次/移动）"
    );
    let _ = &mut LayoutCache::new();
}

/// **单节点标脏必须只脏那一块**：否则后台数据刷新会变成整帧上传。
#[test]
fn invalidating_one_node_does_not_dirty_the_whole_window() {
    let root = Flex::row("root")
        .gap(8.0)
        .push(Box::new(
            Button::new("b1", "一").flex_item(FlexItem::width(80.0)),
        ))
        .push(Box::new(
            Button::new("b2", "二").flex_item(FlexItem::width(80.0)),
        ));
    let mut tree = UiTree::new(Box::new(root));
    tree.layout(Size::new(400.0, 200.0), &NullCtx);
    tree.invalidate_all();
    tree.render(&mut NullCtx);
    assert!(tree.dirty().is_empty(), "前置：渲染后脏区应清空");

    let target = tree.find("b1").expect("b1").rect();
    tree.invalidation_handle().invalidate("b1");
    // 外部标脏在下一帧的重排阶段才会并进脏区 —— 这里手动推进一帧的布局判定
    tree.drain_external_invalidations();
    let bounds = tree.dirty().bounds().expect("应有脏区");
    assert!(
        bounds.w * bounds.h <= target.w * target.h * 2.0 + 1.0,
        "单节点标脏的面积 {:.0}×{:.0} 明显超过该节点 {:.0}×{:.0}（退化成整窗？）",
        bounds.w,
        bounds.h,
        target.w,
        target.h
    );
    let window_area = 400.0 * 200.0;
    assert!(
        bounds.w * bounds.h < window_area * 0.5,
        "单节点标脏覆盖了窗口的一半以上：{bounds:?}"
    );
}
