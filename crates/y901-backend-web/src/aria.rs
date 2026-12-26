//! **隐藏 DOM 的 ARIA 镜像**（feature `a11y`）。
//!
//! canvas 里画出来的东西对读屏器不存在，所以这里把语义树镜像成一份
//! **视觉上不可见、但仍在无障碍树里**的 DOM：
//!
//! ```text
//! <div id="y901-a11y" role="application"
//!      style="position:absolute;width:1px;height:1px;overflow:hidden;
//!             clip:rect(0 0 0 0);clip-path:inset(50%);white-space:nowrap">
//!   <div role="none">
//!     <div role="button" data-y901-id="btn" aria-label="Save"></div>
//!     …
//!   </div>
//!   <div id="y901-live" data-y901-live-region="true"
//!        role="alert" aria-live="assertive" aria-atomic="true" style="…"></div>
//! </div>
//! ```
//!
//! 探针/自动化必须用 `data-y901-live-region="true"`（或稳定的
//! `id="y901-live"`）定位该 live region，不能猜 `role=alert`。
//!
//! ## 为什么用 `clip` + 1px 而不是 `display:none`
//!
//! `display:none` / `visibility:hidden` 会把节点**从无障碍树里移除** —— 那就等于没做。
//! 上面的写法是"对视觉隐藏但对 AT 可见"的标准做法。
//!
//! ## 语义变化才 reconcile；未变帧只校验脆弱 DOM
//!
//! 语义指纹相同就不遍历语义树：动画帧里位置/颜色在动、角色/标签/状态通常不动，
//! 每帧重挂 DOM 会让读屏器看到一棵全新的无障碍树，轻则白做功，重则把当前朗读
//! 节点冲掉。指纹变化时则按稳定的 scoped DOM id **复用节点**，只更新角色、
//! 属性、文本和父子顺序；缺失节点才新建，消失节点才删除。
//!
//! 稳定节点身份是可编辑镜像、composition 路由与读屏器导航的前置条件。没有缓存
//! 命中或外部脚本破坏拓扑时，reconcile 会从现有节点池恢复；只有节点已不可恢复
//! 才创建替代节点，不会默认清空整棵内容层。
//!
//! 外部脚本可能篡改隐藏焦点代理或清空 live region，因此同指纹帧仍会做一次
//! **只读 freshness 校验**；镜像内容层还会用一次节点计数查询发现单节点丢失，
//! 只有值或拓扑不一致时才补写。
//!
//! ## 已知边界
//!
//! - 默认不接管焦点：`data-y901-focused` 只是标记，不做 `element.focus()`
//!   （canvas 自己管焦点，两边抢焦点会让输入法错乱）。显式启用
//!   `web-editable-mirror` 后，运行时只会把一个非敏感、启用、未只读且声明
//!   `set_text` 的 textbox 镜像设为 `contenteditable="plaintext-only"`，并让
//!   隐藏原生代理退出焦点；单行与多行 `TextArea` 使用同一 DOM Range 协议，
//!   密码和不兼容焦点仍走默认路径；
//! - **ARIA 节点可激活**：容器上挂一个不随语义树重建而替换的委托 `click`，
//!   从命中节点向上找 `[data-y901-id]`，把目标 id 入队；帧首再转成
//!   `UiEvent::Action` 投给真实控件。普通节点映射 `click`；`treeitem` 若同时
//!   声明 `expand` / `collapse` 且带 `aria-expanded`，AT 的一次默认激活会先
//!   选择、再切换展开状态（浏览器 DOM 没有独立的 expand/collapse 事件）。
//!   `combobox` 的 `click` 只负责展开，因此展开态会额外追加 `collapse`；
//!   折叠态不再重复追加 `expand`，避免同一次激活打开两次。
//!   不模拟文本编辑，也不把 DOM 焦点搬到镜像节点；
//! - **焦点代理只写名字/描述/校验状态**：默认路径的真实焦点属于隐藏 IME
//!   `<input>` / `<textarea>`。我们同步当前 Y901 控件的可访问名字、角色提示、
//!   展开状态、值摘要以及 required/invalid 状态，但 **不写 `value`、不改 `role`** ——
//!   写 `value` 会让下一次按键接到旧内容后面，改 `role` 可能破坏输入法。角色
//!   提示走 `aria-description` 而不是 `aria-roledescription`：后者在 Chrome
//!   CDP 的 AX 属性里对非 ASCII 文本实测会变成乱码。可编辑镜像实验启用时，
//!   这一代理只保留给回退到隐藏原生代理的控件；
//! - **校验错误走固定 live region**：容器内有一个永久存在的隐藏 `role="alert"`
//!   live region。同一 `(focus id, 公告文本)` 只写一次 DOM；焦点切换或 invalid
//!   清除时清空并重置，下一次无效可再次播报。敏感节点只播报固定通用文案；
//!   应用级 `UiTree::announce` 公告则经语义镜像里的稳定 `status`/`alert` 节点
//!   同步（文本内容 + `aria-live` + `aria-atomic`），由浏览器负责播报；
//! - 不映射文本光标位置（canvas 无此语义）。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use y901_a11y::aria::{
    dom_id, to_aria_tree, tree_fingerprint, AriaNode, ACTIONS_ATTR, ACTION_ARGS_ATTR,
    SENSITIVE_VALUE_PLACEHOLDER,
};
use y901_ui::{Json, NodeInfo};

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

/// 永久校验公告 live region 的稳定 DOM id。
///
/// live region 使用独立的 `y901-live*` 命名空间，不能落在镜像节点/容器的
/// `y901-a11y*` 空间里：`container_id_for("left-live")` 与节点 id `live`
/// 都曾能生成/占用 `y901-a11y-live`，导致不同对象抢同一个 DOM id。
///
/// 默认实例保持 `y901-live`；多实例页面使用 `y901-live-{instance_id}`。
fn live_region_id_for(container_id: &str) -> String {
    const LIVE_REGION_ID: &str = "y901-live";
    match container_id.strip_prefix(NODE_ID_PREFIX) {
        Some(instance_id) if !instance_id.is_empty() => {
            format!("{LIVE_REGION_ID}-{instance_id}")
        }
        _ => LIVE_REGION_ID.to_string(),
    }
}

/// 标记永久校验公告 live region 的稳定属性。
const LIVE_REGION_MARKER_ATTR: &str = "data-y901-live-region";
const LIVE_REGION_MARKER_VALUE: &str = "true";

/// 容器的内联样式：对视觉隐藏、对无障碍可见。
const CONTAINER_STYLE: &str = "position:absolute;width:1px;height:1px;overflow:hidden;\
clip:rect(0 0 0 0);clip-path:inset(50%);white-space:nowrap;border:0;padding:0;margin:0";

/// 委托 click 从命中节点向上寻找的 Y901 镜像节点标记。
const ACTIVATABLE_NODE_SELECTOR: &str = "[data-y901-id]";

const FOCUS_PROXY_ID_ATTR: &str = "data-y901-focus-proxy";
const FOCUS_PROXY_OWNER_ATTR: &str = "data-y901-ime-owner";
/// Experimental M5-B ownership marker written onto the single focused mirror.
///
/// The runtime uses it for active-element checks and to distinguish its own
/// editable node from same-id page impostors.
#[cfg(feature = "web-editable-mirror")]
pub const EDITABLE_OWNER_ATTR: &str = "data-y901-editable-owner";
const FOCUS_PROXY_ATTRS: [&str; 6] = [
    "aria-label",
    "aria-description",
    "aria-roledescription",
    "aria-required",
    "aria-invalid",
    FOCUS_PROXY_ID_ATTR,
];

/// 镜像容器/语义内容层的实例所有权标记。
///
/// 同 id 节点可能来自旧 runtime、热重载残留或页面脚本。id 本身不能证明
/// “这是本实例创建的节点”，因此恢复缓存拓扑时同时校验所有权标记。
const CONTAINER_OWNER_ATTR: &str = "data-y901-aria-owner";
const CONTENT_MARKER_ATTR: &str = "data-y901-aria-content";
const CONTENT_MARKER_VALUE: &str = "true";

/// 单帧最多接受多少个 ARIA 激活动作。
///
/// DOM 回调不拥有 `WasmState`，无法直接施加上限；恶意或失控的页面脚本可以在
/// 一帧内合成成千上万个 click。固定上限 + `dropped` 计数保证帧首派发是 O(1)
/// 工作量，同时留下可观测的丢弃证据。
const ACTION_QUEUE_LIMIT: usize = 64;

/// 敏感校验错误的固定公告文本；绝不拼接 `aria-description`。
const SENSITIVE_INVALID_ANNOUNCEMENT: &str = "输入无效，请检查该字段";

#[derive(Clone, Debug, PartialEq, Eq)]
struct FocusProxy {
    y901_id: String,
    label: Option<String>,
    description: Option<String>,
    required: bool,
    invalid: bool,
    /// 当前节点需要播报的校验错误；只有 invalid 且描述非空时才存在。
    announcement: Option<String>,
}

impl FocusProxy {
    fn write(&self, input: &Element) {
        set_or_remove(input, "aria-label", self.label.as_deref());
        set_or_remove(input, "aria-description", self.description.as_deref());
        // 角色提示走 aria-description；外部脚本塞进来的旧 roledescription
        // 必须每帧清掉，否则会盖住当前控件的真实角色提示。
        set_or_remove(input, "aria-roledescription", None);
        for (name, value) in focus_proxy_state_attrs(self.required, self.invalid) {
            set_or_remove(input, name, value);
        }
        set_or_remove(input, FOCUS_PROXY_ID_ATTR, Some(self.y901_id.as_str()));
    }
}

fn focus_proxy_state_attrs(
    required: bool,
    invalid: bool,
) -> [(&'static str, Option<&'static str>); 2] {
    [
        ("aria-required", required.then_some("true")),
        ("aria-invalid", invalid.then_some("true")),
    ]
}

fn set_or_remove(element: &Element, name: &str, value: Option<&str>) {
    let desired = value.filter(|value| !value.is_empty());
    let current = element.get_attribute(name);
    match desired {
        Some(value) if current.as_deref() != Some(value) => element.set_attribute(name, value),
        Some(_) => {}
        None if current.is_some() => element.remove_attribute(name),
        None => {}
    }
}

fn clone_element(element: &Element) -> Element {
    let value: JsValue = <Element as AsRef<JsValue>>::as_ref(element).clone();
    value.unchecked_into()
}

