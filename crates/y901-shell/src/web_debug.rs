//! Web 开发者快照的跨宿主合并层。
//!
//! `UiTree::debug_snapshot_json()` 提供通用只读诊断字段；Web 入口还需要保留
//! `focusOrderLen`、`tickSubscribers`、`dirtyFull`、`dirtyRects` 等既有兼容字段。
//! 本模块只做 JSON 合并，不执行布局、渲染或事件派发，因此可在主机测试中验证。

use y901_ui::{Command, Json, Key, Modifiers, UiEvent, UiTree};

/// Legacy host trace 的事件元数据。
///
/// 这里只允许产生可公开诊断的元数据；`Action::args` 只取顶层形状/数量，
/// `Text`/`Compose` 只取字符数，`Key::Char` 与 `Key::Unknown` 不保留载荷。
pub(crate) fn event_trace_metadata(ev: &UiEvent) -> Option<(String, String)> {
    match ev {
        UiEvent::Key { key, modifiers } => Some(("key".into(), key_trace_detail(*key, *modifiers))),
        UiEvent::KeyRepeat { key, modifiers } => {
            Some(("key_repeat".into(), key_trace_detail(*key, *modifiers)))
        }
        UiEvent::KeyUp { key, modifiers } => {
            Some(("key_up".into(), key_trace_detail(*key, *modifiers)))
        }
        UiEvent::Text(text) => Some(("text".into(), format!("chars={}", text.chars().count()))),
        UiEvent::Compose(text) => {
            Some(("compose".into(), format!("chars={}", text.chars().count())))
        }
        UiEvent::FileDrop { paths, files, pos } => Some((
            "file_drop".into(),
            format!(
                "files={} paths={} at {:.1},{:.1}",
                files.len(),
                paths.len(),
                pos.x,
                pos.y
            ),
        )),
        UiEvent::Wheel { delta, pos, mods } => Some((
            "wheel".into(),
            format!(
                "delta={delta:.2} at {:.1},{:.1} modifiers={}",
                pos.x,
                pos.y,
                trace_modifiers(*mods)
            ),
        )),
        UiEvent::MouseDown { pos, button, .. } => Some((
            "mouse_down".into(),
            format!("{button:?} at {:.1},{:.1}", pos.x, pos.y),
        )),
        UiEvent::MouseUp { pos, button, .. } => Some((
            "mouse_up".into(),
            format!("{button:?} at {:.1},{:.1}", pos.x, pos.y),
        )),
        UiEvent::MouseEnter => Some(("mouse_enter".into(), String::new())),
        UiEvent::MouseLeave => Some(("mouse_leave".into(), String::new())),
        UiEvent::Focus(on) => Some(("focus".into(), format!("on={on}"))),
        UiEvent::Resize => Some(("resize".into(), String::new())),
        UiEvent::Action { name, args } => Some((name.clone(), args_shape(args))),
        UiEvent::MouseMove { .. } | UiEvent::Tick => None,
    }
}

/// Legacy host trace 的命令元数据。
///
/// `Command::Node` 只保留目标 id，`Command::App` 只保留命令名；两者的 args
/// 都不读取、不格式化。
pub(crate) fn command_trace_metadata(cmd: &Command) -> (String, String) {
    match cmd {
        Command::Node { target, action, .. } => (action.clone(), format!("target={target}")),
        Command::App { name, .. } => (name.clone(), String::new()),
    }
}

/// 将可打印字符键降级为固定类别，避免诊断 trace 记录输入内容。
pub(crate) fn trace_key_label(key: Key) -> &'static str {
    match key {
        Key::Char(_) => "char",
        Key::Enter => "enter",
        Key::Escape => "escape",
        Key::Backspace => "backspace",
        Key::Tab => "tab",
        Key::Delete => "delete",
        Key::Up => "up",
        Key::Down => "down",
        Key::Left => "left",
        Key::Right => "right",
        Key::Home => "home",
        Key::End => "end",
        Key::PageUp => "page_up",
        Key::PageDown => "page_down",
        Key::Function(_) => "function",
        Key::Unknown => "unknown",
    }
}

fn key_trace_detail(key: Key, modifiers: Modifiers) -> String {
    match key {
        Key::Char(_) | Key::Unknown => format!("key={}", trace_key_label(key)),
        _ => format!(
            "key={} modifiers={}",
            trace_key_label(key),
            trace_modifiers(modifiers)
        ),
    }
}

