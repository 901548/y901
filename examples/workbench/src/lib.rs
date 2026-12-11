//! Y901 0.13 M4 参考应用：三窗口任务工作台。
//!
//! - 桌面：`create_runtime().run_session` 同时打开主工作区、检查器和偏好设置，
//!   主窗口可在运行期新建/关闭/聚焦另外两个窗口；
//! - Web：同一套主工作区构建函数降级为单窗口；
//! - 业务状态由三窗口共享，检查器只在 `idle` 中轮询读取，不使用内部通道。
//!
//! 运行：
//!
//! ```text
//! cargo run --manifest-path examples/workbench/Cargo.toml
//! ```

#![deny(missing_docs)]

mod ids;
mod model;
mod ui;

pub use ids::{
    CMD_AUTOSAVE, CMD_CANCEL_TASK, CMD_CLOSE_INSPECTOR, CMD_CLOSE_PREFERENCES, CMD_EDIT_TASK,
    CMD_FOCUS_INSPECTOR, CMD_FOCUS_PREFERENCES, CMD_NEW_TASK, CMD_OPEN_PALETTE, CMD_PALETTE_SELECT,
    CMD_QUIT, CMD_SAVE_TASK, CMD_TABLE_EDIT, CMD_TABLE_SELECT, CMD_TOAST_EVENT, DIALOG_ID,
    DUE_FIELD_ID, DUE_PICKER_ID, INSPECTOR_AUTOSAVE_ID, INSPECTOR_DUE_ID, INSPECTOR_POSITION_ID,
    INSPECTOR_STATUS_ID, INSPECTOR_TASK_ID, INSPECTOR_TITLE, MAIN_ROOT_ID, MAIN_TITLE, PALETTE_ID,
    PREFERENCES_TITLE, PREF_HELP_ID, PREF_STATUS_ID, PREF_SWITCH_ID, STATUS_ID, TABLE_ID,
    TITLE_FIELD_ID, TITLE_INPUT_ID, TOASTS_ID,
};
pub use model::{
    apply_cell_edit, default_tasks, inspector_lines, parse_due_text, save_task, validate_draft,
    validate_due, AppState, DraftError, InspectorLines, Task, TaskStatus, DEFAULT_DUE, MAX_DUE,
    MIN_DUE,
};
pub use ui::{build_inspector_window, build_main_workspace, build_preferences_window};

/// 在当前平台启动工作台。
///
/// 桌面使用多窗口会话；Web 使用单 canvas 降级入口。
pub fn run() -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        ui::run_desktop()
    }
    #[cfg(target_arch = "wasm32")]
    {
        ui::run_web()
    }
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

/// 浏览器入口；`wasm-pack` 会把它导出成 `start()`。
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn start() -> Result<(), JsValue> {
    run().map_err(|error| JsValue::from_str(&error))
}
