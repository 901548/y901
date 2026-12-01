//! **隐藏 DOM 的 ARIA 镜像**（feature `a11y`）。
//!
//! canvas 里画出来的东西对读屏器不存在，所以这里把语义树镜像成一份
//! **视觉上不可见、但仍在无障碍树里**的 DOM：
//!
//! ```text
//! <div id="y901-a11y" role="application"
//!      style="position:absolute;width:1px;height:1px;overflow:hidden;
//!             clip:rect(0 0 0 0);clip-path:inset(50%);white-space:nowrap">
//!   <div role="button" data-y901-id="btn" aria-label="Save"></div>
//!   …
//! </div>
//! ```
//!
//! ## 为什么用 `clip` + 1px 而不是 `display:none`
//!
//! `display:none` / `visibility:hidden` 会把节点**从无障碍树里移除** —— 那就等于没做。
//! 上面的写法是"对视觉隐藏但对 AT 可见"的标准做法。
//!
//! ## 每次推树都重建，但**语义没变就不碰 DOM**
//!
//! 增量 diff（节点增删、顺序变化、属性合并）的复杂度远高于收益：整棵树通常只有
//! 几十到几百个节点，重建一次在毫秒级。**宁可慢一点，也不要"DOM 与画面不一致"**。
//!
//! 但"每帧都重建"并不必要：动画帧里位置/颜色在动、语义（角色/标签/状态）通常不动。
//! 所以先用 [`y901_a11y::aria::tree_fingerprint`] 比对语义树指纹，相同就整帧跳过 ——
//! 否则读屏器每 16ms 看到一棵全新的无障碍树，轻则白做功，重则把当前朗读节点冲掉。
//!
//! ## 已知边界
//!
//! - 不接管焦点：`data-y901-focused` 只是标记，不做 `element.focus()`
//!   （canvas 自己管焦点，两边抢焦点会让输入法错乱）；
//! - **焦点代理只写名字/描述**：真实焦点属于隐藏的 IME `<input>`。我们同步当前
//!   Y901 控件的可访问名字、角色提示和值摘要，但**不写 `value`、不改 `role`** ——
//!   写 `value` 会让下一次按键接到旧内容后面，改 `role` 可能破坏输入法。
//!   角色提示走 `aria-description` 而不是 `aria-roledescription`：后者在 Chrome
//!   CDP 的 AX 属性里对非 ASCII 文本实测会变成乱码；
//! - 不做 live region 的播报调度（交给浏览器读 `aria-live`）；
//! - 不映射文本光标位置（canvas 无此语义）。

use y901_a11y::aria::{
    dom_id, to_aria_tree, tree_fingerprint, AriaNode, SENSITIVE_VALUE_PLACEHOLDER,
};
use y901_ui::NodeInfo;

use crate::bindings::{Document, Element};

/// 镜像容器的 DOM id。
pub const CONTAINER_ID: &str = "y901-a11y";

/// 容器的内联样式：对视觉隐藏、对无障碍可见。
const CONTAINER_STYLE: &str = "position:absolute;width:1px;height:1px;overflow:hidden;\
clip:rect(0 0 0 0);clip-path:inset(50%);white-space:nowrap;border:0;padding:0;margin:0";

