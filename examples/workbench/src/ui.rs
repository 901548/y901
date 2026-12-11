//! 主工作区、检查器和偏好设置三个窗口的界面与宿主。
//!
//! 三棵界面树都由[`crate::model::AppState`]派生，但各自跑在独立窗口线程里。
//! 检查器不使用内部通道：它只在 `Host::idle` 中读取共享状态；共享状态变化时
//! 通过平台 `Waker` 唤醒其他窗口，让下一次 `idle` 立即刷新文字。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use y901::prelude::*;
use y901::runtime::Waker;
use y901::ui::{
    Align, Color, Command, Edges, EventResult, Flex, FlexItem, Json, Justify, Key, Role, Stack,
    State, Theme, UiEvent, UiTree,
};
use y901::widgets::{
    Accordion, AccordionSection, Button, CommandPalette, DatePicker, Dialog, FormField,
    PaletteCommand, StatusBar, StatusBarSide, Switch, Table, TableColumn, TextInput, TextLabel,
    Toast, ToastKind, ToastQueue,
};

use crate::ids::*;
use crate::model::{
    apply_cell_edit, inspector_lines, save_task, validate_due, AppState, DEFAULT_DUE, MAX_DUE,
    MIN_DUE,
};

#[cfg(not(target_arch = "wasm32"))]
use y901::runtime::session::{SessionHandle, SessionWindowFactory};
#[cfg(not(target_arch = "wasm32"))]
use y901::shell::WindowId;

/// 保存所有窗口的唤醒器；状态变化时只做“叫醒事件循环”，不传业务数据。
#[derive(Default)]
struct WakerRegistry {
    inner: Mutex<HashMap<u64, Arc<dyn Waker>>>,
}

impl WakerRegistry {
    fn register(&self, key: u64, waker: Arc<dyn Waker>) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key, waker);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn unregister(&self, key: u64) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key);
    }

    fn wake_all(&self) {
        let wakers: Vec<Arc<dyn Waker>> = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for waker in wakers {
            waker.wake();
        }
    }
}

/// 共享状态 + 唤醒器。克隆的是 `Arc`，不是数据副本。
#[derive(Clone)]
struct SharedApp {
    state: Arc<Mutex<AppState>>,
    wakers: Arc<WakerRegistry>,
}

