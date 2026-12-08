//! 三窗口共享的业务模型，以及不依赖窗口环境的校验/保存逻辑。
//!
//! 参考应用刻意把“数据”和“控件”分开：表格、检查器和偏好设置都读写同一个
//! [`AppState`]，但它们彼此不持有对方的指针。这样单元测试可以直接覆盖默认
//! 数据、日期校验和保存行为，而不需要创建窗口。

use std::fmt;

use y901::widgets::Date;

/// 截止日期允许的最早值。
pub const MIN_DUE: Date = Date {
    year: 2026,
    month: 1,
    day: 1,
};
/// 截止日期允许的最晚值。
pub const MAX_DUE: Date = Date {
    year: 2030,
    month: 12,
    day: 31,
};
/// 新建任务时的默认日期。
pub const DEFAULT_DUE: Date = Date {
    year: 2026,
    month: 12,
    day: 31,
};

/// 任务状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    /// 待处理。
    Todo,
    /// 进行中。
    Doing,
    /// 已完成。
    Done,
}

impl TaskStatus {
    /// 表格和检查器显示的状态文字。
    pub fn label(self) -> &'static str {
        match self {
            Self::Todo => "待处理",
            Self::Doing => "进行中",
            Self::Done => "已完成",
        }
    }

    /// 从用户输入解析状态；只接受三种显示文字。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "待处理" => Some(Self::Todo),
            "进行中" => Some(Self::Doing),
            "已完成" => Some(Self::Done),
            _ => None,
        }
    }
}

/// 一条任务。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// 任务名称。
    pub title: String,
    /// 当前状态。
    pub status: TaskStatus,
    /// 截止日期。
    pub due: Date,
}

impl Task {
    /// 创建任务。
    pub fn new(title: impl Into<String>, status: TaskStatus, due: Date) -> Self {
        Self {
            title: title.into(),
            status,
            due,
        }
    }

    /// 表格一行（顺序必须与主窗口的列定义一致）。
    pub fn cells(&self) -> Vec<String> {
        vec![
            self.title.clone(),
            self.status.label().to_string(),
            self.due.format(),
        ]
    }
}

/// 三窗口共享的应用状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppState {
    /// 全部任务。
    pub tasks: Vec<Task>,
    /// 当前选中任务的数据下标。
    pub selected: usize,
    /// 自动保存开关；偏好窗口写，检查器和主窗口读。
    pub auto_save: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            tasks: default_tasks(),
            selected: 0,
            auto_save: true,
        }
    }
}

impl AppState {
    /// 当前选中的任务；没有任务或下标失效时返回 `None`。
    pub fn selected_task(&self) -> Option<&Task> {
        self.tasks.get(self.selected)
    }

    /// 当前选中的任务下标；没有任务时返回 `None`。
    pub fn selected_index(&self) -> Option<usize> {
        (self.selected < self.tasks.len()).then_some(self.selected)
    }

    /// 主表格的全部行。
    pub fn table_rows(&self) -> Vec<Vec<String>> {
        self.tasks.iter().map(Task::cells).collect()
    }

    /// 自动保存开关的显示文字。
    pub fn auto_save_label(&self) -> &'static str {
        if self.auto_save {
            "开启"
        } else {
            "关闭"
        }
    }
}

/// 默认任务。日期固定，保证示例和测试可重复。
pub fn default_tasks() -> Vec<Task> {
    vec![
        Task::new(
            "整理 0.13 发布说明",
            TaskStatus::Doing,
            Date {
                year: 2026,
                month: 12,
                day: 12,
            },
        ),
        Task::new(
            "补齐 Web 读屏冒烟",
            TaskStatus::Todo,
            Date {
                year: 2026,
                month: 12,
                day: 15,
            },
        ),
        Task::new(
            "复核多窗口会话",
            TaskStatus::Done,
            Date {
                year: 2026,
                month: 12,
                day: 9,
            },
        ),
        Task::new(
            "归档 M4 参考应用证据",
            TaskStatus::Todo,
            Date {
                year: 2026,
                month: 12,
                day: 20,
            },
        ),
    ]
}

