//! # y901-a11y —— 语义树 → [AccessKit] 的映射层
//!
//! ## 这个 crate 解决什么
//!
//! Y901 的控件已经通过 [`y901_ui::Widget::semantics`] 暴露了 label / value /
//! role / actions / state。但**屏幕阅读器不认识"我们的语义树"**：Windows 要
//! UI Automation（UIA）、Linux 要 AT-SPI、浏览器要 DOM 的 ARIA 属性。
//!
//! 这一层把语义树翻译成 [AccessKit] 的 `TreeUpdate`。AccessKit 是**跨平台**的
//! 无障碍树表示，各后端再把它接到各自的系统 API（`accesskit_windows` /
//! `accesskit_unix`）—— 于是"角色/名称/状态/动作"的映射只写一遍。
//!
//! ## 边界（诚实声明）
//!
//! - 本 crate **只做映射**，不含任何平台适配（UIA / AT-SPI / DOM 由后端接）；
//! - 语义字段缺失时**不猜**：没有 label 就真的没有名称（屏幕阅读器会读"未命名按钮"），
//!   而不是拿 id 或类型名冒充 —— 那会让无障碍测试"看起来通过"却仍然不可用；
//! - `exposed_to_ai == false` 的节点**整棵子树跳过**（与外部工具网关同一规则）；
//! - 不做 live region 的播报调度、不做焦点移动策略，那些属于平台适配层。
//!
//! ## 用法
//!
//! ```no_run
//! # use y901_a11y::to_tree_update_with_map;
//! # fn demo(tree: &y901_ui::UiTree) {
//! let (update, node_ids) = to_tree_update_with_map(tree.snapshot());
//! // 把 update 交给 accesskit_windows / accesskit_unix 的适配器；
//! // node_ids 留着，收到系统动作时用它把 AccessKit id 反查回 Y901 节点 id：
//! // if let Some(id) = node_ids.y901_of(action_node) { tree.dispatch_to(id, ..); }
//! # let _ = (update, node_ids);
//! # }
//! ```
//!
//! [AccessKit]: https://github.com/AccessKit/accesskit

#![deny(missing_docs)]

pub mod aria;
pub mod platform;

/// 重新导出 `accesskit`：调用方（各后端）不必自己依赖它，
/// 也就不会出现"两个 accesskit 版本"的版本分裂。
pub use accesskit;

use std::collections::{HashMap, HashSet};

use accesskit::{
    Action, ActionData, ActionRequest, HasPopup, Node, NodeId, Role, SortDirection, TextPosition,
    TextSelection, Toggled, TreeInfo, TreeUpdate,
};
use aria::SENSITIVE_VALUE_PLACEHOLDER;
pub use aria::{aria_role, to_aria_tree, AriaNode};
pub use platform::{NodeIdMap, PlatformBridge};
use y901_ui::{LiveRegion, NodeInfo, PopupKind, Semantics, UiEvent, UiTree};

/// AccessKit 动作回派给 Y901 后的处理方式。
///
/// `Focus` / `Blur` 必须由 `UiTree::set_focus` 处理，才能完整走焦点守卫；
/// 其余动作转换成普通的 [`UiEvent::Action`]。
#[derive(Clone, Debug, PartialEq)]
pub enum A11yDispatch {
    /// 把框架焦点移动到目标节点。
    Focus,
    /// 清除目标节点持有的框架焦点。
    Blur,
    /// 作为普通控件动作投递给目标节点。
    Event(UiEvent),
}

/// 把 AccessKit 动作转换成 Y901 可执行的焦点变更或控件动作。
///
/// `SetValue` 必须同时看 [`ActionData`]：文本控件收到 `Value`，数值控件
/// 收到 `NumericValue`。没有数据或数据类型不匹配时返回 `None`，不猜测值。
pub fn route_action(action: Action, data: Option<&ActionData>) -> Option<A11yDispatch> {
    fn action_event(name: &str, args: y901_ui::json::Json) -> Option<A11yDispatch> {
        Some(A11yDispatch::Event(UiEvent::Action {
            name: name.to_string(),
            args,
        }))
    }

    match action {
        Action::Click => action_event("click", y901_ui::json::Json::obj()),
        Action::Focus => Some(A11yDispatch::Focus),
        Action::Blur => Some(A11yDispatch::Blur),
        Action::Collapse => action_event("collapse", y901_ui::json::Json::obj()),
        Action::Expand => action_event("expand", y901_ui::json::Json::obj()),
        Action::ScrollUp => action_event("scroll_up", y901_ui::json::Json::obj()),
        Action::ScrollDown => action_event("scroll_down", y901_ui::json::Json::obj()),
        Action::Increment => action_event("step", y901_ui::json::Json::obj().set("delta", 1.0)),
        Action::Decrement => action_event("step", y901_ui::json::Json::obj().set("delta", -1.0)),
        Action::SetValue => match data {
            Some(ActionData::Value(value)) => action_event(
                "set_text",
                y901_ui::json::Json::obj().set("text", value.to_string()),
            ),
            Some(ActionData::NumericValue(value)) if value.is_finite() => {
                action_event("set_value", y901_ui::json::Json::obj().set("value", *value))
            }
            _ => None,
        },
        _ => None,
    }
}

/// 一次 AccessKit 动作回派的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yActionOutcome {
    /// 动作已在当前 `UiTree` 上执行。
    Applied,
    /// 目标节点仍存在，但没有处理该动作。
    Ignored,
    /// 最近一次映射仍有记录，但节点已从当前树中删除。
    NodeGone,
    /// AccessKit 动作没有对应的 Y901 动作。
    Unsupported,
}

/// 在主线程把一个 AccessKit 动作回派给当前 `UiTree`。
///
/// `map` 必须是**最近一次推送给该 UIA 根**的映射。函数先反查 Y901 id，
/// 再用 [`UiTree::a11y_focus_target`] 确认节点仍在主树、打开浮层或虚拟子节点
/// 中，避免异步动作落到已删除节点或相邻节点上。
///
/// Focus / Blur 走 [`UiTree::set_focus`]；其余动作经 [`route_action`] 转换后走
/// [`UiTree::dispatch_to`]。平台动作队列可以来自工作线程，但本函数只能在拥有
/// `UiTree` 的主线程调用。
pub fn dispatch_action_request(
    tree: &mut UiTree,
    map: &NodeIdMap,
    request: &ActionRequest,
) -> A11yActionOutcome {
    // 文本控件的 `SetTextSelection` 可以指向真实控件节点，也可以指向它
    // 合成的 `TextRun` 子节点；两者都必须反查到同一个 Y901 控件。
    let (y901_id, target_is_text_run) = match map.y901_of(request.target_node) {
        Some(id) => (id, false),
        None => match map.text_run_record(request.target_node) {
            Some(record) => (record.owner.as_str(), true),
            None => return A11yActionOutcome::NodeGone,
        },
    };
    let Some(focus_target) = tree.a11y_focus_target(y901_id) else {
        return A11yActionOutcome::NodeGone;
    };
    if target_is_text_run && request.action != Action::SetTextSelection {
        // 合成 TextRun 只承载文本语义；其他动作必须发给真实控件，
        // 不能把 Click/Focus 等误派发到拥有者身上。
        return A11yActionOutcome::Unsupported;
    }

    if request.action == Action::SetTextSelection {
        // 位置必须指向同一控件的 TextRun；字符索引不能直接当字节偏移用。
        let Some(ActionData::SetTextSelection(selection)) = request.data.as_ref() else {
            return A11yActionOutcome::Unsupported;
        };
        let Some(anchor_run) = map.text_run_record(selection.anchor.node) else {
            return A11yActionOutcome::Unsupported;
        };
        let Some(focus_run) = map.text_run_record(selection.focus.node) else {
            return A11yActionOutcome::Unsupported;
        };
        if anchor_run.owner != y901_id || focus_run.owner != y901_id {
            return A11yActionOutcome::Unsupported;
        }
        let event = UiEvent::SetTextSelection {
            anchor: character_index_to_byte(
                &anchor_run.character_lengths,
                selection.anchor.character_index,
            ),
            focus: character_index_to_byte(
                &focus_run.character_lengths,
                selection.focus.character_index,
            ),
        };
        return if tree.dispatch_to(y901_id, &event).is_handled() {
            A11yActionOutcome::Applied
        } else {
            A11yActionOutcome::Ignored
        };
    }

    // 虚拟节点（表格行/菜单项/下拉选项…）必须保留 `click`：它们的父容器
    // 会把 click 翻译成带 index 的 `select` / `select_row` / `open`。只有
    // 真实控件才用本帧记录的默认激活动作替代 AccessKit 的泛化 Click。
    if tree
        .node_semantics(&focus_target)
        .is_some_and(|semantics| semantics.disabled)
    {
        return A11yActionOutcome::Ignored;
    }
    let dispatch =
        if request.action == Action::Click && focus_target == y901_id && !target_is_text_run {
            map.primary_action_of(y901_id)
                .map(|name| {
                    A11yDispatch::Event(UiEvent::Action {
                        name: name.to_string(),
                        args: y901_ui::json::Json::obj(),
                    })
                })
                .or_else(|| route_action(request.action, request.data.as_ref()))
        } else {
            route_action(request.action, request.data.as_ref())
        };

    match dispatch {
        Some(A11yDispatch::Focus) => match tree.set_focus(Some(focus_target)) {
            Ok(()) => A11yActionOutcome::Applied,
            Err(y901_ui::FocusError::NotFound) => A11yActionOutcome::NodeGone,
            Err(_) => A11yActionOutcome::Ignored,
        },
        Some(A11yDispatch::Blur) => {
            if tree.focus() == Some(focus_target.as_str()) {
                match tree.set_focus(None) {
                    Ok(()) => A11yActionOutcome::Applied,
                    Err(y901_ui::FocusError::NotFound) => A11yActionOutcome::NodeGone,
                    Err(_) => A11yActionOutcome::Ignored,
                }
            } else {
                A11yActionOutcome::Applied
            }
        }
        Some(A11yDispatch::Event(event)) => {
            if tree.dispatch_to(y901_id, &event).is_handled() {
                A11yActionOutcome::Applied
            } else {
                A11yActionOutcome::Ignored
            }
        }
        None => A11yActionOutcome::Unsupported,
    }
}

/// 从整窗快照中拆出**直接挂在根下的**原生弹层子树。
///
/// `UiTree::snapshot()` 按绘制顺序把打开浮层追加到 `root.children` 末尾。
/// 原生弹层需要各自成为独立 UIA 根，因此这里按 id 把这些直接子节点取走；
/// 返回的主树保留所有未列出的节点，包括窗口内 Overlay 浮层。
///
/// 只匹配根的直接子节点，不会误删业务树里同名的深层节点。返回的弹层顺序
/// 与快照一致；找不到的 id 会被忽略。
pub fn split_root_popup_subtrees(
    mut root: NodeInfo,
    native_popup_ids: &[String],
) -> (NodeInfo, Vec<NodeInfo>) {
    use std::collections::HashSet;

    if native_popup_ids.is_empty() {
        return (root, Vec::new());
    }
    let ids: HashSet<&str> = native_popup_ids.iter().map(String::as_str).collect();
    let mut popups = Vec::new();
    root.children.retain(|child| {
        if ids.contains(child.id.as_str()) {
            popups.push(child.clone());
            false
        } else {
            true
        }
    });
    (root, popups)
}

/// 把一棵原生弹层子树从父窗口坐标重定位到弹层表面坐标。
///
/// `origin` 是弹层表面在父窗口客户区中的矩形。函数只平移每个节点的 `rect`，
/// 不改 id、语义、焦点或子节点顺序。调用方随后应把同一棵子树交给
/// [`to_tree_update_with_map`]；平台适配器会再按自己的窗口客户区屏幕原点补偿，
/// 因此喂给 AccessKit 的 bounds 必须是 surface-local，不能再带父窗口偏移。
///
/// 该函数是事务式的：先复制整棵子树并验证所有结果坐标都是有限值，成功后才
/// 写回。`origin` 的宽高必须为正且有限；任一节点坐标非有限或平移溢出时返回
/// `false`，原树保持不变，调用方应放弃本次无障碍更新（fail closed）。
pub fn rebase_subtree_to_surface(root: &mut NodeInfo, origin: y901_ui::Rect) -> bool {
    let valid_origin = origin.x.is_finite()
        && origin.y.is_finite()
        && origin.w.is_finite()
        && origin.h.is_finite()
        && origin.w > 0.0
        && origin.h > 0.0;
    if !valid_origin {
        return false;
    }

    let mut staged = root.clone();
    if !rebase_subtree_in_place(&mut staged, origin.x as f64, origin.y as f64, 1.0, 1.0) {
        return false;
    }
    *root = staged;
    true
}

