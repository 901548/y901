//! Dependency-free framework micro-benchmarks.
//!
//! Run with `cargo bench -p y901 --bench framework` for the full pass, or
//! `cargo bench -p y901 --bench framework -- --smoke` for a fast CI sanity run.
//! Timing output is tab-separated: `name iterations total_ms us_per_op`.
//! A final `memory_metric value unit` section reports exact buffers owned by
//! the standard benchmark fixture; it is not process RSS.

#[cfg(not(target_arch = "wasm32"))]
mod bench {
    use std::hint::black_box;
    use std::time::Instant;

    use y901::render::font_engine::{rasterize_glyph, MyFontEngine};
    use y901::render::gpu::{GpuCanvas, GpuScene};
    use y901::render::soft::SoftBackend;
    use y901::ui::theme::{State, Theme};
    use y901::ui::{
        Color, Edges, Modifiers, Pos, ProportionalEngine, Rect, RenderCtx, Role, Size, TextBuffer,
        TextStyle, UiEvent, UiTree,
    };
    use y901::widgets::{Button, ListView, VerticalList};

    const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");
    const TEXT: &str = "The quick brown fox jumps over the lazy dog. 0123456789";
    const MIXED: &str = "The quick brown fox — مرحبا بالعالم — नमस्ते — 你好世界";
    const ACCENTED: &str = "ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖØÙÚÛÜÝÞß";
    const FULL_WIDGET_SCALES: &[usize] = &[100, 1_000, 5_000, 10_000, 20_000, 50_000];
    const SMOKE_WIDGET_SCALES: &[usize] = &[100, 1_000];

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

