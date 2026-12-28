//! Web 开发者快照的跨宿主合并层。
//!
//! `UiTree::debug_snapshot_json()` 提供通用只读诊断字段；Web 入口还需要保留
//! `focusOrderLen`、`tickSubscribers`、`dirtyFull`、`dirtyRects` 等既有兼容字段。
//! 本模块只做 JSON 合并，不执行布局、渲染或事件派发，因此可在主机测试中验证。

use y901_runtime::diagnostic::{bundle_from_snapshot_json, DiagnosticMeta};
use y901_ui::{Command, Json, UiTree};
#[cfg(any(feature = "devtools", test))]
use y901_ui::{Key, Modifiers, UiEvent};

/// Legacy host trace 的事件元数据。
///
/// 这里只允许产生可公开诊断的元数据；`Action::args` 只取顶层形状/数量，
/// `Text`/`Compose` 只取字符数，`Key::Char` 与 `Key::Unknown` 不保留载荷。
#[cfg(any(feature = "devtools", test))]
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
        UiEvent::ComposeSnapshot(preedit) => Some((
            "compose".into(),
            format!("chars={}", preedit.text().chars().count()),
        )),
        UiEvent::DeleteSurroundingText(request) => Some((
            "delete_surrounding_text".into(),
            format!("bytes={}", request.range().len()),
        )),
        UiEvent::ReplaceTextRange(request) => Some((
            "replace_text_range".into(),
            format!(
                "range={}..{} bytes={}",
                request.start(),
                request.end(),
                request.replacement_len()
            ),
        )),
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
        UiEvent::Scroll { delta, pos, source } => Some((
            "scroll".into(),
            format!(
                "dx={:.2} dy={:.2} at {:.1},{:.1} source={source:?}",
                delta.x, delta.y, pos.x, pos.y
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
        UiEvent::PointerDown {
            pointer,
            kind,
            pos,
            button,
            ..
        } => Some((
            "pointer_down".into(),
            format!(
                "{kind:?}#{} {button:?} at {:.1},{:.1}",
                pointer.raw(),
                pos.x,
                pos.y
            ),
        )),
        UiEvent::PointerUp {
            pointer,
            kind,
            pos,
            button,
            ..
        } => Some((
            "pointer_up".into(),
            format!(
                "{kind:?}#{} {button:?} at {:.1},{:.1}",
                pointer.raw(),
                pos.x,
                pos.y
            ),
        )),
        UiEvent::PointerCancel { pointer, kind, pos } => Some((
            "pointer_cancel".into(),
            format!("{kind:?}#{} at {:.1},{:.1}", pointer.raw(), pos.x, pos.y),
        )),
        UiEvent::MouseEnter => Some(("mouse_enter".into(), String::new())),
        UiEvent::MouseLeave => Some(("mouse_leave".into(), String::new())),
        UiEvent::Focus(on) => Some(("focus".into(), format!("on={on}"))),
        UiEvent::Resize => Some(("resize".into(), String::new())),
        UiEvent::Action { name, args } => Some((name.clone(), args_shape(args))),
        UiEvent::DragStart { payload, pos } => Some((
            "drag_start".into(),
            format!("kind={} at {:.1},{:.1}", payload.kind, pos.x, pos.y),
        )),
        UiEvent::DragMove { payload, pos } => Some((
            "drag_move".into(),
            format!("kind={} at {:.1},{:.1}", payload.kind, pos.x, pos.y),
        )),
        UiEvent::DragEnter { payload, pos } => Some((
            "drag_enter".into(),
            format!("kind={} at {:.1},{:.1}", payload.kind, pos.x, pos.y),
        )),
        UiEvent::DragOver { payload, pos } => Some((
            "drag_over".into(),
            format!("kind={} at {:.1},{:.1}", payload.kind, pos.x, pos.y),
        )),
        UiEvent::DragLeave { payload } => {
            Some(("drag_leave".into(), format!("kind={}", payload.kind)))
        }
        UiEvent::Drop { payload, pos } => Some((
            "drop".into(),
            format!("kind={} at {:.1},{:.1}", payload.kind, pos.x, pos.y),
        )),
        UiEvent::DragEnd { payload, dropped } => Some((
            "drag_end".into(),
            format!("kind={} dropped={dropped}", payload.kind),
        )),
        UiEvent::SetTextSelection { anchor, focus } => Some((
            "set_text_selection".into(),
            format!("anchor={anchor} focus={focus}"),
        )),
        UiEvent::MouseMove { .. } | UiEvent::PointerMove { .. } | UiEvent::Tick => None,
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
#[cfg(any(feature = "devtools", test))]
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

#[cfg(any(feature = "devtools", test))]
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

#[cfg(any(feature = "devtools", test))]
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

#[cfg(any(feature = "devtools", test))]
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
#[cfg_attr(not(feature = "devtools"), allow(dead_code))]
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

/// 把 Web 统一快照转换成与原生共用的脱敏诊断包。
///
/// Web 的 `debug.lastFrame` / `debug.renderStats` 位于 `debug` 下；共享
/// allowlist 使用原生快照的根级 `frame` / `renderStats`。这里只做形状映射，
/// 字段选择和敏感字段剔除仍由 [`bundle_from_snapshot_json`] 完成。
#[cfg_attr(not(feature = "devtools"), allow(dead_code))]
pub(crate) fn diagnostic_bundle_json(snapshot: &Json, meta: DiagnosticMeta<'_>) -> Json {
    let debug = snapshot.get("debug");
    let last_frame = debug.and_then(|debug| debug.get("lastFrame"));
    let render_stats = debug
        .and_then(|debug| debug.get("renderStats"))
        .cloned()
        .unwrap_or(Json::Null);
    let frame = web_frame_json(last_frame);
    let frame_id = frame.get("id").cloned().unwrap_or(Json::Null);
    let backend = snapshot
        .get("renderer")
        .and_then(|renderer| renderer.get("renderer"))
        .cloned()
        .or_else(|| snapshot.get("backend").cloned())
        .unwrap_or(Json::Null);
    let source = Json::obj()
        .set("backend", backend)
        .set("frameId", frame_id)
        .set("frame", frame)
        .set("debug", debug.cloned().unwrap_or_else(Json::obj))
        .set(
            "tree",
            snapshot.get("tree").cloned().unwrap_or_else(Json::obj),
        )
        .set("renderStats", render_stats);
    bundle_from_snapshot_json(&source, meta)
}

fn web_frame_json(source: Option<&Json>) -> Json {
    let Some(source) = source else {
        return Json::obj();
    };
    let number = |key: &str| {
        source
            .get(key)
            .and_then(Json::as_f64)
            .map(Json::Num)
            .unwrap_or(Json::Null)
    };
    let boolean = |key: &str| {
        source
            .get(key)
            .and_then(Json::as_bool)
            .map(Json::Bool)
            .unwrap_or(Json::Null)
    };
    Json::obj()
        .set("id", number("sequence"))
        .set(
            "elapsedUs",
            source
                .get("dtMs")
                .and_then(Json::as_f64)
                .filter(|value| value.is_finite())
                .map(|value| Json::Num(value * 1_000.0))
                .unwrap_or(Json::Null),
        )
        .set("hadWork", boolean("hadWork"))
        .set("needLayout", boolean("needLayout"))
        .set("presented", boolean("presented"))
        .set("closeRequested", boolean("closeRequested"))
}

/// 合并两个对象；同名键原位替换，绝不追加重复键。
#[cfg_attr(not(feature = "devtools"), allow(dead_code))]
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
    use y901_ui::{
        Flex, FlexItem, PopupHosting, Rect, Shortcut, Size, TextMetrics, TextStyle, UiEvent,
    };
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
            "shortcuts",
            "shortcutConflicts",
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
    fn web_tree_summary_preserves_shortcuts_and_redacts_command_args() {
        const SECRET: &str = "WEB_SHORTCUT_SECRET_901";
        let mut tree = sample_tree();
        tree.add_shortcut(Shortcut::ctrl(
            Key::Char('s'),
            Command::app("save", Json::obj().set("secret", SECRET)),
        ));
        tree.add_shortcut(
            Shortcut::ctrl(
                Key::Char('S'),
                Command::node("editor", "commit", Json::obj().set("secret", SECRET)),
            )
            .repeat(true),
        );
        tree.add_shortcut(Shortcut::ctrl_shift(
            Key::Char('s'),
            Command::app("save-as", Json::obj().set("secret", SECRET)),
        ));

        let first = tree_summary_with_compat(&tree);
        let second = tree_summary_with_compat(&tree);
        assert_eq!(first, second, "重复读取 Web 摘要必须稳定");
        assert!(
            !first.dump().contains(SECRET),
            "Web 摘要不得导出快捷键命令参数：{}",
            first.dump()
        );

        let Json::Arr(shortcuts) = first.get("shortcuts").expect("shortcuts") else {
            panic!("shortcuts must be an array: {}", first.dump());
        };
        assert_eq!(shortcuts.len(), 3);
        assert_eq!(shortcuts[0].get("index").and_then(Json::as_f64), Some(0.0));
        assert_eq!(
            shortcuts[0].get("binding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(shortcuts[0].get("key").and_then(Json::as_str), Some("s"));
        assert_eq!(
            shortcuts[0].get("modifiers").and_then(Json::as_str),
            Some("ctrl")
        );
        assert_eq!(
            shortcuts[0].get("repeat").and_then(Json::as_bool),
            Some(false)
        );
        let app_command = shortcuts[0].get("command").expect("app command");
        assert_eq!(app_command.get("kind").and_then(Json::as_str), Some("app"));
        assert_eq!(app_command.get("name").and_then(Json::as_str), Some("save"));
        assert!(app_command.get("args").is_none());

        assert_eq!(
            shortcuts[1].get("repeat").and_then(Json::as_bool),
            Some(true)
        );
        let node_command = shortcuts[1].get("command").expect("node command");
        assert_eq!(
            node_command.get("kind").and_then(Json::as_str),
            Some("node")
        );
        assert_eq!(
            node_command.get("target").and_then(Json::as_str),
            Some("editor")
        );
        assert_eq!(
            node_command.get("action").and_then(Json::as_str),
            Some("commit")
        );
        assert!(node_command.get("args").is_none());

        assert_eq!(
            shortcuts[2].get("binding").and_then(Json::as_str),
            Some("Ctrl+Shift+S")
        );
        assert_eq!(
            shortcuts[2].get("modifiers").and_then(Json::as_str),
            Some("ctrl+shift")
        );
        let shift_command = shortcuts[2].get("command").expect("shift command");
        assert_eq!(
            shift_command.get("name").and_then(Json::as_str),
            Some("save-as")
        );
        assert!(shift_command.get("args").is_none());

        let Json::Arr(conflicts) = first.get("shortcutConflicts").expect("shortcutConflicts")
        else {
            panic!("shortcutConflicts must be an array: {}", first.dump());
        };
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].get("first").and_then(Json::as_f64), Some(0.0));
        assert_eq!(conflicts[0].get("second").and_then(Json::as_f64), Some(1.0));
        assert_eq!(
            conflicts[0].get("binding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(
            conflicts[0].get("firstBinding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert_eq!(
            conflicts[0].get("secondBinding").and_then(Json::as_str),
            Some("Ctrl+S")
        );
        assert!(conflicts[0].get("args").is_none());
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

    #[test]
    fn web_diagnostic_bundle_maps_schema_and_redacts_secrets() {
        const SECRET: &str = "WEB_BUNDLE_SECRET_901";
        let tree = Json::obj()
            .set("schemaVersion", 1u16)
            .set("nodeCount", 2u32)
            .set("focus", "save")
            .set(
                "viewport",
                Json::obj().set("width", 320u32).set("height", 200u32),
            )
            .set(
                "actionTrace",
                Json::obj()
                    .set("enabled", true)
                    .set("capacity", 128u32)
                    .set("entryCount", 1u32)
                    .set("dropped", 0u64)
                    .set(
                        "entries",
                        Json::Arr(vec![Json::obj()
                            .set("sequence", 1u64)
                            .set("category", "event")
                            .set("target", "save")
                            .set("actionName", "click")
                            .set(
                                "result",
                                Json::obj()
                                    .set("handled", true)
                                    .set("redraw", true)
                                    .set("relayout", false),
                            )
                            .set("commandCount", 1u32)
                            .set("focusBefore", "save")
                            .set("focusAfter", "save")
                            .set("focusChanged", false)
                            .set("args", Json::obj().set("secret", SECRET))
                            .set("label", SECRET)]),
                    )
                    .set("path", SECRET),
            )
            .set("label", SECRET)
            .set("unknown", Json::obj().set("secret", SECRET));
        let snapshot = Json::obj()
            .set("schemaVersion", 1u16)
            .set(
                "debug",
                Json::obj()
                    .set("statsEnabled", true)
                    .set("statsAvailable", true)
                    .set("actionTraceEnabled", true)
                    .set(
                        "profile",
                        Json::obj()
                            .set("p50_us", 100u32)
                            .set("p99_us", 300u32)
                            .set("path", SECRET),
                    )
                    .set(
                        "lastFrame",
                        Json::obj()
                            .set("sequence", 7u64)
                            .set("dtMs", 16.0f64)
                            .set("hadWork", true)
                            .set("needLayout", false)
                            .set("presented", true)
                            .set("closeRequested", false)
                            .set("error", SECRET)
                            .set("input", Json::obj().set("lastKind", SECRET)),
                    )
                    .set(
                        "renderStats",
                        Json::obj()
                            .set("frame", 7u64)
                            .set("backend", "2d")
                            .set("presented", true)
                            .set(
                                "stages",
                                Json::obj()
                                    .set("event_dispatch", 10.0f64)
                                    .set("total_frame", 16000.0f64)
                                    .set("upload.unavailable", SECRET),
                            )
                            .set(
                                "counters",
                                Json::obj().set("batches", 1u32).set("path", SECRET),
                            ),
                    ),
            )
            .set("tree", tree)
            .set(
                "renderer",
                Json::obj().set("renderer", "2d").set("dpr", 1.25f64),
            )
            .set("instance", Json::obj().set("imeId", SECRET))
            .set("hostEvents", Json::obj().set("lastCommand", SECRET))
            .set("unknownRoot", Json::obj().set("secret", SECRET));
        let meta = DiagnosticMeta {
            app_version: "0.14.0-web",
            os: "web",
            arch: "wasm32",
            dpi_scale: 1.25,
            inspector_open: false,
            input_text_recorded: false,
        };

        let bundle = diagnostic_bundle_json(&snapshot, meta);
        for key in [
            "schemaVersion",
            "generator",
            "app",
            "snapshot",
            "privacy",
            "frame",
            "debug",
            "tree",
            "renderStats",
            "actionTrace",
        ] {
            assert!(bundle.get(key).is_some(), "missing bundle field {key}");
        }
        assert_eq!(
            bundle.get("schemaVersion").and_then(Json::as_f64),
            Some(1.0)
        );
        let app = object(&bundle, "app");
        assert_eq!(app.get("os").and_then(Json::as_str), Some("web"));
        assert_eq!(app.get("arch").and_then(Json::as_str), Some("wasm32"));
        assert_eq!(app.get("dpiScale").and_then(Json::as_f64), Some(1.25));

        let privacy = object(&bundle, "privacy");
        for key in [
            "textIncluded",
            "clipboardIncluded",
            "imeTextIncluded",
            "filePathsIncluded",
            "inputTextRecorded",
        ] {
            assert_eq!(
                privacy.get(key).and_then(Json::as_bool),
                Some(false),
                "privacy flag {key} must be false"
            );
        }

        let frame = object(&bundle, "frame");
        assert_eq!(frame.get("id").and_then(Json::as_f64), Some(7.0));
        assert_eq!(frame.get("elapsedUs").and_then(Json::as_f64), Some(16000.0));
        assert_eq!(frame.get("hadWork").and_then(Json::as_bool), Some(true));
        assert_eq!(
            frame.get("closeRequested").and_then(Json::as_bool),
            Some(false)
        );
        let snapshot_meta = object(&bundle, "snapshot");
        assert_eq!(
            snapshot_meta.get("frameId").and_then(Json::as_f64),
            Some(7.0)
        );
        assert_eq!(
            snapshot_meta.get("backend").and_then(Json::as_str),
            Some("2d")
        );

        let trace = object(&bundle, "actionTrace");
        assert_eq!(trace.get("enabled").and_then(Json::as_bool), Some(true));
        let Json::Arr(entries) = trace.get("entries").expect("trace entries") else {
            panic!("actionTrace.entries must be an array");
        };
        assert_eq!(
            entries[0].get("actionName").and_then(Json::as_str),
            Some("click")
        );
        assert!(
            !bundle.dump().contains(SECRET),
            "web diagnostic bundle leaked secret: {}",
            bundle.dump()
        );
    }
}
