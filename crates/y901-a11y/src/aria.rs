//! **ARIA 镜像**：把语义树映射成 DOM 可用的角色与 `aria-*` 属性。
//!
//! ## 为什么 Web 端不能直接用 AccessKit
//!
//! Windows 走 UIA、Linux 走 AT-SPI，两者都能接收一棵"无障碍树"对象。浏览器不一样：
//! 读屏器只认 **DOM**。canvas 里画出来的东西对 DOM 是不存在的，所以必须把语义树
//! **镜像**成一份隐藏的 DOM —— 属性名与取值规则就是 WAI-ARIA。
//!
//! 本模块只做**纯映射**（角色名 + 属性列表 + 树结构），不碰 `web_sys`/`bindings`：
//! 这样它能在任何平台上单测，浏览器后端只负责"把结果写进 DOM"。
//!
//! ## 明确的边界
//!
//! - 只输出**静态**属性，不处理焦点移动、事件转发、live region 的播报调度（DOM 属性
//!   `aria-live` 交给浏览器）；
//! - canvas 缺少"文本光标位置"的语义，输入框只能暴露当前值而不是真实光标；
//! - `textbox` 的当前值走**文本内容**（WAI-ARIA / Core-AAM 的可编辑文本约定），
//!   `aria-valuetext` 只用于 slider / progressbar 等范围型角色；
//! - 节点 id 会编码成 HTML 安全、稳定的 `id`，供 `aria-activedescendant` /
//!   `aria-labelledby` / `aria-describedby` 引用；不做 `aria-owns`
//!   （我们的语义树本身就是一棵树）。

use std::collections::HashSet;

use y901_ui::{ActionSpec, InputKind, Json, LiveRegion, NodeInfo, Semantics};

/// 敏感值的固定占位文本。
///
/// **一次都不能把原文写进 DOM**：即使控件自己的 `Semantics` 已经打码，
/// 通用语义层仍可能被别的控件/宿主填入明文。ARIA 映射是最后一道出口，
/// 对 `sensitive` 节点只输出固定占位，不转发 `Semantics::value`。
pub const SENSITIVE_VALUE_PLACEHOLDER: &str = "敏感内容已隐藏";

/// 动作清单属性名（生产端与 Web 消费端共用，避免字符串漂移）。
pub const ACTIONS_ATTR: &str = "data-y901-actions";

/// 动作参数表属性名。值是 JSON 对象：`{"动作名": {参数对象}}`。
///
/// **只由本模块生产**：参数来自 [`Semantics::state`] 的保留键
/// [`ACTION_ARGS_STATE_KEY`]，并且只转发显式声明且通过
/// [`validated_action_args`] 的带参动作。
pub const ACTION_ARGS_ATTR: &str = "data-y901-action-args";

/// [`Semantics::state`] 中承载动作参数表的保留键。
///
/// 形状：
///
/// ```json
/// {"a11y.action_args":{"select_row":{"value":1}}}
/// ```
///
/// 键是动作名，值是参数对象。未在 [`Semantics::actions`] 声明的动作、
/// 无参数动作、缺参/类型不匹配/夹带额外键的参数都会被静默省略；
/// `sensitive` 节点**整张参数表都不进 DOM**。
pub const ACTION_ARGS_STATE_KEY: &str = "a11y.action_args";

/// JSON 里不能出现 `NaN` / `±Infinity`：`Json::dump` 会把它们写成 `null`，
/// 消费端再解析时值已经被悄悄改掉。动作参数在写进 DOM 前必须拒绝这类值。
///
/// 递归判定由 [`y901_ui::Json::is_finite`] 统一提供，避免 ARIA 与 UI
/// 严格动作校验各维护一套范围/容器遍历规则。
pub fn json_is_finite(value: &Json) -> bool {
    value.is_finite()
}

/// 在 ARIA 边界校验并规范化动作参数。
///
/// 这比通用的 [`ActionSpec::validate_args`] 更严格：
/// - `InputKind::None` 只接受空对象 `{}`，不能借动作名携带任何键；
/// - 带参动作只接受 `spec.arg_name()` 一个键，额外键一律拒绝；
/// - 所有数值递归检查有限性，拒绝 `NaN` / `±Infinity`。
///
/// 返回规范化后的参数对象；非法参数返回 `None`。生产端和 Web 消费端共用
/// 这一规则，避免 DOM 里出现“生产端能写、消费端却按另一套规则解释”的分叉。
pub fn validated_action_args(spec: &ActionSpec, args: &Json) -> Option<Json> {
    if !json_is_finite(args) {
        return None;
    }
    spec.validated_args(args).ok()
}

/// 一个镜像到 DOM 的节点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AriaNode {
    /// Y901 节点 id（写进 DOM 的 `data-y901-id`，便于反查与调试）。
    pub id: String,
    /// WAI-ARIA 角色名（`button` / `list` / `dialog` …）。
    pub role: &'static str,
    /// 要写到该元素上的属性（名, 值）。已按固定顺序排列，便于快照比对。
    pub attrs: Vec<(String, String)>,
    /// 元素的**文本内容**。
    ///
    /// 两类节点使用它：
    /// - `textbox`：ARIA 没有给普通 textbox 提供 `aria-valuetext`，
    ///   Chrome / Core-AAM 从元素的文本子树计算可访问值。范围型角色仍通过
    ///   `aria-valuetext` / `aria-valuenow` 表达，不写文本内容；
    /// - 应用级 live announcement 虚拟节点（`UiTree::announce`）：live region
    ///   的标准播报触发方式是**文本内容变化**，因此公告文本写进这里而不是
    ///   `aria-label`。
    pub text: String,
    /// 子节点（顺序即 DOM 顺序）。
    pub children: Vec<AriaNode>,
}

impl AriaNode {
    /// 取某个属性的值（测试与调试用）。
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// 是否是 `UiTree::announce` 生成的应用级 live 公告虚拟节点。
///
/// 依据是语义快照里公开约定的 `props["kind"] == "announcement"`（与控件
/// 自己的 `kind` 属性区分；虚拟节点的 id/role/live 都由框架统一生成）。
fn is_live_announcement(sem: &Semantics) -> bool {
    sem.props
        .iter()
        .any(|(name, value)| name == "kind" && value == "announcement")
}

/// 把 Y901 节点 id 编码成稳定、HTML 安全的 `id`。
///
/// HTML 的 `id` 不能含空白，ARIA 的引用属性又要求目标是一个**无歧义的 id token**。
/// Y901 的 id 可以包含 `#`、空格或中文（例如表格单元格 `tbl#r0c0`），因此不能直接
/// 写进 DOM。这里只保留 ASCII 字母数字与 `-`，其余字符（包括 `_`）一律编码为
/// `_u<十六进制码点>_`，保证映射是单射。
pub fn dom_id(id: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::from("y901-a11y-");
    if id.is_empty() {
        out.push_str("_none_");
        return out;
    }
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch);
        } else {
            // `write!` 到 String 不会失败；忽略返回值即可，避免为一个不可能的分支引入 unwrap。
            let _ = write!(out, "_u{:x}_", ch as u32);
        }
    }
    out
}