const FOCUS_PROXY_ID_ATTR: &str = "data-y901-focus-proxy";
const FOCUS_PROXY_ATTRS: [&str; 4] = [
    "aria-label",
    "aria-description",
    "aria-roledescription",
    FOCUS_PROXY_ID_ATTR,
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct FocusProxy {
    y901_id: String,
    label: Option<String>,
    description: Option<String>,
}

impl FocusProxy {
    fn write(&self, input: &Element) {
        set_or_remove(input, "aria-label", self.label.as_deref());
        set_or_remove(input, "aria-description", self.description.as_deref());
        set_or_remove(input, FOCUS_PROXY_ID_ATTR, Some(self.y901_id.as_str()));
    }
}

fn set_or_remove(element: &Element, name: &str, value: Option<&str>) {
    match value {
        Some(value) if !value.is_empty() => element.set_attribute(name, value),
        _ => element.remove_attribute(name),
    }
}

/// ARIA 镜像：持有容器元素，每次推树时重建内容。
pub struct AriaMirror {
    container: Option<Element>,
    /// 最近一次成功推入镜像的节点数（0 = 空树或尚未推过）。
    published: usize,
    /// 最近一次推入的语义树指纹（0 = 还没推过）。
    ///
    /// 为什么要指纹：动画帧里**语义通常不变**（位置/颜色在变，角色/标签不变），
    /// 而每帧整棵重建 DOM 会让读屏器看到一个全新的无障碍树 —— 轻则白做功，重则
    /// 把读屏器的当前节点冲掉。指纹相同就**一个 DOM 操作都不做**。
    last_fingerprint: u64,
}

impl AriaMirror {
    /// 在文档里确保容器存在（不存在就建一个并挂到 `body`）。
    pub fn new(doc: &Document, body: &Element) -> Self {
        let container = match doc.get_element_by_id(CONTAINER_ID) {
            Some(el) => el,
            None => {
                let el = doc.create_element("div");
                el.set_attribute("id", CONTAINER_ID);
                // `aria-label` 给容器一个名字，否则读屏器只念"application"。
                el.set_attribute("aria-label", "Y901 application");
                body.append_child(&el);
                el
            }
        };
        // 容器已在文档里时也要确保角色与样式正确（热重启/重复初始化）。
        container.set_attribute("role", "application");
        container.set_attribute("style", CONTAINER_STYLE);
        Self {
            container: Some(container),
            published: 0,
            last_fingerprint: 0,
        }
    }

    /// 最近一次推入的节点数。
    pub fn published_nodes(&self) -> usize {
        self.published
    }

    /// 把语义树镜像进 DOM（语义未变时**不碰 DOM**）。
    ///
    /// 返回：镜像里当前的节点数（`0` = 根不可见，容器被清空）。
    pub fn publish(&mut self, doc: &Document, snapshot: &NodeInfo) -> usize {
        let Some(container) = self.container.as_ref() else {
            return 0;
        };
        let Some(tree) = to_aria_tree(snapshot) else {
            // 根不可见：容器里不该留任何东西。只在"之前推过"时才写 DOM。
            if self.published != 0 || self.last_fingerprint != 0 {
                container.set_text_content("");
                clear_focus_proxy(doc);
                self.published = 0;
                self.last_fingerprint = 0;
            }
            return 0;
        };
        let fingerprint = tree_fingerprint(&tree);
        if fingerprint == self.last_fingerprint && self.published > 0 {
            // 语义没变：跳过。（画面可能在动，但读屏器关心的东西没动。）
            return self.published;
        }
        // 清空：清空 `textContent` 会把所有子元素一起移除（比重建容器省事且可靠）。
        container.set_text_content("");
        let count = append_node(doc, container, &tree);
        apply_focus_proxy(doc, &tree);
        self.published = count;
        self.last_fingerprint = fingerprint;
        count
    }
}

/// 在浏览器里建立镜像：认领（或创建）`#y901-a11y` 容器，并把 `document` 句柄一并交回。
///
/// 返回 `None` = 当前环境没有 `window` / `document` / `body`（例如脚本在 `<head>` 里跑、
/// 页面还没有 body）。**不 panic、不报错**：无障碍是增强能力，不该让应用起不来。
pub fn init() -> Option<(AriaMirror, Document)> {
    let window = crate::bindings::global_window()?;
    let doc = window.document()?;
    let body = doc.body()?;
    let mirror = AriaMirror::new(&doc, &body);
    Some((mirror, doc))
}

/// 递归建元素：容器下的每个节点都是一个带 `role` 的 `div`。
///
/// 用 `div` 承载所有角色：**语义由 `role` 属性决定**，元素标签不影响读屏器。
fn append_node(doc: &Document, parent: &Element, node: &AriaNode) -> usize {
    let el = doc.create_element("div");
    el.set_attribute("id", &dom_id(&node.id));
    el.set_attribute("role", node.role);
    el.set_attribute("data-y901-id", &node.id);
    for (name, value) in &node.attrs {
        el.set_attribute(name, value);
    }
    // textbox 的可访问值来自文本内容（`aria-valuetext` 对 textbox 无效）。
    // 这些节点按语义树约定是叶子，先写文本再挂子节点不会丢内容。
    if !node.text.is_empty() {
        el.set_text_content(&node.text);
    }
    parent.append_child(&el);
    let mut count = 1;
    for child in &node.children {
        count += append_node(doc, &el, child);
    }
    count
}

fn focused_node(node: &AriaNode) -> Option<&AriaNode> {
    if node.attr("data-y901-focused") == Some("true") {
        return Some(node);
    }
    node.children.iter().find_map(focused_node)
}

/// 在子树里按 HTML 安全 id 查找节点。
fn find_by_dom_id<'a>(node: &'a AriaNode, target: &str) -> Option<&'a AriaNode> {
    if dom_id(&node.id) == target {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_by_dom_id(child, target))
}