fn live_text_needs_write(current: Option<&str>, expected: Option<&str>) -> bool {
    current.unwrap_or("") != expected.unwrap_or("")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValidationAnnouncement {
    focus_id: String,
    text: String,
}

/// live region 的纯逻辑状态：只在新 `(focus id, text)` 出现时返回一次公告。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LiveAnnouncementState {
    current: Option<ValidationAnnouncement>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AnnouncementUpdate {
    Keep,
    Clear,
    Announce(String),
}

impl LiveAnnouncementState {
    fn update(&mut self, proxy: Option<&FocusProxy>) -> AnnouncementUpdate {
        let next = proxy.filter(|proxy| proxy.invalid).and_then(|proxy| {
            proxy
                .announcement
                .as_ref()
                .map(|text| ValidationAnnouncement {
                    focus_id: proxy.y901_id.clone(),
                    text: text.clone(),
                })
        });
        match next {
            Some(next) if self.current.as_ref() == Some(&next) => AnnouncementUpdate::Keep,
            Some(next) => {
                let text = next.text.clone();
                self.current = Some(next);
                AnnouncementUpdate::Announce(text)
            }
            None => {
                if self.current.take().is_some() {
                    AnnouncementUpdate::Clear
                } else {
                    AnnouncementUpdate::Keep
                }
            }
        }
    }

    fn reset(&mut self) {
        self.current = None;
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
    /// 构造一次无参数动作；空节点 id 或空动作名返回 `None`。
    pub fn new(target: impl Into<String>, name: impl Into<String>) -> Option<Self> {
        let target = target.into();
        let name = name.into();
        if target.is_empty() || name.is_empty() {
            return None;
        }
        Some(Self { target, name })
    }

    /// 构造一次带参数的动作；空节点 id 或空动作名返回 `None`。
    pub fn with_args(
        target: impl Into<String>,
        name: impl Into<String>,
        args: Json,
    ) -> Option<A11yActionWithArgs> {
        A11yActionWithArgs::new(target, name, args)
    }
}

/// 一次携带 JSON 参数的动作请求。
///
/// 与历史 [`A11yAction`] 分开，避免给已公开的两字段结构体新增字段而破坏
/// 外部结构体字面量。参数在派发前仍按目标控件的 `ActionSpec` 严格校验。
#[derive(Clone, PartialEq)]
pub struct A11yActionWithArgs {
    /// 语义树里的真实/虚拟节点 id。
    pub target: String,
    /// 动作名；由控件自己解释。
    pub name: String,
    /// 动作参数；必须与动作声明的 [`y901_ui::ActionSpec`] 一致。
    pub args: Json,
}

impl std::fmt::Debug for A11yActionWithArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("A11yActionWithArgs")
            .field("target", &self.target)
            .field("name", &self.name)
            .field("args", &"<redacted>")
            .finish()
    }
}

impl A11yActionWithArgs {
    /// 构造一次带参数的动作；空节点 id 或空动作名返回 `None`。
    pub fn new(target: impl Into<String>, name: impl Into<String>, args: Json) -> Option<Self> {
        let target = target.into();
        let name = name.into();
        if target.is_empty() || name.is_empty() {
            return None;
        }
        Some(Self { target, name, args })
    }
}

#[derive(Default)]
struct ActivationQueue {
    actions: VecDeque<A11yActionWithArgs>,
    dropped: u64,
}

type ActionQueue = Rc<RefCell<ActivationQueue>>;

fn enqueue_action(queue: &ActionQueue, target: &str, name: &'static str, args: Json) {
    let Some(action) = A11yActionWithArgs::new(target, name, args) else {
        return;
    };
    if let Ok(mut queue) = queue.try_borrow_mut() {
        if queue.actions.len() >= ACTION_QUEUE_LIMIT {
            queue.dropped = queue.dropped.saturating_add(1);
            return;
        }
        queue.actions.push_back(action);
    }
}

/// 把一次浏览器默认激活映射成框架动作名。
///
/// 规则刻意收得很窄：
/// - 旧镜像没有 `data-y901-actions`，保持历史 `click` 行为；
/// - 默认激活仍先投 `click`。虚拟行/单元格的真实动作（`select_row` 等）由
///   控件自己的 `a11y_virtual_event` 翻译，Web 层不能替它们改名字；
/// - 没有 `click` 且角色本身不属于默认可激活角色时，回退到节点已声明的
///   `toggle` / `dismiss` / `close` / `open` / `action` / `retry` / `select`
///   中的最高优先级动作，避免 Alert / Dialog 等控件静默吞掉默认激活；
/// - `treeitem` 额外映射展开/折叠；`combobox` 的 click 只负责打开，
///   所以展开态额外追加 `collapse`，折叠态不重复追加 `expand`；
///   菜单项等其它角色的 click 已经负责开关，不追加；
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
    // 浏览器默认激活并不等价于“任意节点 click”。只给真正可激活/可聚焦的
    // 角色补内建 click；显式声明 click 的节点永远优先。容器、分组、表格等
    // 纯结构角色不再生成空动作，避免一次读屏点击制造无意义派发。
    if has("click") || role_accepts_default_click(role) {
        out.push("click");
    } else if let Some(action) = [
        "click", "toggle", "dismiss", "close", "open", "action", "retry", "select",
    ]
    .iter()
    .copied()
    .find(|name| has(name))
    {
        // Alert / Dialog / EmptyState / ErrorState 等控件只声明语义动作名，
        // 没有通用的 `click`。若浏览器把默认激活硬投成 click，控件会静默
        // 忽略；这里改用与原生 AccessKit 出口相同的"默认激活动作"回退。
        // 虚拟行/菜单项会显式声明 click 命中第一个分支，不会走到这里。
        out.push(action);
    }
    match role {
        "treeitem" => match expanded {
            Some("true") if has("collapse") => out.push("collapse"),
            Some("false") if has("expand") => out.push("expand"),
            _ => {}
        },
        "combobox" => {
            if expanded == Some("true") && has("collapse") {
                out.push("collapse");
            }
        }
        _ => {}
    }
    out
}

fn role_accepts_default_click(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "checkbox"
            | "switch"
            | "radio"
            | "tab"
            | "treeitem"
            | "listitem"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "spinbutton"
            | "cell"
            | "gridcell"
            | "row"
            | "link"
    )
}

fn parse_action_args(raw: Option<&str>) -> Option<Json> {
    let Some(raw) = raw else {
        return Some(Json::obj());
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Some(Json::obj());
    }
    match Json::parse(raw) {
        Ok(value @ Json::Obj(_)) => Some(value),
        _ => None,
    }
}

/// 取某个动作的参数。参数表里没有该动作时按无参数处理；有值但不是对象则拒绝。
pub(crate) fn action_args_for_action(raw: Option<&str>, name: &str) -> Option<Json> {
    let parsed = parse_action_args(raw)?;
    match parsed.get(name) {
        Some(value @ Json::Obj(_)) => Some(value.clone()),
        Some(_) => None,
        None => Some(Json::obj()),
    }
}

fn enqueue_activation(queue: &ActionQueue, target: &str, role: &str, node: &Element) {
    let expanded = node.get_attribute("aria-expanded");
    let actions = node.get_attribute(ACTIONS_ATTR);
    // 纵深防御：生产端已经保证敏感节点不写参数表；即使 DOM 被旧版本或
    // 手工内容污染，也不读取敏感节点的参数。无参动作仍可正常激活。
    let action_args = if node.get_attribute("data-y901-sensitive").as_deref() == Some("true") {
        None
    } else {
        node.get_attribute(ACTION_ARGS_ATTR)
    };
    let disabled = node.get_attribute("aria-disabled").as_deref() == Some("true");
    for name in activation_action_names(role, expanded.as_deref(), actions.as_deref(), disabled) {
        if let Some(args) = action_args_for_action(action_args.as_deref(), name) {
            enqueue_action(queue, target, name, args);
        }
    }
}

/// ARIA 容器的委托 click 监听器。
///
/// 容器本身不会随语义节点 reconcile 被替换，因此监听器可以长期存活；
/// 节点增删/复用都不会丢激活能力。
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

/// 一条已发布的镜像节点缓存。
///
/// key 是 scoped DOM id（实例内唯一）；`attrs` 只记录上一帧由语义树写入的
/// 非保留属性，用来删除已经消失的 `aria-*` / `data-y901-*` 状态，避免
/// `aria-checked` 之类属性在节点复用后残留。`text` 记录上一帧写入的
/// `textContent`，用于区分“节点从未有文本”和“文本刚被清空”。
struct CachedAriaNode {
    element: Element,
    attrs: Vec<String>,
    text: String,
}

/// ARIA 镜像：持有容器元素，语义变化时稳定复用节点并增量 reconcile。
pub struct AriaMirror {
    container: Option<Element>,
    /// 只承载语义树镜像节点；live region 是它的兄弟，避免整树重建时被清掉。
    content: Option<Element>,
    /// 永久存在的隐藏校验错误 live region。
    live_region: Option<Element>,
    /// 上次成功定位到的 IME 焦点承接元素。
    ///
    /// 外部脚本删除 DOM 节点后不能只查 `getElementById`：保留同一个 JS 元素句柄，
    /// 下一帧可把它重新挂回 `body`，既恢复焦点代理，也不丢失原有事件监听器。
    focus_proxy_input: Option<Element>,
    /// 多行 IME 承接 `<textarea>` 的缓存句柄。
    ///
    /// 与单行 input 一样按实例 id + `-multiline` 定位；镜像属性同时写到两个
    /// 代理上，真实焦点所在的那一个才会被读屏器读取。
    focus_proxy_textarea: Option<Element>,
    /// 本实例的容器 DOM id，同时作为镜像节点 id 的命名空间前缀。
    container_id: String,
    /// 本实例的 IME 承接元素 id。焦点代理只写自己的 input。
    ime_id: String,
    /// 本实例的节点所有权标记；IME 与 ARIA 容器共用同一标记。
    owner_token: String,
    /// 恢复缓存 IME 节点前，焦点代理是否仍由框架持有。
    ///
    /// 外部 `remove()` 会把 `activeElement` 退回 `body`，单看删除后的 DOM
    /// 无法区分“框架节点被删导致失焦”和“用户主动点了页面空白”。保留上一帧
    /// 的归属，只在焦点仍为空/body 时恢复，不抢用户主动转移的焦点。
    focus_proxy_had_focus: bool,
    /// 最近一次成功推入镜像的节点数（0 = 空树或尚未推过）。
    published: usize,
    /// 最近一次推入的语义树指纹（0 = 还没推过）。
    ///
    /// 为什么要指纹：动画帧里**语义通常不变**（位置/颜色在变，角色/标签不变），
    /// 而每帧整棵重建 DOM 会让读屏器看到一个全新的无障碍树 —— 轻则白做功，重则
    /// 把读屏器的当前节点冲掉。指纹相同时不重建语义树，只校验焦点代理和
    /// live region 是否仍完整；DOM 已新鲜时不会产生写入。
    last_fingerprint: u64,
    /// scoped DOM id → 稳定镜像节点。
    ///
    /// 句柄即使被外部脚本 detach 也继续持有；下一次 reconcile 会优先把同一
    /// 节点重新挂回正确父节点，而不是认领同 id 的页面伪造节点。
    nodes: HashMap<String, CachedAriaNode>,
    /// 语义内容层的 DOM 变更标记。
    ///
    /// MutationObserver 只证明“DOM 被外部动过”，不尝试解释具体变更；下一帧
    /// 直接走完整 reconcile。框架自己的写回前会 `disconnect()`，既避免回声，
    /// 也丢弃尚未投递的自身记录。
    content_dirty: Rc<Cell<bool>>,
    /// 语义内容层 MutationObserver 句柄（JS 对象，不引入 js-sys）。
    content_observer: Option<JsValue>,
    /// `content_dirty` 的宿主闭包；必须与 observer 同寿命。
    ///
    /// 放在 observer 之后，结构体自然析构时先断开/丢弃 JS 观察者，再释放闭包。
    _content_observer_callback: Option<Closure<dyn FnMut()>>,
    /// M5-B 实验：当前聚焦的、可以成为唯一编辑焦点面的 ARIA 镜像节点。
    ///
    /// **不在这里调用 `focus()` 或写 `contenteditable`**；运行时在帧末移动
    /// 真实焦点、隐藏原生代理，并以同一节点完成 DOM Range 同步。
    #[cfg(feature = "web-editable-mirror")]
    editable_focus: Option<Element>,
    /// 最近一次语义帧的焦点代理；同指纹帧复用它，不重新遍历整棵树。
    last_focus_proxy: Option<FocusProxy>,
    /// DOM click 回调只往这里入队，帧首由后端投给 `UiTree`。
    actions: ActionQueue,
    /// 委托监听器必须与实例同寿命；销毁时 Drop 会显式 removeEventListener。
    click_listener: Option<AriaClickListener>,
    /// 同一焦点 + 同一公告文本只写一次 live region。
    announcements: LiveAnnouncementState,
}

