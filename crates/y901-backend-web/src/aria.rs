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
//! - **ARIA 节点可激活**：容器上挂一个不随语义树重建而替换的委托 `click`，
//!   从命中节点向上找 `[data-y901-id]`，把目标 id 入队；帧首再转成
//!   `UiEvent::Action` 投给真实控件。普通节点映射 `click`；`treeitem` 若同时
//!   声明 `expand` / `collapse` 且带 `aria-expanded`，AT 的一次默认激活会先
//!   选择、再切换展开状态（浏览器 DOM 没有独立的 expand/collapse 事件）。
//!   不模拟文本编辑，也不把 DOM 焦点搬到镜像节点；
//! - **焦点代理只写名字/描述**：真实焦点属于隐藏的 IME `<input>`。我们同步当前
//!   Y901 控件的可访问名字、角色提示和值摘要，但**不写 `value`、不改 `role`** ——
//!   写 `value` 会让下一次按键接到旧内容后面，改 `role` 可能破坏输入法。
//!   角色提示走 `aria-description` 而不是 `aria-roledescription`：后者在 Chrome
//!   CDP 的 AX 属性里对非 ASCII 文本实测会变成乱码；
//! - 不做 live region 的播报调度（交给浏览器读 `aria-live`）；
//! - 不映射文本光标位置（canvas 无此语义）。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use y901_a11y::aria::{
    dom_id, to_aria_tree, tree_fingerprint, AriaNode, SENSITIVE_VALUE_PLACEHOLDER,
};
use y901_ui::NodeInfo;

use crate::bindings::{Document, Element, Event, EventTarget};

/// 单实例（兼容旧页面）的镜像容器 DOM id。
pub const CONTAINER_ID: &str = "y901-a11y";

/// `y901_a11y::aria::dom_id` 固定生成的节点 id 前缀。
const NODE_ID_PREFIX: &str = "y901-a11y-";

/// 按运行时实例生成镜像容器 DOM id。
///
/// 空实例 id 保持旧页面契约 `y901-a11y`；多实例页面分别得到
/// `y901-a11y-left` / `y901-a11y-right`。镜像内节点继续以容器 id 为前缀，
/// 因此默认实例的 DOM id 与历史验收脚本完全一致。
pub fn container_id_for(instance_id: &str) -> String {
    if instance_id.is_empty() {
        CONTAINER_ID.to_string()
    } else {
        format!("{CONTAINER_ID}-{instance_id}")
    }
}

/// 容器的内联样式：对视觉隐藏、对无障碍可见。
const CONTAINER_STYLE: &str = "position:absolute;width:1px;height:1px;overflow:hidden;\
clip:rect(0 0 0 0);clip-path:inset(50%);white-space:nowrap;border:0;padding:0;margin:0";

/// 委托 click 从命中节点向上寻找的 Y901 镜像节点标记。
const ACTIVATABLE_NODE_SELECTOR: &str = "[data-y901-id]";

/// 语义动作清单（由 `y901-a11y` 写入，空格分隔）。浏览器没有"激活哪个
/// 语义动作"的 DOM 事件，必须靠这份显式清单决定是否追加 expand/collapse。
const ACTIONS_ATTR: &str = "data-y901-actions";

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

/// 一次从隐藏 ARIA DOM 进入框架的动作。
///
/// 读屏器/辅助技术对按钮、选项、树节点等执行默认动作时，浏览器通常派发一个
/// `click`。DOM 没有独立的 expand/collapse 事件，因此 Web 后端只能把
/// `treeitem` 的默认激活映射成 `click + expand/collapse`。动作在 DOM 回调里
/// 只入队，不能直接碰 `UiTree`（帧循环可能正持有可变借用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct A11yAction {
    /// 语义树里的真实/虚拟节点 id。
    pub target: String,
    /// 动作名；由控件自己解释。
    pub name: String,
}

impl A11yAction {
    fn new(target: impl Into<String>, name: impl Into<String>) -> Option<Self> {
        let target = target.into();
        let name = name.into();
        if target.is_empty() || name.is_empty() {
            return None;
        }
        Some(Self { target, name })
    }
}

type ActionQueue = Rc<RefCell<VecDeque<A11yAction>>>;

fn enqueue_action(queue: &ActionQueue, target: &str, name: &'static str) {
    let Some(action) = A11yAction::new(target, name) else {
        return;
    };
    if let Ok(mut queue) = queue.try_borrow_mut() {
        queue.push_back(action);
    }
}

