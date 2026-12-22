//! Internal Windows UIA acceptance program.
//!
//! This is not a product demo: `scripts/uia-smoke.ps1` launches it with the
//! `a11y` feature enabled and drives the real window through Windows UI
//! Automation (the same automation surface Narrator consumes).

use std::time::{Duration, Instant};

use y901::prelude::*;
use y901::ui::{Command, Edges, Flex, FlexItem, Json};

const WINDOW_TITLE: &str = "Y901 A11y Smoke";

struct SmokeHost {
    started: Instant,
    lifetime: Duration,
    clicks: u32,
}

impl Host for SmokeHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn take_exit_request(&mut self) -> bool {
        self.started.elapsed() >= self.lifetime
    }

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, .. } = &cmd else {
            return false;
        };
        if name != "a11y.smoke.click" {
            return false;
        }
        self.clicks += 1;
        if let Some(label) = tree.node_as_mut::<TextLabel>("a11y-smoke-status") {
            label.set_text(format!("Clicks: {}", self.clicks));
        }
        tree.invalidate_all();
        true
    }
}

fn build() -> UiTree {
    let root = Flex::column("root")
        .background(Color::from_rgb8(12, 12, 16))
        .padding(Edges::all(24.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("a11y-smoke-status", "Clicks: 0").flex_item(FlexItem::height(28.0)),
        ))
        .push(Box::new(
            Button::new("a11y-smoke-button", "A11y Smoke Button")
                .on_click("a11y.smoke.click", Json::obj())
                .flex_item(FlexItem::height(36.0)),
        ))
        .push(Box::new(
            Checkbox::new("a11y-smoke-checkbox", "A11y Smoke Checkbox", false)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            TextInput::new("a11y-smoke-input")
                .label("A11y Smoke Input")
                .with_text("hello")
                .flex_item(FlexItem::height(36.0)),
        ))
        .push(Box::new(
            TextInput::new("a11y-smoke-password")
                .label("A11y Smoke Password")
                .password(true)
                .with_text("A11Y_SECRET_901")
                .flex_item(FlexItem::height(36.0)),
        ))
        .push(Box::new(
            Slider::new("a11y-smoke-slider", 0.4)
                .label("A11y Smoke Slider")
                .step(0.1)
                .flex_item(FlexItem::height(32.0)),
        ));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    if !cfg!(feature = "a11y") {
        return Err("a11y_smoke requires `--features a11y`".to_string());
    }
    let lifetime = std::env::var("Y901_A11Y_SMOKE_LIFETIME_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(60));
    let options = Options::new(WINDOW_TITLE, 520, 380).position(-3200, 80);
    y901::create_runtime().run(
        Box::new(SmokeHost {
            started: Instant::now(),
            lifetime,
            clicks: 0,
        }),
        Box::new(build),
        options,
    )
}