/// 把原生弹层子树重基准并缩放到目标表面的物理像素空间。
///
/// 主窗口快照里的弹层矩形使用主表面 DPI 下的物理像素，而原生弹层可能位于
/// 不同输出，拥有独立整数或分数缩放。`origin` 是弹层在主窗口客户区中的
/// 矩形，`surface_width`/`surface_height` 是目标表面实际分配的物理像素尺寸；
/// 子节点相对 `origin` 平移后按该比例缩放，根节点固定为
/// `(0, 0, surface_width, surface_height)`。这样渲染与无障碍边界使用同一
/// 表面物理坐标系，输入仍由平台按主窗口坐标系投回。
///
/// 该函数同样是事务式的：任一节点非有限、溢出或目标尺寸非法时不修改原树。
pub fn rebase_subtree_to_surface_with_size(
    root: &mut NodeInfo,
    origin: y901_ui::Rect,
    surface_width: f32,
    surface_height: f32,
) -> bool {
    let valid_origin = origin.x.is_finite()
        && origin.y.is_finite()
        && origin.w.is_finite()
        && origin.h.is_finite()
        && origin.w > 0.0
        && origin.h > 0.0;
    let valid_surface = surface_width.is_finite()
        && surface_height.is_finite()
        && surface_width > 0.0
        && surface_height > 0.0;
    if !valid_origin || !valid_surface {
        return false;
    }

    let scale_x = surface_width as f64 / origin.w as f64;
    let scale_y = surface_height as f64 / origin.h as f64;
    if !scale_x.is_finite() || !scale_y.is_finite() || scale_x <= 0.0 || scale_y <= 0.0 {
        return false;
    }

    let mut staged = root.clone();
    if !rebase_subtree_in_place(
        &mut staged,
        origin.x as f64,
        origin.y as f64,
        scale_x,
        scale_y,
    ) {
        return false;
    }
    staged.rect = y901_ui::Rect::new(0.0, 0.0, surface_width, surface_height);
    *root = staged;
    true
}

fn finite_f32(value: f64) -> Option<f32> {
    if !value.is_finite() || value < f32::MIN as f64 || value > f32::MAX as f64 {
        None
    } else {
        Some(value as f32)
    }
}

fn rebase_subtree_in_place(
    node: &mut NodeInfo,
    origin_x: f64,
    origin_y: f64,
    scale_x: f64,
    scale_y: f64,
) -> bool {
    if !node.rect.x.is_finite()
        || !node.rect.y.is_finite()
        || !node.rect.w.is_finite()
        || !node.rect.h.is_finite()
    {
        return false;
    }
    let Some(x) = finite_f32((node.rect.x as f64 - origin_x) * scale_x) else {
        return false;
    };
    let Some(y) = finite_f32((node.rect.y as f64 - origin_y) * scale_y) else {
        return false;
    };
    let Some(w) = finite_f32(node.rect.w as f64 * scale_x) else {
        return false;
    };
    let Some(h) = finite_f32(node.rect.h as f64 * scale_y) else {
        return false;
    };
    node.rect = y901_ui::Rect::new(x, y, w, h);
    node.children
        .iter_mut()
        .all(|child| rebase_subtree_in_place(child, origin_x, origin_y, scale_x, scale_y))
}

/// 给一棵没有名称的 UIA 根补上固定回退名称。
///
/// 只在根已有非空 label 时保持原样。调用方应传入稳定、可读且**不拼接用户输入**
/// 的固定文字。返回是否写入。
pub fn ensure_update_root_label(update: &mut TreeUpdate, fallback: &str) -> bool {
    if fallback.is_empty() {
        return false;
    }
    let Some(root_id) = update.tree.as_ref().map(|tree| tree.root) else {
        return false;
    };
    let Some((_, root)) = update.nodes.iter_mut().find(|(id, _)| *id == root_id) else {
        return false;
    };
    if root.label().is_some_and(|label| !label.is_empty()) {
        return false;
    }
    root.set_label(fallback.to_string());
    true
}

/// 把 Y901 的角色名翻译成 AccessKit 的角色。
///
/// 规则：
/// - 已知角色精确映射；
/// - `panel` / `scroll_view` / `split_view` 这类**纯布局容器**映射成 [`Role::GenericContainer`]
///   （不是 `Group`：Group 在部分读屏器里会被读成"分组 x"，而它们只是排版需要）；
/// - 未知名一律 [`Role::Unknown`]：**不猜**，让平台层按未知处理。
pub fn map_role(role: y901_ui::Role) -> Role {
    match role.as_str() {
        "window" => Role::Window,
        "dialog" => Role::Dialog,
        "panel" => Role::GenericContainer,
        "scroll_view" => Role::ScrollView,
        "split_view" => Role::GenericContainer,
        "text" => Role::Label,
        "button" => Role::Button,
        "text_input" => Role::TextInput,
        "search_input" => Role::SearchInput,
        "number_input" => Role::SpinButton,
        "list" => Role::List,
        "list_item" => Role::ListItem,
        "listbox" => Role::ListBox,
        "option" => Role::ListBoxOption,
        "scrollbar" => Role::ScrollBar,
        "menu" => Role::Menu,
        "menu_bar" => Role::MenuBar,
        "splitter" => Role::Splitter,
        "menu_item" => Role::MenuItem,
        "table" => Role::Table,
        "grid" => Role::Grid,
        "row" => Role::Row,
        "cell" => Role::Cell,
        "grid_cell" => Role::GridCell,
        "column_header" => Role::ColumnHeader,
        "tree" => Role::Tree,
        "tree_item" => Role::TreeItem,
        "tab" => Role::Tab,
        "tab_list" => Role::TabList,
        "tooltip" => Role::Tooltip,
        "tab_panel" => Role::TabPanel,
        "checkbox" => Role::CheckBox,
        "switch" => Role::Switch,
        "radio" => Role::RadioButton,
        "radio_group" => Role::RadioGroup,
        "slider" => Role::Slider,
        "progress" => Role::ProgressIndicator,
        "combobox" => Role::ComboBox,
        "image" => Role::Image,
        "alert" => Role::Alert,
        "form_field" => Role::Group,
        "group" => Role::Group,
        "status" => Role::Status,
        // 语义色槽位（`Role` 被复用为主题键）不应出现在语义树里；落到 Unknown。
        _ => Role::Unknown,
    }
}

/// 结合语义细化 AccessKit 角色。
///
/// 公开的 [`y901_ui::Role`] 保持稳定（主题、查询、三端按键闸门都依赖它），
/// 但文本编辑角色在 AccessKit 里还要按语义细分：
/// - 普通单行 → [`Role::TextInput`]；
/// - 搜索框 → [`Role::SearchInput`]；
/// - 多行（`TextArea`）→ [`Role::MultilineTextInput`]；
/// - 敏感内容（密码框）→ [`Role::PasswordInput`]。
///
/// 敏感优先：密码多行框首先必须让读屏器/自动化知道"这是受保护字段"，
/// 不能为了多行提示而退化成普通多行文本框。
fn accesskit_role(role: y901_ui::Role, sem: &Semantics) -> Role {
    if role == y901_ui::Role::TEXT_INPUT || role == y901_ui::Role::SEARCH_INPUT {
        if sem.sensitive {
            return Role::PasswordInput;
        }
        if role == y901_ui::Role::TEXT_INPUT && aria::semantics_multiline(sem) {
            return Role::MultilineTextInput;
        }
    }
    map_role(role)
}

/// 把 [`Semantics`] 里的动作名翻译成 AccessKit 动作。
///
/// 只映射**有明确对应**的那几个：无参 `click` / `toggle` / `select*` / `dismiss` /
/// `expand` / `collapse`，`set_text` / `set_value`，以及 `scroll*` / `step` /
/// `focus`。AccessKit 的 `Click` 不携带参数，因此带参数的 `select(index)` /
/// `toggle(index)` 不导出 Click（回派只能得到一个必然被忽略的空参动作）。
/// 其余（业务自定义动作）不映射，但保留在 `props["actions"]` 里，平台层可以
/// 据此扩展。
fn map_actions(sem: &Semantics, node: &mut Node) {
    if sem.disabled {
        return;
    }
    for spec in &sem.actions {
        let action = match spec.name.as_str() {
            "click" | "toggle" | "dismiss" | "close" | "select" | "select_row" | "select_item"
            | "select_cell" | "sort_column" | "open"
                if spec.input == y901_ui::InputKind::None =>
            {
                Some(Action::Click)
            }
            "focus" => Some(Action::Focus),
            // `route_action` 只会发出 `set_text` / `set_value`；旧映射里的 `"set"`
            // 从未能被回派，不应向读屏器宣称。
            "set_text" | "set_value" => Some(Action::SetValue),
            "scroll_up" | "scroll_up_by_page" => Some(Action::ScrollUp),
            "scroll_down" | "scroll_down_by_page" => Some(Action::ScrollDown),
            // 数值控件的 `step(delta)` 同时对应 UIA/AT-SPI 的一步增减。
            // 声明了 step 却不导出 Increment/Decrement，读屏器就只剩
            // "直接设值"一条路，无法用标准增减按钮/手势操作。
            "step" => {
                node.add_action(Action::Increment);
                node.add_action(Action::Decrement);
                None
            }
            "expand" => Some(Action::Expand),
            "collapse" => Some(Action::Collapse),
            _ => None,
        };
        if let Some(a) = action {
            node.add_action(a);
        }
    }
}

/// 把语义状态写进 AccessKit 节点。
fn apply_state(sem: &Semantics, node: &mut Node) {
    if sem.disabled {
        node.set_disabled();
    }
    if let Some(checked) = sem.checked {
        node.set_toggled(Toggled::from(checked));
    }
    if let Some(expanded) = sem.expanded {
        node.set_expanded(expanded);
    }
    if let Some(kind) = sem.has_popup {
        node.set_has_popup(match kind {
            PopupKind::Menu => HasPopup::Menu,
            PopupKind::Listbox => HasPopup::Listbox,
            PopupKind::Tree => HasPopup::Tree,
            PopupKind::Grid => HasPopup::Grid,
            PopupKind::Dialog => HasPopup::Dialog,
        });
    }
    if let Some(selected) = sem.selected {
        node.set_selected(selected);
    }
    // `Semantics::level` 约定 1 为第一级（与 ARIA `aria-level` 一致），
    // 而 AccessKit 的 `level` 是 0-based，因此这里必须减一后再写入。
    if let Some(level) = sem.level.and_then(|level| level.checked_sub(1)) {
        node.set_level(level as usize);
    }
    if let Some((min, max)) = sem.value_range {
        node.set_min_numeric_value(min);
        node.set_max_numeric_value(max);
    }
    if let Some(step) = sem.value_step {
        node.set_numeric_value_step(step);
    }
    if let Some(axis) = sem.orientation {
        node.set_orientation(match axis {
            y901_ui::Axis::Horizontal => accesskit::Orientation::Horizontal,
            y901_ui::Axis::Vertical => accesskit::Orientation::Vertical,
        });
    }
    if let Some(direction) = aria::normalized_sort_direction(sem) {
        match direction {
            "ascending" => node.set_sort_direction(SortDirection::Ascending),
            "descending" => node.set_sort_direction(SortDirection::Descending),
            // `aria-sort="none"` 的等价物是"没有排序方向"；AccessKit 的 Other
            // 表示升/降序之外的某种排序，不等于未排序。
            _ => {}
        }
    }
    if sem.modal == Some(true) {
        node.set_modal();
    }
    if sem.required == Some(true) {
        node.set_required();
    }
    if sem.invalid == Some(true) {
        node.set_invalid(accesskit::Invalid::True);
    }
    // 值：有 value 才设；但可编辑文本控件即使为空也必须导出空串。
    //
    // AccessKit 的 Windows UIA 适配器只在 node.value() 为 Some 时暴露
    // ValuePattern。空 TextInput 若完全不设 value，UIA 会认为它不支持
    // ValuePattern，读屏器既读不到"当前为空"，自动化也无法在清空后继续读值。
    // 静态文本（Label）仍保持"空值 = 没有值"，避免读屏器念出无意义的"空"。
    //
    // `sensitive` 是**所有无障碍出口共用的最后一道脱敏**：控件自己可能已经
    // 打码，但自定义控件未必。AccessKit 是 Windows/Linux 的默认通道，若这里
    // 直接写原文，UIA / AT-SPI 仍会把密码/令牌读出去。范围值只保留 min/max/step
    // （结构与可操作性需要），当前值一律不给数字，改给固定占位文本。
    let text_value_role = matches!(
        node.role(),
        Role::TextInput
            | Role::SearchInput
            | Role::MultilineTextInput
            | Role::PasswordInput
            | Role::SpinButton
            | Role::ComboBox
            | Role::EditableComboBox
    );
    if !sem.value.is_empty() || text_value_role {
        if sem.sensitive {
            // 空密码框导出空串而不是占位符；占位符表示"有值但已脱敏"。
            if sem.value.is_empty() {
                node.set_value(String::new());
            } else {
                node.set_value(SENSITIVE_VALUE_PLACEHOLDER.to_string());
            }
        } else {
            if !sem.value.is_empty() {
                // 只有声明了范围的角色才导出 numeric_value。AccessKit 的
                // Windows 适配器一见 numeric_value 就暴露 RangeValuePattern，
                // 而缺失 min/max 时它会退化为 0/0；无 `.range()` 的 NumberInput
                // 因此会变成"value=42, min=0, max=0"。这种无界数值控件保留
                // 文本 ValuePattern，不伪造范围。
                if sem.value_range.is_some() {
                    if let Ok(numeric) = sem.value.trim().parse::<f64>() {
                        node.set_numeric_value(numeric);
                    }
                }
            }
            node.set_value(sem.value.clone());
        }
    }
    match sem.live {
        LiveRegion::Off => {}
        LiveRegion::Polite => node.set_live(accesskit::Live::Polite),
        LiveRegion::Assertive => node.set_live(accesskit::Live::Assertive),
    }
}

