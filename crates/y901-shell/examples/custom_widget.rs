//! Minimal custom widget example.
//!
//! Run from the repository root:
//! `cargo run -p y901-shell --example custom_widget`

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Command, Constraints, Edges, Flex, FlexItem, Pos, Rect, RenderCtx, Role, Semantics,
    Size, TextMetrics, TextStyle, UiTree, Widget,
};
use y901_widgets::TextLabel;

struct DemoHost;

impl Host for DemoHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

struct StatusCard {
    id: String,
    label: String,
    accent: Color,
    rect: Rect,
}

impl StatusCard {
    fn new(id: impl Into<String>, label: impl Into<String>, accent: Color) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            accent,
            rect: Rect::ZERO,
        }
    }
}

impl Widget for StatusCard {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn flex(&self) -> FlexItem {
        FlexItem::height(72.0)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        let style = TextStyle::fg(Color::WHITE).size(18.0);
        let text = metrics.measure_text(&self.label, &style);
        constraints.constrain(Size::new(text.w + 32.0, 72.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let style = TextStyle::fg(Color::WHITE).size(18.0);
        ctx.fill_round_rect(self.rect, self.accent, 14.0);
        let text = ctx.measure_text(&self.label, &style);
        let x = self.rect.x + (self.rect.w - text.w) * 0.5;
        let y = self.rect.y + (self.rect.h - ctx.line_height(&style)) * 0.5;
        let _ = ctx.draw_text(Pos::new(x, y), &self.label, &style);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true).label(self.label.clone())
    }
}

fn build() -> UiTree {
    let root = Flex::column("root")
        .background(Color::from_rgb8(12, 12, 16))
        .padding(Edges::all(24.0))
        .gap(12.0)
        .push(Box::new(TextLabel::new(
            "title",
            "A custom Widget owns measure, arrange and render.",
        )))
        .push(Box::new(StatusCard::new(
            "status-card",
            "Hello from a custom Widget",
            Color::from_rgb8(43, 94, 170),
        )));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(DemoHost),
        Box::new(build),
        Options::new("Y901 · custom widget", 620, 220),
    )
}