/// 焦点节点的 `aria-activedescendant` 目标。
///
/// 只沿**子节点**找：活动后代按定义属于当前复合控件，不能把镜像里别处的
/// 同名目标误当成当前项。
fn active_descendant(node: &AriaNode) -> Option<&AriaNode> {
    let target = node.attr("aria-activedescendant")?;
    node.children
        .iter()
        .find_map(|child| find_by_dom_id(child, target))
}

fn active_descendant_prefix(role: &str) -> &'static str {
    match role {
        "cell" | "gridcell" => "当前单元格",
        "row" => "当前行",
        "treeitem" => "当前树节点",
        "tab" => "当前标签页",
        "listitem" => "当前列表项",
        "menuitem" => "当前菜单项",
        "option" => "当前选项",
        "button" => "当前按钮",
        _ => "当前项",
    }
}

fn active_descendant_phrase(node: &AriaNode) -> Option<String> {
    let target = active_descendant(node)?;
    let label = if target.attr("data-y901-sensitive") == Some("true") {
        SENSITIVE_VALUE_PLACEHOLDER.to_string()
    } else {
        target
            .attr("aria-label")
            .filter(|label| !label.is_empty())
            .or_else(|| target.attr("aria-valuetext"))
            .map(str::to_string)
            .or_else(|| {
                if target.text.is_empty() {
                    None
                } else {
                    Some(target.text.clone())
                }
            })?
    };
    Some(format!(
        "{}：{label}",
        active_descendant_prefix(target.role)
    ))
}

fn aria_role_description(role: &str) -> &'static str {
    match role {
        "application" => "应用",
        "dialog" => "对话框",
        "group" => "分组",
        "text" => "文本",
        "button" => "按钮",
        "textbox" => "文本输入框",
        "list" => "列表",
        "listitem" => "列表项",
        "listbox" => "列表框",
        "option" => "选项",
        "scrollbar" => "滚动条",
        "menu" => "菜单",
        "menubar" => "菜单栏",
        "menuitem" => "菜单项",
        "table" => "表格",
        "row" => "行",
        "cell" => "单元格",
        "tree" => "树",
        "treeitem" => "树节点",
        "tablist" => "标签栏",
        "tab" => "标签页",
        "tabpanel" => "标签页面板",
        "checkbox" => "复选框",
        "switch" => "开关",
        "radio" => "单选按钮",
        "slider" => "滑块",
        "progressbar" => "进度条",
        "combobox" => "组合框",
        "img" => "图像",
        "alert" => "警告",
        _ => "控件",
    }
}

fn focus_proxy_for_tree(root: &AriaNode) -> Option<FocusProxy> {
    let node = focused_node(root)?;
    let label = node
        .attr("aria-label")
        .filter(|label| !label.is_empty())
        .map(str::to_string);
    let mut parts = Vec::new();
    if node.role != "textbox" {
        parts.push(aria_role_description(node.role).to_string());
    }
    if let Some(description) = node.attr("aria-description") {
        if !description.is_empty() {
            parts.push(description.to_string());
        }
    }
    if node.attr("data-y901-sensitive") == Some("true") {
        // 不读取 text/value：即使上游忘了脱敏，焦点代理也不把它拼进描述。
        parts.push(SENSITIVE_VALUE_PLACEHOLDER.to_string());
    } else {
        if let Some(active) = active_descendant_phrase(node) {
            parts.push(active);
        }
        let value = if node.role == "textbox" {
            node.text.as_str()
        } else {
            node.attr("aria-valuetext")
                .or_else(|| node.attr("aria-valuenow"))
                .or_else(|| node.attr("data-y901-value"))
                .unwrap_or("")
        };
        if !value.is_empty() {
            parts.push(format!("当前值：{value}"));
        }
    }
    if let Some(checked) = node.attr("aria-checked") {
        parts.push(if checked == "true" {
            "已勾选".to_string()
        } else {
            "未勾选".to_string()
        });
    }
    let description = if parts.is_empty() {
        None
    } else {
        Some(parts.join("；"))
    };
    Some(FocusProxy {
        y901_id: node.id.clone(),
        label,
        description,
    })
}

