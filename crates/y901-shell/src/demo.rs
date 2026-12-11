//! 演示页面：**桌面示例与 wasm 共用同一份 UI**。
//!
//! 从 `examples/static_page.rs` 原样提取，目的是让
//! ① 示例不再自己维护一份页面；
//! ② `docs/WASM.md` §5 的"帧哈希跨后端对拍"有**同一个 UI 源**。

use y901_ui::theme::Theme;
use y901_ui::widget::Dimension;
use y901_ui::{
    Align, Color, Command, Edges, Flex, FlexItem, Json, Justify, Key, Role, Shortcut, State, UiTree,
};
use y901_widgets::style::WidgetStyle;
use y901_widgets::table::{Table, TableColumn};
#[cfg(target_arch = "wasm32")]
use y901_widgets::TextArea;
use y901_widgets::{Button, TextInput, TextLabel};
/// 构建演示页面（桌面示例与 wasm 页面共用同一份 UI）。
pub fn build_demo_page() -> UiTree {
    let theme = Theme::DARK;
    // wasm 演示页直接接到浏览器剪贴板；宿主单测仍走 NullClipboard，
    // 避免在 Linux CI 上为每个测试页启动 X11 selection 线程。
    #[cfg(target_arch = "wasm32")]
    let clipboard = Some(crate::WidgetClipboard::system());
    #[cfg(not(target_arch = "wasm32"))]
    let clipboard: Option<crate::WidgetClipboard> = None;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let divider = Flex::row("divider")
        .background(theme.divider_color())
        .flex_item(FlexItem::height(1.0));

    // ---- 设置卡片 ----
    let card = Flex::column("card")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        // **padding 分档（有意设计，不是遗漏）**：
        //   16 = 密集列表（历史/行表）
        //   20 = 常规卡片
        //   24 = 页面边距
        // 不同层级用不同节奏；不要为了"统一"而抹平层级差异。
        .padding(Edges::all(20.0))
        .gap(12.0)
        .push(Box::new(form_row(
            "user",
            "用户名",
            "admin",
            FlexItem {
                width: Dimension::Flex(1.0),
                height: Dimension::Px(32.0),
                ..FlexItem::NO_LIMITS
            },
            clipboard.as_ref(),
            &theme,
            text_fg,
        )))
        .push(Box::new(form_row(
            "pass",
            "密码",
            "••••••••",
            FlexItem {
                width: Dimension::Flex(1.0),
                height: Dimension::Px(32.0),
                ..FlexItem::NO_LIMITS
            },
            clipboard.as_ref(),
            &theme,
            text_fg,
        )))
        .push(Box::new(form_row(
            "port",
            "端口",
            "8080",
            FlexItem::fixed(100.0, 32.0),
            clipboard.as_ref(),
            &theme,
            text_fg,
        )))
        .push(Box::new(
            Flex::row("actions")
                .gap(8.0)
                .justify(Justify::End)
                .push(Box::new(
                    Button::new("cancel", "取消")
                        // **发命令而不是默认的 "click"**：
                        // Button 默认发 `Command::App { name: "click" }`，两个按钮无法区分。
                        .on_click("cancel", Json::Null)
                        .style(WidgetStyle::secondary_button(&theme))
                        .flex_item(FlexItem::height(32.0)),
                ))
                .push(Box::new(
                    Button::new("save", "保存")
                        .on_click("save", Json::Null)
                        .style(WidgetStyle::primary_button(&theme))
                        .flex_item(FlexItem::height(32.0)),
                )),
        ));

    // ---- 连接历史卡片（用 Table 填满下半屏）----
    let history_table = Table::new("history")
        .label("连接历史")
        .column(TableColumn::flex("时间"))
        .column(TableColumn::fixed("状态", 80.0).align(Align::Center))
        .column(TableColumn::fixed("耗时", 80.0).align(Align::End))
        .row(vec![
            "2026-11-14 10:32".to_string(),
            "成功".to_string(),
            "2.3s".to_string(),
        ])
        .row(vec![
            "2026-11-14 09:15".to_string(),
            "失败".to_string(),
            "超时".to_string(),
        ])
        .row(vec![
            "2026-11-13 18:40".to_string(),
            "成功".to_string(),
            "1.8s".to_string(),
        ])
        .selected(Some(0))
        .flex_item(FlexItem::height(32.0 + 3.0 * 28.0));

    let history = Flex::column("history-card")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(16.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("history-title", "连接历史")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(history_table));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("title", "设置")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("hint", "修改后点击保存生效")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(divider))
        .push(Box::new(card))
        .push(Box::new(history))
        // spacer：把状态文字推到底部
        .push(Box::new(Flex::row("spacer").flex_item(FlexItem {
            height: Dimension::Flex(1.0),
            ..FlexItem::NO_LIMITS
        })))
        .push(Box::new(
            TextLabel::new("status", "上次保存：2026-11-14 10:30")
                .size(12.0)
                .color(muted),
        ));

    let mut tree = UiTree::new(Box::new(root));
    tree.add_shortcut(Shortcut::ctrl(
        Key::Char('s'),
        Command::app("save", Json::Null),
    ));
    tree.add_shortcut(Shortcut::ctrl_shift(
        Key::Char('s'),
        Command::app("save-as", Json::Null),
    ));
    tree
}

