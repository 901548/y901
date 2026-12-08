//! M3 产品组件综合示例：命令面板、通知队列、日期选择器和可编辑表格。
//!
//! ```text
//! cargo run -p y901-shell --example product_components
//! ```
//!
//! 快捷键：`Ctrl+K` 打开命令面板；表格 `Enter` / `F2` 进入编辑，`Esc` 取消。

#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{
    Align, Command, Edges, EventResult, Flex, FlexItem, Json, Key, Role, State, Theme, UiEvent,
    UiTree,
};
use y901_widgets::{
    Button, CommandPalette, Date, DatePicker, PaletteCommand, Table, TableColumn, TextLabel, Toast,
    ToastKind, ToastQueue,
};

const PALETTE_ID: &str = "palette";
const TOASTS_ID: &str = "toasts";
const TABLE_ID: &str = "tasks";
const DATE_ID: &str = "due-date";
const STATUS_ID: &str = "status";

const OPEN_PALETTE: &str = "demo.open-palette";
const OPEN_DATE: &str = "demo.open-date";
const TOAST_SUCCESS: &str = "demo.toast-success";
const TOAST_ERROR: &str = "demo.toast-error";
const PALETTE_SELECT: &str = "demo.palette";
const DATE_CHANGED: &str = "demo.date";
const TABLE_SELECT: &str = "demo.table-select";
const TABLE_EDIT: &str = "demo.table-edit";
const TOAST_EVENT: &str = "demo.toast-event";

#[derive(Default)]
struct ProductComponentsDemo {
    toast_seq: u64,
}

impl ProductComponentsDemo {
    fn set_status(&self, tree: &mut UiTree, text: impl Into<String>) {
        if let Some(label) = tree.node_as_mut::<TextLabel>(STATUS_ID) {
            label.set_text(text.into());
        }
        tree.mark_layout_dirty(STATUS_ID);
        tree.invalidate(STATUS_ID);
    }

    fn open_palette(&self, tree: &mut UiTree) {
        let previous = tree.focus().map(str::to_string);
        let Some(palette) = tree.node_as_mut::<CommandPalette>(PALETTE_ID) else {
            return;
        };
        if palette.is_open() {
            return;
        }
        palette.open();
        if let Some(previous) = previous {
            palette.set_return_focus(previous);
        }
        tree.request_layout();
        tree.invalidate_all();
        let _ = tree.set_focus(Some(PALETTE_ID.to_string()));
    }

    fn open_date_picker(&self, tree: &mut UiTree) {
        let Some(picker) = tree.node_as_mut::<DatePicker>(DATE_ID) else {
            return;
        };
        if picker.open() {
            tree.request_layout();
            tree.invalidate_all();
            let _ = tree.set_focus(Some(DATE_ID.to_string()));
        }
    }

    fn push_toast(&mut self, tree: &mut UiTree, kind: ToastKind, message: impl Into<String>) {
        self.toast_seq += 1;
        let mut toast =
            Toast::with_message(format!("demo-toast-{}", self.toast_seq), message).kind(kind);
        if kind == ToastKind::Error {
            toast = toast
                .action("重试", Command::app("demo.retry", Json::Null))
                .manual_close(true)
                .timeout(std::time::Duration::from_secs(8));
        }
        if let Some(queue) = tree.node_as_mut::<ToastQueue>(TOASTS_ID) {
            queue.push(toast);
        }
        tree.request_layout();
        tree.invalidate(TOASTS_ID);
    }

    fn handle_palette(&mut self, tree: &mut UiTree, id: &str, query: &str) {
        match id {
            "palette.new-task" => {
                self.set_status(tree, "已创建示例任务（命令面板）");
                self.push_toast(tree, ToastKind::Success, "已创建示例任务");
            }
            "palette.open-date" => {
                self.open_date_picker(tree);
                self.set_status(tree, "日期选择器已打开");
            }
            "palette.toast" => {
                self.push_toast(tree, ToastKind::Info, "来自命令面板的通知");
                self.set_status(tree, format!("命令面板执行：{query}"));
            }
            "palette.clear" => {
                if let Some(queue) = tree.node_as_mut::<ToastQueue>(TOASTS_ID) {
                    queue.clear();
                }
                tree.request_layout();
                tree.invalidate(TOASTS_ID);
                self.set_status(tree, "通知已清空");
            }
            "palette.zoom" => {
                self.set_status(tree, "缩放命令由应用层接管（示例未实现）");
            }
            _ => {
                self.set_status(tree, format!("未识别的命令：{id}"));
            }
        }
    }