fn trace_modifiers(modifiers: Modifiers) -> String {
    let mut names = Vec::new();
    if modifiers.shift {
        names.push("shift");
    }
    if modifiers.ctrl {
        names.push("ctrl");
    }
    if modifiers.alt {
        names.push("alt");
    }
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join("+")
    }
}

fn args_shape(args: &Json) -> String {
    let shape = match args {
        Json::Null => "null".to_string(),
        Json::Bool(_) => "bool".to_string(),
        Json::Num(_) => "number".to_string(),
        Json::Str(_) => "string".to_string(),
        Json::Arr(items) => format!("array:{}", items.len()),
        Json::Obj(fields) => format!("object:{}", fields.len()),
    };
    format!("args={shape}")
}

/// 把 Web 兼容字段合并进 `UiTree` 的只读调试快照。
pub(crate) fn tree_summary_with_compat(tree: &UiTree) -> Json {
    let snapshot = tree.debug_snapshot_json();
    let dirty = tree.dirty();
    let compatibility = Json::obj()
        // 旧 Web 摘要在无焦点时是空字符串；保留该形状，避免已有诊断脚本
        // 从 `typeof focus === "string"` 变成 `object`。
        .set("focus", tree.focus().unwrap_or_default())
        .set("focusOrderLen", tree.focus_order_len())
        .set("tickSubscribers", tree.tick_subscribers())
        .set("dirtyFull", dirty.is_full())
        .set("dirtyRects", dirty.len());
    merge_object_fields(snapshot, compatibility)
}