/// **多行 Web IME 代理验收页**：真实 `TextArea` + 单行切换目标。
///
/// 单独成页是为了不改动 `interaction.html` 的既有焦点顺序和像素断言；
/// 页面同时挂一个单行 `TextInput`，用来验证 input/textarea 两种隐藏代理
/// 在焦点切换时不会串值、串选区或留下可见的 AXTree 节点。
#[cfg(target_arch = "wasm32")]
pub(crate) fn build_textarea_demo_page() -> UiTree {
    let theme = Theme::DARK;
    let clipboard = crate::WidgetClipboard::system();
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let note = TextArea::new("note-in")
        .label("备注")
        .with_text("第一行\n第二行")
        .with_clipboard(Box::new(clipboard.clone()))
        .flex_item(FlexItem {
            width: Dimension::Flex(1.0),
            height: Dimension::Px(160.0),
            ..FlexItem::NO_LIMITS
        });
    let after = TextInput::new("after-in")
        .label("切换目标")
        .with_text("tail")
        .with_clipboard(Box::new(clipboard))
        .flex_item(FlexItem::fixed(220.0, 32.0));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("title", "TextArea 多行 IME 代理")
                .size(22.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("hint", "点击备注框，验证换行、全选替换与单行/多行代理切换")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(note))
        .push(Box::new(after));

    UiTree::new(Box::new(root))
}

/// **无障碍验收专用页面**：普通演示页 + 一个真正的密码输入框。
///
/// 为什么不在主演示页直接开密码模式：主页面参与整页像素基线，
/// 把占位圆点换成掩码星号会改变已入库的哈希。验收页只被
/// `www/a11y.html` 使用，可以安全地放入已知明文，用来证明 ARIA 镜像
/// 与焦点代理都不会把密码原文写到 DOM / AXTree。
#[cfg(all(target_arch = "wasm32", feature = "a11y"))]
pub(crate) fn build_a11y_demo_page() -> UiTree {
    let mut tree = build_demo_page();
    if let Some(input) = tree.node_as_mut::<TextInput>("pass-in") {
        input.set_text("hunter2");
        input.set_password(true);
    }
    // 文本长度变了（8 → 7 个字符），排版表已由控件标脏；树级缓存也显式失效，
    // 避免未来把默认宽度改成随内容变化时留下旧尺寸。
    tree.mark_layout_dirty("pass-in");
    tree.invalidate("pass-in");

    // 多行敏感内容走 `TextArea` 自己的密码模式：星号换行、IME 预编辑、
    // 语义与点击命中必须同源。这里额外放一段已知明文，供 Web 验收扫描
    // 隐藏 DOM / AXTree 是否泄漏。
    let secret_note = y901_widgets::TextArea::new("secret-note")
        .label("敏感备注")
        .password(true)
        .with_text("multiline-secret-42\nsecond-line-9")
        .flex_item(FlexItem {
            width: Dimension::Flex(1.0),
            height: Dimension::Px(72.0),
            ..FlexItem::NO_LIMITS
        });
    let _ = tree.insert_node("card", 3, Box::new(secret_note));
    tree
}