/// 把一次浏览器默认激活映射成框架动作名。
///
/// 规则刻意收得很窄：
/// - 旧镜像没有 `data-y901-actions`，保持历史 `click` 行为；
/// - 默认激活仍先投 `click`。虚拟行/单元格的真实动作（`select_row` 等）由
///   控件自己的 `a11y_virtual_event` 翻译，Web 层不能替它们改名字；
/// - **仅 `treeitem`** 额外映射展开/折叠。其他带 `aria-expanded` 的角色
///   （combobox、菜单项）自己的 click 已经负责开关，追加会重复切换；
/// - 禁用节点一律不产生动作。
fn activation_action_names(
    role: &str,
    expanded: Option<&str>,
    actions: Option<&str>,
    disabled: bool,
) -> Vec<&'static str> {
    if disabled {
        return Vec::new();
    }
    let declared: Vec<&str> = actions.unwrap_or("").split_ascii_whitespace().collect();
    let has = |name: &str| declared.contains(&name);
    let mut out = Vec::with_capacity(2);
    out.push("click");
    if role == "treeitem" {
        match expanded {
            Some("true") if has("collapse") => out.push("collapse"),
            Some("false") if has("expand") => out.push("expand"),
            _ => {}
        }
    }
    out
}

fn enqueue_activation(queue: &ActionQueue, target: &str, role: &str, node: &Element) {
    let expanded = node.get_attribute("aria-expanded");
    let actions = node.get_attribute(ACTIONS_ATTR);
    let disabled = node.get_attribute("aria-disabled").as_deref() == Some("true");
    for name in activation_action_names(role, expanded.as_deref(), actions.as_deref(), disabled) {
        enqueue_action(queue, target, name);
    }
}

/// ARIA 容器的委托 click 监听器。
///
/// 容器本身不会在 `publish()` 清空 `textContent` 时被替换，因此监听器可以
/// 长期存活；节点重建不会丢激活能力。
struct AriaClickListener {
    target: EventTarget,
    handler: Closure<dyn FnMut(JsValue)>,
}

impl Drop for AriaClickListener {
    fn drop(&mut self) {
        // 先摘监听器，再让闭包随字段释放。只移除 DOM 容器不会立即释放 JS
        // 对闭包的引用；显式 remove 是 runtime 拆除后的确定性清理点。
        self.target.remove_event_listener("click", &self.handler);
    }
}

fn install_click_listener(container: &Element, actions: ActionQueue) -> AriaClickListener {
    let target_js: JsValue = <Element as AsRef<JsValue>>::as_ref(container).clone();
    let target: EventTarget = target_js.unchecked_into();
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
        let event: &Event = value.unchecked_ref();
        let target = event.target();
        let Some(element) = target.dyn_ref::<Element>() else {
            return;
        };
        let Some(node) = element.closest(ACTIVATABLE_NODE_SELECTOR) else {
            return;
        };
        let Some(id) = node.get_attribute("data-y901-id") else {
            return;
        };
        let role = node.get_attribute("role").unwrap_or_default();
        enqueue_activation(&actions, &id, &role, &node);
    });
    target.add_event_listener("click", &handler);
    AriaClickListener { target, handler }
}

/// ARIA 镜像：持有容器元素，每次推树时重建内容。
pub struct AriaMirror {
    container: Option<Element>,
    /// 本实例的容器 DOM id，同时作为镜像节点 id 的命名空间前缀。
    container_id: String,
    /// 本实例的 IME 承接元素 id。焦点代理只写自己的 input。
    ime_id: String,
    /// 最近一次成功推入镜像的节点数（0 = 空树或尚未推过）。
    published: usize,
    /// 最近一次推入的语义树指纹（0 = 还没推过）。
    ///
    /// 为什么要指纹：动画帧里**语义通常不变**（位置/颜色在变，角色/标签不变），
    /// 而每帧整棵重建 DOM 会让读屏器看到一个全新的无障碍树 —— 轻则白做功，重则
    /// 把读屏器的当前节点冲掉。指纹相同就**一个 DOM 操作都不做**。
    last_fingerprint: u64,
    /// DOM click 回调只往这里入队，帧首由后端投给 `UiTree`。
    actions: ActionQueue,
    /// 委托监听器必须与实例同寿命；销毁时 Drop 会显式 removeEventListener。
    click_listener: Option<AriaClickListener>,
}