impl Drop for AriaMirror {
    fn drop(&mut self) {
        // 兜底所有未走显式 `dispose()` 的销毁路径：先断开观察器并丢弃待投递
        // 记录，再让字段按声明顺序释放，避免回调闭包先于浏览器通知失效。
        self.stop_content_observer();
    }
}

impl AriaMirror {
    /// 在文档里确保容器存在（不存在就建一个并挂到 `body`）。
    pub fn new(
        doc: &Document,
        body: &Element,
        container_id: &str,
        ime_id: &str,
        owner_token: &str,
    ) -> Self {
        let found = doc.get_element_by_id(container_id);
        let container = match found.as_ref() {
            Some(el) => clone_element(el),
            None => {
                let el = doc.create_element("div");
                el.set_attribute("id", container_id);
                // `aria-label` 给容器一个名字，否则读屏器只念"application"。
                el.set_attribute("aria-label", "Y901 application");
                body.append_child(&el);
                el
            }
        };
        if let Some(intruder) = found.as_ref() {
            if intruder.get_attribute(CONTAINER_OWNER_ATTR).as_deref() != Some(owner_token) {
                // id 是框架保留命名空间；旧节点/页面脚本不能继续占用它。缓存
                // 句柄已复制，后续会挂回并恢复属性。
                set_or_remove(intruder, "id", None);
            }
        }
        let on_body = container
            .parent_element()
            .is_some_and(|parent| parent.is_same_node(body));
        if !on_body {
            let _ = body.append_child(&container);
        }
        // 容器已在文档里时也要确保角色与样式正确（热重启/重复初始化）。
        container.set_attribute("id", container_id);
        container.set_attribute("role", "application");
        container.set_attribute("style", CONTAINER_STYLE);
        container.set_attribute(CONTAINER_OWNER_ATTR, owner_token);
        // 旧镜像内容可能来自热重启或上一次实例。清空后重建两个**长期存活**的
        // 子容器：语义内容每帧可替换，live region 不随语义树重建而消失。
        container.set_text_content("");
        let content = doc.create_element("div");
        content.set_attribute("role", "none");
        content.set_attribute(CONTENT_MARKER_ATTR, CONTENT_MARKER_VALUE);
        let live_region = doc.create_element("div");
        live_region.set_attribute("id", &live_region_id_for(container_id));
        live_region.set_attribute(LIVE_REGION_MARKER_ATTR, LIVE_REGION_MARKER_VALUE);
        live_region.set_attribute("role", "alert");
        live_region.set_attribute("aria-live", "assertive");
        live_region.set_attribute("aria-atomic", "true");
        live_region.set_attribute("style", CONTAINER_STYLE);
        container.append_child(&content);
        container.append_child(&live_region);
        let actions = Rc::new(RefCell::new(ActivationQueue::default()));
        let click_listener = Some(install_click_listener(&container, Rc::clone(&actions)));
        let content_dirty = Rc::new(Cell::new(false));
        let content_observer_callback = {
            let dirty = Rc::clone(&content_dirty);
            Some(Closure::<dyn FnMut()>::new(move || dirty.set(true)))
        };
        let content_observer = content_observer_callback
            .as_ref()
            .map(|callback| crate::bindings::y901_observe_aria_content(&content, callback));
        Self {
            container: Some(container),
            content: Some(content),
            live_region: Some(live_region),
            focus_proxy_input: None,
            focus_proxy_textarea: None,
            container_id: container_id.to_string(),
            ime_id: ime_id.to_string(),
            owner_token: owner_token.to_string(),
            focus_proxy_had_focus: false,
            published: 0,
            last_fingerprint: 0,
            nodes: HashMap::new(),
            content_dirty,
            _content_observer_callback: content_observer_callback,
            content_observer,
            #[cfg(feature = "web-editable-mirror")]
            editable_focus: None,
            last_focus_proxy: None,
            actions,
            click_listener,
            announcements: LiveAnnouncementState::default(),
        }
    }

    /// 最近一次推入的节点数。
    pub fn published_nodes(&self) -> usize {
        self.published
    }

    /// 取走 DOM 回调在上一帧之后排队、且携带 JSON 参数的动作。
    ///
    /// 取走语义保证同一个 click 不会被重复派发；即使调用方因重入拿不到队列，
    /// 也返回空表而不是 panic。
    pub fn take_actions_with_args(&mut self) -> Vec<A11yActionWithArgs> {
        self.actions
            .try_borrow_mut()
            .map(|mut queue| queue.actions.drain(..).collect())
            .unwrap_or_default()
    }

    /// 因单帧上限被丢弃的 DOM 激活动作数量（诊断/验收用）。
    pub fn dropped_actions(&self) -> u64 {
        self.actions
            .try_borrow()
            .map(|queue| queue.dropped)
            .unwrap_or_default()
    }

    /// 历史兼容入口：只返回 `target/name`，不包含动作参数。
    ///
    /// 框架内部派发使用 [`Self::take_actions_with_args`]；保留此方法是为了
    /// 不改变既有公开返回类型。调用它会消费同一个队列，不能与带参入口重复取。
    pub fn take_actions(&mut self) -> Vec<A11yAction> {
        self.take_actions_with_args()
            .into_iter()
            .map(|action| A11yAction {
                target: action.target,
                name: action.name,
            })
            .collect()
    }

    /// 把语义树镜像进 DOM（语义未变时不重建整树，只校验会丢失的焦点/公告 DOM）。
    ///
    /// 返回：镜像里当前的节点数（`0` = 根不可见，容器被清空）。
    pub fn publish(&mut self, doc: &Document, snapshot: &NodeInfo) -> usize {
        if self.container.is_none() || self.content.is_none() {
            return 0;
        }
        if !self.ensure_topology(doc) {
            return 0;
        }
        let Some(tree) = to_aria_tree(snapshot) else {
            // 根不可见：容器里不该留任何东西。只在"之前推过"时才写 DOM。
            let content_has_nodes = self.content.as_ref().is_some_and(Element::has_child_nodes);
            if self.published != 0
                || self.last_fingerprint != 0
                || content_has_nodes
                || !self.nodes.is_empty()
            {
                self.clear_semantic_content();
                self.clear_focus_proxy(doc);
                self.clear_validation_announcement(doc);
                self.last_focus_proxy = None;
            }
            return 0;
        };
        let fingerprint = tree_fingerprint(&tree);
        #[cfg(feature = "web-editable-mirror")]
        let editable_id = editable_mirror_node(&tree).map(|node| node.id.clone());
        if fingerprint == self.last_fingerprint
            && self.published > 0
            && !self.content_dirty.get()
            && self.mirror_topology_is_fresh(&tree)
        {
            // 语义没变：不重建整棵树，但外部脚本仍可能删掉 IME 节点或清空
            // live region。这里只做读回比较；DOM 已新鲜时不会产生任何写入。
            self.refresh_fragile_dom(doc);
            return self.published;
        }
        // 只 reconcile 语义内容；live region 必须跨重建存活，否则每次错误
        // 状态变化都会让 AT 看到一个全新的 live region。
        let content = self
            .content
            .as_ref()
            .map(clone_element)
            .expect("content checked before building the ARIA tree");
        #[cfg(feature = "web-editable-mirror")]
        let skip_text_id = editable_id.as_deref();
        #[cfg(not(feature = "web-editable-mirror"))]
        let skip_text_id: Option<&str> = None;
        self.pause_content_observer();
        let count = reconcile_aria_tree(
            doc,
            &content,
            &tree,
            &self.container_id,
            &mut self.nodes,
            skip_text_id,
        );
        self.resume_content_observer();
        #[cfg(feature = "web-editable-mirror")]
        {
            self.editable_focus = editable_id.as_ref().and_then(|id| {
                self.nodes
                    .get(&scoped_dom_id(&self.container_id, &dom_id(id)))
                    .map(|cached| clone_element(&cached.element))
            });
        }
        let proxy = self.apply_focus_proxy(doc, &tree);
        self.last_focus_proxy = proxy.clone();
        self.sync_validation_announcement(doc, proxy.as_ref());
        self.published = count;
        self.last_fingerprint = fingerprint;
        count
    }

    /// 移除本实例的隐藏镜像容器。
    ///
    /// 多实例页面里，一个实例销毁不能只把容器留在 DOM；但也不能删别的实例。
    pub fn dispose(&mut self) {
        // MutationObserver 可能已经排入本任务微队列。先 disconnect() 丢弃待投递
        // 记录，再释放宿主闭包；否则下面的容器/DOM 拆除会触发
        // `closure invoked recursively or after being dropped`。
        self.stop_content_observer();
        // 再摘掉委托监听器，避免容器移除后闭包仍被旧 DOM 引用。
        self.click_listener = None;
        if let Some(container) = self.container.take() {
            container.remove();
        }
        self.content = None;
        self.live_region = None;
        self.focus_proxy_input = None;
        self.focus_proxy_textarea = None;
        self.focus_proxy_had_focus = false;
        self.last_focus_proxy = None;
        self.nodes.clear();
        #[cfg(feature = "web-editable-mirror")]
        {
            self.editable_focus = None;
        }
        self.announcements.reset();
        if let Ok(mut queue) = self.actions.try_borrow_mut() {
            queue.actions.clear();
            queue.dropped = 0;
        }
        self.published = 0;
        self.last_fingerprint = 0;
    }

    /// 同步停止语义内容观察，并释放回调闭包。
    ///
    /// `disconnect()` 必须在回调闭包 drop 之前执行；单纯把 JS observer 句柄置空
    /// 不会取消浏览器已排队的通知，GC 时机也晚于本次 wasm 调用。
    fn stop_content_observer(&mut self) {
        self.pause_content_observer();
        self.content_observer = None;
        self._content_observer_callback = None;
        self.content_dirty.set(false);
    }

    /// 清空语义子层并丢弃节点池；不影响长期存活的 live region。
    fn clear_semantic_content(&mut self) {
        self.pause_content_observer();
        if let Some(content) = self.content.as_ref() {
            content.set_text_content("");
        }
        for (_, cached) in self.nodes.drain() {
            cached.element.remove();
        }
        self.resume_content_observer();
        #[cfg(feature = "web-editable-mirror")]
        {
            self.editable_focus = None;
        }
        self.published = 0;
        self.last_fingerprint = 0;
    }

    /// 暂停语义内容观察，供框架自身同步镜像文本/选区时使用。
    ///
    /// `disconnect()` 会丢弃尚未投递的本任务记录；wasm 单线程下暂停窗口内
    /// 不会插入页面脚本，因此不会漏掉真实外部变更。
    pub fn pause_content_observer(&self) {
        let (Some(observer), Some(_)) = (self.content_observer.as_ref(), self.content.as_ref())
        else {
            return;
        };
        crate::bindings::y901_disconnect_aria_observer(observer);
    }

    /// 恢复语义内容观察，并把已有写入标记视为框架自身操作。
    pub fn resume_content_observer(&self) {
        let (Some(observer), Some(content)) =
            (self.content_observer.as_ref(), self.content.as_ref())
        else {
            return;
        };
        crate::bindings::y901_reobserve_aria_content(observer, content);
        self.content_dirty.set(false);
    }

    /// Experimental M5-B: current focused mirror node eligible for the single
    /// editable focus surface, if any.
    ///
    /// The returned element is stable because it comes from the reconcile node
    /// pool. The runtime still owns the decision to move browser focus.
    #[cfg(feature = "web-editable-mirror")]
    pub fn editable_focus(&self) -> Option<Element> {
        self.editable_focus.as_ref().map(clone_element)
    }