/// **表单校验无障碍验收页**：required / invalid / live region / 敏感脱敏。
///
/// 独立页面不改变 `a11y.html` 的 Tab 顺序与已有 jsdom/CDP 断言。三个字段分别提供：
/// - 必填且无效（邮箱）；
/// - 必填且有效（电话）；
/// - 必填、无效且敏感（敏感密码）。
///
/// 末尾的小表格让 `aria-activedescendant` 继续穿过 `role="none"` 内容包装层，
/// 用于确认真实 Chrome AXTree 的语义节点数量、角色和活动后代没有被包装层破坏。
#[cfg(all(target_arch = "wasm32", feature = "a11y"))]
pub(crate) fn build_a11y_form_demo_page() -> UiTree {
    use y901_widgets::{FormField, Table, TableColumn};

    const SENSITIVE_SECRET: &str = "SENSITIVE_FORM_SECRET_901";

    let theme = Theme::DARK;
    let clipboard = crate::WidgetClipboard::system();
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let email = FormField::new("form.email")
        .label("邮箱")
        .required(true)
        .error("请输入邮箱")
        .child(
            TextInput::new("form.email.input")
                .placeholder("name@example.com")
                .with_clipboard(Box::new(clipboard.clone()))
                .widget_style(WidgetStyle::input_field(&theme))
                .flex_item(FlexItem::fill()),
        );
    let phone = FormField::new("form.phone")
        .label("电话")
        .required(true)
        .child(
            TextInput::new("form.phone.input")
                .with_text("13800138000")
                .with_clipboard(Box::new(clipboard.clone()))
                .widget_style(WidgetStyle::input_field(&theme))
                .flex_item(FlexItem::fill()),
        );
    let password = FormField::new("form.password")
        .label("敏感密码")
        .required(true)
        .error("敏感字段校验失败")
        .child(
            TextInput::new("form.password.input")
                .password(true)
                .with_text(SENSITIVE_SECRET)
                .with_clipboard(Box::new(clipboard))
                .widget_style(WidgetStyle::input_field(&theme))
                .flex_item(FlexItem::fill()),
        );

    let summary = Table::new("form-summary")
        .label("校验结果")
        .column(TableColumn::flex("字段"))
        .column(TableColumn::flex("状态"))
        .row(vec!["邮箱".into(), "必填 / 无效".into()])
        .row(vec!["电话".into(), "必填 / 有效".into()])
        .row(vec!["敏感密码".into(), "必填 / 脱敏".into()])
        .selected(Some(0))
        .flex_item(FlexItem::height(32.0 + 3.0 * 28.0));

    let card = Flex::column("form-card")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(20.0))
        .gap(10.0)
        .push(Box::new(email))
        .push(Box::new(phone))
        .push(Box::new(password));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(20.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("title", "表单校验无障碍验收")
                .size(22.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "hint",
                "依次聚焦邮箱 / 电话 / 敏感密码，检查 IME 焦点代理与 live region",
            )
            .size(13.0)
            .color(muted),
        ))
        .push(Box::new(card))
        .push(Box::new(summary));

    UiTree::new(Box::new(root))
}

/// **WebGL2 多纹理批次验收页**：同一实例流里交替出现图集填充与两张图片。
///
/// 为什么单独一页：普通演示页没有图片，WebGL2 永远只有单个图集批次，
/// 无法覆盖“GLES/WebGL 没有 StartInstance，每个批次必须重新上传实例切片”
/// 这条真实驱动路径。此页用两张不同颜色的 4×4 纹理夹一条纯色填充，稳定产生
/// 背景/红图/浅条/蓝图/底部绿条至少 5 个批次；2D 包用同一 UI 做截图基线。
#[cfg(target_arch = "wasm32")]
pub(crate) fn build_image_batches_demo_page() -> UiTree {
    use y901_ui::image::ImageStyle;
    use y901_widgets::image::Image;

    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let red = [220u8, 35, 35, 255].repeat(16);
    let blue = [35u8, 35, 220, 255].repeat(16);
    let batch_row = Flex::row("batch-row")
        .gap(16.0)
        .flex_item(FlexItem::height(140.0))
        .push(Box::new(
            Image::from_rgba("batch-red", 4, 4, &red)
                .label("红色批次图")
                .with_style(ImageStyle::default())
                .flex_item(FlexItem::fixed(180.0, 140.0)),
        ))
        .push(Box::new(
            Flex::row("batch-mid")
                .background(Color::from_rgb8(235, 235, 235))
                .flex_item(FlexItem::fixed(70.0, 140.0)),
        ))
        .push(Box::new(
            Image::from_rgba("batch-blue", 4, 4, &blue)
                .label("蓝色批次图")
                .with_style(ImageStyle::default())
                .flex_item(FlexItem::fixed(180.0, 140.0)),
        ));

    let input = TextInput::new("user-in")
        .label("用户名")
        .with_text("admin")
        .flex_item(FlexItem {
            width: Dimension::Flex(1.0),
            height: Dimension::Px(32.0),
            ..FlexItem::NO_LIMITS
        });

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("batch-title", "WebGL2 多纹理批次")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("batch-hint", "红图 / 纯色条 / 蓝图必须按各自实例切片绘制")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(batch_row))
        .push(Box::new(
            Flex::row("batch-bottom")
                .background(Color::from_rgb8(35, 70, 45))
                .flex_item(FlexItem::height(40.0)),
        ))
        .push(Box::new(input))
        .push(Box::new(Flex::row("batch-spacer").flex_item(FlexItem {
            height: Dimension::Flex(1.0),
            ..FlexItem::NO_LIMITS
        })))
        .push(Box::new(
            TextLabel::new("batch-status", "批次验收：红色、浅色、蓝色、底部绿色")
                .size(12.0)
                .color(muted),
        ));

    UiTree::new(Box::new(root))
}

