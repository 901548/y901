//! 统一诊断包的脱敏导出。
//!
//! 桌面入口接收运行时已经生成好的 `DebugSnapshot`，Web 入口接收统一快照 JSON；
//! 两者都输出单独一份可交给用户、工单系统或崩溃上报端的 JSON。这里**不做
//! “复制后删字段”**：
//! 所有输出字段都从已知 allowlist 逐项重建，未知根字段、嵌套扩展字段和任何
//! 自由文本都不会被带出。
//!
//! 诊断包只描述结构、计数、标识符和时序，不包含控件 label/value、文本输入、
//! IME 组合串、剪贴板、文件路径、窗口标题、环境变量或 action 参数。标识符
//! （节点 id、action 名等）仍会保留，因为它们是定位问题的必要信息；调用方
//! 不应把用户正文写进这些 id。
//!
//! `actionTrace` 从快照的根级或 `tree.actionTrace` 提取后提升到诊断包根级；
//! `tree` 本身只保留结构字段。`renderStats.stages` 保留阶段耗时和
//! `*.not_applicable` 标记，但**不复制** `*.unavailable` 的原因文本，避免把
//! 任意字符串带进报告。`debug.profile.max_frame` 的 `present_stage.unavailable`
//! 与 `slowest_stage.unavailable` 只接受 `FrameProfile` 的固定原因文本
//! allowlist；其他内容统一输出 `null`。
//!
//! 所有枚举型字符串（后端名、浮层宿主策略、owner kind、action category）也走
//! 固定 allowlist。节点 id、焦点 id 和 action 名仍会保留，调用方必须保证这些
//! 标识符本身不含用户正文。

use y901_ui::Json;

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
use crate::debug::{DebugError, DebugProbe, DebugSnapshot};
use crate::render_stats::StageId;

const GENERATOR_NAME: &str = "y901-diagnostic";

/// `FrameProfile` 可能输出的固定不可用原因。
///
/// 诊断包不能复制任意输入字符串；新增 profile 原因时必须同步更新此表。
const PROFILE_UNAVAILABLE_REASONS: &[&str] = &[
    "尚未记录最慢帧",
    "本帧没有可分离的已测阶段",
    "RenderStats 未启用",
    "没有可用的阶段统计",
    "后端未上报可分离的上屏等价阶段",
];

/// 快照与渲染统计可能出现的后端名。
const BACKEND_NAMES: &[&str] = &["d3d11", "soft", "x11", "web", "2d", "webgl", "webgl2"];

/// 原生浮层宿主策略的稳定字符串。
const POPUP_HOSTINGS: &[&str] = &["inWindow", "nativeWhenClipped"];

/// 焦点 / 指针 / IME owner 的种类。
const OWNER_KINDS: &[&str] = &["main", "popup", "lost"];

/// action trace 的事件类别；直接复用 `y901_ui` 的 trace 映射，避免两份列表漂移。
const ACTION_CATEGORIES: &[&str] = y901_ui::tree::DEBUG_TRACE_CATEGORIES;

/// 快捷键修饰键的规范字符串；顺序固定为 Ctrl、Shift、Alt。
const SHORTCUT_MODIFIERS: &[&str] = &[
    "",
    "ctrl",
    "shift",
    "alt",
    "ctrl+shift",
    "ctrl+alt",
    "shift+alt",
    "ctrl+shift+alt",
];

/// `actionTrace.entries[*].shortcut.suppressedReason` 的稳定原因。
const SHORTCUT_SUPPRESSED_REASONS: &[&str] = &["repeatDisabled"];

/// 诊断包中由调用方提供的环境信息。
///
/// 这些字段来自宿主而非业务树，因此不会经过树语义的 allowlist；调用方仍应
/// 只传版本、平台、架构等非用户数据。`dpi_scale` 非有限值时会被规范化为
/// `0.0`，保证输出始终是合法 JSON 数字。
#[derive(Clone, Copy, Debug)]
pub struct DiagnosticMeta<'a> {
    /// 应用版本，例如 `0.14.0`。
    pub app_version: &'a str,
    /// 操作系统名称，例如 `windows`。
    pub os: &'a str,
    /// CPU 架构，例如 `x86_64`。
    pub arch: &'a str,
    /// 当前窗口的 DPI 缩放；非有限值会写成 `0.0`。
    pub dpi_scale: f32,
    /// 导出时 Inspector 是否打开。
    pub inspector_open: bool,
    /// 当前诊断构建是否记录过输入文本。
    ///
    /// 该布尔值只用于告知接收方“记录开关是否打开”，不会让诊断包带上正文；
    /// 对应输出在 `privacy.inputTextRecorded`。
    pub input_text_recorded: bool,
}

impl Default for DiagnosticMeta<'_> {
    fn default() -> Self {
        Self {
            app_version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            dpi_scale: 1.0,
            inspector_open: false,
            input_text_recorded: false,
        }
    }
}

/// 把一次诊断快照转换成脱敏后的单份 JSON。
///
/// 输出根字段固定包含：
/// `schemaVersion`、`generator`、`app`、`snapshot`、`privacy`、`frame`、
/// `debug`、`tree`、`renderStats`、`actionTrace`。其中 `schemaVersion` 始终
/// 使用 [`crate::DEBUG_SNAPSHOT_SCHEMA_VERSION`]，不信任输入 JSON 里的版本。
///
/// 未知字段一律丢弃；缺失或类型不符的区段会退化为稳定的空结构（`frame` /
/// `debug` / `tree` 为空对象形状，`renderStats` 为 `null`，`actionTrace` 为
/// 关闭状态），不会 panic。
pub fn bundle_from_snapshot_json(source: &Json, meta: DiagnosticMeta<'_>) -> Json {
    let tree = source.get("tree");
    // 兼容两种来源：新快照可以把 trace 放在根级；旧快照仍在 tree 下。
    let action_trace = source
        .get("actionTrace")
        .or_else(|| tree.and_then(|tree| tree.get("actionTrace")));

    let dpi_scale = if meta.dpi_scale.is_finite() {
        meta.dpi_scale
    } else {
        0.0
    };

    Json::obj()
        .set("schemaVersion", crate::DEBUG_SNAPSHOT_SCHEMA_VERSION)
        .set(
            "generator",
            Json::obj()
                .set("name", GENERATOR_NAME)
                .set("version", env!("CARGO_PKG_VERSION")),
        )
        .set(
            "app",
            Json::obj()
                .set("version", meta.app_version)
                .set("os", meta.os)
                .set("arch", meta.arch)
                .set("dpiScale", dpi_scale)
                .set("inspectorOpen", meta.inspector_open),
        )
        .set("snapshot", snapshot_json(source))
        .set(
            "privacy",
            Json::obj()
                .set("textIncluded", false)
                .set("clipboardIncluded", false)
                .set("imeTextIncluded", false)
                .set("filePathsIncluded", false)
                .set("inputTextRecorded", meta.input_text_recorded),
        )
        .set("frame", frame_json(source.get("frame")))
        .set("debug", debug_json(source.get("debug")))
        .set("tree", tree_json(tree))
        .set("renderStats", render_stats_json(source.get("renderStats")))
        .set("actionTrace", action_trace_json(action_trace))
}

/// 把桌面的 [`DebugSnapshot`] 转换成脱敏诊断包。
///
/// 等价于先保留快照的 generation / frame id / backend 元数据，再交给
/// [`bundle_from_snapshot_json`]。桌面 probe 的便捷入口仍只在此目标编译。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub fn bundle_json(snapshot: &DebugSnapshot, meta: DiagnosticMeta<'_>) -> Json {
    let source = snapshot_source_json(snapshot);
    bundle_from_snapshot_json(&source, meta)
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
impl DebugProbe {
    /// 阻塞读取一次快照并生成脱敏诊断包。
    ///
    /// 等价于先调用 [`DebugProbe::snapshot`] 再交给 [`bundle_json`]；超时、
    /// 重入和 probe 关闭沿用 `snapshot` 的错误语义。
    pub fn bundle_json(
        &self,
        timeout: std::time::Duration,
        meta: DiagnosticMeta<'_>,
    ) -> Result<Json, DebugError> {
        self.snapshot(timeout)
            .map(|snapshot| bundle_json(&snapshot, meta))
    }
}