/// Y901 角色 → WAI-ARIA 角色。
///
/// 与 AccessKit 映射（[`crate::map_role`]）**分开维护**：两边角色集合并不相同
/// （ARIA 没有 `window`，AccessKit 没有 `application` 之外的等价物），
/// 硬合并会让一边永远用错角色。
pub fn aria_role(role: y901_ui::Role) -> &'static str {
    match role.as_str() {
        "window" => "application",
        "dialog" => "dialog",
        "panel" | "split_view" => "group",
        "scroll_view" => "group",
        "text" => "text",
        "button" => "button",
        "text_input" => "textbox",
        "search_input" => "searchbox",
        "number_input" => "spinbutton",
        "list" => "list",
        "list_item" => "listitem",
        "listbox" => "listbox",
        "option" => "option",
        "scrollbar" => "scrollbar",
        "menu" => "menu",
        "menu_bar" => "menubar",
        "menu_item" => "menuitem",
        "splitter" => "separator",
        "table" => "table",
        "grid" => "grid",
        "row" => "row",
        "cell" => "cell",
        "grid_cell" => "gridcell",
        "column_header" => "columnheader",
        "tree" => "tree",
        "tree_item" => "treeitem",
        "tab_list" => "tablist",
        "tab" => "tab",
        "tab_panel" => "tabpanel",
        "checkbox" => "checkbox",
        "switch" => "switch",
        "radio" => "radio",
        "radio_group" => "radiogroup",
        "slider" => "slider",
        "progress" => "progressbar",
        "combobox" => "combobox",
        "image" => "img",
        "alert" => "alert",
        "tooltip" => "tooltip",
        "form_field" | "group" => "group",
        "status" => "status",
        // 未知角色落到 "generic"：ARIA 里没有 "unknown"，generic 是最保守的选择。
        _ => "generic",
    }
}

/// 语义是否声明了多行文本编辑。
///
/// `TextArea` 在 `prop("multiline", "true")` 与 `state("multiline", true)`
/// 两个位置都写过历史数据；AccessKit 与 ARIA 两条出口必须用同一判定，
/// 否则同一控件在 Windows 与 Web 会被读成不同角色。
pub(crate) fn semantics_multiline(sem: &Semantics) -> bool {
    sem.props
        .iter()
        .any(|(name, value)| name == "multiline" && value == "true")
        || matches!(sem.state.get("multiline"), Some(Json::Bool(true)))
}

/// 从语义状态生成动作参数表；没有任何可安全发布的参数时返回 `None`。
///
/// 生产规则（与 Web 消费端的安全假设一一对应）：
/// - 只处理 `Semantics::actions` 里显式声明的动作，且按声明顺序输出；
/// - 只接受 JSON 对象参数，并经过 [`validated_action_args`] 的严格校验；
/// - 无参动作（[`InputKind::None`]）不转发任何参数，避免 `state` 里的
///   任意值借动作名进 DOM；
/// - `sensitive` 节点整张表都不输出。参数表最终会写进 DOM 属性，
///   因此**敏感值必须标记 `sensitive` 或不要放进参数表**。
fn action_args_attr(sem: &Semantics) -> Option<String> {
    if sem.sensitive || sem.disabled {
        return None;
    }
    let table = sem.state.get(ACTION_ARGS_STATE_KEY)?;
    if !matches!(table, Json::Obj(_)) {
        return None;
    }
    let mut seen = HashSet::new();
    let mut emitted: Vec<(String, Json)> = Vec::new();
    for spec in &sem.actions {
        if spec.name.is_empty() || !seen.insert(spec.name.as_str()) {
            continue;
        }
        if spec.input == InputKind::None {
            continue;
        }
        let Some(args @ Json::Obj(_)) = table.get(&spec.name) else {
            continue;
        };
        let Some(normalized) = validated_action_args(spec, args) else {
            continue;
        };
        emitted.push((spec.name.clone(), normalized));
    }
    if emitted.is_empty() {
        None
    } else {
        Some(Json::Obj(emitted).dump())
    }
}

