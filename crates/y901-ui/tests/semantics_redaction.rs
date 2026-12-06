//! 敏感语义在 Debug 与 RPC 快照里都必须脱敏。
//!
//! 读屏/调试日志与 `get_tree` 是两条独立泄露面：只处理其中一条，密码或动作参数
//! 仍会从另一条漏出去。本文件同时钉住 `Semantics` 的 Debug 与非敏感对照。

use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Json, Rect, RenderCtx, Semantics, Size, TextMetrics,
    TextStyle, UiTree, Widget,
};

struct Metrics;

impl TextMetrics for Metrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Leaf {
    id: &'static str,
    rect: Rect,
    semantics: Semantics,
}

impl Widget for Leaf {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(120.0, 20.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &y901_ui::UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        self.semantics.clone()
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

fn sensitive_semantics() -> Semantics {
    Semantics::default()
        .label("Password")
        .value("hunter2")
        .description("hunter2 is the current password")
        .prop("action_args", r#"{"token":"hunter2"}"#)
        .state("value", "hunter2")
        .sensitive(true)
}

fn plain_semantics() -> Semantics {
    Semantics::default()
        .label("Visible")
        .value("visible-secret")
        .description("visible description")
        .prop("token", "visible-prop")
        .state("value", "visible-state")
}

#[test]
fn sensitive_semantics_debug_redacts_value_description_state_and_props() {
    let debug = format!("{:?}", sensitive_semantics());
    assert!(!debug.contains("hunter2"), "Debug 泄露了敏感值: {debug}");
    assert!(debug.contains("<redacted>"), "必须输出脱敏占位: {debug}");
    assert!(debug.contains("Password"), "非敏感标签应保持可读: {debug}");
}

#[test]
fn non_sensitive_semantics_debug_stays_readable() {
    let debug = format!("{:?}", plain_semantics());
    assert!(debug.contains("visible-secret"));
    assert!(debug.contains("visible description"));
    assert!(debug.contains("visible-prop"));
    assert!(debug.contains("visible-state"));
    assert!(!debug.contains("<redacted>"));
}

#[test]
fn snapshot_json_redacts_sensitive_nodes_but_keeps_plain_nodes() {
    let mut tree = UiTree::new(Box::new(Leaf {
        id: "secret",
        rect: Rect::ZERO,
        semantics: sensitive_semantics(),
    }));
    tree.layout(Size::new(200.0, 100.0), &Metrics);
    let json = tree.snapshot_json();
    assert_eq!(json.get("sensitive"), Some(&Json::Bool(true)));
    assert_eq!(json.get("value").and_then(Json::as_str), Some("<redacted>"));
    assert_eq!(
        json.get("description").and_then(Json::as_str),
        Some("<redacted>")
    );
    assert_eq!(json.get("props"), Some(&Json::obj()));
    assert_eq!(json.get("state"), Some(&Json::obj()));
    let dumped = json.dump();
    assert!(
        !dumped.contains("hunter2"),
        "RPC 快照泄露了敏感值: {dumped}"
    );

    let mut tree = UiTree::new(Box::new(Leaf {
        id: "plain",
        rect: Rect::ZERO,
        semantics: plain_semantics(),
    }));
    tree.layout(Size::new(200.0, 100.0), &Metrics);
    let json = tree.snapshot_json();
    assert_eq!(json.get("sensitive"), Some(&Json::Bool(false)));
    assert_eq!(
        json.get("value").and_then(Json::as_str),
        Some("visible-secret")
    );
    assert_eq!(
        json.get("description").and_then(Json::as_str),
        Some("visible description")
    );
    assert_eq!(
        json.get("props").and_then(|props| props.get("token")),
        Some(&Json::from("visible-prop"))
    );
}

#[test]
fn subscription_patches_redact_sensitive_values_and_state() {
    let mut tree = UiTree::new(Box::new(Leaf {
        id: "secret",
        rect: Rect::ZERO,
        semantics: sensitive_semantics(),
    }));
    tree.layout(Size::new(200.0, 100.0), &Metrics);
    assert!(tree.subscribe("secret", Duration::ZERO));

    tree.node_as_mut::<Leaf>("secret")
        .expect("sensitive leaf")
        .semantics = Semantics::default()
        .label("Password")
        .value("new-hunter2")
        .description("new hunter2 description")
        .state("value", "new-hunter2")
        .sensitive(true);

    let events = tree.poll_subscriptions(Instant::now() + Duration::from_secs(1));
    assert_eq!(events.len(), 1, "语义变化应产生一条 patch");
    let dumped = events[0].dump();
    assert!(
        !dumped.contains("new-hunter2"),
        "订阅 patch 泄露了敏感值: {dumped}"
    );
    assert!(
        !dumped.contains("new hunter2 description"),
        "订阅 patch 泄露了敏感描述: {dumped}"
    );
    assert!(
        dumped.contains("<redacted>"),
        "敏感 patch 必须显式标记脱敏: {dumped}"
    );
}