/// 合并两个对象；同名键原位替换，绝不追加重复键。
fn merge_object_fields(base: Json, overlay: Json) -> Json {
    let Json::Obj(mut merged) = base else {
        return overlay;
    };
    let Json::Obj(extra) = overlay else {
        return Json::Obj(merged);
    };
    for (key, value) in extra {
        if let Some((_, existing)) = merged.iter_mut().find(|(name, _)| name == &key) {
            *existing = value;
        } else {
            merged.push((key, value));
        }
    }
    Json::Obj(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{Flex, FlexItem, PopupHosting, Rect, Size, TextMetrics, TextStyle, UiEvent};
    use y901_widgets::Button;

    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn sample_tree() -> UiTree {
        let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(
            Button::new("save", "Save").flex_item(FlexItem::height(24.0)),
        ))));
        tree.layout(Size::new(320.0, 200.0), &Mono);
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
        assert!(tree.open_popup(
            Box::new(Button::new("menu", "Menu")),
            Rect::new(300.0, 180.0, 20.0, 10.0)
        ));
        tree.layout(Size::new(320.0, 200.0), &Mono);
        assert!(
            tree.native_popup_stack().is_some(),
            "sample popup should be clipped into the native suffix"
        );
        assert!(tree.set_focus(Some("save".to_string())).is_ok());
        tree.invalidate_rect(Rect::new(8.0, 12.0, 24.0, 20.0));
        tree
    }

    fn number(json: &Json, key: &str) -> f64 {
        json.get(key)
            .and_then(Json::as_f64)
            .unwrap_or_else(|| panic!("missing numeric field {key}: {}", json.dump()))
    }

    fn object<'a>(json: &'a Json, key: &str) -> &'a Json {
        json.get(key)
            .unwrap_or_else(|| panic!("missing object field {key}: {}", json.dump()))
    }

    #[test]
    fn merged_tree_keeps_legacy_and_ui_debug_fields() {
        let tree = sample_tree();
        let summary = tree_summary_with_compat(&tree);
        let parsed = Json::parse(&summary.dump()).expect("merged summary must be valid JSON");
        assert_eq!(parsed, summary);

        for key in [
            "focusOrderLen",
            "tickSubscribers",
            "dirtyFull",
            "dirtyRects",
            "nodeCount",
            "focus",
            "hovered",
            "dirty",
            "popups",
            "nativeStack",
            "actionTrace",
            "duplicateIds",
            "semanticRevision",
            "viewport",
        ] {
            assert!(
                summary.get(key).is_some(),
                "merged tree is missing {key}: {}",
                summary.dump()
            );
        }

        assert_eq!(summary.get("focus").and_then(Json::as_str), Some("save"));
        assert_eq!(
            summary.get("focusOrderLen").and_then(Json::as_f64),
            Some(tree.focus_order_len() as f64)
        );
        assert_eq!(
            summary.get("tickSubscribers").and_then(Json::as_f64),
            Some(tree.tick_subscribers() as f64)
        );
        assert!(number(object(&summary, "dirty"), "area") >= 0.0);
        let Json::Arr(popups) = object(&summary, "popups") else {
            panic!("popups must be an array: {}", summary.dump());
        };
        assert_eq!(popups.len(), 1);
        assert_eq!(popups[0].get("id").and_then(Json::as_str), Some("menu"));
        assert!(object(&summary, "nativeStack").get("generation").is_some());
        let action_trace = object(&summary, "actionTrace");
        assert_eq!(
            action_trace.get("enabled").and_then(Json::as_bool),
            Some(false)
        );
        assert_eq!(
            action_trace.get("capacity").and_then(Json::as_f64),
            Some(0.0)
        );
    }

    #[test]
    fn web_tree_summary_exposes_enabled_and_disabled_action_trace() {
        let mut tree = sample_tree();
        tree.debug_set_trace_enabled(true);
        let _ = tree.dispatch_to(
            "save",
            &UiEvent::Action {
                name: "trace_probe".to_string(),
                args: Json::obj().set("secret", "ACTION_TRACE_SECRET_901"),
            },
        );

        let enabled = tree_summary_with_compat(&tree);
        let trace = object(&enabled, "actionTrace");
        assert_eq!(trace.get("enabled").and_then(Json::as_bool), Some(true));
        assert_eq!(trace.get("entryCount").and_then(Json::as_f64), Some(1.0));
        let Json::Arr(items) = object(trace, "entries") else {
            panic!("actionTrace.entries must be an array");
        };
        assert_eq!(
            items[0].get("actionName").and_then(Json::as_str),
            Some("trace_probe")
        );
        assert!(!trace.dump().contains("ACTION_TRACE_SECRET_901"));

        tree.debug_set_trace_enabled(false);
        let disabled = tree_summary_with_compat(&tree);
        let trace = object(&disabled, "actionTrace");
        assert_eq!(trace.get("enabled").and_then(Json::as_bool), Some(false));
        assert_eq!(trace.get("capacity").and_then(Json::as_f64), Some(0.0));
    }

    #[test]
    fn merge_replaces_same_key_without_duplicate_entries() {
        let base = Json::obj()
            .set("nodeCount", 1usize)
            .set("dirty", Json::obj().set("area", 10.0));
        let overlay = Json::obj()
            .set("nodeCount", 2usize)
            .set("focusOrderLen", 3usize);
        let Json::Obj(fields) = merge_object_fields(base, overlay) else {
            panic!("merge must return an object");
        };

        assert_eq!(
            fields.iter().filter(|(key, _)| key == "nodeCount").count(),
            1
        );
        assert_eq!(
            fields
                .iter()
                .find(|(key, _)| key == "nodeCount")
                .map(|(_, value)| value.as_f64()),
            Some(Some(2.0))
        );
        assert_eq!(
            fields
                .iter()
                .find(|(key, _)| key == "dirty")
                .and_then(|(_, value)| value.get("area"))
                .and_then(Json::as_f64),
            Some(10.0)
        );
    }

    #[test]
    fn empty_focus_keeps_legacy_empty_string_shape() {
        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(Button::new("save", "Save"))),
        ));
        tree.layout(Size::new(320.0, 200.0), &Mono);
        let summary = tree_summary_with_compat(&tree);
        assert_eq!(summary.get("focus").and_then(Json::as_str), Some(""));
    }

    #[test]
    fn merged_read_does_not_change_focus_dirty_or_native_generation() {
        let tree = sample_tree();
        let focus_before = tree.focus().map(str::to_string);
        let hovered_before = tree.hovered().map(str::to_string);
        let dirty_before = tree.dirty();
        let dirty_full = dirty_before.is_full();
        let dirty_len = dirty_before.len();
        let dirty_rects = dirty_before.rects().to_vec();
        let tree_before = tree.debug_snapshot_json();
        let generation_before = number(object(&tree_before, "nativeStack"), "generation");

        let first = tree_summary_with_compat(&tree);
        let second = tree_summary_with_compat(&tree);
        assert_eq!(first, second, "repeated reads must be idempotent");

        let tree_after = tree.debug_snapshot_json();
        assert_eq!(tree_before, tree_after);
        assert_eq!(tree.focus(), focus_before.as_deref());
        assert_eq!(tree.hovered(), hovered_before.as_deref());
        assert_eq!(tree.dirty().is_full(), dirty_full);
        assert_eq!(tree.dirty().len(), dirty_len);
        assert_eq!(tree.dirty().rects(), dirty_rects.as_slice());
        assert_eq!(
            number(object(&tree_after, "nativeStack"), "generation"),
            generation_before
        );
        assert!(
            generation_before > 0.0,
            "sample tree should exercise a committed native generation"
        );
        assert_eq!(first.get("dirty"), tree_before.get("dirty"));
        assert_eq!(first.get("popups"), tree_before.get("popups"));
        assert_eq!(first.get("nativeStack"), tree_before.get("nativeStack"));
    }

    #[test]
    fn host_event_trace_never_exposes_action_or_key_payloads() {
        let action = UiEvent::Action {
            name: "save".to_string(),
            args: Json::obj()
                .set("secret", "EVENT_SECRET_901")
                .set("nested", Json::obj().set("secret", "EVENT_SECRET_901")),
        };
        let (name, detail) = event_trace_metadata(&action).expect("action should be traced");
        assert_eq!(name, "save");
        assert_eq!(detail, "args=object:2");
        assert!(!format!("{name} {detail}").contains("EVENT_SECRET_901"));

        let string_action = UiEvent::Action {
            name: "save".to_string(),
            args: Json::Str("EVENT_SECRET_901".to_string()),
        };
        let (_, detail) =
            event_trace_metadata(&string_action).expect("string action should be traced");
        assert_eq!(detail, "args=string");
        assert!(!detail.contains("EVENT_SECRET_901"));

        let text = UiEvent::Text("EVENT_SECRET_901".to_string());
        let (_, detail) = event_trace_metadata(&text).expect("text should be traced");
        assert_eq!(
            detail,
            format!("chars={}", "EVENT_SECRET_901".chars().count())
        );
        assert!(!detail.contains("EVENT_SECRET_901"));

        let compose = UiEvent::Compose("EVENT_SECRET_901".to_string());
        let (_, detail) = event_trace_metadata(&compose).expect("composition should be traced");
        assert_eq!(
            detail,
            format!("chars={}", "EVENT_SECRET_901".chars().count())
        );
        assert!(!detail.contains("EVENT_SECRET_901"));

        let key = UiEvent::Key {
            key: Key::Char('Z'),
            modifiers: Modifiers::default(),
        };
        let (_, detail) = event_trace_metadata(&key).expect("key should be traced");
        assert_eq!(detail, "key=char");
        assert!(!detail.contains('Z'));

        let repeat = UiEvent::KeyRepeat {
            key: Key::Unknown,
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        };
        let (_, detail) = event_trace_metadata(&repeat).expect("key repeat should be traced");
        assert_eq!(detail, "key=unknown");
        assert!(!detail.contains("shift"));
    }

    #[test]
    fn host_command_trace_only_exposes_name_and_target() {
        let node = Command::node(
            "save",
            "save_clicked",
            Json::obj().set("secret", "COMMAND_SECRET_901"),
        );
        let (name, detail) = command_trace_metadata(&node);
        assert_eq!(name, "save_clicked");
        assert_eq!(detail, "target=save");
        assert!(!format!("{name} {detail}").contains("COMMAND_SECRET_901"));

        let app = Command::app(
            "app_saved",
            Json::Arr(vec![Json::Str("COMMAND_SECRET_901".to_string())]),
        );
        let (name, detail) = command_trace_metadata(&app);
        assert_eq!(name, "app_saved");
        assert!(detail.is_empty());
        assert!(!name.contains("COMMAND_SECRET_901"));
    }

    #[test]
    fn host_file_drop_trace_only_exposes_counts() {
        let event = UiEvent::FileDrop {
            paths: vec!["/tmp/FILE_SECRET_901.txt".into()],
            files: vec![y901_ui::DroppedFile {
                name: "FILE_SECRET_901.txt".to_string(),
                size: 901,
                mime: "application/x-file-secret-901".to_string(),
            }],
            pos: y901_ui::Pos::new(12.0, 34.0),
        };
        let (name, detail) = event_trace_metadata(&event).expect("file drop should be traced");
        assert_eq!(name, "file_drop");
        assert_eq!(detail, "files=1 paths=1 at 12.0,34.0");
        let rendered = format!("{name} {detail}");
        for secret in [
            "FILE_SECRET_901",
            "application/x-file-secret-901",
            "/tmp/FILE_SECRET_901.txt",
        ] {
            assert!(
                !rendered.contains(secret),
                "legacy host trace leaked {secret}: {rendered}"
            );
        }
    }
}
