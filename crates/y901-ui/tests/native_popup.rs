//! 平台原生弹层表面选择的第一层验收。
//!
//! 这里不创建真实窗口，只锁定 `UiTree` 的契约：
//! - 默认仍是窗口内 Overlay；
//! - 只有最上层、非模态且超出视口的浮层会请求原生表面；
//! - 主窗口渲染跳过原生浮层，局部表面渲染它；
//! - 局部渲染后，命中/语义使用的全局矩形必须恢复原值。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, PopupHosting, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics,
    TextStyle, UiTree, Widget,
};

const VW: f32 = 300.0;
const VH: f32 = 200.0;

struct Root {
    rect: Rect,
}

impl Widget for Root {
    fn id(&self) -> &str {
        "root"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(VW, VH))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _c: &mut y901_ui::EventCtx, _e: &y901_ui::UiEvent) -> y901_ui::EventResult {
        y901_ui::EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct Menu {
    id: &'static str,
    height: f32,
    rect: Rect,
    paints: Rc<Cell<usize>>,
}

impl Widget for Menu {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, self.height))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _c: &mut y901_ui::EventCtx, _e: &y901_ui::UiEvent) -> y901_ui::EventResult {
        y901_ui::EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        self.paints.set(self.paints.get() + 1);
        ctx.fill_rect(self.rect, Color::WHITE);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct Sink {
    size: Size,
}

impl TextMetrics for Sink {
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

impl RenderCtx for Sink {
    fn size(&self) -> Size {
        self.size
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

struct AnimatedSink {
    size: Size,
    transform_pushes: usize,
    transform_pops: usize,
    translucent_fills: usize,
}

impl TextMetrics for AnimatedSink {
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

impl RenderCtx for AnimatedSink {
    fn size(&self) -> Size {
        self.size
    }

    fn animation(&self, _key: u64) -> f32 {
        0.25
    }

    fn push_transform(&mut self, _origin: Pos, _scale: f32) {
        self.transform_pushes += 1;
    }

    fn pop_transform(&mut self) {
        self.transform_pops += 1;
    }

    fn fill_rect(&mut self, _rect: Rect, color: Color) {
        if color.a < 1.0 {
            self.translucent_fills += 1;
        }
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn tree(hosting: PopupHosting) -> UiTree {
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(hosting);
    tree.layout(
        Size::new(VW, VH),
        &Sink {
            size: Size::new(VW, VH),
        },
    );
    tree
}

fn menu(id: &'static str, paints: &Rc<Cell<usize>>) -> Box<dyn Widget> {
    Box::new(Menu {
        id,
        height: 80.0,
        rect: Rect::ZERO,
        paints: paints.clone(),
    })
}

fn bottom_anchor() -> Rect {
    Rect::new(VW - 40.0, VH - 10.0, 20.0, 10.0)
}

#[test]
fn default_hosting_keeps_overflowing_popup_in_window() {
    let paints = Rc::new(Cell::new(0));
    let mut t = tree(PopupHosting::InWindow);
    assert!(
        t.open_popup(menu("menu", &paints), bottom_anchor()),
        "浮层应打开"
    );
    t.layout(
        Size::new(VW, VH),
        &Sink {
            size: Size::new(VW, VH),
        },
    );

    let rect = t.popup_rect("menu").expect("浮层矩形");
    assert!(
        rect.y + rect.h <= VH + 0.01,
        "默认路径必须夹在视口内，实际 {rect:?}"
    );
    assert!(
        t.native_popup_surface().is_none(),
        "默认路径不得请求原生表面"
    );

    t.render(&mut Sink {
        size: Size::new(VW, VH),
    });
    assert_eq!(paints.get(), 1, "窗口内浮层必须由主窗口绘制");
}

#[test]
fn native_hosting_uses_a_surface_only_when_the_top_popup_is_clipped() {
    let paints = Rc::new(Cell::new(0));
    let mut t = tree(PopupHosting::NativeWhenClipped);
    assert!(
        t.open_popup(menu("menu", &paints), bottom_anchor()),
        "浮层应打开"
    );
    t.layout(
        Size::new(VW, VH),
        &Sink {
            size: Size::new(VW, VH),
        },
    );

    let rect = t.popup_rect("menu").expect("浮层矩形");
    assert!(
        rect.y + rect.h > VH,
        "前提：自然摆放必须越出视口，实际 {rect:?}"
    );
    let surface = t.native_popup_surface().expect("应请求原生表面");
    assert_eq!(surface.id, "menu");
    assert_eq!(surface.rect, rect);

    t.render(&mut Sink {
        size: Size::new(VW, VH),
    });
    assert_eq!(paints.get(), 0, "主窗口不得重复绘制原生浮层");

    let mut local = Sink {
        size: Size::new(rect.w, rect.h),
    };
    assert!(
        t.render_native_popup("menu", &mut local),
        "局部表面应可渲染"
    );
    assert_eq!(paints.get(), 1, "原生表面应恰好绘制一次浮层");
    assert_eq!(
        t.popup_rect("menu"),
        Some(rect),
        "局部渲染后必须恢复主窗口坐标，命中与语义才不会漂移"
    );

    let mut animated = AnimatedSink {
        size: Size::new(rect.w, rect.h),
        transform_pushes: 0,
        transform_pops: 0,
        translucent_fills: 0,
    };
    assert!(
        t.render_native_popup("menu", &mut animated),
        "原生表面应可带开启动画渲染"
    );
    assert_eq!(
        animated.transform_pushes, 1,
        "开启动画必须围绕局部中心压入一次缩放"
    );
    assert_eq!(
        animated.transform_pops, 1,
        "缩放栈必须配对弹出，不能泄漏到下一帧"
    );
    assert_eq!(
        animated.translucent_fills, 1,
        "开启动画必须铺一层随进度变淡的背景膜"
    );
    assert_eq!(paints.get(), 2, "带动画的局部渲染仍只绘制一次浮层");
}

#[test]
fn native_suffix_includes_lower_clipped_layer_and_legacy_surface_stays_on_top() {
    let paints_a = Rc::new(Cell::new(0));
    let paints_b = Rc::new(Cell::new(0));
    let mut t = tree(PopupHosting::NativeWhenClipped);
    assert!(t.open_popup(menu("menu-a", &paints_a), bottom_anchor()));
    assert!(t.open_popup(menu("menu-b", &paints_b), bottom_anchor()));
    t.layout(
        Size::new(VW, VH),
        &Sink {
            size: Size::new(VW, VH),
        },
    );

    assert!(t.popups()[0].is_native(), "底层越界层必须进入连续原生后缀");
    assert!(t.popups()[1].is_native(), "上层浮层必须随后缀一起原生");
    assert_eq!(
        t.native_popup_surface().map(|s| s.id).as_deref(),
        Some("menu-b")
    );

    t.render(&mut Sink {
        size: Size::new(VW, VH),
    });
    assert_eq!(paints_a.get(), 0, "原生后缀内的下层不应由主窗口绘制");
    assert_eq!(paints_b.get(), 0, "原生后缀内的上层不应由主窗口绘制");
}

#[test]
fn close_native_popups_does_not_touch_window_owned_overlays() {
    let paints = Rc::new(Cell::new(0));
    let mut t = tree(PopupHosting::NativeWhenClipped);
    assert!(t.open_popup(menu("menu", &paints), bottom_anchor()));
    t.layout(
        Size::new(VW, VH),
        &Sink {
            size: Size::new(VW, VH),
        },
    );
    assert!(t.native_popup_surface().is_some());

    assert_eq!(t.close_native_popups(), 1);
    assert!(!t.has_popup(), "原生浮层应已关闭");
    assert_eq!(t.close_native_popups(), 0, "没有原生浮层时应幂等");
}