fn snapshot_json(source: &Json) -> Json {
    let frame = source.get("frame");
    Json::obj()
        .set("generation", num_field(Some(source), "generation"))
        .set(
            "frameId",
            source
                .get("frameId")
                .or_else(|| frame.and_then(|frame| frame.get("id")))
                .map_or(Json::Null, |value| number(Some(value))),
        )
        .set(
            "backend",
            allowed_str_field(Some(source), "backend", BACKEND_NAMES),
        )
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn snapshot_source_json(snapshot: &DebugSnapshot) -> Json {
    let mut fields = match &snapshot.json {
        Json::Obj(fields) => fields.clone(),
        _ => Vec::new(),
    };
    upsert_field(&mut fields, "generation", Json::from(snapshot.generation));
    upsert_field(&mut fields, "frameId", Json::from(snapshot.frame_id));
    upsert_field(
        &mut fields,
        "backend",
        snapshot
            .backend
            .map(|backend| Json::from(backend.name()))
            .unwrap_or(Json::Null),
    );
    Json::Obj(fields)
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn upsert_field(fields: &mut Vec<(String, Json)>, key: &str, value: Json) {
    if let Some((_, existing)) = fields.iter_mut().find(|(name, _)| name == key) {
        *existing = value;
    } else {
        fields.push((key.to_string(), value));
    }
}

fn as_object(value: Option<&Json>) -> Option<&Json> {
    match value {
        Some(value) => match value {
            Json::Obj(_) => Some(value),
            _ => None,
        },
        None => None,
    }
}

fn array(value: Option<&Json>) -> &[Json] {
    match value {
        Some(Json::Arr(items)) => items.as_slice(),
        _ => &[],
    }
}

fn number(value: Option<&Json>) -> Json {
    match value {
        Some(Json::Num(value)) if value.is_finite() => Json::Num(*value),
        _ => Json::Null,
    }
}

fn boolean(value: Option<&Json>) -> Json {
    match value {
        Some(Json::Bool(value)) => Json::Bool(*value),
        _ => Json::Null,
    }
}

fn string(value: Option<&Json>) -> Json {
    match value {
        Some(Json::Str(value)) => Json::Str(value.clone()),
        _ => Json::Null,
    }
}

fn num_field(source: Option<&Json>, key: &str) -> Json {
    number(source.and_then(|source| source.get(key)))
}

fn bool_field(source: Option<&Json>, key: &str) -> Json {
    boolean(source.and_then(|source| source.get(key)))
}

fn str_field(source: Option<&Json>, key: &str) -> Json {
    string(source.and_then(|source| source.get(key)))
}

fn allowed_str_field(source: Option<&Json>, key: &str, allowed: &[&str]) -> Json {
    let Some(value) = source
        .and_then(|source| source.get(key))
        .and_then(Json::as_str)
    else {
        return Json::Null;
    };
    if allowed.contains(&value) {
        Json::from(value)
    } else {
        Json::Null
    }
}

fn stage_name_field(source: Option<&Json>, key: &str) -> Json {
    let Some(name) = source
        .and_then(|source| source.get(key))
        .and_then(Json::as_str)
    else {
        return Json::Null;
    };
    if StageId::ALL.iter().any(|stage| stage.name() == name) {
        Json::from(name)
    } else {
        Json::Null
    }
}

fn unavailable_reason_field(source: Option<&Json>, key: &str) -> Json {
    let Some(reason) = source
        .and_then(|source| source.get(key))
        .and_then(Json::as_str)
    else {
        return Json::Null;
    };
    if PROFILE_UNAVAILABLE_REASONS.contains(&reason) {
        Json::from(reason)
    } else {
        Json::Null
    }
}

fn frame_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("id", num_field(source, "id"))
        .set("elapsedUs", num_field(source, "elapsedUs"))
        .set("hadWork", bool_field(source, "hadWork"))
        .set("needLayout", bool_field(source, "needLayout"))
        .set("presented", bool_field(source, "presented"))
        .set("closeRequested", bool_field(source, "closeRequested"))
        .set("closeApproved", bool_field(source, "closeApproved"))
        .set("forcedClose", bool_field(source, "forcedClose"))
}

fn debug_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("statsEnabled", bool_field(source, "statsEnabled"))
        .set("statsAvailable", bool_field(source, "statsAvailable"))
        .set(
            "actionTraceEnabled",
            bool_field(source, "actionTraceEnabled"),
        )
        .set(
            "profile",
            profile_json(source.and_then(|source| source.get("profile"))),
        )
}

fn profile_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return Json::Null;
    };
    Json::obj()
        .set("schema_version", num_field(Some(source), "schema_version"))
        .set("samples", num_field(Some(source), "samples"))
        .set("window_frames", num_field(Some(source), "window_frames"))
        .set("p50_us", num_field(Some(source), "p50_us"))
        .set("p95_us", num_field(Some(source), "p95_us"))
        .set("p99_us", num_field(Some(source), "p99_us"))
        .set("max_us", num_field(Some(source), "max_us"))
        .set(
            "long_frame_threshold_us",
            num_field(Some(source), "long_frame_threshold_us"),
        )
        .set("long_frames", num_field(Some(source), "long_frames"))
        .set(
            "long_frame_ratio_ppm",
            num_field(Some(source), "long_frame_ratio_ppm"),
        )
        .set("max_frame", profile_max_frame_json(source.get("max_frame")))
}

fn profile_max_frame_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return Json::Null;
    };
    Json::obj()
        .set("had_work", bool_field(Some(source), "had_work"))
        .set("need_layout", bool_field(Some(source), "need_layout"))
        .set("presented", bool_field(Some(source), "presented"))
        .set("total_frame", num_field(Some(source), "total_frame"))
        .set(
            "present_stage",
            stage_name_field(Some(source), "present_stage"),
        )
        .set(
            "present_stage_us",
            num_field(Some(source), "present_stage_us"),
        )
        .set(
            "present_stage.unavailable",
            unavailable_reason_field(Some(source), "present_stage.unavailable"),
        )
        .set(
            "slowest_stage",
            stage_name_field(Some(source), "slowest_stage"),
        )
        .set(
            "slowest_stage_us",
            num_field(Some(source), "slowest_stage_us"),
        )
        .set(
            "slowest_stage.unavailable",
            unavailable_reason_field(Some(source), "slowest_stage.unavailable"),
        )
}

fn tree_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("schemaVersion", num_field(source, "schemaVersion"))
        .set(
            "viewport",
            viewport_json(source.and_then(|source| source.get("viewport"))),
        )
        .set("nodeCount", num_field(source, "nodeCount"))
        .set("focus", str_field(source, "focus"))
        .set("hovered", str_field(source, "hovered"))
        .set(
            "dirty",
            dirty_json(source.and_then(|source| source.get("dirty"))),
        )
        .set(
            "popups",
            popups_json(source.and_then(|source| source.get("popups"))),
        )
        .set(
            "nativeStack",
            native_stack_json(source.and_then(|source| source.get("nativeStack"))),
        )
        .set(
            "shortcuts",
            shortcuts_json(source.and_then(|source| source.get("shortcuts"))),
        )
        .set(
            "shortcutConflicts",
            shortcut_conflicts_json(source.and_then(|source| source.get("shortcutConflicts"))),
        )
        .set(
            "duplicateIds",
            duplicate_ids_json(source.and_then(|source| source.get("duplicateIds"))),
        )
        .set(
            "semanticRevision",
            semantic_revision_json(source.and_then(|source| source.get("semanticRevision"))),
        )
}

fn viewport_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("width", num_field(source, "width"))
        .set("height", num_field(source, "height"))
}

fn dirty_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("full", bool_field(source, "full"))
        .set("rectCount", num_field(source, "rectCount"))
        .set("area", num_field(source, "area"))
}

fn rect_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("x", num_field(source, "x"))
        .set("y", num_field(source, "y"))
        .set("w", num_field(source, "w"))
        .set("h", num_field(source, "h"))
}

fn popups_json(source: Option<&Json>) -> Json {
    let popups = array(source)
        .iter()
        .filter_map(|popup| {
            let popup = as_object(Some(popup))?;
            Some(
                Json::obj()
                    .set("id", str_field(Some(popup), "id"))
                    .set("z", num_field(Some(popup), "z"))
                    .set("native", bool_field(Some(popup), "native"))
                    .set("modal", bool_field(Some(popup), "modal"))
                    .set("rect", rect_json(popup.get("rect")))
                    .set("focus", bool_field(Some(popup), "focus")),
            )
        })
        .collect();
    Json::Arr(popups)
}

fn owner_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return Json::Null;
    };
    Json::obj()
        .set("kind", allowed_str_field(Some(source), "kind", OWNER_KINDS))
        .set("id", str_field(Some(source), "id"))
}

fn native_stack_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("generation", num_field(source, "generation"))
        .set("available", bool_field(source, "available"))
        .set(
            "hosting",
            allowed_str_field(source, "hosting", POPUP_HOSTINGS),
        )
        .set("visibleLayerCount", num_field(source, "visibleLayerCount"))
        .set("modalPresent", bool_field(source, "modalPresent"))
        .set(
            "focusOwner",
            owner_json(source.and_then(|source| source.get("focusOwner"))),
        )
        .set(
            "pointerOwner",
            owner_json(source.and_then(|source| source.get("pointerOwner"))),
        )
        .set(
            "pointerCaptureLossEpoch",
            num_field(source, "pointerCaptureLossEpoch"),
        )
        .set(
            "imeOwner",
            owner_json(source.and_then(|source| source.get("imeOwner"))),
        )
}

fn duplicate_ids_json(source: Option<&Json>) -> Json {
    Json::Arr(
        array(source)
            .iter()
            .filter_map(|id| match id {
                Json::Str(id) => Some(Json::Str(id.clone())),
                _ => None,
            })
            .collect(),
    )
}

fn semantic_revision_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("count", num_field(source, "count"))
        .set("max", num_field(source, "max"))
        .set("nonZero", num_field(source, "nonZero"))
}

fn render_stats_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return Json::Null;
    };

    let stages = source.get("stages");
    let mut stages_json = Json::obj();
    for stage in StageId::ALL {
        let name = stage.name();
        stages_json = stages_json.set(name, num_field(stages, name));

        // 只保留“不适用”的布尔标记；`*.unavailable` 的原因文本是自由字符串，
        // 这里刻意不复制，防止扩展快照把任意文本带进诊断包。
        let not_applicable = format!("{name}.not_applicable");
        if let Some(value) = stages.and_then(|stages| stages.get(&not_applicable)) {
            if let Some(value) = value.as_bool() {
                stages_json = stages_json.set(&not_applicable, value);
            }
        }
    }

    Json::obj()
        .set("frame", num_field(Some(source), "frame"))
        .set(
            "backend",
            allowed_str_field(Some(source), "backend", BACKEND_NAMES),
        )
        .set("presented", bool_field(Some(source), "presented"))
        .set("stages", stages_json)
        .set("counters", counters_json(source.get("counters")))
}

fn counters_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("dirty_rects", num_field(source, "dirty_rects"))
        .set("damaged_pixels", num_field(source, "damaged_pixels"))
        .set("instance_pushed", num_field(source, "instance_pushed"))
        .set("instance_drawn", num_field(source, "instance_drawn"))
        .set("batches", num_field(source, "batches"))
        .set("atlas_bytes", num_field(source, "atlas_bytes"))
        .set("skipped", num_field(source, "skipped"))
        .set("occluded", num_field(source, "occluded"))
}