impl AriaMirror {
    /// 在文档里确保容器存在（不存在就建一个并挂到 `body`）。
    pub fn new(doc: &Document, body: &Element, container_id: &str, ime_id: &str) -> Self {
        let container = match doc.get_element_by_id(container_id) {
            Some(el) => el,
            None => {
                let el = doc.create_element("div");
                el.set_attribute("id", container_id);
                // `aria-label` 给容器一个名字，否则读屏器只念"application"。
                el.set_attribute("aria-label", "Y901 application");
                body.append_child(&el);
                el
            }
        };
        // 容器已在文档里时也要确保角色与样式正确（热重启/重复初始化）。
        container.set_attribute("role", "application");
        container.set_attribute("style", CONTAINER_STYLE);
        let actions = Rc::new(RefCell::new(VecDeque::new()));
        let click_listener = Some(install_click_listener(&container, Rc::clone(&actions)));
        Self {
            container: Some(container),
            container_id: container_id.to_string(),
            ime_id: ime_id.to_string(),
            published: 0,
            last_fingerprint: 0,
            actions,
            click_listener,
        }
    }

    /// 最近一次推入的节点数。
    pub fn published_nodes(&self) -> usize {
        self.published
    }

    /// 取走 DOM 回调在上一帧之后排队的动作。
    ///
    /// 取走语义保证同一个 click 不会被重复派发；即使调用方因重入拿不到队列，
    /// 也返回空表而不是 panic。
    pub fn take_actions(&mut self) -> Vec<A11yAction> {
        self.actions
            .try_borrow_mut()
            .map(|mut queue| queue.drain(..).collect())
            .unwrap_or_default()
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
                clear_focus_proxy(doc, &self.ime_id);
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
        let count = append_node(doc, container, &tree, &self.container_id);
        apply_focus_proxy(doc, &tree, &self.ime_id);
        self.published = count;
        self.last_fingerprint = fingerprint;
        count
    }

    /// 移除本实例的隐藏镜像容器。
    ///
    /// 多实例页面里，一个实例销毁不能只把容器留在 DOM；但也不能删别的实例。
    pub fn dispose(&mut self) {
        // 先摘掉委托监听器，避免容器移除后闭包仍被旧 DOM 引用。
        self.click_listener = None;
        if let Some(container) = self.container.take() {
            container.remove();
        }
        if let Ok(mut queue) = self.actions.try_borrow_mut() {
            queue.clear();
        }
        self.published = 0;
        self.last_fingerprint = 0;
    }
}

/// 在浏览器里建立镜像：认领（或创建）`#y901-a11y` 容器，并把 `document` 句柄一并交回。
///
/// 返回 `None` = 当前环境没有 `window` / `document` / `body`（例如脚本在 `<head>` 里跑、
/// 页面还没有 body）。**不 panic、不报错**：无障碍是增强能力，不该让应用起不来。
pub fn init(container_id: &str, ime_id: &str) -> Option<(AriaMirror, Document)> {
    let window = crate::bindings::global_window()?;
    let doc = window.document()?;
    let body = doc.body()?;
    let mirror = AriaMirror::new(&doc, &body, container_id, ime_id);
    Some((mirror, doc))
}

/// 递归建元素：容器下的每个节点都是一个带 `role` 的 `div`。
///
/// 用 `div` 承载所有角色：**语义由 `role` 属性决定**，元素标签不影响读屏器。
const IDREF_ATTRS: [&str; 3] = [
    "aria-activedescendant",
    "aria-labelledby",
    "aria-describedby",
];

/// 把公共 ARIA 映射生成的 `y901-a11y-*` 节点 id 改成实例命名空间。
///
/// `dom_id` 已经带 `y901-a11y-`；这里替换而不是再前置一次，否则会得到
/// `y901-a11y-left-y901-a11y-history…`。默认实例保持历史 id 完全不变。
fn scoped_dom_id(container_id: &str, y901_dom_id: &str) -> String {
    if container_id == CONTAINER_ID {
        return y901_dom_id.to_string();
    }
    let suffix = y901_dom_id
        .strip_prefix(NODE_ID_PREFIX)
        .unwrap_or(y901_dom_id);
    format!("{container_id}-{suffix}")
}

fn scope_idrefs(value: &str, container_id: &str) -> String {
    value
        .split_whitespace()
        .map(|id| scoped_dom_id(container_id, id))
        .collect::<Vec<_>>()
        .join(" ")
}