/// 把语义状态翻译成 `aria-*` 属性。
fn aria_attrs(sem: &Semantics, role: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    // 应用级 live 公告的文本走元素文本内容（live region 的标准播报来源），
    // 不再重复写 `aria-label`，避免读屏器把同一段公告念两遍。
    if !sem.label.is_empty() && !is_live_announcement(sem) {
        out.push(("aria-label".into(), sem.label.clone()));
    }
    if is_live_announcement(sem) {
        out.push(("aria-atomic".into(), "true".into()));
    }
    if !sem.description.is_empty() {
        out.push((
            "aria-description".into(),
            if sem.sensitive {
                SENSITIVE_VALUE_PLACEHOLDER.into()
            } else {
                sem.description.clone()
            },
        ));
    }
    // `aria-valuetext` 只允许用在范围型角色上。普通 textbox 的值来自文本内容；
    // 其它角色（button / tabpanel …）的 value 不是 ARIA 值，硬塞会被浏览器忽略。
    if matches!(
        role,
        "slider" | "spinbutton" | "progressbar" | "scrollbar" | "separator"
    ) && !sem.value.is_empty()
    {
        if sem.sensitive {
            // `aria-valuenow` 会暴露原数值；敏感节点只留一个可理解的占位。
            out.push(("aria-valuetext".into(), SENSITIVE_VALUE_PLACEHOLDER.into()));
        } else {
            if let Ok(now) = sem.value.parse::<f64>() {
                if now.is_finite() {
                    out.push(("aria-valuenow".into(), sem.value.clone()));
                }
            }
            out.push(("aria-valuetext".into(), sem.value.clone()));
        }
    }
    // combobox 的值不是范围值，不能塞 `aria-valuetext`；但读屏仍需拿到
    // 当前选中文本。用私有 data 属性承载，Web 焦点代理据此播报。
    if role == "combobox" && !sem.value.is_empty() {
        out.push((
            "data-y901-value".into(),
            if sem.sensitive {
                SENSITIVE_VALUE_PLACEHOLDER.into()
            } else {
                sem.value.clone()
            },
        ));
    }
    // 文本输入镜像节点不是 contenteditable，但它在语义上仍是“可编辑文本”：
    // 真正的编辑焦点由隐藏原生 IME 代理承担。显式写 `aria-readonly=false`
    // 让 Chrome AXTree 暴露 readonly=false；`aria-multiline` 必须显式给出
    // true/false，否则 Chrome 会把所有 contenteditable 焦点面都报成多行。
    //
    // 注意：这里只描述控件语义，不把镜像节点变成可聚焦/可编辑 DOM；也不改变
    // 焦点归属。可编辑镜像的完整设计见
    // `docs/design/web-editable-a11y-mirror.md`。
    if role == "textbox" || role == "searchbox" || role == "spinbutton" {
        out.push((
            "aria-readonly".into(),
            if sem.disabled { "true" } else { "false" }.into(),
        ));
    }
    if role == "textbox" || role == "searchbox" {
        let multiline = semantics_multiline(sem);
        out.push((
            "aria-multiline".into(),
            if multiline { "true" } else { "false" }.into(),
        ));
    }
    if sem.disabled {
        out.push(("aria-disabled".into(), "true".into()));
    }
    if sem.required == Some(true) {
        out.push(("aria-required".into(), "true".into()));
    }
    if sem.invalid == Some(true) {
        out.push(("aria-invalid".into(), "true".into()));
    }
    if let Some(checked) = sem.checked {
        out.push(("aria-checked".into(), checked.to_string()));
    }
    if let Some(expanded) = sem.expanded {
        out.push(("aria-expanded".into(), expanded.to_string()));
    }
    if let Some(kind) = sem.has_popup {
        out.push(("aria-haspopup".into(), kind.as_str().into()));
    }
    if let Some(selected) = sem.selected {
        out.push(("aria-selected".into(), selected.to_string()));
    }
    if let Some(level) = sem.level {
        out.push(("aria-level".into(), level.to_string()));
    }
    if role == "dialog" {
        if let Some(modal) = sem.modal {
            out.push(("aria-modal".into(), modal.to_string()));
        }
    }
    if let Some((min, max)) = sem.value_range {
        out.push(("aria-valuemin".into(), min.to_string()));
        out.push(("aria-valuemax".into(), max.to_string()));
    }
    if matches!(role, "separator" | "slider" | "scrollbar") {
        if let Some(axis) = sem.orientation {
            out.push((
                "aria-orientation".into(),
                match axis {
                    y901_ui::Axis::Horizontal => "horizontal",
                    y901_ui::Axis::Vertical => "vertical",
                }
                .into(),
            ));
        }
    }
    if role == "columnheader" {
        if let Some(direction) = normalized_sort_direction(sem) {
            out.push(("aria-sort".into(), direction.into()));
        }
    }
    match sem.live {
        LiveRegion::Off => {}
        LiveRegion::Polite => out.push(("aria-live".into(), "polite".into())),
        LiveRegion::Assertive => out.push(("aria-live".into(), "assertive".into())),
    }
    if sem.sensitive {
        out.push(("data-y901-sensitive".into(), "true".into()));
    }
    // 私有动作清单：ARIA 本身没有"可执行动作名列表"属性，但 Web 后端的
    // 委托激活需要知道目标是否真的声明了 click / expand / collapse，不能
    // 靠角色猜。动作名必须是空格分隔的 token（框架内建动作都满足）。
    if !sem.disabled && !sem.actions.is_empty() {
        let actions = sem
            .actions
            .iter()
            .map(|spec| spec.name.as_str())
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !actions.is_empty() {
            out.push((ACTIONS_ATTR.into(), actions));
        }
    }
    if let Some(args) = action_args_attr(sem) {
        out.push((ACTION_ARGS_ATTR.into(), args));
    }
    out
}

/// 从 `state["sort"]` 读取并规范化列排序方向。
///
/// 同时接受 `asc` / `desc` 两个短别名，统一输出 WAI-ARIA 的
/// `ascending` / `descending` / `none`。未知值不猜，直接省略属性。
pub(crate) fn normalized_sort_direction(sem: &Semantics) -> Option<&'static str> {
    match sem.state.get("sort")?.as_str()? {
        "ascending" | "asc" => Some("ascending"),
        "descending" | "desc" => Some("descending"),
        "none" => Some("none"),
        _ => None,
    }
}

/// 递归把语义树映射成 ARIA 节点树。
///
/// 跳过规则与 AccessKit 路径一致：`exposed_to_ai == false` 的节点**连同子树**都不出现
/// （读屏器不该念出隐藏的对话框）。若根节点被跳过，返回 `None`。
pub fn to_aria_tree(root: &NodeInfo) -> Option<AriaNode> {
    if !root.semantics.exposed_to_ai {
        return None;
    }
    let mut ids = HashSet::new();
    collect_ids(root, &mut ids);
    to_aria_tree_with_ids(root, &ids)
}

fn collect_ids(node: &NodeInfo, ids: &mut HashSet<String>) {
    if !node.semantics.exposed_to_ai {
        return;
    }
    ids.insert(node.id.clone());
    for child in &node.children {
        collect_ids(child, ids);
    }
}

fn resolve_refs(raw_ids: &[String], ids: &HashSet<String>) -> Option<String> {
    let out = raw_ids
        .iter()
        .filter(|id| ids.contains(*id))
        .map(|id| dom_id(id))
        .collect::<Vec<_>>();
    if out.is_empty() {
        None
    } else {
        Some(out.join(" "))
    }
}

fn to_aria_tree_with_ids(root: &NodeInfo, ids: &HashSet<String>) -> Option<AriaNode> {
    if !root.semantics.exposed_to_ai {
        return None;
    }
    let role = aria_role(root.role);
    let mut attrs = aria_attrs(&root.semantics, role);
    let active_descendant = root
        .active_descendant
        .as_ref()
        .or(root.semantics.active_descendant.as_ref());
    if let Some(target) = active_descendant {
        if ids.contains(target) {
            attrs.push(("aria-activedescendant".into(), dom_id(target)));
        }
    }
    if let Some(value) = resolve_refs(&root.semantics.labelled_by, ids) {
        attrs.push(("aria-labelledby".into(), value));
    }
    // 敏感节点不能通过 `aria-describedby` 把描述引用到普通文本节点：
    // 直接 description 已被替换为占位，引用目标却可能仍含原文。标签引用
    // (`aria-labelledby`) 仍保留——它是字段名等安全元数据的主要来源。
    if !root.semantics.sensitive {
        if let Some(value) = resolve_refs(&root.semantics.described_by, ids) {
            attrs.push(("aria-describedby".into(), value));
        }
    }
    if let Some(value) = resolve_refs(&root.semantics.controls, ids) {
        attrs.push(("aria-controls".into(), value));
    }
    if root.focused {
        // DOM 的焦点用属性标记；真正的 element.focus() 由后端决定（见平台说明）。
        attrs.push(("data-y901-focused".into(), "true".into()));
    }
    let text = if matches!(role, "textbox" | "searchbox") && !root.semantics.value.is_empty() {
        if root.semantics.sensitive {
            SENSITIVE_VALUE_PLACEHOLDER.to_string()
        } else {
            root.semantics.value.clone()
        }
    } else if is_live_announcement(&root.semantics) {
        root.semantics.label.clone()
    } else {
        String::new()
    };
    Some(AriaNode {
        id: root.id.clone(),
        role,
        attrs,
        text,
        children: root
            .children
            .iter()
            .filter_map(|child| to_aria_tree_with_ids(child, ids))
            .collect(),
    })
}