    /// 同指纹帧的超轻量拓扑检查。
    ///
    /// 只查询根节点身份与镜像节点总数：正常帧不做 O(n) 属性回读。任一镜像
    /// 节点被外部删掉/替换而计数不再等于 `published` 时，下一帧会进入稳定
    /// 节点 reconcile，而不是继续向读屏器暴露残缺树。
    fn mirror_topology_is_fresh(&self, root: &AriaNode) -> bool {
        let Some(content) = self.content.as_ref() else {
            return false;
        };
        let root_key = scoped_dom_id(&self.container_id, &dom_id(&root.id));
        let Some(cached) = self.nodes.get(&root_key) else {
            return false;
        };
        if !cached.element.is_connected()
            || !cached
                .element
                .parent_element()
                .is_some_and(|parent| parent.is_same_node(content))
            || cached.element.get_attribute("data-y901-id").as_deref() != Some(root.id.as_str())
            || cached.element.get_attribute("role").as_deref() != Some(root.role)
        {
            return false;
        }
        if !content
            .first_element_child()
            .is_some_and(|first| first.is_same_node(&cached.element))
            || cached.element.next_element_sibling().is_some()
        {
            return false;
        }
        content
            .query_selector_all(ACTIVATABLE_NODE_SELECTOR)
            .length() as usize
            == self.published
    }

    fn refresh_fragile_dom(&mut self, doc: &Document) {
        self.refresh_focus_proxy(doc);
        self.ensure_validation_announcement(doc);
    }

    /// 把安装阶段创建的隐藏 IME 节点交给镜像。
    ///
    /// 必须在节点插入 DOM 后调用一次。之后即使外部删除/替换同 id 节点，
    /// `resolve_focus_proxy_input` 也能恢复**持有监听器的原节点**，而不是
    /// 认领新插入的空壳 input。
    pub fn bind_focus_proxy_input(&mut self, input: &Element) {
        input.set_attribute(FOCUS_PROXY_OWNER_ATTR, &self.owner_token);
        self.focus_proxy_input = Some(clone_element(input));
        self.note_focus_proxy(input);
    }

    /// 把安装阶段创建的多行 IME `<textarea>` 交给镜像。
    pub fn bind_focus_proxy_textarea(&mut self, textarea: &Element) {
        textarea.set_attribute(FOCUS_PROXY_OWNER_ATTR, &self.owner_token);
        self.focus_proxy_textarea = Some(clone_element(textarea));
        self.note_textarea_focus_proxy(textarea);
    }

    /// 校验并恢复容器、内容层、live region 与委托监听器的拓扑。
    ///
    /// 正常情况下只做几次只读比较；只有外部删除/替换时才移动或重建。缓存节点
    /// 一直被持有，因此重挂后原监听器、语义子树和 live region 的观察身份都不变。
    fn ensure_topology(&mut self, doc: &Document) -> bool {
        let Some(container) = self.container.as_ref().map(clone_element) else {
            return false;
        };
        let Some(body) = doc.body() else {
            return false;
        };
        let mut repaired = false;
        let found = doc.get_element_by_id(&self.container_id);
        if let Some(intruder) = found.as_ref() {
            if !intruder.is_same_node(&container) {
                set_or_remove(intruder, "id", None);
            }
        }
        let on_body = container
            .parent_element()
            .is_some_and(|parent| parent.is_same_node(&body));
        if !on_body {
            let _ = body.append_child(&container);
            repaired = true;
        }
        set_or_remove(&container, "id", Some(self.container_id.as_str()));
        set_or_remove(&container, "role", Some("application"));
        set_or_remove(&container, "style", Some(CONTAINER_STYLE));
        set_or_remove(
            &container,
            CONTAINER_OWNER_ATTR,
            Some(self.owner_token.as_str()),
        );

        let Some(content) = self.content.as_ref().map(clone_element) else {
            return false;
        };
        let content_direct = content
            .parent_element()
            .is_some_and(|parent| parent.is_same_node(&container));
        if !content_direct {
            // 清掉页面替换进来的根子树，再把仍持有语义节点的缓存 content 挂回。
            // 这里不能 clear content 本身：它的子树正是读屏器看到的镜像。
            container.set_text_content("");
            let _ = container.append_child(&content);
            repaired = true;
        }
        set_or_remove(&content, "role", Some("none"));
        set_or_remove(&content, CONTENT_MARKER_ATTR, Some(CONTENT_MARKER_VALUE));

        if self.ensure_live_region(doc).is_none() {
            return false;
        }
        let Some(live_region) = self.live_region.as_ref().map(clone_element) else {
            return false;
        };
        // 容器只允许内容层与 live region 两个直接元素子节点；页面脚本塞进来的
        // 伪控件会让读屏器看到框架从未发布的语义，必须整层删除。
        sync_direct_children(&container, &[content, live_region], false);
        // 容器被摘挂或页面替换过整棵子树时，除了恢复节点拓扑，也重装委托
        // click：监听器对象仍在字段里并不等于浏览器仍保留了对它的注册。
        // 同一实例不会因此产生重复监听——赋值前会先 Drop 旧监听并显式
        // removeEventListener。
        if repaired || self.click_listener.is_none() {
            self.click_listener =
                Some(install_click_listener(&container, Rc::clone(&self.actions)));
        }
        true
    }

    fn note_focus_proxy(&mut self, input: &Element) {
        let Some(window) = crate::bindings::global_window() else {
            return;
        };
        let Some(doc) = window.document() else {
            return;
        };
        let Some(active) = doc.active_element() else {
            return;
        };
        if active.is_same_node(input) {
            self.focus_proxy_had_focus = true;
        } else if doc.body().is_some_and(|body| !active.is_same_node(&body)) {
            // 用户已经把真实焦点移到页面另一个元素；恢复镜像时不能抢回来。
            self.focus_proxy_had_focus = false;
        }
        // active === body 时保留上一次的归属：`remove()` 也会让焦点退到 body，
        // 这正是需要恢复的场景，不能把它误判成用户主动移焦。
    }

    /// 记录多行代理是否持有真实焦点。
    ///
    /// 这里**只在 textarea 真的是 activeElement 时置 true，绝不置 false**：
    /// 两个代理共享同一个逻辑焦点，清理由单行 input 的 `note_focus_proxy`
    /// 负责。否则 input 聚焦期间 textarea 的尾部检查会把“曾持有焦点”清零，
    /// 外部删除 IME 节点后就无法恢复焦点。
    fn note_textarea_focus_proxy(&mut self, textarea: &Element) {
        let Some(window) = crate::bindings::global_window() else {
            return;
        };
        let Some(doc) = window.document() else {
            return;
        };
        let Some(active) = doc.active_element() else {
            return;
        };
        if active.is_same_node(textarea) {
            self.focus_proxy_had_focus = true;
        }
    }

    fn resolve_focus_proxy_input(&mut self, doc: &Document) -> Option<Element> {
        let found = doc.get_element_by_id(&self.ime_id);
        if let Some(cached) = self.focus_proxy_input.as_ref() {
            let cached = clone_element(cached);
            if found
                .as_ref()
                .is_some_and(|input| input.is_same_node(&cached))
            {
                // 正常路径：id 仍指向缓存节点。若外部把它挪出 body，仍拉回
                // 隐藏输入层约定的位置，但不抢真实焦点。
                if let Some(body) = doc.body() {
                    let on_body = cached
                        .parent_element()
                        .is_some_and(|parent| parent.is_same_node(&body));
                    if !on_body {
                        let _ = body.append_child(&cached);
                    }
                }
                cached.set_attribute(FOCUS_PROXY_OWNER_ATTR, &self.owner_token);
                self.note_focus_proxy(&cached);
                return Some(cached);
            }
            // 外部可能删除旧节点后又插入一个同 id 的新 input。id 是框架保留的，
            // 不能静默换成新节点：新节点没有旧的 input/keyboard 监听器。先摘掉
            // 抢占者的 id，再把缓存节点重新挂回 body并恢复 id。
            let active = doc.active_element();
            let active_is_cached = active
                .as_ref()
                .is_some_and(|element| element.is_same_node(&cached));
            let active_is_body_or_none = active
                .as_ref()
                .is_none_or(|element| doc.body().is_some_and(|body| element.is_same_node(&body)));
            let restore_focus =
                active_is_cached || (self.focus_proxy_had_focus && active_is_body_or_none);
            if let Some(intruder) = found.as_ref() {
                set_or_remove(intruder, "id", None);
            }
            let body = doc.body()?;
            let _ = body.append_child(&cached);
            set_or_remove(&cached, "id", Some(self.ime_id.as_str()));
            cached.set_attribute(FOCUS_PROXY_OWNER_ATTR, &self.owner_token);
            if restore_focus {
                cached.focus();
                self.focus_proxy_had_focus = true;
            }
            self.focus_proxy_input = Some(clone_element(&cached));
            return Some(cached);
        }
        let input = found?;
        if input.get_attribute(FOCUS_PROXY_OWNER_ATTR).as_deref() != Some(self.owner_token.as_str())
        {
            // 没有缓存句柄时，同 id 节点不是我们创建的：绝不认领，也不写代理属性。
            return None;
        }
        self.note_focus_proxy(&input);
        self.focus_proxy_input = Some(clone_element(&input));
        Some(input)
    }

    fn resolve_focus_proxy_textarea(&mut self, doc: &Document) -> Option<Element> {
        let cached = self.focus_proxy_textarea.as_ref().map(clone_element)?;
        let id = format!("{}-multiline", self.ime_id);
        if let Some(intruder) = doc.get_element_by_id(&id) {
            if !intruder.is_same_node(&cached) {
                set_or_remove(&intruder, "id", None);
            }
        }
        if let Some(body) = doc.body() {
            let on_body = cached
                .parent_element()
                .is_some_and(|parent| parent.is_same_node(&body));
            if !on_body {
                let _ = body.append_child(&cached);
            }
        }
        set_or_remove(&cached, "id", Some(id.as_str()));
        cached.set_attribute(FOCUS_PROXY_OWNER_ATTR, &self.owner_token);
        self.note_textarea_focus_proxy(&cached);
        Some(cached)
    }

    fn apply_focus_proxy(&mut self, doc: &Document, tree: &AriaNode) -> Option<FocusProxy> {
        let proxy = focus_proxy_for_tree(tree);
        if let Some(input) = self.resolve_focus_proxy_input(doc) {
            write_focus_proxy(&input, proxy.as_ref());
        }
        if let Some(textarea) = self.resolve_focus_proxy_textarea(doc) {
            write_focus_proxy(&textarea, proxy.as_ref());
        }
        proxy
    }

    fn refresh_focus_proxy(&mut self, doc: &Document) {
        if let Some(input) = self.resolve_focus_proxy_input(doc) {
            write_focus_proxy(&input, self.last_focus_proxy.as_ref());
            self.note_focus_proxy(&input);
        }
        if let Some(textarea) = self.resolve_focus_proxy_textarea(doc) {
            write_focus_proxy(&textarea, self.last_focus_proxy.as_ref());
            self.note_textarea_focus_proxy(&textarea);
        }
    }

    fn clear_focus_proxy(&mut self, doc: &Document) {
        if let Some(input) = self.resolve_focus_proxy_input(doc) {
            clear_focus_proxy_element(&input);
        }
        if let Some(textarea) = self.resolve_focus_proxy_textarea(doc) {
            clear_focus_proxy_element(&textarea);
        }
    }

