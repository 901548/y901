//! Skeleton：骨架屏占位（文本条 / 圆形 / 矩形）。
//!
//! 用途：数据到达前的"形状预告"，比空白或 Spinner 更少引起布局跳动。
//!
//! 脉冲动画：由 `UiEvent::Tick` 驱动，alpha 在 0.35↔0.55 之间**连续插值**（三角波）。
//!
//! 为什么不用 `ctx.start_animation`：`Animate` 是**一次性 from→to**（没有 loop/repeat 字段），
//! 无法表达"无限呼吸"；每帧检测完成再重新 arm 与自驱动等价。
//! 待框架加上 `Animate::repeat(..)` 后再迁移。

use y901_ui::widget::{Dimension, FlexItem};
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Rect, RenderCtx, Role, Semantics, Size, TextMetrics,
    UiEvent, Widget,
};

/// 一个占位形状。
#[derive(Clone, Copy, Debug)]
pub enum SkeletonShape {
    /// 文字条占位。
    Text {
        /// 宽度策略（固定 / 填满）。
        width: Dimension,
        /// 高度。
        height: f32,
    },
    /// 圆形占位（头像）。
    Circle {
        /// 直径。
        size: f32,
    },
    /// 矩形：宽度策略 + 高度 + 圆角。
    Rect {
        /// 宽度策略。
        width: Dimension,
        /// 高度。
        height: f32,
        /// 圆角半径。
        radius: f32,
    },
}

impl SkeletonShape {
    /// 高度。
    fn height(self) -> f32 {
        match self {
            SkeletonShape::Text { height, .. } => height,
            SkeletonShape::Circle { size } => size,
            SkeletonShape::Rect { height, .. } => height,
        }
    }
}

/// 骨架屏。
pub struct Skeleton {
    id: String,
    shapes: Vec<SkeletonShape>,
    gap: f32,
    rect: Rect,
    item: FlexItem,
    /// DPI 缩放（`measure` 唯一写入）。
    scale: f32,
    pulse: bool,
    /// 呼吸相位（0..=1 的三角波），每次 Tick 推进一步。
    phase: f32,
}

impl Skeleton {
    /// 创建空骨架。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            shapes: Vec::new(),
            gap: 8.0,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            scale: 1.0,
            pulse: true,
            phase: 0.0,
        }
    }

    /// 追加一条文字占位。
    pub fn text(mut self, width: Dimension, height: f32) -> Self {
        self.shapes.push(SkeletonShape::Text { width, height });
        self
    }

    /// 追加一个圆形占位（头像）。
    pub fn circle(mut self, size: f32) -> Self {
        self.shapes.push(SkeletonShape::Circle { size });
        self
    }

    /// 追加一个矩形占位。
    pub fn rect(mut self, width: Dimension, height: f32, radius: f32) -> Self {
        self.shapes.push(SkeletonShape::Rect {
            width,
            height,
            radius,
        });
        self
    }

    /// 形状间距。
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap.max(0.0);
        self
    }

    /// 关闭脉冲动画（静态）。
    pub fn static_placeholder(mut self) -> Self {
        self.pulse = false;
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 总高度。
    fn content_height(&self, scale: f32) -> f32 {
        let n = self.shapes.len();
        if n == 0 {
            return 0.0;
        }
        let sum: f32 = self.shapes.iter().map(|s| s.height()).sum();
        (sum + self.gap * (n - 1) as f32) * scale
    }
}

