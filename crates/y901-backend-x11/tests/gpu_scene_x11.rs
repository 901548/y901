#![cfg(target_os = "linux")]

//! EGL/GLES3 实例化场景在真实 X11 窗口上的验收。
//!
//! 没有 EGL/GLES3 的环境按仓库惯例留痕跳过；本机 WSL 验收会显式确认
//! `gpu_active() == true`、GPU 帧数增长、统计自洽，并从 X server `GetImage`
//! 读回实际像素，避免只在“提交函数返回 Ok”层面自证。

use std::time::Duration;

use y901_backend_x11::conn::Connection;
use y901_backend_x11::window::{CreateArgs, X11Window};
use y901_backend_x11::{encode_configure_window, ConfigureMask};
use y901_runtime::render_stats::{BackendKind, Stage, StageId};
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_ui::image::{ImageStyle, TextureId};
use y901_ui::layout::LayoutCache;
use y901_ui::theme;
use y901_ui::{
    Color, Constraints, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiTree,
    Widget,
};

const W: u16 = 420;
const H: u16 = 240;

static SERVER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 真实窗口管理器完成 reparent/map 前，客户窗口会短暂处于不可绘制状态。
/// `GetImage` 对不可绘制窗口返回 `BadMatch`，因此读像素前必须等到地图完成。
fn wait_for_viewable(d: &str, wid: u32) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut c = Connection::connect(d).expect("连接观察窗口");
    loop {
        match c.get_window_attributes(wid) {
            Ok(attributes) if attributes.map_state == 2 => return,
            Ok(_) => {}
            Err(error) => panic!("等待窗口 0x{wid:X} 可绘制时失去窗口：{error}"),
        }
        if std::time::Instant::now() >= deadline {
            panic!("等待窗口 0x{wid:X} 进入 Viewable 状态超时");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn skip(reason: &str) {
    use std::io::Write as _;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/skip-count.txt");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
    writeln!(f, "0\tgpu_scene_x11\t{reason}")
        .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
    eprintln!("[gpu-x11] 跳过：{reason}");
}

fn soft_for(w: u16, h: u16) -> y901_render::soft::SoftBackend {
    let size = 15.0f32;
    let (cw, ch) = y901_render::cell_metrics_for(size);
    let cell = Size::new(cw, ch);
    let engine = y901_render::MyFontEngine::new(
        y901_render::load_font(&y901_render::default_test_font_path()).expect("测试字体可读"),
        size,
        cell,
    )
    .expect("字形引擎");
    y901_render::soft::SoftBackend::new(w as u32, h as u32, Box::new(engine), cell, None)
        .expect("软光栅器")
}

fn create_window(d: &str) -> Option<X11Window> {
    for attempt in 0..3 {
        match X11Window::create(CreateArgs {
            display: d,
            width: W,
            height: H,
            title: "y901-gpu-x11",
            soft: soft_for(W, H),
            fullscreen: false,
        }) {
            Ok(x) => return Some(x),
            Err(e) => {
                if attempt == 2 {
                    skip(&format!("建窗失败：{e}"));
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    None
}

struct SceneLeaf {
    id: &'static str,
    rect: Rect,
}

impl Widget for SceneLeaf {
    fn id(&self) -> &str {
        self.id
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

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(
            Rect::new(0.0, 0.0, W as f32, H as f32),
            Color::from_rgb8(24, 24, 32),
        );
        ctx.fill_rect(
            Rect::new(20.0, 20.0, 180.0, 56.0),
            Color::from_rgb8(210, 80, 40),
        );
        ctx.draw_text(
            Pos::new(28.0, 48.0),
            "EGL / GLES3 scene",
            &TextStyle::default(),
        );
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn build() -> UiTree {
    let mut tree = UiTree::new(Box::new(SceneLeaf {
        id: "gpu-leaf",
        rect: Rect::ZERO,
    }));
    tree.layout(Size::new(W as f32, H as f32), &soft_for(W, H));
    tree.invalidate_all();
    tree
}

struct ImageBatchLeaf {
    id: &'static str,
    rect: Rect,
    textures: Option<(TextureId, TextureId)>,
}

impl ImageBatchLeaf {
    fn textures(&mut self, ctx: &mut dyn RenderCtx) -> (TextureId, TextureId) {
        if let Some(ids) = self.textures {
            return ids;
        }
        let mut red = Vec::with_capacity(64);
        let mut blue = Vec::with_capacity(64);
        for _ in 0..16 {
            red.extend_from_slice(&[220, 35, 35, 255]);
            blue.extend_from_slice(&[35, 35, 220, 255]);
        }
        let ids = (
            ctx.upload_texture(4, 4, &red),
            ctx.upload_texture(4, 4, &blue),
        );
        self.textures = Some(ids);
        ids
    }
}

impl Widget for ImageBatchLeaf {
    fn id(&self) -> &str {
        self.id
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

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(
            Rect::new(0.0, 0.0, W as f32, H as f32),
            Color::from_rgb8(18, 20, 26),
        );
        let (red, blue) = self.textures(ctx);
        ctx.draw_image(
            Rect::new(30.0, 50.0, 130.0, 120.0),
            red,
            ImageStyle::default(),
        );
        ctx.fill_rect(
            Rect::new(170.0, 50.0, 80.0, 120.0),
            Color::from_rgb8(235, 235, 235),
        );
        ctx.draw_image(
            Rect::new(260.0, 50.0, 130.0, 120.0),
            blue,
            ImageStyle::default(),
        );
        ctx.fill_rect(
            Rect::new(30.0, 190.0, 360.0, 24.0),
            Color::from_rgb8(35, 70, 45),
        );
    }

    fn release_textures(&mut self, out: &mut Vec<TextureId>) {
        if let Some((red, blue)) = self.textures.take() {
            out.push(red);
            out.push(blue);
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

#[test]
fn egl_gles3_scene_submits_frames_and_reaches_the_x_server() {
    std::env::set_var("Y901_RENDER_STATS", "1");
    std::env::remove_var("Y901_FORCE_SOFT");
    let _guard = SERVER_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let Some(mut win) = create_window(&d) else {
        return;
    };
    wait_for_viewable(&d, win.wid);

    let mut tree = build();
    win.relayout(&mut tree);
    let before_frames = win.gpu_frames();
    let outcome = win.render(&mut tree).expect("render");
    if !win.gpu_active() {
        skip(&format!(
            "EGL/GLES3 不可用：{}",
            win.gpu_error().unwrap_or("未知原因")
        ));
        return;
    }
    assert_eq!(outcome, RenderOutcome::Presented);

    let gl = win.gpu_gl_version().unwrap_or("");
    assert!(
        gl.starts_with("OpenGL ES 3"),
        "必须拿到 GLES3 上下文，实际 {gl:?}"
    );
    assert!(win.gpu_egl_version().is_some());
    assert!(win.gpu_glsl_version().is_some());
    eprintln!(
        "[gpu-x11] EGL={} GL={} renderer={}",
        win.gpu_egl_version().unwrap_or("?"),
        gl,
        win.gpu_renderer().unwrap_or("?")
    );

    assert_eq!(win.gpu_frames(), before_frames + 1, "GPU 帧计数应增长");
    assert!(win.gpu_instances() > 0, "场景必须推进实例");
    assert!(win.gpu_batches() > 0, "场景必须至少产生一个批次");
    assert_eq!(win.gpu_error(), None);

    let stats = win.take_render_stats().expect("GPU 帧必须交付统计");
    assert_eq!(stats.backend, BackendKind::X11);
    for id in [
        StageId::RenderPrepare,
        StageId::CommandGen,
        StageId::Upload,
        StageId::BackendSubmit,
        StageId::PresentBlocking,
    ] {
        assert!(
            stats.stages.get(id).is_some(),
            "GPU 帧必须测量 {}",
            id.name()
        );
    }
    assert!(
        stats.stages.get(StageId::CpuRaster).is_none(),
        "GPU 帧不得伪造 cpu_raster"
    );
    assert!(
        stats.stages.get(StageId::PixelCopy).is_none(),
        "GPU 帧没有软缓冲暂存拷贝"
    );
    assert!(matches!(
        stats.stage(StageId::GpuExecute),
        Stage::Unavailable(_)
    ));
    assert_eq!(
        stats.counters.damaged_pixels,
        W as u64 * H as u64,
        "X11 整窗场景的受损像素应为客户区面积"
    );
    assert_eq!(stats.counters.instance_pushed, win.gpu_instances());
    assert_eq!(stats.counters.instance_drawn, win.gpu_instances());
    assert_eq!(stats.counters.batch_count, win.gpu_batches());
    assert!(
        stats.counters.atlas_upload_bytes > 0,
        "首帧必须上报字形图集上传字节"
    );
    assert_eq!(stats.validate(), Ok(()), "GPU 统计不得自相矛盾");
    assert!(win.take_render_stats().is_none(), "统计必须一次性取走");

    // 服务器端像素证据：不是只看“提交返回 Ok”。
    let (depth, pixels) = {
        let mut c = Connection::connect(&d).expect("连接");
        let result = c.get_image(win.wid, 0, 0, W, H).expect("GetImage GPU 窗口");
        let _ = c.sync();
        result
    };
    assert!(depth == 24 || depth == 32, "X server depth 异常：{depth}");
    assert_eq!(
        pixels.len(),
        W as usize * H as usize * 4,
        "GetImage 应返回整窗 BGRA"
    );
    let corner = &pixels[..4];
    assert!(
        corner[0] >= 20 && corner[1] >= 20 && corner[2] >= 20,
        "左上角应是控件背景色而非清屏色，实际 BGRA={corner:?}"
    );
    let nonzero = pixels.iter().filter(|byte| **byte != 0).count();
    assert!(nonzero > pixels.len() / 2, "读回画面几乎全黑");

    // 主题切换后 GPU 场景仍可提交，且计数继续增长。
    win.set_theme(theme::LIGHT).expect("切换主题");
    tree.invalidate_all();
    let before_theme = win.gpu_frames();
    win.render(&mut tree).expect("主题切换后 GPU render");
    assert_eq!(win.gpu_frames(), before_theme + 1);
    assert!(win.gpu_active(), "主题切换不得关闭 GPU 场景");
}

struct SolidLeaf {
    id: &'static str,
    color: Color,
    rect: Rect,
}

impl Widget for SolidLeaf {
    fn id(&self) -> &str {
        self.id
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

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(Rect::new(0.0, 0.0, W as f32, H as f32), self.color);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn build_solid(color: Color) -> UiTree {
    let mut tree = UiTree::new(Box::new(SolidLeaf {
        id: "solid-leaf",
        color,
        rect: Rect::ZERO,
    }));
    tree.layout(Size::new(W as f32, H as f32), &soft_for(W, H));
    tree.invalidate_all();
    tree
}

/// 多批次必须按各自实例切片绘制。GLES3 没有 D3D11 的 StartInstance；
/// 若后端忽略 `GpuBatch::start`，图片批次会把纹理套在前面的背景实例上。
#[test]
fn egl_gles3_draws_multiple_texture_batches_with_the_right_geometry() {
    std::env::set_var("Y901_RENDER_STATS", "1");
    std::env::remove_var("Y901_FORCE_SOFT");
    let _guard = SERVER_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let Some(mut win) = create_window(&d) else {
        return;
    };
    wait_for_viewable(&d, win.wid);

    let mut tree = UiTree::new(Box::new(ImageBatchLeaf {
        id: "image-batches",
        rect: Rect::ZERO,
        textures: None,
    }));
    tree.layout(Size::new(W as f32, H as f32), &soft_for(W, H));
    tree.invalidate_all();
    win.relayout(&mut tree);
    win.render(&mut tree).expect("render image batches");
    if !win.gpu_active() {
        skip(&format!(
            "EGL/GLES3 不可用：{}",
            win.gpu_error().unwrap_or("未知原因")
        ));
        return;
    }
    assert_eq!(win.gpu_error(), None);
    assert!(
        win.gpu_batches() >= 5,
        "背景/红图/中间条/蓝图/底条至少应形成 5 个批次，实际 {}",
        win.gpu_batches()
    );

    let (depth, pixels) = {
        let mut c = Connection::connect(&d).expect("连接");
        let result = c.get_image(win.wid, 0, 0, W, H).expect("GetImage");
        let _ = c.sync();
        result
    };
    assert!(depth == 24 || depth == 32, "X server depth 异常：{depth}");
    let px = |x: u16, y: u16| {
        let i = (y as usize * W as usize + x as usize) * 4;
        &pixels[i..i + 4]
    };
    let red = px(90, 110);
    let blue = px(320, 110);
    let mid = px(210, 110);
    assert!(
        red[2] > 170 && red[0] < 90 && red[1] < 90,
        "左侧图片应为红色，实际 BGRA={red:?}"
    );
    assert!(
        blue[0] > 170 && blue[2] < 90 && blue[1] < 90,
        "右侧图片应为蓝色，实际 BGRA={blue:?}"
    );
    assert!(
        mid[0] > 200 && mid[1] > 200 && mid[2] > 200,
        "中间条应为浅色，实际 BGRA={mid:?}"
    );
}

/// 同一进程内连续建窗/销毁必须能反复拿到 EGL surface。
///
/// EGL 的 current surface/context 在 destroy/terminate 后只是标记删除；
/// 若析构路径不调用 `eglReleaseThread`（或显式 NO_* 解绑），每个窗口都会
/// 泄漏一份 current 资源。第二个窗口开始会 `EGL_BAD_ALLOC`，重复更多次还会
/// 在 Mesa 清理路径挂起。窗口 XID 会跨连接复用（通常都是 0x200001），所以
/// 这个回归不依赖随机端口或窗口尺寸。
#[test]
fn egl_gles3_survives_sequential_window_recreation() {
    std::env::set_var("Y901_RENDER_STATS", "1");
    std::env::remove_var("Y901_FORCE_SOFT");
    let _guard = SERVER_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());

    const CYCLES: usize = 5;
    let mut rendered = 0;
    for cycle in 0..CYCLES {
        let Some(mut win) = create_window(&d) else {
            return;
        };
        wait_for_viewable(&d, win.wid);
        let mut tree = build();
        win.relayout(&mut tree);
        let outcome = win.render(&mut tree).expect("重复建窗 render");
        if !win.gpu_active() {
            skip(&format!(
                "EGL/GLES3 不可用：{}",
                win.gpu_error().unwrap_or("未知原因")
            ));
            return;
        }
        assert_eq!(outcome, RenderOutcome::Presented, "第 {cycle} 个窗口未上屏");
        assert_eq!(win.gpu_error(), None, "第 {cycle} 个窗口 GPU 错误");
        assert!(win.gpu_frames() > 0, "第 {cycle} 个窗口没有 GPU 帧");
        rendered += 1;
    }
    assert_eq!(rendered, CYCLES, "连续建窗后 GPU 路径提前失效");
}

/// 同线程两个窗口交替渲染时，每个窗口必须先绑定自己的 EGL context。
///
/// 场景：A 先画红色，B 再画蓝色（此时 B 是线程 current），随后 A 改成绿色再画。
/// 若 `submit` 不重新 `eglMakeCurrent`，A 的第二帧会落到 B 的 surface 上：
/// A 仍显示红色、B 变成绿色。读回两个窗口的中心像素即可稳定复现。
#[test]
fn egl_gles3_two_windows_do_not_render_into_each_others_surfaces() {
    std::env::set_var("Y901_RENDER_STATS", "1");
    std::env::remove_var("Y901_FORCE_SOFT");
    let _guard = SERVER_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let d = std::env::var("DISPLAY").unwrap_or_else(|_| ":99".to_string());
    let Some(mut a) = create_window(&d) else {
        return;
    };
    let Some(mut b) = create_window(&d) else {
        return;
    };
    wait_for_viewable(&d, a.wid);
    wait_for_viewable(&d, b.wid);
    // 两个窗口默认同位置，B 会完全遮住 A；XGetImage 对不可见窗口可能读到黑。
    // 把 B 移到右侧，让两个位置都有真实可读回的画面（Xvfb 无 WM，直接生效）。
    {
        let mut c = Connection::connect(&d).expect("连接");
        c.send(&encode_configure_window(
            b.wid,
            &[(ConfigureMask::X, 500), (ConfigureMask::Y, 0)],
        ))
        .expect("移动 B");
        let _ = c.sync();
    }

    let mut red = build_solid(Color::from_rgb8(220, 35, 35));
    a.relayout(&mut red);
    a.render(&mut red).expect("A 首帧");
    if !a.gpu_active() {
        skip(&format!(
            "EGL/GLES3 不可用：{}",
            a.gpu_error().unwrap_or("未知原因")
        ));
        return;
    }

    let mut blue = build_solid(Color::from_rgb8(35, 35, 220));
    b.relayout(&mut blue);
    b.render(&mut blue).expect("B 首帧");
    if !b.gpu_active() {
        skip(&format!(
            "EGL/GLES3 不可用：{}",
            b.gpu_error().unwrap_or("未知原因")
        ));
        return;
    }

    // 此时 B 是线程 current；A 的第二帧必须切回 A 的 context/surface。
    let mut green = build_solid(Color::from_rgb8(35, 220, 35));
    a.relayout(&mut green);
    a.render(&mut green).expect("A 第二帧");
    assert!(a.gpu_active() && b.gpu_active(), "双窗口 GPU 不得失效");
    assert_eq!(a.gpu_error(), None);
    assert_eq!(b.gpu_error(), None);

    let read_center = |wid: u32| {
        let mut c = Connection::connect(&d).expect("连接");
        let (depth, pixels) = c
            .get_image(wid, (W / 2) as i16, (H / 2) as i16, 1, 1)
            .expect("GetImage 中心像素");
        let _ = c.sync();
        assert!(depth == 24 || depth == 32, "X server depth 异常：{depth}");
        pixels
    };
    let a_px = read_center(a.wid);
    let b_px = read_center(b.wid);
    assert!(
        a_px[1] > 150 && a_px[0] < 100 && a_px[2] < 100,
        "A 第二帧应显示绿色，实际 BGRA={a_px:?}"
    );
    assert!(
        b_px[0] > 150 && b_px[1] < 100 && b_px[2] < 100,
        "B 应仍是蓝色，实际 BGRA={b_px:?}（A 的帧疑似画到了 B）"
    );
}
