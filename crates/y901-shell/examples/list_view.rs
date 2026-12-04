//! ListView 示例：**虚拟滚动 + 多选 + 实时行过滤**。
//!
//! 运行：
//! ```text
//! cargo run -p y901-shell --example list_view
//! ```
//!
//! 操作：搜索框输入关键字实时过滤（试试 `.rs`、`docs`、`001`）；
//! 点击行选择，`Ctrl+单击` 切换，`Shift+单击` 选择范围；
//! `Space` 切换活动行，`Ctrl+A` 全选，`Shift+方向键/Home/End/PageUp/PageDown` 扩展。

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Align, Command, Edges, Flex, FlexItem, Json, Role, State, Theme, UiTree};
use y901_widgets::list_view::ListView;
use y901_widgets::{Button, TextInput, TextLabel};

const LIST_ID: &str = "files";
const SEARCH_ID: &str = "search";
const STATUS_ID: &str = "status";
const CLEAR_CMD: &str = "files:clear-filter";
const CHANGE_CMD: &str = "files:filter-changed";

/// 造 512 条路径：足够触发虚拟滚动，又能用扩展名/目录名演示过滤。
fn sample_files() -> Vec<String> {
    let mut files = Vec::with_capacity(512);
    for i in 0..512 {
        files.push(match i % 5 {
            0 => format!("src/module_{i:03}.rs"),
            1 => format!("docs/page_{i:03}.md"),
            2 => format!("tests/case_{i:03}.rs"),
            3 => format!("assets/icon_{i:03}.png"),
            _ => format!("logs/run_{i:03}.log"),
        });
    }
    files
}

fn status_text(visible: usize, selected: usize, total: usize) -> String {
    format!("已选 {selected} · 可见 {visible} / 共 {total}")
}

struct ListDemo {
    files: Vec<String>,
    query: String,
    status: String,
}

impl ListDemo {
    fn new() -> Self {
        let files = sample_files();
        let status = status_text(files.len(), 1, files.len());
        Self {
            files,
            query: String::new(),
            status,
        }
    }

    /// 用事件里的最新全文更新可见数据下标。过滤谓词属于应用层，
    /// ListView 只接收下标；不需要在 idle 里轮询输入框。
    fn apply_filter(&mut self, tree: &mut UiTree, query: String) {
        if query == self.query {
            return;
        }
        self.query = query;
        let needle = self.query.trim().to_ascii_lowercase();
        let visible: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, path)| needle.is_empty() || path.to_ascii_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect();
        if let Some(list) = tree.node_as_mut::<ListView>(LIST_ID) {
            list.set_visible_rows(visible);
        }
        // 可见行数变化会影响内容高度、滚动条与虚拟几何：只标脏不够，必须请求重排。
        tree.request_layout();
        tree.invalidate_all();
    }

    fn sync_status(&mut self, tree: &mut UiTree) {
        let Some(list) = tree.node_as_mut::<ListView>(LIST_ID) else {
            return;
        };
        let next = status_text(list.visible_len(), list.selection_len(), self.files.len());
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

impl Host for ListDemo {
    fn idle(&mut self, tree: &mut UiTree) {
        self.sync_status(tree);
    }

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, args } = cmd else {
            return false;
        };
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
        eprintln!("[list_view] command {name} args={args:?}");
        false
    }
}

fn build() -> UiTree {
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let muted = theme.muted_text_color();

    let files = sample_files();
    let total = files.len();
    let labels = files.clone();
    let list = ListView::from_strings(LIST_ID, files)
        .label("文件列表")
        .row_labeler(move |index| labels.get(index).cloned().unwrap_or_default())
        .multi_select(true)
        .selected(Some(0))
        .flex_item(FlexItem::fill());

    let toolbar = Flex::row("toolbar")
        .gap(8.0)
        .align(Align::Center)
        .push(Box::new(
            TextInput::new(SEARCH_ID)
                .label("过滤")
                .placeholder("输入 .rs、docs、001…")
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
            TextLabel::new("hint", "Ctrl/Shift 多选 · Space 切换 · Ctrl+A 全选").color(muted),
        ));

    let root = Flex::column("root")
        .background(bg)
        .padding(Edges::all(24.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new(
                "title",
                format!("文件列表（{total} 行 · 虚拟滚动 · 多选 · 实时过滤）"),
            )
            .size(18.0),
        ))
        .push(Box::new(toolbar))
        .push(Box::new(
            Flex::column("card")
                .background(card)
                .padding(Edges::all(8.0))
                .flex_item(FlexItem::fill())
                .push(Box::new(list)),
        ))
        .push(Box::new(footer));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(ListDemo::new()),
        Box::new(build),
        Options::sized(720, 520),
    )
}