impl Widget for Skeleton {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = m.scale().max(0.0);
        c.constrain(Size::new(c.max.w, self.content_height(self.scale)))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    /// 脉冲态按帧请求 `Tick`；静态占位不请求，避免无意义地占用动画循环。
    fn wants_tick(&self) -> bool {
        self.pulse
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if self.pulse && matches!(event, UiEvent::Tick) {
            // 相位每次 Tick 推进 1/12，到 1 归零 → 周期性循环
            self.phase += 1.0 / 12.0;
            if self.phase > 1.0 {
                self.phase = 0.0;
            }
            return EventResult::Redraw;
        }
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let base = ctx.theme().divider_color();
        // **连续插值**：0.35 → 0.55 → 0.35（而不是两个值跳变）
        let alpha = if !self.pulse {
            0.45
        } else {
            // 三角波：0 → 1 → 0（连续，不是二值跳变）
            let t = if self.phase <= 0.5 {
                self.phase * 2.0
            } else {
                (1.0 - self.phase) * 2.0
            };
            0.35 + 0.20 * t
        };
        let color = Color::rgba(base.r, base.g, base.b, alpha);
        let scale = self.scale.max(0.0);
        let gap = self.gap * scale;

        let mut y = self.rect.y;
        for shape in &self.shapes {
            match *shape {
                SkeletonShape::Text { width, height } => {
                    let height = height * scale;
                    let w = match width {
                        Dimension::Px(v) => v * scale,
                        Dimension::Flex(_) => self.rect.w,
                        _ => self.rect.w * 0.7,
                    };
                    ctx.fill_round_rect(
                        Rect::new(self.rect.x, y, w.min(self.rect.w), height),
                        color,
                        height * 0.5,
                    );
                    y += height;
                }
                SkeletonShape::Circle { size } => {
                    let size = size * scale;
                    ctx.fill_round_rect(Rect::new(self.rect.x, y, size, size), color, size * 0.5);
                    y += size;
                }
                SkeletonShape::Rect {
                    width,
                    height,
                    radius,
                } => {
                    let height = height * scale;
                    let w = match width {
                        Dimension::Px(v) => v * scale,
                        Dimension::Flex(_) => self.rect.w,
                        _ => self.rect.w,
                    };
                    ctx.fill_round_rect(
                        Rect::new(self.rect.x, y, w.min(self.rect.w), height),
                        color,
                        radius * scale,
                    );
                    y += height;
                }
            }
            y += gap;
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            // 骨架屏是**装饰**：读屏器不该念它。
            // 注释早就写着"不该念"，但 `exposed` 一直是 `true` —— 于是读屏器里
            // 真的会出现一个没有名字的 panel（用户听到"面板"却什么也没有）。
            .exposed(false)
            .prop("shapes", self.shapes.len().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Color, Pos, TextStyle};

    struct Metrics(f32);
    impl TextMetrics for Metrics {
        fn measure_text(&self, _t: &str, _s: &y901_ui::TextStyle) -> Size {
            Size::new(0.0, 14.0)
        }
        fn line_height(&self, _s: &y901_ui::TextStyle) -> f32 {
            14.0
        }
        fn scale(&self) -> f32 {
            self.0
        }
    }

    struct Recorder {
        fills: Vec<(Rect, Color, f32)>,
    }
    impl TextMetrics for Recorder {
        fn measure_text(&self, _t: &str, _s: &TextStyle) -> Size {
            Size::ZERO
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            0.0
        }
        fn scale(&self) -> f32 {
            2.0
        }
    }
    impl RenderCtx for Recorder {
        fn size(&self) -> Size {
            Size::new(300.0, 300.0)
        }
        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push((rect, color, radius));
        }
        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}
        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }
        fn push_clip(&mut self, _rect: Rect) {}
        fn pop_clip(&mut self) {}
    }

    #[test]
    fn pulse_only_requests_ticks_when_enabled() {
        assert!(Skeleton::new("animated").wants_tick());
        assert!(!Skeleton::new("static").static_placeholder().wants_tick());
    }

    #[test]
    fn scaled_layout_and_paint_use_physical_pixels() {
        let mut sk = Skeleton::new("scaled")
            .circle(10.0)
            .gap(2.0)
            .text(Dimension::Px(20.0), 4.0)
            .gap(2.0)
            .rect(Dimension::Px(16.0), 6.0, 3.0);
        let mut cache = LayoutCache::new();
        let size = sk.measure(
            &Metrics(2.0),
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(size.h, 48.0);

        sk.arrange(Rect::new(5.0, 7.0, 200.0, 100.0), &Metrics(2.0), &mut cache);
        let mut recorder = Recorder { fills: Vec::new() };
        sk.render(&mut recorder);
        let painted: Vec<(Rect, f32)> = recorder
            .fills
            .iter()
            .map(|(rect, _color, radius)| (*rect, *radius))
            .collect();
        assert_eq!(
            painted,
            vec![
                (Rect::new(5.0, 7.0, 20.0, 20.0), 10.0),
                (Rect::new(5.0, 31.0, 40.0, 8.0), 4.0),
                (Rect::new(5.0, 43.0, 32.0, 12.0), 6.0),
            ]
        );
    }

    #[test]
    fn height_sums_shapes_and_gaps() {
        let mut sk = Skeleton::new("s")
            .circle(32.0)
            .text(Dimension::Px(120.0), 14.0)
            .rect(Dimension::Px(80.0), 20.0, 4.0)
            .gap(8.0);
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(300.0, 300.0));
        let size = sk.measure(&Metrics(1.0), c, &mut cache);
        // 32 + 14 + 20 + 2 * 8
        assert_eq!(size.h, 82.0);
    }

    #[test]
    fn works_with_no_shapes() {
        let mut sk = Skeleton::new("s");
        let mut cache = LayoutCache::new();
        let size = sk.measure(
            &Metrics(1.0),
            Constraints::loose(Size::new(100.0, 100.0)),
            &mut cache,
        );
        assert_eq!(size.h, 0.0);
    }
}
