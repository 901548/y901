//! **端到端示例应用**：把多个控件组合成一个真实界面，作为验收靶子。
//!
//! 为什么需要它：到 0.5.1 为止各条验收是**散的** —— 像素、无障碍、键盘、性能各测一块，
//! 但从没有验证过"一个真实应用能同时满足它们"。组合态才是 bug 的高发区：
//! 表格在滚动容器里、编辑区在它下面、弹层盖在上面、搜索框过滤列表……
//!
//! 结构（自下而上）：
//!
//! ```text
//! 顶栏：标题 + 搜索框(TextInput) + 保存按钮
//! 主体：左侧消息列表(VerticalList) | 右侧明细表(Table，可排序)
//! 底部：状态行(TextLabel) + 优先级下拉(ComboBox)
//! ```
//!
//! 示例与测试**共用这一份**（`examples/app_demo.rs` 跑窗口，`tests/app_demo_smoke.rs`
//! 用合成事件驱动），避免"示例里能跑、测试里没有"。

use y901_ui::{Align, Color, Command, Edges, Flex, FlexItem, Json, Role, State, Theme, UiTree};
use y901_widgets::{Button, ComboBox, TextInput, TextLabel, TreeItem, TreeView, VerticalList};

/// 示例命令名（`Host::command` 按它分派）。
pub const CMD_SAVE: &str = "app.save";
/// 状态行的节点 id。
pub const STATUS_ID: &str = "status";
/// 搜索框的节点 id。
pub const SEARCH_ID: &str = "search";

/// 应用状态（示例与测试共用）。
#[derive(Default)]
pub struct AppState {
    /// 已保存次数。
    pub saves: u32,
    /// 搜索词（空 = 不过滤）。
    pub query: String,
}

fn status_text(state: &AppState) -> String {
    if state.query.is_empty() {
        format!("已保存 {} 次", state.saves)
    } else {
        format!("已保存 {} 次 · 过滤「{}」", state.saves, state.query)
    }
}

/// 构建界面（**同一份**给示例与测试）。
pub fn build() -> UiTree {
    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    // ---- 顶栏 ----
    let top = Flex::row("top")
        .gap(12.0)
        .align(Align::Center)
        .flex_item(FlexItem::height(44.0))
        .push(Box::new(
            TextLabel::new("title", "工单面板")
                .size(18.0)
                .color(fg)
                .flex_item(FlexItem::width(120.0)),
        ))
        .push(Box::new(
            TextInput::new(SEARCH_ID)
                .label("搜索")
                .placeholder("输入关键字…")
                .flex_item(FlexItem::width(220.0)),
        ))
        .push(Box::new(
            Button::new("save", "保存")
                .on_click(CMD_SAVE, Json::obj())
                .flex_item(FlexItem::width(80.0)),
        ));

    // ---- 左侧消息列表 ----
    let mut inbox = VerticalList::new("inbox").label("收件箱");
    for i in 1..=6 {
        inbox = inbox.push(Box::new(
            TextLabel::new(format!("msg-{i}"), format!("消息 {i}：待处理"))
                .color(fg)
                .flex_item(FlexItem::height(40.0)),
        ));
    }
    let left = Flex::column("left")
        .gap(6.0)
        .flex_item(FlexItem::width(240.0))
        .background(card_bg)
        .radius(6.0)
        .padding(Edges::all(12.0))
        .push(Box::new(
            TextLabel::new("inbox-title", "收件箱")
                .color(muted)
                .flex_item(FlexItem::height(20.0)),
        ))
        .push(Box::new(inbox));

    // ---- 右侧树（演示"层级 + 键盘"组合态）----
    let tree = TreeView::new(
        "tree",
        vec![
            TreeItem::branch("服务", vec![TreeItem::leaf("网关"), TreeItem::leaf("存储")]),
            TreeItem::leaf("告警"),
        ],
    )
    .label("资源树")
    .flex_item(FlexItem::width(220.0));

    let body = Flex::row("body")
        .gap(12.0)
        .flex_item(FlexItem::fill())
        .push(Box::new(left))
        .push(Box::new(tree));

    // ---- 底部 ----
    let bottom = Flex::row("bottom")
        .gap(12.0)
        .align(Align::Center)
        .flex_item(FlexItem::height(36.0))
        .push(Box::new(
            TextLabel::new(STATUS_ID, "已保存 0 次")
                .color(muted)
                .flex_item(FlexItem::fill()),
        ))
        .push(Box::new(
            ComboBox::new("priority", vec!["低", "中", "高"])
                .label("优先级")
                .flex_item(FlexItem::width(140.0)),
        ));

    UiTree::new(Box::new(
        Flex::column("root")
            .gap(12.0)
            .background(panel_bg)
            .padding(Edges::all(16.0))
            .push(Box::new(top))
            .push(Box::new(body))
            .push(Box::new(bottom)),
    ))
}

/// 处理命令：让示例与测试看到**同一套**副作用。
///
/// 返回 `true` 表示已处理（runtime 据此决定是否需要重绘）。
pub fn handle_command(tree: &mut UiTree, state: &mut AppState, cmd: &Command) -> bool {
    let Command::App { name, .. } = cmd else {
        return false;
    };
    match name.as_str() {
        CMD_SAVE => {
            state.saves += 1;
            if let Some(status) = tree.node_as_mut::<TextLabel>(STATUS_ID) {
                status.set_text(status_text(state));
            }
            tree.invalidate_all();
            true
        }
        _ => false,
    }
}

/// 由搜索框内容更新状态并刷新状态行（示例与测试共用）。
pub fn sync_query(tree: &mut UiTree, state: &mut AppState) {
    let text = tree
        .node_as_mut::<TextInput>(SEARCH_ID)
        .map(|w| w.text().to_string())
        .unwrap_or_default();
    if text == state.query {
        return;
    }
    state.query = text;
    if let Some(status) = tree.node_as_mut::<TextLabel>(STATUS_ID) {
        status.set_text(status_text(state));
    }
    tree.invalidate_all();
}

/// 示例窗口选项。
pub fn options() -> y901_runtime::Options {
    y901_runtime::Options {
        title: "Y901 工单面板".to_string(),
        width: 820,
        height: 460,
        ..Default::default()
    }
}

/// 供示例用的 `Host` 包装（把命令转给 [`handle_command`]）。
#[derive(Default)]
pub struct Host {
    /// 应用状态。
    pub state: AppState,
}

impl y901_runtime::Host for Host {
    fn idle(&mut self, tree: &mut UiTree) {
        sync_query(tree, &mut self.state);
    }

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        handle_command(tree, &mut self.state, &cmd)
    }
}

// 保持 `Color` 被引用（主题色在示例里由 `Theme` 取，避免未使用导入警告）。
#[allow(dead_code)]
fn _witness_color() -> Color {
    Color::TRANSPARENT
}
