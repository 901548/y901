//! Dependency-free framework micro-benchmarks.
//!
//! Run with `cargo bench -p y901 --bench framework` for the full pass, or
//! `cargo bench -p y901 --bench framework -- --smoke` for a fast CI sanity run.
//! Output is tab-separated: `name iterations total_ms us_per_op`.

#[cfg(not(target_arch = "wasm32"))]
mod bench {
    use std::hint::black_box;
    use std::time::Instant;

    use y901::render::font_engine::{rasterize_glyph, MyFontEngine};
    use y901::render::gpu::{GpuCanvas, GpuScene};
    use y901::render::soft::SoftBackend;
    use y901::ui::theme::{State, Theme};
    use y901::ui::{Color, Edges, Pos, Rect, RenderCtx, Role, Size, TextBuffer, TextStyle, UiTree};
    use y901::widgets::{Button, VerticalList};

    const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");
    const TEXT: &str = "The quick brown fox jumps over the lazy dog. 0123456789";
    const MIXED: &str = "The quick brown fox — مرحبا بالعالم — नमस्ते — 你好世界";

    fn cell() -> Size {
        Size::new(9.0, 18.0)
    }

    fn soft_headless(width: u32, height: u32) -> SoftBackend {
        let engine = MyFontEngine::new(LATIN.to_vec(), 16.0, cell()).expect("font fixture");
        SoftBackend::new_headless(width, height, Box::new(engine), cell()).expect("soft backend")
    }

    fn report(name: &str, iterations: u32, total_ms: f64) {
        let us_per_op = if iterations == 0 {
            0.0
        } else {
            total_ms * 1000.0 / f64::from(iterations)
        };
        println!("{name}\t{iterations}\t{total_ms:.3}\t{us_per_op:.3}");
    }

    fn run<F: FnMut()>(name: &str, iterations: u32, warmup: u32, mut body: F) {
        for _ in 0..warmup {
            body();
        }
        let start = Instant::now();
        for _ in 0..iterations {
            body();
        }
        report(name, iterations, start.elapsed().as_secs_f64() * 1000.0);
    }

    fn bench_layout(iterations: u32, warmup: u32) {
        let mut list = VerticalList::new("bench-root")
            .padding(Edges::all(8.0))
            .gap(4.0);
        for index in 0..100 {
            list = list.push(Box::new(Button::new(
                format!("bench-button-{index}"),
                format!("Button {index}"),
            )));
        }
        let mut tree = UiTree::new(Box::new(list));
        let metrics = soft_headless(16, 16);
        tree.layout(Size::new(1280.0, 800.0), &metrics);
        let viewport = Size::new(1280.0, 800.0);
        run("ui.layout.100_widgets", iterations, warmup, || {
            tree.layout(viewport, &metrics);
            black_box(&tree);
        });
    }

    fn bench_text_edit(iterations: u32, warmup: u32) {
        let mut buffer = TextBuffer::from_text(TEXT.repeat(4));
        run("ui.text_buffer.edit_undo", iterations, warmup, || {
            buffer.set_cursor(0);
            buffer.replace_text("benchmark ", 0, 0);
            buffer.move_word_right(false);
            buffer.replace_text("X", buffer.cursor(), buffer.cursor());
            buffer.undo();
            buffer.undo();
            black_box(buffer.text().len());
        });
    }

    fn bench_tree_update(iterations: u32, warmup: u32) {
        let mut list = VerticalList::new("bench-update-root")
            .padding(Edges::all(8.0))
            .gap(4.0);
        for index in 0..100 {
            list = list.push(Box::new(Button::new(
                format!("bench-update-button-{index}"),
                format!("Button {index}"),
            )));
        }
        let mut tree = UiTree::new(Box::new(list));
        let metrics = soft_headless(16, 16);
        tree.layout(Size::new(1280.0, 800.0), &metrics);
        let mut present = false;
        run("ui.tree.add_remove_1_of_100", iterations, warmup, || {
            if present {
                black_box(tree.remove_node("bench-update-extra"));
                present = false;
            } else {
                black_box(tree.add_node(
                    "bench-update-root",
                    Box::new(Button::new("bench-update-extra", "Extra")),
                ));
                present = true;
            }
        });
    }

    fn bench_glyph_raster(iterations: u32, warmup: u32) {
        let chars: Vec<char> = TEXT.chars().collect();
        run("render.glyph_raster.16px", iterations, warmup, || {
            let mut ink = 0u64;
            for &ch in &chars {
                if let Some(bitmap) = rasterize_glyph(LATIN, ch, 16.0) {
                    ink += bitmap.bearing_x as i64 as u64;
                    ink += bitmap.width as u64;
                }
            }
            black_box(ink);
        });
    }