fn append_node(doc: &Document, parent: &Element, node: &AriaNode, container_id: &str) -> usize {
    let el = doc.create_element("div");
    el.set_attribute("id", &scoped_dom_id(container_id, &dom_id(&node.id)));
    el.set_attribute("role", node.role);
    el.set_attribute("data-y901-id", &node.id);
    for (name, value) in &node.attrs {
        if IDREF_ATTRS.contains(&name.as_str()) {
            el.set_attribute(name, &scope_idrefs(value, container_id));
        } else {
            el.set_attribute(name, value);
        }
    }
    // textbox 的可访问值来自文本内容（`aria-valuetext` 对 textbox 无效）。
    // 这些节点按语义树约定是叶子，先写文本再挂子节点不会丢内容。
    if !node.text.is_empty() {
        el.set_text_content(&node.text);
    }
    parent.append_child(&el);
    let mut count = 1;
    for child in &node.children {
        count += append_node(doc, &el, child, container_id);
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

fn apply_focus_proxy(doc: &Document, tree: &AriaNode, ime_id: &str) {
    let Some(input) = doc.get_element_by_id(ime_id) else {
        return;
    };
    match focus_proxy_for_tree(tree) {
        Some(proxy) => proxy.write(&input),
        None => clear_focus_proxy_element(&input),
    }
}

fn clear_focus_proxy(doc: &Document, ime_id: &str) {
    if let Some(input) = doc.get_element_by_id(ime_id) {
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
    fn instance_container_ids_are_unique_and_keep_the_legacy_default() {
        assert_eq!(super::container_id_for(""), "y901-a11y");
        assert_eq!(super::container_id_for("left"), "y901-a11y-left");
        assert_eq!(super::container_id_for("right"), "y901-a11y-right");
        assert_ne!(
            super::container_id_for("left"),
            super::container_id_for("right")
        );
    }

    #[test]
    fn scoped_dom_ids_and_idrefs_are_namespaced_once() {
        assert_eq!(
            super::scoped_dom_id("y901-a11y", "y901-a11y-history_u23_r0c0"),
            "y901-a11y-history_u23_r0c0",
            "默认实例必须保持历史 DOM id"
        );
        assert_eq!(
            super::scoped_dom_id("y901-a11y-left", "y901-a11y-history_u23_r0c0"),
            "y901-a11y-left-history_u23_r0c0"
        );
        assert_eq!(
            super::scope_idrefs("y901-a11y-a y901-a11y-b", "y901-a11y-right"),
            "y901-a11y-right-a y901-a11y-right-b"
        );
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

    #[test]
    fn aria_clicks_keep_order_and_map_to_the_click_action() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        enqueue_action(&queue, "save", "click");
        enqueue_action(&queue, "history#r0c0", "click");

        let actions: Vec<_> = queue.borrow_mut().drain(..).collect();
        assert_eq!(
            actions,
            vec![
                A11yAction {
                    target: "save".to_string(),
                    name: "click".to_string(),
                },
                A11yAction {
                    target: "history#r0c0".to_string(),
                    name: "click".to_string(),
                },
            ]
        );
    }

    #[test]
    fn aria_clicks_ignore_a_missing_target_id() {
        let queue = Rc::new(RefCell::new(VecDeque::new()));
        enqueue_action(&queue, "", "click");
        assert!(queue.borrow().is_empty());
    }

    #[test]
    fn aria_activation_keeps_legacy_click_for_old_mirrors() {
        assert_eq!(
            activation_action_names("button", None, None, false),
            vec!["click"]
        );
    }

    #[test]
    fn aria_activation_preserves_click_for_virtual_and_custom_actions() {
        assert_eq!(
            activation_action_names("row", None, Some("select_row"), false),
            vec!["click"],
            "虚拟行的 select_row 由控件 a11y_virtual_event 翻译，不能由 Web 层改名"
        );
        assert_eq!(
            activation_action_names("button", None, Some("business_specific_thing"), false),
            vec!["click"]
        );
    }

    #[test]
    fn aria_tree_item_activation_selects_then_expands_or_collapses() {
        assert_eq!(
            activation_action_names("treeitem", Some("false"), Some("click expand focus"), false),
            vec!["click", "expand"]
        );
        assert_eq!(
            activation_action_names(
                "treeitem",
                Some("true"),
                Some("collapse click focus"),
                false
            ),
            vec!["click", "collapse"]
        );
        assert_eq!(
            activation_action_names("treeitem", Some("false"), Some("click focus"), false),
            vec!["click"],
            "没声明 expand 时不能凭 aria-expanded 猜动作"
        );
    }

    #[test]
    fn aria_expand_mapping_is_limited_to_tree_items() {
        assert_eq!(
            activation_action_names("combobox", Some("false"), Some("click expand"), false),
            vec!["click"],
            "combobox 的 click 已负责开关，不能二次切换"
        );
    }

    #[test]
    fn aria_activation_ignores_disabled_nodes() {
        assert!(
            activation_action_names("treeitem", Some("false"), Some("click expand"), true)
                .is_empty()
        );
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