    fn handle_table_select(&mut self, tree: &mut UiTree, row: usize) {
        let label = format!("已选第 {} 行", row + 1);
        self.set_status(tree, label);
    }

    fn handle_table_edit(&mut self, tree: &mut UiTree, args: &Json) {
        let row = args.get("row").and_then(Json::as_f64).unwrap_or(0.0) as usize;
        let column = args.get("column").and_then(Json::as_f64).unwrap_or(0.0) as usize;
        let new = args
            .get("new")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        self.set_status(
            tree,
            format!(
                "已提交单元格：第 {} 行 / 第 {} 列 = {new}",
                row + 1,
                column + 1
            ),
        );
        self.push_toast(tree, ToastKind::Success, format!("单元格已更新：{new}"));
    }
}

impl Host for ProductComponentsDemo {
    fn idle(&mut self, tree: &mut UiTree) {
        for _ in tree.poll_subscriptions(Instant::now()) {}
    }

    fn event(&mut self, tree: &mut UiTree, event: &UiEvent) -> EventResult {
        if let UiEvent::Key {
            key: Key::Char('k'),
            modifiers,
        } = event
        {
            if modifiers.ctrl {
                self.open_palette(tree);
                return EventResult::Handled;
            }
        }
        EventResult::Ignored
    }

    fn command(&mut self, tree: &mut UiTree, command: Command) -> bool {
        let Command::App { name, args } = command else {
            return false;
        };
        match name.as_str() {
            OPEN_PALETTE => {
                self.open_palette(tree);
                true
            }
            OPEN_DATE => {
                self.open_date_picker(tree);
                true
            }
            TOAST_SUCCESS => {
                self.push_toast(tree, ToastKind::Success, "保存成功");
                true
            }
            TOAST_ERROR => {
                self.push_toast(tree, ToastKind::Error, "保存失败：网络不可用");
                true
            }
            PALETTE_SELECT => {
                let id = args
                    .get("id")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string();
                let query = args
                    .get("query")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.handle_palette(tree, &id, &query);
                true
            }
            DATE_CHANGED => {
                let date = args
                    .get("date")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.set_status(tree, format!("截止日期已改为 {date}"));
                self.push_toast(tree, ToastKind::Success, format!("日期已保存：{date}"));
                true
            }
            TABLE_SELECT => {
                let row = args.get("row").and_then(Json::as_f64).unwrap_or(0.0) as usize;
                self.handle_table_select(tree, row);
                true
            }
            TABLE_EDIT => {
                self.handle_table_edit(tree, &args);
                true
            }
            TOAST_EVENT => {
                let toast = args
                    .get("toast")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string();
                let action = args
                    .get("action")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.set_status(tree, format!("通知事件：{toast} / {action}"));
                true
            }
            "demo.retry" => {
                self.set_status(tree, "已重试保存");
                self.push_toast(tree, ToastKind::Success, "重试成功");
                true
            }
            _ => false,
        }
    }
}

fn sample_rows() -> Vec<Vec<String>> {
    vec![
        vec!["整理发布说明".into(), "进行中".into(), "2026-12-12".into()],
        vec!["检查 Web 构建".into(), "待处理".into(), "2026-12-15".into()],
        vec!["回归键盘导航".into(), "完成".into(), "2026-12-09".into()],
        vec!["复核读屏语义".into(), "待处理".into(), "2026-12-18".into()],
        vec![
            "准备 0.13 证据".into(),
            "进行中".into(),
            "2026-12-20".into(),
        ],
    ]
}

