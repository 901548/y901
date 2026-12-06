//! Table 示例：**多选 + 多键排序 + 列宽拖拽 + 行过滤 + 虚拟滚动 + 键盘导航**。
//!
//! 演示六件事：
//! 1. 点击表头追加/切换排序键（升 → 降 → 移除），多列按点击顺序比较；
//! 2. 2000 行数据下只渲染可见行（滚动时表头固定）；
//! 3. ↑↓ / Home / End / PageUp / PageDown 键盘选行，滚轮滚动。
//! 4. 拖拽表头列边界调整宽度（或 Alt+←/→），结束时发出持久化命令。
//! 5. Ctrl+单击切换行、Shift+单击选择范围，Space 切换、Ctrl+A 全选可见行。
//! 6. 搜索框实时过滤数据行，排序仍在可见行上生效。
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;
use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Align, Command, Edges, Flex, FlexItem, Json, Role, State, Theme, UiTree};
use y901_widgets::table::{Table, TableColumn};
use y901_widgets::{Button, TextInput, TextLabel};

const TABLE_ID: &str = "files";
const SEARCH_ID: &str = "search";
const STATUS_ID: &str = "status";
const CLEAR_CMD: &str = "table:clear-filter";
const CHANGE_CMD: &str = "table:filter-changed";

struct TableDemo {
    rows: Vec<Vec<String>>,
    query: String,
    status: String,
}

impl TableDemo {
    fn new() -> Self {
        let rows = sample_rows();
        let status = status_text(rows.len(), 1, rows.len());
        Self {
            rows,
            query: String::new(),
            status,
        }
    }

    /// 应用层用事件里的最新全文计算可见数据下标；Table 只负责显示、排序与命中。
    /// 输入框通过 `change_command` 推送全文，idle 不再轮询控件。
    fn apply_filter(&mut self, tree: &mut UiTree, query: String) {
        if query == self.query {
            return;
        }
        self.query = query;
        let needle = self.query.trim().to_ascii_lowercase();
        let visible: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                needle.is_empty()
                    || row
                        .first()
                        .is_some_and(|name| name.to_ascii_lowercase().contains(&needle))
            })
            .map(|(index, _)| index)
            .collect();
        if let Some(table) = tree.node_as_mut::<Table>(TABLE_ID) {
            table.set_visible_rows(visible);
        }
        // 可见行数变化会影响内容高度、滚动条与虚拟几何：只标脏不够，必须请求重排。
        tree.request_layout();
        tree.invalidate_all();
    }

    fn sync_status(&mut self, tree: &mut UiTree) {
        let Some(table) = tree.node_as_mut::<Table>(TABLE_ID) else {
            return;
        };
        let next = status_text(table.visible_len(), table.selection_len(), self.rows.len());
        if next == self.status {
            return;
        }
        self.status = next;
        if let Some(status) = tree.node_as_mut::<TextLabel>(STATUS_ID) {
            status.set_text(self.status.clone());
        }
        tree.mark_layout_dirty(STATUS_ID);
        tree.invalidate(STATUS_ID);
    }
}

impl Host for TableDemo {
    fn idle(&mut self, tree: &mut UiTree) {
        for _ in tree.poll_subscriptions(Instant::now()) {}
        self.sync_status(tree);
    }
    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        if let Command::App { name, args } = cmd {
            if name == CHANGE_CMD {
                let query = args
                    .get("text")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string();
                self.apply_filter(tree, query);
                self.sync_status(tree);
                return true;
            }
            if name == CLEAR_CMD {
                if let Some(input) = tree.node_as_mut::<TextInput>(SEARCH_ID) {
                    input.set_text("");
                }
                tree.invalidate(SEARCH_ID);
                self.apply_filter(tree, String::new());
                self.sync_status(tree);
                return true;
            }
            eprintln!("[table] command {name} args={args:?}");
            return true;
        }
        false
    }
}

fn row(name: &str, size: u64, mtime: &str) -> Vec<String> {
    vec![name.to_string(), size.to_string(), mtime.to_string()]
}

fn sample_rows() -> Vec<Vec<String>> {
    let mut rows = Vec::with_capacity(2000);
    for i in 0..2000u64 {
        let name = format!("file-{i:04}.dat");
        let size = (i * 7919 % 100_000) + 12;
        let mtime = format!("2026-11-{:02} 09:{:02}", (i % 28) + 1, i % 60);
        rows.push(row(&name, size, &mtime));
    }
    rows
}

fn status_text(visible: usize, selected: usize, total: usize) -> String {
    format!("已选 {selected} · 可见 {visible} / 共 {total}")
}

fn build() -> UiTree {
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let muted = theme.muted_text_color();

    // 合成 2000 行：足够触发虚拟滚动（200 高的可视区只画 ~7 行）。
    let rows = sample_rows();
    let total = rows.len();
    let mut table = Table::new(TABLE_ID)
        .column(TableColumn::flex("名称"))
        .column(TableColumn::fixed("大小", 96.0).align(Align::End))
        .column(TableColumn::fixed("修改时间", 150.0).not_sortable())
        .multi_sort(true)
        .multi_select(true)
        .command(Command::app("table:select", y901_ui::json::Json::Null))
        .sort_command(Command::app("table:sort", y901_ui::json::Json::Null))
        .column_resize_command(Command::app("table:columns", y901_ui::json::Json::Null))
        .flex_item(FlexItem::fill());
    table.set_rows(rows);
    table.select(Some(1));

    let toolbar = Flex::row("toolbar")
        .gap(8.0)
        .align(Align::Center)
        .push(Box::new(
            TextInput::new(SEARCH_ID)
                .label("过滤")
                .placeholder("输入 file-00、1234…")
                .change_command(Command::app(CHANGE_CMD, Json::Null))
                .flex_item(FlexItem::fill()),
        ))
        .push(Box::new(
            Button::new("clear", "清空")
                .on_click(CLEAR_CMD, y901_ui::json::Json::Null)
                .flex_item(FlexItem::width(88.0)),
        ));

    let footer = Flex::row("footer")
        .gap(12.0)
        .align(Align::Center)
        .push(Box::new(
            TextLabel::new(STATUS_ID, status_text(total, 1, total))
                .color(muted)
                .flex_item(FlexItem::fill()),
        ))
        .push(Box::new(
            TextLabel::new(
                "hint",
                "Ctrl/Shift 多选 · Space 切换 · Ctrl+A 全选可见行 · Alt+←/→ 调列宽",
            )
            .color(muted),
        ));

    let root = Flex::column("root")
        .background(bg)
        .padding(Edges::all(24.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new(
                "title",
                format!("文件（{total} 行 · 多选 · 多键排序 · 列宽拖拽 · 实时过滤）"),
            )
            .size(18.0),
        ))
        .push(Box::new(toolbar))
        .push(Box::new(
            Flex::column("card")
                .background(card)
                .padding(Edges::all(8.0))
                .flex_item(FlexItem::fill())
                .push(Box::new(table)),
        ))
        .push(Box::new(footer));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(TableDemo::new()),
        Box::new(build),
        Options::sized(760, 520),
    )
}