/// 检查器展示所需的文字快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectorLines {
    /// 任务名称。
    pub task: String,
    /// 任务状态。
    pub status: String,
    /// 截止日期。
    pub due: String,
    /// 自动保存状态。
    pub autosave: String,
    /// 选中位置。
    pub position: String,
}

/// 从共享状态派生检查器文字。
pub fn inspector_lines(state: &AppState) -> InspectorLines {
    match state.selected_task() {
        Some(task) => InspectorLines {
            task: format!("任务：{}", task.title),
            status: format!("状态：{}", task.status.label()),
            due: format!("截止：{}", task.due.format()),
            autosave: format!("自动保存：{}", state.auto_save_label()),
            position: format!("位置：第 {} / {} 条", state.selected + 1, state.tasks.len()),
        },
        None => InspectorLines {
            task: "任务：未选择".to_string(),
            status: "状态：—".to_string(),
            due: "截止：—".to_string(),
            autosave: format!("自动保存：{}", state.auto_save_label()),
            position: format!("位置：0 / {} 条", state.tasks.len()),
        },
    }
}

/// 校验/保存失败的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftError {
    /// 任务名称为空。
    MissingTitle,
    /// 没有选择截止日期。
    MissingDue,
    /// 日期文本不是合法的 `YYYY-MM-DD`。
    InvalidDue,
    /// 日期超出允许范围。
    DueOutOfRange,
    /// 要编辑的任务下标已经失效。
    TaskNotFound,
    /// 状态文字不是三种合法值之一。
    InvalidStatus,
    /// 表格列下标不受支持。
    InvalidCell,
}

impl DraftError {
    /// 用户可见的中文错误文字。
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingTitle => "请输入任务名称",
            Self::MissingDue => "请选择截止日期",
            Self::InvalidDue => "日期格式应为 YYYY-MM-DD",
            Self::DueOutOfRange => "截止日期超出允许范围",
            Self::TaskNotFound => "任务已经不存在",
            Self::InvalidStatus => "状态只能是“待处理”“进行中”或“已完成”",
            Self::InvalidCell => "该表格列不可编辑",
        }
    }
}

impl fmt::Display for DraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for DraftError {}

/// 校验一个已经由日期控件解析出来的值。
pub fn validate_due(due: Option<Date>) -> Result<Date, DraftError> {
    let due = due.ok_or(DraftError::MissingDue)?;
    if due < MIN_DUE || due > MAX_DUE {
        return Err(DraftError::DueOutOfRange);
    }
    Ok(due)
}

/// 解析并校验 `YYYY-MM-DD` 文本；表格单元格编辑走这条路径。
pub fn parse_due_text(text: &str) -> Result<Date, DraftError> {
    let due = Date::parse(text.trim()).ok_or(DraftError::InvalidDue)?;
    validate_due(Some(due))
}

/// 校验任务名称与截止日期。
pub fn validate_draft(title: &str, due: Option<Date>) -> Result<Date, DraftError> {
    if title.trim().is_empty() {
        return Err(DraftError::MissingTitle);
    }
    validate_due(due)
}

/// 保存一个新建或编辑中的任务，返回保存后的数据下标。
///
/// 只有校验通过才会修改 `state`；失败时调用方可以保留对话框并显示错误。
pub fn save_task(
    state: &mut AppState,
    editing: Option<usize>,
    title: &str,
    due: Option<Date>,
) -> Result<usize, DraftError> {
    let due = validate_draft(title, due)?;
    let title = title.trim().to_string();
    let index = match editing {
        Some(index) if index < state.tasks.len() => {
            state.tasks[index].title = title;
            state.tasks[index].due = due;
            index
        }
        Some(_) => return Err(DraftError::TaskNotFound),
        None => {
            state.tasks.push(Task {
                title,
                status: TaskStatus::Todo,
                due,
            });
            state.tasks.len() - 1
        }
    };
    state.selected = index;
    Ok(index)
}