/// 统计镜像树里的节点数与最大深度（验收用：确认整棵树都在 DOM 里）。
pub fn stats(node: &AriaNode) -> (usize, usize) {
    let mut count = 1;
    let mut max_depth = 1;
    for child in &node.children {
        let (c, d) = stats(child);
        count += c;
        max_depth = max_depth.max(d + 1);
    }
    (count, max_depth)
}

/// 语义树指纹：`(role, id, attrs, children)` 的确定性摘要（FNV-1a）。
///
/// **用途只有一个**：让后端判断"这次推树和上次是不是同一棵树"，相同就跳过 DOM 重建。
/// 动画帧里位置/颜色在动、语义通常不动 —— 每帧重建会让读屏器看到一棵全新的树。
///
/// 不承诺跨版本稳定（不是对外 API 契约），只保证：同一棵 `AriaNode` 永远同值，
/// 不同结构极大概率不同值。`attrs` 的顺序由 [`to_aria_tree`] 固定。
pub fn tree_fingerprint(node: &AriaNode) -> u64 {
    fn feed(h: &mut u64, bytes: &[u8]) {
        for b in bytes {
            *h ^= *b as u64;
            *h = h.wrapping_mul(0x1000_0000_01b3);
        }
        // 每个字段后打分隔标记：否则 ("ab","c") 与 ("a","bc") 拼接后同值。
        *h ^= 0xff;
        *h = h.wrapping_mul(0x1000_0000_01b3);
    }
    fn walk(node: &AriaNode, h: &mut u64) {
        feed(h, node.role.as_bytes());
        feed(h, node.id.as_bytes());
        feed(h, node.text.as_bytes());
        for (name, value) in &node.attrs {
            feed(h, name.as_bytes());
            feed(h, value.as_bytes());
        }
        for child in &node.children {
            walk(child, h);
        }
        // 子树结束标记（同上：区分 "一个带子节点的节点" 与 "两个兄弟节点"）。
        feed(h, b"\xfe");
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    walk(node, &mut h);
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{Axis, InputKind, Json, PopupKind, Rect, Role, Semantics};

    fn node(id: &str, role: &'static str) -> NodeInfo {
        NodeInfo {
            id: id.to_string(),
            role: Role(role),
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            focused: false,
            semantics: Semantics::default().exposed(true),
            active_descendant: None,
            children: Vec::new(),
        }
    }

    #[test]
    fn roles_map_to_aria_names() {
        assert_eq!(aria_role(Role("button")), "button");
        assert_eq!(aria_role(Role("text_input")), "textbox");
        assert_eq!(aria_role(Role::SEARCH_INPUT), "searchbox");
        assert_eq!(aria_role(Role::NUMBER_INPUT), "spinbutton");
        assert_eq!(aria_role(Role("window")), "application");
        assert_eq!(aria_role(Role("dialog")), "dialog");
        assert_eq!(aria_role(Role("alert")), "alert");
        assert_eq!(aria_role(Role("tab_list")), "tablist");
        assert_eq!(aria_role(Role("tab")), "tab");
        assert_eq!(aria_role(Role("listbox")), "listbox");
        assert_eq!(aria_role(Role("option")), "option");
        assert_eq!(aria_role(Role("grid")), "grid");
        assert_eq!(aria_role(Role::GRID_CELL), "gridcell");
        assert_eq!(aria_role(Role("column_header")), "columnheader");
        assert_eq!(aria_role(Role::RADIO_GROUP), "radiogroup");
        assert_eq!(aria_role(Role::TOOLTIP), "tooltip");
        assert_eq!(aria_role(Role::FORM_FIELD), "group");
        assert_eq!(aria_role(Role::GROUP), "group");
        assert_eq!(aria_role(Role::STATUS), "status");
        assert_eq!(aria_role(Role::SPLITTER), "separator");
    }

    #[test]
    fn search_input_maps_to_searchbox_and_mirrors_text_value() {
        let mut n = node("search", "search_input");
        n.semantics = n.semantics.label("查找").value("query");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.role, "searchbox");
        assert_eq!(a.attr("aria-readonly"), Some("false"));
        assert_eq!(a.attr("aria-multiline"), Some("false"));
        assert_eq!(a.text, "query");
    }

    #[test]
    fn dom_ids_are_stable_and_html_safe() {
        assert_eq!(dom_id("user-in"), "y901-a11y-user-in");
        assert_eq!(dom_id("tbl#r0c0"), "y901-a11y-tbl_u23_r0c0");
        assert_eq!(dom_id("a b"), "y901-a11y-a_u20_b");
        assert_eq!(dom_id("名称"), "y901-a11y-_u540d__u79f0_");
        assert_eq!(dom_id(""), "y901-a11y-_none_");
        assert_ne!(dom_id("_u20_"), dom_id(" "), "编码必须是单射");
        let encoded = dom_id("a b#c");
        assert!(!encoded.contains(' ') && !encoded.contains('#'));
    }

    #[test]
    fn unknown_roles_fall_back_to_generic() {
        assert_eq!(aria_role(Role("terminal")), "generic");
        assert_eq!(aria_role(Role("")), "generic");
    }

    #[test]
    fn label_and_description_become_aria_attributes() {
        let mut n = node("btn", "button");
        n.semantics = n
            .semantics
            .label("Save")
            .description("Write the file to disk");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-label"), Some("Save"));
        assert_eq!(a.attr("aria-description"), Some("Write the file to disk"));
        assert_eq!(a.role, "button");
    }

    #[test]
    fn state_flags_map_to_the_right_aria_attributes() {
        let mut n = node("c", "checkbox");
        n.semantics = n
            .semantics
            .checked(true)
            .expanded(false)
            .selected(true)
            .level(2)
            .live(LiveRegion::Polite);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-checked"), Some("true"));
        assert_eq!(a.attr("aria-expanded"), Some("false"));
        assert_eq!(a.attr("aria-selected"), Some("true"));
        assert_eq!(a.attr("aria-level"), Some("2"));
        assert_eq!(a.attr("aria-live"), Some("polite"));
    }

    #[test]
    fn live_announcement_uses_text_content_and_aria_atomic() {
        let mut polite = node("__y901_live_polite", "status");
        polite.semantics = polite
            .semantics
            .label("Saved")
            .live(LiveRegion::Polite)
            .prop("kind", "announcement");
        let a = to_aria_tree(&polite).expect("polite announcement");
        assert_eq!(a.role, "status");
        assert_eq!(a.attr("aria-live"), Some("polite"));
        assert_eq!(a.attr("aria-atomic"), Some("true"));
        assert_eq!(a.attr("aria-label"), None);
        assert_eq!(a.text, "Saved");

        let mut assertive = node("__y901_live_assertive", "alert");
        assertive.semantics = assertive
            .semantics
            .label("Disk full")
            .live(LiveRegion::Assertive)
            .prop("kind", "announcement");
        let a = to_aria_tree(&assertive).expect("assertive announcement");
        assert_eq!(a.role, "alert");
        assert_eq!(a.attr("aria-live"), Some("assertive"));
        assert_eq!(a.attr("aria-atomic"), Some("true"));
        assert_eq!(a.attr("aria-label"), None);
        assert_eq!(a.text, "Disk full");
    }

    #[test]
    fn popup_kind_and_controls_map_to_aria_relationships() {
        let mut root = node("due", "combobox");
        root.semantics = root
            .semantics
            .has_popup(PopupKind::Grid)
            .controls("due-calendar")
            .controls("missing");
        root.children.push(node("due-calendar", "grid"));

        let a = to_aria_tree(&root).expect("tree");
        assert_eq!(a.attr("aria-haspopup"), Some("grid"));
        assert_eq!(
            a.attr("aria-controls"),
            Some("y901-a11y-due-calendar"),
            "只保留同一棵已暴露树里真实存在的控制目标"
        );
    }

    #[test]
    fn column_header_sort_state_maps_to_aria_sort() {
        let ascending = node("score", "column_header");
        let ascending = to_aria_tree(&NodeInfo {
            semantics: ascending.semantics.state("sort", "asc"),
            ..ascending
        })
        .expect("tree");
        assert_eq!(ascending.role, "columnheader");
        assert_eq!(ascending.attr("aria-sort"), Some("ascending"));

        let descending = node("score", "column_header");
        let descending = to_aria_tree(&NodeInfo {
            semantics: descending.semantics.state("sort", "descending"),
            ..descending
        })
        .expect("tree");
        assert_eq!(descending.attr("aria-sort"), Some("descending"));

        let unknown = node("score", "column_header");
        let unknown = to_aria_tree(&NodeInfo {
            semantics: unknown.semantics.state("sort", "sideways"),
            ..unknown
        })
        .expect("tree");
        assert_eq!(unknown.attr("aria-sort"), None, "未知排序方向不能猜");
    }

    #[test]
    fn absent_state_produces_no_attributes() {
        // 不设就不写：`aria-checked="false"` 和不写是两种语义，不能凭空补。
        let n = node("x", "button");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-checked"), None);
        assert_eq!(a.attr("aria-expanded"), None);
        assert_eq!(a.attr("aria-required"), None);
        assert_eq!(a.attr("aria-invalid"), None);
        assert_eq!(a.attr("aria-live"), None);
        assert_eq!(a.attr("aria-modal"), None);
        assert_eq!(a.attr(ACTIONS_ATTR), None);
        assert_eq!(a.attr(ACTION_ARGS_ATTR), None);
    }

    #[test]
    fn required_and_invalid_map_to_aria() {
        let mut n = node("email", "text_input");
        n.semantics = n.semantics.required(true).invalid(true);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-required"), Some("true"));
        assert_eq!(a.attr("aria-invalid"), Some("true"));

        let mut valid = node("name", "text_input");
        valid.semantics = valid.semantics.required(false).invalid(false);
        let a = to_aria_tree(&valid).expect("tree");
        assert_eq!(a.attr("aria-required"), None);
        assert_eq!(a.attr("aria-invalid"), None);
    }

    #[test]
    fn declared_actions_are_mirrored_for_web_activation() {
        let mut n = node("src", "tree_item");
        n.semantics = n
            .semantics
            .expanded(false)
            .action("collapse")
            .action("click")
            .action("expand");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(
            a.attr(ACTIONS_ATTR),
            Some("collapse click expand"),
            "动作顺序必须原样保留；Web 端据此决定激活映射"
        );
    }

    #[test]
    fn disabled_nodes_never_export_action_attributes() {
        let mut n = node("disabled", "button");
        n.semantics = n
            .semantics
            .disabled(true)
            .action("click")
            .action_spec("select_row", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("select_row", Json::obj().set("value", 1)),
            );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-disabled"), Some("true"));
        assert_eq!(a.attr(ACTIONS_ATTR), None);
        assert_eq!(a.attr(ACTION_ARGS_ATTR), None);
    }

    #[test]
    fn empty_action_names_do_not_emit_an_empty_token_list() {
        let mut n = node("x", "button");
        n.semantics = n.semantics.action("");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr(ACTIONS_ATTR), None);
    }

    #[test]
    fn parameterized_action_args_are_mirrored_from_state() {
        let mut n = node("history", "table");
        n.semantics = n
            .semantics
            .action_spec("select_row", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("select_row", Json::obj().set("value", 1)),
            );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr(ACTIONS_ATTR), Some("select_row"));
        assert_eq!(
            a.attr(ACTION_ARGS_ATTR),
            Some(r#"{"select_row":{"value":1}}"#),
            "参数表必须按动作声明顺序原样写入 DOM"
        );
    }

    #[test]
    fn named_action_arguments_use_the_declared_parameter_name() {
        let mut n = node("editor", "text");
        n.semantics = n
            .semantics
            .action_spec_named("set_color", InputKind::Text, "color")
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("set_color", Json::obj().set("color", "red")),
            );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(
            a.attr(ACTION_ARGS_ATTR),
            Some(r#"{"set_color":{"color":"red"}}"#)
        );
    }

    #[test]
    fn parameterless_actions_never_emit_action_args() {
        let mut n = node("save", "button");
        n.semantics = n.semantics.action("click").state(
            ACTION_ARGS_STATE_KEY,
            Json::obj().set("click", Json::obj().set("value", 1)),
        );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(
            a.attr(ACTION_ARGS_ATTR),
            None,
            "无参动作不能因为 state 里恰好有同名键就获得参数"
        );
    }

    #[test]
    fn invalid_or_undeclared_action_args_are_omitted() {
        // 带参动作缺参数。
        let mut missing = node("missing", "button");
        missing.semantics = missing
            .semantics
            .action_spec("select", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("select", Json::obj()),
            );
        assert_eq!(
            to_aria_tree(&missing).expect("tree").attr(ACTION_ARGS_ATTR),
            None
        );

        // 参数类型不匹配。
        let mut wrong_type = node("wrong-type", "button");
        wrong_type.semantics = wrong_type
            .semantics
            .action_spec("select", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("select", Json::obj().set("value", "2")),
            );
        assert_eq!(
            to_aria_tree(&wrong_type)
                .expect("tree")
                .attr(ACTION_ARGS_ATTR),
            None
        );

        // 非有限数值无法用 JSON 表示，不能写进 DOM 后被悄悄变成 null。
        let mut non_finite = node("non-finite", "button");
        non_finite.semantics = non_finite
            .semantics
            .action_spec("set_gain", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("set_gain", Json::obj().set("value", f64::NAN)),
            );
        assert_eq!(
            to_aria_tree(&non_finite)
                .expect("tree")
                .attr(ACTION_ARGS_ATTR),
            None
        );

        // 某个动作的参数不是对象。
        let mut non_object = node("non-object", "button");
        non_object.semantics = non_object
            .semantics
            .action_spec("select", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("select", Json::Num(2.0)),
            );
        assert_eq!(
            to_aria_tree(&non_object)
                .expect("tree")
                .attr(ACTION_ARGS_ATTR),
            None
        );

        // 参数表里出现未声明的动作。
        let mut undeclared = node("undeclared", "button");
        undeclared.semantics = undeclared.semantics.state(
            ACTION_ARGS_STATE_KEY,
            Json::obj().set("select", Json::obj().set("value", 2)),
        );
        assert_eq!(
            to_aria_tree(&undeclared)
                .expect("tree")
                .attr(ACTION_ARGS_ATTR),
            None
        );

        // 参数表本身不是对象。
        let mut bad_table = node("bad-table", "button");
        bad_table.semantics = bad_table
            .semantics
            .action_spec("select", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::Str("not an object".to_string()),
            );
        assert_eq!(
            to_aria_tree(&bad_table)
                .expect("tree")
                .attr(ACTION_ARGS_ATTR),
            None
        );
    }

    #[test]
    fn one_invalid_action_does_not_suppress_other_valid_args() {
        let mut n = node("mixed", "button");
        n.semantics = n
            .semantics
            .action_spec("select", InputKind::Number)
            .action_spec_named("set_color", InputKind::Text, "color")
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj()
                    .set("select", Json::obj())
                    .set("set_color", Json::obj().set("color", "red")),
            );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(
            a.attr(ACTION_ARGS_ATTR),
            Some(r#"{"set_color":{"color":"red"}}"#),
            "单个动作非法只省略该项，不拖累其它合法动作"
        );
    }

    #[test]
    fn json_finite_check_is_recursive() {
        let finite = Json::obj().set(
            "rows",
            Json::Arr(vec![
                Json::obj().set("value", 1),
                Json::obj().set("nested", Json::Arr(vec![Json::Num(2.0)])),
            ]),
        );
        assert!(json_is_finite(&finite));

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let value = Json::obj().set(
                "rows",
                Json::Arr(vec![
                    Json::obj().set("nested", Json::Arr(vec![Json::Num(bad)]))
                ]),
            );
            assert!(!json_is_finite(&value), "{bad} 必须被递归拒绝");
        }

        let overflow = Json::parse(r#"{"value":1e999}"#)
            .expect("1e999 是合法 JSON 数字，解析器应交给 f64 处理");
        assert!(
            !json_is_finite(&overflow),
            "JSON 解析出的非有限数值不能被当成有限参数"
        );
    }

    #[test]
    fn validated_action_args_enforces_the_exact_declared_shape() {
        let number = ActionSpec::new("select", InputKind::Number);
        assert_eq!(
            validated_action_args(&number, &Json::obj().set("value", 2)),
            Some(Json::obj().set("value", 2))
        );
        assert_eq!(
            validated_action_args(&number, &Json::obj().set("value", 2).set("extra", true)),
            None,
            "带参动作不能夹带未声明字段"
        );
        assert_eq!(validated_action_args(&number, &Json::obj()), None);
        assert_eq!(
            validated_action_args(&number, &Json::obj().set("value", f64::NAN)),
            None
        );

        let none = ActionSpec::new("close", InputKind::None);
        assert_eq!(
            validated_action_args(&none, &Json::obj()),
            Some(Json::obj())
        );
        assert_eq!(
            validated_action_args(&none, &Json::obj().set("unexpected", 1)),
            None,
            "无参动作只能携带空对象"
        );
    }

    #[test]
    fn duplicate_action_declarations_emit_one_action_args_entry() {
        let mut n = node("duplicate", "button");
        n.semantics = n
            .semantics
            .action_spec("select", InputKind::Number)
            .action_spec("select", InputKind::Number)
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("select", Json::obj().set("value", 1)),
            );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(
            a.attr(ACTION_ARGS_ATTR),
            Some(r#"{"select":{"value":1}}"#),
            "重复动作名不能在 JSON 对象里写两次"
        );
    }

    #[test]
    fn sensitive_nodes_never_export_action_args() {
        let mut n = node("login", "text_input");
        n.semantics = n
            .semantics
            .sensitive(true)
            .action_spec_named("login", InputKind::Text, "password")
            .state(
                ACTION_ARGS_STATE_KEY,
                Json::obj().set("login", Json::obj().set("password", "hunter2")),
            );
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(
            a.attr(ACTION_ARGS_ATTR),
            None,
            "敏感节点的动作参数不能写进 DOM"
        );
        assert!(
            !format!("{a:?}").contains("hunter2"),
            "敏感参数原文不能出现在 ARIA 节点里"
        );
    }

    #[test]
    fn modal_dialog_exports_aria_modal() {
        let mut dialog = node("dlg", "dialog");
        dialog.semantics = dialog.semantics.modal(true);
        let a = to_aria_tree(&dialog).expect("tree");
        assert_eq!(a.attr("aria-modal"), Some("true"));

        let mut button = node("btn", "button");
        button.semantics = button.semantics.modal(true);
        let a = to_aria_tree(&button).expect("tree");
        assert_eq!(
            a.attr("aria-modal"),
            None,
            "aria-modal 只对 dialog 角色输出"
        );
    }

    #[test]
    fn numeric_range_is_exported() {
        let mut n = node("s", "slider");
        n.semantics = n
            .semantics
            .value("0.5")
            .value_range(0.0, 1.0)
            .orientation(Axis::Horizontal);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-orientation"), Some("horizontal"));
        assert_eq!(a.attr("aria-valuemin"), Some("0"));
        assert_eq!(a.attr("aria-valuemax"), Some("1"));
        assert_eq!(a.attr("aria-valuenow"), Some("0.5"));
        assert_eq!(a.attr("aria-valuetext"), Some("0.5"));
        assert_eq!(a.text, "");
    }

    #[test]
    fn splitter_mirrors_as_separator_with_orientation_and_numeric_value() {
        let mut n = node("dock#split-left", "splitter");
        n.semantics = n
            .semantics
            .label("左侧分隔条")
            .value("200")
            .value_range(80.0, 518.0)
            .value_step(16.0)
            .orientation(Axis::Vertical)
            .action("click")
            .action_spec_named("step", InputKind::Number, "delta")
            .action_spec_named("set_value", InputKind::Number, "value");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.role, "separator");
        assert_eq!(a.attr("aria-label"), Some("左侧分隔条"));
        assert_eq!(a.attr("aria-orientation"), Some("vertical"));
        assert_eq!(a.attr("aria-valuemin"), Some("80"));
        assert_eq!(a.attr("aria-valuemax"), Some("518"));
        assert_eq!(a.attr("aria-valuenow"), Some("200"));
        assert_eq!(a.attr("aria-valuetext"), Some("200"));
        assert_eq!(a.text, "");
        let actions = a.attr(ACTIONS_ATTR).unwrap_or_default();
        for expected in ["click", "step", "set_value"] {
            assert!(
                actions
                    .split_ascii_whitespace()
                    .any(|name| name == expected),
                "分隔条必须声明 {expected}，实际：{actions}"
            );
        }

        let mut bottom = node("dock#split-bottom", "splitter");
        bottom.semantics = bottom.semantics.orientation(Axis::Horizontal);
        let a = to_aria_tree(&bottom).expect("tree");
        assert_eq!(a.attr("aria-orientation"), Some("horizontal"));
    }

    #[test]
    fn number_input_mirrors_as_spinbutton_with_range() {
        let mut n = node("count", "number_input");
        n.semantics = n
            .semantics
            .label("重试次数")
            .value("3")
            .value_range(1.0, 9.0);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.role, "spinbutton");
        assert_eq!(a.attr("aria-label"), Some("重试次数"));
        assert_eq!(a.attr("aria-valuemin"), Some("1"));
        assert_eq!(a.attr("aria-valuemax"), Some("9"));
        assert_eq!(a.attr("aria-valuenow"), Some("3"));
        assert_eq!(a.attr("aria-valuetext"), Some("3"));
        assert_eq!(a.attr("aria-readonly"), Some("false"));
        assert_eq!(a.attr("aria-multiline"), None);
        assert_eq!(a.text, "", "spinbutton 的值走 aria-value*，不是文本内容");
    }

    #[test]
    fn textbox_value_is_text_content_not_aria_valuetext() {
        let mut n = node("name", "text_input");
        n.semantics = n.semantics.label("用户名").value("admin");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.role, "textbox");
        assert_eq!(a.attr("aria-label"), Some("用户名"));
        assert_eq!(a.attr("aria-valuetext"), None);
        assert_eq!(a.attr("aria-readonly"), Some("false"));
        assert_eq!(a.attr("aria-multiline"), Some("false"));
        assert_eq!(a.text, "admin");
    }

    #[test]
    fn multiline_textbox_mirror_declares_aria_multiline() {
        let mut n = node("note", "text_input");
        n.semantics = n
            .semantics
            .label("Note")
            .value("line1\nline2")
            .prop("multiline", "true");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.role, "textbox");
        assert_eq!(a.attr("aria-readonly"), Some("false"));
        assert_eq!(a.attr("aria-multiline"), Some("true"));
        assert_eq!(a.text, "line1\nline2");
    }

    #[test]
    fn multiline_textbox_mirror_accepts_state_fallback() {
        let mut n = node("note", "text_input");
        n.semantics = n.semantics.state("multiline", true);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-multiline"), Some("true"));
    }

    #[test]
    fn disabled_textbox_mirror_is_readonly() {
        let mut n = node("name", "text_input");
        n.semantics = n.semantics.disabled(true);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-readonly"), Some("true"));
        assert_eq!(a.attr("aria-disabled"), Some("true"));
    }

    #[test]
    fn non_textbox_roles_do_not_get_textbox_editability_attrs() {
        let mut n = node("save", "button");
        n.semantics = n.semantics.prop("multiline", "true");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-readonly"), None);
        assert_eq!(a.attr("aria-multiline"), None);
    }

    #[test]
    fn non_range_value_does_not_emit_invalid_aria_valuetext() {
        let mut n = node("tabpanel", "tab_panel");
        n.semantics = n.semantics.value("2");
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-valuetext"), None);
        assert_eq!(a.attr("aria-valuenow"), None);
        assert_eq!(a.text, "");
    }

    #[test]
    fn disabled_and_focus_are_marked() {
        let mut n = node("b", "button");
        n.focused = true;
        n.semantics = n.semantics.disabled(true);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-disabled"), Some("true"));
        assert_eq!(a.attr("data-y901-focused"), Some("true"));
    }

    #[test]
    fn active_descendant_is_mapped_to_an_existing_dom_id() {
        let mut root = node("table", "table");
        root.active_descendant = Some("cell 0".into());
        root.children.push(node("cell 0", "cell"));
        let a = to_aria_tree(&root).expect("tree");
        assert_eq!(
            a.attr("aria-activedescendant"),
            Some("y901-a11y-cell_u20_0")
        );
        assert_eq!(a.children[0].id, "cell 0");
    }

    #[test]
    fn dangling_references_are_omitted() {
        let mut root = node("root", "table");
        root.active_descendant = Some("missing".into());
        root.semantics = root
            .semantics
            .labelled_by("missing-label")
            .described_by("missing-description")
            .controls("missing-control");
        let a = to_aria_tree(&root).expect("tree");
        assert_eq!(a.attr("aria-activedescendant"), None);
        assert_eq!(a.attr("aria-labelledby"), None);
        assert_eq!(a.attr("aria-describedby"), None);
        assert_eq!(a.attr("aria-controls"), None);
    }

    #[test]
    fn label_and_description_refs_use_dom_ids() {
        let mut root = node("dialog", "dialog");
        root.semantics = root
            .semantics
            .labelled_by("title")
            .described_by("hint")
            .described_by("missing");
        root.children.push(node("title", "text"));
        root.children.push(node("hint", "text"));
        let a = to_aria_tree(&root).expect("tree");
        assert_eq!(a.attr("aria-labelledby"), Some("y901-a11y-title"));
        assert_eq!(a.attr("aria-describedby"), Some("y901-a11y-hint"));
    }

    #[test]
    fn sensitive_nodes_never_emit_description_references() {
        let mut root = node("password", "text_input");
        root.semantics = root
            .semantics
            .sensitive(true)
            .labelled_by("label")
            .described_by("hint");
        root.children.push(node("label", "text"));
        root.children.push(node("hint", "text"));
        let a = to_aria_tree(&root).expect("tree");
        assert_eq!(
            a.attr("aria-labelledby"),
            Some("y901-a11y-label"),
            "敏感字段仍需要安全的字段名"
        );
        assert_eq!(
            a.attr("aria-describedby"),
            None,
            "敏感节点不得引用可能含原文的描述节点"
        );
    }

    #[test]
    fn unexposed_subtree_is_skipped_entirely() {
        let mut root = node("root", "window");
        let mut hidden = node("h", "panel");
        hidden.semantics = Semantics::default(); // exposed_to_ai = false
        hidden.children.push(node("deep", "button"));
        root.children.push(hidden);
        root.children.push(node("visible", "button"));
        let a = to_aria_tree(&root).expect("tree");
        assert_eq!(a.children.len(), 1, "隐藏子树不该进 DOM");
        assert_eq!(a.children[0].id, "visible");
    }

    #[test]
    fn unexposed_root_yields_no_tree() {
        let mut n = node("root", "window");
        n.semantics = Semantics::default();
        assert!(to_aria_tree(&n).is_none(), "根都不可见时不该建 DOM 镜像");
    }

    #[test]
    fn stats_counts_nodes_and_depth() {
        let mut root = node("root", "window");
        let mut a = node("a", "panel");
        a.children.push(node("a1", "button"));
        root.children.push(a);
        root.children.push(node("b", "button"));
        let tree = to_aria_tree(&root).expect("tree");
        assert_eq!(stats(&tree), (4, 3), "4 个节点、深度 3");
    }

    #[test]
    fn sensitive_nodes_are_marked_for_masking() {
        let mut n = node("pw", "text_input");
        n.semantics = n
            .semantics
            .value("hunter2")
            .description("hunter2 is the password")
            .sensitive(true);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("data-y901-sensitive"), Some("true"));
        assert_eq!(a.text, SENSITIVE_VALUE_PLACEHOLDER);
        assert_eq!(
            a.attr("aria-description"),
            Some(SENSITIVE_VALUE_PLACEHOLDER),
            "敏感描述不能原样进入 ARIA"
        );
        assert!(
            !format!("{a:?}").contains("hunter2"),
            "敏感 textbox 的原文不能出现在 ARIA 节点里"
        );
    }

    #[test]
    fn sensitive_range_values_are_not_exported() {
        let mut n = node("token-slider", "slider");
        n.semantics = n
            .semantics
            .value("0.75")
            .value_range(0.0, 1.0)
            .sensitive(true);
        let a = to_aria_tree(&n).expect("tree");
        assert_eq!(a.attr("aria-valuenow"), None, "原数值不能进 aria-valuenow");
        assert_eq!(a.attr("aria-valuetext"), Some(SENSITIVE_VALUE_PLACEHOLDER));
        assert_eq!(a.attr("aria-valuemin"), Some("0"));
        assert_eq!(a.attr("aria-valuemax"), Some("1"));
        assert!(
            !format!("{a:?}").contains("0.75"),
            "敏感范围值不能出现在 ARIA 节点里"
        );
    }

    #[test]
    fn fingerprint_is_stable_for_the_same_tree() {
        let mut root = node("root", "window");
        root.children.push(node("a", "button"));
        let t1 = to_aria_tree(&root).expect("tree");
        let t2 = to_aria_tree(&root).expect("tree");
        assert_eq!(tree_fingerprint(&t1), tree_fingerprint(&t2), "同树必须同值");
        assert_ne!(tree_fingerprint(&t1), 0, "0 是哨兵值（表示还没推过）");
    }

    #[test]
    fn fingerprint_changes_when_semantics_change() {
        let plain = to_aria_tree(&node("a", "button")).expect("tree");
        let mut labelled = node("a", "button");
        labelled.semantics = labelled.semantics.label("Save");
        let labelled = to_aria_tree(&labelled).expect("tree");
        assert_ne!(
            tree_fingerprint(&plain),
            tree_fingerprint(&labelled),
            "标签变了必须换指纹，否则镜像会停在旧文案"
        );
    }

    #[test]
    fn fingerprint_changes_when_action_args_change() {
        fn with_value(value: f64) -> AriaNode {
            let mut n = node("history", "table");
            n.semantics = n
                .semantics
                .action_spec("select_row", InputKind::Number)
                .state(
                    ACTION_ARGS_STATE_KEY,
                    Json::obj().set("select_row", Json::obj().set("value", value)),
                );
            to_aria_tree(&n).expect("tree")
        }

        assert_ne!(
            tree_fingerprint(&with_value(1.0)),
            tree_fingerprint(&with_value(2.0)),
            "动作参数变了必须换指纹，否则未上屏帧会保留旧动作"
        );
    }

    #[test]
    fn fingerprint_distinguishes_sibling_structure() {
        // 一个带子节点的节点 vs 两个兄弟节点：节点数相同、层数不同。
        let mut nested = node("root", "window");
        let mut mid = node("mid", "panel");
        mid.children.push(node("leaf", "button"));
        nested.children.push(mid);
        let mut siblings = node("root", "window");
        siblings.children.push(node("mid", "panel"));
        siblings.children.push(node("leaf", "button"));
        let f1 = tree_fingerprint(&to_aria_tree(&nested).expect("tree"));
        let f2 = tree_fingerprint(&to_aria_tree(&siblings).expect("tree"));
        assert_ne!(f1, f2, "嵌套与兄弟不能撞指纹");
    }

    #[test]
    fn fingerprint_does_not_collide_on_field_boundaries() {
        // ("ab","c") 与 ("a","bc") 若少了字段分隔符就会撞。
        let mut a = node("ab", "button");
        a.semantics = a.semantics.label("c");
        let mut b = node("a", "button");
        b.semantics = b.semantics.label("bc");
        assert_ne!(
            tree_fingerprint(&to_aria_tree(&a).expect("tree")),
            tree_fingerprint(&to_aria_tree(&b).expect("tree"))
        );
    }
}
