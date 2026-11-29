//! **端到端像素基线**：把示例应用 `app_demo` 整页渲染到软光栅器，比对 FNV 哈希。
//!
//! 与 `scripts/hash-gate.ps1` 的 `font_3c_pixels` 互补：
//!
//! | | `font_3c_pixels` | 本文件 |
//! |---|---|---|
//! | 后端 | Win32 + D3D11（**需要 GPU**） | 软光栅器（**不需要 GPU**，CI 可跑） |
//! | 场景 | 400×220 字形/圆角/渐变 | 820×460 **真实应用整页** |
//! | 守住 | 字形光栅化与采样 | 布局 + 主题 + 控件绘制 + 组合态 |
//!
//! 为什么要有这一条：0.5.1 之前所有视觉回归都集中在一个小场景里，
//! "整页看起来对不对"从来没人守。改一个 padding 或主题色，只有肉眼能发现 —— 现在哈希能。
//!
//! 基线文件 `docs/evidence/app-hash-baseline.txt`（入库；`target/` 被 gitignore）。
//! 更新基线：`$env:Y901_UPDATE_APP_HASH='1'` 后再跑，然后把文件一起提交。

use y901_render::{cell_metrics_for, load_font, MyFontEngine, SoftBackend};
use y901_ui::layout::LayoutCache;
use y901_ui::{Constraints, Size};

const W: u32 = 820;
const H: u32 = 460;

/// FNV-1a 64（与 `font_3c_pixels` 同一算法，便于人肉对照）。
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01B3);
    }
    h
}

fn baseline_path() -> std::path::PathBuf {
    // 测试的工作目录是 crate 根（crates/y901-shell），基线在仓库根的 docs/ 下。
    let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.pop();
    p.join("docs/evidence/app-hash-baseline.txt")
}

#[test]
fn app_demo_page_matches_its_pixel_baseline() {
    // 固定 DPI：门禁只应报渲染回归，不应因显示器 DPI 不同而变。
    std::env::set_var("Y901_TEST_DPI_SCALE", "1.0");

    let cw = cell_metrics_for(16.0).0;
    let ch = cell_metrics_for(16.0).1;
    let font_path = y901_render::font_engine::default_test_font_path();
    let engine = MyFontEngine::new(
        load_font(&font_path).expect("测试字体"),
        16.0,
        Size::new(cw, ch),
    )
    .expect("字体引擎");
    let mut backend =
        SoftBackend::new_headless(W, H, Box::new(engine), Size::new(cw, ch)).expect("软后端");

    let mut tree = y901_shell::app_demo::build();
    let mut cache = LayoutCache::new();
    let cons = Constraints::loose(Size::new(W as f32, H as f32));
    let _ = tree.root_mut().measure(&backend, cons, &mut cache);
    tree.layout(Size::new(W as f32, H as f32), &backend);

    backend.clear();
    tree.invalidate_all();
    tree.render(&mut backend);

    let hash = fnv1a(backend.pixels());
    let line = format!("hash=0x{hash:016X} size={W}x{H}");
    println!("FNV 哈希 = 0x{hash:016X}");
    println!("场景 {W}x{H}");

    // **按平台存基线**：软光栅器的字形抗锯齿在 Windows 与 Linux 上不完全一致
    // （字体后端与 hinting 不同），绝对值不可跨平台比较 —— 这是实测结论，不是猜测。
    // 所以基线文件每行形如 `windows hash=0x… size=820x460`，只比对本平台那一行。
    let os = std::env::consts::OS;
    let path = baseline_path();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let store = |replace_line: Option<&str>| {
        let mut lines: Vec<String> = existing
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with(&format!("{os} ")))
            .map(|l| l.to_string())
            .collect();
        if let Some(l) = replace_line {
            lines.push(l.to_string());
        }
        lines.sort();
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("写基线");
    };

    if std::env::var("Y901_UPDATE_APP_HASH").as_deref() == Ok("1") {
        store(Some(&format!("{os} {line}")));
        println!("[app-hash] 已更新 {os} 基线：{}", path.display());
        return;
    }

    let stored = existing
        .lines()
        .find(|l| l.starts_with(&format!("{os} ")))
        .map(|l| l[os.len()..].trim().to_string());
    let Some(stored) = stored else {
        panic!(
            "缺少 {os} 的像素基线（{}）：用 Y901_UPDATE_APP_HASH=1 生成并提交入库",
            path.display()
        );
    };
    assert_eq!(
        stored, line,
        "整页像素与 {os} 基线不一致（改动了渲染/布局/主题且已确认无误时，用 Y901_UPDATE_APP_HASH=1 更新基线并说明原因）"
    );

    // 自检：必须有墨迹（否则"全白也能对上哈希"）
    let ink = backend
        .pixels()
        .chunks_exact(4)
        .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
        .count();
    assert!(ink > 5000, "整页的墨迹像素太少（{ink}），疑似根本没画出来");

    let _ = &mut cache as &mut LayoutCache;
}