    fn bench_glyph_cache(iterations: u32, warmup: u32) {
        let mut engine = MyFontEngine::new(LATIN.to_vec(), 16.0, cell()).expect("font fixture");
        for ch in TEXT.chars() {
            let _ = engine.glyph(ch);
        }
        run("render.glyph_cache_hit", iterations, warmup, || {
            let mut hits = 0u64;
            for ch in TEXT.chars() {
                if engine.glyph(ch).is_some() {
                    hits += 1;
                }
            }
            black_box(hits);
        });
    }

    fn bench_soft_primitives(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 512);
        let rects: Vec<Rect> = (0..256)
            .map(|index| {
                let x = (index % 16) as f32 * 32.0;
                let y = (index / 16) as f32 * 32.0;
                Rect::new(x, y, 28.0, 28.0)
            })
            .collect();
        let color = Color::rgba(0.2, 0.4, 0.8, 0.75);
        run("render.soft.fill_rect_256", iterations, warmup, || {
            soft.clear();
            for &rect in &rects {
                soft.fill_rect(rect, color);
            }
            black_box(soft.frame_hash());
        });
    }

    fn bench_soft_text(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 128);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        run("render.soft.draw_text", iterations, warmup, || {
            soft.clear();
            let advance = soft.draw_text(Pos::new(4.0, 4.0), TEXT, &style);
            black_box(advance);
        });
    }

    fn bench_gpu_scene(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 512);
        let mut scene = GpuScene::new(None);
        scene.set_viewport(512, 512);
        let color = Color::rgba(0.9, 0.3, 0.2, 0.8);
        run("render.gpu_scene.record_256", iterations, warmup, || {
            scene.begin_frame();
            {
                let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
                for index in 0..256 {
                    let x = (index % 16) as f32 * 32.0;
                    let y = (index / 16) as f32 * 32.0;
                    canvas.fill_rect(Rect::new(x, y, 28.0, 28.0), color);
                }
            }
            let meta = scene.finish(soft.font_engine_mut());
            black_box(meta.instance_count);
        });
    }

    fn bench_theme(iterations: u32, warmup: u32) {
        let theme = Theme::DARK;
        let roles = [
            Role::PANEL,
            Role::BUTTON,
            Role::TEXT_INPUT,
            Role::CHECKBOX,
            Role::SLIDER,
            Role::LIST,
            Role::TEXT,
            Role::WINDOW,
        ];
        let states = [
            State::Normal,
            State::Hovered,
            State::Pressed,
            State::Focused,
            State::Disabled,
        ];
        run("ui.theme.style_lookup_40", iterations, warmup, || {
            let mut sum = 0.0f32;
            for &role in &roles {
                for &state in &states {
                    let style = theme.style(role, state);
                    sum += style.radius + style.padding.left + style.fg.a;
                }
            }
            black_box(sum);
        });
    }

    #[cfg(feature = "shaping")]
    fn bench_shaping(iterations: u32, warmup: u32) {
        run("render.shape.mixed_sentence", iterations, warmup, || {
            let shaped = y901::render::text::shape_text_by_cluster(
                MIXED,
                16.0,
                |_| Some(0),
                |_| Some(LATIN),
            );
            black_box(shaped.map(|layout| layout.glyphs.len()));
        });
    }

    #[cfg(not(feature = "shaping"))]
    fn bench_shaping(iterations: u32, warmup: u32) {
        run("render.shape.disabled", iterations, warmup, || {
            black_box(MIXED.len());
        });
    }

    pub fn main() {
        let smoke = std::env::args().any(|arg| arg == "--smoke");
        let (iterations, warmup) = if smoke { (5, 2) } else { (200, 20) };
        println!("benchmark\titerations\ttotal_ms\tus_per_op");
        bench_layout(iterations, warmup);
        bench_text_edit(iterations, warmup);
        bench_tree_update(iterations, warmup);
        bench_glyph_raster(iterations, warmup);
        bench_glyph_cache(iterations, warmup);
        bench_soft_primitives(iterations, warmup);
        bench_soft_text(iterations, warmup);
        bench_gpu_scene(iterations, warmup);
        bench_theme(iterations, warmup);
        bench_shaping(iterations, warmup);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    bench::main();
}

#[cfg(target_arch = "wasm32")]
fn main() {
    println!("framework benchmarks are not supported on wasm32");
}
