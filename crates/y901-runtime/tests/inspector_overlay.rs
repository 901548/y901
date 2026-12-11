#![cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]

//! Inspector 与事件循环的接线契约：
//! - 快捷键、文本和指针输入在打开时不会到达业务 Host；
//! - Inspector 打开时后端确实收到 overlay；
//! - 再次按快捷键关闭后，下一帧明确收到 `None` 以清除旧像素。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use y901_runtime::debug::DebugProbe;
use y901_runtime::inspector::{InspectorOptions, InspectorOverlay};
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{Host, RawEvent};
use y901_ui::{Command, EventResult, Flex, Key, Modifiers, Size, TextMetrics, UiEvent, UiTree};

struct Metrics;

impl TextMetrics for Metrics {
    fn measure_text(&self, text: &str, _style: &y901_ui::TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &y901_ui::TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

#[derive(Default)]
struct Shared {
    overlays: Mutex<Vec<Option<(usize, usize)>>>,
    business_events: AtomicUsize,
    forced_render_stats: Mutex<Vec<bool>>,
}

struct ScriptedWindow {
    shared: Arc<Shared>,
    batches: VecDeque<Vec<RawEvent>>,
}

impl WindowBackend for ScriptedWindow {
    fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
        Some(
            self.batches
                .pop_front()
                .unwrap_or_else(|| vec![RawEvent::Close]),
        )
    }

    fn viewport(&self) -> (u32, u32) {
        (640, 480)
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(Size::new(640.0, 480.0), &Metrics);
    }

    fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
        Ok(RenderOutcome::Skipped)
    }

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }

    fn set_inspector_overlay(&mut self, overlay: Option<InspectorOverlay>) {
        self.shared
            .overlays
            .lock()
            .unwrap()
            .push(overlay.map(|overlay| (overlay.total_rows(), overlay.visible_rows())));
    }

    fn set_forced_render_stats(&mut self, enabled: bool) -> bool {
        self.shared
            .forced_render_stats
            .lock()
            .unwrap()
            .push(enabled);
        true
    }
}

struct CountingHost {
    shared: Arc<Shared>,
}

impl Host for CountingHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _command: Command) -> bool {
        false
    }

    fn event(&mut self, _tree: &mut UiTree, _event: &UiEvent) -> EventResult {
        self.shared.business_events.fetch_add(1, Ordering::SeqCst);
        EventResult::Ignored
    }
}

#[test]
fn inspector_toggles_without_leaking_input_and_clears_pixels_on_close() {
    let shared = Arc::new(Shared::default());
    let probe = DebugProbe::new();
    let captured = Arc::new(Mutex::new(None));
    probe.set_diagnostic_sink(Some(Arc::new({
        let captured = Arc::clone(&captured);
        move |json| *captured.lock().unwrap() = Some(json)
    })));
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .background(y901_ui::Color::from_rgb8(10, 10, 12))
            .push(Box::new(Flex::row("row"))),
    ));
    let mut window = ScriptedWindow {
        shared: Arc::clone(&shared),
        batches: VecDeque::from(vec![
            vec![
                RawEvent::KeyDown {
                    key: Key::Function(12),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::Char { c: 'x' },
                RawEvent::MouseDown {
                    x: 12.0,
                    y: 12.0,
                    button: y901_ui::MouseButton::Left,
                    mods: Modifiers::default(),
                },
            ],
            vec![RawEvent::KeyUp {
                key: Key::Function(12),
                mods: Modifiers::default(),
            }],
            vec![RawEvent::KeyDown {
                key: Key::Function(2),
                mods: Modifiers::default(),
                repeat: false,
            }],
            vec![RawEvent::KeyDown {
                key: Key::Function(12),
                mods: Modifiers::default(),
                repeat: false,
            }],
            vec![RawEvent::KeyUp {
                key: Key::Function(2),
                mods: Modifiers::default(),
            }],
            vec![RawEvent::KeyUp {
                key: Key::Function(12),
                mods: Modifiers::default(),
            }],
            vec![RawEvent::Close],
        ]),
    };
    let mut host = CountingHost {
        shared: Arc::clone(&shared),
    };

    y901_runtime::runtime::run_loop_with_debug_options(
        &mut window,
        &mut tree,
        &mut host,
        &probe,
        InspectorOptions::default(),
    )
    .expect("inspector run loop");

    let overlays = shared.overlays.lock().unwrap();
    assert!(
        overlays.len() >= 2,
        "expected at least open and close overlay updates: {overlays:?}"
    );
    let open = overlays[0].expect("first frame must publish an Inspector overlay");
    assert!(
        open.0 >= 2,
        "Inspector must export at least the root and child"
    );
    assert!(open.1 >= 1);
    assert!(
        overlays.iter().any(Option::is_none),
        "closing Inspector must publish None so the backend repaints old pixels"
    );
    assert_eq!(
        shared.business_events.load(Ordering::SeqCst),
        0,
        "open Inspector must consume text/pointer input before the business Host"
    );
    let forced = shared.forced_render_stats.lock().unwrap();
    assert!(
        forced.contains(&true),
        "打开 Inspector 必须强制后端统计采样: {forced:?}"
    );
    assert!(
        forced.contains(&false),
        "关闭 Inspector 必须恢复到 probe 的原值 false: {forced:?}"
    );

    let bundle = captured
        .lock()
        .unwrap()
        .clone()
        .expect("F2 export must produce a diagnostic bundle");
    assert_eq!(
        bundle.get("schemaVersion").and_then(y901_ui::Json::as_f64),
        Some(1.0)
    );
    assert_eq!(
        bundle
            .get("privacy")
            .and_then(|privacy| privacy.get("textIncluded"))
            .and_then(y901_ui::Json::as_bool),
        Some(false)
    );
    assert!(bundle.get("tree").is_some());
    assert!(bundle.get("actionTrace").is_some());
}