fn action_trace_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return empty_action_trace_json();
    };
    let entries = array(source.get("entries"))
        .iter()
        .filter_map(|entry| as_object(Some(entry)).map(action_entry_json))
        .collect();
    Json::obj()
        .set("enabled", bool_field(Some(source), "enabled"))
        .set("capacity", num_field(Some(source), "capacity"))
        .set("entryCount", num_field(Some(source), "entryCount"))
        .set("dropped", num_field(Some(source), "dropped"))
        .set("entries", Json::Arr(entries))
}

fn empty_action_trace_json() -> Json {
    Json::obj()
        .set("enabled", false)
        .set("capacity", 0usize)
        .set("entryCount", 0usize)
        .set("dropped", 0u64)
        .set("entries", Json::Arr(Vec::new()))
}

fn action_entry_json(source: &Json) -> Json {
    Json::obj()
        .set("sequence", num_field(Some(source), "sequence"))
        .set(
            "category",
            allowed_str_field(Some(source), "category", ACTION_CATEGORIES),
        )
        .set("target", str_field(Some(source), "target"))
        .set("actionName", str_field(Some(source), "actionName"))
        .set("result", action_result_json(source.get("result")))
        .set("commandCount", num_field(Some(source), "commandCount"))
        .set("focusBefore", str_field(Some(source), "focusBefore"))
        .set("focusAfter", str_field(Some(source), "focusAfter"))
        .set("focusChanged", bool_field(Some(source), "focusChanged"))
        .set("shortcut", action_shortcut_json(source.get("shortcut")))
}

fn action_shortcut_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return Json::Null;
    };
    Json::obj()
        .set("index", num_field(Some(source), "index"))
        .set("binding", str_field(Some(source), "binding"))
        .set("repeat", bool_field(Some(source), "repeat"))
        .set("dispatched", bool_field(Some(source), "dispatched"))
        .set(
            "suppressedReason",
            allowed_str_field(
                Some(source),
                "suppressedReason",
                SHORTCUT_SUPPRESSED_REASONS,
            ),
        )
        .set("command", shortcut_command_json(source.get("command")))
}

fn shortcuts_json(source: Option<&Json>) -> Json {
    Json::Arr(
        array(source)
            .iter()
            .filter_map(|shortcut| as_object(Some(shortcut)).map(shortcut_json))
            .collect(),
    )
}

fn shortcut_json(source: &Json) -> Json {
    Json::obj()
        .set("index", num_field(Some(source), "index"))
        .set("binding", str_field(Some(source), "binding"))
        .set("key", str_field(Some(source), "key"))
        .set(
            "modifiers",
            allowed_str_field(Some(source), "modifiers", SHORTCUT_MODIFIERS),
        )
        .set("repeat", bool_field(Some(source), "repeat"))
        .set("command", shortcut_command_json(source.get("command")))
}

fn shortcut_command_json(source: Option<&Json>) -> Json {
    let Some(source) = as_object(source) else {
        return Json::Null;
    };
    match source.get("kind").and_then(Json::as_str) {
        Some("app") => Json::obj()
            .set("kind", "app")
            .set("name", str_field(Some(source), "name")),
        Some("node") => Json::obj()
            .set("kind", "node")
            .set("target", str_field(Some(source), "target"))
            .set("action", str_field(Some(source), "action")),
        _ => Json::Null,
    }
}

fn shortcut_conflicts_json(source: Option<&Json>) -> Json {
    Json::Arr(
        array(source)
            .iter()
            .filter_map(|conflict| as_object(Some(conflict)).map(shortcut_conflict_json))
            .collect(),
    )
}

fn shortcut_conflict_json(source: &Json) -> Json {
    Json::obj()
        .set("first", num_field(Some(source), "first"))
        .set("second", num_field(Some(source), "second"))
        .set("binding", str_field(Some(source), "binding"))
        .set("firstBinding", str_field(Some(source), "firstBinding"))
        .set("secondBinding", str_field(Some(source), "secondBinding"))
        .set("key", str_field(Some(source), "key"))
        .set(
            "modifiers",
            allowed_str_field(Some(source), "modifiers", SHORTCUT_MODIFIERS),
        )
}

fn action_result_json(source: Option<&Json>) -> Json {
    Json::obj()
        .set("handled", bool_field(source, "handled"))
        .set("redraw", bool_field(source, "redraw"))
        .set("relayout", bool_field(source, "relayout"))
}

