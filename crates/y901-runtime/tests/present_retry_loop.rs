//! 验证 `RenderOutcome::RetryScheduled` 是**事件循环继续**，而不是错误退出。

use std::collections::VecDeque;

use y901_runtime::runtime::run_loop;
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{Host, RawEvent};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Command, Constraints, Rect, Semantics, Size, TextMetrics, TextStyle, UiTree, Widget,
};

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Leaf {
    rect: Rect,
}

impl Widget for Leaf {
    fn id(&self) -> &str {
        "root"
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(100.0, 50.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct QuietHost;

impl Host for QuietHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _command: Command) -> bool {
        false
    }
}

struct RetryWindow {
    batches: VecDeque<Vec<RawEvent>>,
    render_calls: u32,
    wait_calls: u32,
    scheduled_after: Option<std::time::Duration>,
    presented_after_retry: bool,
}

impl WindowBackend for RetryWindow {
    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        self.wait_calls = self.wait_calls.saturating_add(1);
        if self.render_calls >= 2 && wait_ms > 0 {
            self.batches.pop_front()
        } else {
            Some(self.batches.pop_front().unwrap_or_default())
        }
    }

    fn viewport(&self) -> (u32, u32) {
        (100, 50)
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(Size::new(100.0, 50.0), &Mono);
    }

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        self.render_calls = self.render_calls.saturating_add(1);
        match self.render_calls {
            1 => {
                tree.invalidate_all();
                let after = std::time::Duration::from_millis(7);
                self.scheduled_after = Some(after);
                Ok(RenderOutcome::RetryScheduled { after })
            }
            2 => {
                tree.render(&mut NullCtx);
                self.presented_after_retry = true;
                Ok(RenderOutcome::Presented)
            }
            _ => Ok(RenderOutcome::Skipped),
        }
    }
}

struct NullCtx;

impl TextMetrics for NullCtx {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        Mono.measure_text(text, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        Mono.line_height(style)
    }

    fn scale(&self) -> f32 {
        Mono.scale()
    }
}

impl y901_ui::RenderCtx for NullCtx {
    fn size(&self) -> Size {
        Size::new(100.0, 50.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: y901_ui::Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: y901_ui::Color, _width: f32) {}

    fn draw_text(&mut self, _origin: y901_ui::Pos, _text: &str, _style: &TextStyle) -> f32 {
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

#[test]
fn run_loop_continues_after_scheduled_present_retry() {
    let mut tree = UiTree::new(Box::new(Leaf { rect: Rect::ZERO }));
    tree.layout(Size::new(100.0, 50.0), &Mono);
    tree.invalidate_all();
    let mut window = RetryWindow {
        batches: VecDeque::from([Vec::new(), Vec::new(), vec![RawEvent::Close]]),
        render_calls: 0,
        wait_calls: 0,
        scheduled_after: None,
        presented_after_retry: false,
    };
    let mut host = QuietHost;

    run_loop(&mut window, &mut tree, &mut host)
        .expect("RetryScheduled 不得被 runtime 当作致命错误");

    assert_eq!(
        window.scheduled_after,
        Some(std::time::Duration::from_millis(7)),
        "首帧必须返回明确退避时间"
    );
    assert_eq!(window.render_calls, 3, "失败后必须进入下一帧并成功重试");
    assert!(
        window.presented_after_retry,
        "第二次 render 必须真正返回 Presented"
    );
    assert_eq!(window.wait_calls, 3, "关闭请求之后必须停止循环");
}