/// Y901 节点 id → AccessKit `NodeId` 的**稳定**映射。
///
/// # 为什么不能用前序遍历序号
///
/// 旧实现是 `NodeId(next_id)`，`next_id` 按遍历顺序自增。于是**列表删掉一行**，
/// 它后面所有控件的 `NodeId` 全部前移一位；读屏器的动作在**下一帧**才到达
///（AccessKit/UIA 是异步的），反查就落到了邻居身上 —— 用户点"删除"，删掉的是
/// 下一行。审计 #6 记的就是这条。
///
/// # 现在的规则
///
/// `NodeId = FNV-1a 64(Y901 节点 id)`；同一棵树里若两个不同 id 撞到同一个哈希，
/// 就**线性探测**往后找一个没被占用的值。这样：
/// - 同一个控件**跨帧 id 不变**（UIA 的自动化节点缓存、读屏器的焦点记忆都依赖它）；
/// - 碰撞只影响"谁多占一个值"，不影响正确性，且**结果确定**（同一棵树每次分配一致）；
/// - 已删除节点的旧 id 不会命中任何现有节点，调用方据此**显式丢弃**动作。
#[inline]
fn fnv1a64(text: &str) -> u64 {
    // FNV-1a：参数取标准值，便于跨语言复现（Python/JS 侧算同一个值）。
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 分配器：记录"这个哈希值已经被谁占了"，碰撞时线性探测。
#[derive(Default)]
struct IdAllocator {
    /// `NodeId` → 占用它的 Y901 id（用于区分"同一个 id 重复出现"与"真碰撞"）。
    taken: HashMap<accesskit::NodeId, String>,
}

impl IdAllocator {
    /// 给 `y901_id` 分配一个**稳定**的 `NodeId`。
    fn allocate(&mut self, y901_id: &str) -> NodeId {
        let mut value = fnv1a64(y901_id);
        loop {
            let candidate = NodeId(value);
            match self.taken.get(&candidate) {
                // 同一个 Y901 id 再次出现（同一棵树里理论上不会，防御性处理）：
                // 复用同一个 `NodeId`，不另占一个值。
                Some(owner) if owner == y901_id => return candidate,
                // 真碰撞：线性探测下一个值。
                Some(_) => value = value.wrapping_add(1),
                None => {
                    self.taken.insert(candidate, y901_id.to_string());
                    return candidate;
                }
            }
        }
    }
}

/// 一个文本控件对应的合成 `TextRun` 计划。
#[derive(Clone, Debug)]
struct TextRunPlan {
    run_id: NodeId,
    /// 每个可选字符的 UTF-8 字节长度；总和必须等于 `Semantics::value` 的字节数。
    character_lengths: Vec<u8>,
}

/// 为文本值生成 AccessKit `character_lengths`。
///
/// 优先按字素簇分组（读屏器的光标/选区以字素为单位移动）；只有病态地超过
/// 255 字节的单个簇才退回逐 `char` 拆分 —— AccessKit 的每项长度是 `u8`，
/// 但必须与 `value` 的字节总数严格对齐。
fn text_run_character_lengths(text: &str) -> Vec<u8> {
    let boundaries = y901_ui::cluster_boundaries(text);
    let mut lengths = Vec::with_capacity(boundaries.len().saturating_sub(1));
    for pair in boundaries.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let cluster_len = end.saturating_sub(start);
        if cluster_len <= u8::MAX as usize {
            lengths.push(cluster_len as u8);
        } else {
            for ch in text[start..end].chars() {
                lengths.push(ch.len_utf8() as u8);
            }
        }
    }
    lengths
}

/// UTF-8 字节偏移 → `character_lengths` 下标（向下吸附）。
///
/// 越界收敛到文本末尾；落在字符内部时返回该字符的起始下标，绝不产生
/// 会把 UTF-8 切坏的中间值。
fn byte_to_character_index(lengths: &[u8], byte: usize) -> usize {
    let mut remaining = byte;
    for (index, &len) in lengths.iter().enumerate() {
        let len = len as usize;
        if remaining < len {
            return index;
        }
        remaining -= len;
    }
    lengths.len()
}

/// `character_lengths` 下标 → UTF-8 字节偏移。
///
/// 下标越界收敛到文本末尾；这是平台动作回派时唯一的索引换算入口。
fn character_index_to_byte(lengths: &[u8], index: usize) -> usize {
    lengths
        .iter()
        .take(index.min(lengths.len()))
        .map(|&len| len as usize)
        .sum()
}

/// 预分配：给每个**已暴露**节点分配稳定的 `NodeId`（前序遍历，顺序确定）。
///
/// 跳过规则与 [`convert`] 一致（`exposed_to_ai == false` 整棵子树跳过）。
fn collect_ids(
    info: &NodeInfo,
    alloc: &mut IdAllocator,
    out: &mut HashMap<String, NodeId>,
    primary_actions: &mut HashMap<String, String>,
    text_runs: &mut HashMap<String, TextRunPlan>,
) {
    if !info.semantics.exposed_to_ai {
        return;
    }
    let id = alloc.allocate(&info.id);
    out.insert(info.id.clone(), id);
    if let Some(action) = primary_action_for(&info.semantics) {
        primary_actions.insert(info.id.clone(), action.to_string());
    }
    if info.semantics.text_selection.is_some() && !info.semantics.sensitive {
        // `\0` 不是合法 Y901 id 字符，避免与业务节点 id 发生可预测的碰撞。
        let run_key = format!("{}\u{0}text-run", info.id);
        let run_id = alloc.allocate(&run_key);
        let character_lengths = text_run_character_lengths(&info.semantics.value);
        text_runs.insert(
            info.id.clone(),
            TextRunPlan {
                run_id,
                character_lengths,
            },
        );
    }
    for child in &info.children {
        collect_ids(child, alloc, out, primary_actions, text_runs);
    }
}

/// 默认激活（AccessKit `Click`）应回派成哪个 Y901 动作。
///
/// 只选**无参数**动作：AccessKit 的 Click 不携带数据，带 index 的
/// `select` / `select_row` 必须留给虚拟子节点由父容器翻译。
fn primary_action_for(sem: &Semantics) -> Option<&'static str> {
    if sem.disabled {
        return None;
    }
    const CANDIDATES: &[&str] = &[
        "click", "toggle", "dismiss", "close", "open", "action", "retry", "select",
    ];
    CANDIDATES.iter().copied().find(|candidate| {
        sem.actions
            .iter()
            .any(|spec| spec.name == *candidate && spec.input == y901_ui::InputKind::None)
    })
}

/// 递归把一个节点（含子树）转成 AccessKit 的 `(NodeId, Node)` 列表。
///
/// 返回：本节点的 id 与"已展开的扁平列表"。
/// 跳过规则：`exposed_to_ai == false` 的节点**连同整棵子树**都不进无障碍树
/// （与外部工具网关一致；隐藏的对话框不该被读屏器念出来）。
fn convert(
    info: &NodeInfo,
    parent: Option<NodeId>,
    ids: &HashMap<String, NodeId>,
    text_runs: &HashMap<String, TextRunPlan>,
    out: &mut Vec<(NodeId, Node)>,
) -> Option<NodeId> {
    if !info.semantics.exposed_to_ai {
        return None;
    }
    // id 已在**预分配**阶段算好（见 `collect_ids`）：这一步只查表，不再分配。
    //
    // 为什么必须预分配：`active_descendant` 可能指向**后面才会遍历到**的节点
    // （表格容器 → 它自己的单元格）。一遍遍历时那个 id 还没进表，
    // 只能被当成"悬空"丢弃 —— 实测就是这么失败的。
    let self_id = *ids
        .get(&info.id)
        .expect("预分配阶段应为每个已暴露节点分配 id");

    let sem = &info.semantics;
    let mut node = Node::new(accesskit_role(info.role, sem));
    if !sem.label.is_empty() {
        node.set_label(sem.label.clone());
    }
    if !sem.description.is_empty() {
        if sem.sensitive {
            node.set_description(SENSITIVE_VALUE_PLACEHOLDER.to_string());
        } else {
            node.set_description(sem.description.clone());
        }
    }
    apply_state(sem, &mut node);
    map_actions(sem, &mut node);

    // **活动后代**：ARIA `aria-activedescendant` 的等价物。
    //
    // 只在"容器持焦点、键盘移动的是内部项"时才需要（虚拟化表格/列表）。
    // 目标是节点 id，必须在同一棵 `TreeUpdate` 里存在 —— 这里按 `NodeIdMap` 反查，
    // 查不到就**丢弃并告警**（宁可少一个属性，也不要让平台层拿到悬空 id）。
    if let Some(target) = sem.active_descendant.as_deref() {
        if let Some(id) = ids.get(target) {
            node.set_active_descendant(*id);
        } else {
            eprintln!("[y901] 忽略悬空的 active_descendant={target}（不在本次树里）");
        }
    }
    let mut controlled = Vec::new();
    let mut seen_controls = HashSet::new();
    for target in &sem.controls {
        let Some(id) = ids.get(target).copied() else {
            continue;
        };
        if seen_controls.insert(id) {
            controlled.push(id);
        }
    }
    if !controlled.is_empty() {
        node.set_controls(controlled);
    }

    let labelled_by = resolve_relation_ids(&sem.labelled_by, ids);
    if !labelled_by.is_empty() {
        node.set_labelled_by(labelled_by);
    }
    // `labelled_by` is stable metadata ("Password", "Token") and stays useful
    // for screen readers even on sensitive fields. `described_by` can point at
    // hint/error nodes that mirror user input, so it follows the same masking
    // rule as `description` and is dropped for sensitive nodes.
    if !sem.sensitive {
        let described_by = resolve_relation_ids(&sem.described_by, ids);
        if !described_by.is_empty() {
            node.set_described_by(described_by);
        }
    }

    // 几何：AccessKit 的 bounds 用 f64，坐标系与平台约定一致（逻辑像素）。
    let r = info.rect;
    if r.w > 0.0 && r.h > 0.0 {
        node.set_bounds(accesskit::Rect {
            x0: r.x as f64,
            y0: r.y as f64,
            x1: (r.x + r.w) as f64,
            y1: (r.y + r.h) as f64,
        });
    }

    // 子节点：先递归收集（`out` 的写入顺序不影响 TreeUpdate 的正确性）。
    let mut child_ids = Vec::new();
    for child in &info.children {
        if let Some(child_id) = convert(child, Some(self_id), ids, text_runs, out) {
            child_ids.push(child_id);
        }
    }

    // 文本选区：AccessKit 的 `TextSelection` 必须指向 `Role::TextRun` 子节点，
    // 而不是文本控件本身。合成的 run 不进入 Y901 语义树/外部工具网关，
    // 只存在于这一帧的 AccessKit 输出里。
    if let Some(plan) = text_runs.get(&info.id) {
        let mut run = Node::new(Role::TextRun);
        run.set_value(sem.value.clone());
        run.set_character_lengths(plan.character_lengths.clone());
        if r.w > 0.0 && r.h > 0.0 {
            run.set_bounds(accesskit::Rect {
                x0: r.x as f64,
                y0: r.y as f64,
                x1: (r.x + r.w) as f64,
                y1: (r.y + r.h) as f64,
            });
        }
        if let Some(selection) = sem.text_selection {
            let anchor = byte_to_character_index(&plan.character_lengths, selection.anchor);
            let focus = byte_to_character_index(&plan.character_lengths, selection.focus);
            node.set_text_selection(TextSelection {
                anchor: TextPosition {
                    node: plan.run_id,
                    character_index: anchor,
                },
                focus: TextPosition {
                    node: plan.run_id,
                    character_index: focus,
                },
            });
            // UIA/AT-SPI 只有在节点声明支持时才会暴露可写文本动作。
            node.add_action(Action::SetTextSelection);
        }
        child_ids.push(plan.run_id);
        out.push((plan.run_id, run));
    }

    if !child_ids.is_empty() {
        node.set_children(child_ids);
    }
    let _ = parent;
    out.push((self_id, node));
    Some(self_id)
}

/// Resolve semantic relation ids to pre-allocated AccessKit ids.
///
/// Dangling references are dropped (a platform adapter must never receive an
/// id that is not part of the same `TreeUpdate`), and duplicates are removed
/// while preserving the declaration order.
fn resolve_relation_ids(raw: &[String], ids: &HashMap<String, NodeId>) -> Vec<NodeId> {
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();
    for target in raw {
        let Some(id) = ids.get(target).copied() else {
            continue;
        };
        if seen.insert(id) {
            resolved.push(id);
        }
    }
    resolved
}

/// 把整棵树（[`y901_ui::UiTree::snapshot`]）转成一次完整的 AccessKit `TreeUpdate`。
///
/// 语义：
/// - 根节点必须 `exposed_to_ai`，否则返回只含空树的 update（无障碍树为空，
///   平台层应视为"应用未提供无障碍信息"）；
/// - `focus` 取第一个 `focused == true` 的已暴露节点，没有就用根；
/// - `tree` 只在首次推送时给（本函数总是给，平台层可自行去重）。
pub fn to_tree_update(root: NodeInfo) -> TreeUpdate {
    // 兼容入口：大多数调用方（含文档示例与既有测试）只关心 `TreeUpdate`。
    // 需要把系统动作映射回 Y901 节点时用 [`to_tree_update_with_map`]。
    to_tree_update_with_map(root).0
}

