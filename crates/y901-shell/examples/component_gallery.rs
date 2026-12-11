//! 组件画廊：集中演示此前没有独立原生示例的六个组件。
//!
//! 覆盖 `MenuBar`、`RadioGroup`、`TooltipHost`、`ScrollView`、`SplitView` 与
//! `ContextMenu`。菜单动作会回写到状态栏；右键区域只接受 `ContextMenu`，
//! 不会拦截左侧表单与滚动区的输入。
//!
//! 运行：`cargo run -p y901-shell --example component_gallery`

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Command, Edges, Flex, FlexItem, Json, Role, Stack, State, Theme, UiTree};
use y901_widgets::style::WidgetStyle;
use y901_widgets::{
    Button, ContextMenu, MenuBar, MenuEntry, RadioGroup, ScrollView, SplitView, TextLabel,
    TooltipHost,
};

struct Gallery;

impl Host for Gallery {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, command: Command) -> bool {
        let Command::App { name, args } = command else {
            return false;
        };
        if !name.starts_with("gallery.menu.") {
            return false;
        }
        let picked = args
            .get("label")
            .and_then(Json::as_str)
            .unwrap_or("未知菜单项");
        if let Some(bar) = tree.node_as_mut::<MenuBar>("gallery.menu") {
            bar.clear_open_state();
        }
        if let Some(status) = tree.node_as_mut::<TextLabel>("gallery.status") {
            status.set_text(format!("菜单动作：{picked}"));
        }
        true
    }
}

fn log_feed(theme: &Theme) -> Flex {
    let muted = theme.muted_text_color();
    let mut feed = Flex::column("gallery.feed")
        .gap(6.0)
        .padding(Edges::all(8.0));
    for i in 1..=28 {
        feed = feed.push(Box::new(
            TextLabel::new(
                format!("gallery.log.{i:02}"),
                format!("{i:02}  ScrollView 内容行：滚轮、方向键或拖动滚动条。"),
            )
            .size(13.0)
            .color(muted),
        ));
    }
    feed
}

fn context_zone(theme: &Theme) -> Stack {
    let fg = theme.style(Role::TEXT, State::Normal).fg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let muted = theme.muted_text_color();

    let zone = Flex::column("gallery.context.zone")
        .background(card)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(12.0))
        .gap(6.0)
        .push(Box::new(
            TextLabel::new("gallery.context.title", "右键菜单区域")
                .size(14.0)
                .bold()
                .color(fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "gallery.context.hint",
                "在此区域内右键，菜单会在指针处弹出。",
            )
            .size(12.0)
            .color(muted),
        ));

    Stack::new("gallery.context")
        .push(Box::new(zone))
        .push(Box::new(
            ContextMenu::new(
                "gallery.context.menu",
                vec!["复制".into(), "粘贴".into(), "删除".into()],
            )
            .label("编辑操作")
            .on_select(|index, label| {
                eprintln!("[component_gallery] context menu select: {index} / {label}");
            }),
        ))
        .flex_item(FlexItem {
            width: y901_ui::widget::Dimension::Flex(1.0),
            height: y901_ui::widget::Dimension::Px(108.0),
            ..FlexItem::NO_LIMITS
        })
}

fn build() -> UiTree {
    let theme = Theme::DARK;
    let panel = theme.style(Role::PANEL, State::Normal).bg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let menu = MenuBar::new("gallery.menu")
        .label("组件画廊菜单")
        .menu(MenuEntry::new(
            "文件",
            vec!["新建".into(), "打开".into(), "退出".into()],
            "gallery.menu.file",
        ))
        .menu(MenuEntry::new(
            "编辑",
            vec!["撤销".into(), "重做".into(), "查找".into()],
            "gallery.menu.edit",
        ))
        .menu(MenuEntry::new(
            "视图",
            vec!["放大".into(), "缩小".into(), "恢复".into()],
            "gallery.menu.view",
        ));

    let choices = RadioGroup::new(
        "gallery.radio",
        vec!["跟随系统".into(), "浅色".into(), "深色".into()],
        Some(2),
    )
    .label("界面主题")
    .change_command(Command::app("gallery.theme", Json::Null));

    let tooltip = TooltipHost::new(
        "gallery.tooltip",
        Box::new(
            Button::new("gallery.tooltip.button", "悬停查看提示")
                .style(WidgetStyle::secondary_button(&theme)),
        ),
        "500ms 后出现的 TooltipHost",
    );

    let sidebar = Flex::column("gallery.sidebar")
        .background(card)
        .radius(8.0)
        .padding(Edges::all(16.0))
        .gap(14.0)
        .push(Box::new(
            TextLabel::new("gallery.sidebar.title", "覆盖组件")
                .size(16.0)
                .bold()
                .color(fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "gallery.sidebar.note",
                "RadioGroup 支持方向键；TooltipHost 在悬停或聚焦后计时。",
            )
            .size(12.0)
            .color(muted),
        ))
        .push(Box::new(choices))
        .push(Box::new(tooltip));

    let scroll = ScrollView::new("gallery.scroll", Box::new(log_feed(&theme)))
        .label("组件画廊日志")
        .flex_item(FlexItem::fill());

    let detail = Flex::column("gallery.detail")
        .background(card)
        .radius(8.0)
        .padding(Edges::all(16.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("gallery.detail.title", "ScrollView + ContextMenu")
                .size(16.0)
                .bold()
                .color(fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "gallery.detail.note",
                "日志区可滚动；下方是独立的右键命中区。",
            )
            .size(12.0)
            .color(muted),
        ))
        .push(Box::new(scroll))
        .push(Box::new(context_zone(&theme)));

    let split = SplitView::horizontal("gallery.split", Box::new(sidebar), Box::new(detail))
        .label("组件画廊分栏")
        .ratio(0.34)
        .min_sizes(220.0, 420.0)
        .flex_item(FlexItem::fill());

    let status = Flex::row("gallery.status-row")
        .padding(Edges {
            left: 16.0,
            right: 16.0,
            top: 8.0,
            bottom: 8.0,
        })
        .push(Box::new(
            TextLabel::new(
                "gallery.status",
                "拖动中间分隔条；键盘 Home/End 与方向键也能调整比例。",
            )
            .size(12.0)
            .color(muted),
        ));

    let root = Flex::column("gallery.root")
        .background(panel)
        .push(Box::new(menu))
        .push(Box::new(split))
        .push(Box::new(status));

    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(Box::new(Gallery), Box::new(build), Options::sized(960, 680))
}
