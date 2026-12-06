//! 回退字体在缩小渲染时，mip 必须来自回退面的真实字形。

use y901_render::font::MipSlot;
use y901_render::font_engine::{glyph_id_of, rasterize_gid_phased};
use y901_render::{default_test_font_path, load_font, platform_fallback_paths, MyFontEngine};
use y901_ui::Size;

const PX: f32 = 15.0;
const CANDIDATES: &[char] = &[
    '中', '文', '字', '父', '漢', 'あ', '한', 'ا', 'ل', 'م', 'ک', 'ष', '☀', '★', '♠',
];

fn skip(reason: &str) {
    let path = std::env::temp_dir().join("y901-test-skips.txt");
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
    writeln!(f, "SKIP[ENV]: fallback_mips {reason}")
        .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
    eprintln!("SKIP[ENV]: fallback_mips {reason}");
}

fn engine(font: Vec<u8>) -> MyFontEngine {
    let (cw, ch) = y901_render::cell_metrics_for(PX);
    MyFontEngine::new(font, PX, Size::new(cw, ch)).expect("engine")
}

fn find_fallback_case(primary: &[u8]) -> Option<(char, Vec<u8>, u16)> {
    for path in platform_fallback_paths() {
        let Ok(fallback) = load_font(&path) else {
            continue;
        };
        if fallback.as_slice() == primary {
            continue;
        }
        for &ch in CANDIDATES {
            if glyph_id_of(primary, ch).is_some() {
                continue;
            }
            if let Some(gid) = glyph_id_of(&fallback, ch) {
                return Some((ch, fallback, gid));
            }
        }
    }
    None
}

fn atlas_coverage(e: &MyFontEngine, slot: MipSlot) -> Vec<u8> {
    let atlas = e.atlas();
    let stride = e.atlas_size() as usize * 4;
    let mut pixels = Vec::with_capacity((slot.width * slot.height) as usize);
    for y in 0..slot.height {
        for x in 0..slot.width {
            let i = (slot.atlas_y as usize + y as usize) * stride
                + (slot.atlas_x as usize + x as usize) * 4;
            pixels.push(atlas[i]);
        }
    }
    pixels
}

#[test]
fn fallback_glyph_mips_use_the_fallback_face_at_sub_one_scale() {
    let primary = load_font(&default_test_font_path()).expect("测试主字体");
    let Some((ch, fallback, gid)) = find_fallback_case(&primary) else {
        skip("本机没有覆盖额外字符的回退字体");
        return;
    };

    let mut e = engine(primary);
    assert!(e.push_fallback(fallback.clone()), "回退字体应可注册");
    assert_eq!(e.face_for(ch), Some(1), "{ch:?} 应命中回退面");

    let (level, slot, l0_width) = {
        let sel = e.glyph_at_scale(ch, 0.5).expect("回退字形");
        (sel.level, sel.slot, sel.glyph.width)
    };
    assert!(level > 0, "{ch:?} 在 0.5 缩放下应使用 mip");
    assert!(slot.width < l0_width, "mip 应比 L0 窄");

    let px = PX / 2.0f32.powi(level as i32);
    let expected = rasterize_gid_phased(&fallback, gid, px, 0).expect("回退面的目标字形应可光栅化");
    assert_eq!(
        (slot.width, slot.height),
        (expected.width, expected.height),
        "mip 尺寸必须来自回退面的字形"
    );
    assert_eq!(
        atlas_coverage(&e, slot),
        expected.coverage,
        "mip 像素不得由主字体按 char 生成"
    );
}