/// 同上，但**同时返回 AccessKit id ↔ Y901 节点 id 的映射**。
///
/// 为什么后端必须用这一个：`NodeId` 现在是**由 Y901 节点 id 派生的稳定哈希**
/// （FNV-1a 哈希，见下方 `IdAllocator` 的说明），跨帧不变；但"某个 id 曾经存在、现在已经不在树里"
/// 仍然只能靠**当帧的映射表**判断 —— 没有表就只能猜，而那正是旧实现
/// （按前序遍历序号反查）会在删行后把"删除"点到邻居身上的原因。
pub fn to_tree_update_with_map(root: NodeInfo) -> (TreeUpdate, NodeIdMap) {
    let mut out = Vec::new();
    let mut id_map = HashMap::new();
    let mut primary_actions = HashMap::new();
    let mut text_runs = HashMap::new();
    let mut alloc = IdAllocator::default();

    // **第一遍：预分配所有已暴露节点的 `NodeId`**（前序，顺序确定）。
    //
    // 为什么要两遍：`active_descendant`（ARIA 等价物）可以指向**后序**才遍历到的节点
    // （表格容器 → 自己的单元格）。一遍遍历时那个 id 还没分配，只能当"悬空"丢弃 ——
    // 实测就是这么失败的（`忽略悬空的 active_descendant=tb#r0c0`）。
    collect_ids(
        &root,
        &mut alloc,
        &mut id_map,
        &mut primary_actions,
        &mut text_runs,
    );

    // **第二遍：构造节点**，id 全部查表。
    let root_id = convert(&root, None, &id_map, &text_runs, &mut out);

    // 找焦点：优先语义树里 focused 的节点。
    let focused = find_focused(&root, &id_map);

    let (root_node, tree) = match root_id {
        Some(id) => (
            id,
            Some(TreeInfo {
                root: id,
                toolkit_name: Some("y901".to_string()),
                toolkit_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        ),
        None => {
            // 整棵树都不可见：给一个空的根，保证 TreeUpdate 合法。
            let id = NodeId(0);
            out.push((id, Node::new(Role::GenericContainer)));
            (
                id,
                Some(TreeInfo {
                    root: id,
                    toolkit_name: Some("y901".to_string()),
                    toolkit_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                }),
            )
        }
    };

    let update = TreeUpdate {
        nodes: out,
        tree,
        tree_id: accesskit::TreeId::ROOT,
        focus: focused.unwrap_or(root_node),
    };
    let mut node_ids: NodeIdMap = id_map.into();
    for (id, action) in primary_actions {
        node_ids.insert_primary_action(id, action);
    }
    for (owner, plan) in text_runs {
        node_ids.insert_text_run(owner, plan.run_id, plan.character_lengths);
    }
    (update, node_ids)
}

/// 找第一个持有焦点的已暴露节点。
///
/// 同时看 `NodeInfo.focused`（快照自己带的事实）与 `semantics.focused`
/// （框架注入的副本）—— 两者任一为真都算：调用方可能只设了其中一个，
/// 只认一个会让"焦点在输入框上"这种最常见的情形静默丢失。
fn find_focused(root: &NodeInfo, id_map: &HashMap<String, NodeId>) -> Option<NodeId> {
    if root.focused || root.semantics.focused {
        if let Some(id) = id_map.get(&root.id) {
            return Some(*id);
        }
    }
    root.children.iter().find_map(|c| find_focused(c, id_map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::{Pos, Rect, Role as UiRole, Semantics};

    fn node(id: &str, role: &'static str) -> NodeInfo {
        NodeInfo {
            id: id.to_string(),
            role: UiRole(role),
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            focused: false,
            semantics: Semantics::default().exposed(true),
            active_descendant: None,
            children: Vec::new(),
        }
    }

    #[test]
    fn known_roles_map_to_accesskit_roles() {
        assert_eq!(map_role(UiRole("button")), Role::Button);
        assert_eq!(map_role(UiRole("text_input")), Role::TextInput);
        assert_eq!(map_role(UiRole::SEARCH_INPUT), Role::SearchInput);
        assert_eq!(map_role(UiRole::NUMBER_INPUT), Role::SpinButton);
        assert_eq!(map_role(UiRole("list")), Role::List);
        assert_eq!(map_role(UiRole("dialog")), Role::Dialog);
        assert_eq!(map_role(UiRole("alert")), Role::Alert);
        assert_eq!(map_role(UiRole("listbox")), Role::ListBox);
        assert_eq!(map_role(UiRole("option")), Role::ListBoxOption);
        assert_eq!(map_role(UiRole("grid")), Role::Grid);
        assert_eq!(map_role(UiRole::GRID_CELL), Role::GridCell);
        assert_eq!(map_role(UiRole("column_header")), Role::ColumnHeader);
        assert_eq!(map_role(UiRole("form_field")), Role::Group);
        assert_eq!(map_role(UiRole::GROUP), Role::Group);
        assert_eq!(map_role(UiRole::STATUS), Role::Status);
    }

    #[test]
    fn column_header_sort_state_reaches_accesskit() {
        let mut root = node("root", "window");
        let mut header = node("h", "column_header");
        header.semantics = header.semantics.state("sort", "desc");
        root.children.push(header);

        let update = to_tree_update(root);
        let node = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::ColumnHeader)
            .map(|(_, n)| n)
            .expect("column header");
        assert_eq!(node.sort_direction(), Some(SortDirection::Descending));
    }

    #[test]
    fn popup_and_controlled_nodes_reach_accesskit() {
        let mut root = node("root", "window");
        let mut combo = node("due", "combobox");
        combo.semantics = combo
            .semantics
            .has_popup(PopupKind::Grid)
            .controls("calendar")
            .controls("missing")
            .controls("calendar");
        root.children.push(combo);
        root.children.push(node("calendar", "grid"));

        let update = to_tree_update(root);
        let calendar_id = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Grid)
            .map(|(id, _)| *id)
            .expect("calendar grid");
        let combo = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::ComboBox)
            .map(|(_, n)| n)
            .expect("combobox");
        assert_eq!(combo.has_popup(), Some(HasPopup::Grid));
        assert_eq!(
            combo.controls(),
            &[calendar_id],
            "只保留真实存在且去重后的控制目标"
        );
    }

    #[test]
    fn labelled_by_and_described_by_reach_accesskit() {
        let mut root = node("root", "window");
        let mut field = node("field", "text_input");
        field.semantics = field
            .semantics
            .labelled_by("label")
            .labelled_by("missing")
            .labelled_by("label")
            .described_by("hint")
            .described_by("also-missing");
        root.children.push(node("label", "text"));
        root.children.push(field);
        root.children.push(node("hint", "text"));

        let update = to_tree_update(root);
        let id_of = |role: Role| {
            update
                .nodes
                .iter()
                .find(|(_, n)| n.role() == role)
                .map(|(id, _)| *id)
                .expect("role present")
        };
        let label_id = id_of(Role::Label);
        let hint_id = update
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == Role::Label)
            .map(|(id, _)| *id)
            .find(|id| *id != label_id)
            .expect("second label");
        let field = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::TextInput)
            .map(|(_, n)| n)
            .expect("text input");
        assert_eq!(field.labelled_by(), &[label_id]);
        assert_eq!(field.described_by(), &[hint_id]);
    }

    #[test]
    fn sensitive_nodes_drop_described_by_but_keep_labelled_by() {
        let mut root = node("root", "window");
        let mut field = node("field", "text_input");
        field.semantics = field
            .semantics
            .labelled_by("label")
            .described_by("hint")
            .sensitive(true);
        root.children.push(node("label", "text"));
        root.children.push(field);
        root.children.push(node("hint", "text"));

        let (update, map) = to_tree_update_with_map(root);
        let field = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("field"))
            .map(|(_, n)| n)
            .expect("sensitive field");
        let label_id = map.accesskit_of("label").expect("label id");

        assert_eq!(
            field.labelled_by(),
            &[label_id],
            "stable field labels must remain available to screen readers"
        );
        assert!(
            field.described_by().is_empty(),
            "sensitive nodes must not expose described_by relationships"
        );
    }

    #[test]
    fn layout_only_containers_are_generic_not_groups() {
        // 布局容器不该被读成"分组"，否则读屏器会多念一层。
        assert_eq!(map_role(UiRole("panel")), Role::GenericContainer);
        assert_eq!(map_role(UiRole("split_view")), Role::GenericContainer);
        assert_eq!(map_role(UiRole("scroll_view")), Role::ScrollView);
    }

    #[test]
    fn unknown_and_theme_only_roles_are_not_guessed() {
        assert_eq!(map_role(UiRole("list_item")), Role::ListItem);
        assert_eq!(
            map_role(UiRole("terminal")),
            Role::Unknown,
            "未知角色应留给平台层处理，不能猜成 Label"
        );
    }

    #[test]
    fn tree_update_contains_every_exposed_node() {
        let mut root = node("root", "window");
        let mut button = node("btn", "button");
        button.semantics = button.semantics.label("Save");
        root.children.push(button);

        let update = to_tree_update(root);
        assert_eq!(update.nodes.len(), 2, "根 + 按钮");
        let root_id = update.tree.as_ref().expect("tree info").root;
        let labels: Vec<_> = update
            .nodes
            .iter()
            .filter(|(id, _)| *id != root_id)
            .map(|(_, n)| n.label())
            .collect();
        assert_eq!(labels, vec![Some("Save")]);
    }

    #[test]
    fn unexposed_subtree_is_skipped_entirely() {
        let mut root = node("root", "window");
        let mut hidden = node("hidden", "panel");
        hidden.semantics = Semantics::default(); // exposed_to_ai = false
        hidden.children.push(node("deep", "button"));
        root.children.push(hidden);

        let update = to_tree_update(root);
        assert_eq!(
            update.nodes.len(),
            1,
            "未暴露节点的子树也不该进无障碍树，实得 {}",
            update.nodes.len()
        );
    }

    #[test]
    fn checked_and_expanded_state_reach_the_node() {
        let mut root = node("root", "window");
        let mut check = node("c", "checkbox");
        check.semantics = check.semantics.exposed(true).checked(true);
        let mut branch = node("b", "tree_item");
        branch.semantics = branch.semantics.exposed(true).expanded(false);
        root.children.push(check);
        root.children.push(branch);

        let update = to_tree_update(root);
        let by_label: HashMap<_, _> = update.nodes.iter().map(|(id, n)| (*id, n)).collect();
        let check_node = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::CheckBox)
            .map(|(id, _)| by_label[id])
            .expect("checkbox 节点");
        assert_eq!(check_node.toggled(), Some(Toggled::True));
        let branch_node = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::TreeItem)
            .map(|(id, _)| by_label[id])
            .expect("tree item 节点");
        assert_eq!(branch_node.is_expanded(), Some(false));
    }

    #[test]
    fn required_and_invalid_state_reach_the_node() {
        let mut root = node("root", "window");
        let mut input = node("input", "text_input");
        input.semantics = input.semantics.exposed(true).required(true).invalid(true);
        root.children.push(input);

        let update = to_tree_update(root);
        let node = update
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::TextInput)
            .map(|(_, node)| node)
            .expect("text input node");
        assert!(node.is_required(), "aria-required 应映射到 AccessKit");
        assert_eq!(node.invalid(), Some(accesskit::Invalid::True));
    }

    #[test]
    fn numeric_value_range_and_step_are_exported() {
        let mut root = node("root", "window");
        let mut slider = node("s", "slider");
        slider.semantics = slider
            .semantics
            .exposed(true)
            .value("0.50")
            .value_range(0.0, 1.0)
            .value_step(0.01);
        root.children.push(slider);

        let update = to_tree_update(root);
        let n = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Slider)
            .map(|(_, n)| n)
            .expect("slider 节点");
        assert_eq!(n.numeric_value(), Some(0.5));
        assert_eq!(n.min_numeric_value(), Some(0.0));
        assert_eq!(n.max_numeric_value(), Some(1.0));
        assert_eq!(n.numeric_value_step(), Some(0.01));
    }

    /// 数值框必须由读屏器按"数值调节框"播报，并携带范围/步长。
    ///
    /// 以前 `NumberInput::role()` 报 `text_input`，读屏器只能念成普通文本框，
    /// 用户不知道 `↑`/`↓` 可步进。角色拆分后主题仍复用文本框色槽。
    #[test]
    fn number_input_maps_to_spinbutton_and_exports_numeric_value() {
        let mut root = node("root", "window");
        let mut input = node("count", "number_input");
        input.semantics = input
            .semantics
            .exposed(true)
            .value("42")
            .value_range(0.0, 100.0)
            .value_step(1.0)
            .action_spec("set_value", y901_ui::InputKind::Number)
            .action_spec_named("step", y901_ui::InputKind::Number, "delta");
        root.children.push(input);

        let update = to_tree_update(root);
        let n = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::SpinButton)
            .map(|(_, n)| n)
            .expect("spinbutton 节点");
        assert_eq!(n.numeric_value(), Some(42.0));
        assert_eq!(n.min_numeric_value(), Some(0.0));
        assert_eq!(n.max_numeric_value(), Some(100.0));
        assert_eq!(n.numeric_value_step(), Some(1.0));
        assert!(
            n.supports_action(Action::SetValue),
            "SpinButton 必须可由读屏器设置数值"
        );
        assert!(
            n.supports_action(Action::Increment) && n.supports_action(Action::Decrement),
            "声明 step 的数值框必须导出标准增减动作"
        );
    }

    /// Dock 的虚拟分隔条必须是独立 `Splitter` 节点：读屏器要能逐条发现，
    /// 并拿到方向、当前值、范围和步进，才能用标准增减/设值动作调整面板。
    #[test]
    fn splitter_maps_to_accesskit_separator_with_orientation_and_range() {
        let mut root = node("root", "window");
        let mut split = node("dock#split-left", "splitter");
        split.semantics = split
            .semantics
            .exposed(true)
            .label("左侧分隔条")
            .value("200")
            .value_range(80.0, 318.0)
            .value_step(16.0)
            .orientation(y901_ui::Axis::Vertical)
            .action("click")
            .action_spec_named("step", y901_ui::InputKind::Number, "delta")
            .action_spec_named("set_value", y901_ui::InputKind::Number, "value");
        root.children.push(split);

        let update = to_tree_update(root);
        let n = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Splitter)
            .map(|(_, n)| n)
            .expect("splitter 节点");
        assert_eq!(
            n.orientation(),
            Some(accesskit::Orientation::Vertical),
            "左右分隔条必须报垂直方向"
        );
        assert_eq!(n.numeric_value(), Some(200.0));
        assert_eq!(n.min_numeric_value(), Some(80.0));
        assert_eq!(n.max_numeric_value(), Some(318.0));
        assert_eq!(n.numeric_value_step(), Some(16.0));
        assert!(n.supports_action(Action::Click));
        assert!(
            n.supports_action(Action::Increment) && n.supports_action(Action::Decrement),
            "声明 step 的分隔条必须导出标准增减动作"
        );
        assert!(
            n.supports_action(Action::SetValue),
            "声明 set_value 的分隔条必须可由读屏器直接设值"
        );
    }

    /// 无 `.range()` 的数值框不能伪装成 RangeValue，否则 UIA 会报 min=0/max=0。
    #[test]
    fn unbounded_number_input_keeps_text_value_without_fake_range() {
        let mut root = node("root", "window");
        let mut input = node("count", "number_input");
        input.semantics = input.semantics.exposed(true).value("42").value_step(1.0);
        root.children.push(input);

        let update = to_tree_update(root);
        let n = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::SpinButton)
            .map(|(_, n)| n)
            .expect("spinbutton 节点");
        assert_eq!(n.value(), Some("42"));
        assert_eq!(
            n.numeric_value(),
            None,
            "无界数值框不得暴露伪造的 0..0 范围"
        );
        assert_eq!(n.min_numeric_value(), None);
        assert_eq!(n.max_numeric_value(), None);
    }

    /// 同一个 `text_input` 角色要按语义细化成多行文本框或密码框。
    #[test]
    fn text_input_role_is_refined_by_multiline_and_sensitive_semantics() {
        let mut root = node("root", "window");

        let mut plain = node("plain", "text_input");
        plain.semantics = plain.semantics.label("plain").value("hello");
        root.children.push(plain);

        let mut multiline = node("body", "text_input");
        multiline.semantics = multiline
            .semantics
            .label("body")
            .value("line 1\nline 2")
            .prop("multiline", "true");
        root.children.push(multiline);

        let mut password = node("password", "text_input");
        password.semantics = password
            .semantics
            .label("password")
            .value("hunter2")
            .sensitive(true);
        root.children.push(password);

        let mut secret_multiline = node("secret-body", "text_input");
        secret_multiline.semantics = secret_multiline
            .semantics
            .label("secret-body")
            .value("secret\nbody")
            .prop("multiline", "true")
            .sensitive(true);
        root.children.push(secret_multiline);

        let update = to_tree_update(root);
        let node_by_label = |label: &str| {
            update
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(label))
                .map(|(_, n)| n)
        };
        let plain = node_by_label("plain").expect("plain input");
        assert_eq!(plain.role(), Role::TextInput);
        assert_eq!(plain.value(), Some("hello"));

        let multiline = node_by_label("body").expect("multiline input");
        assert_eq!(multiline.role(), Role::MultilineTextInput);

        let password = node_by_label("password").expect("password input");
        assert_eq!(password.role(), Role::PasswordInput);
        assert_eq!(password.value(), Some(SENSITIVE_VALUE_PLACEHOLDER));

        let secret_multiline = node_by_label("secret-body").expect("secret multiline input");
        assert_eq!(
            secret_multiline.role(),
            Role::PasswordInput,
            "敏感优先：密码多行框首先要按受保护字段处理"
        );
    }

    #[test]
    fn search_input_maps_to_accesskit_search_input_and_keeps_empty_value_pattern() {
        let mut root = node("root", "window");
        let mut search = node("search", "search_input");
        search.semantics = search.semantics.label("search").value("");
        root.children.push(search);

        let update = to_tree_update(root);
        let search = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("search"))
            .map(|(_, node)| node)
            .expect("search input");
        assert_eq!(search.role(), Role::SearchInput);
        assert_eq!(search.value(), Some(""), "空搜索框也必须保留 ValuePattern");
    }

    #[test]
    fn live_region_is_exported() {
        let mut root = node("root", "window");
        let mut alert = node("a", "alert");
        alert.semantics = alert.semantics.exposed(true).live(LiveRegion::Assertive);
        root.children.push(alert);

        let update = to_tree_update(root);
        let n = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Alert)
            .map(|(_, n)| n)
            .expect("alert 节点");
        assert_eq!(n.live(), Some(accesskit::Live::Assertive));
    }

    fn find_aria<'a>(node: &'a aria::AriaNode, id: &str) -> Option<&'a aria::AriaNode> {
        if node.id == id {
            return Some(node);
        }
        node.children.iter().find_map(|child| find_aria(child, id))
    }

    /// `UiTree::announce` 的公告必须一路走到两条无障碍出口：
    /// AccessKit（Windows UIA / Linux AT-SPI 的共同底座）与 ARIA（Web 镜像）。
    ///
    /// 断言的是**最终导出结果**而不是 `announce` 自己的返回值，避免“队列里
    /// 有记录但读屏器拿不到”这种假通过。
    #[test]
    fn announced_live_regions_export_roles_live_and_labels() {
        use y901_ui::{AnnouncementPriority, ANNOUNCEMENT_ASSERTIVE_ID, ANNOUNCEMENT_POLITE_ID};

        let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut tree = UiTree::new(Box::new(ClickWidget {
            rect: Rect::ZERO,
            clicks: std::rc::Rc::clone(&clicks),
            disabled: false,
        }));

        let before = to_tree_update(tree.snapshot());
        assert!(
            before.nodes.iter().all(|(_, node)| node.live().is_none()),
            "没有公告时不应凭空出现 live 节点"
        );

        assert_eq!(tree.announce("Saved", AnnouncementPriority::Polite), 1);
        assert_eq!(
            tree.announce("Disk full", AnnouncementPriority::Assertive),
            2
        );

        let snapshot = tree.snapshot();
        let (update, map) = to_tree_update_with_map(snapshot.clone());

        let polite_id = map
            .accesskit_of(ANNOUNCEMENT_POLITE_ID)
            .expect("polite 公告必须进 AccessKit 映射表");
        let polite = update
            .nodes
            .iter()
            .find(|(id, _)| *id == polite_id)
            .map(|(_, node)| node)
            .expect("polite live 节点");
        assert_eq!(polite.role(), Role::Status);
        assert_eq!(polite.live(), Some(accesskit::Live::Polite));
        assert_eq!(polite.label(), Some("Saved"));

        let assertive_id = map
            .accesskit_of(ANNOUNCEMENT_ASSERTIVE_ID)
            .expect("assertive 公告必须进 AccessKit 映射表");
        let assertive = update
            .nodes
            .iter()
            .find(|(id, _)| *id == assertive_id)
            .map(|(_, node)| node)
            .expect("assertive live 节点");
        assert_eq!(assertive.role(), Role::Alert);
        assert_eq!(assertive.live(), Some(accesskit::Live::Assertive));
        assert_eq!(assertive.label(), Some("Disk full"));

        let aria = aria::to_aria_tree(&snapshot).expect("aria tree");
        let aria_polite = find_aria(&aria, ANNOUNCEMENT_POLITE_ID).expect("aria polite 公告");
        assert_eq!(aria_polite.role, "status");
        assert_eq!(aria_polite.attr("aria-live"), Some("polite"));
        assert_eq!(aria_polite.attr("aria-atomic"), Some("true"));
        assert_eq!(
            aria_polite.attr("aria-label"),
            None,
            "公告文本必须走 live region 文本内容，而不是重复的 aria-label"
        );
        assert_eq!(aria_polite.text, "Saved");
        let aria_assertive =
            find_aria(&aria, ANNOUNCEMENT_ASSERTIVE_ID).expect("aria assertive 公告");
        assert_eq!(aria_assertive.role, "alert");
        assert_eq!(aria_assertive.attr("aria-live"), Some("assertive"));
        assert_eq!(aria_assertive.attr("aria-atomic"), Some("true"));
        assert_eq!(aria_assertive.attr("aria-label"), None);
        assert_eq!(aria_assertive.text, "Disk full");
    }

    #[test]
    fn actions_are_mapped_and_unknown_ones_ignored() {
        let mut root = node("root", "window");
        let mut button = node("btn", "button");
        button.semantics = button
            .semantics
            .exposed(true)
            .action("click")
            .action("business_specific_thing");
        root.children.push(button);

        let update = to_tree_update(root);
        let n = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Button)
            .map(|(_, n)| n)
            .expect("button 节点");
        assert!(n.supports_action(Action::Click));
        // 未映射的业务动作不应被"顺手"映射成别的 AccessKit 动作。
        assert!(
            !n.supports_action(Action::Focus) && !n.supports_action(Action::Expand),
            "未映射的业务动作不应凭空变成 Focus/Expand"
        );
    }

    #[test]
    fn parameterized_actions_do_not_export_click() {
        let mut root = node("root", "window");
        let mut option = node("option", "option");
        option.semantics = option.semantics.exposed(true).action_spec_named(
            "select",
            y901_ui::InputKind::Number,
            "index",
        );
        let mut toggle = node("toggle", "button");
        toggle.semantics = toggle.semantics.exposed(true).action_spec_named(
            "toggle",
            y901_ui::InputKind::Bool,
            "flag",
        );
        let mut plain = node("plain", "button");
        plain.semantics = plain.semantics.exposed(true).action("select");
        root.children.extend([option, toggle, plain]);

        let (update, map) = to_tree_update_with_map(root);
        let exported = |id: &str| {
            let accesskit_id = map.accesskit_of(id).expect("accesskit id");
            update
                .nodes
                .iter()
                .find(|(node_id, _)| *node_id == accesskit_id)
                .map(|(_, node)| node)
                .expect("exported node")
        };
        assert!(
            !exported("option").supports_action(Action::Click),
            "select(index) 需要参数，不能宣称无参 Click"
        );
        assert!(
            !exported("toggle").supports_action(Action::Click),
            "toggle(flag) 需要参数，不能宣称无参 Click"
        );
        assert!(
            exported("plain").supports_action(Action::Click),
            "无参 select 仍应导出 Click"
        );
    }

    #[test]
    fn raw_set_action_is_not_exported_as_set_value() {
        let mut root = node("root", "window");
        let mut legacy = node("legacy", "button");
        legacy.semantics = legacy.semantics.exposed(true).action("set");
        let mut text = node("text", "text_input");
        text.semantics = text.semantics.exposed(true).action("set_text");
        let mut value = node("value", "spin_button");
        value.semantics = value
            .semantics
            .exposed(true)
            .action_spec("set_value", y901_ui::InputKind::Number);
        root.children.extend([legacy, text, value]);

        let (update, map) = to_tree_update_with_map(root);
        let exported = |id: &str| {
            let accesskit_id = map.accesskit_of(id).expect("accesskit id");
            update
                .nodes
                .iter()
                .find(|(node_id, _)| *node_id == accesskit_id)
                .map(|(_, node)| node)
                .expect("exported node")
        };
        assert!(
            !exported("legacy").supports_action(Action::SetValue),
            "未接回派路径的 set 不应向读屏器宣称 SetValue"
        );
        assert!(exported("text").supports_action(Action::SetValue));
        assert!(exported("value").supports_action(Action::SetValue));
    }

    #[test]
    fn disabled_nodes_are_disabled_and_export_no_accesskit_actions() {
        let mut root = node("root", "window");
        let mut button = node("disabled-btn", "button");
        button.semantics = button
            .semantics
            .exposed(true)
            .disabled(true)
            .action("click")
            .action("toggle")
            .action_spec("set_value", y901_ui::InputKind::Number)
            .action_spec_named("step", y901_ui::InputKind::Number, "delta");
        root.children.push(button);

        let update = to_tree_update(root);
        let node = update
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Button)
            .map(|(_, node)| node)
            .expect("button 节点");
        assert!(node.is_disabled());
        for action in [
            Action::Click,
            Action::Focus,
            Action::SetValue,
            Action::Increment,
            Action::Decrement,
        ] {
            assert!(!node.supports_action(action), "禁用控件不得暴露 {action:?}");
        }
    }

    #[test]
    fn accesskit_actions_route_to_focus_and_ui_events() {
        assert_eq!(route_action(Action::Focus, None), Some(A11yDispatch::Focus));
        assert_eq!(route_action(Action::Blur, None), Some(A11yDispatch::Blur));
        assert_eq!(
            route_action(Action::Click, None),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "click".to_string(),
                args: y901_ui::json::Json::obj(),
            }))
        );
        assert_eq!(
            route_action(Action::Expand, None),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "expand".to_string(),
                args: y901_ui::json::Json::obj(),
            }))
        );
        assert_eq!(
            route_action(Action::ScrollDown, None),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "scroll_down".to_string(),
                args: y901_ui::json::Json::obj(),
            }))
        );
        assert_eq!(
            route_action(Action::Increment, None),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "step".to_string(),
                args: y901_ui::json::Json::obj().set("delta", 1.0),
            }))
        );
        assert_eq!(
            route_action(Action::Decrement, None),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "step".to_string(),
                args: y901_ui::json::Json::obj().set("delta", -1.0),
            }))
        );
    }

    #[test]
    fn set_value_routes_text_and_numeric_data_separately() {
        let text = ActionData::Value("hello".into());
        assert_eq!(
            route_action(Action::SetValue, Some(&text)),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "set_text".to_string(),
                args: y901_ui::json::Json::obj().set("text", "hello"),
            }))
        );

        let number = ActionData::NumericValue(0.25);
        assert_eq!(
            route_action(Action::SetValue, Some(&number)),
            Some(A11yDispatch::Event(UiEvent::Action {
                name: "set_value".to_string(),
                args: y901_ui::json::Json::obj().set("value", 0.25),
            }))
        );
    }

    #[test]
    fn set_value_without_matching_data_is_ignored() {
        assert_eq!(route_action(Action::SetValue, None), None);
        assert_eq!(
            route_action(Action::SetValue, Some(&ActionData::NumericValue(f64::NAN))),
            None
        );
        assert_eq!(
            route_action(Action::HideTooltip, None),
            None,
            "未支持的动作应显式丢弃"
        );
    }

    #[test]
    fn focus_follows_the_focused_node() {
        let mut root = node("root", "window");
        let mut input = node("in", "text_input");
        input.semantics = input.semantics.exposed(true).label("Name");
        root.children.push(input);
        root.focused = true; // 根也标记 focused 时优先后代的真实焦点
        let input_focused_id = {
            let mut probe = node("t", "button");
            probe.semantics = probe.semantics.exposed(true);
            probe
        };
        let _ = input_focused_id;
        let update = to_tree_update(root);
        // 根 focused → focus 落在根上（本实现按"第一个 focused"取胜）
        assert_eq!(update.focus, update.tree.as_ref().unwrap().root);
    }

    #[test]
    fn empty_tree_still_produces_a_valid_update() {
        let mut root = node("root", "window");
        root.semantics = Semantics::default(); // 整棵树都未暴露
        let update = to_tree_update(root);
        assert_eq!(update.nodes.len(), 1, "仍需一个合法的根节点");
        let root_id = update.tree.as_ref().unwrap().root;
        assert_eq!(update.focus, root_id);
        assert_eq!(update.nodes[0].0, root_id, "空树的根必须与 tree.root 一致");
    }

    #[test]
    fn bounds_are_exported_so_screen_readers_can_hit_test() {
        let mut root = node("root", "window");
        root.rect = Rect::new(10.0, 20.0, 100.0, 50.0);
        let update = to_tree_update(root);
        let bounds = update.nodes[0].1.bounds().expect("应有 bounds");
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (10.0, 20.0, 110.0, 70.0)
        );
    }

    #[test]
    fn zero_sized_nodes_have_no_bounds() {
        // 未布局的节点（0×0）不该谎报一个可点区域。
        let mut root = node("root", "window");
        root.rect = Rect::new(0.0, 0.0, 0.0, 0.0);
        let update = to_tree_update(root);
        assert!(update.nodes[0].1.bounds().is_none());
    }

    #[test]
    fn focus_is_taken_from_a_focused_child() {
        let mut root = node("root", "window");
        let mut input = node("in", "text_input");
        input.focused = true;
        input.semantics = input.semantics.exposed(true).label("Name");
        root.children.push(input);
        let update = to_tree_update(root);
        let root_id = update.tree.as_ref().unwrap().root;
        assert_ne!(update.focus, root_id, "焦点应在输入框上，不在根上");
        let focused_label = update
            .nodes
            .iter()
            .find(|(id, _)| *id == update.focus)
            .and_then(|(_, n)| n.label());
        assert_eq!(focused_label, Some("Name"));
    }

    #[test]
    fn position_is_not_used_as_a_fake_label() {
        // 没有 label 的节点必须保持"无名称"，而不是拿 id 顶上。
        let mut root = node("root", "window");
        root.children.push(node("mystery", "button"));
        let update = to_tree_update(root);
        let button = update
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Button)
            .map(|(_, n)| n)
            .expect("button");
        assert_eq!(button.label(), None, "没有 label 就不该有名字");
        let _ = Pos::new(0.0, 0.0);
    }

    // ---- 稳定 NodeId（审计 #6 的回归） ----

    /// 三行列表。`rows` 决定哪些行还在树里，用来模拟"删掉一行"。
    fn list_with_rows(rows: &[&str]) -> NodeInfo {
        let mut root = node("list", "list");
        for id in rows {
            root.children.push(node(id, "list_item"));
        }
        root
    }

    #[test]
    fn node_id_does_not_shift_when_a_sibling_is_deleted() {
        let (_, before) = to_tree_update_with_map(list_with_rows(&["row-a", "row-b", "row-c"]));
        let (_, after) = to_tree_update_with_map(list_with_rows(&["row-a", "row-c"]));
        assert_eq!(
            after.accesskit_of("row-c"),
            before.accesskit_of("row-c"),
            "删掉 row-b 后 row-c 的 NodeId 必须不变，否则读屏器下一帧会点到邻居上"
        );
        assert_eq!(
            after.accesskit_of("row-a"),
            before.accesskit_of("row-a"),
            "未受影响的节点更不能变"
        );
    }

    #[test]
    fn action_for_a_deleted_node_finds_nothing_and_is_dropped() {
        let (_, before) = to_tree_update_with_map(list_with_rows(&["row-a", "row-b"]));
        let deleted = before.accesskit_of("row-b").expect("row-b 曾有 id");
        let (_, after) = to_tree_update_with_map(list_with_rows(&["row-a"]));
        // 后端就是靠这个 `None` 把"指向已删除节点"的动作丢掉，而不是误派给相邻行。
        assert_eq!(after.y901_of(deleted), None);
    }

    #[test]
    fn every_exposed_node_gets_a_distinct_id_and_maps_back() {
        let root = list_with_rows(&["row-a", "row-b", "row-c"]);
        let (update, map) = to_tree_update_with_map(root);
        assert_eq!(map.len(), 4, "根 + 3 行");
        assert_eq!(update.nodes.len(), 4);
        let mut seen = std::collections::HashSet::new();
        for (id, _) in &update.nodes {
            assert!(seen.insert(*id), "NodeId 必须唯一：{:?} 重复", id);
        }
        for expect in ["list", "row-a", "row-b", "row-c"] {
            let id = map.accesskit_of(expect).expect("应有映射");
            assert_eq!(map.y901_of(id), Some(expect), "反查必须回到同一个 id");
        }
    }

    #[test]
    fn unexposed_nodes_neither_get_an_id_nor_appear_in_the_map() {
        let mut root = node("root", "window");
        let mut hidden = node("hidden", "panel");
        hidden.semantics = Semantics::default(); // 未暴露
        root.children.push(hidden);
        let (_, map) = to_tree_update_with_map(root);
        assert_eq!(map.accesskit_of("hidden"), None);
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn id_depends_only_on_the_y901_id_not_on_position_or_order() {
        // 同一批 id、不同顺序 → 每个节点拿到的 NodeId 相同。
        let (_, a) = to_tree_update_with_map(list_with_rows(&["x", "y"]));
        let (_, b) = to_tree_update_with_map(list_with_rows(&["y", "x"]));
        assert_eq!(a.accesskit_of("x"), b.accesskit_of("x"));
        assert_eq!(a.accesskit_of("y"), b.accesskit_of("y"));
    }

    #[test]
    fn hash_collision_probes_to_the_next_free_value() {
        // 人为占住 "beta" 的哈希值（模拟真碰撞），分配器必须往后线性探测，
        // 而不是把两个不同节点映射成同一个 NodeId。
        let mut alloc = IdAllocator::default();
        let stolen = NodeId(fnv1a64("beta"));
        alloc.taken.insert(stolen, "someone-else".to_string());
        let got = alloc.allocate("beta");
        assert_ne!(got, stolen, "碰撞时必须换一个值");
        assert_eq!(got, NodeId(fnv1a64("beta").wrapping_add(1)));
    }

    #[test]
    fn allocating_the_same_id_twice_reuses_the_same_node_id() {
        // 防御性：同一棵树里同一个 Y901 id 出现两次时，不该白占两个 NodeId。
        let mut alloc = IdAllocator::default();
        let first = alloc.allocate("dup");
        let second = alloc.allocate("dup");
        assert_eq!(first, second);
        assert_eq!(alloc.taken.len(), 1);
    }

    #[test]
    fn native_popup_split_removes_only_the_matching_root_subtree() {
        let mut root = node("window", "window");
        root.children.push(node("save-btn", "button"));
        let mut overlay = node("overlay", "panel");
        overlay.children.push(node("overlay-item", "list_item"));
        root.children.push(overlay);
        let mut menu = node("menu", "menu");
        menu.children.push(node("menu#item0", "menu_item"));
        root.children.push(menu);

        let (main, popups) = split_root_popup_subtrees(root, &["menu".to_string()]);
        assert!(main.find("window").is_some());
        assert!(main.find("save-btn").is_some());
        assert!(
            main.find("overlay").is_some(),
            "非原生/窗口内 Overlay 必须留在主树"
        );
        assert!(main.find("menu").is_none(), "主树不得重复原生弹层根");
        assert_eq!(popups.len(), 1);
        assert_eq!(popups[0].id, "menu");
        assert!(popups[0].find("menu#item0").is_some());
        assert!(popups[0].find("save-btn").is_none());

        let (update, map) = to_tree_update_with_map(popups[0].clone());
        assert_eq!(update.nodes.len(), 2, "弹层根只含菜单和菜单项");
        assert!(map.accesskit_of("menu").is_some());
        assert!(map.accesskit_of("menu#item0").is_some());
        assert!(map.accesskit_of("window").is_none());
        assert!(map.accesskit_of("save-btn").is_none());
        assert!(map.accesskit_of("overlay").is_none());
    }

    #[test]
    fn native_popup_rebase_makes_root_and_children_surface_local() {
        let mut root = node("window", "window");
        root.rect = Rect::new(0.0, 0.0, 640.0, 480.0);
        let mut menu = node("menu", "menu");
        menu.rect = Rect::new(300.0, 200.0, 120.0, 40.0);
        let mut item = node("menu#item0", "menu_item");
        item.rect = Rect::new(310.0, 210.0, 100.0, 20.0);
        menu.children.push(item);
        root.children.push(menu);

        let (_, mut popups) = split_root_popup_subtrees(root, &["menu".to_string()]);
        let origin = popups[0].rect;
        assert!(rebase_subtree_to_surface(&mut popups[0], origin));
        assert_eq!(popups[0].rect, Rect::new(0.0, 0.0, 120.0, 40.0));
        assert_eq!(
            popups[0].children[0].rect,
            Rect::new(10.0, 10.0, 100.0, 20.0)
        );

        let (update, map) = to_tree_update_with_map(popups.remove(0));
        let root_id = update.tree.as_ref().unwrap().root;
        let root = update
            .nodes
            .iter()
            .find(|(id, _)| *id == root_id)
            .map(|(_, node)| node)
            .unwrap();
        let root_bounds = root.bounds().expect("弹层根 bounds");
        assert_eq!(
            (
                root_bounds.x0,
                root_bounds.y0,
                root_bounds.x1,
                root_bounds.y1
            ),
            (0.0, 0.0, 120.0, 40.0)
        );
        let item = update
            .nodes
            .iter()
            .find(|(id, _)| *id == map.accesskit_of("menu#item0").unwrap())
            .map(|(_, node)| node)
            .unwrap();
        let item_bounds = item.bounds().expect("子控件 bounds");
        assert_eq!(
            (
                item_bounds.x0,
                item_bounds.y0,
                item_bounds.x1,
                item_bounds.y1
            ),
            (10.0, 10.0, 110.0, 30.0)
        );
    }

    #[test]
    fn native_popup_rebase_rejects_non_finite_geometry_without_mutation() {
        let mut popup = node("menu", "menu");
        popup.rect = Rect::new(300.0, 200.0, 120.0, 40.0);
        let mut item = node("menu#item0", "menu_item");
        item.rect = Rect::new(310.0, 210.0, 100.0, 20.0);
        popup.children.push(item);

        assert!(
            !rebase_subtree_to_surface(&mut popup, Rect::new(f32::NAN, 200.0, 120.0, 40.0)),
            "非有限 origin 必须 fail closed"
        );
        assert_eq!(popup.rect, Rect::new(300.0, 200.0, 120.0, 40.0));
        assert_eq!(popup.children[0].rect, Rect::new(310.0, 210.0, 100.0, 20.0));

        popup.children[0].rect.w = f32::INFINITY;
        assert!(
            !rebase_subtree_to_surface(&mut popup, Rect::new(300.0, 200.0, 120.0, 40.0)),
            "子树中任一非有限坐标必须让整次更新失败"
        );
        assert_eq!(popup.rect, Rect::new(300.0, 200.0, 120.0, 40.0));
        assert_eq!(popup.children[0].rect.x, 310.0);
        assert_eq!(popup.children[0].rect.y, 210.0);
        assert_eq!(popup.children[0].rect.w, f32::INFINITY);

        popup.rect = Rect::new(f32::MAX, 200.0, 120.0, 40.0);
        popup.children[0].rect = Rect::new(310.0, 210.0, 100.0, 20.0);
        assert!(
            !rebase_subtree_to_surface(&mut popup, Rect::new(-f32::MAX, 200.0, 120.0, 40.0)),
            "平移溢出必须 fail closed"
        );
        assert_eq!(popup.rect, Rect::new(f32::MAX, 200.0, 120.0, 40.0));
        assert_eq!(popup.children[0].rect, Rect::new(310.0, 210.0, 100.0, 20.0));
    }

    #[test]
    fn native_popup_rebase_scales_to_physical_surface_size() {
        let mut popup = node("menu", "menu");
        popup.rect = Rect::new(300.0, 200.0, 120.0, 40.0);
        let mut item = node("menu#item0", "menu_item");
        item.rect = Rect::new(310.0, 210.0, 100.0, 20.0);
        popup.children.push(item);

        assert!(rebase_subtree_to_surface_with_size(
            &mut popup,
            Rect::new(300.0, 200.0, 120.0, 40.0),
            180.0,
            60.0,
        ));
        assert_eq!(popup.rect, Rect::new(0.0, 0.0, 180.0, 60.0));
        assert_eq!(popup.children[0].rect, Rect::new(15.0, 15.0, 150.0, 30.0));
    }

    #[test]
    fn native_popup_scaled_rebase_is_transactional_on_invalid_surface_size() {
        let mut popup = node("menu", "menu");
        popup.rect = Rect::new(300.0, 200.0, 120.0, 40.0);
        let mut item = node("menu#item0", "menu_item");
        item.rect = Rect::new(310.0, 210.0, 100.0, 20.0);
        popup.children.push(item);

        assert!(!rebase_subtree_to_surface_with_size(
            &mut popup,
            Rect::new(300.0, 200.0, 120.0, 40.0),
            0.0,
            60.0,
        ));
        assert_eq!(popup.rect, Rect::new(300.0, 200.0, 120.0, 40.0));
        assert_eq!(popup.children[0].rect, Rect::new(310.0, 210.0, 100.0, 20.0));
    }

    #[test]
    fn popup_root_label_keeps_semantics_and_uses_fixed_fallback() {
        let mut unnamed = node("menu", "menu");
        unnamed.semantics = Semantics::default().exposed(true);
        let (mut update, _) = to_tree_update_with_map(unnamed);
        assert!(ensure_update_root_label(&mut update, "Popup"));
        let root_id = update.tree.as_ref().unwrap().root;
        let root = update
            .nodes
            .iter()
            .find(|(id, _)| *id == root_id)
            .map(|(_, node)| node)
            .unwrap();
        assert_eq!(root.label(), Some("Popup"));

        let mut named = node("menu", "menu");
        named.semantics = Semantics::default().exposed(true).label("Actions");
        let (mut update, _) = to_tree_update_with_map(named);
        assert!(!ensure_update_root_label(&mut update, "Popup"));
        let root_id = update.tree.as_ref().unwrap().root;
        let root = update
            .nodes
            .iter()
            .find(|(id, _)| *id == root_id)
            .map(|(_, node)| node)
            .unwrap();
        assert_eq!(root.label(), Some("Actions"));
    }

    struct ClickWidget {
        rect: Rect,
        clicks: std::rc::Rc<std::cell::Cell<usize>>,
        disabled: bool,
    }

    impl y901_ui::Widget for ClickWidget {
        fn id(&self) -> &str {
            "click"
        }

        fn measure(
            &mut self,
            _metrics: &dyn y901_ui::TextMetrics,
            constraints: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            constraints.constrain(y901_ui::Size::new(10.0, 10.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> y901_ui::EventResult {
            if matches!(event, UiEvent::Action { name, .. } if name == "click") {
                self.clicks.set(self.clicks.get() + 1);
                y901_ui::EventResult::Handled
            } else {
                y901_ui::EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn is_disabled(&self) -> bool {
            self.disabled
        }

        fn semantics(&self) -> Semantics {
            Semantics::default()
                .exposed(true)
                .disabled(self.disabled)
                .action("click")
        }
    }

    /// 语义动作名不是 `click` 的真实控件（Alert、Dialog、EmptyState…）。
    ///
    /// AccessKit 只发 `Click`，平台层必须把它还原成控件声明的默认激活动作，
    /// 否则控件只监听 `dismiss` 时会静默忽略读屏器的"按下"。
    struct DismissWidget {
        rect: Rect,
        dismissals: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl y901_ui::Widget for DismissWidget {
        fn id(&self) -> &str {
            "dismiss"
        }

        fn measure(
            &mut self,
            _metrics: &dyn y901_ui::TextMetrics,
            constraints: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            constraints.constrain(y901_ui::Size::new(10.0, 10.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> y901_ui::EventResult {
            if matches!(event, UiEvent::Action { name, .. } if name == "dismiss") {
                self.dismissals.set(self.dismissals.get() + 1);
                y901_ui::EventResult::Handled
            } else {
                y901_ui::EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default().exposed(true).action("dismiss")
        }
    }

    struct FocusVetoWidget {
        rect: Rect,
    }

    impl y901_ui::Widget for FocusVetoWidget {
        fn id(&self) -> &str {
            "focus-veto"
        }

        fn measure(
            &mut self,
            _metrics: &dyn y901_ui::TextMetrics,
            constraints: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            constraints.constrain(y901_ui::Size::new(10.0, 10.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn focusable(&self) -> bool {
            true
        }

        fn event(
            &mut self,
            ctx: &mut y901_ui::EventCtx,
            event: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            if matches!(event, y901_ui::UiEvent::Focus(false)) {
                ctx.veto_focus();
                y901_ui::EventResult::Handled
            } else {
                y901_ui::EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default().exposed(true)
        }
    }

    #[test]
    fn blur_request_reports_ignored_when_widget_vetoes_focus_loss() {
        let mut tree = UiTree::new(Box::new(FocusVetoWidget { rect: Rect::ZERO }));
        tree.set_focus(Some("focus-veto".to_string()))
            .expect("focus must be accepted");
        let (_, map) = to_tree_update_with_map(tree.snapshot());
        let request = ActionRequest {
            action: Action::Blur,
            target_tree: accesskit::TreeId::ROOT,
            target_node: map.accesskit_of("focus-veto").expect("node id"),
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Ignored
        );
        assert_eq!(
            tree.focus(),
            Some("focus-veto"),
            "控件否决 Focus(false) 后焦点不得被清除"
        );
    }

    #[test]
    fn action_request_uses_recent_map_and_drops_deleted_nodes() {
        let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut tree = UiTree::new(Box::new(ClickWidget {
            rect: Rect::ZERO,
            clicks: std::rc::Rc::clone(&clicks),
            disabled: false,
        }));
        let (_, map) = to_tree_update_with_map(tree.snapshot());
        let target = map.accesskit_of("click").unwrap();
        let request = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: target,
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Applied
        );
        assert_eq!(clicks.get(), 1);

        let mut stale = NodeIdMap::default();
        stale.insert("deleted", NodeId(999));
        let request = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: NodeId(999),
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &stale, &request),
            A11yActionOutcome::NodeGone
        );
        assert_eq!(clicks.get(), 1, "已删除节点的动作不得落到当前树");
    }

    #[test]
    fn disabled_controls_reject_action_requests_and_primary_actions() {
        let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut tree = UiTree::new(Box::new(ClickWidget {
            rect: Rect::ZERO,
            clicks: std::rc::Rc::clone(&clicks),
            disabled: true,
        }));
        let (update, map) = to_tree_update_with_map(tree.snapshot());
        let target = map.accesskit_of("click").expect("无障碍节点 id");
        let node = update
            .nodes
            .iter()
            .find(|(id, _)| *id == target)
            .map(|(_, node)| node)
            .expect("disabled widget node");
        assert!(node.is_disabled());
        assert!(!node.supports_action(Action::Click));
        assert_eq!(
            map.primary_action_of("click"),
            None,
            "禁用控件不得被记录默认激活动作"
        );

        let request = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: target,
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Ignored
        );
        assert_eq!(clicks.get(), 0);
    }

    /// 真实控件的 AccessKit `Click` 必须回派成声明的主激活动作。
    #[test]
    fn accesskit_click_uses_the_nodes_declared_primary_action() {
        let dismissals = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut tree = UiTree::new(Box::new(DismissWidget {
            rect: Rect::ZERO,
            dismissals: std::rc::Rc::clone(&dismissals),
        }));
        let (_, map) = to_tree_update_with_map(tree.snapshot());
        assert_eq!(map.primary_action_of("dismiss"), Some("dismiss"));
        let request = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: map.accesskit_of("dismiss").unwrap(),
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Applied
        );
        assert_eq!(dismissals.get(), 1);
    }

    /// 合成节点即使声明了候选动作，也不得被主激活动作改写。
    ///
    /// 表格行、菜单标题等虚拟节点依赖父容器把 `click` 翻译成带 index 的
    /// `select_row` / `open`；平台层若先改成 `dismiss` 就会丢参数或投错动作。
    struct VirtualDismissWidget {
        rect: Rect,
        activations: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl y901_ui::Widget for VirtualDismissWidget {
        fn id(&self) -> &str {
            "virt"
        }

        fn measure(
            &mut self,
            _metrics: &dyn y901_ui::TextMetrics,
            constraints: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            constraints.constrain(y901_ui::Size::new(10.0, 10.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> y901_ui::EventResult {
            if matches!(event, UiEvent::Action { name, .. } if name == "virtual_activated") {
                self.activations.set(self.activations.get() + 1);
                y901_ui::EventResult::Handled
            } else {
                y901_ui::EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default().exposed(true)
        }

        fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
            vec![NodeInfo {
                id: "virt#row0".to_string(),
                role: UiRole("list_item"),
                rect: self.rect,
                focused: false,
                semantics: Semantics::default()
                    .exposed(true)
                    .label("row")
                    .action("dismiss"),
                active_descendant: None,
                children: Vec::new(),
            }]
        }

        fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
            (target == "virt#row0").then(|| self.id().to_string())
        }

        fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
            if target == "virt#row0"
                && matches!(event, UiEvent::Action { name, .. } if name == "click")
            {
                Some(UiEvent::Action {
                    name: "virtual_activated".to_string(),
                    args: y901_ui::json::Json::obj(),
                })
            } else {
                None
            }
        }
    }

    #[test]
    fn virtual_nodes_keep_generic_click_for_parent_translation() {
        let activations = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut tree = UiTree::new(Box::new(VirtualDismissWidget {
            rect: Rect::ZERO,
            activations: std::rc::Rc::clone(&activations),
        }));
        let (_, map) = to_tree_update_with_map(tree.snapshot());
        let request = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: map.accesskit_of("virt#row0").unwrap(),
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Applied
        );
        assert_eq!(activations.get(), 1, "虚拟节点必须保留 click，由父控件翻译");
    }

    #[test]
    fn popup_subtree_is_reachable_and_actionable() {
        // `UiTree::snapshot()` 把浮层（菜单/下拉/对话框）作为**根节点的最后几个孩子**
        // 追加进来（绘制顺序）。读屏器必须能走到菜单项 —— 否则"键盘能开菜单，
        // 读屏器却念不到里面有什么"。
        let mut root = node("window", "window");
        root.children.push(node("save-btn", "button"));
        let mut menu = node("menu", "list");
        menu.children.push(node("item-a", "list_item"));
        menu.children.push(node("item-b", "list_item"));
        root.children.push(menu);

        let (update, map) = to_tree_update_with_map(root);
        assert_eq!(update.nodes.len(), 5, "窗口 + 按钮 + 菜单 + 两个菜单项");
        for expect in ["window", "save-btn", "menu", "item-a", "item-b"] {
            let id = map.accesskit_of(expect).expect("每个节点都要有 id");
            assert_eq!(map.y901_of(id), Some(expect));
        }
        // 菜单项必须是 AccessKit 树里的真实节点（能接收 Click），不是只有 id。
        let item_a = map.accesskit_of("item-a").unwrap();
        let node_a = update
            .nodes
            .iter()
            .find(|(id, _)| *id == item_a)
            .map(|(_, n)| n)
            .expect("菜单项节点");
        assert_eq!(node_a.role(), Role::ListItem);
    }

    #[test]
    fn popup_item_ids_are_stable_when_the_menu_is_rebuilt() {
        // 每帧重建整棵树（平台层就是这么做的）时，同一个菜单项的 `NodeId` 不能变；
        // 否则读屏器缓存的"当前菜单项"会在每一帧失效。
        fn menu_with(items: &[&str]) -> NodeInfo {
            let mut root = node("window", "window");
            let mut menu = node("menu", "list");
            for id in items {
                menu.children.push(node(id, "list_item"));
            }
            root.children.push(menu);
            root
        }
        let (_, before) = to_tree_update_with_map(menu_with(&["a", "b", "c"]));
        let (_, after) = to_tree_update_with_map(menu_with(&["a", "b", "c"]));
        for id in ["a", "b", "c"] {
            assert_eq!(before.accesskit_of(id), after.accesskit_of(id));
        }
    }

    #[test]
    fn fnv1a_matches_known_values() {
        // 固定向量：换了算法就会在这里红，提醒"NodeId 不是随便能改的"——
        // 改了等于把所有平台侧的节点缓存一次性作废。
        assert_eq!(fnv1a64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64("a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64("foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn sensitive_values_are_masked_in_accesskit() {
        // AccessKit 是 Windows(Linux) 的默认无障碍出口：`sensitive` 节点
        // 不能把明文或原数值交给 UIA / AT-SPI，否则控件层打码形同虚设。
        let mut root = node("root", "window");
        let mut password = node("pw", "text_input");
        password.semantics = password
            .semantics
            .value("hunter2")
            .description("hunter2 is the password")
            .sensitive(true);
        let mut token_slider = node("token-slider", "slider");
        token_slider.semantics = token_slider
            .semantics
            .value("0.75")
            .value_range(0.0, 1.0)
            .value_step(0.05)
            .sensitive(true);
        root.children.push(password);
        root.children.push(token_slider);

        let (update, map) = to_tree_update_with_map(root);
        let password = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("pw"))
            .map(|(_, n)| n)
            .expect("密码节点");
        assert_eq!(password.value(), Some(SENSITIVE_VALUE_PLACEHOLDER));
        assert_eq!(
            password.description(),
            Some(SENSITIVE_VALUE_PLACEHOLDER),
            "敏感描述必须与值使用同一脱敏出口"
        );
        assert_eq!(password.numeric_value(), None);

        let slider = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("token-slider"))
            .map(|(_, n)| n)
            .expect("敏感滑杆");
        assert_eq!(slider.value(), Some(SENSITIVE_VALUE_PLACEHOLDER));
        assert_eq!(
            slider.numeric_value(),
            None,
            "原始数值绝不能经 numeric_value 泄漏"
        );
        assert_eq!(slider.min_numeric_value(), Some(0.0));
        assert_eq!(slider.max_numeric_value(), Some(1.0));
        assert_eq!(slider.numeric_value_step(), Some(0.05));

        let dump = format!("{update:?}");
        assert!(!dump.contains("hunter2"), "明文进了 AccessKit：{dump}");
        assert!(
            !dump.contains("is the password"),
            "敏感描述进了 AccessKit：{dump}"
        );
        assert!(!dump.contains("0.75"), "敏感数值进了 AccessKit：{dump}");
    }

    #[test]
    fn non_sensitive_values_keep_numeric_and_text_forms() {
        let mut root = node("root", "window");
        let mut slider = node("volume", "slider");
        slider.semantics = slider.semantics.value("0.5").value_range(0.0, 1.0);
        root.children.push(slider);

        let (update, map) = to_tree_update_with_map(root);
        let slider = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("volume"))
            .map(|(_, n)| n)
            .expect("滑杆");
        assert_eq!(slider.value(), Some("0.5"));
        assert_eq!(slider.numeric_value(), Some(0.5));
    }

    #[test]
    fn empty_text_input_still_exposes_an_empty_value() {
        let mut root = node("root", "window");
        let mut input = node("input", "text_input");
        input.semantics = input.semantics.exposed(true).label("备注");
        root.children.push(input);

        let (update, map) = to_tree_update_with_map(root);
        let input = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("input"))
            .map(|(_, n)| n)
            .expect("空文本框节点");
        assert_eq!(
            input.value(),
            Some(""),
            "空 TextInput 必须保留 ValuePattern"
        );
        assert_eq!(input.numeric_value(), None);
    }

    #[test]
    fn empty_static_label_does_not_expose_a_value() {
        let mut root = node("root", "window");
        let mut label = node("label", "text");
        label.semantics = label.semantics.exposed(true).label("说明");
        root.children.push(label);

        let (update, map) = to_tree_update_with_map(root);
        let label = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("label"))
            .map(|(_, n)| n)
            .expect("静态文本节点");
        assert_eq!(label.value(), None, "静态文本的空值不应伪装成可编辑值");
    }

    #[test]
    fn empty_sensitive_input_does_not_expose_the_mask_placeholder() {
        let mut root = node("root", "window");
        let mut input = node("pw", "text_input");
        input.semantics = input.semantics.exposed(true).sensitive(true);
        root.children.push(input);

        let (update, map) = to_tree_update_with_map(root);
        let input = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("pw"))
            .map(|(_, n)| n)
            .expect("空密码框节点");
        assert_eq!(input.value(), Some(""));
        assert!(!format!("{update:?}").contains(SENSITIVE_VALUE_PLACEHOLDER));
    }

    type RecordedSelections = std::rc::Rc<std::cell::RefCell<Vec<(usize, usize)>>>;

    struct TextSelectionProbe {
        rect: Rect,
        selections: RecordedSelections,
    }

    impl y901_ui::Widget for TextSelectionProbe {
        fn id(&self) -> &str {
            "editor"
        }

        fn role(&self) -> UiRole {
            UiRole("text_input")
        }

        fn measure(
            &mut self,
            _metrics: &dyn y901_ui::TextMetrics,
            constraints: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            constraints.constrain(y901_ui::Size::new(20.0, 10.0))
        }

        fn arrange(
            &mut self,
            rect: Rect,
            _metrics: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut y901_ui::EventCtx, event: &UiEvent) -> y901_ui::EventResult {
            if let UiEvent::SetTextSelection { anchor, focus } = event {
                self.selections.borrow_mut().push((*anchor, *focus));
                y901_ui::EventResult::Handled
            } else {
                y901_ui::EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn semantics(&self) -> Semantics {
            // "e" + U+0301 是一个字素（3 字节），"x" 是第二个（1 字节）。
            Semantics::default()
                .exposed(true)
                .value("e\u{0301}x")
                .text_selection(0, 3)
        }
    }

    fn text_selection_tree() -> (UiTree, NodeIdMap, RecordedSelections) {
        let selections = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let tree = UiTree::new(Box::new(TextSelectionProbe {
            rect: Rect::ZERO,
            selections: std::rc::Rc::clone(&selections),
        }));
        let (_, map) = to_tree_update_with_map(tree.snapshot());
        (tree, map, selections)
    }

    #[test]
    fn text_selection_exports_a_text_run_and_round_trips_byte_offsets() {
        let (mut tree, map, selections) = text_selection_tree();
        let (update, _) = to_tree_update_with_map(tree.snapshot());
        let owner = map.accesskit_of("editor").expect("文本控件节点");
        let owner_node = update
            .nodes
            .iter()
            .find(|(id, _)| *id == owner)
            .map(|(_, n)| n)
            .expect("文本控件节点必须存在");
        assert_eq!(owner_node.role(), Role::TextInput);
        assert!(
            owner_node.supports_action(Action::SetTextSelection),
            "文本控件必须声明可设置选区"
        );

        let selection = owner_node.text_selection().expect("必须导出选区");
        assert_eq!(
            selection.anchor.node, selection.focus.node,
            "单 run 文本控件的锚点与焦点必须指向同一个 TextRun"
        );
        assert_ne!(selection.anchor.node, owner);
        assert_eq!(selection.anchor.character_index, 0);
        assert_eq!(
            selection.focus.character_index, 1,
            "字节 3 是第二个字素的起点"
        );

        let run = update
            .nodes
            .iter()
            .find(|(id, _)| *id == selection.anchor.node)
            .map(|(_, n)| n)
            .expect("TextRun 子节点必须存在");
        assert_eq!(run.role(), Role::TextRun);
        assert_eq!(run.value(), Some("e\u{0301}x"));
        assert_eq!(
            run.character_lengths(),
            &[3u8, 1],
            "character_lengths 必须按字素报告 UTF-8 字节长度"
        );
        assert_eq!(
            run.character_lengths()
                .iter()
                .map(|&n| n as usize)
                .sum::<usize>(),
            "e\u{0301}x".len(),
            "长度总和必须等于 value 的字节数"
        );

        // 平台把 anchor=0 / focus=1（字符索引）发回来 → 控件收到字节 0 / 3。
        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: accesskit::TreeId::ROOT,
            target_node: owner,
            data: Some(ActionData::SetTextSelection(TextSelection {
                anchor: TextPosition {
                    node: selection.anchor.node,
                    character_index: 0,
                },
                focus: TextPosition {
                    node: selection.anchor.node,
                    character_index: 1,
                },
            })),
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Applied
        );
        assert_eq!(&*selections.borrow(), &[(0, 3)]);

        // 平台也可能直接把 TextRun 当作动作目标；仍应回派给拥有的控件。
        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: accesskit::TreeId::ROOT,
            target_node: selection.anchor.node,
            data: Some(ActionData::SetTextSelection(TextSelection {
                anchor: TextPosition {
                    node: selection.anchor.node,
                    character_index: 2,
                },
                focus: TextPosition {
                    node: selection.anchor.node,
                    character_index: 2,
                },
            })),
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Applied
        );
        assert_eq!(&*selections.borrow(), &[(0, 3), (4, 4)]);
    }

    #[test]
    fn sensitive_text_selection_is_not_exported() {
        let mut root = node("root", "window");
        let mut password = node("pw", "text_input");
        password.semantics = password
            .semantics
            .value("correct horse")
            .sensitive(true)
            .text_selection(1, 3);
        root.children.push(password);

        let (update, map) = to_tree_update_with_map(root);
        assert!(
            !update.nodes.iter().any(|(_, n)| n.role() == Role::TextRun),
            "敏感文本不得生成 TextRun"
        );
        let password = update
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == map.accesskit_of("pw"))
            .map(|(_, n)| n)
            .expect("密码节点");
        assert!(password.text_selection().is_none());
        assert!(!password.supports_action(Action::SetTextSelection));
        let dump = format!("{update:?}");
        assert!(!dump.contains("correct horse"));
        assert!(!dump.contains("text_selection: Some"));
    }

    #[test]
    fn text_run_ids_and_selection_are_stable_across_rebuilds() {
        let (tree, map, _) = text_selection_tree();
        let owner = map.accesskit_of("editor").unwrap();
        let first = to_tree_update(tree.snapshot());
        let second = to_tree_update(tree.snapshot());

        fn selection_of(update: &TreeUpdate, owner: NodeId) -> TextSelection {
            update
                .nodes
                .iter()
                .find(|(id, _)| *id == owner)
                .and_then(|(_, n)| n.text_selection().copied())
                .expect("文本控件必须导出选区")
        }

        let a = selection_of(&first, owner);
        let b = selection_of(&second, owner);
        assert_eq!(a, b, "每帧重建不能让读屏器缓存的 TextRun/选区失效");
        assert_eq!(a.anchor.node, b.focus.node);
    }

    #[test]
    fn empty_text_input_exports_an_empty_text_run() {
        let mut root = node("root", "window");
        let mut input = node("input", "text_input");
        input.semantics = input.semantics.value("").text_selection(0, 0);
        root.children.push(input);

        let (update, map) = to_tree_update_with_map(root);
        let owner = map.accesskit_of("input").unwrap();
        let owner_node = update
            .nodes
            .iter()
            .find(|(id, _)| *id == owner)
            .map(|(_, n)| n)
            .unwrap();
        let selection = owner_node.text_selection().expect("空文本也要有光标位置");
        let run = update
            .nodes
            .iter()
            .find(|(id, _)| *id == selection.anchor.node)
            .map(|(_, n)| n)
            .expect("空文本 TextRun");
        assert_eq!(run.role(), Role::TextRun);
        assert_eq!(run.value(), Some(""));
        assert!(run.character_lengths().is_empty());
    }

    #[test]
    fn malformed_text_selection_actions_fail_closed() {
        let (mut tree, map, selections) = text_selection_tree();
        let owner = map.accesskit_of("editor").unwrap();

        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: accesskit::TreeId::ROOT,
            target_node: owner,
            data: None,
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Unsupported
        );

        let request = ActionRequest {
            action: Action::SetTextSelection,
            target_tree: accesskit::TreeId::ROOT,
            target_node: owner,
            data: Some(ActionData::SetTextSelection(TextSelection {
                anchor: TextPosition {
                    node: owner,
                    character_index: 0,
                },
                focus: TextPosition {
                    node: owner,
                    character_index: 1,
                },
            })),
        };
        assert_eq!(
            dispatch_action_request(&mut tree, &map, &request),
            A11yActionOutcome::Unsupported,
            "位置必须指向 TextRun，而不是控件节点"
        );
        assert!(selections.borrow().is_empty());
    }

    #[test]
    fn level_is_one_based_in_semantics_and_aria_but_zero_based_in_accesskit() {
        let mut root = node("root", "tree");
        root.semantics = root.semantics.exposed(true).label("Files");
        let mut first = node("first", "tree_item");
        first.semantics = first.semantics.exposed(true).label("First").level(1);
        let mut second = node("second", "tree_item");
        second.semantics = second.semantics.exposed(true).label("Second").level(2);
        root.children.push(first);
        root.children.push(second);

        let update = to_tree_update(root.clone());
        let accesskit_level = |label: &str| {
            update
                .nodes
                .iter()
                .find(|(_, n)| n.role() == Role::TreeItem && n.label() == Some(label))
                .map(|(_, n)| n.level())
                .expect("tree item node")
        };
        assert_eq!(
            accesskit_level("First"),
            Some(0),
            "Semantics::level(1) 必须映射为 AccessKit 的 0-based 0"
        );
        assert_eq!(
            accesskit_level("Second"),
            Some(1),
            "Semantics::level(2) 必须映射为 AccessKit 的 0-based 1"
        );

        let aria_tree = aria::to_aria_tree(&root).expect("aria tree");
        let aria_item = |label: &str| {
            aria_tree
                .children
                .iter()
                .find(|n| n.role == "treeitem" && n.attr("aria-label") == Some(label))
                .expect("aria tree item")
        };
        assert_eq!(
            aria_item("First").attr("aria-level"),
            Some("1"),
            "ARIA aria-level 保持 WAI-ARIA 的 1-based"
        );
        assert_eq!(aria_item("Second").attr("aria-level"), Some("2"));
    }
}
