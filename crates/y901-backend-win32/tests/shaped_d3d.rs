#![cfg(all(windows, feature = "shaping"))]

//! D3D11 shaped 文本的真窗口像素验收。
//!
//! 只验证两件事：
//! 1. 复杂文本在默认 shaped 引擎下确实产生可见墨迹；
//! 2. 墨迹横向范围与同一字体链用 `shape_text_by_cluster` 算出的行宽一致，
//!    而不是逐字符 cell 路径的宽度。
//!
//! 没有 D3D11 设备时写 SKIP 标记后退出，避免把“没跑”伪装成通过。

use std::ffi::OsString;

use y901_backend_win32::window::Window;
use y901_runtime::Options;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics,
    TextStyle, UiEvent, UiTree, Widget,
};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 140;
const TEXT: &str = "مرحبا";
const ORIGIN: Pos = Pos::new(24.0, 30.0);

struct Scene {
    rect: Rect,
}

impl Widget for Scene {
    fn id(&self) -> &str {
        "shaped-d3d-scene"
    }

    fn measure(
        &mut self,
        _m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        c.constrain(Size::new(c.max.w, c.max.h))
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
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::BLACK);
        ctx.draw_text(ORIGIN, TEXT, &TextStyle::fg(Color::WHITE));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: Option<&str>) -> Self {
        let previous = std::env::var_os(key);
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

fn skip(reason: &str) {
    let path = std::env::temp_dir().join("y901-test-skips.txt");
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
    writeln!(f, "SKIP[GPU]: shaped_d3d {reason}")
        .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
    eprintln!("SKIP[GPU]: shaped_d3d {reason}");
}

struct RenderOutput {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    shaping_active: bool,
    engine_name: &'static str,
}

fn render_with_font(font: Option<&str>) -> Option<RenderOutput> {
    let _font = EnvGuard::set("Y901_FONT", font);
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", Some("1.0"));
    let options = Options::new("y901 shaped d3d".to_string(), WIDTH, HEIGHT);
    let mut window = Window::create(&options).ok()?;
    let shaping_active = window.shaping_active();
    let engine_name = window.shaping_engine_name();
    let mut tree = UiTree::new(Box::new(Scene { rect: Rect::ZERO }));
    window.resize(&mut tree);
    tree.invalidate_all();
    window.render(&mut tree);
    window.request_snapshot();
    tree.invalidate_all();
    window.render(&mut tree);
    let (pixels, width, height) = window.take_snapshot()?;
    Some(RenderOutput {
        pixels,
        width,
        height,
        shaping_active,
        engine_name,
    })
}

/// 返回 `(x0, y0, x1, y1, 墨量)`；背景必须为黑色。
fn ink_stats(px: &[u8], w: u32, h: u32) -> Option<(u32, u32, u32, u32, u64)> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut mass = 0u64;
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let (b, g, r) = (px[i] as u16, px[i + 1] as u16, px[i + 2] as u16);
            let luminance = r + g + b;
            if luminance > 24 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                mass += luminance as u64;
            }
        }
    }
    (mass > 0).then_some((min_x, min_y, max_x, max_y, mass))
}

fn expected_shaped_width() -> Option<f32> {
    let (cell_w, cell_h) = y901_render::cell_metrics_for(16.0);
    let primary = y901_render::resolve_font_path("NSimSun");
    let mut engine = y901_render::MyFontEngine::new(
        y901_render::load_font(&primary).ok()?,
        16.0,
        Size::new(cell_w, cell_h),
    )
    .ok()?;
    for path in y901_render::platform_fallback_paths() {
        if path == primary {
            continue;
        }
        if let Ok(data) = y901_render::load_font(&path) {
            engine.push_fallback(data);
        }
    }
    y901_render::text::shape_text_by_cluster(
        TEXT,
        16.0,
        |cluster| engine.face_for_cluster(cluster),
        |face| engine.font_data_for(face),
    )
    .map(|layout| layout.width)
    .filter(|width| width.is_finite() && *width > 0.0)
}

#[test]
fn shaped_complex_text_has_pixels_and_matches_shaped_width() {
    if std::env::var_os("Y901_FORCE_SOFT").is_some() {
        skip("窗口被 Y901_FORCE_SOFT 强制成软渲染");
        return;
    }
    let Some(legacy) = render_with_font(Some("legacy")) else {
        skip("无法创建/回读 D3D11 窗口");
        return;
    };
    assert!(!legacy.shaping_active, "显式 legacy 不能报告 shaped active");
    assert_eq!(
        legacy.engine_name, "legacy",
        "Y901_FONT=legacy 必须选择兼容路径"
    );

    let Some(shaped) = render_with_font(None) else {
        skip("无法创建/回读 D3D11 窗口");
        return;
    };
    assert!(
        shaped.shaping_active,
        "默认 shaping 路径必须真正启用自研引擎，实际 engine={}",
        shaped.engine_name
    );
    assert_eq!(
        shaped.engine_name, "self",
        "默认路径不得静默降级到 DirectWrite"
    );
    assert_eq!(
        (legacy.width, legacy.height),
        (shaped.width, shaped.height),
        "两次回读的客户区尺寸必须一致"
    );

    let shaped_ink =
        ink_stats(&shaped.pixels, shaped.width, shaped.height).expect("shaped 文本应有墨迹");
    let legacy_ink = ink_stats(&legacy.pixels, legacy.width, legacy.height);
    let shaped_width = shaped_ink.2 - shaped_ink.0 + 1;
    let expected = expected_shaped_width().expect("同一字体链应能生成 shaped 布局");
    let (cell_w, _) = y901_render::cell_metrics_for(16.0);
    let cell_advance = TEXT.chars().count() as f32 * cell_w;
    const WIDTH_TOLERANCE: f32 = 3.5;
    eprintln!(
        "[shaped-d3d] legacy bbox={legacy_ink:?}, \
         shaped bbox={shaped_ink:?} ({shaped_width}px), \
         layout width={expected:.2}px, cell advance={cell_advance:.2}px"
    );

    assert!(
        shaped_ink.4 > 0,
        "shaped 路径必须产生可见墨迹，而不是整行空白"
    );
    assert!(
        (expected - cell_advance).abs() > WIDTH_TOLERANCE,
        "oracle 宽度 {expected:.2}px 与 cell 宽度 {cell_advance:.2}px 太接近，无法区分两条路径"
    );
    assert!(
        (shaped_width as f32 - expected).abs() <= WIDTH_TOLERANCE,
        "D3D shaped 墨迹宽度 {shaped_width}px 与布局宽度 {expected:.2}px 偏差过大"
    );
    assert!(
        (shaped_width as f32 - cell_advance).abs() > WIDTH_TOLERANCE,
        "墨迹宽度 {shaped_width}px 仍落在 cell 宽度 {cell_advance:.2}px 附近，不能证明 shaped 路径生效"
    );
}