    fn ensure_live_region(&mut self, doc: &Document) -> Option<Element> {
        let id = live_region_id_for(&self.container_id);
        let container = clone_element(self.container.as_ref()?);
        let found = doc.get_element_by_id(&id);
        let live_region = if let Some(cached) = self.live_region.as_ref() {
            let cached = clone_element(cached);
            // 外部同 id 新节点不能替换长期存活的公告节点；摘掉其 id 后把
            // 缓存节点重新挂回本实例 container。
            if let Some(intruder) = found.as_ref() {
                if !intruder.is_same_node(&cached) {
                    set_or_remove(intruder, "id", None);
                }
            }
            cached
        } else {
            found.unwrap_or_else(|| doc.create_element("div"))
        };
        // live region 必须是 container 的直接子节点；被外部移到 body 或内容
        // 包装层后，下一帧要原位恢复。直接比较 parent 可避免正常帧无谓移动。
        let direct_child = live_region
            .parent_element()
            .is_some_and(|parent| parent.is_same_node(&container));
        if !direct_child {
            let _ = container.append_child(&live_region);
        }
        set_or_remove(&live_region, "id", Some(id.as_str()));
        set_or_remove(
            &live_region,
            LIVE_REGION_MARKER_ATTR,
            Some(LIVE_REGION_MARKER_VALUE),
        );
        set_or_remove(&live_region, "role", Some("alert"));
        set_or_remove(&live_region, "aria-live", Some("assertive"));
        set_or_remove(&live_region, "aria-atomic", Some("true"));
        set_or_remove(&live_region, "style", Some(CONTAINER_STYLE));
        self.live_region = Some(clone_element(&live_region));
        Some(live_region)
    }

    fn ensure_validation_announcement(&mut self, doc: &Document) {
        let Some(live_region) = self.ensure_live_region(doc) else {
            self.announcements.reset();
            return;
        };
        let expected = self
            .announcements
            .current
            .as_ref()
            .map(|announcement| announcement.text.as_str());
        let current = live_region.text_content();
        if live_text_needs_write(current.as_deref(), expected) {
            live_region.set_text_content(expected.unwrap_or(""));
        }
    }

    fn sync_validation_announcement(&mut self, doc: &Document, proxy: Option<&FocusProxy>) {
        let update = self.announcements.update(proxy);
        let Some(live_region) = self.ensure_live_region(doc) else {
            self.announcements.reset();
            return;
        };
        match update {
            AnnouncementUpdate::Keep => {
                let expected = self
                    .announcements
                    .current
                    .as_ref()
                    .map(|announcement| announcement.text.as_str());
                let current = live_region.text_content();
                if live_text_needs_write(current.as_deref(), expected) {
                    live_region.set_text_content(expected.unwrap_or(""));
                }
            }
            AnnouncementUpdate::Clear => {
                if live_text_needs_write(live_region.text_content().as_deref(), None) {
                    live_region.set_text_content("");
                }
            }
            // 真正的新公告（包括焦点切换后同文案）必须写一次，读屏器才会重新播报。
            AnnouncementUpdate::Announce(text) => live_region.set_text_content(&text),
        }
    }

    fn clear_validation_announcement(&mut self, doc: &Document) {
        self.announcements.reset();
        if let Some(live_region) = self.ensure_live_region(doc) {
            if live_text_needs_write(live_region.text_content().as_deref(), None) {
                live_region.set_text_content("");
            }
        }
    }
}

/// 在浏览器里建立镜像：认领（或创建）`#y901-a11y` 容器，并把 `document` 句柄一并交回。
///
/// 返回 `None` = 当前环境没有 `window` / `document` / `body`（例如脚本在 `<head>` 里跑、
/// 页面还没有 body）。**不 panic、不报错**：无障碍是增强能力，不该让应用起不来。
pub fn init(container_id: &str, ime_id: &str, owner_token: &str) -> Option<(AriaMirror, Document)> {
    let window = crate::bindings::global_window()?;
    let doc = window.document()?;
    let body = doc.body()?;
    let mirror = AriaMirror::new(&doc, &body, container_id, ime_id, owner_token);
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

fn is_reserved_mirror_attr(name: &str) -> bool {
    matches!(name, "id" | "role" | "data-y901-id")
}

fn direct_element_children(parent: &Element) -> Vec<Element> {
    let mut children = Vec::new();
    let mut current = parent.first_element_child();
    while let Some(child) = current {
        current = child.next_element_sibling();
        children.push(child);
    }
    children
}

fn direct_children_match(parent: &Element, expected: &[Element]) -> bool {
    let current = direct_element_children(parent);
    current.len() == expected.len()
        && current.iter().zip(expected).all(|(current, expected)| {
            current.is_same_node(expected)
                && expected
                    .parent_element()
                    .is_some_and(|owner| owner.is_same_node(parent))
        })
}

/// 只保留 `expected` 中的直接元素，并按期望顺序排列。
///
/// 正常的状态-only 语义变化不会触发任何 `appendChild`：顺序已匹配时直接
/// 返回。只有增删/重排才走移动路径；节点对象仍然保持稳定身份。
fn remove_foreign_child_nodes(parent: &Element, allow_text: bool) {
    let mut current = parent.first_child();
    while let Some(node) = current {
        let next = node.next_sibling();
        let keep = match node.node_type() {
            1 => true,
            3 => allow_text,
            _ => false,
        };
        if !keep {
            node.remove();
        }
        current = next;
    }
}

fn sync_direct_children(parent: &Element, expected: &[Element], allow_text: bool) {
    remove_foreign_child_nodes(parent, allow_text);
    let current = direct_element_children(parent);
    for child in current {
        if !expected
            .iter()
            .any(|expected| expected.is_same_node(&child))
        {
            child.remove();
        }
    }
    if direct_children_match(parent, expected) {
        return;
    }
    // 从尾部向前对齐。只有父节点或“下一个兄弟”不对的节点才移动；插入/删除
    // 一行不会把后续所有行重新 append 一遍，减少无障碍树抖动。
    for (index, child) in expected.iter().enumerate().rev() {
        let parent_matches = child
            .parent_element()
            .is_some_and(|owner| owner.is_same_node(parent));
        match expected.get(index + 1) {
            Some(next) => {
                let sibling_matches = child
                    .next_element_sibling()
                    .is_some_and(|sibling| sibling.is_same_node(next));
                if !parent_matches || !sibling_matches {
                    let _ = parent.insert_before(child, next);
                }
            }
            None => {
                if !parent_matches || child.next_element_sibling().is_some() {
                    let _ = parent.append_child(child);
                }
            }
        }
    }
}

fn prepare_aria_node(
    doc: &Document,
    node: &AriaNode,
    container_id: &str,
    nodes: &mut HashMap<String, CachedAriaNode>,
    desired: &mut HashSet<String>,
    skip_text_id: Option<&str>,
) -> Element {
    let key = scoped_dom_id(container_id, &dom_id(&node.id));
    desired.insert(key.clone());
    let (element, previous_attrs, previous_text) = match nodes.get(&key) {
        Some(cached) => (
            clone_element(&cached.element),
            cached.attrs.clone(),
            cached.text.clone(),
        ),
        None => (doc.create_element("div"), Vec::new(), String::new()),
    };
    // 同 id 的页面伪造节点不能抢走框架节点。缓存句柄优先；先摘掉抢占者
    // 的保留 id，再把原节点（以及它承载的属性/监听器）挂回。
    if let Some(intruder) = doc.get_element_by_id(&key) {
        if !intruder.is_same_node(&element) {
            set_or_remove(&intruder, "id", None);
        }
    }
    set_or_remove(&element, "id", Some(key.as_str()));
    set_or_remove(&element, "role", Some(node.role));
    set_or_remove(&element, "data-y901-id", Some(node.id.as_str()));

    let mut desired_attrs: Vec<(String, String)> = Vec::new();
    for (name, value) in &node.attrs {
        if is_reserved_mirror_attr(name) {
            continue;
        }
        let value = if IDREF_ATTRS.contains(&name.as_str()) {
            scope_idrefs(value, container_id)
        } else {
            value.clone()
        };
        if let Some((_, previous)) = desired_attrs
            .iter_mut()
            .find(|(previous_name, _)| previous_name == name)
        {
            *previous = value;
        } else {
            desired_attrs.push((name.clone(), value));
        }
    }
    let desired_names = desired_attrs
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<HashSet<_>>();
    for previous in &previous_attrs {
        if !desired_names.contains(previous.as_str())
            && !is_reserved_mirror_attr(previous)
            && element.get_attribute(previous).is_some()
        {
            element.remove_attribute(previous);
        }
    }
    for (name, value) in &desired_attrs {
        if element.get_attribute(name).as_deref() != Some(value.as_str()) {
            element.set_attribute(name, value);
        }
    }
    let mut allowed = desired_attrs
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    allowed.push_str(" data-y901-id");
    #[cfg(feature = "web-editable-mirror")]
    {
        allowed.push(' ');
        allowed.push_str(EDITABLE_OWNER_ATTR);
        // The focused multiline mirror needs `white-space: pre-wrap` so a
        // text node containing real `\n` keeps hard line breaks. Only the
        // currently eligible mirror may retain an inline style; all other
        // mirror nodes still have page-injected styles scrubbed.
        if skip_text_id == Some(node.id.as_str()) {
            allowed.push_str(" style");
            allowed.push(' ');
            allowed.push_str(crate::editable_mirror::TAIL_SENTINEL_ATTR);
        }
    }
    crate::bindings::y901_scrub_mirror_attrs(&element, &allowed);

    // textbox 的可访问值来自文本内容（`aria-valuetext` 对 textbox 无效）。
    // 按现有映射文本只出现在叶子；若将来出现“文本 + 子节点”，先写入文本，
    // 下一阶段会重新挂回期望子节点，不会把子树永久清掉。
    // The focused editable mirror must not be rewritten during publish: doing
    // so removes the browser text node and its DOM Range before the runtime can
    // apply the widget snapshot. Frame-end mirror sync owns text and selection
    // for this one node.
    if skip_text_id != Some(node.id.as_str()) {
        if node.text.is_empty() {
            let stale_text = if node.children.is_empty() {
                !previous_text.is_empty() || element.has_child_nodes()
            } else {
                !previous_text.is_empty()
            };
            if stale_text {
                element.set_text_content("");
            }
        } else {
            let needs_write = if node.children.is_empty() {
                element.text_content().as_deref() != Some(node.text.as_str())
            } else {
                previous_text != node.text
            };
            if needs_write {
                element.set_text_content(&node.text);
            }
        }
    }

    nodes.insert(
        key,
        CachedAriaNode {
            element: clone_element(&element),
            attrs: desired_attrs.into_iter().map(|(name, _)| name).collect(),
            text: node.text.clone(),
        },
    );
    element
}

fn prepare_aria_subtree(
    doc: &Document,
    node: &AriaNode,
    container_id: &str,
    nodes: &mut HashMap<String, CachedAriaNode>,
    desired: &mut HashSet<String>,
    skip_text_id: Option<&str>,
) -> usize {
    prepare_aria_node(doc, node, container_id, nodes, desired, skip_text_id);
    let mut count = 1;
    for child in &node.children {
        count += prepare_aria_subtree(doc, child, container_id, nodes, desired, skip_text_id);
    }
    count
}

fn sync_aria_children(
    parent: &Element,
    node: &AriaNode,
    container_id: &str,
    nodes: &HashMap<String, CachedAriaNode>,
) {
    let expected = node
        .children
        .iter()
        .filter_map(|child| {
            nodes
                .get(&scoped_dom_id(container_id, &dom_id(&child.id)))
                .map(|cached| clone_element(&cached.element))
        })
        .collect::<Vec<_>>();
    sync_direct_children(parent, &expected, !node.text.is_empty());
    for (child_node, child_element) in node.children.iter().zip(&expected) {
        sync_aria_children(child_element, child_node, container_id, nodes);
    }
}

fn reconcile_aria_tree(
    doc: &Document,
    content: &Element,
    root: &AriaNode,
    container_id: &str,
    nodes: &mut HashMap<String, CachedAriaNode>,
    skip_text_id: Option<&str>,
) -> usize {
    let mut desired = HashSet::new();
    let count = prepare_aria_subtree(doc, root, container_id, nodes, &mut desired, skip_text_id);
    let root_element = nodes
        .get(&scoped_dom_id(container_id, &dom_id(&root.id)))
        .map(|cached| clone_element(&cached.element))
        .expect("root prepared before attaching ARIA subtree");
    sync_direct_children(content, &[clone_element(&root_element)], false);
    sync_aria_children(&root_element, root, container_id, nodes);

    let stale = nodes
        .keys()
        .filter(|key| !desired.contains(*key))
        .cloned()
        .collect::<Vec<_>>();
    for key in stale {
        if let Some(cached) = nodes.remove(&key) {
            cached.element.remove();
        }
    }
    count
}

fn focused_node(node: &AriaNode) -> Option<&AriaNode> {
    if node.attr("data-y901-focused") == Some("true") {
        return Some(node);
    }
    node.children.iter().find_map(focused_node)
}

/// M5-B eligibility: one non-sensitive, enabled text-editing node (`textbox`
/// or `spinbutton`) that can accept a full-text snapshot through `set_text`.
///
/// Password controls never enter this path. Multiline `TextArea` keeps the
/// same DOM Range protocol but renders the snapshot in a `pre-wrap` single
/// text node; anything without `set_text` still falls back to the hidden
/// native proxy.
#[cfg(feature = "web-editable-mirror")]
fn editable_mirror_node(root: &AriaNode) -> Option<&AriaNode> {
    let node = focused_node(root)?;
    if node.role != "textbox" && node.role != "searchbox" && node.role != "spinbutton"
        || node.attr("data-y901-sensitive") == Some("true")
        || node.attr("aria-disabled") == Some("true")
        || node.attr("aria-readonly") == Some("true")
    {
        return None;
    }
    let accepts_text = node.attr("data-y901-actions").is_some_and(|actions| {
        actions
            .split_ascii_whitespace()
            .any(|name| name == "set_text")
    });
    accepts_text.then_some(node)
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
    if let Some(target) = node.attr("aria-activedescendant") {
        if let Some(found) = node
            .children
            .iter()
            .find_map(|child| find_by_dom_id(child, target))
        {
            return Some(found);
        }
    }
    // 复合对话框可能把活动后代下沉到 listbox / grid 等子容器
    // （CommandPalette 就是 dialog > listbox > option）。焦点仍在 dialog 上，
    // 但读屏代理应当继续播报子容器里的当前项。
    if node.role == "dialog" {
        node.children.iter().find_map(active_descendant)
    } else {
        None
    }
}

/// 焦点是对话框时，查询文本可能位于其内部的虚拟搜索框中。
///
/// 只读取非敏感 textbox；敏感节点连长度都不猜。
fn nested_text_value(node: &AriaNode) -> Option<&str> {
    node.children.iter().find_map(|child| {
        if child.attr("data-y901-sensitive") == Some("true") {
            return None;
        }
        if matches!(child.role, "textbox" | "searchbox") && !child.text.is_empty() {
            return Some(child.text.as_str());
        }
        if child.role == "spinbutton" {
            if let Some(value) = child
                .attr("aria-valuetext")
                .filter(|value| !value.is_empty())
                .or_else(|| child.attr("aria-valuenow"))
            {
                return Some(value);
            }
        }
        nested_text_value(child)
    })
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
        "separator" => "当前分隔条",
        "radio" => "当前单选按钮",
        "checkbox" => "当前复选框",
        "switch" => "当前开关",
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
    let mut phrase = format!("{}：{label}", active_descendant_prefix(target.role));
    // 分隔条的方向和当前尺寸不会随名字变化；Dock 持焦时读屏器只拿到活动
    // 后代摘要。把这两个字段一并播报，F6 切换后用户才知道当前在哪条边、
    // 面板有多宽/多高；范围不重复播报，避免每次方向键调整都念一串数字。
    if target.role == "separator" {
        match target.attr("aria-orientation") {
            Some("vertical") => phrase.push_str("；垂直"),
            Some("horizontal") => phrase.push_str("；水平"),
            _ => {}
        }
        if let Some(value) = target
            .attr("aria-valuetext")
            .filter(|value| !value.is_empty())
        {
            phrase.push_str("；当前值：");
            phrase.push_str(value);
        }
    }
    // 手风琴头部是 button + aria-expanded；活动项摘要必须带上展开态，
    // 否则读屏器只知道"当前按钮：<标题>"，不知道操作后是开还是关。
    if target.role == "button" {
        match target.attr("aria-expanded") {
            Some("true") => phrase.push_str("；已展开"),
            Some("false") => phrase.push_str("；已折叠"),
            _ => {}
        }
    }
    Some(phrase)
}

fn aria_role_description(role: &str) -> &'static str {
    match role {
        "application" => "应用",
        "dialog" => "对话框",
        "group" => "分组",
        "text" => "文本",
        "button" => "按钮",
        "textbox" => "文本输入框",
        "searchbox" => "搜索框",
        "spinbutton" => "数值输入框",
        "list" => "列表",
        "listitem" => "列表项",
        "listbox" => "列表框",
        "option" => "选项",
        "scrollbar" => "滚动条",
        "menu" => "菜单",
        "menubar" => "菜单栏",
        "menuitem" => "菜单项",
        "table" => "表格",
        "grid" => "网格",
        "row" => "行",
        "cell" => "单元格",
        "gridcell" => "网格单元格",
        "tree" => "树",
        "treeitem" => "树节点",
        "tablist" => "标签栏",
        "tab" => "标签页",
        "tabpanel" => "标签页面板",
        "checkbox" => "复选框",
        "switch" => "开关",
        "radio" => "单选按钮",
        "radiogroup" => "单选按钮组",
        "slider" => "滑块",
        "progressbar" => "进度条",
        "combobox" => "组合框",
        "img" => "图像",
        "alert" => "警告",
        "separator" => "分隔条",
        _ => "控件",
    }
}