/// **复合集合控件验收页**：TreeView + ListView 的 Web 键盘/无障碍专用页面。
///
/// 为什么不追加到普通演示页：那会改变已入库的整页像素基线；而
/// `www/collections.html` 只服务浏览器 e2e，可以安全地给两个控件稳定尺寸与已知数据。
#[cfg(all(target_arch = "wasm32", feature = "a11y"))]
pub(crate) fn build_collections_demo_page() -> UiTree {
    use y901_widgets::{ListView, TreeItem, TreeView};

    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let files = TreeView::new(
        "files",
        vec![
            TreeItem::branch(
                "src",
                vec![TreeItem::leaf("main.rs"), TreeItem::leaf("lib.rs")],
            ),
            TreeItem::leaf("README.md"),
        ],
    )
    .label("项目文件")
    .flex_item(FlexItem::fill());

    let task_labels = vec![
        "构建成功".to_string(),
        "运行测试".to_string(),
        "生成报告".to_string(),
        "清理缓存".to_string(),
    ];
    let labels_for_a11y = task_labels.clone();
    let tasks = ListView::from_strings("tasks", task_labels)
        .label("最近任务")
        .row_labeler(move |i| labels_for_a11y.get(i).cloned().unwrap_or_default())
        .flex_item(FlexItem::fill());

    let tree_card = Flex::column("files-card")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(16.0))
        .gap(12.0)
        .flex_item(FlexItem::fill())
        .push(Box::new(
            TextLabel::new("files-title", "项目文件")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(files));

    let task_card = Flex::column("tasks-card")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(16.0))
        .gap(12.0)
        .flex_item(FlexItem::fill())
        .push(Box::new(
            TextLabel::new("tasks-title", "最近任务")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(tasks));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("title", "集合控件键盘验收")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("hint", "Tab 切换控件，方向键与 Home/End 移动当前项")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(
            Flex::row("collections")
                .gap(16.0)
                .flex_item(FlexItem::fill())
                .push(Box::new(tree_card))
                .push(Box::new(task_card)),
        ));

    UiTree::new(Box::new(root))
}

/// **Tabs 验收页**：真实浏览器里的标签栏方向键 / Home / End / ARIA 活动页签。
///
/// 与 `collections.html` 分开，避免新增可聚焦控件改变已有 TreeView / ListView
/// 的 Tab 顺序；普通演示页与像素基线同样不受影响。
#[cfg(all(target_arch = "wasm32", feature = "a11y"))]
pub(crate) fn build_tabs_demo_page() -> UiTree {
    use y901_widgets::Tabs;

    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let page_colors = [
        Color::rgba(0.16, 0.34, 0.56, 1.0),
        Color::rgba(0.22, 0.48, 0.36, 1.0),
        Color::rgba(0.48, 0.30, 0.22, 1.0),
    ];
    let views = Tabs::new(
        "views",
        vec!["概览".into(), "活动".into(), "设置".into()],
        Box::new(move |index, ctx, rect, progress| {
            let color = page_colors[index.min(page_colors.len() - 1)];
            let alpha = progress.clamp(0.0, 1.0);
            ctx.fill_rect(
                rect,
                Color::rgba(color.r, color.g, color.b, color.a * alpha),
            );
        }),
    )
    .label("工作区视图")
    .flex_item(FlexItem::fill());

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("title", "标签栏键盘验收")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("hint", "Tab 聚焦标签栏，左右键循环，Home/End 跳到首尾")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(
            Flex::column("tabs-card")
                .background(card_bg)
                .radius(8.0)
                .border(theme.divider_color(), 1.0)
                .padding(Edges::all(16.0))
                .gap(12.0)
                .flex_item(FlexItem::fill())
                .push(Box::new(views)),
        ));

    UiTree::new(Box::new(root))
}