fn build() -> UiTree {
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let muted = theme.muted_text_color();

    let mut table = Table::new(TABLE_ID)
        .column(TableColumn::flex("任务"))
        .column(TableColumn::fixed("状态", 110.0))
        .column(TableColumn::fixed("截止", 130.0))
        .editable(true)
        .command(Command::app(TABLE_SELECT, Json::Null))
        .edit_command(Command::app(TABLE_EDIT, Json::Null))
        .cell_validator(|text| {
            if text.trim().is_empty() {
                Err("单元格不能为空".to_string())
            } else {
                Ok(())
            }
        })
        .flex_item(FlexItem::fill());
    table.set_rows(sample_rows());
    table.select(Some(0));

    let date = Date::new(2026, 12, 31);
    let picker = DatePicker::new(DATE_ID)
        .label("截止日期")
        .value(date)
        .min_date(Date::new(2026, 1, 1))
        .max_date(Date::new(2027, 12, 31))
        .change_command(Command::app(DATE_CHANGED, Json::Null))
        .flex_item(FlexItem::width(260.0));

    let toolbar = Flex::row("toolbar")
        .gap(8.0)
        .align(Align::Center)
        .push(Box::new(
            Button::new("open-palette", "命令面板 (Ctrl+K)").on_click(OPEN_PALETTE, Json::Null),
        ))
        .push(Box::new(
            Button::new("open-date", "打开日期").on_click(OPEN_DATE, Json::Null),
        ))
        .push(Box::new(
            Button::new("toast-success", "成功通知").on_click(TOAST_SUCCESS, Json::Null),
        ))
        .push(Box::new(
            Button::new("toast-error", "错误通知").on_click(TOAST_ERROR, Json::Null),
        ));

    let date_row = Flex::row("date-row")
        .gap(16.0)
        .align(Align::Center)
        .push(Box::new(picker))
        .push(Box::new(
            TextLabel::new(
                "date-hint",
                "DatePicker：方向键 / Page / Home / End 导航，Enter 提交，Esc 取消",
            )
            .color(muted)
            .flex_item(FlexItem::fill()),
        ));

    let footer = Flex::row("footer")
        .gap(12.0)
        .align(Align::Center)
        .push(Box::new(
            TextLabel::new(STATUS_ID, "就绪：Ctrl+K 打开命令面板").flex_item(FlexItem::fill()),
        ))
        .push(Box::new(
            TextLabel::new(
                "edit-hint",
                "Table：Enter/F2 编辑 · Enter 提交 · Esc 取消 · 空值会被校验拒绝",
            )
            .color(muted),
        ));

    let page = Flex::column("page")
        .background(bg)
        .padding(Edges::all(20.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("title", "Y901 0.13 · M3 产品组件").size(20.0),
        ))
        .push(Box::new(toolbar))
        .push(Box::new(date_row))
        .push(Box::new(
            Flex::column("table-card")
                .background(card)
                .padding(Edges::all(8.0))
                .flex_item(FlexItem::fill())
                .push(Box::new(table)),
        ))
        .push(Box::new(footer));

    let palette = CommandPalette::new(PALETTE_ID)
        .label("Y901 命令面板")
        .placeholder("输入命令，例如 新建、日期、通知、清空…")
        .commands(vec![
            PaletteCommand::new("palette.new-task", "新建任务")
                .keyword("new")
                .keyword("创建")
                .shortcut("Ctrl+N"),
            PaletteCommand::new("palette.open-date", "打开日期选择")
                .keyword("date")
                .keyword("日历"),
            PaletteCommand::new("palette.toast", "显示通知")
                .keyword("toast")
                .keyword("消息"),
            PaletteCommand::new("palette.clear", "清空通知")
                .keyword("clear")
                .keyword("队列"),
            PaletteCommand::new("palette.zoom", "切换缩放（禁用示例）")
                .keyword("zoom")
                .shortcut("Ctrl+=")
                .disabled(true),
        ])
        .command(Command::app(PALETTE_SELECT, Json::Null));

    let toasts = ToastQueue::new(TOASTS_ID).command(Command::app(TOAST_EVENT, Json::Null));

    let root = y901_ui::Stack::new("root")
        .push(Box::new(page))
        .push(Box::new(palette))
        .push(Box::new(toasts));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(ProductComponentsDemo::default()),
        Box::new(build),
        Options::sized(1000, 680),
    )
}
