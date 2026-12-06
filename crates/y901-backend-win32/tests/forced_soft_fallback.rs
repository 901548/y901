#![cfg(windows)]

//! `Y901_FORCE_SOFT=1` 的真实启动路径必须和 `set_font` 共用同一个字体构造器，
//! 因而平台回退字体在首帧绘制前就已注册。
//!
//! 单独成测试二进制是为了进程级隔离：测试会设置 `Y901_FORCE_SOFT` 并清空
//! `Y901_FONT`，验证默认选择就是自研引擎 + 平台回退链。

use y901_backend_win32::window::Window;
use y901_runtime::window::WindowBackend;
use y901_runtime::Options;
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiTree,
    Widget,
};

const W: u32 = 420;
const H: u32 = 128;

struct FallbackText {
    rect: Rect,
}

impl Widget for FallbackText {
    fn id(&self) -> &str {
        "forced-soft-fallback"
    }
    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(W as f32, H as f32))
    }
    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }
    fn rect(&self) -> Rect {
        self.rect
    }
    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(20, 22, 28));
        for (row, text) in [
            (16.0, "\u{0E01}\u{0E34}"), // Thai
            (56.0, "\u{0645}\u{064E}"), // Arabic
            (96.0, "\u{0915}\u{093F}"), // Devanagari
        ] {
            ctx.draw_text(
                Pos::new(16.0, row),
                text,
                &TextStyle::fg(Color::WHITE).size(16.0),
            );
        }
    }
    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

#[test]
fn forced_soft_font_chain_is_ready_on_first_frame() {
    std::env::set_var("Y901_FORCE_SOFT", "1");
    std::env::remove_var("Y901_FONT");

    let options = Options::new("y901-forced-soft-fallback".to_string(), W, H);
    let mut window = Window::create(&options).expect("forced-soft 建窗");
    assert_eq!(
        window.active_font_engine_name(),
        "self",
        "未设 Y901_FONT 时 forced-soft 默认必须走 MyFontEngine"
    );
    let mut tree = UiTree::new(Box::new(FallbackText { rect: Rect::ZERO }));
    tree.invalidate_all();
    window.resize(&mut tree);

    WindowBackend::render(&mut window, &mut tree).expect("首帧渲染");
    let (pixels, width, height) = window.take_snapshot().expect("软后端快照");
    let mut fingerprints = [0u64; 3];
    for (index, (label, start_row)) in [("Thai", 8usize), ("Arabic", 48), ("Devanagari", 88)]
        .into_iter()
        .enumerate()
    {
        let start = start_row * width as usize * 4;
        let end = (start_row + 32) * width as usize * 4;
        let band = &pixels[start..end];
        let ink = band
            .chunks_exact(4)
            .filter(|pixel| pixel[0] > 160 && pixel[1] > 160 && pixel[2] > 160)
            .count();
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in band {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        fingerprints[index] = hash;
        eprintln!(
            "[forced-soft-fallback] {label}: {width}x{height} band={start_row}.. ink_pixels={ink} hash={hash:016x}"
        );
        assert!(
            ink > 8,
            "{label} 首帧没有足够的平台回退字体墨迹；forced-soft 默认引擎/回退链未生效"
        );
    }
    assert_ne!(
        fingerprints[0], fingerprints[1],
        "Thai/Arabic 不可能是同一张回退字形"
    );
    assert_ne!(
        fingerprints[0], fingerprints[2],
        "Thai/Devanagari 不可能是同一张回退字形"
    );
    assert_ne!(
        fingerprints[1], fingerprints[2],
        "Arabic/Devanagari 不可能是同一张回退字形"
    );
}