/// **组合控件验收页**：ComboBox 弹层 + MenuBar 菜单的真实键盘路径。
///
/// 专用页面避免给主演示页新增可聚焦控件，从而不改变已入库的 Tab 顺序与像素基线。
#[cfg(all(target_arch = "wasm32", feature = "a11y"))]
pub(crate) fn build_composites_demo_page() -> UiTree {
    use y901_widgets::{ComboBox, MenuBar, MenuEntry};

    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let priority = ComboBox::new("priority", vec!["低", "中", "高"])
        .label("优先级")
        .command(y901_ui::Command::app(
            "composites.priority",
            y901_ui::Json::Null,
        ))
        .flex_item(FlexItem::width(240.0));

    let menu_bar = MenuBar::new("app-menu")
        .label("应用菜单")
        .menu(MenuEntry::new(
            "文件",
            vec!["新建".into(), "打开".into()],
            "composites.menu.file",
        ))
        .menu(MenuEntry::new(
            "编辑",
            vec!["撤销".into(), "重做".into()],
            "composites.menu.edit",
        ))
        .menu(MenuEntry::new(
            "视图",
            vec!["放大".into(), "缩小".into()],
            "composites.menu.view",
        ));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("title", "组合控件键盘验收")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("hint", "Tab 聚焦，Enter 打开，方向键选择，Enter 确认")
                .size(13.0)
                .color(muted),
        ))
        .push(Box::new(
            Flex::column("composites-card")
                .background(card_bg)
                .radius(8.0)
                .border(theme.divider_color(), 1.0)
                .padding(Edges::all(16.0))
                .gap(14.0)
                .push(Box::new(
                    TextLabel::new("priority-title", "优先级")
                        .size(13.0)
                        .color(muted),
                ))
                .push(Box::new(priority))
                .push(Box::new(
                    TextLabel::new("priority-status", "优先级：未选择")
                        .size(12.0)
                        .color(muted),
                ))
                .push(Box::new(menu_bar))
                .push(Box::new(
                    TextLabel::new("menu-status", "菜单：未选择")
                        .size(12.0)
                        .color(muted),
                )),
        ));

    UiTree::new(Box::new(root))
}

/// **浮层验收页**：ContextMenu 右键菜单 + Dialog 模态焦点/按钮。
///
/// 单独成页，避免新增可聚焦控件改变已有组合控件页的 Tab 顺序。
#[cfg(all(target_arch = "wasm32", feature = "a11y"))]
pub(crate) fn build_overlays_demo_page() -> UiTree {
    use y901_ui::Stack;
    use y901_widgets::ContextMenu;

    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let context_background = Flex::column("context-copy")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(16.0))
        .gap(8.0)
        .push(Box::new(
            TextLabel::new("context-title", "右键菜单区域")
                .size(14.0)
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new("context-hint", "在此区域单击右键打开菜单")
                .size(12.0)
                .color(muted),
        ));

    let context_target = Stack::new("ctx-target")
        .flex_item(FlexItem::height(180.0))
        .push(Box::new(context_background))
        .push(Box::new(
            ContextMenu::new(
                "overlay-context",
                vec!["复制".into(), "粘贴".into(), "删除".into()],
            )
            .label("编辑操作"),
        ));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("title", "浮层键盘验收")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "hint",
                "右键菜单验证 Esc / Enter；对话框验证焦点陷阱、方向键与按钮",
            )
            .size(13.0)
            .color(muted),
        ))
        .push(Box::new(context_target))
        .push(Box::new(
            Button::new("open-dialog", "打开对话框")
                .on_click("overlays.open-dialog", Json::Null)
                .style(WidgetStyle::primary_button(&theme))
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            TextLabel::new("overlay-status", "状态：等待操作")
                .size(12.0)
                .color(muted),
        ));

    UiTree::new(Box::new(root))
}

