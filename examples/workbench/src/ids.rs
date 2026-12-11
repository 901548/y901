//! 工作台使用的稳定 id 与命令名。
//!
//! 组件只发出命令，不直接调用其他窗口或业务对象；这些常量是 UI 与
//! `Host` 之间的唯一约定。

/// 主工作区窗口标题（同时用于把会话窗口映射回应用角色）。
pub const MAIN_TITLE: &str = "Y901 工作台";
/// 检查器窗口标题。
pub const INSPECTOR_TITLE: &str = "任务检查器";
/// 偏好设置窗口标题。
pub const PREFERENCES_TITLE: &str = "偏好设置";

/// 主工作区根节点。
pub const MAIN_ROOT_ID: &str = "workbench.root";
/// 任务表格。
pub const TABLE_ID: &str = "workbench.table";
/// 命令面板覆盖层。
pub const PALETTE_ID: &str = "workbench.palette";
/// 通知队列覆盖层。
pub const TOASTS_ID: &str = "workbench.toasts";
/// 任务编辑对话框。
pub const DIALOG_ID: &str = "workbench.dialog";
/// 任务名称字段包装。
pub const TITLE_FIELD_ID: &str = "workbench.dialog.title-field";
/// 任务名称输入框。
pub const TITLE_INPUT_ID: &str = "workbench.dialog.title";
/// 截止日期字段包装。
pub const DUE_FIELD_ID: &str = "workbench.dialog.due-field";
/// 截止日期选择器。
pub const DUE_PICKER_ID: &str = "workbench.dialog.due";
/// 主窗口底部状态栏。
pub const STATUS_ID: &str = "workbench.status";

/// 检查器中的任务标题。
pub const INSPECTOR_TASK_ID: &str = "inspector.task";
/// 检查器中的任务状态。
pub const INSPECTOR_STATUS_ID: &str = "inspector.status";
/// 检查器中的截止日期。
pub const INSPECTOR_DUE_ID: &str = "inspector.due";
/// 检查器中的自动保存状态。
pub const INSPECTOR_AUTOSAVE_ID: &str = "inspector.autosave";
/// 检查器中的位置提示。
pub const INSPECTOR_POSITION_ID: &str = "inspector.position";

/// 偏好设置中的自动保存开关。
pub const PREF_SWITCH_ID: &str = "preferences.auto-save";
/// 偏好设置中的状态文字。
pub const PREF_STATUS_ID: &str = "preferences.status";
/// 偏好设置中的可折叠帮助区。
pub const PREF_HELP_ID: &str = "preferences.help";

/// 新建任务（打开空白对话框）。
pub const CMD_NEW_TASK: &str = "workbench.task.new";
/// 编辑当前选中的任务。
pub const CMD_EDIT_TASK: &str = "workbench.task.edit";
/// 保存任务对话框。
pub const CMD_SAVE_TASK: &str = "workbench.task.save";
/// 取消任务对话框。
pub const CMD_CANCEL_TASK: &str = "workbench.task.cancel";
/// 打开命令面板。
pub const CMD_OPEN_PALETTE: &str = "workbench.palette.open";
/// 命令面板选中一条命令。
pub const CMD_PALETTE_SELECT: &str = "workbench.palette.select";
/// 表格选中行变化。
pub const CMD_TABLE_SELECT: &str = "workbench.table.select";
/// 表格单元格提交编辑。
pub const CMD_TABLE_EDIT: &str = "workbench.table.edit";
/// 通知队列动作。
pub const CMD_TOAST_EVENT: &str = "workbench.toast";
/// 偏好窗口切换自动保存。
pub const CMD_AUTOSAVE: &str = "workbench.preferences.autosave";

/// 打开或聚焦检查器。
pub const CMD_FOCUS_INSPECTOR: &str = "workbench.window.inspector.focus";
/// 关闭检查器。
pub const CMD_CLOSE_INSPECTOR: &str = "workbench.window.inspector.close";
/// 打开或聚焦偏好设置。
pub const CMD_FOCUS_PREFERENCES: &str = "workbench.window.preferences.focus";
/// 关闭偏好设置。
pub const CMD_CLOSE_PREFERENCES: &str = "workbench.window.preferences.close";
/// 结束整个窗口会话。
pub const CMD_QUIT: &str = "workbench.quit";