#[cfg(all(test, feature = "desktop-debug", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::render_stats::BackendKind;

    const SECRET: &str = "DIAGNOSTIC_SECRET_901";

    const FORBIDDEN_KEYS: &[&str] = &[
        "label",
        "value",
        "description",
        "state",
        "props",
        "text",
        "composition",
        "ime",
        "clipboard",
        "path",
        "windowTitle",
        "env",
        "args",
        "environment",
        "files",
        "cwd",
        "file",
        "title",
    ];

    fn get<'a>(json: &'a Json, key: &str) -> &'a Json {
        json.get(key)
            .unwrap_or_else(|| panic!("missing key {key} in {}", json.dump()))
    }

    fn at<'a>(json: &'a Json, keys: &[&str]) -> &'a Json {
        let mut current = json;
        for key in keys {
            current = get(current, key);
        }
        current
    }

    fn assert_key_set(json: &Json, expected: &[&str]) {
        let mut actual: Vec<String> = match json {
            Json::Obj(fields) => fields.iter().map(|(key, _)| key.clone()).collect(),
            _ => panic!("expected object, got {}", json.dump()),
        };
        actual.sort();
        let mut expected: Vec<String> = expected.iter().map(|key| (*key).to_string()).collect();
        expected.sort();
        assert_eq!(actual, expected, "key set mismatch in {}", json.dump());
    }

    fn assert_key_absent(json: &Json, key: &str) {
        assert!(
            !contains_key_recursive(json, key),
            "forbidden key {key} leaked in {}",
            json.dump()
        );
    }

    fn contains_key_recursive(json: &Json, needle: &str) -> bool {
        match json {
            Json::Obj(fields) => fields
                .iter()
                .any(|(key, value)| key == needle || contains_key_recursive(value, needle)),
            Json::Arr(items) => items
                .iter()
                .any(|item| contains_key_recursive(item, needle)),
            _ => false,
        }
    }

    fn assert_no_secret(bundle: &Json) {
        let dump = bundle.dump();
        assert!(!dump.contains(SECRET), "secret leaked in {dump}");
    }

    fn assert_no_forbidden_keys(bundle: &Json) {
        for key in FORBIDDEN_KEYS {
            assert_key_absent(bundle, key);
        }
    }

    fn meta(input_text_recorded: bool) -> DiagnosticMeta<'static> {
        DiagnosticMeta {
            app_version: "0.14.0-test",
            os: "windows",
            arch: "x86_64",
            dpi_scale: 1.5,
            inspector_open: true,
            input_text_recorded,
        }
    }

    fn secret_object() -> Json {
        Json::obj()
            .set("value", SECRET)
            .set("text", SECRET)
            .set("path", SECRET)
    }

    fn action_trace_fixture() -> Json {
        Json::obj()
            .set("enabled", true)
            .set("capacity", 64u32)
            .set("entryCount", 1u32)
            .set("dropped", 2u64)
            .set(
                "entries",
                Json::Arr(vec![Json::obj()
                    .set("sequence", 7u64)
                    .set("category", "action")
                    .set("target", "node:focus")
                    .set("actionName", "click")
                    .set(
                        "result",
                        Json::obj()
                            .set("handled", true)
                            .set("redraw", true)
                            .set("relayout", false)
                            .set("value", SECRET),
                    )
                    .set("commandCount", 2u32)
                    .set("focusBefore", "node:before")
                    .set("focusAfter", "node:focus")
                    .set("focusChanged", true)
                    .set(
                        "shortcut",
                        Json::obj()
                            .set("index", 3u32)
                            .set("binding", "Ctrl+Enter")
                            .set("repeat", false)
                            .set("dispatched", true)
                            .set("suppressedReason", Json::Null)
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "app")
                                    .set("name", "save")
                                    .set("args", secret_object())
                                    .set("label", SECRET),
                            )
                            .set("args", secret_object())
                            .set("path", SECRET),
                    )
                    .set("args", Json::obj().set("secret", SECRET))
                    .set("label", SECRET)
                    .set("path", SECRET)]),
            )
            .set("path", SECRET)
            .set("label", SECRET)
    }

    fn fixture_snapshot() -> DebugSnapshot {
        let tree = Json::obj()
            .set("schemaVersion", 1u16)
            .set(
                "viewport",
                Json::obj().set("width", 1280u32).set("height", 720u32),
            )
            .set("nodeCount", 42usize)
            .set("focus", "node:focus")
            .set("hovered", "node:hover")
            .set(
                "dirty",
                Json::obj()
                    .set("full", false)
                    .set("rectCount", 3u32)
                    .set("area", 128.5f64),
            )
            .set(
                "popups",
                Json::Arr(vec![Json::obj()
                    .set("id", "popup:1")
                    .set("z", 0u32)
                    .set("native", true)
                    .set("modal", false)
                    .set(
                        "rect",
                        Json::obj()
                            .set("x", 10.0f64)
                            .set("y", 20.0f64)
                            .set("w", 100.0f64)
                            .set("h", 40.0f64),
                    )
                    .set("focus", true)
                    .set("label", SECRET)
                    .set("windowTitle", SECRET)
                    .set("path", SECRET)]),
            )
            .set(
                "nativeStack",
                Json::obj()
                    .set("generation", 11u64)
                    .set("available", true)
                    .set("hosting", "nativeWhenClipped")
                    .set("visibleLayerCount", 1u32)
                    .set("modalPresent", false)
                    .set(
                        "focusOwner",
                        Json::obj()
                            .set("kind", "popup")
                            .set("id", "popup:1")
                            .set("label", SECRET),
                    )
                    .set("pointerOwner", Json::obj().set("kind", "main"))
                    .set("pointerCaptureLossEpoch", 0u64)
                    .set(
                        "imeOwner",
                        Json::obj().set("kind", "popup").set("id", "popup:1"),
                    )
                    .set("label", SECRET),
            )
            .set(
                "shortcuts",
                Json::Arr(vec![
                    Json::obj()
                        .set("index", 0u32)
                        .set("binding", "Ctrl+S")
                        .set("key", "s")
                        .set("modifiers", "ctrl")
                        .set("repeat", false)
                        .set(
                            "command",
                            Json::obj()
                                .set("kind", "app")
                                .set("name", "save")
                                .set("args", secret_object())
                                .set("label", SECRET),
                        )
                        .set("label", SECRET),
                    Json::obj()
                        .set("index", 1u32)
                        .set("binding", "Ctrl+S")
                        .set("key", "s")
                        .set("modifiers", "ctrl")
                        .set("repeat", true)
                        .set(
                            "command",
                            Json::obj()
                                .set("kind", "node")
                                .set("target", "editor")
                                .set("action", "commit")
                                .set("args", secret_object())
                                .set("path", SECRET),
                        )
                        .set("path", SECRET),
                ]),
            )
            .set(
                "shortcutConflicts",
                Json::Arr(vec![Json::obj()
                    .set("first", 0u32)
                    .set("second", 1u32)
                    .set("binding", "Ctrl+S")
                    .set("firstBinding", "Ctrl+S")
                    .set("secondBinding", "Ctrl+S")
                    .set("key", "s")
                    .set("modifiers", "ctrl")
                    .set("args", secret_object())
                    .set("label", SECRET)]),
            )
            .set(
                "duplicateIds",
                Json::Arr(vec![
                    Json::from("dup:a"),
                    Json::from("dup:b"),
                    Json::Num(7.0),
                    Json::obj().set("value", SECRET),
                ]),
            )
            .set(
                "semanticRevision",
                Json::obj()
                    .set("count", 4u32)
                    .set("max", 9u64)
                    .set("nonZero", 3u32),
            )
            .set("actionTrace", action_trace_fixture())
            .set("label", SECRET)
            .set("value", SECRET)
            .set("description", SECRET)
            .set("state", secret_object())
            .set("props", secret_object())
            .set("text", SECRET)
            .set("composition", SECRET)
            .set("ime", secret_object())
            .set("clipboard", SECRET)
            .set("path", SECRET)
            .set("windowTitle", SECRET)
            .set("env", Json::obj().set("Y901_SECRET", SECRET))
            .set("unknown", secret_object());

        let debug = Json::obj()
            .set("statsEnabled", true)
            .set("statsAvailable", true)
            .set("actionTraceEnabled", true)
            .set(
                "profile",
                Json::obj()
                    .set("schema_version", 1u16)
                    .set("samples", 8u32)
                    .set("window_frames", 2u32)
                    .set("p50_us", 100u32)
                    .set("p95_us", 200u32)
                    .set("p99_us", 300u32)
                    .set("max_us", 400u32)
                    .set("long_frame_threshold_us", 16_700u32)
                    .set("long_frames", 3u32)
                    .set("long_frame_ratio_ppm", 375_000u32)
                    .set(
                        "max_frame",
                        Json::obj()
                            .set("had_work", true)
                            .set("need_layout", false)
                            .set("presented", true)
                            .set("total_frame", 500u32)
                            .set("present_stage", "present_blocking")
                            .set("present_stage_us", 50u32)
                            .set("slowest_stage", "pixel_copy")
                            .set("slowest_stage_us", 250u32)
                            .set("slowest_stage.unavailable", SECRET)
                            .set("present_stage.unavailable", SECRET)
                            .set("slowest_stage.secret", SECRET)
                            .set("path", SECRET),
                    )
                    .set("unknown_long_frame", SECRET)
                    .set("label", SECRET),
            )
            .set("path", SECRET)
            .set("statsRaw", secret_object());

        let frame = Json::obj()
            .set("id", 77u64)
            .set("elapsedUs", 1234u64)
            .set("hadWork", true)
            .set("needLayout", false)
            .set("presented", true)
            .set("closeRequested", false)
            .set("closeApproved", false)
            .set("forcedClose", false)
            .set("label", SECRET)
            .set("path", SECRET)
            .set("windowTitle", SECRET);

        let render_stats = Json::obj()
            .set("frame", 77u64)
            .set("backend", "soft")
            .set("presented", true)
            .set(
                "stages",
                Json::obj()
                    .set("event_dispatch", 12.5f64)
                    .set("layout", 7u32)
                    .set("upload", Json::Null)
                    .set("upload.unavailable", SECRET)
                    .set("gpu_execute", Json::Null)
                    .set("gpu_execute.not_applicable", true)
                    .set("unknown_stage", 3u32)
                    .set("path", SECRET),
            )
            .set(
                "counters",
                Json::obj()
                    .set("dirty_rects", 3u32)
                    .set("damaged_pixels", 1200u64)
                    .set("instance_pushed", 10u32)
                    .set("instance_drawn", 8u32)
                    .set("batches", 2u32)
                    .set("atlas_bytes", 4096u64)
                    .set("skipped", 0u32)
                    .set("occluded", 1u32)
                    .set("value", SECRET)
                    .set("path", SECRET),
            )
            .set("label", SECRET)
            .set("path", SECRET)
            .set("text", SECRET);

        let json = Json::obj()
            .set("schemaVersion", 999u16)
            .set("frame", frame)
            .set("debug", debug)
            .set("tree", tree)
            .set("renderStats", render_stats)
            .set("label", SECRET)
            .set("value", SECRET)
            .set("description", SECRET)
            .set("text", SECRET)
            .set("path", SECRET)
            .set("clipboard", SECRET)
            .set("ime", secret_object())
            .set("windowTitle", SECRET)
            .set("env", secret_object())
            .set(
                "privacy",
                Json::obj()
                    .set("textIncluded", true)
                    .set("clipboardIncluded", true)
                    .set("imeTextIncluded", true)
                    .set("filePathsIncluded", true)
                    .set("inputTextRecorded", true)
                    .set("path", SECRET),
            )
            .set("unknownRoot", secret_object());

        DebugSnapshot {
            schema_version: 999,
            generation: 12,
            frame_id: 77,
            backend: Some(BackendKind::Soft),
            json,
        }
    }

    #[test]
    fn bundle_preserves_allowlisted_structure_and_values() {
        let bundle = bundle_json(&fixture_snapshot(), meta(true));

        assert_eq!(
            bundle.get("schemaVersion").and_then(Json::as_f64),
            Some(1.0),
            "schemaVersion must come from the crate constant"
        );
        assert_key_set(
            &bundle,
            &[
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
            ],
        );
        assert_key_set(at(&bundle, &["generator"]), &["name", "version"]);
        assert_eq!(
            at(&bundle, &["generator", "name"]).as_str(),
            Some("y901-diagnostic")
        );
        assert_key_set(
            at(&bundle, &["app"]),
            &["version", "os", "arch", "dpiScale", "inspectorOpen"],
        );
        assert_eq!(
            at(&bundle, &["app", "version"]).as_str(),
            Some("0.14.0-test")
        );
        assert_eq!(at(&bundle, &["app", "os"]).as_str(), Some("windows"));
        assert_eq!(at(&bundle, &["app", "arch"]).as_str(), Some("x86_64"));
        assert_eq!(at(&bundle, &["app", "dpiScale"]).as_f64(), Some(1.5));
        assert_eq!(at(&bundle, &["app", "inspectorOpen"]).as_bool(), Some(true));

        assert_key_set(
            at(&bundle, &["snapshot"]),
            &["generation", "frameId", "backend"],
        );
        assert_eq!(
            at(&bundle, &["snapshot", "generation"]).as_f64(),
            Some(12.0)
        );
        assert_eq!(at(&bundle, &["snapshot", "frameId"]).as_f64(), Some(77.0));
        assert_eq!(at(&bundle, &["snapshot", "backend"]).as_str(), Some("soft"));

        assert_key_set(
            at(&bundle, &["privacy"]),
            &[
                "textIncluded",
                "clipboardIncluded",
                "imeTextIncluded",
                "filePathsIncluded",
                "inputTextRecorded",
            ],
        );
        assert_eq!(
            at(&bundle, &["privacy", "textIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&bundle, &["privacy", "clipboardIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&bundle, &["privacy", "imeTextIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&bundle, &["privacy", "filePathsIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&bundle, &["privacy", "inputTextRecorded"]).as_bool(),
            Some(true)
        );

        assert_key_set(
            at(&bundle, &["frame"]),
            &[
                "id",
                "elapsedUs",
                "hadWork",
                "needLayout",
                "presented",
                "closeRequested",
                "closeApproved",
                "forcedClose",
            ],
        );
        assert_eq!(at(&bundle, &["frame", "id"]).as_f64(), Some(77.0));
        assert_eq!(at(&bundle, &["frame", "elapsedUs"]).as_f64(), Some(1234.0));
        assert_eq!(at(&bundle, &["frame", "hadWork"]).as_bool(), Some(true));

        assert_key_set(
            at(&bundle, &["debug"]),
            &[
                "statsEnabled",
                "statsAvailable",
                "actionTraceEnabled",
                "profile",
            ],
        );
        assert_key_set(
            at(&bundle, &["debug", "profile"]),
            &[
                "schema_version",
                "samples",
                "window_frames",
                "p50_us",
                "p95_us",
                "p99_us",
                "max_us",
                "long_frame_threshold_us",
                "long_frames",
                "long_frame_ratio_ppm",
                "max_frame",
            ],
        );
        assert_key_set(
            at(&bundle, &["debug", "profile", "max_frame"]),
            &[
                "had_work",
                "need_layout",
                "presented",
                "total_frame",
                "present_stage",
                "present_stage_us",
                "slowest_stage",
                "slowest_stage_us",
                "present_stage.unavailable",
                "slowest_stage.unavailable",
            ],
        );
        assert_eq!(
            at(&bundle, &["debug", "profile", "p50_us"]).as_f64(),
            Some(100.0)
        );
        assert_eq!(
            at(&bundle, &["debug", "profile", "long_frame_threshold_us"]).as_f64(),
            Some(16_700.0)
        );
        assert_eq!(
            at(&bundle, &["debug", "profile", "long_frames"]).as_f64(),
            Some(3.0)
        );
        assert_eq!(
            at(&bundle, &["debug", "profile", "long_frame_ratio_ppm"]).as_f64(),
            Some(375_000.0)
        );
        assert_eq!(
            at(&bundle, &["debug", "profile", "max_frame", "slowest_stage"]).as_str(),
            Some("pixel_copy")
        );
        assert_eq!(
            at(&bundle, &["debug", "profile", "max_frame", "present_stage"]).as_str(),
            Some("present_blocking")
        );
        assert_eq!(
            at(
                &bundle,
                &["debug", "profile", "max_frame", "slowest_stage_us"]
            )
            .as_f64(),
            Some(250.0)
        );
        assert_eq!(
            at(
                &bundle,
                &["debug", "profile", "max_frame", "slowest_stage.unavailable",],
            ),
            &Json::Null
        );
        assert_eq!(
            at(
                &bundle,
                &["debug", "profile", "max_frame", "present_stage.unavailable",],
            ),
            &Json::Null
        );
        assert_key_set(
            at(&bundle, &["tree"]),
            &[
                "schemaVersion",
                "viewport",
                "nodeCount",
                "focus",
                "hovered",
                "dirty",
                "popups",
                "nativeStack",
                "shortcuts",
                "shortcutConflicts",
                "duplicateIds",
                "semanticRevision",
            ],
        );
        assert!(at(&bundle, &["tree"]).get("actionTrace").is_none());
        assert_key_set(at(&bundle, &["tree", "viewport"]), &["width", "height"]);
        assert_eq!(at(&bundle, &["tree", "nodeCount"]).as_f64(), Some(42.0));
        assert_eq!(at(&bundle, &["tree", "focus"]).as_str(), Some("node:focus"));
        assert_eq!(
            at(&bundle, &["tree", "hovered"]).as_str(),
            Some("node:hover")
        );
        assert_key_set(
            at(&bundle, &["tree", "dirty"]),
            &["full", "rectCount", "area"],
        );
        assert_eq!(
            at(&bundle, &["tree", "dirty", "area"]).as_f64(),
            Some(128.5)
        );
        match at(&bundle, &["tree", "duplicateIds"]) {
            Json::Arr(ids) => {
                let ids: Vec<&str> = ids.iter().filter_map(Json::as_str).collect();
                assert_eq!(ids, vec!["dup:a", "dup:b"]);
            }
            other => panic!("duplicateIds must be an array, got {}", other.dump()),
        }
        assert_key_set(
            at(&bundle, &["tree", "semanticRevision"]),
            &["count", "max", "nonZero"],
        );
        assert_eq!(
            at(&bundle, &["tree", "semanticRevision", "max"]).as_f64(),
            Some(9.0)
        );

        let shortcut = match at(&bundle, &["tree", "shortcuts"]) {
            Json::Arr(shortcuts) => shortcuts.first().expect("one shortcut"),
            other => panic!("shortcuts must be an array, got {}", other.dump()),
        };
        assert_key_set(
            shortcut,
            &["index", "binding", "key", "modifiers", "repeat", "command"],
        );
        assert_eq!(at(shortcut, &["binding"]).as_str(), Some("Ctrl+S"));
        assert_eq!(at(shortcut, &["modifiers"]).as_str(), Some("ctrl"));
        assert_eq!(at(shortcut, &["repeat"]).as_bool(), Some(false));
        assert_key_set(at(shortcut, &["command"]), &["kind", "name"]);
        assert_eq!(at(shortcut, &["command", "kind"]).as_str(), Some("app"));
        assert_eq!(at(shortcut, &["command", "name"]).as_str(), Some("save"));

        let conflict = match at(&bundle, &["tree", "shortcutConflicts"]) {
            Json::Arr(conflicts) => conflicts.first().expect("one shortcut conflict"),
            other => panic!("shortcutConflicts must be an array, got {}", other.dump()),
        };
        assert_key_set(
            conflict,
            &[
                "first",
                "second",
                "binding",
                "firstBinding",
                "secondBinding",
                "key",
                "modifiers",
            ],
        );
        assert_eq!(at(conflict, &["first"]).as_f64(), Some(0.0));
        assert_eq!(at(conflict, &["second"]).as_f64(), Some(1.0));

        let popup = match at(&bundle, &["tree", "popups"]) {
            Json::Arr(popups) => popups.first().expect("one popup"),
            other => panic!("popups must be an array, got {}", other.dump()),
        };
        assert_key_set(popup, &["id", "z", "native", "modal", "rect", "focus"]);
        assert_key_set(at(popup, &["rect"]), &["x", "y", "w", "h"]);
        assert_eq!(at(popup, &["id"]).as_str(), Some("popup:1"));
        assert_eq!(at(popup, &["focus"]).as_bool(), Some(true));

        let native_stack = at(&bundle, &["tree", "nativeStack"]);
        assert_key_set(
            native_stack,
            &[
                "generation",
                "available",
                "hosting",
                "visibleLayerCount",
                "modalPresent",
                "focusOwner",
                "pointerOwner",
                "pointerCaptureLossEpoch",
                "imeOwner",
            ],
        );
        assert_key_set(at(native_stack, &["focusOwner"]), &["kind", "id"]);
        assert_eq!(
            at(native_stack, &["focusOwner", "kind"]).as_str(),
            Some("popup")
        );
        assert_eq!(
            at(native_stack, &["focusOwner", "id"]).as_str(),
            Some("popup:1")
        );
        assert_eq!(
            at(native_stack, &["pointerOwner", "kind"]).as_str(),
            Some("main")
        );
        assert_eq!(
            at(native_stack, &["imeOwner", "kind"]).as_str(),
            Some("popup")
        );

        assert_key_set(
            at(&bundle, &["renderStats"]),
            &["frame", "backend", "presented", "stages", "counters"],
        );
        assert_eq!(at(&bundle, &["renderStats", "frame"]).as_f64(), Some(77.0));
        assert_eq!(
            at(&bundle, &["renderStats", "backend"]).as_str(),
            Some("soft")
        );
        let stages = at(&bundle, &["renderStats", "stages"]);
        assert!(
            matches!(stages, Json::Obj(fields) if fields.len() == StageId::ALL.len() + 1),
            "expected all stage slots plus one not-applicable marker, got {}",
            stages.dump()
        );
        assert_eq!(at(stages, &["event_dispatch"]).as_f64(), Some(12.5));
        assert_eq!(at(stages, &["layout"]).as_f64(), Some(7.0));
        assert_eq!(at(stages, &["upload"]), &Json::Null);
        assert_eq!(at(stages, &["gpu_execute"]), &Json::Null);
        assert_eq!(
            at(stages, &["gpu_execute.not_applicable"]).as_bool(),
            Some(true)
        );
        assert!(stages.get("upload.unavailable").is_none());
        assert!(stages.get("unknown_stage").is_none());
        assert_key_set(
            at(&bundle, &["renderStats", "counters"]),
            &[
                "dirty_rects",
                "damaged_pixels",
                "instance_pushed",
                "instance_drawn",
                "batches",
                "atlas_bytes",
                "skipped",
                "occluded",
            ],
        );
        assert_eq!(
            at(&bundle, &["renderStats", "counters", "damaged_pixels"]).as_f64(),
            Some(1200.0)
        );

        assert_key_set(
            at(&bundle, &["actionTrace"]),
            &["enabled", "capacity", "entryCount", "dropped", "entries"],
        );
        let entry = match at(&bundle, &["actionTrace", "entries"]) {
            Json::Arr(entries) => entries.first().expect("one action trace entry"),
            other => panic!("entries must be an array, got {}", other.dump()),
        };
        assert_key_set(
            entry,
            &[
                "sequence",
                "category",
                "target",
                "actionName",
                "result",
                "commandCount",
                "focusBefore",
                "focusAfter",
                "focusChanged",
                "shortcut",
            ],
        );
        assert_key_set(at(entry, &["result"]), &["handled", "redraw", "relayout"]);
        assert_eq!(at(entry, &["sequence"]).as_f64(), Some(7.0));
        assert_eq!(at(entry, &["target"]).as_str(), Some("node:focus"));
        assert_eq!(at(entry, &["actionName"]).as_str(), Some("click"));
        assert_eq!(at(entry, &["focusBefore"]).as_str(), Some("node:before"));
        assert_eq!(at(entry, &["focusAfter"]).as_str(), Some("node:focus"));
        assert_eq!(at(entry, &["focusChanged"]).as_bool(), Some(true));
        assert_eq!(at(entry, &["result", "handled"]).as_bool(), Some(true));
        assert_eq!(at(entry, &["result", "redraw"]).as_bool(), Some(true));
        assert_eq!(at(entry, &["result", "relayout"]).as_bool(), Some(false));
        let shortcut = at(entry, &["shortcut"]);
        assert_key_set(
            shortcut,
            &[
                "index",
                "binding",
                "repeat",
                "dispatched",
                "suppressedReason",
                "command",
            ],
        );
        assert_eq!(at(shortcut, &["index"]).as_f64(), Some(3.0));
        assert_eq!(at(shortcut, &["binding"]).as_str(), Some("Ctrl+Enter"));
        assert_eq!(at(shortcut, &["repeat"]).as_bool(), Some(false));
        assert_eq!(at(shortcut, &["dispatched"]).as_bool(), Some(true));
        assert_eq!(at(shortcut, &["suppressedReason"]), &Json::Null);
        assert_key_set(at(shortcut, &["command"]), &["kind", "name"]);
        assert_eq!(at(shortcut, &["command", "kind"]).as_str(), Some("app"));
        assert_eq!(at(shortcut, &["command", "name"]).as_str(), Some("save"));

        assert_no_secret(&bundle);
        assert_no_forbidden_keys(&bundle);
    }

    #[test]
    fn unknown_root_and_nested_fields_are_dropped() {
        let bundle = bundle_json(&fixture_snapshot(), meta(true));

        for key in [
            "unknownRoot",
            "unknown",
            "statsRaw",
            "args",
            "label",
            "path",
            "text",
            "value",
            "clipboard",
            "windowTitle",
            "env",
        ] {
            assert_key_absent(&bundle, key);
        }
        assert!(at(&bundle, &["renderStats", "stages"])
            .get("unknown_stage")
            .is_none());
        assert!(at(&bundle, &["renderStats", "stages"])
            .get("upload.unavailable")
            .is_none());
        assert_eq!(
            at(&bundle, &["debug", "profile", "max_frame"]).get("present_stage.unavailable"),
            Some(&Json::Null)
        );
        assert!(at(&bundle, &["debug", "profile"])
            .get("unknown_long_frame")
            .is_none());
        assert!(at(&bundle, &["debug", "profile", "max_frame"])
            .get("slowest_stage.secret")
            .is_none());
    }

    #[test]
    fn enum_strings_are_rebuilt_from_allowlists() {
        let source = Json::obj()
            .set("backend", SECRET)
            .set(
                "tree",
                Json::obj().set(
                    "nativeStack",
                    Json::obj()
                        .set("hosting", SECRET)
                        .set(
                            "focusOwner",
                            Json::obj().set("kind", SECRET).set("id", "popup:1"),
                        )
                        .set(
                            "pointerOwner",
                            Json::obj().set("kind", SECRET).set("id", "popup:2"),
                        )
                        .set(
                            "imeOwner",
                            Json::obj().set("kind", SECRET).set("id", "popup:3"),
                        ),
                ),
            )
            .set(
                "renderStats",
                Json::obj()
                    .set("backend", SECRET)
                    .set("stages", Json::obj().set("event_dispatch", 1.0f64)),
            )
            .set(
                "actionTrace",
                Json::obj().set(
                    "entries",
                    Json::Arr(vec![Json::obj().set("category", SECRET)]),
                ),
            );

        let bundle = bundle_from_snapshot_json(&source, meta(false));

        assert_no_secret(&bundle);
        assert_eq!(at(&bundle, &["snapshot", "backend"]), &Json::Null);
        assert_eq!(
            at(&bundle, &["tree", "nativeStack", "hosting"]),
            &Json::Null
        );
        for owner in ["focusOwner", "pointerOwner", "imeOwner"] {
            assert_eq!(
                at(&bundle, &["tree", "nativeStack", owner, "kind"]),
                &Json::Null,
                "{owner}.kind 必须按 allowlist 拒绝未知值"
            );
        }
        assert_eq!(at(&bundle, &["renderStats", "backend"]), &Json::Null);
        let entry = match at(&bundle, &["actionTrace", "entries"]) {
            Json::Arr(entries) => entries.first().expect("one entry"),
            other => panic!("entries must be an array, got {}", other.dump()),
        };
        assert_eq!(at(entry, &["category"]), &Json::Null);

        let allowed = Json::obj()
            .set("backend", "webgl2")
            .set(
                "tree",
                Json::obj().set(
                    "nativeStack",
                    Json::obj()
                        .set("hosting", "nativeWhenClipped")
                        .set("focusOwner", Json::obj().set("kind", "lost")),
                ),
            )
            .set(
                "renderStats",
                Json::obj()
                    .set("backend", "2d")
                    .set("stages", Json::obj().set("event_dispatch", 1.0f64)),
            )
            .set(
                "actionTrace",
                Json::obj().set(
                    "entries",
                    Json::Arr(vec![Json::obj().set("category", "event")]),
                ),
            );
        let allowed = bundle_from_snapshot_json(&allowed, meta(false));
        assert_eq!(
            at(&allowed, &["snapshot", "backend"]).as_str(),
            Some("webgl2")
        );
        assert_eq!(
            at(&allowed, &["tree", "nativeStack", "hosting"]).as_str(),
            Some("nativeWhenClipped")
        );
        assert_eq!(
            at(&allowed, &["tree", "nativeStack", "focusOwner", "kind"]).as_str(),
            Some("lost")
        );
        assert_eq!(
            at(&allowed, &["renderStats", "backend"]).as_str(),
            Some("2d")
        );
        let entry = match at(&allowed, &["actionTrace", "entries"]) {
            Json::Arr(entries) => entries.first().expect("one entry"),
            other => panic!("entries must be an array, got {}", other.dump()),
        };
        assert_eq!(at(entry, &["category"]).as_str(), Some("event"));
    }

    #[test]
    fn every_ui_trace_category_survives_diagnostic_sanitization() {
        let entries = Json::Arr(
            y901_ui::tree::DEBUG_TRACE_CATEGORIES
                .iter()
                .map(|category| Json::obj().set("category", *category))
                .collect(),
        );
        let source = Json::obj().set("actionTrace", Json::obj().set("entries", entries));
        let bundle = bundle_from_snapshot_json(&source, meta(false));
        let Json::Arr(sanitized) = at(&bundle, &["actionTrace", "entries"]) else {
            panic!("actionTrace.entries 必须是数组");
        };
        assert_eq!(sanitized.len(), y901_ui::tree::DEBUG_TRACE_CATEGORIES.len());
        for (entry, category) in sanitized.iter().zip(y901_ui::tree::DEBUG_TRACE_CATEGORIES) {
            assert_eq!(
                at(entry, &["category"]).as_str(),
                Some(*category),
                "合法 trace 类别 `{category}` 不得被脱敏为 null"
            );
        }

        let unknown = Json::obj().set(
            "actionTrace",
            Json::obj().set(
                "entries",
                Json::Arr(vec![Json::obj().set("category", "notARealCategory")]),
            ),
        );
        let unknown = bundle_from_snapshot_json(&unknown, meta(false));
        let Json::Arr(unknown_entries) = at(&unknown, &["actionTrace", "entries"]) else {
            panic!("actionTrace.entries 必须是数组");
        };
        assert_eq!(at(&unknown_entries[0], &["category"]), &Json::Null);
    }

    #[test]
    fn shortcut_fields_are_rebuilt_from_allowlists() {
        const SHORTCUT_SECRET: &str = "SHORTCUT_ARGS_SECRET_901";
        let secret = || {
            Json::obj()
                .set("value", SHORTCUT_SECRET)
                .set("path", SHORTCUT_SECRET)
        };
        let source = Json::obj().set(
            "tree",
            Json::obj()
                .set(
                    "shortcuts",
                    Json::Arr(vec![
                        Json::obj()
                            .set("index", 0u32)
                            .set("binding", "Ctrl+S")
                            .set("key", "s")
                            .set("modifiers", "ctrl")
                            .set("repeat", false)
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "app")
                                    .set("name", "save")
                                    .set("args", secret())
                                    .set("label", SHORTCUT_SECRET),
                            )
                            .set("args", secret())
                            .set("path", SHORTCUT_SECRET),
                        Json::obj()
                            .set("index", 1u32)
                            .set("binding", "Shift+F1")
                            .set("key", "F1")
                            .set("modifiers", "shift")
                            .set("repeat", true)
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "node")
                                    .set("target", "editor")
                                    .set("action", "commit")
                                    .set("args", secret()),
                            ),
                        Json::obj()
                            .set("index", 2u32)
                            .set("binding", "Ctrl+O")
                            .set("key", "o")
                            .set("modifiers", "ctrl")
                            .set("repeat", false)
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "shell")
                                    .set("name", "open")
                                    .set("args", secret()),
                            ),
                        Json::obj()
                            .set("index", 3u32)
                            .set("binding", "Hyper+K")
                            .set("key", "k")
                            .set("modifiers", "hyper")
                            .set("repeat", "yes")
                            .set(
                                "command",
                                Json::obj().set("kind", "app").set("name", "palette"),
                            ),
                        Json::obj()
                            .set("index", Json::Str(SHORTCUT_SECRET.to_string()))
                            .set(
                                "command",
                                Json::obj()
                                    .set("name", "save")
                                    .set("args", secret())
                                    .set("label", SHORTCUT_SECRET),
                            )
                            .set("unknown", secret()),
                        Json::obj()
                            .set("index", 5u32)
                            .set("binding", "Ctrl+P")
                            .set("key", "p")
                            .set("modifiers", "ctrl")
                            .set("command", Json::Str(SHORTCUT_SECRET.to_string())),
                        Json::Str(SHORTCUT_SECRET.to_string()),
                        Json::Null,
                    ]),
                )
                .set(
                    "shortcutConflicts",
                    Json::Arr(vec![
                        Json::obj()
                            .set("first", 0u32)
                            .set("second", 1u32)
                            .set("binding", "Ctrl+S")
                            .set("firstBinding", "Ctrl+S")
                            .set("secondBinding", "Ctrl+S")
                            .set("key", "s")
                            .set("modifiers", "ctrl")
                            .set("args", secret())
                            .set("path", SHORTCUT_SECRET),
                        Json::obj()
                            .set("first", 0u32)
                            .set("second", 2u32)
                            .set("modifiers", "hyper")
                            .set("command", Json::obj().set("args", secret())),
                        Json::Str(SHORTCUT_SECRET.to_string()),
                        Json::Null,
                    ]),
                ),
        );

        let bundle = bundle_from_snapshot_json(&source, meta(false));
        assert!(
            !bundle.dump().contains(SHORTCUT_SECRET),
            "快捷键命令参数或未知字段泄漏：{}",
            bundle.dump()
        );
        assert_no_forbidden_keys(&bundle);

        let shortcuts = match at(&bundle, &["tree", "shortcuts"]) {
            Json::Arr(shortcuts) => shortcuts,
            other => panic!("shortcuts must be an array, got {}", other.dump()),
        };
        assert_eq!(shortcuts.len(), 6, "非对象条目必须被丢弃");
        for shortcut in shortcuts {
            assert_key_set(
                shortcut,
                &["index", "binding", "key", "modifiers", "repeat", "command"],
            );
        }

        assert_key_set(at(&shortcuts[0], &["command"]), &["kind", "name"]);
        assert_eq!(
            at(&shortcuts[0], &["command", "kind"]).as_str(),
            Some("app")
        );
        assert_eq!(
            at(&shortcuts[0], &["command", "name"]).as_str(),
            Some("save")
        );

        assert_key_set(
            at(&shortcuts[1], &["command"]),
            &["kind", "target", "action"],
        );
        assert_eq!(
            at(&shortcuts[1], &["command", "kind"]).as_str(),
            Some("node")
        );
        assert_eq!(
            at(&shortcuts[1], &["command", "target"]).as_str(),
            Some("editor")
        );
        assert_eq!(
            at(&shortcuts[1], &["command", "action"]).as_str(),
            Some("commit")
        );

        assert_eq!(
            at(&shortcuts[2], &["command"]),
            &Json::Null,
            "未知 command kind 必须拒绝"
        );
        assert_eq!(
            at(&shortcuts[3], &["modifiers"]),
            &Json::Null,
            "未知 modifiers 必须拒绝"
        );
        assert_eq!(at(&shortcuts[3], &["repeat"]), &Json::Null);

        assert_eq!(at(&shortcuts[4], &["index"]), &Json::Null);
        assert_eq!(at(&shortcuts[4], &["binding"]), &Json::Null);
        assert_eq!(
            at(&shortcuts[4], &["command"]),
            &Json::Null,
            "缺少 kind 的 command 必须拒绝"
        );
        assert_eq!(
            at(&shortcuts[5], &["command"]),
            &Json::Null,
            "非对象 command 必须拒绝"
        );

        let conflicts = match at(&bundle, &["tree", "shortcutConflicts"]) {
            Json::Arr(conflicts) => conflicts,
            other => panic!("shortcutConflicts must be an array, got {}", other.dump()),
        };
        assert_eq!(conflicts.len(), 2, "非对象冲突条目必须被丢弃");
        assert_key_set(
            &conflicts[0],
            &[
                "first",
                "second",
                "binding",
                "firstBinding",
                "secondBinding",
                "key",
                "modifiers",
            ],
        );
        assert_eq!(
            at(&conflicts[1], &["modifiers"]),
            &Json::Null,
            "冲突条目也必须过滤未知 modifiers"
        );

        for empty_tree in [
            Json::obj()
                .set("shortcuts", Json::Null)
                .set("shortcutConflicts", Json::Num(3.0)),
            Json::obj()
                .set("shortcuts", Json::Str(SHORTCUT_SECRET.to_string()))
                .set("shortcutConflicts", Json::obj().set("args", secret())),
        ] {
            let bundle =
                bundle_from_snapshot_json(&Json::obj().set("tree", empty_tree), meta(false));
            match at(&bundle, &["tree", "shortcuts"]) {
                Json::Arr(shortcuts) => assert!(shortcuts.is_empty()),
                other => panic!("shortcuts must stay an array, got {}", other.dump()),
            }
            match at(&bundle, &["tree", "shortcutConflicts"]) {
                Json::Arr(conflicts) => assert!(conflicts.is_empty()),
                other => panic!("shortcutConflicts must stay an array, got {}", other.dump()),
            }
            assert!(!bundle.dump().contains(SHORTCUT_SECRET));
        }
    }

    #[test]
    fn action_shortcut_is_rebuilt_without_leaking_arguments() {
        const SHORTCUT_KEYS: &[&str] = &[
            "index",
            "binding",
            "repeat",
            "dispatched",
            "suppressedReason",
            "command",
        ];
        let source = Json::obj().set(
            "actionTrace",
            Json::obj().set("enabled", true).set(
                "entries",
                Json::Arr(vec![
                    Json::obj().set("shortcut", Json::Null),
                    Json::obj().set(
                        "shortcut",
                        Json::obj()
                            .set("index", Json::Str(SECRET.to_string()))
                            .set("binding", secret_object())
                            .set("repeat", "yes")
                            .set("dispatched", 1u32)
                            .set("suppressedReason", SECRET)
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "app")
                                    .set("name", "save")
                                    .set("args", secret_object())
                                    .set("path", SECRET),
                            )
                            .set("args", secret_object())
                            .set("secret", SECRET),
                    ),
                    Json::obj().set(
                        "shortcut",
                        Json::obj()
                            .set("index", 1u32)
                            .set("binding", "Ctrl+R")
                            .set("repeat", true)
                            .set("dispatched", false)
                            .set("suppressedReason", "repeatDisabled")
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "shell")
                                    .set("name", "open")
                                    .set("args", secret_object()),
                            ),
                    ),
                    Json::obj().set(
                        "shortcut",
                        Json::obj()
                            .set("index", 2u32)
                            .set("binding", "Ctrl+O")
                            .set("repeat", false)
                            .set("dispatched", false)
                            .set("suppressedReason", Json::Null)
                            .set("command", Json::Str(SECRET.to_string())),
                    ),
                    Json::obj().set(
                        "shortcut",
                        Json::obj()
                            .set("index", 3u32)
                            .set("binding", "Shift+F1")
                            .set("repeat", false)
                            .set("dispatched", true)
                            .set("suppressedReason", Json::Null)
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "node")
                                    .set("target", "node:editor")
                                    .set("action", "commit")
                                    .set("args", secret_object())
                                    .set("label", SECRET),
                            ),
                    ),
                    Json::obj().set("shortcut", SECRET),
                    Json::obj().set(
                        "shortcut",
                        Json::obj()
                            .set("index", 5u32)
                            .set("binding", "Ctrl+P")
                            .set("repeat", false)
                            .set("dispatched", true)
                            .set("suppressedReason", "repeatDisabled")
                            .set(
                                "command",
                                Json::obj()
                                    .set("kind", "app")
                                    .set("name", secret_object())
                                    .set("args", secret_object()),
                            ),
                    ),
                    Json::obj(),
                ]),
            ),
        );

        let bundle = bundle_from_snapshot_json(&source, meta(false));
        let entries = match at(&bundle, &["actionTrace", "entries"]) {
            Json::Arr(entries) => entries,
            other => panic!("entries must be an array, got {}", other.dump()),
        };
        assert_eq!(entries.len(), 8);
        for index in [1, 2, 3, 4, 6] {
            assert_key_set(at(&entries[index], &["shortcut"]), SHORTCUT_KEYS);
        }

        assert_eq!(at(&entries[0], &["shortcut"]), &Json::Null);
        let malformed = at(&entries[1], &["shortcut"]);
        assert_eq!(at(malformed, &["index"]), &Json::Null);
        assert_eq!(at(malformed, &["binding"]), &Json::Null);
        assert_eq!(at(malformed, &["repeat"]), &Json::Null);
        assert_eq!(at(malformed, &["dispatched"]), &Json::Null);
        assert_eq!(at(malformed, &["suppressedReason"]), &Json::Null);
        assert_key_set(at(malformed, &["command"]), &["kind", "name"]);
        assert_eq!(at(malformed, &["command", "kind"]).as_str(), Some("app"));
        assert_eq!(at(malformed, &["command", "name"]).as_str(), Some("save"));

        assert_eq!(
            at(&entries[2], &["shortcut", "suppressedReason"]).as_str(),
            Some("repeatDisabled")
        );
        assert_eq!(
            at(&entries[2], &["shortcut", "command"]),
            &Json::Null,
            "未知 command kind 必须拒绝"
        );
        assert_eq!(
            at(&entries[3], &["shortcut", "command"]),
            &Json::Null,
            "非对象 command 必须拒绝"
        );

        let node = at(&entries[4], &["shortcut", "command"]);
        assert_key_set(node, &["kind", "target", "action"]);
        assert_eq!(at(node, &["kind"]).as_str(), Some("node"));
        assert_eq!(at(node, &["target"]).as_str(), Some("node:editor"));
        assert_eq!(at(node, &["action"]).as_str(), Some("commit"));

        assert_eq!(at(&entries[5], &["shortcut"]), &Json::Null);
        let invalid_name = at(&entries[6], &["shortcut", "command"]);
        assert_key_set(invalid_name, &["kind", "name"]);
        assert_eq!(at(invalid_name, &["kind"]).as_str(), Some("app"));
        assert_eq!(at(invalid_name, &["name"]), &Json::Null);
        assert_eq!(at(&entries[7], &["shortcut"]), &Json::Null);

        assert_no_secret(&bundle);
        assert_no_forbidden_keys(&bundle);
    }

    #[test]
    fn diagnostic_profile_preserves_web_snapshot_nullable_fields() {
        let snapshot = DebugSnapshot {
            schema_version: 1,
            generation: 1,
            frame_id: 1,
            backend: Some(BackendKind::Web),
            json: Json::obj().set(
                "debug",
                Json::obj().set(
                    "profile",
                    Json::obj()
                        .set("long_frame_threshold_us", Json::Null)
                        .set("long_frames", Json::Null)
                        .set("long_frame_ratio_ppm", Json::Null)
                        .set(
                            "max_frame",
                            Json::obj()
                                .set("slowest_stage", Json::Null)
                                .set("slowest_stage_us", Json::Null)
                                .set("slowest_stage.unavailable", "本帧没有可分离的已测阶段")
                                .set(
                                    "present_stage.unavailable",
                                    "后端未上报可分离的上屏等价阶段",
                                )
                                .set("unknown_stage", SECRET),
                        )
                        .set("unknown_long_frame", SECRET),
                ),
            ),
        };
        let bundle = bundle_json(&snapshot, meta(false));
        let profile = at(&bundle, &["debug", "profile"]);
        let max_frame = at(profile, &["max_frame"]);

        assert_key_set(
            profile,
            &[
                "schema_version",
                "samples",
                "window_frames",
                "p50_us",
                "p95_us",
                "p99_us",
                "max_us",
                "long_frame_threshold_us",
                "long_frames",
                "long_frame_ratio_ppm",
                "max_frame",
            ],
        );
        assert_key_set(
            max_frame,
            &[
                "had_work",
                "need_layout",
                "presented",
                "total_frame",
                "present_stage",
                "present_stage_us",
                "slowest_stage",
                "slowest_stage_us",
                "present_stage.unavailable",
                "slowest_stage.unavailable",
            ],
        );
        assert_eq!(profile.get("long_frame_threshold_us"), Some(&Json::Null));
        assert_eq!(profile.get("long_frames"), Some(&Json::Null));
        assert_eq!(profile.get("long_frame_ratio_ppm"), Some(&Json::Null));
        assert_eq!(max_frame.get("slowest_stage"), Some(&Json::Null));
        assert_eq!(max_frame.get("slowest_stage_us"), Some(&Json::Null));
        assert_eq!(
            max_frame
                .get("slowest_stage.unavailable")
                .and_then(Json::as_str),
            Some("本帧没有可分离的已测阶段")
        );
        assert_eq!(
            max_frame
                .get("present_stage.unavailable")
                .and_then(Json::as_str),
            Some("后端未上报可分离的上屏等价阶段")
        );
        assert!(profile.get("unknown_long_frame").is_none());
        assert!(max_frame.get("unknown_stage").is_none());
        assert_no_secret(&bundle);
    }

    #[test]
    fn profile_unavailable_reason_text_is_strictly_allowlisted() {
        const SLOWEST_SECRET: &str = "SLOWEST_UNAVAILABLE_SECRET_901";
        const PRESENT_SECRET: &str = "PRESENT_UNAVAILABLE_SECRET_901";

        let snapshot = DebugSnapshot {
            schema_version: 1,
            generation: 1,
            frame_id: 1,
            backend: Some(BackendKind::Web),
            json: Json::obj().set(
                "debug",
                Json::obj().set(
                    "profile",
                    Json::obj().set(
                        "max_frame",
                        Json::obj()
                            .set("slowest_stage.unavailable", SLOWEST_SECRET)
                            .set("present_stage.unavailable", PRESENT_SECRET),
                    ),
                ),
            ),
        };
        let bundle = bundle_json(&snapshot, meta(false));
        let max_frame = at(&bundle, &["debug", "profile", "max_frame"]);

        assert_eq!(
            max_frame.get("slowest_stage.unavailable"),
            Some(&Json::Null)
        );
        assert_eq!(
            max_frame.get("present_stage.unavailable"),
            Some(&Json::Null)
        );
        let dump = bundle.dump();
        assert!(
            !dump.contains(SLOWEST_SECRET),
            "slowest reason leaked: {dump}"
        );
        assert!(
            !dump.contains(PRESENT_SECRET),
            "present reason leaked: {dump}"
        );
    }

    #[test]
    fn profile_stage_names_are_strictly_allowlisted() {
        const PRESENT_SECRET: &str = "PRESENT_STAGE_SECRET_901";
        const SLOWEST_SECRET: &str = "SLOWEST_STAGE_SECRET_901";

        let snapshot = DebugSnapshot {
            schema_version: 1,
            generation: 1,
            frame_id: 1,
            backend: Some(BackendKind::Web),
            json: Json::obj().set(
                "debug",
                Json::obj().set(
                    "profile",
                    Json::obj().set(
                        "max_frame",
                        Json::obj()
                            .set("present_stage", PRESENT_SECRET)
                            .set("slowest_stage", SLOWEST_SECRET),
                    ),
                ),
            ),
        };
        let bundle = bundle_json(&snapshot, meta(false));
        let max_frame = at(&bundle, &["debug", "profile", "max_frame"]);

        assert_eq!(max_frame.get("present_stage"), Some(&Json::Null));
        assert_eq!(max_frame.get("slowest_stage"), Some(&Json::Null));
        let dump = bundle.dump();
        assert!(
            !dump.contains(PRESENT_SECRET),
            "present stage leaked: {dump}"
        );
        assert!(
            !dump.contains(SLOWEST_SECRET),
            "slowest stage leaked: {dump}"
        );
    }

    #[test]
    fn malformed_and_missing_sections_are_safe() {
        let snapshot = DebugSnapshot {
            schema_version: 0,
            generation: 3,
            frame_id: 0,
            backend: None,
            json: Json::obj()
                .set("frame", Json::Str(SECRET.to_string()))
                .set("debug", Json::Arr(vec![Json::Str(SECRET.to_string())]))
                .set("tree", Json::Num(3.0))
                .set("renderStats", Json::Str(SECRET.to_string()))
                .set("actionTrace", Json::Bool(true))
                .set("label", SECRET),
        };
        let bundle = bundle_json(
            &snapshot,
            DiagnosticMeta {
                dpi_scale: f32::NAN,
                ..Default::default()
            },
        );

        assert_key_set(
            &bundle,
            &[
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
            ],
        );
        assert!(matches!(at(&bundle, &["frame"]), Json::Obj(_)));
        assert!(matches!(at(&bundle, &["debug"]), Json::Obj(_)));
        assert!(matches!(at(&bundle, &["tree"]), Json::Obj(_)));
        assert_eq!(at(&bundle, &["renderStats"]), &Json::Null);
        assert_eq!(at(&bundle, &["snapshot", "backend"]), &Json::Null);
        assert_eq!(
            at(&bundle, &["app", "dpiScale"]).as_f64(),
            Some(0.0),
            "non-finite DPI must not make invalid JSON"
        );
        assert_key_set(
            at(&bundle, &["actionTrace"]),
            &["enabled", "capacity", "entryCount", "dropped", "entries"],
        );
        assert_eq!(
            at(&bundle, &["actionTrace", "enabled"]).as_bool(),
            Some(false)
        );
        match at(&bundle, &["actionTrace", "entries"]) {
            Json::Arr(entries) => assert!(entries.is_empty()),
            other => panic!("entries must be an array, got {}", other.dump()),
        }
        assert_no_secret(&bundle);
    }

    #[test]
    fn empty_snapshot_has_all_root_sections() {
        let snapshot = DebugSnapshot {
            schema_version: 1,
            generation: 0,
            frame_id: 0,
            backend: None,
            json: Json::obj(),
        };
        let bundle = bundle_json(&snapshot, DiagnosticMeta::default());

        assert_key_set(
            &bundle,
            &[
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
            ],
        );
        assert_eq!(at(&bundle, &["renderStats"]), &Json::Null);
        assert!(
            bundle.get("ActionTrace").is_none(),
            "unknown root key must not exist"
        );
        assert!(matches!(at(&bundle, &["frame"]), Json::Obj(_)));
        assert!(matches!(at(&bundle, &["debug"]), Json::Obj(_)));
        assert!(matches!(at(&bundle, &["tree"]), Json::Obj(_)));
        assert_eq!(
            at(&bundle, &["privacy", "inputTextRecorded"]).as_bool(),
            Some(false)
        );
        assert_eq!(at(&bundle, &["app", "dpiScale"]).as_f64(), Some(1.0));
    }

    #[test]
    fn root_action_trace_is_supported_and_sanitized() {
        let tree = Json::obj().set("nodeCount", 1u32).set("label", SECRET);
        let snapshot = DebugSnapshot {
            schema_version: 1,
            generation: 1,
            frame_id: 1,
            backend: Some(BackendKind::D3d11),
            json: Json::obj()
                .set("tree", tree)
                .set("actionTrace", action_trace_fixture()),
        };
        let bundle = bundle_json(&snapshot, meta(false));

        assert_eq!(
            at(&bundle, &["snapshot", "backend"]).as_str(),
            Some("d3d11")
        );
        match at(&bundle, &["actionTrace", "entries"]) {
            Json::Arr(entries) => {
                assert_eq!(entries.len(), 1);
                assert_key_set(
                    &entries[0],
                    &[
                        "sequence",
                        "category",
                        "target",
                        "actionName",
                        "result",
                        "commandCount",
                        "focusBefore",
                        "focusAfter",
                        "focusChanged",
                        "shortcut",
                    ],
                );
                assert_eq!(at(&entries[0], &["sequence"]).as_f64(), Some(7.0));
            }
            other => panic!("entries must be an array, got {}", other.dump()),
        }
        assert_no_secret(&bundle);
        assert_no_forbidden_keys(&bundle);
    }

    #[test]
    fn privacy_flags_are_meta_authoritative() {
        let snapshot = fixture_snapshot();
        let redacted = bundle_json(&snapshot, meta(false));
        assert_eq!(
            at(&redacted, &["privacy", "inputTextRecorded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&redacted, &["privacy", "textIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&redacted, &["privacy", "clipboardIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&redacted, &["privacy", "imeTextIncluded"]).as_bool(),
            Some(false)
        );
        assert_eq!(
            at(&redacted, &["privacy", "filePathsIncluded"]).as_bool(),
            Some(false)
        );

        let recorded = bundle_json(&snapshot, meta(true));
        assert_eq!(
            at(&recorded, &["privacy", "inputTextRecorded"]).as_bool(),
            Some(true)
        );
        assert_eq!(
            at(&recorded, &["privacy", "textIncluded"]).as_bool(),
            Some(false)
        );
        assert_no_secret(&redacted);
        assert_no_secret(&recorded);
    }

    #[test]
    fn non_finite_dpi_is_normalized() {
        let snapshot = DebugSnapshot {
            schema_version: 1,
            generation: 0,
            frame_id: 0,
            backend: None,
            json: Json::obj(),
        };

        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let bundle = bundle_json(
                &snapshot,
                DiagnosticMeta {
                    dpi_scale: value,
                    ..DiagnosticMeta::default()
                },
            );
            assert_eq!(
                at(&bundle, &["app", "dpiScale"]).as_f64(),
                Some(0.0),
                "non-finite DPI {value} must normalize to 0.0"
            );
            assert!(bundle.dump().contains("\"dpiScale\":0"));
        }

        let bundle = bundle_json(
            &snapshot,
            DiagnosticMeta {
                dpi_scale: 2.0,
                ..DiagnosticMeta::default()
            },
        );
        assert_eq!(at(&bundle, &["app", "dpiScale"]).as_f64(), Some(2.0));
    }
}