/// **Web Tick 心跳验收页**：Spinner 与 Skeleton 都只靠 `UiEvent::Tick` 推进。
///
/// 桌面事件循环本来就会按节拍广播 Tick；Web 的 rAF 循环曾漏掉这一步，
/// 表现是动画永远停在首帧。该页不参与已有页面的 Tab 顺序或像素基线，
/// 供 `www/ticks.html` + CDP `tick` 模式验证心跳、脏区重绘与真实像素变化。
#[cfg(target_arch = "wasm32")]
pub(crate) fn build_ticks_demo_page() -> UiTree {
    use y901_widgets::{Skeleton, Spinner};

    let theme = Theme::DARK;
    let panel_bg = theme.style(Role::PANEL, State::Normal).bg;
    let card_bg = theme.style(Role::PANEL, State::Hovered).bg;
    let text_fg = theme.style(Role::TEXT, State::Normal).fg;
    let muted = theme.muted_text_color();

    let spinner = Spinner::new("tick-spinner").label("加载中").size(56.0);
    let skeleton = Skeleton::new("tick-skeleton")
        .circle(48.0)
        .text(Dimension::Px(240.0), 14.0)
        .text(Dimension::Px(180.0), 14.0)
        .gap(10.0)
        .flex_item(FlexItem::width(300.0));

    let info = Flex::column("tick-info")
        .gap(12.0)
        .flex_item(FlexItem::fill())
        .push(Box::new(
            TextLabel::new("tick-title", "正在加载")
                .size(18.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "tick-hint",
                "Spinner / Skeleton 每收到一次 UiEvent::Tick 才推进一步",
            )
            .size(13.0)
            .color(muted),
        ))
        .push(Box::new(skeleton));

    let card = Flex::row("tick-card")
        .background(card_bg)
        .radius(8.0)
        .border(theme.divider_color(), 1.0)
        .padding(Edges::all(24.0))
        .gap(24.0)
        .align(Align::Center)
        .push(Box::new(spinner))
        .push(Box::new(info));

    let root = Flex::column("root")
        .background(panel_bg)
        .padding(Edges::all(24.0))
        .gap(16.0)
        .push(Box::new(
            TextLabel::new("page-title", "Web Tick 心跳验收")
                .size(24.0)
                .bold()
                .color(text_fg),
        ))
        .push(Box::new(
            TextLabel::new(
                "page-hint",
                "rAF 按统一节拍广播 Tick，组件产生局部脏区并上屏",
            )
            .size(13.0)
            .color(muted),
        ))
        .push(Box::new(
            Flex::row("divider")
                .background(theme.divider_color())
                .flex_item(FlexItem::height(1.0)),
        ))
        .push(Box::new(card))
        .push(Box::new(Flex::row("spacer").flex_item(FlexItem::fill())))
        .push(Box::new(
            TextLabel::new(
                "tick-foot",
                "调试快照：debug.ticks / tickPeriodMs / tree.tickSubscribers",
            )
            .size(12.0)
            .color(muted),
        ));

    UiTree::new(Box::new(root))
}

/// 表单一行（标签 + 控件）。
pub(crate) fn form_row(
    id: &'static str,
    label: &'static str,
    value: &'static str,
    input_item: FlexItem,
    clipboard: Option<&crate::WidgetClipboard>,
    theme: &Theme,
    text_fg: Color,
) -> Flex {
    let label_cell = Flex::row(format!("{id}-lbl"))
        .justify(Justify::End)
        .flex_item(FlexItem::width(80.0))
        .push(Box::new(
            TextLabel::new(format!("{id}-lbl-t"), label)
                .size(14.0)
                .color(text_fg),
        ));

    let mut input = TextInput::new(format!("{id}-in"))
        .with_text(value)
        // 同一行的视觉标签只是画出来的文字；读屏器需要显式名字才会把
        // “用户名/密码/端口”关联到输入框。ARIA 镜像与桌面无障碍都读这里。
        .label(label)
        .widget_style(WidgetStyle::input_field(theme))
        .flex_item(input_item);
    if let Some(clipboard) = clipboard {
        input = input.with_clipboard(Box::new(clipboard.clone()));
    }

    Flex::row(format!("{id}-row"))
        .gap(16.0)
        .align(Align::Center)
        .push(Box::new(label_cell))
        .push(Box::new(input))
}
