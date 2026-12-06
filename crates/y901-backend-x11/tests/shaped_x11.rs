//! 真实 X11 窗口上的 shaped 文本端到端证据。
//!
//! 这条用例不满足于“`SoftBackend` 单独能画 shaped 文本”：它必须经过
//! `X11Window::render_tree` 的完整 CPU 上屏路径，再从窗口自己的像素缓冲里
//! 读回 Arabic / Hebrew 的墨迹。期望宽度由**独立构造的同字体链**调用
//! `shape_text_by_cluster` 得出，避免量和画共用同一个缓存或同一个引擎实例而自证。

#![cfg(all(target_os = "linux", feature = "shaping"))]

use std::ffi::OsString;

use y901_backend_x11::window::{CreateArgs, X11Window};
use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_runtime::EventSource;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiTree,
    Widget,
};

const W: u16 = 360;
const H: u16 = 160;
const PX: f32 = 16.0;
const TEXT_X: f32 = 24.0;
const ARABIC_BASELINE: f32 = 48.0;
const HEBREW_BASELINE: f32 = 104.0;
const MAX_WIDTH_DELTA: f32 = 8.0;

const ARABIC: &str = "مرحبا";
const HEBREW: &str = "שלום";

struct ForceSoft {
    previous: Option<OsString>,
}

impl ForceSoft {
    fn install() -> Self {
        let previous = std::env::var_os("Y901_FORCE_SOFT");
        std::env::set_var("Y901_FORCE_SOFT", "1");
        Self { previous }
    }
}

impl Drop for ForceSoft {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("Y901_FORCE_SOFT", value),
            None => std::env::remove_var("Y901_FORCE_SOFT"),
        }
    }
}

fn cell() -> Size {
    let (cw, ch) = y901_render::cell_metrics_for(PX);
    Size::new(cw, ch)
}

fn text_style() -> TextStyle {
    TextStyle::fg(Color::WHITE).size(PX)
}

fn background() -> Color {
    Color::from_rgb8(4, 4, 8)
}

struct FontChain {
    faces: Vec<Vec<u8>>,
}

impl FontChain {
    fn load() -> Self {
        let primary_path = y901_render::default_test_font_path();
        let primary =
            y901_render::load_font(&primary_path).expect("测试主字体必须可读，否则环境不完整");
        let mut faces = vec![primary];
        for path in y901_render::platform_fallback_paths() {
            if path == primary_path {
                continue;
            }
            if let Ok(data) = y901_render::load_font(&path) {
                faces.push(data);
            }
        }
        Self { faces }
    }

    fn engine(&self) -> MyFontEngine {
        let mut engine = MyFontEngine::new(self.faces[0].clone(), PX, cell())
            .expect("测试主字体必须能构造字形引擎");
        for data in &self.faces[1..] {
            assert!(
                engine.push_fallback(data.clone()),
                "已成功读取的回退字体必须能被字形引擎接受"
            );
        }
        engine
    }

    fn missing_coverage(&self, probe: &MyFontEngine, text: &str) -> Vec<char> {
        text.chars()
            .filter(|ch| !ch.is_whitespace())
            .filter(|ch| probe.face_for(*ch).is_none())
            .collect()
    }

    fn expected_width(&self, probe: &MyFontEngine, text: &str) -> Option<f32> {
        let faces = &self.faces;
        y901_render::text::shape_text_by_cluster(
            text,
            PX,
            |cluster| probe.face_for_cluster(cluster),
            |face| faces.get(face as usize).map(Vec::as_slice),
        )
        .map(|layout| layout.width)
    }
}

struct ShapedRoot {
    rect: Rect,
}

impl Widget for ShapedRoot {
    fn id(&self) -> &str {
        "shaped-x11-root"
    }

    fn measure(
        &mut self,
        _m: &dyn y901_ui::TextMetrics,
        c: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        c.constrain(Size::new(W as f32, H as f32))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn y901_ui::TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(Rect::new(0.0, 0.0, W as f32, H as f32), background());
        let style = text_style();
        ctx.draw_text(Pos::new(TEXT_X, ARABIC_BASELINE), ARABIC, &style);
        ctx.draw_text(Pos::new(TEXT_X, HEBREW_BASELINE), HEBREW, &style);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn record_skip(test_name: &str, reason: &str) {
    use std::io::Write;

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/skip-count.txt");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let test_name = test_name.replace(['\t', '\n', '\r'], " ");
    let reason = reason.replace(['\t', '\n', '\r'], " ");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
    writeln!(file, "{secs}\t{test_name}\t{reason}")
        .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
    eprintln!("[SKIP] shaped_x11: {reason}");
}

/// 返回指定横向条带内可见墨迹的 `(min_x, max_x, pixel_count)`。
fn ink_bbox(pixels: &[u8], width: u32, y0: u32, y1: u32) -> Option<(u32, u32, u32)> {
    let mut min_x = u32::MAX;
    let mut max_x = 0;
    let mut count = 0;
    for y in y0..y1 {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            let b = pixels.get(i).copied().unwrap_or(0);
            let g = pixels.get(i + 1).copied().unwrap_or(0);
            let r = pixels.get(i + 2).copied().unwrap_or(0);
            if r > 32 || g > 32 || b > 32 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                count += 1;
            }
        }
    }
    (count > 0).then_some((min_x, max_x, count))
}