    fn widget_scales(smoke: bool) -> &'static [usize] {
        if smoke {
            SMOKE_WIDGET_SCALES
        } else {
            FULL_WIDGET_SCALES
        }
    }

    fn scale_budget(count: usize, iterations: u32, warmup: u32) -> (u32, u32) {
        let (divisor, max_iterations, max_warmup) = match count {
            0..=100 => (1, u32::MAX, 2),
            101..=1_000 => (2, 100, 2),
            1_001..=5_000 => (10, 20, 1),
            5_001..=10_000 => (20, 10, 1),
            10_001..=25_000 => (40, 5, 0),
            _ => (80, 3, 0),
        };
        let iterations = (iterations / divisor).max(1).min(max_iterations);
        (iterations, warmup.min(max_warmup))
    }

    fn button_tree(count: usize, prefix: &str) -> UiTree {
        let mut list = VerticalList::new(format!("{prefix}-root"))
            .padding(Edges::all(8.0))
            .gap(4.0);
        for index in 0..count {
            list = list.push(Box::new(Button::new(
                format!("{prefix}-{index}"),
                format!("Button {index}"),
            )));
        }
        UiTree::new(Box::new(list))
    }

    fn center(rect: Rect) -> Pos {
        Pos::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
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

    fn bench_layout_reflow(iterations: u32, warmup: u32) {
        let mut list = VerticalList::new("bench-reflow-root")
            .padding(Edges::all(8.0))
            .gap(4.0);
        for index in 0..100 {
            list = list.push(Box::new(Button::new(
                format!("bench-reflow-button-{index}"),
                format!("Button {index}"),
            )));
        }
        let mut tree = UiTree::new(Box::new(list));
        let metrics = soft_headless(16, 16);
        let viewports = [Size::new(1280.0, 800.0), Size::new(1279.0, 800.0)];
        let mut flip = false;
        run(
            "ui.layout.100_widgets.width_change",
            iterations,
            warmup,
            || {
                let viewport = viewports[usize::from(flip)];
                flip = !flip;
                tree.layout(viewport, &metrics);
                black_box(&tree);
            },
        );
    }

    fn bench_layout_scales(iterations: u32, warmup: u32, smoke: bool) {
        let metrics = soft_headless(16, 16);
        let viewport = Size::new(1280.0, 800.0);
        let alternate = Size::new(1279.0, 800.0);
        for &count in widget_scales(smoke) {
            let (iters, warm) = scale_budget(count, iterations, warmup);
            let mut tree = button_tree(count, "bench-layout");
            tree.layout(viewport, &metrics);

            run(&format!("ui.layout.{count}.cached"), iters, warm, || {
                tree.layout(viewport, &metrics);
                black_box(&tree);
            });
            run(&format!("ui.layout.{count}.cold"), iters, warm, || {
                tree.clear_layout_cache();
                tree.layout(viewport, &metrics);
                black_box(&tree);
            });

            let mut flip = false;
            run(
                &format!("ui.layout.{count}.width_change"),
                iters,
                warm,
                || {
                    flip = !flip;
                    let next = if flip { alternate } else { viewport };
                    tree.layout(next, &metrics);
                    black_box(&tree);
                },
            );
        }
    }

    fn bench_render_scales(iterations: u32, warmup: u32, smoke: bool) {
        let viewport = Size::new(512.0, 512.0);
        let mut soft = soft_headless(512, 512);
        for &count in widget_scales(smoke) {
            let (iters, warm) = scale_budget(count, iterations, warmup);
            let mut tree = button_tree(count, "bench-render");
            tree.layout(viewport, &soft);
            tree.invalidate_all();
            tree.render(&mut soft);

            let target_id = "bench-render-1";
            let target_rect = tree.rect_of(target_id).expect("benchmark button rect");
            assert!(
                !target_rect.is_empty(),
                "partial-render benchmark target must be visible"
            );

            run(&format!("ui.render.full.{count}"), iters, warm, || {
                tree.invalidate_all();
                tree.render(&mut soft);
                black_box(soft.pixels()[0]);
            });
            run(&format!("ui.render.partial.{count}"), iters, warm, || {
                tree.invalidate(target_id);
                tree.render(&mut soft);
                black_box(soft.pixels()[0]);
            });
        }
    }

    fn bench_update_scales(iterations: u32, warmup: u32, smoke: bool) {
        let viewport = Size::new(512.0, 512.0);
        let mut soft = soft_headless(512, 512);
        for &count in widget_scales(smoke) {
            let (iters, warm) = scale_budget(count, iterations, warmup);
            let mut tree = button_tree(count, "bench-update");
            tree.layout(viewport, &soft);
            tree.invalidate_all();
            tree.render(&mut soft);

            let target_id = "bench-update-0";
            let other_id = "bench-update-1";
            let target_rect = tree.rect_of(target_id).expect("first button rect");
            let other_rect = tree.rect_of(other_id).expect("second button rect");
            let positions = [center(target_rect), center(other_rect)];
            let mut flip = false;
            run(
                &format!("ui.event.pointer_move.{count}"),
                iters,
                warm,
                || {
                    flip = !flip;
                    let pos = positions[usize::from(flip)];
                    let outcome = tree.dispatch_event(&UiEvent::MouseMove { pos });
                    black_box(outcome);
                },
            );

            tree.invalidate_all();
            tree.render(&mut soft);
            let mut selected = false;
            run(
                &format!("ui.update.single_state.{count}"),
                iters,
                warm,
                || {
                    selected = !selected;
                    let on = selected;
                    tree.with_node_state_mut(target_id, &mut |node| {
                        if let Some(any) = node.as_any_mut() {
                            if let Some(button) = any.downcast_mut::<Button>() {
                                button.set_selected(on);
                            }
                        }
                    });
                    tree.render(&mut soft);
                    black_box(soft.pixels()[0]);
                },
            );

            let batch = count.min(100);
            let ids: Vec<String> = (0..batch)
                .map(|index| format!("bench-update-{index}"))
                .collect();
            let mut bulk_on = false;
            run(
                &format!("ui.update.bulk_{batch}.{count}"),
                iters,
                warm,
                || {
                    bulk_on = !bulk_on;
                    let on = bulk_on;
                    for id in &ids {
                        tree.with_node_state_mut(id, &mut |node| {
                            if let Some(any) = node.as_any_mut() {
                                if let Some(button) = any.downcast_mut::<Button>() {
                                    button.set_selected(on);
                                }
                            }
                        });
                    }
                    tree.render(&mut soft);
                    black_box(soft.pixels()[0]);
                },
            );
        }
    }

    fn bench_scroll_list(iterations: u32, warmup: u32, smoke: bool) {
        let viewport = Size::new(512.0, 512.0);
        let mut soft = soft_headless(512, 512);
        let row_counts: &[usize] = if smoke { &[1_000] } else { &[10_000, 100_000] };
        for &rows in row_counts {
            let (iters, warm) = if smoke {
                (iterations, warmup)
            } else if rows >= 100_000 {
                ((iterations / 20).max(1), warmup.min(1))
            } else {
                ((iterations / 10).max(1), warmup.min(2))
            };
            let list = ListView::new("bench-scroll", 24.0)
                .label("Benchmark virtual list")
                .len(rows)
                .painter(|index, rect, ctx| {
                    let shade = 0.18 + (index % 5) as f32 * 0.03;
                    ctx.fill_rect(rect, Color::rgba(shade, 0.34, 0.62, 0.8));
                });
            let mut tree = UiTree::new(Box::new(list));
            tree.layout(viewport, &soft);
            tree.invalidate_all();
            tree.render(&mut soft);
            let mut direction = -1.0f32;
            run(&format!("ui.scroll.list_{rows}_rows"), iters, warm, || {
                let event = UiEvent::Wheel {
                    delta: direction * 120.0,
                    pos: Pos::new(256.0, 256.0),
                    mods: Modifiers::default(),
                };
                let outcome = tree.dispatch_event(&event);
                tree.layout(viewport, &soft);
                tree.render(&mut soft);
                direction = -direction;
                black_box(outcome);
                black_box(soft.pixels()[0]);
            });
        }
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

    fn bench_soft_long_text(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 256);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        let long_text = TEXT.repeat(8);
        run("render.soft.draw_text_long", iterations, warmup, || {
            soft.clear();
            let advance = soft.draw_text(Pos::new(4.0, 4.0), &long_text, &style);
            black_box(advance);
        });
    }

    fn bench_soft_frames(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 512);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        let rects: Vec<Rect> = (0..64)
            .map(|index| {
                let x = (index % 8) as f32 * 60.0 + 8.0;
                let y = (index / 8) as f32 * 56.0 + 8.0;
                Rect::new(x, y, 44.0, 36.0)
            })
            .collect();
        run("render.soft.frame_512x512", iterations, warmup, || {
            soft.clear();
            for (index, &rect) in rects.iter().enumerate() {
                let red = 0.25 + (index % 7) as f32 * 0.1;
                soft.fill_rect(rect, Color::rgba(red, 0.4, 0.8, 0.65));
            }
            let advance = soft.draw_text(Pos::new(12.0, 12.0), TEXT, &style);
            black_box(advance);
            black_box(soft.pixels()[0]);
        });

        let dirty = Rect::new(224.0, 224.0, 64.0, 64.0);
        run("render.soft.dirty_frame_64x64", iterations, warmup, || {
            soft.clear_rects(&[dirty]);
            soft.push_clip(dirty);
            for &rect in &rects {
                soft.fill_rect(rect, Color::rgba(0.2, 0.4, 0.8, 0.75));
            }
            let advance = soft.draw_text(Pos::new(224.0, 224.0), TEXT, &style);
            soft.pop_clip();
            black_box(advance);
            black_box(soft.pixels()[0]);
        });
    }

    fn bench_text_layout_cache(iterations: u32, warmup: u32) {
        let soft = soft_headless(512, 128);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        let engine = ProportionalEngine::new(&soft).with_cache_capacity(64);
        let initial = engine.layout_shared(MIXED, &style, 480.0);
        black_box(initial.lines.len());
        run(
            "render.text_layout_cache_hit.mixed",
            iterations,
            warmup,
            || {
                let layout = engine.layout_shared(MIXED, &style, 480.0);
                black_box(layout.lines.len());
            },
        );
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

    fn bench_gpu_scene_text(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 512);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        let long_text = TEXT.repeat(4);
        let mut scene = GpuScene::new(None);
        scene.set_viewport(512, 512);
        run("render.gpu_scene.text_long", iterations, warmup, || {
            scene.begin_frame();
            {
                let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
                canvas.begin_frame();
                canvas.draw_text(Pos::new(8.0, 8.0), &long_text, &style);
            }
            let meta = scene.finish(soft.font_engine_mut());
            black_box(meta.instance_count);
        });
    }

    fn bench_gpu_upload_stage(iterations: u32, warmup: u32) {
        let mut soft = soft_headless(512, 512);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        let mut scene = GpuScene::new(None);
        scene.set_viewport(512, 512);
        // The first frame consumes the engine's initial full-atlas reset.
        {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.draw_text(Pos::new(8.0, 8.0), TEXT, &style);
        }
        let initial = scene.finish(soft.font_engine_mut());
        assert!(
            initial.atlas_reset,
            "fresh font engine must request an initial full atlas upload"
        );
        {
            let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas.begin_frame();
            canvas.draw_text(Pos::new(8.0, 8.0), ACCENTED, &style);
        }
        let meta = scene.finish(soft.font_engine_mut());
        assert!(
            !meta.atlas_updates.is_empty(),
            "GPU upload benchmark requires at least one dirty glyph atlas update"
        );
        let updates = meta.atlas_updates;
        let (atlas, atlas_size) = soft.font_atlas();
        let patch_bytes: usize = updates
            .iter()
            .map(|update| update.w as usize * update.h as usize * 4)
            .sum();
        let mut staging = Vec::with_capacity(patch_bytes);
        run(
            "render.gpu_upload.d3d_atlas_patch_stage",
            iterations,
            warmup,
            || {
                staging.clear();
                for update in &updates {
                    let row_bytes = update.w as usize * 4;
                    for row in 0..update.h as usize {
                        let start = (((update.y as usize + row) * atlas_size as usize)
                            + update.x as usize)
                            * 4;
                        staging.extend_from_slice(&atlas[start..start + row_bytes]);
                    }
                }
                black_box(staging.len());
            },
        );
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

    fn report_memory() {
        let mut soft = soft_headless(512, 512);
        let style = TextStyle {
            fg: Color::WHITE,
            size: Some(16.0),
            ..TextStyle::default()
        };
        let _ = soft.draw_text(Pos::new(8.0, 8.0), TEXT, &style);
        let framebuffer_bytes = soft.pixels().len();
        let (atlas, atlas_size) = soft.font_atlas();
        let atlas_bytes = atlas.len();

        let mut glyphs = MyFontEngine::new(LATIN.to_vec(), 16.0, cell()).expect("font fixture");
        for ch in TEXT.chars() {
            let _ = glyphs.glyph(ch);
        }
        let layout_engine = ProportionalEngine::new(&soft).with_cache_capacity(64);
        let _ = layout_engine.layout_shared(TEXT, &style, 480.0);

        println!();
        println!("memory_metric\tvalue\tunit");
        println!(
            "soft.framebuffer_{}x{}\t{}\tbytes",
            soft.width(),
            soft.height(),
            framebuffer_bytes
        );
        println!("soft.glyph_atlas_{atlas_size}x{atlas_size}\t{atlas_bytes}\tbytes");
        println!(
            "soft.defined_buffers_total\t{}\tbytes",
            framebuffer_bytes + atlas_bytes
        );
        println!(
            "fixture.glyph_cache_entries\t{}\titems",
            glyphs.glyph_count()
        );
        println!(
            "fixture.glyph_atlas_occupancy_ppm\t{}\tppm",
            (glyphs.occupancy() * 1_000_000.0).round() as u64
        );
        println!(
            "fixture.text_layout_cache_entries\t{}\titems",
            layout_engine.cached_layout_count()
        );
    }

    pub fn main() {
        let smoke = std::env::args().any(|arg| arg == "--smoke");
        let (iterations, warmup) = if smoke { (5, 2) } else { (200, 20) };
        println!("benchmark\titerations\ttotal_ms\tus_per_op");
        bench_layout(iterations, warmup);
        bench_layout_reflow(iterations, warmup);
        bench_layout_scales(iterations, warmup, smoke);
        bench_text_edit(iterations, warmup);
        bench_tree_update(iterations, warmup);
        bench_render_scales(iterations, warmup, smoke);
        bench_update_scales(iterations, warmup, smoke);
        bench_scroll_list(iterations, warmup, smoke);
        bench_glyph_raster(iterations, warmup);
        bench_glyph_cache(iterations, warmup);
        bench_soft_primitives(iterations, warmup);
        bench_soft_text(iterations, warmup);
        bench_soft_long_text(iterations, warmup);
        bench_soft_frames(iterations, warmup);
        bench_text_layout_cache(iterations, warmup);
        bench_gpu_scene(iterations, warmup);
        bench_gpu_scene_text(iterations, warmup);
        bench_gpu_upload_stage(iterations, warmup);
        bench_theme(iterations, warmup);
        bench_shaping(iterations, warmup);
        report_memory();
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