fn apply_focus_proxy(doc: &Document, tree: &AriaNode) {
    let Some(input) = doc.get_element_by_id(crate::IME_ID) else {
        return;
    };
    match focus_proxy_for_tree(tree) {
        Some(proxy) => proxy.write(&input),
        None => clear_focus_proxy_element(&input),
    }
}

fn clear_focus_proxy(doc: &Document) {
    if let Some(input) = doc.get_element_by_id(crate::IME_ID) {
        clear_focus_proxy_element(&input);
    }
}

fn clear_focus_proxy_element(input: &Element) {
    for name in FOCUS_PROXY_ATTRS {
        input.remove_attribute(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 这个模块是 wasm-only：真正的 DOM 行为只能在浏览器里验证。
    // 纯映射逻辑在 `y901_a11y::aria`（跨平台单测覆盖）。
    #[test]
    fn container_id_is_stable() {
        assert_eq!(super::CONTAINER_ID, "y901-a11y");
    }

    #[test]
    fn container_style_hides_visually_but_keeps_it_in_the_a11y_tree() {
        let style = super::CONTAINER_STYLE;
        assert!(style.contains("clip:rect"), "必须用 clip 隐藏：{style}");
        assert!(
            !style.contains("display:none") && !style.contains("visibility:hidden"),
            "display:none / visibility:hidden 会把节点移出无障碍树，等于没做"
        );
        assert!(style.contains("position:absolute"));
    }

    fn aria_node(id: &str, role: &'static str, attrs: &[(&str, &str)], text: &str) -> AriaNode {
        AriaNode {
            id: id.to_string(),
            role,
            attrs: attrs
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            text: text.to_string(),
            children: Vec::new(),
        }
    }

    #[test]
    fn focus_proxy_summarizes_the_focused_textbox_without_copying_its_value() {
        let focused = aria_node(
            "user-in",
            "textbox",
            &[
                ("aria-label", "用户名"),
                ("aria-description", "登录名"),
                ("data-y901-focused", "true"),
            ],
            "adminZ",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.y901_id, "user-in");
        assert_eq!(proxy.label.as_deref(), Some("用户名"));
        assert_eq!(proxy.description.as_deref(), Some("登录名；当前值：adminZ"));
    }

    #[test]
    fn focus_proxy_does_not_leak_sensitive_values() {
        let focused = aria_node(
            "password",
            "textbox",
            &[
                ("aria-label", "密码"),
                ("data-y901-focused", "true"),
                ("data-y901-sensitive", "true"),
            ],
            "correct horse battery staple",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(
            proxy.description.as_deref(),
            Some(SENSITIVE_VALUE_PLACEHOLDER)
        );
        assert!(!proxy.description.unwrap().contains("correct"));
    }

    #[test]
    fn focus_proxy_marks_sensitive_nodes_even_without_a_summary_value() {
        let focused = aria_node(
            "password",
            "textbox",
            &[
                ("aria-label", "密码"),
                ("data-y901-focused", "true"),
                ("data-y901-sensitive", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(
            proxy.description.as_deref(),
            Some(SENSITIVE_VALUE_PLACEHOLDER)
        );
    }

    #[test]
    fn focus_proxy_requires_an_explicit_focus_marker() {
        let root = aria_node("root", "application", &[], "");
        assert!(focus_proxy_for_tree(&root).is_none());
    }

    #[test]
    fn focus_proxy_summarizes_the_active_table_cell() {
        let cell = aria_node("history#r1c1", "cell", &[("aria-label", "失败")], "");
        let row = AriaNode {
            id: "history#r1".into(),
            role: "row",
            attrs: Vec::new(),
            text: String::new(),
            children: vec![cell],
        };
        let focused = AriaNode {
            id: "history".into(),
            role: "table",
            attrs: vec![
                ("aria-label".into(), "连接历史".into()),
                ("aria-activedescendant".into(), dom_id("history#r1c1")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![row],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("连接历史"));
        assert_eq!(proxy.description.as_deref(), Some("表格；当前单元格：失败"));
    }

    #[test]
    fn focus_proxy_summarizes_the_active_dialog_button() {
        let button = aria_node("dlg#button1", "button", &[("aria-label", "确定")], "");
        let dialog = AriaNode {
            id: "dlg".into(),
            role: "dialog",
            attrs: vec![
                ("aria-label".into(), "确认操作".into()),
                ("aria-modal".into(), "true".into()),
                ("aria-activedescendant".into(), dom_id("dlg#button1")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![button],
        };

        let proxy = focus_proxy_for_tree(&dialog).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("确认操作"));
        assert_eq!(proxy.description.as_deref(), Some("对话框；当前按钮：确定"));
    }

    #[test]
    fn focus_proxy_never_reads_a_sensitive_active_descendant() {
        let cell = aria_node(
            "history#r0c0",
            "cell",
            &[
                ("aria-label", "绝密单元格"),
                ("data-y901-sensitive", "true"),
            ],
            "",
        );
        let focused = AriaNode {
            id: "history".into(),
            role: "table",
            attrs: vec![
                ("aria-activedescendant".into(), dom_id("history#r0c0")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![cell],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        let description = proxy.description.expect("description");
        assert!(description.contains("当前单元格：敏感内容已隐藏"));
        assert!(!description.contains("绝密单元格"));
    }

    #[test]
    fn focus_proxy_summarizes_the_active_tree_item() {
        let item = aria_node(
            "files#i1",
            "treeitem",
            &[("aria-label", "main.rs"), ("aria-level", "2")],
            "",
        );
        let focused = AriaNode {
            id: "files".into(),
            role: "tree",
            attrs: vec![
                ("aria-label".into(), "项目文件".into()),
                ("aria-activedescendant".into(), dom_id("files#i1")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![item],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("项目文件"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("树；当前树节点：main.rs")
        );
    }

    #[test]
    fn focus_proxy_summarizes_the_active_list_item() {
        let item = aria_node("tasks#item2", "listitem", &[("aria-label", "生成报告")], "");
        let focused = AriaNode {
            id: "tasks".into(),
            role: "list",
            attrs: vec![
                ("aria-label".into(), "最近任务".into()),
                ("aria-activedescendant".into(), dom_id("tasks#item2")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![item],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("最近任务"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("列表；当前列表项：生成报告")
        );
    }

    #[test]
    fn focus_proxy_summarizes_the_active_tab() {
        let tab = aria_node(
            "views#tab2",
            "tab",
            &[("aria-label", "设置"), ("aria-selected", "true")],
            "",
        );
        let focused = AriaNode {
            id: "views".into(),
            role: "tablist",
            attrs: vec![
                ("aria-label".into(), "工作区视图".into()),
                ("aria-activedescendant".into(), dom_id("views#tab2")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![tab],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("工作区视图"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("标签栏；当前标签页：设置")
        );
    }

    #[test]
    fn focus_proxy_announces_the_combobox_value_from_its_data_attribute() {
        let focused = aria_node(
            "priority",
            "combobox",
            &[
                ("aria-label", "优先级"),
                ("aria-expanded", "false"),
                ("data-y901-value", "高"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("优先级"));
        assert_eq!(proxy.description.as_deref(), Some("组合框；当前值：高"));
    }

    #[test]
    fn non_textbox_focus_proxy_reports_the_intended_role_in_the_description() {
        let focused = aria_node(
            "save",
            "button",
            &[("aria-label", "保存"), ("data-y901-focused", "true")],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("保存"));
        assert_eq!(proxy.description.as_deref(), Some("按钮"));
    }
}