fn assert_width_matches(label: &str, pixels: &[u8], width: u32, band: (u32, u32), expected: f32) {
    let (min_x, max_x, count) = ink_bbox(pixels, width, band.0, band.1)
        .unwrap_or_else(|| panic!("{label}: 指定条带内没有可见墨迹"));
    let ink_width = (max_x - min_x + 1) as f32;
    let delta = (ink_width - expected).abs();
    eprintln!(
        "[shaped-x11] {label}: ink={count}px, x=[{min_x}, {max_x}], bbox={ink_width:.1}px, \
         expected={expected:.1}px, delta={delta:.1}px"
    );
    assert!(
        count >= 20,
        "{label}: 可见墨迹像素过少（count={count}，x=[{min_x}, {max_x}]）"
    );
    assert!(
        delta <= MAX_WIDTH_DELTA,
        "{label}: 墨迹宽度与独立 shape_text 期望不一致：bbox={ink_width:.1}px，\
         expected={expected:.1}px，delta={delta:.1}px，允许 {MAX_WIDTH_DELTA:.1}px"
    );
}

#[test]
fn real_x11_arabic_hebrew_ink_matches_shape_text_width() {
    let chain = FontChain::load();
    let probe = chain.engine();
    let missing = chain.missing_coverage(&probe, ARABIC);
    if !missing.is_empty() {
        record_skip(
            "real_x11_arabic_hebrew_ink_matches_shape_text_width",
            &format!("Arabic 字体链缺覆盖：{missing:?}"),
        );
        return;
    }
    let missing = chain.missing_coverage(&probe, HEBREW);
    if !missing.is_empty() {
        record_skip(
            "real_x11_arabic_hebrew_ink_matches_shape_text_width",
            &format!("Hebrew 字体链缺覆盖：{missing:?}"),
        );
        return;
    }

    let arabic_expected = chain
        .expected_width(&probe, ARABIC)
        .expect("Arabic 字体覆盖完整时 shape_text 不应返回 None");
    let hebrew_expected = chain
        .expected_width(&probe, HEBREW)
        .expect("Hebrew 字体覆盖完整时 shape_text 不应返回 None");
    assert!(arabic_expected > 0.0);
    assert!(hebrew_expected > 0.0);

    let _force_soft = ForceSoft::install();
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let mut window = match X11Window::create(CreateArgs {
        display: &display,
        width: W,
        height: H,
        title: "y901-shaped-x11",
        soft: SoftBackend::new(W as u32, H as u32, Box::new(chain.engine()), cell(), None)
            .expect("构造 X11 窗口软光栅器"),
        fullscreen: false,
    }) {
        Ok(window) => window,
        Err(error) => {
            record_skip(
                "real_x11_arabic_hebrew_ink_matches_shape_text_width",
                &format!("没有可用 X server：{error}"),
            );
            return;
        }
    };
    for _ in 0..10 {
        if window.poll(10).is_empty() {
            break;
        }
    }

    let mut tree = UiTree::new(Box::new(ShapedRoot { rect: Rect::ZERO }));
    tree.layout(Size::new(W as f32, H as f32), window.soft());
    tree.invalidate_all();
    window
        .render_tree(&mut tree)
        .expect("真实 X11 窗口应能完成 shaped 文本 CPU 帧");

    assert!(
        !window.gpu_active(),
        "本证据固定验证 SoftBackend 路径，Y901_FORCE_SOFT 下 GPU 必须关闭"
    );
    let pixels = window.soft().pixels();
    assert_width_matches("Arabic", pixels, W as u32, (8, 68), arabic_expected);
    assert_width_matches("Hebrew", pixels, W as u32, (72, 140), hebrew_expected);
    eprintln!(
        "[shaped-x11] PASS: display={display}, force_soft={}, fallback_faces={}",
        window.soft().scale(),
        chain.faces.len() - 1
    );
}