fn focus_proxy_for_tree(root: &AriaNode) -> Option<FocusProxy> {
    let node = focused_node(root)?;
    let required = node.attr("aria-required") == Some("true");
    let invalid = node.attr("aria-invalid") == Some("true");
    let label = node
        .attr("aria-label")
        .filter(|label| !label.is_empty())
        .map(str::to_string);
    let mut parts = Vec::new();
    if node.role != "textbox" {
        parts.push(aria_role_description(node.role).to_string());
    }
    match node.attr("aria-expanded") {
        Some("true") => parts.push("已展开".to_string()),
        Some("false") => parts.push("已折叠".to_string()),
        _ => {}
    }
    // 分隔条/滑杆等控件的方向是稳定语义；聚焦时先报方向，再报当前值。
    match node.attr("aria-orientation") {
        Some("vertical") => parts.push("垂直".to_string()),
        Some("horizontal") => parts.push("水平".to_string()),
        _ => {}
    }
    if node.attr("data-y901-sensitive") == Some("true") {
        // 不读取 text/value/description：敏感节点的所有内容出口都不可信。
        // 即使上游漏了脱敏，焦点代理也只给固定占位，绝不转发自由文本。
        parts.push(SENSITIVE_VALUE_PLACEHOLDER.to_string());
    } else {
        if let Some(description) = node.attr("aria-description") {
            if !description.is_empty() {
                parts.push(description.to_string());
            }
        }
        if let Some(active) = active_descendant_phrase(node) {
            parts.push(active);
        }
        let direct_value = if matches!(node.role, "textbox" | "searchbox") {
            node.text.as_str()
        } else {
            node.attr("aria-valuetext")
                .or_else(|| node.attr("aria-valuenow"))
                .or_else(|| node.attr("data-y901-value"))
                .unwrap_or("")
        };
        let value = if direct_value.is_empty() && node.role == "dialog" {
            nested_text_value(node).unwrap_or("")
        } else {
            direct_value
        };
        if !value.is_empty() {
            parts.push(format!("当前值：{value}"));
        }
    }
    if let Some(checked) = node.attr("aria-checked") {
        // 状态播报跟随角色：复选框说"勾选"，开关说"打开/关闭"，
        // 单选项说"选中"。同一个 aria-checked 不应让开关念出"已勾选"。
        let (on, off) = match node.role {
            "switch" => ("已打开", "已关闭"),
            "radio" => ("已选中", "未选中"),
            _ => ("已勾选", "未勾选"),
        };
        parts.push(match checked {
            "true" => on.to_string(),
            "mixed" => "部分选中".to_string(),
            _ => off.to_string(),
        });
    }
    let description = if parts.is_empty() {
        None
    } else {
        Some(parts.join("；"))
    };
    let announcement = validation_announcement(node);
    Some(FocusProxy {
        y901_id: node.id.clone(),
        label,
        description,
        required,
        invalid,
        announcement,
    })
}

/// 只为 invalid 且描述非空的节点生成公告。敏感节点不把描述拼进公告，
/// 即使上游忘记脱敏，live region 也不会泄露原文。
fn validation_announcement(node: &AriaNode) -> Option<String> {
    if node.attr("aria-invalid") != Some("true") {
        return None;
    }
    let description = node
        .attr("aria-description")
        .filter(|description| !description.is_empty())?;
    if node.attr("data-y901-sensitive") == Some("true") {
        Some(SENSITIVE_INVALID_ANNOUNCEMENT.to_string())
    } else {
        Some(format!("输入无效：{description}"))
    }
}

fn write_focus_proxy(input: &Element, proxy: Option<&FocusProxy>) {
    match proxy {
        Some(proxy) => proxy.write(input),
        None => clear_focus_proxy_element(input),
    }
}