impl SharedApp {
    fn new(state: AppState) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
            wakers: Arc::new(WakerRegistry::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, AppState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn snapshot(&self) -> AppState {
        self.state().clone()
    }

    fn update<R>(&self, f: impl FnOnce(&mut AppState) -> R) -> R {
        let result = {
            let mut state = self.state();
            f(&mut state)
        };
        self.wakers.wake_all();
        result
    }
}

/// 更新文字标签；文字真的变化时才标脏。
#[cfg(not(target_arch = "wasm32"))]
fn set_label(tree: &mut UiTree, id: &str, text: impl Into<String>) -> bool {
    let text = text.into();
    let Some(label) = tree.node_as_mut::<TextLabel>(id) else {
        return false;
    };
    if label.text() == text {
        return false;
    }
    label.set_text(text);
    tree.mark_layout_dirty(id);
    tree.invalidate(id);
    true
}

/// 设置/清除表单字段错误。
fn set_form_error(tree: &mut UiTree, id: &str, message: Option<&str>) {
    let Some(field) = tree.node_as_mut::<FormField>(id) else {
        return;
    };
    match message {
        Some(message) => field.set_error(message),
        None => field.clear_error(),
    }
    tree.mark_layout_dirty(id);
    tree.invalidate(id);
}

fn clear_task_errors(tree: &mut UiTree) {
    set_form_error(tree, TITLE_FIELD_ID, None);
    set_form_error(tree, DUE_FIELD_ID, None);
}

fn refresh_table(tree: &mut UiTree, state: &AppState) {
    if let Some(table) = tree.node_as_mut::<Table>(TABLE_ID) {
        table.set_rows(state.table_rows());
        table.select(state.selected_index());
    }
    tree.mark_layout_dirty(TABLE_ID);
    tree.invalidate(TABLE_ID);
}

/// 程序化关闭命令面板，并把焦点还给打开前的控件。
///
/// `CommandPalette::close()` 只改组件状态；事件路径之外调用它时，框架不会自动
/// 归还焦点。参考应用必须显式恢复，否则焦点会停在已关闭的浮层上。
fn close_palette_with_focus(tree: &mut UiTree) -> bool {
    let Some(palette) = tree.node_as_mut::<CommandPalette>(PALETTE_ID) else {
        return false;
    };
    if !palette.is_open() {
        return false;
    }
    let target = palette.return_focus_target().map(str::to_string);
    palette.close();
    tree.mark_layout_dirty(PALETTE_ID);
    tree.invalidate_all();
    tree.request_layout();
    if let Some(target) = target {
        if tree.set_focus(Some(target)).is_ok() {
            return true;
        }
    }
    let _ = tree.set_focus(Some(TABLE_ID.to_string()));
    true
}

fn arg_usize(args: &Json, key: &str) -> usize {
    args.get(key)
        .and_then(Json::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value as usize)
        .unwrap_or(0)
}

fn palette_commands(show_window_controls: bool) -> Vec<PaletteCommand> {
    let mut commands = vec![
        PaletteCommand::new("palette.new-task", "新建任务")
            .keyword("new")
            .keyword("创建")
            .shortcut("Ctrl+N"),
        PaletteCommand::new("palette.edit-task", "编辑选中任务").shortcut("Enter"),
        PaletteCommand::new("palette.toast-success", "演示保存成功通知"),
        PaletteCommand::new("palette.toast-error", "演示保存失败通知"),
    ];
    if show_window_controls {
        commands.extend([
            PaletteCommand::new("palette.focus-inspector", "打开或聚焦检查器").shortcut("F1"),
            PaletteCommand::new("palette.close-inspector", "关闭检查器"),
            PaletteCommand::new("palette.focus-preferences", "打开或聚焦偏好设置").shortcut("F2"),
            PaletteCommand::new("palette.close-preferences", "关闭偏好设置"),
            PaletteCommand::new("palette.quit", "退出全部窗口").shortcut("Ctrl+Q"),
        ]);
    }
    commands
}

fn main_toolbar() -> Flex {
    Flex::row("workbench.toolbar")
        .gap(8.0)
        .align(Align::Center)
        .push(Box::new(
            Button::new("workbench.new-task", "＋ 新建任务")
                .on_click(CMD_NEW_TASK, Json::Null)
                .flex_item(FlexItem::height(34.0)),
        ))
        .push(Box::new(
            Button::new("workbench.edit-task", "编辑选中")
                .on_click(CMD_EDIT_TASK, Json::Null)
                .flex_item(FlexItem::height(34.0)),
        ))
        .push(Box::new(
            Button::new("workbench.open-palette", "命令面板 Ctrl+K")
                .on_click(CMD_OPEN_PALETTE, Json::Null)
                .flex_item(FlexItem::height(34.0)),
        ))
}

fn window_toolbar() -> Flex {
    let muted = Theme::DARK.muted_text_color();
    Flex::row("workbench.window-toolbar")
        .gap(8.0)
        .align(Align::Center)
        .push(Box::new(
            TextLabel::new("workbench.window-label", "多窗口")
                .color(muted)
                .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            Button::new("workbench.focus-inspector", "检查器")
                .on_click(CMD_FOCUS_INSPECTOR, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            Button::new("workbench.close-inspector", "关闭检查器")
                .on_click(CMD_CLOSE_INSPECTOR, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            Button::new("workbench.focus-preferences", "偏好设置")
                .on_click(CMD_FOCUS_PREFERENCES, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            Button::new("workbench.close-preferences", "关闭偏好")
                .on_click(CMD_CLOSE_PREFERENCES, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            Button::new("workbench.quit", "退出全部")
                .on_click(CMD_QUIT, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ))
}

fn task_table(state: &AppState) -> Table {
    let mut table = Table::new(TABLE_ID)
        .label("任务表格")
        .column(TableColumn::flex("任务"))
        .column(TableColumn::fixed("状态", 110.0))
        .column(TableColumn::fixed("截止日期", 130.0))
        .editable(true)
        .command(Command::app(CMD_TABLE_SELECT, Json::Null))
        .edit_command(Command::app(CMD_TABLE_EDIT, Json::Null))
        .cell_validator(|text| {
            if text.trim().is_empty() {
                Err("单元格不能为空".to_string())
            } else {
                Ok(())
            }
        })
        .flex_item(FlexItem::fill());
    table.set_rows(state.table_rows());
    table.select(state.selected_index());
    table
}

fn task_dialog() -> Dialog {
    let title_field = FormField::new(TITLE_FIELD_ID)
        .label("任务名称")
        .required(true)
        .help_text("必填；保存时会去除首尾空白")
        .child(
            TextInput::new(TITLE_INPUT_ID)
                .label("任务名称")
                .placeholder("例如：整理发布说明")
                .flex_item(FlexItem::height(34.0)),
        );

    let due_field = FormField::new(DUE_FIELD_ID)
        .label("截止日期")
        .required(true)
        .help_text(format!(
            "允许范围 {} 至 {}",
            MIN_DUE.format(),
            MAX_DUE.format()
        ))
        .child(
            DatePicker::new(DUE_PICKER_ID)
                .label("截止日期")
                .value(DEFAULT_DUE)
                .min_date(MIN_DUE)
                .max_date(MAX_DUE)
                .required(true)
                .flex_item(FlexItem::height(34.0)),
        );

    let actions = Flex::row("workbench.dialog.actions")
        .gap(8.0)
        .justify(Justify::End)
        .push(Box::new(
            Button::new("workbench.dialog.cancel", "取消")
                .on_click(CMD_CANCEL_TASK, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            Button::new("workbench.dialog.save", "保存")
                .on_click(CMD_SAVE_TASK, Json::Null)
                .flex_item(FlexItem::height(32.0)),
        ));

    let mut dialog = Dialog::new(DIALOG_ID, "新建任务")
        .push(Box::new(title_field))
        .push(Box::new(due_field))
        .push(Box::new(TextLabel::new(
            "workbench.dialog.note",
            "保存前校验名称与日期；失败会保留对话框。",
        )))
        .push(Box::new(actions));
    dialog.set_size(500.0, 360.0);
    dialog
}

/// 构建主工作区。`show_window_controls` 在桌面为 `true`，Web 单窗口降级为
/// `false`；其余内容（表格、命令面板、通知、编辑对话框）完全共用。
pub fn build_main_workspace(state: &AppState, show_window_controls: bool) -> UiTree {
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let muted = theme.muted_text_color();
    let fg = Color::rgba(0.88, 0.92, 1.0, 1.0);

    let mut page = Flex::column("workbench.page")
        .background(bg)
        .padding(Edges::all(20.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("workbench.title", MAIN_TITLE)
                .size(22.0)
                .color(fg)
                .flex_item(FlexItem::height(30.0)),
        ))
        .push(Box::new(
            TextLabel::new(
                "workbench.subtitle",
                "0.13 M4 参考应用：共享模型 · 运行期多窗口 · 产品组件组合",
            )
            .color(muted)
            .flex_item(FlexItem::height(22.0)),
        ))
        .push(Box::new(main_toolbar()));
    if show_window_controls {
        page = page.push(Box::new(window_toolbar()));
    }
    page = page
        .push(Box::new(
            Flex::column("workbench.table-card")
                .background(card)
                .padding(Edges::all(8.0))
                .gap(6.0)
                .flex_item(FlexItem::fill())
                .push(Box::new(task_table(state))),
        ))
        .push(Box::new(
            StatusBar::new(STATUS_ID)
                .label("工作台状态栏")
                .left("就绪：Ctrl+K 打开命令面板，Ctrl+N 新建任务")
                .right("Enter 编辑 · F1 检查器 · F2 偏好设置")
                .right("检查器读取共享选中任务"),
        ));

    let palette = CommandPalette::new(PALETTE_ID)
        .label("工作台命令面板")
        .placeholder("输入命令，例如 新建、编辑、检查器、通知…")
        .commands(palette_commands(show_window_controls))
        .command(Command::app(CMD_PALETTE_SELECT, Json::Null));
    let toasts = ToastQueue::new(TOASTS_ID).command(Command::app(CMD_TOAST_EVENT, Json::Null));

    let root = Stack::new(MAIN_ROOT_ID)
        .push(Box::new(page))
        .push(Box::new(palette))
        .push(Box::new(toasts))
        .push(Box::new(task_dialog()));
    UiTree::new(Box::new(root))
}

/// 构建检查器窗口。初始文字来自共享状态，后续由 [`InspectorHost::idle`] 轮询刷新。
pub fn build_inspector_window(state: &AppState) -> UiTree {
    let lines = inspector_lines(state);
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let muted = theme.muted_text_color();
    let fg = Color::rgba(0.88, 0.92, 1.0, 1.0);

    let root = Flex::column("inspector.root")
        .background(bg)
        .padding(Edges::all(22.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("inspector.title", INSPECTOR_TITLE)
                .size(21.0)
                .color(fg)
                .flex_item(FlexItem::height(30.0)),
        ))
        .push(Box::new(
            TextLabel::new(
                "inspector.subtitle",
                "主窗口选中任务后，本窗口在 idle 中轮询共享模型。",
            )
            .color(muted)
            .flex_item(FlexItem::height(22.0)),
        ))
        .push(Box::new(
            TextLabel::new(INSPECTOR_TASK_ID, lines.task)
                .color(fg)
                .flex_item(FlexItem::height(26.0)),
        ))
        .push(Box::new(
            TextLabel::new(INSPECTOR_STATUS_ID, lines.status).flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            TextLabel::new(INSPECTOR_DUE_ID, lines.due).flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            TextLabel::new(INSPECTOR_AUTOSAVE_ID, lines.autosave).flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            TextLabel::new(INSPECTOR_POSITION_ID, lines.position)
                .color(muted)
                .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            TextLabel::new("inspector.hint", "关闭后可在主窗口点击“检查器”重新创建。")
                .color(muted)
                .flex_item(FlexItem::height(44.0)),
        ));
    UiTree::new(Box::new(root))
}

/// 构建偏好设置窗口。
pub fn build_preferences_window(state: &AppState) -> UiTree {
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let muted = theme.muted_text_color();
    let fg = Color::rgba(0.88, 0.92, 1.0, 1.0);

    let switch = Switch::new(PREF_SWITCH_ID, state.auto_save)
        .label("自动保存")
        .change_command(Command::app(CMD_AUTOSAVE, Json::Null));
    let switch_row = Flex::row("preferences.auto-save-row")
        .gap(14.0)
        .align(Align::Center)
        .push(Box::new(
            TextLabel::new("preferences.auto-save-label", "自动保存")
                .color(fg)
                .flex_item(FlexItem::height(26.0)),
        ))
        .push(Box::new(switch));

    let help = Accordion::new(
        PREF_HELP_ID,
        vec![
            AccordionSection::with_content(
                "键盘与焦点",
                "Tab / Shift+Tab 移动焦点，Enter 或空格切换控件。\nCtrl+K 打开命令面板；F1 / F2 聚焦检查器或偏好设置。",
            ),
            AccordionSection::with_content(
                "数据与窗口",
                "自动保存写入三窗口共享模型。\n表格编辑、检查器和偏好设置会读取同一份任务状态。",
            ),
        ],
    )
    .label("偏好设置帮助");

    let root = Flex::column("preferences.root")
        .background(bg)
        .padding(Edges::all(22.0))
        .gap(14.0)
        .push(Box::new(
            TextLabel::new("preferences.title", PREFERENCES_TITLE)
                .size(21.0)
                .color(fg)
                .flex_item(FlexItem::height(30.0)),
        ))
        .push(Box::new(
            TextLabel::new(
                "preferences.subtitle",
                "开关写入三窗口共享模型；检查器会同步显示。",
            )
            .color(muted)
            .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(switch_row))
        .push(Box::new(help))
        .push(Box::new(
            TextLabel::new(
                PREF_STATUS_ID,
                format!("自动保存：{}", state.auto_save_label()),
            )
            .color(muted)
            .flex_item(FlexItem::height(24.0)),
        ));
    UiTree::new(Box::new(root))
}

#[cfg(not(target_arch = "wasm32"))]
/// 检查器宿主：只读共享状态，在 `idle` 中把变化写回文字节点。
struct InspectorHost {
    shared: SharedApp,
    desktop: Option<DesktopWindow>,
}

#[cfg(not(target_arch = "wasm32"))]
impl InspectorHost {
    fn desktop(shared: SharedApp, desktop: DesktopWindow) -> Self {
        Self {
            shared,
            desktop: Some(desktop),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Host for InspectorHost {
    fn idle(&mut self, tree: &mut UiTree) {
        let lines = inspector_lines(&self.shared.snapshot());
        let mut changed = false;
        changed |= set_label(tree, INSPECTOR_TASK_ID, lines.task);
        changed |= set_label(tree, INSPECTOR_STATUS_ID, lines.status);
        changed |= set_label(tree, INSPECTOR_DUE_ID, lines.due);
        changed |= set_label(tree, INSPECTOR_AUTOSAVE_ID, lines.autosave);
        changed |= set_label(tree, INSPECTOR_POSITION_ID, lines.position);
        if changed {
            tree.request_layout();
        }
    }

    fn attach_waker(&mut self, waker: Arc<dyn Waker>) {
        let key = self.desktop.as_ref().map_or(0, |desktop| desktop.id.get());
        self.shared.wakers.register(key, waker);
    }

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        if let Some(desktop) = self.desktop.as_ref() {
            self.shared.wakers.unregister(desktop.id.get());
            desktop.unregister();
        }
        true
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// 偏好设置宿主：Switch 的命令参数直接写共享状态。
struct PreferencesHost {
    shared: SharedApp,
    desktop: Option<DesktopWindow>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PreferencesHost {
    fn desktop(shared: SharedApp, desktop: DesktopWindow) -> Self {
        Self {
            shared,
            desktop: Some(desktop),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Host for PreferencesHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn attach_waker(&mut self, waker: Arc<dyn Waker>) {
        let key = self.desktop.as_ref().map_or(0, |desktop| desktop.id.get());
        self.shared.wakers.register(key, waker);
    }

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, args } = cmd else {
            return false;
        };
        if name != CMD_AUTOSAVE {
            return false;
        }
        let Some(enabled) = args.as_bool() else {
            return true;
        };
        self.shared.update(|state| state.auto_save = enabled);
        set_label(
            tree,
            PREF_STATUS_ID,
            format!("自动保存：{}", if enabled { "开启" } else { "关闭" }),
        );
        true
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        if let Some(desktop) = self.desktop.as_ref() {
            self.shared.wakers.unregister(desktop.id.get());
            desktop.unregister();
        }
        true
    }
}

/// 主工作区宿主。
struct MainHost {
    shared: SharedApp,
    toast_seq: u64,
    editing: Option<usize>,
    #[cfg(not(target_arch = "wasm32"))]
    desktop: DesktopWindow,
    #[cfg(not(target_arch = "wasm32"))]
    quitting: bool,
}

impl MainHost {
    #[cfg(target_arch = "wasm32")]
    fn web(shared: SharedApp) -> Self {
        Self {
            shared,
            toast_seq: 0,
            editing: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn desktop(shared: SharedApp, desktop: DesktopWindow) -> Self {
        Self {
            shared,
            toast_seq: 0,
            editing: None,
            desktop,
            quitting: false,
        }
    }

    fn set_status(&self, tree: &mut UiTree, text: impl Into<String>) {
        let Some(status) = tree.node_as_mut::<StatusBar>(STATUS_ID) else {
            return;
        };
        if status.set_item_text(StatusBarSide::Left, 0, text) {
            tree.mark_layout_dirty(STATUS_ID);
            tree.request_layout();
            tree.invalidate(STATUS_ID);
        }
    }

    fn push_toast(&mut self, tree: &mut UiTree, kind: ToastKind, message: impl Into<String>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let mut toast = Toast::with_message(
            format!("workbench-toast-{}", self.toast_seq),
            message.into(),
        )
        .kind(kind);
        if matches!(kind, ToastKind::Error) {
            toast = toast.manual_close(true).timeout(Duration::from_secs(8));
        }
        if let Some(queue) = tree.node_as_mut::<ToastQueue>(TOASTS_ID) {
            queue.push(toast);
        }
        tree.request_layout();
        tree.invalidate(TOASTS_ID);
    }

    fn open_palette(&mut self, tree: &mut UiTree) {
        if let Some(dialog) = tree.node_as_mut::<Dialog>(DIALOG_ID) {
            if dialog.is_open() {
                self.set_status(tree, "请先保存或取消当前任务编辑");
                return;
            }
        }
        let was_open = tree
            .node_as_mut::<CommandPalette>(PALETTE_ID)
            .is_some_and(|palette| palette.is_open());
        if was_open {
            if close_palette_with_focus(tree) {
                self.set_status(tree, "已关闭命令面板");
            }
            return;
        }
        let previous = tree.focus().map(str::to_string);
        let Some(palette) = tree.node_as_mut::<CommandPalette>(PALETTE_ID) else {
            return;
        };
        palette.open();
        if let Some(previous) = previous {
            palette.set_return_focus(previous);
        }
        tree.mark_layout_dirty(PALETTE_ID);
        tree.invalidate_all();
        tree.request_layout();
        let _ = tree.set_focus(Some(PALETTE_ID.to_string()));
    }

    fn close_palette(&self, tree: &mut UiTree) {
        close_palette_with_focus(tree);
    }

    fn open_dialog(&mut self, tree: &mut UiTree, editing: Option<usize>) {
        self.close_palette(tree);
        let state = self.shared.snapshot();
        let (title, due) = match editing.and_then(|index| state.tasks.get(index)) {
            Some(task) => (task.title.clone(), task.due),
            None => (String::new(), DEFAULT_DUE),
        };

        clear_task_errors(tree);
        if let Some(input) = tree.node_as_mut::<TextInput>(TITLE_INPUT_ID) {
            input.set_text(title);
        }
        if let Some(picker) = tree.node_as_mut::<DatePicker>(DUE_PICKER_ID) {
            let _ = picker.set_value(Some(due));
        }
        if let Some(dialog) = tree.node_as_mut::<Dialog>(DIALOG_ID) {
            dialog.set_title(if editing.is_some() {
                "编辑任务"
            } else {
                "新建任务"
            });
            if !dialog.is_open() {
                dialog.open();
            }
        }
        self.editing = editing;
        tree.mark_layout_dirty(TITLE_INPUT_ID);
        tree.mark_layout_dirty(DUE_PICKER_ID);
        tree.mark_layout_dirty(DIALOG_ID);
        tree.invalidate_all();
        tree.request_layout();
        let _ = tree.set_focus(Some(TITLE_INPUT_ID.to_string()));
        self.set_status(
            tree,
            if editing.is_some() {
                "正在编辑选中任务"
            } else {
                "正在新建任务"
            },
        );
    }

    fn close_dialog(&mut self, tree: &mut UiTree) {
        if let Some(dialog) = tree.node_as_mut::<Dialog>(DIALOG_ID) {
            dialog.close();
        }
        self.editing = None;
        clear_task_errors(tree);
        tree.mark_layout_dirty(DIALOG_ID);
        tree.invalidate_all();
        tree.request_layout();
        let _ = tree.set_focus(Some(TABLE_ID.to_string()));
    }

    fn show_dialog_errors(
        &self,
        tree: &mut UiTree,
        title: &str,
        due: Option<y901::widgets::Date>,
    ) -> bool {
        let title_error = title.trim().is_empty().then_some("请输入任务名称");
        let due_error = validate_due(due).err().map(|error| error.message());
        set_form_error(tree, TITLE_FIELD_ID, title_error);
        set_form_error(tree, DUE_FIELD_ID, due_error);
        let invalid = title_error.is_some() || due_error.is_some();
        if invalid {
            self.set_status(tree, "保存失败：请检查任务名称与截止日期");
            tree.mark_layout_dirty(DIALOG_ID);
            tree.invalidate(DIALOG_ID);
            tree.request_layout();
            let focus = if title_error.is_some() {
                TITLE_INPUT_ID
            } else {
                DUE_PICKER_ID
            };
            let _ = tree.set_focus(Some(focus.to_string()));
        }
        invalid
    }

    fn save_dialog(&mut self, tree: &mut UiTree) {
        let title = tree
            .node_as_mut::<TextInput>(TITLE_INPUT_ID)
            .map(|input| input.text().to_string())
            .unwrap_or_default();
        let due = tree
            .node_as_mut::<DatePicker>(DUE_PICKER_ID)
            .and_then(|picker| picker.current_value());
        if self.show_dialog_errors(tree, &title, due) {
            self.push_toast(tree, ToastKind::Error, "保存失败：请检查输入");
            return;
        }

        let editing = self.editing;
        let result = self
            .shared
            .update(|state| save_task(state, editing, &title, due));
        match result {
            Ok(index) => {
                self.editing = None;
                if let Some(dialog) = tree.node_as_mut::<Dialog>(DIALOG_ID) {
                    dialog.close();
                }
                clear_task_errors(tree);
                let state = self.shared.snapshot();
                refresh_table(tree, &state);
                tree.mark_layout_dirty(DIALOG_ID);
                tree.invalidate_all();
                tree.request_layout();
                let _ = tree.set_focus(Some(TABLE_ID.to_string()));
                let saved_title = state
                    .tasks
                    .get(index)
                    .map(|task| task.title.clone())
                    .unwrap_or_else(|| title.trim().to_string());
                self.push_toast(tree, ToastKind::Success, format!("已保存：{saved_title}"));
                self.set_status(
                    tree,
                    format!(
                        "已保存任务；自动保存{}",
                        if state.auto_save { "开启" } else { "关闭" }
                    ),
                );
            }
            Err(error) => {
                self.push_toast(tree, ToastKind::Error, format!("保存失败：{error}"));
                self.set_status(tree, format!("保存失败：{error}"));
            }
        }
    }

    fn handle_palette_command(&mut self, tree: &mut UiTree, id: &str) {
        match id {
            "palette.new-task" => self.open_dialog(tree, None),
            "palette.edit-task" => {
                let selected = self.shared.snapshot().selected_index();
                if selected.is_some() {
                    self.open_dialog(tree, selected);
                } else {
                    self.push_toast(tree, ToastKind::Error, "没有可编辑的任务");
                }
            }
            "palette.toast-success" => {
                self.push_toast(tree, ToastKind::Success, "演示：保存成功");
            }
            "palette.toast-error" => {
                self.push_toast(tree, ToastKind::Error, "演示：保存失败");
            }
            #[cfg(not(target_arch = "wasm32"))]
            "palette.focus-inspector" => self.open_or_focus(tree, WindowRole::Inspector),
            #[cfg(not(target_arch = "wasm32"))]
            "palette.close-inspector" => self.close_role(tree, WindowRole::Inspector),
            #[cfg(not(target_arch = "wasm32"))]
            "palette.focus-preferences" => self.open_or_focus(tree, WindowRole::Preferences),
            #[cfg(not(target_arch = "wasm32"))]
            "palette.close-preferences" => self.close_role(tree, WindowRole::Preferences),
            #[cfg(not(target_arch = "wasm32"))]
            "palette.quit" => self.quit(),
            _ => {
                self.set_status(tree, format!("未识别的命令：{id}"));
            }
        }
    }

    fn handle_table_select(&mut self, tree: &mut UiTree, args: &Json) {
        let row = arg_usize(args, "row");
        let state = self.shared.update(|state| {
            if row < state.tasks.len() {
                state.selected = row;
            }
            state.clone()
        });
        if let Some(task) = state.tasks.get(row) {
            self.set_status(tree, format!("已选中：{}", task.title));
        }
    }

    fn handle_table_edit(&mut self, tree: &mut UiTree, args: &Json) {
        let row = arg_usize(args, "row");
        let column = arg_usize(args, "column");
        let new = args
            .get("new")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        let result = self
            .shared
            .update(|state| apply_cell_edit(state, row, column, &new));
        let state = self.shared.snapshot();
        refresh_table(tree, &state);
        match result {
            Ok(()) => {
                self.push_toast(tree, ToastKind::Success, "单元格已更新");
                self.set_status(tree, "表格编辑已保存到共享模型");
            }
            Err(error) => {
                self.push_toast(tree, ToastKind::Error, format!("编辑失败：{error}"));
                self.set_status(tree, format!("编辑失败：{error}"));
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn open_or_focus(&mut self, tree: &mut UiTree, role: WindowRole) {
        let target = self.desktop.target(role);
        match target {
            Some(id) => match self.desktop.session.focus(id) {
                Ok(()) => self.set_status(tree, format!("已聚焦{}", role.label())),
                Err(error) => {
                    self.set_status(tree, format!("聚焦{}失败：{error}", role.label()));
                }
            },
            None => match self.desktop.session.open(window_options(role)) {
                Ok(_) => {
                    self.set_status(tree, format!("已请求打开{}", role.label()));
                }
                Err(error) => {
                    self.set_status(tree, format!("打开{}失败：{error}", role.label()));
                }
            },
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn close_role(&mut self, tree: &mut UiTree, role: WindowRole) {
        let Some(id) = self.desktop.target(role) else {
            self.set_status(tree, format!("{}当前未打开", role.label()));
            return;
        };
        match self.desktop.session.close(id) {
            Ok(()) => self.set_status(tree, format!("已请求关闭{}", role.label())),
            Err(error) => self.set_status(tree, format!("关闭{}失败：{error}", role.label())),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        if let Err(error) = self.desktop.session.quit() {
            eprintln!("工作台：退出会话失败：{error}");
        }
    }
}

impl Host for MainHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn attach_waker(&mut self, waker: Arc<dyn Waker>) {
        #[cfg(not(target_arch = "wasm32"))]
        let key = self.desktop.id.get();
        #[cfg(target_arch = "wasm32")]
        let key = 0;
        self.shared.wakers.register(key, waker);
    }

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, args } = cmd else {
            return false;
        };
        match name.as_str() {
            CMD_NEW_TASK => {
                self.open_dialog(tree, None);
                true
            }
            CMD_EDIT_TASK => {
                let selected = self.shared.snapshot().selected_index();
                if selected.is_some() {
                    self.open_dialog(tree, selected);
                } else {
                    self.push_toast(tree, ToastKind::Error, "没有可编辑的任务");
                }
                true
            }
            CMD_SAVE_TASK => {
                self.save_dialog(tree);
                true
            }
            CMD_CANCEL_TASK => {
                self.close_dialog(tree);
                self.set_status(tree, "已取消编辑");
                true
            }
            CMD_OPEN_PALETTE => {
                self.open_palette(tree);
                true
            }
            CMD_PALETTE_SELECT => {
                let id = args
                    .get("id")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.handle_palette_command(tree, &id);
                true
            }
            CMD_TABLE_SELECT => {
                self.handle_table_select(tree, &args);
                true
            }
            CMD_TABLE_EDIT => {
                self.handle_table_edit(tree, &args);
                true
            }
            CMD_TOAST_EVENT => {
                let toast = args.get("toast").and_then(Json::as_str).unwrap_or_default();
                let action = args
                    .get("action")
                    .and_then(Json::as_str)
                    .unwrap_or_default();
                self.set_status(tree, format!("通知事件：{toast} / {action}"));
                true
            }
            #[cfg(not(target_arch = "wasm32"))]
            CMD_FOCUS_INSPECTOR => {
                self.open_or_focus(tree, WindowRole::Inspector);
                true
            }
            #[cfg(not(target_arch = "wasm32"))]
            CMD_CLOSE_INSPECTOR => {
                self.close_role(tree, WindowRole::Inspector);
                true
            }
            #[cfg(not(target_arch = "wasm32"))]
            CMD_FOCUS_PREFERENCES => {
                self.open_or_focus(tree, WindowRole::Preferences);
                true
            }
            #[cfg(not(target_arch = "wasm32"))]
            CMD_CLOSE_PREFERENCES => {
                self.close_role(tree, WindowRole::Preferences);
                true
            }
            #[cfg(not(target_arch = "wasm32"))]
            CMD_QUIT => {
                self.quit();
                true
            }
            _ => false,
        }
    }

    fn event(&mut self, tree: &mut UiTree, event: &UiEvent) -> EventResult {
        let UiEvent::Key { key, modifiers } = event else {
            return EventResult::Ignored;
        };
        if modifiers.ctrl {
            match key {
                Key::Char('k') | Key::Char('K') => {
                    self.open_palette(tree);
                    return EventResult::Handled;
                }
                Key::Char('n') | Key::Char('N') => {
                    self.open_dialog(tree, None);
                    return EventResult::Handled;
                }
                #[cfg(not(target_arch = "wasm32"))]
                Key::Char('q') | Key::Char('Q') => {
                    self.quit();
                    return EventResult::Handled;
                }
                _ => {}
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        match key {
            Key::Function(1) => {
                self.open_or_focus(tree, WindowRole::Inspector);
                return EventResult::Handled;
            }
            Key::Function(2) => {
                self.open_or_focus(tree, WindowRole::Preferences);
                return EventResult::Handled;
            }
            _ => {}
        }
        EventResult::Ignored
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.shared.wakers.unregister(self.desktop.id.get());
            self.desktop.unregister();
            self.quit();
        }
        true
    }
}

/// 桌面窗口注册表。只保存应用角色到稳定 `WindowId` 的映射。
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct WindowRegistry {
    main: Option<WindowId>,
    inspector: Option<WindowId>,
    preferences: Option<WindowId>,
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowRegistry {
    fn register(&mut self, id: WindowId, role: WindowRole) {
        match role {
            WindowRole::Main => self.main = Some(id),
            WindowRole::Inspector => self.inspector = Some(id),
            WindowRole::Preferences => self.preferences = Some(id),
        }
    }

    fn unregister(&mut self, id: WindowId) {
        for slot in [&mut self.main, &mut self.inspector, &mut self.preferences] {
            if *slot == Some(id) {
                *slot = None;
            }
        }
    }

    fn target(&self, role: WindowRole) -> Option<WindowId> {
        match role {
            WindowRole::Main => self.main,
            WindowRole::Inspector => self.inspector,
            WindowRole::Preferences => self.preferences,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowRole {
    Main,
    Inspector,
    Preferences,
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowRole {
    fn from_title(title: &str) -> Self {
        match title {
            INSPECTOR_TITLE => Self::Inspector,
            PREFERENCES_TITLE => Self::Preferences,
            _ => Self::Main,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Main => "主工作区",
            Self::Inspector => "检查器",
            Self::Preferences => "偏好设置",
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct DesktopWindow {
    id: WindowId,
    session: SessionHandle,
    windows: Arc<Mutex<WindowRegistry>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl DesktopWindow {
    fn windows(&self) -> MutexGuard<'_, WindowRegistry> {
        self.windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn target(&self, role: WindowRole) -> Option<WindowId> {
        self.windows().target(role)
    }

    fn unregister(&self) {
        self.windows().unregister(self.id);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn window_options(role: WindowRole) -> Options {
    match role {
        WindowRole::Main => Options::new(MAIN_TITLE, 1080, 720),
        WindowRole::Inspector => Options::new(INSPECTOR_TITLE, 460, 420),
        WindowRole::Preferences => Options::new(PREFERENCES_TITLE, 460, 320),
    }
}

/// 桌面入口：一次 `run_session` 打开三个窗口，主窗口可在运行期增删/聚焦其他窗口。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_desktop() -> Result<(), String> {
    let shared = SharedApp::new(AppState::default());
    let windows = Arc::new(Mutex::new(WindowRegistry::default()));
    let initial = vec![
        window_options(WindowRole::Main),
        window_options(WindowRole::Inspector),
        window_options(WindowRole::Preferences),
    ];

    let make: SessionWindowFactory = Box::new({
        let shared = shared.clone();
        let windows = Arc::clone(&windows);
        move |id, options, session| {
            let role = WindowRole::from_title(options.title());
            windows
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .register(id, role);
            let desktop = DesktopWindow {
                id,
                session,
                windows: Arc::clone(&windows),
            };
            let state = shared.snapshot();
            match role {
                WindowRole::Main => {
                    let tree = build_main_workspace(&state, true);
                    let host = MainHost::desktop(shared.clone(), desktop);
                    (Box::new(host) as Box<dyn Host>, tree)
                }
                WindowRole::Inspector => {
                    let tree = build_inspector_window(&state);
                    let host = InspectorHost::desktop(shared.clone(), desktop);
                    (Box::new(host) as Box<dyn Host>, tree)
                }
                WindowRole::Preferences => {
                    let tree = build_preferences_window(&state);
                    let host = PreferencesHost::desktop(shared.clone(), desktop);
                    (Box::new(host) as Box<dyn Host>, tree)
                }
            }
        }
    });

    y901::create_runtime().run_session(initial, make)
}

/// Web 入口：单窗口降级，复用同一个主工作区构建函数。
#[cfg(target_arch = "wasm32")]
pub(crate) fn run_web() -> Result<(), String> {
    let shared = SharedApp::new(AppState::default());
    let state = shared.snapshot();
    let tree = build_main_workspace(&state, false);
    let host = MainHost::web(shared);
    y901::create_runtime().run(
        Box::new(host),
        Box::new(move || tree),
        Options::new(MAIN_TITLE, 960, 680),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label_text(tree: &mut UiTree, id: &str) -> String {
        let mut text = String::new();
        tree.with_node_mut(id, &mut |node| {
            if let Some(label) = node
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<TextLabel>())
            {
                text = label.text();
            }
        });
        text
    }

    fn switch_checked(tree: &UiTree) -> Option<bool> {
        tree.node_semantics(PREF_SWITCH_ID)?.checked
    }

    #[test]
    fn three_windows_share_default_model() {
        let state = AppState::default();
        let mut main = build_main_workspace(&state, true);
        let mut inspector = build_inspector_window(&state);
        let preferences = build_preferences_window(&state);

        let mut rows = 0;
        let mut selected = None;
        main.with_node_mut(TABLE_ID, &mut |node| {
            let table = node
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Table>())
                .expect("主树应包含 Table");
            rows = table.visible_len();
            selected = table.selected_index();
        });
        assert_eq!(rows, state.tasks.len());
        assert_eq!(selected, Some(state.selected));
        assert!(label_text(&mut inspector, INSPECTOR_TASK_ID).contains(&state.tasks[0].title));
        assert_eq!(switch_checked(&preferences), Some(state.auto_save));
    }

    #[test]
    fn main_tree_contains_product_components_and_dialog_fields() {
        let state = AppState::default();
        let mut tree = build_main_workspace(&state, true);
        for id in [
            TABLE_ID,
            STATUS_ID,
            PALETTE_ID,
            TOASTS_ID,
            DIALOG_ID,
            TITLE_FIELD_ID,
            TITLE_INPUT_ID,
            DUE_FIELD_ID,
            DUE_PICKER_ID,
        ] {
            assert!(tree.find(id).is_some(), "主树缺少节点 {id}");
        }
        assert_eq!(tree.find(TABLE_ID).expect("table").role().0, "table");
        assert_eq!(tree.find(DIALOG_ID).expect("dialog").role().0, "dialog");
        assert!(!tree.find(PALETTE_ID).expect("palette").is_open());
        assert!(!tree.find(DIALOG_ID).expect("dialog").is_open());
        assert_eq!(
            tree.find(DUE_FIELD_ID).expect("due field").role().0,
            "form_field"
        );
        assert_eq!(tree.find(STATUS_ID).expect("status bar").role().0, "status");
        let mut has_status_bar = false;
        let mut status_hint = None;
        tree.with_node_mut(STATUS_ID, &mut |node| {
            let status = node
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<StatusBar>());
            has_status_bar = status.is_some();
            status_hint = status
                .and_then(|status| status.right_items().first())
                .map(|item| item.text.clone());
        });
        assert!(has_status_bar);
        assert_eq!(
            status_hint.as_deref(),
            Some("Enter 编辑 · F1 检查器 · F2 偏好设置")
        );
    }

    #[test]
    fn closing_palette_programmatically_restores_focus() {
        let state = AppState::default();
        let mut tree = build_main_workspace(&state, true);
        let previous = "workbench.new-task";
        assert!(tree.set_focus(Some(previous.to_string())).is_ok());

        {
            let palette = tree
                .node_as_mut::<CommandPalette>(PALETTE_ID)
                .expect("主树应包含命令面板");
            palette.open();
            palette.set_return_focus(previous);
        }
        tree.mark_layout_dirty(PALETTE_ID);
        tree.invalidate_all();
        tree.request_layout();
        assert!(tree.set_focus(Some(PALETTE_ID.to_string())).is_ok());

        assert!(close_palette_with_focus(&mut tree));
        assert_eq!(tree.focus(), Some(previous));
    }

    #[test]
    fn inspector_polls_shared_state_in_idle() {
        let shared = SharedApp::new(AppState::default());
        let mut tree = build_inspector_window(&shared.snapshot());
        let mut host = InspectorHost {
            shared: shared.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            desktop: None,
        };
        host.idle(&mut tree);
        let first = label_text(&mut tree, INSPECTOR_TASK_ID);
        assert!(first.contains("整理 0.13 发布说明"));

        shared.update(|state| {
            state.selected = 2;
            state.auto_save = false;
        });
        host.idle(&mut tree);
        let second = label_text(&mut tree, INSPECTOR_TASK_ID);
        assert!(second.contains("复核多窗口会话"));
        assert!(label_text(&mut tree, INSPECTOR_AUTOSAVE_ID).contains("关闭"));
        assert_ne!(first, second);
    }

    #[test]
    fn preferences_switch_writes_shared_auto_save() {
        let shared = SharedApp::new(AppState::default());
        let mut tree = build_preferences_window(&shared.snapshot());
        assert_eq!(switch_checked(&tree), Some(true));
        assert_eq!(
            tree.find(PREF_HELP_ID).expect("preferences help").role().0,
            "panel"
        );
        let mut help_summary = None;
        tree.with_node_mut(PREF_HELP_ID, &mut |node| {
            if let Some(accordion) = node
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Accordion>())
            {
                help_summary = Some((accordion.sections().len(), accordion.open_count()));
            }
        });
        assert_eq!(help_summary, Some((2, 1)));

        let mut host = PreferencesHost {
            shared: shared.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            desktop: None,
        };
        assert!(host.command(&mut tree, Command::app(CMD_AUTOSAVE, Json::Bool(false))));
        assert!(!shared.snapshot().auto_save);
        assert!(label_text(&mut tree, PREF_STATUS_ID).contains("关闭"));

        let rebuilt = build_preferences_window(&shared.snapshot());
        assert_eq!(switch_checked(&rebuilt), Some(false));
    }
}
