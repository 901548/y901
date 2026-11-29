//! 用**几何**画小三角（下拉箭头、排序指示），不依赖字体里有没有 `▾` / `▲`。
//!
//! 为什么必须这样：字体缺字时 `draw_text` 会**静默什么都不画**（只在软光栅器的日志里留一行
//! `rasterize '▾' failed: glyph missing`）。示例应用真机跑的时候就是这样 —— 下拉框的箭头
//! 直接不见了，而界面"看起来正常"，没人会想到是缺字。
//!
//! 几何绘制的好处：DPI 任意缩放都清晰、不占字体图集、不挑字体。

use y901_ui::{Color, Pos, Rect, RenderCtx};

/// 画一个朝下（`down = true`）或朝上的实心三角。
///
/// 输入：中心 x / 顶部 y、边长 `size`、颜色。副作用：画若干条 1px 横条。
pub(crate) fn draw_triangle(
    ctx: &mut dyn RenderCtx,
    cx: f32,
    top: f32,
    size: f32,
    down: bool,
    color: Color,
) {
    let size = size.max(1.0);
    let rows = size.round().max(1.0) as i32;
    let half = size * 0.5;
    for i in 0..rows {
        let t = (i as f32 + 0.5) / rows as f32;
        // 朝下：上宽下窄；朝上：上窄下宽
        let w = if down { size * (1.0 - t) } else { size * t };
        let y = top + i as f32;
        if w < 1.0 {
            continue;
        }
        ctx.fill_rect(Rect::new(cx - w * 0.5, y, w, 1.0), color);
    }
    let _ = (Pos::new(0.0, 0.0), half);
}