fn clear_focus_proxy_element(input: &Element) {
    for name in FOCUS_PROXY_ATTRS {
        if input.get_attribute(name).is_some() {
            input.remove_attribute(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 真正的 DOM 行为只能在浏览器里验证；这里只覆盖不碰 DOM 的纯逻辑。
    // 公共语义树到 ARIA 节点的映射在 `y901_a11y::aria` 内有跨平台单测。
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
    fn live_region_id_is_stable_and_instance_scoped() {
        assert_eq!(super::live_region_id_for("y901-a11y"), "y901-live");
        assert_eq!(
            super::live_region_id_for(&super::container_id_for("left")),
            "y901-live-left"
        );
        assert_ne!(
            super::live_region_id_for(&super::container_id_for("left")),
            super::live_region_id_for(&super::container_id_for("right"))
        );
        assert_ne!(
            super::live_region_id_for(&super::container_id_for("left")),
            super::live_region_id_for(&super::container_id_for("left-live")),
            "实例 left 与 left-live 的 live region 不得碰撞"
        );
        assert_ne!(
            super::live_region_id_for("y901-a11y"),
            dom_id("live"),
            "live region 必须与镜像节点 id 使用独立命名空间"
        );
        assert!(
            !super::live_region_id_for(&super::container_id_for("left"))
                .starts_with(NODE_ID_PREFIX),
            "live region 不得落进 y901-a11y-* 节点命名空间"
        );
    }

    #[test]
    fn live_region_marker_is_stable() {
        assert_eq!(super::LIVE_REGION_MARKER_ATTR, "data-y901-live-region");
        assert_eq!(super::LIVE_REGION_MARKER_VALUE, "true");
    }

    #[test]
    fn live_region_text_is_only_rewritten_when_external_state_differs() {
        assert!(!live_text_needs_write(None, None));
        assert!(!live_text_needs_write(Some(""), None));
        assert!(!live_text_needs_write(Some("错误"), Some("错误")));
        assert!(live_text_needs_write(Some(""), Some("错误")));
        assert!(live_text_needs_write(Some("旧错误"), Some("错误")));
        assert!(live_text_needs_write(Some("错误"), None));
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
        let queue = Rc::new(RefCell::new(ActivationQueue::default()));
        enqueue_action(&queue, "save", "click", Json::obj());
        enqueue_action(&queue, "history#r0c0", "click", Json::obj());

        let actions: Vec<_> = queue.borrow_mut().actions.drain(..).collect();
        assert_eq!(
            actions,
            vec![
                A11yActionWithArgs {
                    target: "save".to_string(),
                    name: "click".to_string(),
                    args: Json::obj(),
                },
                A11yActionWithArgs {
                    target: "history#r0c0".to_string(),
                    name: "click".to_string(),
                    args: Json::obj(),
                },
            ]
        );
    }

    #[test]
    fn aria_actions_carry_json_args_without_rewriting_them() {
        let queue = Rc::new(RefCell::new(ActivationQueue::default()));
        let args = Json::obj().set("index", 1).set("descending", true);
        enqueue_action(&queue, "history", "select_row", args.clone());

        let actions: Vec<_> = queue.borrow_mut().actions.drain(..).collect();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].args, args);
    }

    #[test]
    fn action_args_are_redacted_from_debug_output() {
        let action = A11yActionWithArgs::new(
            "secret",
            "set_text",
            Json::obj().set("text", "hunter2").set("token", "abc123"),
        )
        .expect("action");
        let debug = format!("{action:?}");
        assert!(debug.contains("secret"));
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("hunter2"), "Debug 不得泄露参数值: {debug}");
        assert!(!debug.contains("abc123"), "Debug 不得泄露参数值: {debug}");
    }

    #[test]
    fn legacy_and_argument_constructors_are_both_available() {
        assert_eq!(
            A11yAction::new("save", "click"),
            Some(A11yAction {
                target: "save".to_string(),
                name: "click".to_string(),
            })
        );
        assert_eq!(A11yAction::new("", "click"), None);
        assert_eq!(
            A11yAction::with_args("save", "click", Json::obj()),
            Some(A11yActionWithArgs {
                target: "save".to_string(),
                name: "click".to_string(),
                args: Json::obj(),
            })
        );
        assert_eq!(A11yAction::with_args("", "click", Json::obj()), None);
    }

    #[test]
    fn action_args_default_to_an_empty_object_and_reject_invalid_tables() {
        assert_eq!(parse_action_args(None), Some(Json::obj()));
        assert_eq!(parse_action_args(Some(" \t")), Some(Json::obj()));
        assert_eq!(
            parse_action_args(Some(r#"{"click":{"index":1}}"#)),
            Some(Json::obj().set("click", Json::obj().set("index", 1)))
        );
        assert_eq!(parse_action_args(Some("null")), None);
        assert_eq!(parse_action_args(Some("{not json")), None);
        assert_eq!(
            action_args_for_action(Some(r#"{"click":{"index":1}}"#), "click"),
            Some(Json::obj().set("index", 1))
        );
        assert_eq!(
            action_args_for_action(Some(r#"{"click":{"index":1}}"#), "expand"),
            Some(Json::obj()),
            "未列出的动作按无参数处理"
        );
        assert_eq!(
            action_args_for_action(Some(r#"{"click":"bad"}"#), "click"),
            None,
            "动作参数不是 JSON 对象时必须拒绝"
        );
    }

    #[test]
    fn aria_clicks_ignore_a_missing_target_id() {
        let queue = Rc::new(RefCell::new(ActivationQueue::default()));
        enqueue_action(&queue, "", "click", Json::obj());
        assert!(queue.borrow().actions.is_empty());
    }

    #[test]
    fn action_queue_is_bounded_and_counts_drops() {
        let queue = Rc::new(RefCell::new(ActivationQueue::default()));
        for index in 0..(ACTION_QUEUE_LIMIT + 3) {
            enqueue_action(&queue, &format!("node-{index}"), "click", Json::obj());
        }
        let queue = queue.borrow();
        assert_eq!(queue.actions.len(), ACTION_QUEUE_LIMIT);
        assert_eq!(queue.dropped, 3);
    }

    #[test]
    fn aria_activation_keeps_legacy_click_for_old_mirrors() {
        assert_eq!(
            activation_action_names("button", None, None, false),
            vec!["click"]
        );
    }

    #[test]
    fn aria_activation_rejects_clicks_on_structural_roles() {
        assert!(activation_action_names("group", None, None, false).is_empty());
        assert!(activation_action_names("table", None, None, false).is_empty());
        assert_eq!(
            activation_action_names("group", None, Some("click"), false),
            vec!["click"],
            "显式声明 click 的节点仍应可激活"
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
    fn aria_combobox_collapses_an_already_expanded_popup() {
        assert_eq!(
            activation_action_names(
                "combobox",
                Some("true"),
                Some("click expand collapse"),
                false
            ),
            vec!["click", "collapse"],
            "展开态默认激活必须先聚焦组合框，再关闭弹层"
        );
        assert_eq!(
            activation_action_names("combobox", Some("false"), Some("click expand"), false),
            vec!["click"],
            "折叠态 click 已经负责打开，不能重复追加 expand"
        );
        assert_eq!(
            activation_action_names("combobox", Some("true"), Some("click expand"), false),
            vec!["click"],
            "没有声明 collapse 时不能凭 aria-expanded 猜动作"
        );
    }

    #[test]
    fn aria_default_activation_falls_back_to_declared_primary_action() {
        assert_eq!(
            activation_action_names("alert", None, Some("dismiss"), false),
            vec!["dismiss"],
            "alert 只声明 dismiss 时，浏览器默认激活应投递 dismiss"
        );
        assert_eq!(
            activation_action_names("dialog", None, Some("close select"), false),
            vec!["close"],
            "多个候选按 click/toggle/dismiss/close/... 的固定优先级选择"
        );
        assert_eq!(
            activation_action_names("alert", None, Some("focus"), false),
            Vec::<&str>::new(),
            "没有可激活语义动作时不能伪造 click"
        );
    }

    #[test]
    fn aria_slider_has_no_default_click_activation() {
        assert!(
            activation_action_names("slider", None, Some("step"), false).is_empty(),
            "slider 的默认激活不是空 click；增减必须走 step 或 SetValue"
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

    fn focused_proxy(id: &str, description: &'static str, invalid: bool) -> FocusProxy {
        let mut attrs = vec![("aria-label", "字段"), ("data-y901-focused", "true")];
        if invalid {
            attrs.push(("aria-invalid", "true"));
        }
        if !description.is_empty() {
            attrs.push(("aria-description", description));
        }
        focus_proxy_for_tree(&aria_node(id, "textbox", &attrs, "")).expect("focused proxy")
    }

    #[test]
    fn focus_proxy_extracts_required_and_invalid_state() {
        let focused = aria_node(
            "email",
            "textbox",
            &[
                ("aria-required", "true"),
                ("aria-invalid", "true"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert!(proxy.required);
        assert!(proxy.invalid);
        assert_eq!(
            focus_proxy_state_attrs(proxy.required, proxy.invalid),
            [
                ("aria-required", Some("true")),
                ("aria-invalid", Some("true")),
            ]
        );
    }

    #[test]
    fn focus_proxy_clears_false_and_absent_validation_state() {
        let explicit_false = aria_node(
            "email",
            "textbox",
            &[
                ("aria-required", "false"),
                ("aria-invalid", "false"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&explicit_false).expect("focused proxy");
        assert!(!proxy.required);
        assert!(!proxy.invalid);
        assert_eq!(
            focus_proxy_state_attrs(proxy.required, proxy.invalid),
            [("aria-required", None), ("aria-invalid", None)]
        );
        assert!(FOCUS_PROXY_ATTRS.contains(&"aria-required"));
        assert!(FOCUS_PROXY_ATTRS.contains(&"aria-invalid"));

        let absent = aria_node("name", "textbox", &[("data-y901-focused", "true")], "");
        let proxy = focus_proxy_for_tree(&absent).expect("focused proxy");
        assert!(!proxy.required);
        assert!(!proxy.invalid);
    }

    #[test]
    fn sensitive_invalid_announcement_uses_a_generic_message() {
        let focused = aria_node(
            "password",
            "textbox",
            &[
                ("aria-label", "密码"),
                ("aria-description", "hunter2 不能为空"),
                ("aria-invalid", "true"),
                ("data-y901-sensitive", "true"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        let announcement = proxy.announcement.as_deref().expect("announcement");
        assert_eq!(announcement, SENSITIVE_INVALID_ANNOUNCEMENT);
        assert!(!announcement.contains("hunter2"));
    }

    #[test]
    fn live_announcement_deduplicates_same_focus_and_text() {
        let proxy = focused_proxy("email", "请输入邮箱", true);
        let mut state = LiveAnnouncementState::default();
        assert_eq!(
            state.update(Some(&proxy)),
            AnnouncementUpdate::Announce("输入无效：请输入邮箱".to_string())
        );
        assert_eq!(
            state.update(Some(&proxy)),
            AnnouncementUpdate::Keep,
            "同一 focus id + 同一文本不能每帧重复写 live region"
        );
    }

    #[test]
    fn live_announcement_resets_when_focus_switches() {
        let first = focused_proxy("email", "请输入邮箱", true);
        let second = focused_proxy("phone", "请输入邮箱", true);
        let mut state = LiveAnnouncementState::default();
        assert!(matches!(
            state.update(Some(&first)),
            AnnouncementUpdate::Announce(_)
        ));
        assert_eq!(
            state.update(Some(&second)),
            AnnouncementUpdate::Announce("输入无效：请输入邮箱".to_string()),
            "焦点 id 变化后，即使文本相同也要重新公告"
        );
        assert_eq!(state.update(Some(&second)), AnnouncementUpdate::Keep);
    }

    #[test]
    fn live_announcement_resets_when_invalid_is_cleared() {
        let invalid = focused_proxy("email", "请输入邮箱", true);
        let valid = focused_proxy("email", "请输入邮箱", false);
        let mut state = LiveAnnouncementState::default();
        assert!(matches!(
            state.update(Some(&invalid)),
            AnnouncementUpdate::Announce(_)
        ));
        assert_eq!(
            state.update(Some(&valid)),
            AnnouncementUpdate::Clear,
            "invalid 清除后必须清空 live region 并重置去重状态"
        );
        assert_eq!(
            state.update(Some(&invalid)),
            AnnouncementUpdate::Announce("输入无效：请输入邮箱".to_string()),
            "下一次无效必须可以再次公告同一错误"
        );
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
        let description = proxy.description.expect("sensitive description");
        assert_eq!(description, SENSITIVE_VALUE_PLACEHOLDER);
        assert_eq!(description.matches(SENSITIVE_VALUE_PLACEHOLDER).count(), 1);
        assert!(!description.contains("correct"));
    }

    #[test]
    fn focus_proxy_deduplicates_a_sensitive_description_placeholder() {
        let focused = aria_node(
            "password",
            "textbox",
            &[
                ("aria-label", "密码"),
                ("aria-description", SENSITIVE_VALUE_PLACEHOLDER),
                ("data-y901-focused", "true"),
                ("data-y901-sensitive", "true"),
            ],
            "correct horse battery staple",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        let description = proxy.description.expect("sensitive description");
        assert_eq!(description, SENSITIVE_VALUE_PLACEHOLDER);
        assert_eq!(description.matches(SENSITIVE_VALUE_PLACEHOLDER).count(), 1);
        assert!(!description.contains("correct"));
    }

    #[test]
    fn focus_proxy_never_copies_a_sensitive_description_even_if_upstream_is_unsafe() {
        let focused = aria_node(
            "password",
            "textbox",
            &[
                ("aria-label", "密码"),
                ("aria-description", "correct horse battery staple"),
                ("data-y901-focused", "true"),
                ("data-y901-sensitive", "true"),
            ],
            "correct horse battery staple",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        let description = proxy.description.expect("sensitive description");
        assert_eq!(description, SENSITIVE_VALUE_PLACEHOLDER);
        assert!(!description.contains("correct"));
        assert!(!description.contains("battery"));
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
        let description = proxy.description.expect("sensitive description");
        assert_eq!(description, SENSITIVE_VALUE_PLACEHOLDER);
        assert_eq!(description.matches(SENSITIVE_VALUE_PLACEHOLDER).count(), 1);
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
    fn focus_proxy_summarizes_nested_command_palette_listbox_and_query() {
        let option = aria_node("palette#item1", "option", &[("aria-label", "打开文件")], "");
        let listbox = AriaNode {
            id: "palette#listbox".into(),
            role: "listbox",
            attrs: vec![
                ("aria-label".into(), "命令列表".into()),
                ("aria-activedescendant".into(), dom_id("palette#item1")),
            ],
            text: String::new(),
            children: vec![option],
        };
        let search = aria_node(
            "palette#search",
            "textbox",
            &[("aria-label", "命令面板搜索")],
            "git",
        );
        let dialog = AriaNode {
            id: "palette".into(),
            role: "dialog",
            attrs: vec![
                ("aria-label".into(), "命令面板".into()),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![search, listbox],
        };

        let proxy = focus_proxy_for_tree(&dialog).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("命令面板"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("对话框；当前选项：打开文件；当前值：git")
        );
    }

    #[test]
    fn focus_proxy_skips_sensitive_nested_textbox_value() {
        let search = aria_node(
            "palette#search",
            "textbox",
            &[
                ("aria-label", "命令面板搜索"),
                ("data-y901-sensitive", "true"),
            ],
            "绝密",
        );
        let dialog = AriaNode {
            id: "palette".into(),
            role: "dialog",
            attrs: vec![
                ("aria-label".into(), "命令面板".into()),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![search],
        };

        let proxy = focus_proxy_for_tree(&dialog).expect("focused proxy");
        assert_eq!(proxy.description.as_deref(), Some("对话框"));
        assert!(!proxy
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("绝密"));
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
    fn focus_proxy_summarizes_the_active_dock_separator_with_orientation_and_size() {
        let splitter = aria_node(
            "workspace-dock#split-left",
            "separator",
            &[
                ("aria-label", "左侧分隔条"),
                ("aria-orientation", "vertical"),
                ("aria-valuetext", "200"),
                ("aria-valuemin", "80"),
                ("aria-valuemax", "318"),
            ],
            "",
        );
        let focused = AriaNode {
            id: "workspace-dock".into(),
            role: "group",
            attrs: vec![
                ("aria-label".into(), "停靠区".into()),
                (
                    "aria-activedescendant".into(),
                    dom_id("workspace-dock#split-left"),
                ),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![splitter],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("停靠区"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("分组；当前分隔条：左侧分隔条；垂直；当前值：200")
        );
    }

    #[test]
    fn focus_proxy_reports_a_horizontal_splitter() {
        let splitter = aria_node(
            "workspace-dock#split-bottom",
            "separator",
            &[
                ("aria-label", "底部分隔条"),
                ("aria-orientation", "horizontal"),
                ("aria-valuetext", "120"),
            ],
            "",
        );
        let focused = AriaNode {
            id: "workspace-dock".into(),
            role: "group",
            attrs: vec![
                ("aria-label".into(), "停靠区".into()),
                (
                    "aria-activedescendant".into(),
                    dom_id("workspace-dock#split-bottom"),
                ),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![splitter],
        };

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(
            proxy.description.as_deref(),
            Some("分组；当前分隔条：底部分隔条；水平；当前值：120")
        );
    }

    #[test]
    fn focus_proxy_reports_a_focused_separator_orientation_and_ratio() {
        let focused = aria_node(
            "editor-split",
            "separator",
            &[
                ("aria-label", "编辑分栏"),
                ("aria-orientation", "vertical"),
                ("aria-valuetext", "0.28"),
                ("aria-valuemin", "0"),
                ("aria-valuemax", "1"),
                ("data-y901-focused", "true"),
            ],
            "",
        );

        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("编辑分栏"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("分隔条；垂直；当前值：0.28")
        );
    }

    #[test]
    fn focus_proxy_reports_checkbox_switch_and_radio_state_by_role() {
        let checkbox = aria_node(
            "sync-check",
            "checkbox",
            &[
                ("aria-label", "启用同步"),
                ("aria-checked", "true"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let checkbox_proxy = focus_proxy_for_tree(&checkbox).expect("checkbox proxy");
        assert_eq!(
            checkbox_proxy.description.as_deref(),
            Some("复选框；已勾选")
        );

        let switch = aria_node(
            "auto-save-switch",
            "switch",
            &[
                ("aria-label", "自动保存"),
                ("aria-checked", "true"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let switch_proxy = focus_proxy_for_tree(&switch).expect("switch proxy");
        assert_eq!(switch_proxy.description.as_deref(), Some("开关；已打开"));
    }

    #[test]
    fn focus_proxy_summarizes_the_selected_radio_of_a_group() {
        let radio = aria_node(
            "update-channel#opt2",
            "radio",
            &[
                ("aria-label", "每日构建"),
                ("aria-checked", "true"),
                ("aria-selected", "true"),
            ],
            "",
        );
        let group = AriaNode {
            id: "update-channel".into(),
            role: "radiogroup",
            attrs: vec![
                ("aria-label".into(), "更新通道".into()),
                (
                    "aria-activedescendant".into(),
                    dom_id("update-channel#opt2"),
                ),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![radio],
        };

        let proxy = focus_proxy_for_tree(&group).expect("radio group proxy");
        assert_eq!(proxy.label.as_deref(), Some("更新通道"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("单选按钮组；当前单选按钮：每日构建")
        );
    }

    #[test]
    fn focus_proxy_reports_the_expanded_state_of_an_active_accordion_header() {
        let header = aria_node(
            "settings#header1",
            "button",
            &[
                ("aria-label", "高级"),
                ("aria-expanded", "true"),
                ("data-y901-actions", "click toggle collapse"),
            ],
            "",
        );
        let accordion = AriaNode {
            id: "settings".into(),
            role: "group",
            attrs: vec![
                ("aria-label".into(), "设置分组".into()),
                ("aria-activedescendant".into(), dom_id("settings#header1")),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![header],
        };

        let proxy = focus_proxy_for_tree(&accordion).expect("accordion proxy");
        assert_eq!(proxy.label.as_deref(), Some("设置分组"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("分组；当前按钮：高级；已展开")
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
        assert_eq!(
            proxy.description.as_deref(),
            Some("组合框；已折叠；当前值：高")
        );
    }

    #[test]
    fn focus_proxy_announces_a_grid_and_its_active_cell() {
        let cell = aria_node(
            "due-calendar#day-2026-12-13",
            "cell",
            &[("aria-label", "2026-12-13")],
            "",
        );
        let grid = AriaNode {
            id: "due-calendar".into(),
            role: "grid",
            attrs: vec![
                ("aria-label".into(), "截止日期 2026年12月".into()),
                (
                    "aria-activedescendant".into(),
                    dom_id("due-calendar#day-2026-12-13"),
                ),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![cell],
        };

        let proxy = focus_proxy_for_tree(&grid).expect("grid proxy");
        assert_eq!(proxy.label.as_deref(), Some("截止日期 2026年12月"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("网格；当前单元格：2026-12-13")
        );
    }

    #[test]
    fn focus_proxy_announces_an_expanded_combobox() {
        let focused = aria_node(
            "priority",
            "combobox",
            &[
                ("aria-label", "优先级"),
                ("aria-expanded", "true"),
                ("data-y901-value", "高"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("优先级"));
        assert_eq!(
            proxy.description.as_deref(),
            Some("组合框；已展开；当前值：高")
        );
    }

    #[test]
    fn focus_proxy_announces_spinbutton_role_and_value() {
        let focused = aria_node(
            "count",
            "spinbutton",
            &[
                ("aria-label", "重试次数"),
                ("aria-valuetext", "3"),
                ("data-y901-focused", "true"),
            ],
            "",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("重试次数"));
        assert_eq!(proxy.description.as_deref(), Some("数值输入框；当前值：3"));
    }

    #[test]
    fn focus_proxy_announces_searchbox_role_and_value() {
        let focused = aria_node(
            "search",
            "searchbox",
            &[("aria-label", "查找"), ("data-y901-focused", "true")],
            "query",
        );
        let proxy = focus_proxy_for_tree(&focused).expect("focused proxy");
        assert_eq!(proxy.label.as_deref(), Some("查找"));
        assert_eq!(proxy.description.as_deref(), Some("搜索框；当前值：query"));
    }

    #[test]
    fn focus_proxy_reads_a_nested_spinbutton_value() {
        let count = aria_node(
            "dialog#count",
            "spinbutton",
            &[("aria-label", "数量"), ("aria-valuetext", "42")],
            "",
        );
        let dialog = AriaNode {
            id: "dialog".into(),
            role: "dialog",
            attrs: vec![
                ("aria-label".into(), "设置".into()),
                ("data-y901-focused".into(), "true".into()),
            ],
            text: String::new(),
            children: vec![count],
        };
        let proxy = focus_proxy_for_tree(&dialog).expect("focused proxy");
        assert_eq!(proxy.description.as_deref(), Some("对话框；当前值：42"));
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

    #[cfg(feature = "web-editable-mirror")]
    #[test]
    fn editable_mirror_accepts_enabled_single_or_multiline_textbox() {
        let base = [
            ("data-y901-focused", "true"),
            ("data-y901-actions", "click set_text"),
            ("aria-readonly", "false"),
        ];
        assert!(editable_mirror_node(&aria_node("email", "textbox", &base, "admin")).is_some());
        assert!(editable_mirror_node(&aria_node(
            "multiline",
            "textbox",
            &[
                ("data-y901-focused", "true"),
                ("data-y901-actions", "set_text"),
                ("aria-multiline", "true"),
            ],
            "a\nb",
        ))
        .is_some());
        assert!(
            editable_mirror_node(&aria_node("count", "spinbutton", &base, "42")).is_some(),
            "数值框同样需要可编辑镜像，不能因 spinbutton 语义退回旧隐藏代理"
        );
        assert!(
            editable_mirror_node(&aria_node("search", "searchbox", &base, "query")).is_some(),
            "搜索框也必须保留可编辑镜像，不能因 searchbox 语义退回旧隐藏代理"
        );

        for excluded in [
            aria_node(
                "secret",
                "textbox",
                &[
                    ("data-y901-focused", "true"),
                    ("data-y901-actions", "set_text"),
                    ("data-y901-sensitive", "true"),
                ],
                "hidden",
            ),
            aria_node(
                "disabled",
                "textbox",
                &[
                    ("data-y901-focused", "true"),
                    ("data-y901-actions", "set_text"),
                    ("aria-disabled", "true"),
                ],
                "x",
            ),
            aria_node(
                "readonly",
                "textbox",
                &[
                    ("data-y901-focused", "true"),
                    ("data-y901-actions", "set_text"),
                    ("aria-readonly", "true"),
                ],
                "x",
            ),
            aria_node(
                "no-set-text",
                "textbox",
                &[("data-y901-focused", "true"), ("aria-readonly", "false")],
                "x",
            ),
            aria_node(
                "button",
                "button",
                &[
                    ("data-y901-focused", "true"),
                    ("data-y901-actions", "set_text"),
                ],
                "x",
            ),
        ] {
            assert!(
                editable_mirror_node(&excluded).is_none(),
                "{} 不应进入可编辑镜像",
                excluded.id
            );
        }
    }
}