/// 应用一次表格单元格编辑。
///
/// 第 0 列是任务名称，第 1 列是状态，第 2 列是截止日期。失败时状态保持
/// 不变，调用方应刷新表格以丢弃控件内部的临时编辑值。
pub fn apply_cell_edit(
    state: &mut AppState,
    row: usize,
    column: usize,
    new: &str,
) -> Result<(), DraftError> {
    let Some(task) = state.tasks.get_mut(row) else {
        return Err(DraftError::TaskNotFound);
    };
    match column {
        0 => {
            let title = new.trim();
            if title.is_empty() {
                return Err(DraftError::MissingTitle);
            }
            task.title = title.to_string();
        }
        1 => {
            task.status = TaskStatus::parse(new).ok_or(DraftError::InvalidStatus)?;
        }
        2 => {
            task.due = parse_due_text(new)?;
        }
        _ => return Err(DraftError::InvalidCell),
    }
    state.selected = row;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_state_has_stable_data() {
        let state = AppState::default();
        assert_eq!(state.tasks.len(), 4);
        assert_eq!(state.selected, 0);
        assert!(state.auto_save);
        assert_eq!(
            state.selected_task().map(|task| task.title.as_str()),
            Some("整理 0.13 发布说明")
        );
        assert_eq!(state.table_rows().len(), 4);
    }

    #[test]
    fn date_validation_rejects_missing_invalid_and_out_of_range() {
        assert_eq!(validate_due(None), Err(DraftError::MissingDue));
        assert!(Date::parse("2026-02-30").is_none());
        assert_eq!(parse_due_text("2026-02-30"), Err(DraftError::InvalidDue));
        assert_eq!(parse_due_text("2025-12-31"), Err(DraftError::DueOutOfRange));
        assert_eq!(parse_due_text("2031-01-01"), Err(DraftError::DueOutOfRange));
        assert_eq!(
            parse_due_text("2026-12-12"),
            Ok(Date {
                year: 2026,
                month: 12,
                day: 12
            })
        );
    }

    #[test]
    fn save_task_validates_before_mutating() {
        let mut state = AppState::default();
        let before = state.clone();
        assert_eq!(
            save_task(&mut state, None, "   ", Some(DEFAULT_DUE)),
            Err(DraftError::MissingTitle)
        );
        assert_eq!(
            save_task(&mut state, None, "新任务", None),
            Err(DraftError::MissingDue)
        );
        assert_eq!(state, before, "校验失败不得修改共享状态");

        let saved = save_task(
            &mut state,
            None,
            "  新增任务  ",
            Some(Date {
                year: 2026,
                month: 12,
                day: 24,
            }),
        )
        .expect("合法草稿应保存成功");
        assert_eq!(saved, 4);
        assert_eq!(state.tasks.len(), 5);
        assert_eq!(state.selected, 4);
        assert_eq!(state.tasks[4].title, "新增任务");
        assert_eq!(state.tasks[4].status, TaskStatus::Todo);

        let edited = save_task(
            &mut state,
            Some(0),
            "整理 0.13 发布说明（修订）",
            Some(DEFAULT_DUE),
        )
        .expect("编辑已存在任务应成功");
        assert_eq!(edited, 0);
        assert_eq!(state.tasks.len(), 5);
        assert_eq!(state.selected, 0);
        assert_eq!(
            save_task(&mut state, Some(99), "无效下标", Some(DEFAULT_DUE)),
            Err(DraftError::TaskNotFound)
        );
    }

    #[test]
    fn cell_edit_updates_model_and_rejects_invalid_values() {
        let mut state = AppState::default();
        apply_cell_edit(&mut state, 1, 1, "进行中").expect("合法状态");
        assert_eq!(state.tasks[1].status, TaskStatus::Doing);
        assert_eq!(state.selected, 1);

        let before = state.tasks[1].due;
        assert_eq!(
            apply_cell_edit(&mut state, 1, 2, "2026-02-30"),
            Err(DraftError::InvalidDue)
        );
        assert_eq!(state.tasks[1].due, before, "非法日期不得写入");
        assert_eq!(
            apply_cell_edit(&mut state, 1, 1, "未知状态"),
            Err(DraftError::InvalidStatus)
        );
        assert_eq!(
            apply_cell_edit(&mut state, 99, 0, "不存在"),
            Err(DraftError::TaskNotFound)
        );
    }
}
