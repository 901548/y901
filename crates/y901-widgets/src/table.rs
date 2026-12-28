//! Table：多列表格，**支持排序、程序化行过滤、列宽拖拽、虚拟滚动与键盘导航**。
//!
//! 为什么需要它：`ListView` 是单列的虚拟列表，而工具型应用的第一个界面几乎都是
//! "名称 / 大小 / 修改时间"这种**多列表格**。
//!
//! ## 为什么是"重写"而不是在旧实现上打补丁
//!
//! v0.2.x 的 `Table` 是"直接遍历全部行 + 溢出交给父容器裁剪"：数据一多就每帧
//! 遍历上万个 cell，而且没有滚动能力（滚轮事件无处可去）。这次按 `ListView` 的
//! 虚拟化模型重写：**只画可见行**，表头固定，滚动条独立，行高统一。
//!
//! ## 仍然刻意不做
//!
//! 可变行高、列冻结、列内联过滤。
//! 行高统一是虚拟滚动的前提（`ListView` 的可变行高走 prefix 累加，表格暂不需要）。
//!
//! ## 单元格编辑
//!
//! 默认不可编辑，现有表格行为不变。调用 [`Table::editable`] 后，选中单元格可按
//! `Enter` / `F2` 开始编辑，也可直接键入 [`UiEvent::Text`] 开始替换式编辑。
//! 编辑缓冲独立于 `rows`；只有验证通过并提交后才写回数据。`Compose` 只更新
//! 预编辑串，绝不写入 `rows`。编辑缓冲是单行语义：Unicode 段落分隔符、VT/FF
//! 和 CRLF 在进入缓冲或预编辑串前都归一化为一个空格。提交命令参数为
//! `{"row": 数据下标, "column": 列下标, "old": 旧值, "new": 新值}`。
//!
//! 程序化编辑（[`Table::begin_cell_edit`]、[`Table::set_editing_text`]、
//! [`Table::commit_cell_edit`] / [`Table::commit_cell_edit_with_command`]、
//! [`Table::sort_by`] 等）只修改控件自身状态，拿不到 `UiTree`。调用方在返回
//! `true` 或写回数据后必须按变化类型执行：
//! - 仅编辑态/选择/像素变化：`tree.invalidate(id)`；
//! - 排序或行数据变化导致尺寸/顺序变化：`tree.mark_layout_dirty(id)`、
//!   `tree.request_layout()`，然后再 `tree.invalidate(id)`。
//!
//! ## 多选
//!
//! `multi_select(true)` 开启后：单击替换选择，`Ctrl+单击` 切换单行，
//! `Shift+单击` 选择从锚点到目标行的**可见范围**，`Ctrl+Shift+单击` 追加该范围。
//! 键盘对应 `Space` 切换当前行、`Ctrl+A` 全选可见行、`Shift+方向键/Home/End/PageUp/PageDown`
//! 扩展范围。选择集合始终保存**数据下标**，排序与过滤不会让选择漂移到别的业务行；
//! 被过滤掉的行会自动从集合里移除。
//!
//! `selected_index()` 返回**活动行**（键盘焦点/锚点所在行）；在 `Ctrl+单击`
//! 取消选择后，活动行可以不在选择集合里，这与桌面文件列表的行为一致。
//! 需要读取完整集合时用 `selected_indices()` / `is_selected()` / `selection_len()`。
//! 行选择命令的 `args` 为
//! `{"row": 当前活动数据下标, "rows": [全部已选数据下标，升序], "selected_count": 已选行数}`；
//! 所有下标都是数据下标，不受排序或过滤后的显示位置影响。`row` 始终存在，活动行不在
//! 集合中时 `rows` 可为空。`selected_count` 是兼容字段，恒等于 `rows.len()`；新代码推荐
//! 直接读取 `rows`。
//!
//! ## 列宽拖拽
//!
//! 拖动两个相邻列之间的表头边界时，左右两列按**总宽不变**重分配：
//! 左列增加多少，右列就减少多少。这样纯 `Px` 表格不会在拖动后把右侧列挤出视口，
//! 也不需要框架暂时不提供的横向滚动条。弹性列和百分比列一旦被手动改宽，
//! 会变成显式宽度；其余弹性列继续吸收剩余空间。
//! 若之后窗口变窄、手工宽度总和超过行区域，所有列按比例压缩以避免内容被静默裁掉。
//!
//! 每列可设置 `min_width` / `max_width`，并用 `not_resizable()` 锁定边界。
//! 命中的边界属于左列；只有左右两列都允许调整时才能拖动。键盘用户可用
//! `Alt+←` / `Alt+→` 调整当前列与右邻列，和鼠标拖拽共用同一套边界约束。
//!
//! ## 排序语义
//!
//! - 点击表头：升序 → 降序 → 取消（三态循环），与桌面文件列表一致；
//! - 比较规则：两侧都能解析为数字时**按数值**，否则按小写字典序（稳定排序）；
//! - 排序只改**显示顺序**（`order`），不动 `rows` 本身；`selected_index()` 返回
//!   **数据下标**，因此排序不会让业务手里的选中行"变成另一行"；
//! - 设置 `sort_command` 时额外发一条命令，业务想自己排（例如服务端排序）就忽略内部排序。
//! - `multi_sort(true)` 开启多键手势：表头点击 / Enter 把列加入排序键链，同列仍按
//!   升序 → 降序 → 移除循环；程序侧可用 `set_sort_keys` 直接恢复完整键链。
//!
//! ## 行过滤
//!
//! 应用先按自己的业务数据计算需要显示的数据行下标，再调用 `set_visible_rows`。
//! 过滤只影响显示顺序、导航和虚拟滚动，不改 `rows`；`selected_index()` 仍是
//! 数据下标，排序与过滤变化都不会把业务手里的选中行"换成另一行"。
//!
//! 框架不持有业务谓词：搜索框、标签筛选或服务端结果都由应用解释，控件只接收
//! 可见行集合。`set_rows` 在数据真正变化时会清除过滤，避免旧的显示下标误伤新数据。
//! 所有行都被隐藏是合法状态，此时 `visible_len() == 0`，表头仍可点击排序。
//! 需要把表格当前显示顺序交回业务层时，用 `visible_indices()` 取数据下标切片；
//! 单点换算用 `data_index_at()` / `display_index_of()`，两者都只处理可见行。

use std::collections::BTreeSet;
use std::ops::Range;

use web_time::{Duration, Instant};
use y901_ui::theme::ThemeTokens;
use y901_ui::widget::{Dimension, FlexItem};
use y901_ui::{
    Align, BidiParagraph, Constraints, Cursor, DocumentSelection, EventCtx, EventPhase,
    EventResult, FontGeneration, InputKind, Modifiers, Pos, Rect, RenderCtx, Role, Semantics,
    ShapedLineLayout, Size, State, TextDirection, TextMetrics, TextRun, TextStoreCapabilities,
    TextStoreRevision, TextStoreSnapshot, TextStyle, TypographyStyle, UiEvent, Widget,
    DEFAULT_DOUBLE_CLICK_WINDOW,
};

use crate::{single_line_text, text_input::ime_surrounding_window};

/// 一列的定义。
///
/// `#[non_exhaustive]`：列的可选属性（排序开关、列宽拖拽与边界约束）只会增加，
/// 不设这个属性的话每加一项都是破坏性变更。
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TableColumn {
    /// 列标题。
    pub title: String,
    /// 列宽：`Px(w)` 固定；`Flex(f)` 按剩余宽度分配；`Percent(p)` 取整表宽度百分比。
    pub width: Dimension,
    /// 单元格文字对齐。
    pub align: Align,
    /// 是否允许点击表头排序（默认 `true`）。
    pub sortable: bool,
    /// 是否允许拖动本列右边界调整宽度（默认 `true`）。
    ///
    /// 边界必须同时满足左右两列都 `resizable` 才可拖动。
    pub resizable: bool,
    /// 拖拽时允许的最小逻辑宽度（默认 24px）。
    pub min_width: f32,
    /// 可选的拖拽最大逻辑宽度（`None` = 不限制）。
    pub max_width: Option<f32>,
}

impl TableColumn {
    /// 固定宽度的列。
    pub fn fixed(title: impl Into<String>, width: f32) -> Self {
        Self {
            title: title.into(),
            width: Dimension::Px(width),
            align: Align::Start,
            sortable: true,
            resizable: true,
            min_width: DEFAULT_COL_MIN_W,
            max_width: None,
        }
    }

    /// 弹性列（均分剩余宽度）。
    pub fn flex(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            width: Dimension::Flex(1.0),
            align: Align::Start,
            sortable: true,
            resizable: true,
            min_width: DEFAULT_COL_MIN_W,
            max_width: None,
        }
    }

    /// 设置对齐。
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// 禁止点击本列表头排序（例如纯图标列）。
    pub fn not_sortable(mut self) -> Self {
        self.sortable = false;
        self
    }

    /// 允许拖动本列右边界调整宽度（默认已开启）。
    pub fn resizable(mut self) -> Self {
        self.resizable = true;
        self
    }

    /// 锁定本列右边界，不允许拖拽调整。
    pub fn not_resizable(mut self) -> Self {
        self.resizable = false;
        self
    }

    /// 设置拖拽最小宽度（逻辑像素）。
    pub fn min_width(mut self, width: f32) -> Self {
        let width = if width.is_finite() {
            width.max(0.0)
        } else {
            DEFAULT_COL_MIN_W
        };
        self.min_width = width;
        if let Some(max) = self.max_width {
            self.max_width = Some(max.max(width));
        }
        self
    }

    /// 设置拖拽最大宽度（逻辑像素；非有限值会被忽略）。
    pub fn max_width(mut self, width: f32) -> Self {
        if width.is_finite() {
            self.max_width = Some(width.max(self.min_width));
        }
        self
    }
}

/// 排序方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortOrder {
    /// 升序（A→Z / 小→大）。
    Ascending,
    /// 降序（Z→A / 大→小）。
    Descending,
}

impl SortOrder {
    /// 反转方向。
    pub fn reversed(self) -> Self {
        match self {
            SortOrder::Ascending => SortOrder::Descending,
            SortOrder::Descending => SortOrder::Ascending,
        }
    }
}

/// 单元格编辑的只读快照。
///
/// `row` / `column` 是数据下标（不是排序后的显示下标）。`text` 是尚未提交的
/// 编辑缓冲，`preedit` 是 IME 组字串；两者都不会在提交前写入表格数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableCellEdit {
    row: usize,
    column: usize,
    text: String,
    preedit: String,
    cursor: usize,
    error: Option<String>,
}

impl TableCellEdit {
    /// 正在编辑的数据行下标。
    pub fn row(&self) -> usize {
        self.row
    }

    /// 正在编辑的列下标。
    pub fn column(&self) -> usize {
        self.column
    }

    /// 当前编辑缓冲（不含 IME 预编辑串）。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 当前 IME 预编辑串；空串表示没有正在组字。
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// 光标在 `text` 中的 UTF-8 字节偏移。
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 最近一次验证失败的错误说明。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 最近一次验证是否失败且尚未被后续编辑清除。
    pub fn is_invalid(&self) -> bool {
        self.error.is_some()
    }
}

/// [`TableCellEdit`] 的兼容名称。
pub type CellEditState = TableCellEdit;

type CellValidator = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// 表头高度（逻辑像素）。
const HEADER_H: f32 = 32.0;
/// 行高（所有行统一 —— 虚拟滚动的前提）。
const ROW_H: f32 = 28.0;
/// 单元格水平内边距。
const CELL_PAD: f32 = 12.0;
/// 弹性列的默认最小宽度。
const FLEX_MIN_W: f32 = 80.0;
/// 滚动条宽度。
const BAR_W: f32 = 6.0;
/// 滚动条滑块最小高度（逻辑像素；令牌非法时回退）。
const BAR_MIN_THUMB_H: f32 = 24.0;
/// 列宽拖拽的默认最小宽度（逻辑像素）。
const DEFAULT_COL_MIN_W: f32 = ThemeTokens::DEFAULT.spacing.xl;
/// 表头边界命中半径（逻辑像素，随 DPI 缩放）。
const RESIZE_HIT_SLOP: f32 = 4.0;
/// 键盘调整列宽时每次的步长（逻辑像素）。
const RESIZE_KEY_STEP: f32 = 8.0;

fn token_metric_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback.max(0.0)
    }
}
/// 正在拖拽的列宽边界。
#[derive(Clone, Copy, Debug)]
struct ColumnResize {
    /// 左列下标；右列是 `boundary + 1`。
    boundary: usize,
    /// 按下时的指针 x（布局坐标）。
    start_x: f32,
    /// 按下时左右两列的逻辑宽度。
    left_width: f32,
    right_width: f32,
    /// 本次拖拽是否真的改过宽度。
    moved: bool,
}

/// 一次左键按下的可提交目标。
///
/// `MouseUp` 只有在同一手势仍停在同一目标上时才提交，防止从其他控件按下后
/// 在表格上抬手造成“点击穿透”。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TablePressTarget {
    Header { column: usize },
    Row { row: usize, column: Option<usize> },
}

/// 一次成功提交携带的命令参数。
struct CommittedEdit {
    row: usize,
    column: usize,
    old: String,
    new: String,
}

impl CommittedEdit {
    fn args(&self) -> y901_ui::json::Json {
        y901_ui::json::Json::obj()
            .set("row", self.row as i32)
            .set("column", self.column as i32)
            .set("old", self.old.clone())
            .set("new", self.new.clone())
    }
}

/// 多列数据表格。
pub struct Table {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    /// 禁用后拒绝全部交互并从 Tab 顺序与可执行无障碍动作中退出。
    disabled: bool,
    /// 是否持有键盘焦点（由 `UiEvent::Focus` 镜像）。
    focused: bool,
    /// 焦点环是否可见：键盘/程序化聚焦为 true，指针聚焦为 false。
    focus_visible: bool,
    /// **当前活动列**（键盘 `←/→` 移动；读屏器用它播报"第几列"）。
    ///
    /// 为什么单独存：行选中（`selected`）与"当前单元格"是两件事 ——
    /// 读屏器需要知道"这一行、这一列"，只报整行等于让用户重新数格子。
    active_col: usize,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    columns: Vec<TableColumn>,
    /// 用户拖拽/编程设置的逻辑列宽；`None` 表示继续使用列定义里的 `Dimension`。
    column_widths: Vec<Option<f32>>,
    rows: Vec<Vec<String>>,
    /// 显示顺序：`order[display] = data_index`。排序只动它。
    order: Vec<usize>,
    /// 行过滤掩码：`None` = 全部可见；`Some[i]` 对应数据行 `i`。
    row_filter: Option<Vec<bool>>,
    /// 当前可见行数（缓存，避免每帧对 10 万行重新计数）。
    visible_count: usize,
    /// `order` 是否失效（排序变更或行数变更后置位）。
    order_dirty: bool,
    /// 选中行（**数据下标**，不随排序漂移）。
    ///
    /// 这是**活动行 / 锚点**：键盘移动和读屏器播报以它为准。
    /// 多选模式下它不一定在选择集合里（Ctrl+单击取消选择后焦点仍留在该行）。
    selected: Option<usize>,
    /// 多选集合（**数据下标**，BTreeSet 保证确定顺序）。
    selection: BTreeSet<usize>,
    /// Shift 范围选择的锚点（数据下标）。
    anchor: Option<usize>,
    /// 是否允许一次选择多行。
    multi_select: bool,
    /// 排序键链，第 0 项是主键；多键排序按这个顺序逐列比较。
    sort_keys: Vec<(usize, SortOrder)>,
    /// 是否让表头点击 / Enter 以“追加/切换键”的方式操作排序。
    multi_sort: bool,
    /// 行选择变化时发出的命令
    /// （args = {"row": 活动数据下标, "rows": [已选数据下标，升序],
    /// "selected_count": 已选行数}）。
    command: Option<y901_ui::Command>,
    /// 点击表头时额外发出的命令（args = {"column","descending"}）。
    sort_command: Option<y901_ui::Command>,
    /// 列宽拖拽结束时发出的命令
    /// （args = {"column","width","next_width"}，宽度为逻辑像素）。
    column_resize_command: Option<y901_ui::Command>,
    /// 是否允许编辑单元格（默认 `false`）。
    editable: bool,
    /// 单元格提交成功后发出的命令。
    edit_command: Option<y901_ui::Command>,
    /// 提交前验证编辑缓冲的回调。
    cell_validator: Option<CellValidator>,
    /// 程序化提交排队、等待下一次事件派发或 `take_pending_commands` 取走的命令。
    pending_commands: Vec<y901_ui::Command>,
    /// 当前编辑状态；数据下标不随排序/过滤变化。
    edit: Option<TableCellEdit>,
    /// 最近一帧渲染编辑单元格时算出的插入符锚点。
    ///
    /// 事件里的 `Compose` 只能覆盖发送组合串的输入法；微软拼音等 TSF 输入法
    /// 可能不发送 `WM_IME_COMPOSITION`，平台后端需要从焦点控件持续取锚点。
    /// 缓存在这里避免在 `Widget::ime_anchor(&self)` 里重复做文本 shaping。
    last_ime_anchor: Option<Pos>,
    /// 与上述锚点同帧缓存的完整插入符矩形。
    last_ime_caret_rect: Option<Rect>,
    /// 编辑缓冲、光标或组合生命周期变化时推进的 IME 快照修订号。
    text_store_revision: TextStoreRevision,
    /// 整个控件的矩形（含表头）。
    viewport: Rect,
    /// 行区域矩形（表头之下、滚动条之左）。
    inner: Rect,
    item: FlexItem,
    /// 可选样式覆盖（仅容器型表面）。
    style: Option<crate::style::WidgetStyle>,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// **DPI 缩放**（`measure` 里唯一写入点；未 measure 时 1.0 = 兜底）。
    scale: f32,
    /// 最近一次布局使用的字体 generation；render-only 变化时用于判断几何失效。
    layout_generation: Option<FontGeneration>,
    /// 当前实际行高（物理像素，包含 opt-in Typography 行高）。
    row_height_px: f32,
    /// 当前实际表头高度（物理像素，包含 opt-in Typography 行高）。
    header_height_px: f32,
    /// 最近一次布局使用的设计令牌，供 `&self` 几何查询读取。
    tokens: ThemeTokens,
    /// 悬停行（数据下标）。
    hovered_row: Option<usize>,
    /// 悬停列（表头）。
    hovered_header: Option<usize>,
    /// 上一次左键点击的可见单元格与时间（双击进入编辑）。
    last_cell_click: Option<(Instant, usize, usize)>,
    /// 双击同一可见单元格的最大间隔。应用可注入平台鼠标设置。
    double_click_window: Duration,
    /// `true` = 应用显式设置过间隔，平台注入值不得覆盖。
    double_click_window_explicit: bool,
    /// 竖向滚动偏移（像素，作用在行区域上）。
    offset: f32,
    /// 是否显示滚动条（内容高于行区域时）。
    show_bar: bool,
    /// 滚动条几何（自持，不用 `Scrollbar`）—— 后者内含 `Box<dyn FnMut>`，
    /// 会把 `Table` 从 `Send + Sync` 变成 `!Send + !Sync`（实测被 cargo-semver-checks 抓到）。
    bar_rect: Rect,
    bar_visible: bool,
    bar_thumb_ratio: f32,
    bar_start_ratio: f32,
    bar_dragging: bool,
    bar_style: Option<crate::style::WidgetStyle>,
    /// 正在拖拽的列边界。
    resize_drag: Option<ColumnResize>,
    /// 左键按下的表头/行目标；`MouseUp` 必须命中同一目标才提交。
    pressed: Option<TablePressTarget>,
    /// 最近一次安排时可见的整行数（PageUp/PageDown 用）。
    page_rows: usize,
}

/// 虚拟化数据表格的语义别名。
///
/// 与 [`Table`] 完全等价：行虚拟化、排序、过滤、选择与编辑契约不变。
pub type VirtualizedTable = Table;

/// 数据网格（DataGrid）的语义别名。
///
/// 与 [`Table`] 完全等价，供"多列可编辑数据网格"场景使用同一实现。
pub type DataGrid = Table;

impl Table {
    /// 当前活动列（列数变少时自动夹到合法范围）。
    /// 活动格的节点 id（与 `a11y_virtual_children` 合成的单元格 id 同构）。
    ///
    /// 只有目标单元格**确实出现在本次快照里**时才返回 `Some`：
    /// 没有选中行、没有列，或选中行已滚出可见区时都必须返回 `None`。
    /// `aria-activedescendant` / AccessKit 只接受同一棵树里的节点；给一个
    /// 占位 id 会被平台层丢弃，还会在每帧打印悬空引用警告。
    fn active_cell_position(&self) -> Option<(usize, usize)> {
        if self.columns.is_empty() || self.visible_count == 0 || self.inner.h <= 0.0 {
            return None;
        }
        let (data_row, col) = match self.edit.as_ref() {
            Some(edit) => (edit.row, edit.column),
            None => (self.selected?, self.active_col_effective()),
        };
        if col >= self.columns.len() {
            return None;
        }
        // **只读**算显示序号：`display_of` 会触发 `ensure_order`（需要 &mut），
        // 而 `semantics()` 只有 `&self`。这里必须使用与 `a11y_virtual_children`
        // 同一份 `order`，即使它暂时是上一帧的顺序；按数据下标冒充显示下标会在
        // 排序后把 active descendant 指向另一行。
        if self.order.len() != self.visible_count {
            return None;
        }
        let display = if self.row_visible(data_row) {
            self.order.iter().position(|i| *i == data_row)
        } else {
            None
        };
        let display = display?;
        (self.visible_range().contains(&display) && self.display_row_intersects_inner(display))
            .then_some((display, col))
    }

    fn active_cell_id(&self) -> Option<String> {
        self.active_cell_position()
            .map(|(display, col)| format!("{}#r{}c{}", self.id, display, col))
    }

    fn active_col_effective(&self) -> usize {
        self.active_col.min(self.columns.len().saturating_sub(1))
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 语义里曾经把内部 id（和行数）拼进名字，读屏器会把实现细节念出来。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 创建空表。
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            label: String::new(),
            disabled: false,
            focused: false,
            focus_visible: false,
            active_col: 0,
            id,
            key,
            columns: Vec::new(),
            column_widths: Vec::new(),
            rows: Vec::new(),
            order: Vec::new(),
            row_filter: None,
            visible_count: 0,
            order_dirty: true,
            selected: None,
            selection: BTreeSet::new(),
            anchor: None,
            multi_select: false,
            sort_keys: Vec::new(),
            multi_sort: false,
            command: None,
            sort_command: None,
            column_resize_command: None,
            editable: false,
            edit_command: None,
            cell_validator: None,
            pending_commands: Vec::new(),
            edit: None,
            last_ime_anchor: None,
            last_ime_caret_rect: None,
            text_store_revision: TextStoreRevision::new(0),
            viewport: Rect::ZERO,
            inner: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            typography: None,
            scale: 1.0,
            layout_generation: None,
            row_height_px: ROW_H,
            header_height_px: HEADER_H,
            tokens: ThemeTokens::DEFAULT,
            hovered_row: None,
            hovered_header: None,
            last_cell_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            offset: 0.0,
            show_bar: false,
            bar_rect: Rect::ZERO,
            bar_visible: false,
            bar_thumb_ratio: 1.0,
            bar_start_ratio: 0.0,
            bar_dragging: false,
            bar_style: None,
            resize_drag: None,
            pressed: None,
            page_rows: 1,
        }
    }

    /// 禁用表格（构建器版）。
    ///
    /// 禁用后保留数据、排序、选择与滚动位置用于展示，但拒绝键盘、指针、
    /// 滚轮和无障碍动作，不再进入 Tab 顺序，并以主题 `disabled_opacity`
    /// 统一弱化整张表的绘制。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.apply_disabled(disabled);
        self
    }

    /// 运行时切换禁用状态；返回状态是否真的变化。
    ///
    /// 变为禁用时立即清除悬停、焦点环、编辑预编辑与活动指针手势；数据和
    /// 已提交的排序/选择/滚动位置保持不变。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.apply_disabled(disabled);
        true
    }

    /// 当前是否被禁用。
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn apply_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.hovered_row = None;
            self.hovered_header = None;
            self.bar_dragging = false;
            self.resize_drag = None;
            self.pressed = None;
            self.last_cell_click = None;
            let had_preedit = self
                .edit
                .as_mut()
                .is_some_and(|edit| !std::mem::take(&mut edit.preedit).is_empty());
            if had_preedit {
                self.bump_text_store_revision();
            }
        }
        self.invalidate_ime_anchor();
    }

    /// 追加一列。
    pub fn column(mut self, column: TableColumn) -> Self {
        self.columns.push(column);
        self.column_widths.push(None);
        self
    }

    /// 追加一行（单元格数量不足时补空串，多余时忽略）。
    pub fn row(mut self, cells: Vec<String>) -> Self {
        self.rows.push(cells);
        if let Some(filter) = self.row_filter.as_mut() {
            filter.push(true);
        }
        self.visible_count += 1;
        self.order_dirty = true;
        self.selected = self.selected.filter(|i| *i < self.rows.len());
        self.anchor = self.anchor.filter(|i| *i < self.rows.len());
        self.invalidate_ime_anchor();
        self
    }

    /// 批量替换全部行（数据刷新用；保留排序与选中）。
    pub fn set_rows(&mut self, rows: Vec<Vec<String>>) -> bool {
        if self.rows.len() == rows.len() && self.rows == rows {
            return false;
        }
        self.rows = rows;
        // 整体换数据会改变单元格身份；继续提交旧缓冲会覆盖一条无关业务行。
        let had_edit = self.edit.is_some();
        self.edit = None;
        self.last_cell_click = None;
        // 数据身份已经变化，旧的可见行下标不能继续沿用。
        self.row_filter = None;
        self.visible_count = self.rows.len();
        self.order_dirty = true;
        if let Some(sel) = self.selected {
            if sel >= self.rows.len() {
                self.selected = None;
            }
        }
        self.selection.retain(|row| *row < self.rows.len());
        self.anchor = self.anchor.filter(|row| *row < self.rows.len());
        self.normalize_selection();
        if had_edit {
            self.bump_text_store_revision();
        }
        self.invalidate_ime_anchor();
        true
    }

    /// 只显示给定的**数据行下标**（不是排序后的显示位置）。
    ///
    /// 任一越界或重复下标会整次拒绝，现有过滤保持不变。空集合表示全部隐藏；
    /// 传入全部行等价于 `show_all_rows()`。过滤变化会把已隐藏的选中行清空，
    /// 并把滚动位置归零。
    pub fn set_visible_rows(&mut self, rows: impl IntoIterator<Item = usize>) -> bool {
        let n = self.rows.len();
        let mut mask = vec![false; n];
        for row in rows {
            if row >= n || mask[row] {
                return false;
            }
            mask[row] = true;
        }
        self.apply_row_filter(Self::normalized_row_filter(mask))
    }

    /// 当前可见数据下标，按**排序后的显示顺序**排列。
    ///
    /// 返回值是 `rows` 的下标，不是显示位置；调用后会按需刷新内部排序顺序。
    /// 所有行都被过滤掉时返回空切片。需要持久化显示顺序时可 `to_vec()` 复制。
    pub fn visible_indices(&mut self) -> &[usize] {
        self.ensure_order();
        &self.order
    }

    /// 第 `display` 个显示行对应的数据下标。
    ///
    /// `display` 从 0 开始，使用当前排序与过滤后的顺序；越界返回 `None`。
    pub fn data_index_at(&mut self, display: usize) -> Option<usize> {
        self.ensure_order();
        self.order.get(display).copied()
    }

    /// 数据下标在当前显示顺序中的位置；隐藏行或越界返回 `None`。
    pub fn display_index_of(&mut self, data_index: usize) -> Option<usize> {
        if data_index >= self.rows.len() {
            return None;
        }
        self.display_of(data_index)
    }

    /// 设置单个数据行的可见性；越界或状态未变化时返回 `false`。
    pub fn set_row_visible(&mut self, row: usize, visible: bool) -> bool {
        if row >= self.rows.len() || self.row_visible(row) == visible {
            return false;
        }
        let mut mask = match &self.row_filter {
            Some(mask) => mask.clone(),
            None => vec![true; self.rows.len()],
        };
        mask[row] = visible;
        self.apply_row_filter(Self::normalized_row_filter(mask))
    }

    /// 清除行过滤，恢复全部行可见。
    pub fn show_all_rows(&mut self) -> bool {
        self.apply_row_filter(None)
    }

    /// 当前是否启用了行过滤。
    pub fn row_filter_active(&self) -> bool {
        self.row_filter.is_some()
    }

    /// 某个数据行当前是否可见；越界返回 `false`。
    pub fn row_visible(&self, row: usize) -> bool {
        row < self.rows.len()
            && self
                .row_filter
                .as_ref()
                .is_none_or(|mask| mask.get(row).copied().unwrap_or(false))
    }

    /// 当前可见行数（受行过滤影响）。
    pub fn visible_len(&self) -> usize {
        self.visible_count
    }

    /// 设置选中行（数据下标；越界或隐藏会被忽略）。
    ///
    /// 这是**单选**入口：即使当前处于多选模式，也会把选择集合收缩到这一行。
    pub fn selected(mut self, index: Option<usize>) -> Self {
        let index = index.filter(|i| self.row_visible(*i));
        self.selected = index;
        self.selection = index.into_iter().collect();
        self.anchor = index;
        self
    }

    /// 以编程方式设置选中行，并把该行滚入可见区。
    ///
    /// 与 [`Table::select_many`] 不同，本方法始终是单选语义：多选模式下也会
    /// 清掉其它已选行。
    pub fn select(&mut self, index: Option<usize>) -> bool {
        let index = index.filter(|i| self.row_visible(*i));
        let selection: BTreeSet<usize> = index.into_iter().collect();
        if self.selected == index && self.selection == selection && self.anchor == index {
            return false;
        }
        self.selected = index;
        self.selection = selection;
        self.anchor = index;
        self.scroll_selected_into_view();
        true
    }

    /// 开启或关闭多选模式（builder 版本）。
    pub fn multi_select(mut self, enabled: bool) -> Self {
        self.set_multi_select(enabled);
        self
    }

    /// 开启/关闭多选模式；返回状态是否真的变化。
    ///
    /// 关闭多选时，选择集合收缩为当前活动行，避免留下用户看不见的多选状态。
    pub fn set_multi_select(&mut self, enabled: bool) -> bool {
        if self.multi_select == enabled {
            return false;
        }
        self.multi_select = enabled;
        if enabled {
            if self.anchor.is_none() {
                self.anchor = self.selected;
            }
        } else {
            self.selection = self.selected.into_iter().collect();
            self.anchor = self.selected;
        }
        self.invalidate_ime_anchor();
        true
    }

    /// 当前是否处于多选模式。
    pub fn is_multi_select(&self) -> bool {
        self.multi_select
    }

    /// 当前活动行（数据下标）。多选模式下它可能不在选择集合里。
    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    /// Shift 范围选择的锚点（数据下标）。
    pub fn anchor_index(&self) -> Option<usize> {
        self.anchor
    }

    /// 全部已选行（**数据下标**，按升序返回）。
    pub fn selected_indices(&self) -> Vec<usize> {
        self.selection.iter().copied().collect()
    }

    /// 某个数据行是否在当前选择集合里。
    pub fn is_selected(&self, data_index: usize) -> bool {
        self.selection.contains(&data_index)
    }

    /// 已选行数量。
    pub fn selection_len(&self) -> usize {
        self.selection.len()
    }

    /// 用一组数据下标替换选择集合。
    ///
    /// - 空集合等价于 [`Table::clear_selection`]；
    /// - 任一越界或当前不可见的行会整次拒绝，现有选择保持不变；
    /// - 重复下标会被忽略；
    /// - 单选模式下传入多于一行同样整次拒绝；
    /// - 活动行优先保持当前活动行，否则取显示顺序里的第一行。
    pub fn select_many(&mut self, rows: impl IntoIterator<Item = usize>) -> bool {
        let mut next = BTreeSet::new();
        for row in rows {
            if !self.row_visible(row) {
                return false;
            }
            next.insert(row);
        }
        if !self.multi_select && next.len() > 1 {
            return false;
        }
        self.ensure_order();
        let active = self
            .selected
            .filter(|row| next.contains(row))
            .or_else(|| self.order.iter().copied().find(|row| next.contains(row)));
        if self.selection == next && self.selected == active && self.anchor == active {
            return false;
        }
        self.selection = next;
        self.selected = active;
        self.anchor = active;
        self.scroll_selected_into_view();
        true
    }

    /// 清空活动行与选择集合。
    pub fn clear_selection(&mut self) -> bool {
        if self.selected.is_none() && self.selection.is_empty() && self.anchor.is_none() {
            return false;
        }
        self.selected = None;
        self.selection.clear();
        self.anchor = None;
        true
    }

    /// 行选择变化时发出的命令。
    ///
    /// `args` 为
    /// `{"row": 当前活动数据下标, "rows": [全部已选数据下标，升序], "selected_count": 已选行数}`。
    /// 所有下标都是数据下标，不是排序或过滤后的显示下标。`row` 保持历史语义，始终表示
    /// 当前活动行；`rows` 来自完整选择集合，单选时等于 `[row]`。`Ctrl+单击` 取消选择后
    /// 活动行仍在 `row` 中，但它可以不在 `rows` 里，此时 `rows` 可能为空。`selected_count`
    /// 是兼容字段，恒等于 `rows.len()`；新消费者推荐直接读取 `rows`。
    pub fn command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 点击表头排序时额外发出的命令（不设置则不通知，只做内部排序）。
    pub fn sort_command(mut self, cmd: y901_ui::Command) -> Self {
        self.sort_command = Some(cmd);
        self
    }

    /// 列宽拖拽结束时发出的命令。
    ///
    /// `args` 为 `{"column": 左列下标, "width": 左列新宽度,
    /// "next_width": 右列新宽度}`，宽度单位是逻辑像素。
    pub fn column_resize_command(mut self, cmd: y901_ui::Command) -> Self {
        self.column_resize_command = Some(cmd);
        self
    }

    /// 开启或关闭单元格编辑（默认关闭）。
    ///
    /// 关闭时会取消尚未提交的编辑，避免已有 edit_command 在“不可编辑”状态下
    /// 被键盘路径意外提交。
    pub fn editable(mut self, enabled: bool) -> Self {
        self.editable = enabled;
        if !enabled {
            self.edit = None;
        }
        self
    }

    /// 当前是否允许单元格编辑。
    pub fn is_editable(&self) -> bool {
        self.editable
    }

    /// 设置双击进入编辑的最大间隔。
    ///
    /// 未调用本方法时，控件跟随 `UiTree::set_double_click_window` 注入的平台值；
    /// 平台未提供时使用 400ms 兜底。调用本方法后，该值优先于平台值。
    /// `Duration::ZERO` 等价于禁用双击进入编辑。
    pub fn double_click_window(mut self, window: Duration) -> Self {
        self.double_click_window = window;
        self.double_click_window_explicit = true;
        self
    }

    /// 当前双击判定间隔。
    pub fn get_double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 单元格提交成功后发出的命令。
    ///
    /// 参数为 `{"row": 数据下标, "column": 列下标, "old": 旧值, "new": 新值}`。
    /// 验证失败不更新 `rows`，也不发命令。
    pub fn edit_command(mut self, cmd: y901_ui::Command) -> Self {
        self.edit_command = Some(cmd);
        self
    }

    /// 设置提交前验证回调。
    ///
    /// 回调收到的 `&str` 是当前编辑缓冲（不含 IME 预编辑串）。返回 `Err(msg)`
    /// 时拒绝提交，表格保持编辑态、输入与光标不变，并通过 [`Table::edit_error`]
    /// 暴露说明。
    pub fn cell_validator(
        mut self,
        validator: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.cell_validator = Some(Box::new(validator));
        self
    }

    /// 开始编辑指定数据行/列；成功返回 `true`。
    ///
    /// 仅当表格已开启编辑、行列有效且该数据行当前可见时成功。若已经在该格编辑，
    /// 重复调用返回 `true` 且保留现有缓冲；若要切换到另一格，必须先提交或取消，
    /// 防止未提交输入被静默丢弃。
    pub fn begin_cell_edit(&mut self, row: usize, column: usize) -> bool {
        if !self.editable
            || column >= self.columns.len()
            || row >= self.rows.len()
            || !self.row_visible(row)
        {
            return false;
        }
        if let Some(edit) = self.edit.as_ref() {
            return edit.row == row && edit.column == column;
        }
        let text = self
            .rows
            .get(row)
            .and_then(|cells| cells.get(column))
            .cloned()
            .unwrap_or_default();
        self.active_col = column;
        let _ = self.select(Some(row));
        self.last_cell_click = None;
        // 编辑目标已变化；旧单元格的渲染缓存不能先于下一帧新锚点被读取。
        self.touch_ime_text_state();
        self.edit = Some(TableCellEdit {
            row,
            column,
            cursor: text.len(),
            text,
            preedit: String::new(),
            error: None,
        });
        true
    }

    /// 提交当前编辑；验证通过并写回 `rows` 时返回 `true`。
    ///
    /// 程序化调用没有 [`EventCtx`]，因此不会合成命令；键盘/IME 提交路径会走同一
    /// 内部出口并额外发出 [`Table::edit_command`]。
    pub fn commit_cell_edit(&mut self) -> bool {
        self.try_commit_cell_edit().is_some()
    }

    /// 程序化提交，并把配置好的 [`Table::edit_command`] 放进待发送队列。
    ///
    /// 下一次事件派发会自动发出队列中的命令；不在事件循环里的应用也可以调用
    /// [`Table::take_pending_commands`] 立即取走并交给自己的命令分发器。
    /// 与 [`Table::commit_cell_edit`] 相同，验证失败时不写回、不发命令。
    pub fn commit_cell_edit_with_command(&mut self) -> bool {
        let Some(committed) = self.try_commit_cell_edit() else {
            return false;
        };
        if let Some(command) = self.edit_command.as_ref() {
            self.pending_commands
                .push(crate::command_with_args(command, committed.args()));
        }
        true
    }

    /// 取走程序化提交排队的命令。
    pub fn take_pending_commands(&mut self) -> Vec<y901_ui::Command> {
        std::mem::take(&mut self.pending_commands)
    }

    /// 取消当前编辑并丢弃缓冲；没有编辑时无副作用。
    pub fn cancel_cell_edit(&mut self) {
        if self.edit.take().is_some() {
            self.bump_text_store_revision();
        }
        self.last_cell_click = None;
        self.invalidate_ime_anchor();
    }

    /// 当前是否处于单元格编辑态。
    pub fn is_editing(&self) -> bool {
        self.edit.is_some()
    }

    /// 当前编辑单元格的 `(数据行下标, 列下标)`。
    pub fn editing_cell(&self) -> Option<(usize, usize)> {
        self.edit.as_ref().map(|edit| (edit.row, edit.column))
    }

    /// 当前编辑缓冲；不在编辑态时返回 `None`。
    pub fn editing_text(&self) -> Option<&str> {
        self.edit.as_ref().map(|edit| edit.text.as_str())
    }

    /// 当前编辑光标（UTF-8 字节偏移）；不在编辑态时返回 `None`。
    pub fn editing_cursor(&self) -> Option<usize> {
        self.edit.as_ref().map(|edit| edit.cursor)
    }

    /// 直接替换编辑缓冲（不含 IME 预编辑串），光标移到末尾并清除旧错误。
    ///
    /// 返回 `false` 表示当前不在编辑态。用于应用侧编辑器、测试或从外部数据源
    /// 程序化填充单元格。
    pub fn set_editing_text(&mut self, text: impl Into<String>) -> bool {
        let Some(edit) = self.edit.as_mut() else {
            return false;
        };
        edit.text = single_line_text(text);
        edit.cursor = edit.text.len();
        edit.preedit.clear();
        edit.error = None;
        self.touch_ime_text_state();
        true
    }

    /// 当前 IME 预编辑串；不在编辑态时返回 `None`。
    pub fn editing_preedit(&self) -> Option<&str> {
        self.edit.as_ref().map(|edit| edit.preedit.as_str())
    }

    /// 最近一次提交验证失败的错误说明；不在编辑态或没有错误时返回 `None`。
    pub fn edit_error(&self) -> Option<&str> {
        self.edit.as_ref().and_then(|edit| edit.error.as_deref())
    }

    /// 当前编辑状态的只读快照。
    pub fn edit_state(&self) -> Option<&TableCellEdit> {
        self.edit.as_ref()
    }

    /// 以编程方式设置排序（`None` = 恢复原始顺序）。
    pub fn sort_by(&mut self, column: usize, order: SortOrder) -> bool {
        if column >= self.columns.len() {
            return false;
        }
        let next = vec![(column, order)];
        if self.sort_keys == next {
            return false;
        }
        self.sort_keys = next;
        self.order_dirty = true;
        self.offset = 0.0;
        self.invalidate_ime_anchor();
        true
    }

    /// 当前主排序键。
    ///
    /// 多键排序时返回 `sort_keys()` 的第一项；没有排序时返回 `None`。
    pub fn sort_state(&self) -> Option<(usize, SortOrder)> {
        self.sort_keys.first().copied()
    }

    /// 当前完整排序键链，按优先级从高到低。
    pub fn sort_keys(&self) -> &[(usize, SortOrder)] {
        &self.sort_keys
    }

    /// 开启或关闭多键排序手势（默认关闭）。
    ///
    /// 关闭时如果存在多个键，只保留主键：界面已经不再提供附加键的追加操作，
    /// 就不应继续在后台按隐藏键排序。
    pub fn multi_sort(mut self, enabled: bool) -> Self {
        self.set_multi_sort(enabled);
        self
    }

    /// 运行时切换多键排序手势；返回状态或键链是否真的变化。
    pub fn set_multi_sort(&mut self, enabled: bool) -> bool {
        let mut changed = self.multi_sort != enabled;
        self.multi_sort = enabled;
        if !enabled && self.sort_keys.len() > 1 {
            self.sort_keys.truncate(1);
            self.order_dirty = true;
            self.offset = 0.0;
            changed = true;
        }
        if changed {
            self.invalidate_ime_anchor();
        }
        changed
    }

    /// 是否启用了多键排序手势。
    pub fn multi_sort_enabled(&self) -> bool {
        self.multi_sort
    }

    /// 直接设置完整排序键链（优先级从高到低）。
    ///
    /// 任一列越界、不可排序或重复时整次调用被拒绝，现有排序保持不变。
    /// 传空迭代器等价于清除排序。返回键链是否真的变化。
    pub fn set_sort_keys(&mut self, keys: impl IntoIterator<Item = (usize, SortOrder)>) -> bool {
        let mut next = Vec::new();
        for (column, order) in keys {
            if column >= self.columns.len()
                || !self.columns[column].sortable
                || next.iter().any(|(existing, _)| *existing == column)
            {
                return false;
            }
            next.push((column, order));
        }
        if next == self.sort_keys {
            return false;
        }
        self.sort_keys = next;
        self.order_dirty = true;
        self.offset = 0.0;
        self.invalidate_ime_anchor();
        true
    }

    /// 清除全部排序键。
    pub fn clear_sort(&mut self) -> bool {
        self.set_sort_keys(std::iter::empty())
    }

    /// **覆盖容器型表面**（背景 / 描边 / 圆角）。
    ///
    /// 注意：语义色（如选中行、悬停行）**不**由它覆盖 —— 那些走 `Theme`，
    /// 否则会破坏 DARK/LIGHT 自适应。
    pub fn style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 表头、单元格、编辑缓冲、预编辑与验证错误文字都会走 styled 度量/绘制 hook。
    /// 行高与表头高度至少容纳 styled 行高，文字颜色仍由表格的主题状态决定；
    /// 未设置时保持旧的 `TextStyle` 路径与几何不变。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 注入滚动条样式。
    pub fn bar_style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.bar_style = Some(style);
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 总行数（不受行过滤影响）。
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// 总数据行数是否为 0（不看行过滤；过滤后的空结果用 `visible_len() == 0`）。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 以编程方式设置某列为显式逻辑宽度。
    ///
    /// 设置后会脱离原来的 `Flex` / `Percent` 计算，并按列上的
    /// `min_width` / `max_width` 夹取。返回是否真的发生了变化。
    pub fn set_column_width(&mut self, column: usize, width: f32) -> bool {
        if column >= self.columns.len() || !width.is_finite() {
            return false;
        }
        self.ensure_column_width_slots();
        let clamps = &self.columns[column];
        let min = clamps.min_width.max(0.0);
        let max = clamps.max_width.unwrap_or(f32::INFINITY).max(min);
        let width = width.clamp(min, max);
        if self.column_widths[column] == Some(width) {
            return false;
        }
        self.column_widths[column] = Some(width);
        true
    }

    /// 清除全部手工列宽，恢复列定义中的 `Px` / `Flex` / `Percent`。
    pub fn reset_column_widths(&mut self) -> bool {
        let changed = self.column_widths.iter().any(Option::is_some);
        if changed {
            self.column_widths.fill(None);
        }
        changed
    }

    /// 第 `column` 列当前的有效逻辑宽度（含程序设置与拖拽结果）。
    pub fn column_width(&self, column: usize) -> Option<f32> {
        let (_, width) = self.column_layout().get(column).copied()?;
        Some(width / crate::normalized_scale(self.scale))
    }

    /// 全部列的当前有效逻辑宽度。
    pub fn column_widths(&self) -> Vec<f32> {
        let scale = crate::normalized_scale(self.scale);
        self.column_layout()
            .into_iter()
            .map(|(_, width)| width / scale)
            .collect()
    }

    // ---------------------------------------------------------------- 内部几何

    fn ensure_column_width_slots(&mut self) {
        if self.column_widths.len() != self.columns.len() {
            self.column_widths.resize(self.columns.len(), None);
        }
    }

    fn header_height(&self) -> f32 {
        self.header_height_px
    }

    fn resize_hit_slop(&self) -> f32 {
        token_metric_or(self.tokens.spacing.xs, RESIZE_HIT_SLOP)
            * crate::normalized_scale(self.scale).max(0.5)
    }

    fn resize_key_step(&self) -> f32 {
        token_metric_or(self.tokens.spacing.sm, RESIZE_KEY_STEP)
    }

    fn bar_min_thumb_height(&self) -> f32 {
        token_metric_or(self.tokens.spacing.xl, BAR_MIN_THUMB_H)
    }

    /// 行区域总高度（不含表头）。
    fn rows_height(&self) -> f32 {
        self.visible_count as f32 * self.row_h()
    }

    /// 控件需要的高度（表头 + 全部行）。
    fn wanted_height(&self) -> f32 {
        self.header_height() + self.rows_height()
    }

    /// 行区域最大滚动偏移。
    fn max_offset(&self) -> f32 {
        (self.rows_height() - self.inner.h).max(0.0)
    }

    fn row_h(&self) -> f32 {
        self.row_height_px
    }

    fn apply_layout_metrics(&mut self, m: &dyn TextMetrics) {
        let scale = crate::normalized_scale(m.scale());
        if self.scale != scale {
            self.invalidate_ime_anchor();
        }
        self.scale = scale;
        self.layout_generation = Some(m.font_generation());
        self.tokens = m.theme_tokens();
        let header_h = token_metric_or(self.tokens.control.height, HEADER_H) * scale;
        let row_h = ROW_H * scale;
        if let Some(typography) = &self.typography {
            let line_h = m.line_height_styled(typography);
            if line_h.is_finite() && line_h > 0.0 {
                self.header_height_px = header_h.max(line_h);
                self.row_height_px = row_h.max(line_h);
                return;
            }
        }
        self.header_height_px = header_h;
        self.row_height_px = row_h;
    }

    /// 按给定视口与度量重算全部派生几何（行区域、滚动条、可见行数）。
    fn relayout_geometry(&mut self, rect: Rect, m: &dyn TextMetrics) {
        self.apply_layout_metrics(m);
        self.viewport = rect;
        let header_h = self.header_height();
        let rows_h = (rect.h - header_h).max(0.0);
        // 先按"无滚动条"算一次，再判断是否需要滚动条（避免滚动条自身引起反复抖动）。
        self.show_bar = self.rows_height() > rows_h + 0.5;
        let bar_w = if self.show_bar {
            BAR_W * self.scale.max(0.0)
        } else {
            0.0
        };
        self.inner = Rect::new(rect.x, rect.y + header_h, (rect.w - bar_w).max(0.0), rows_h);
        self.offset = self.offset.clamp(0.0, self.max_offset());
        self.page_rows = ((rows_h / self.row_h()).floor() as usize).max(1);

        let content = self.rows_height();
        self.bar_visible = self.show_bar;
        let scaled_bar_w = BAR_W * self.scale.max(0.0);
        self.bar_rect = Rect::new(
            rect.right() - scaled_bar_w,
            rect.y + header_h,
            scaled_bar_w,
            rows_h,
        );
        self.bar_thumb_ratio = if content > 0.0 {
            (rows_h / content).clamp(0.05, 1.0)
        } else {
            1.0
        };
        let start = if self.max_offset() > 0.0 {
            self.offset / self.max_offset()
        } else {
            0.0
        };
        self.bar_start_ratio = start.clamp(0.0, 1.0 - self.bar_thumb_ratio);
    }

    /// 按最终宽度算每列的实际 `(x, w)`（宽度基准是**行区域**宽度）。
    ///
    /// 为什么公开：它是纯函数（输入列定义 + 当前 inner 宽度，输出几何），
    /// 几何断言比像素断言精确得多 —— 能直接报出"第 2 列起点越界"这种错误，
    /// 而不是靠截图差几个像素去猜。命中测试、表头绘制与行绘制共用它。
    pub fn column_layout(&self) -> Vec<(f32, f32)> {
        let n = self.columns.len();
        if n == 0 {
            return Vec::new();
        }
        let scale = crate::normalized_scale(self.scale);
        let mut fixed = 0.0f32;
        let mut flex_weight = 0.0f32;
        let avail = self.inner.w.max(0.0);
        let mut percent_total = 0.0f32;
        let mut has_manual_width = false;
        for (i, c) in self.columns.iter().enumerate() {
            if let Some(width) = self
                .column_widths
                .get(i)
                .copied()
                .flatten()
                .filter(|w| w.is_finite() && *w >= 0.0)
            {
                fixed += width * scale;
                has_manual_width = true;
                continue;
            }
            match c.width {
                Dimension::Px(v) => fixed += v.max(0.0) * scale,
                Dimension::Flex(f) => flex_weight += f.max(0.0),
                Dimension::Percent(p) => percent_total += avail * p.max(0.0) / 100.0,
                Dimension::Auto => fixed += FLEX_MIN_W * scale,
            }
        }
        let rest = (avail - fixed - percent_total).max(0.0);
        // **`FLEX_MIN_W` 不能按列叠加**：旧实现每个 flex 列都取
        // `max(share, min(80, rest))`，两列各要 80 而 `rest` 只有 120 时总宽 160 > 120，
        // 第二列被视口裁掉、表头命中测试还会指向被裁的区域。
        // 现在的规则：share 先按权重分；只有当**所有 flex 列都分不到 80** 时才用
        // "每列 80 但整体按比例压缩"，保证 Σflex ≤ rest。
        let min_per_flex = (FLEX_MIN_W * scale).min(rest / (flex_weight.max(1.0)).max(1.0));

        let mut out = Vec::with_capacity(n);
        let mut x = self.inner.x;
        for (i, c) in self.columns.iter().enumerate() {
            let w = if let Some(width) = self
                .column_widths
                .get(i)
                .copied()
                .flatten()
                .filter(|w| w.is_finite() && *w >= 0.0)
            {
                width * scale
            } else {
                match c.width {
                    Dimension::Px(v) => v.max(0.0) * scale,
                    Dimension::Percent(p) => avail * p.max(0.0) / 100.0,
                    Dimension::Flex(f) if flex_weight > 0.0 => {
                        // 按权重分份额，再保证不小于"每列最小宽"，但**总量不超过 rest**：
                        // `rest * f / weight` 已经满足 Σ = rest，最小值只是把它往上抬，
                        // 所以抬完要按剩余空间再夹一次。
                        let share = rest * f.max(0.0) / flex_weight;
                        share.max(min_per_flex).min(rest)
                    }
                    _ => rest.max((FLEX_MIN_W * scale).min(rest)),
                }
            };
            out.push((x, w));
            x += w;
        }
        // 超宽时按比例压缩（保证最后不超出行区域；`Percent` 列也可能超）。
        //
        // **判据必须是"存在 flex 列"（`flex_weight > 0.0`），不能是 `flex_total_w > 0.0`**：
        // `flex_total_w` 等于 `rest`（分给 flex 列的剩余空间），而定宽列**本身就超宽**时
        // `rest` 恰好是 0 —— 于是压缩被跳过、总宽超出可用宽度：
        //
        // ```text
        // 列：Px(7) Flex Flex Flex Px(119)，表格宽 93
        // 旧：fixed=126 → rest=0 → flex 列宽 0、flex_total_w=0 → 不压缩 → 总宽 126 > 93
        //     最后一列画在行区域之外（被裁掉），表头命中还会指向这块看不见的区域
        // 新：flex_weight=3 > 0 → 按 93/126 压缩 → 总宽 = 93
        // ```
        let total: f32 = out.iter().map(|(_, w)| *w).sum();
        if total > avail
            && total > 0.0
            && (flex_weight > 0.0 || has_manual_width || percent_total > 0.0)
        {
            let k = avail / total;
            for (_, w) in out.iter_mut() {
                *w *= k;
            }
            // 重新累加 x，保持列首尾相接
            let mut cx = self.inner.x;
            for (x, w) in out.iter_mut() {
                *x = cx;
                cx += *w;
            }
        }
        out
    }

    /// 表头绘制区域（固定在控件顶部）。
    fn header_rect(&self) -> Rect {
        Rect::new(
            self.inner.x,
            self.viewport.y,
            self.inner.w,
            self.header_height(),
        )
    }

    /// 第 `display` 行（**显示序号**）的绘制区域。
    fn display_row_rect(&self, display: usize) -> Rect {
        Rect::new(
            self.inner.x,
            self.inner.y + display as f32 * self.row_h() - self.offset,
            self.inner.w,
            self.row_h(),
        )
    }

    /// 行矩形是否在真实行区域内占有正面积。
    ///
    /// `visible_range()` 会多取一行作为 overscan；渲染会按矩形再过滤。无障碍
    /// 导出和活动格判定也必须使用同一几何标准，否则会暴露完全位于视口外的行。
    fn display_row_intersects_inner(&self, display: usize) -> bool {
        let rect = self.display_row_rect(display);
        rect.bottom() > self.inner.y && rect.y < self.inner.bottom()
    }

    /// 解析合成单元格 id（`<id>#r<display>c<column>`）。
    fn virtual_cell(&self, target: &str) -> Option<(usize, usize)> {
        let rest = target.strip_prefix(self.id.as_str())?.strip_prefix("#r")?;
        let (row, column) = rest.split_once('c')?;
        Some((row.parse().ok()?, column.parse().ok()?))
    }

    /// 解析合成行 id（`<id>#r<display>`）。
    fn virtual_row(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#r")?
            .parse()
            .ok()
    }

    /// 解析合成列标题 id（`<id>#hc<column>`）。
    fn virtual_header(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#hc")?
            .parse()
            .ok()
    }

    /// 合成表头行（`<id>#hdr`）。
    fn virtual_header_row(&self, target: &str) -> bool {
        target == format!("{}#hdr", self.id)
    }

    fn virtual_area_available(&self) -> bool {
        !self.columns.is_empty() && self.inner.h > 0.0
    }

    fn virtual_row_is_exported(&self, display: usize) -> bool {
        self.virtual_area_available()
            && display < self.visible_count
            && self.display_row_intersects_inner(display)
    }

    fn virtual_cell_is_exported(&self, display: usize, column: usize) -> bool {
        self.virtual_row_is_exported(display) && column < self.columns.len()
    }

    fn virtual_header_is_exported(&self, column: usize) -> bool {
        self.virtual_area_available() && column < self.columns.len()
    }

    /// 可见的显示行范围（半开区间）。
    fn visible_range(&self) -> std::ops::Range<usize> {
        let n = self.visible_count;
        if n == 0 || self.inner.h <= 0.0 {
            return 0..0;
        }
        let rh = self.row_h();
        let first = (self.offset / rh).floor().max(0.0) as usize;
        let count = (self.inner.h / rh).ceil() as usize + 1;
        let first = first.min(n);
        let end = (first + count).min(n);
        first..end
    }

    /// 滚动条轨道内的比例（0 = 顶部，1 = 底部）。
    fn bar_ratio_at(&self, y: f32) -> f32 {
        if self.bar_rect.h <= 0.0 {
            return 0.0;
        }
        ((y - self.bar_rect.y) / self.bar_rect.h).clamp(0.0, 1.0)
    }

    /// 滑块矩形（与 `Scrollbar` 的几何保持一致：最小 24px 高、左右留 2px）。
    fn bar_thumb(&self) -> Rect {
        let scale = self.scale.max(0.0);
        let track_h = self.bar_rect.h.max(0.0);
        let min_h = (self.bar_min_thumb_height() * scale).min(track_h);
        let h = (track_h * self.bar_thumb_ratio).clamp(min_h, track_h);
        let y = if track_h > h {
            self.bar_rect.y + (track_h - h) * self.bar_start_ratio
        } else {
            self.bar_rect.y
        };
        let inset = (2.0 * scale).min(self.bar_rect.w.max(0.0) * 0.5);
        Rect::new(
            self.bar_rect.x + inset,
            y,
            (self.bar_rect.w - inset * 2.0).max(0.0),
            h,
        )
    }

    /// 画滚动条（轨道 + 滑块）。
    fn render_bar(&self, ctx: &mut dyn RenderCtx) {
        if !self.bar_visible {
            return;
        }
        let (track, thumb) = {
            let theme = ctx.theme();
            let state = if self.disabled {
                State::Disabled
            } else if self.bar_dragging {
                State::Pressed
            } else {
                State::Normal
            };
            (
                theme.style(Role("scrollbar"), State::Disabled).bg,
                theme.style(Role("scrollbar"), state).bg,
            )
        };
        match self.bar_style {
            Some(s) => {
                let w = if s.bar_width > 0.0 {
                    s.bar_width.min(self.bar_rect.w)
                } else {
                    self.bar_rect.w
                };
                let x = self.bar_rect.right() - w;
                let track_rect = Rect::new(x, self.bar_rect.y, w, self.bar_rect.h);
                ctx.fill_round_rect(track_rect, s.bar_track.unwrap_or(track), s.bar_radius);
                let t = self.bar_thumb();
                ctx.fill_round_rect(
                    Rect::new(x, t.y, w, t.h),
                    s.bar_thumb.unwrap_or(thumb),
                    s.bar_radius,
                );
            }
            None => {
                ctx.fill_rect(self.bar_rect, track);
                ctx.fill_rect(self.bar_thumb(), thumb);
            }
        }
    }

    /// 命中测试：返回表头列号（`pos` 在表头内且该列可排序）。
    fn header_at(&self, pos: Pos) -> Option<usize> {
        let header = self.header_rect();
        if !header.contains(pos) {
            return None;
        }
        let cols = self.column_layout();
        let idx = cols
            .iter()
            .position(|(x, w)| pos.x >= *x && pos.x < *x + *w)?;
        self.columns.get(idx).filter(|c| c.sortable).map(|_| idx)
    }

    /// 命中表头里的列宽边界，返回**左列**下标。
    fn resize_boundary_at(&self, pos: Pos) -> Option<usize> {
        let header = self.header_rect();
        if !header.contains(pos) {
            return None;
        }
        let slop = self.resize_hit_slop().max(2.0);
        let cols = self.column_layout();
        let mut best: Option<(usize, f32)> = None;
        for (i, &(x, w)) in cols.iter().enumerate().take(cols.len().saturating_sub(1)) {
            if w <= 0.0 || !self.columns[i].resizable || !self.columns[i + 1].resizable {
                continue;
            }
            let edge = x + w;
            let distance = (pos.x - edge).abs();
            if distance > slop {
                continue;
            }
            if best.is_none_or(|(_, best_distance)| distance < best_distance) {
                best = Some((i, distance));
            }
        }
        best.map(|(i, _)| i)
    }

    /// 计算当前拖拽允许的逻辑宽度增量范围。
    fn resize_delta_limits(&self, drag: ColumnResize) -> (f32, f32) {
        let Some(left) = self.columns.get(drag.boundary) else {
            return (0.0, 0.0);
        };
        let Some(right) = self.columns.get(drag.boundary + 1) else {
            return (0.0, 0.0);
        };
        // 若初始宽度本来就小于 min（或大于 max），首帧不强行跳动；
        // 从当前位置开始约束，避免鼠标刚按下列宽就变化。
        let left_min = left.min_width.max(0.0).min(drag.left_width);
        let left_max = left.max_width.unwrap_or(f32::INFINITY).max(drag.left_width);
        let right_min = right.min_width.max(0.0).min(drag.right_width);
        let right_max = right
            .max_width
            .unwrap_or(f32::INFINITY)
            .max(drag.right_width);

        let lower = (left_min - drag.left_width).max(drag.right_width - right_max);
        let upper = (left_max - drag.left_width).min(drag.right_width - right_min);
        if lower.is_finite() && upper.is_finite() && lower <= upper {
            (lower, upper)
        } else if lower.is_finite() && lower <= 0.0 {
            (lower, 0.0)
        } else if upper.is_finite() && upper >= 0.0 {
            (0.0, upper)
        } else {
            (0.0, 0.0)
        }
    }

    /// 应用一次边界拖拽；返回列宽是否真的变化。
    fn apply_column_resize(&mut self, drag: ColumnResize, delta: f32) -> bool {
        if drag.boundary + 1 >= self.columns.len() {
            return false;
        }
        self.ensure_column_width_slots();
        let left = (drag.left_width + delta).max(0.0);
        let right = (drag.right_width - delta).max(0.0);
        let changed = self.column_widths[drag.boundary] != Some(left)
            || self.column_widths[drag.boundary + 1] != Some(right);
        if changed {
            self.column_widths[drag.boundary] = Some(left);
            self.column_widths[drag.boundary + 1] = Some(right);
            self.invalidate_ime_anchor();
        }
        changed
    }

    /// 命中测试：返回**数据下标**（`pos` 在行区域内）。
    fn row_at(&self, pos: Pos) -> Option<usize> {
        if !self.inner.contains(pos) {
            return None;
        }
        let y = pos.y - self.inner.y + self.offset;
        if y < 0.0 {
            return None;
        }
        let display = (y / self.row_h()) as usize;
        self.order.get(display).copied()
    }

    /// 左键落点对应的可提交目标。
    fn press_target_at(&self, pos: Pos) -> Option<TablePressTarget> {
        if let Some(column) = self.header_at(pos) {
            return Some(TablePressTarget::Header { column });
        }
        let row = self.row_at(pos)?;
        Some(TablePressTarget::Row {
            row,
            column: self.column_at(pos),
        })
    }

    /// 命中测试：返回点击位置对应的列下标（不含表头与滚动条）。
    fn column_at(&self, pos: Pos) -> Option<usize> {
        if !self.inner.contains(pos) {
            return None;
        }
        self.column_layout()
            .iter()
            .position(|(x, w)| pos.x >= *x && pos.x < *x + *w)
    }

    /// 提交一次已验证落在同一单元格上的左键点击。
    fn commit_row_pointer_click(
        &mut self,
        ctx: &mut EventCtx,
        idx: usize,
        column: Option<usize>,
        modifiers: Modifiers,
    ) -> EventResult {
        // 编辑态点击另一格时先提交当前格。验证失败则保持旧格的编辑态/选择，
        // 不把键盘焦点视觉上移走后再把后续输入写回旧格。
        let switching_cell = self
            .edit
            .as_ref()
            .is_some_and(|edit| edit.row != idx || column != Some(edit.column));
        if switching_cell && self.commit_cell_edit_with_ctx(ctx).is_none() {
            return EventResult::Redraw;
        }
        let active_changed = column.is_some_and(|column| column != self.active_col);
        if let Some(column) = column {
            self.active_col = column;
        }
        let double_click = if let Some(column) = column {
            let now = Instant::now();
            let is_double = self.last_cell_click.is_some_and(|(at, row, col)| {
                row == idx
                    && col == column
                    && !self.double_click_window.is_zero()
                    && now.duration_since(at) <= self.double_click_window
            });
            self.last_cell_click = Some((now, idx, column));
            is_double
        } else {
            false
        };
        let changed = self.apply_pointer_selection(idx, modifiers);
        let editing = double_click
            && self.editable
            && self.edit.is_none()
            && column.is_some_and(|column| self.begin_cell_edit(idx, column));
        self.emit_select(ctx, idx);
        if changed || active_changed || editing {
            EventResult::Redraw
        } else {
            EventResult::Handled
        }
    }

    /// 未显式覆盖时，从平台事件上下文同步双击间隔。
    fn sync_double_click_window(&mut self, ctx: &EventCtx) {
        if !self.double_click_window_explicit {
            self.double_click_window = ctx.double_click_window();
        }
    }

    /// 重建显示顺序（排序 + 稳定比较）。
    fn rebuild_order(&mut self) {
        self.invalidate_ime_anchor();
        let n = self.rows.len();
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.reserve(self.visible_count);
        for row in 0..n {
            if self.row_visible(row) {
                order.push(row);
            }
        }
        if !self.sort_keys.is_empty() {
            let rows = &self.rows;
            let sort_keys = &self.sort_keys;
            order.sort_by(|a, b| {
                for (col, order) in sort_keys {
                    let va = rows[*a].get(*col).map(String::as_str).unwrap_or("");
                    let vb = rows[*b].get(*col).map(String::as_str).unwrap_or("");
                    let cmp = compare_cells(va, vb);
                    if cmp != std::cmp::Ordering::Equal {
                        return match order {
                            SortOrder::Ascending => cmp,
                            SortOrder::Descending => cmp.reverse(),
                        };
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        self.order = order;
        self.order_dirty = false;
    }

    /// 保证 `order` 可用（长度与可见行数一致）。
    fn ensure_order(&mut self) {
        if self.order_dirty || self.order.len() != self.visible_count {
            self.rebuild_order();
        }
    }

    /// 数据下标在显示顺序中的位置。
    fn display_of(&mut self, data_index: usize) -> Option<usize> {
        self.ensure_order();
        self.order.iter().position(|i| *i == data_index)
    }

    fn set_offset(&mut self, v: f32) -> bool {
        let v = v.clamp(0.0, self.max_offset());
        if (self.offset - v).abs() < 0.01 {
            return false;
        }
        self.offset = v;
        self.invalidate_ime_anchor();
        true
    }

    /// 使上一帧缓存的 IME 锚点与完整插入符矩形失效。
    ///
    /// `Widget::ime_anchor(&self)` 不能重新 shaping，只能返回最后一次 render 的
    /// 结果。任何会影响单元格坐标的状态变化都必须先清掉它，否则候选窗会在下一帧
    /// 前继续钉在旧光标处。
    fn invalidate_ime_anchor(&mut self) {
        self.last_ime_anchor = None;
        self.last_ime_caret_rect = None;
    }

    fn bump_text_store_revision(&mut self) {
        self.text_store_revision = self.text_store_revision.next();
    }

    /// 编辑缓冲、光标或组合串发生变化：同时推进快照修订号并清掉上一帧坐标。
    fn touch_ime_text_state(&mut self) {
        self.bump_text_store_revision();
        self.invalidate_ime_anchor();
    }

    /// 全部可见的掩码归一化为 `None`，避免“名义上过滤、实际全显示”的状态
    /// 让语义树和调试工具误以为用户正在筛选。
    fn normalized_row_filter(mask: Vec<bool>) -> Option<Vec<bool>> {
        if mask.iter().all(|visible| *visible) {
            None
        } else {
            Some(mask)
        }
    }

    /// 应用一份新的行过滤并同步所有派生状态。
    fn apply_row_filter(&mut self, next: Option<Vec<bool>>) -> bool {
        if next == self.row_filter {
            return false;
        }
        self.row_filter = next;
        self.visible_count = match &self.row_filter {
            Some(mask) => mask.iter().filter(|visible| **visible).count(),
            None => self.rows.len(),
        };
        self.order_dirty = true;
        self.offset = 0.0;
        self.invalidate_ime_anchor();
        if self.selected.is_some_and(|row| !self.row_visible(row)) {
            self.selected = None;
        }
        let visible_count = self.rows.len();
        let filter = &self.row_filter;
        self.selection.retain(|row| {
            *row < visible_count
                && filter
                    .as_ref()
                    .is_none_or(|mask| mask.get(*row).copied().unwrap_or(false))
        });
        if self.anchor.is_some_and(|row| !self.row_visible(row)) {
            self.anchor = None;
        }
        self.normalize_selection();
        if self.hovered_row.is_some_and(|row| !self.row_visible(row)) {
            self.hovered_row = None;
        }
        if self
            .edit
            .as_ref()
            .is_some_and(|edit| !self.row_visible(edit.row))
        {
            self.edit = None;
        }
        self.last_cell_click = None;
        true
    }

    /// 修复选择集合、活动行与锚点之间的派生关系。
    ///
    /// 不变量：
    /// - 集合里只留下当前可见、未越界的行；
    /// - 单选模式最多一行；
    /// - 活动行缺失但集合非空时，按显示顺序挑第一行；
    /// - 锚点缺失时跟随活动行。
    fn normalize_selection(&mut self) {
        let rows_len = self.rows.len();
        let filter = &self.row_filter;
        self.selection.retain(|row| {
            *row < rows_len
                && filter
                    .as_ref()
                    .is_none_or(|mask| mask.get(*row).copied().unwrap_or(false))
        });
        if self.selected.is_some_and(|row| !self.row_visible(row)) {
            self.selected = None;
        }
        if self.anchor.is_some_and(|row| !self.row_visible(row)) {
            self.anchor = None;
        }
        if !self.multi_select && self.selection.len() > 1 {
            let keep = self
                .selected
                .filter(|row| self.selection.contains(row))
                .or_else(|| self.selection.iter().copied().next());
            self.selection = keep.into_iter().collect();
        }
        if self.selected.is_none() && !self.selection.is_empty() {
            self.ensure_order();
            self.selected = self
                .order
                .iter()
                .copied()
                .find(|row| self.selection.contains(row))
                .or_else(|| self.selection.iter().copied().next());
        }
        if self.anchor.is_none() {
            self.anchor = self.selected;
        }
    }

    /// Ctrl+单击 / Space：切换一行的选择状态，活动行始终落到这一行。
    fn toggle_row_selection(&mut self, data_index: usize) -> bool {
        if !self.row_visible(data_index) {
            return false;
        }
        if !self.selection.remove(&data_index) {
            self.selection.insert(data_index);
        }
        self.selected = Some(data_index);
        self.anchor = Some(data_index);
        self.scroll_selected_into_view();
        true
    }

    /// Shift+单击 / Shift+方向键：选择锚点到目标的**可见范围**。
    ///
    /// `additive` 为 `true` 时（Ctrl+Shift）把范围并进现有选择集合。
    fn select_range_to(&mut self, target: usize, additive: bool) -> bool {
        if !self.row_visible(target) {
            return false;
        }
        self.ensure_order();
        let anchor = self
            .anchor
            .filter(|row| self.row_visible(*row))
            .or_else(|| self.selected.filter(|row| self.row_visible(*row)));
        let Some(anchor) = anchor else {
            return self.select(Some(target));
        };
        let (Some(a), Some(t)) = (self.display_of(anchor), self.display_of(target)) else {
            return self.select(Some(target));
        };
        let (lower, upper) = if a <= t { (a, t) } else { (t, a) };
        let range: BTreeSet<usize> = self.order[lower..=upper].iter().copied().collect();
        let mut selection = if additive {
            self.selection.clone()
        } else {
            BTreeSet::new()
        };
        selection.extend(range);
        if self.selection == selection
            && self.selected == Some(target)
            && self.anchor == Some(anchor)
        {
            return false;
        }
        self.selection = selection;
        self.selected = Some(target);
        self.anchor = Some(anchor);
        self.scroll_selected_into_view();
        true
    }

    /// 指针点击 → 选择语义。
    ///
    /// 单选模式忽略修饰键（与平台原生文件列表一致）；多选模式：
    /// - 无修饰：替换为单行；
    /// - Ctrl：切换；
    /// - Shift：锚点到目标的可见范围；
    /// - Ctrl+Shift：把范围并进现有集合。
    fn apply_pointer_selection(&mut self, target: usize, mods: Modifiers) -> bool {
        if !self.multi_select {
            return self.select(Some(target));
        }
        if mods.shift {
            self.select_range_to(target, mods.ctrl)
        } else if mods.ctrl {
            self.toggle_row_selection(target)
        } else {
            self.select(Some(target))
        }
    }

    /// 把选中行滚进可见区（键盘导航后调用）。
    fn scroll_selected_into_view(&mut self) -> bool {
        let Some(sel) = self.selected else {
            return false;
        };
        let Some(display) = self.display_of(sel) else {
            return false;
        };
        let rh = self.row_h();
        let top = display as f32 * rh;
        let bottom = top + rh;
        if top < self.offset {
            return self.set_offset(top);
        }
        if bottom > self.offset + self.inner.h {
            return self.set_offset(bottom - self.inner.h);
        }
        false
    }

    /// 单键模式：无 → 升 → 降 → 无；多键模式：追加 / 升 → 降 → 移除。
    fn cycle_sort(&mut self, column: usize, additive: bool) {
        if additive {
            if let Some(pos) = self
                .sort_keys
                .iter()
                .position(|(existing, _)| *existing == column)
            {
                match self.sort_keys[pos].1 {
                    SortOrder::Ascending => {
                        self.sort_keys[pos].1 = SortOrder::Descending;
                    }
                    SortOrder::Descending => {
                        self.sort_keys.remove(pos);
                    }
                }
            } else {
                self.sort_keys.push((column, SortOrder::Ascending));
            }
        } else if self.sort_keys.as_slice() == [(column, SortOrder::Ascending)] {
            self.sort_keys[0].1 = SortOrder::Descending;
        } else if self.sort_keys.as_slice() == [(column, SortOrder::Descending)] {
            self.sort_keys.clear();
        } else {
            self.sort_keys.clear();
            self.sort_keys.push((column, SortOrder::Ascending));
        }
        self.order_dirty = true;
        self.offset = 0.0;
        self.invalidate_ime_anchor();
    }

    /// 所有行选择入口统一从这里发命令，避免各分支的 args 形状漂移。
    fn emit_select(&self, ctx: &mut EventCtx, active_row: usize) {
        let Some(cmd) = self.command.as_ref() else {
            return;
        };
        // `row` 保持历史兼容（活动行）；`rows` 来自完整选择集合。
        // 两者都是数据下标，与排序/过滤后的显示顺序无关；BTreeSet 已保证升序。
        let rows: Vec<usize> = self.selection.iter().copied().collect();
        let selected_count = rows.len();
        let args = y901_ui::json::Json::obj()
            .set("row", active_row)
            .set("rows", rows)
            .set("selected_count", selected_count);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    fn emit_column_resize(&self, ctx: &mut EventCtx, boundary: usize) {
        let Some(cmd) = self.column_resize_command.as_ref() else {
            return;
        };
        let widths = self.column_widths();
        let (Some(left), Some(right)) = (widths.get(boundary), widths.get(boundary + 1)) else {
            return;
        };
        let args = y901_ui::json::Json::obj()
            .set("column", boundary as i32)
            .set("width", *left as f64)
            .set("next_width", *right as f64);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    /// 发出完整排序状态。旧字段保持主键口径，新增 `sort_keys` 保留多键优先级。
    fn emit_sort(&self, ctx: &mut EventCtx) {
        let Some(cmd) = self.sort_command.as_ref() else {
            return;
        };
        let (column, descending) = match self.sort_keys.first().copied() {
            Some((column, order)) => (
                column as i32,
                i32::from(matches!(order, SortOrder::Descending)),
            ),
            None => (-1, 0),
        };
        let sort_keys = self
            .sort_keys
            .iter()
            .map(|(column, order)| {
                y901_ui::json::Json::obj()
                    .set("column", *column as i32)
                    .set(
                        "descending",
                        i32::from(matches!(order, SortOrder::Descending)),
                    )
            })
            .collect();
        let args = y901_ui::json::Json::obj()
            .set("column", column)
            .set("descending", descending)
            .set("sort_keys", y901_ui::json::Json::Arr(sort_keys));
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    fn begin_cell_edit_replace(&mut self, row: usize, column: usize) -> bool {
        if !self.begin_cell_edit(row, column) {
            return false;
        }
        if let Some(edit) = self.edit.as_mut() {
            edit.text.clear();
            edit.cursor = 0;
            edit.preedit.clear();
            edit.error = None;
        }
        self.touch_ime_text_state();
        true
    }

    fn insert_edit_text(&mut self, text: &str) -> bool {
        let text = single_line_text(text);
        if text.is_empty() {
            return false;
        }
        let Some(edit) = self.edit.as_mut() else {
            return false;
        };
        edit.text.insert_str(edit.cursor, &text);
        edit.cursor += text.len();
        edit.preedit.clear();
        edit.error = None;
        self.touch_ime_text_state();
        true
    }

    fn backspace_edit(&mut self) -> bool {
        let Some(edit) = self.edit.as_mut() else {
            return false;
        };
        if edit.cursor == 0 {
            return false;
        }
        let prev = edit.text[..edit.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
        edit.text.replace_range(prev..edit.cursor, "");
        edit.cursor = prev;
        edit.preedit.clear();
        edit.error = None;
        self.touch_ime_text_state();
        true
    }

    fn delete_edit_forward(&mut self) -> bool {
        let Some(edit) = self.edit.as_mut() else {
            return false;
        };
        if edit.cursor >= edit.text.len() {
            return false;
        }
        let next = edit.text[edit.cursor..]
            .char_indices()
            .nth(1)
            .map(|(offset, _)| edit.cursor + offset)
            .unwrap_or(edit.text.len());
        edit.text.replace_range(edit.cursor..next, "");
        edit.preedit.clear();
        edit.error = None;
        self.touch_ime_text_state();
        true
    }

    fn move_edit_cursor(&mut self, key: y901_ui::Key) -> bool {
        use y901_ui::Key;
        let Some(edit) = self.edit.as_mut() else {
            return false;
        };
        let next = match key {
            Key::Left => edit.text[..edit.cursor]
                .char_indices()
                .next_back()
                .map(|(index, _)| index)
                .unwrap_or(0),
            Key::Right if edit.cursor < edit.text.len() => edit.text[edit.cursor..]
                .char_indices()
                .nth(1)
                .map(|(offset, _)| edit.cursor + offset)
                .unwrap_or(edit.text.len()),
            Key::Home => 0,
            Key::End => edit.text.len(),
            _ => return false,
        };
        if next == edit.cursor {
            return false;
        }
        edit.cursor = next;
        self.touch_ime_text_state();
        true
    }

    fn set_edit_preedit(&mut self, text: String) -> bool {
        let text = single_line_text(text);
        let Some(edit) = self.edit.as_mut() else {
            return false;
        };
        if edit.preedit == text {
            return false;
        }
        edit.preedit = text;
        // 仅 preedit 内容变化：保持已提交修订号，只使上一帧 IME 坐标失效。
        self.invalidate_ime_anchor();
        true
    }

    fn try_commit_cell_edit(&mut self) -> Option<CommittedEdit> {
        let (row, column, new) = {
            let edit = self.edit.as_ref()?;
            (edit.row, edit.column, edit.text.clone())
        };
        if row >= self.rows.len() || column >= self.columns.len() || !self.row_visible(row) {
            self.edit = None;
            self.bump_text_store_revision();
            self.invalidate_ime_anchor();
            return None;
        }
        if let Some(validator) = self.cell_validator.as_ref() {
            if let Err(message) = validator(&new) {
                if let Some(edit) = self.edit.as_mut() {
                    edit.error = Some(message);
                }
                self.invalidate_ime_anchor();
                return None;
            }
        }
        let old = self.rows[row].get(column).cloned().unwrap_or_default();
        if self.rows[row].len() <= column {
            self.rows[row].resize(column + 1, String::new());
        }
        self.rows[row][column] = new.clone();
        self.edit = None;
        self.bump_text_store_revision();
        self.invalidate_ime_anchor();
        self.order_dirty = true;
        self.ensure_order();
        if self.selected == Some(row) {
            self.scroll_selected_into_view();
        }
        Some(CommittedEdit {
            row,
            column,
            old,
            new,
        })
    }

    fn commit_cell_edit_with_ctx(&mut self, ctx: &mut EventCtx) -> Option<CommittedEdit> {
        let committed = self.try_commit_cell_edit()?;
        ctx.clear_ime_candidate();
        if let Some(command) = self.edit_command.as_ref() {
            ctx.emit_command(crate::command_with_args(command, committed.args()));
        }
        Some(committed)
    }

    fn move_after_commit(
        &mut self,
        row: usize,
        column: usize,
        forward: bool,
    ) -> Option<(usize, usize)> {
        let ncols = self.columns.len();
        if ncols == 0 || self.visible_count == 0 {
            return None;
        }
        self.ensure_order();
        let display = self.display_of(row)?;
        let total = self.visible_count.saturating_mul(ncols);
        if total == 0 {
            return None;
        }
        let current = display.saturating_mul(ncols).saturating_add(column);
        let next = if forward {
            (current + 1).min(total - 1)
        } else {
            current.saturating_sub(1)
        };
        if next == current {
            return None;
        }
        let next_display = next / ncols;
        let next_column = next % ncols;
        let next_row = *self.order.get(next_display)?;
        self.active_col = next_column;
        self.select(Some(next_row));
        Some((next_row, next_column))
    }

    fn handle_edit_key(
        &mut self,
        ctx: &mut EventCtx,
        key: y901_ui::Key,
        modifiers: Modifiers,
        repeat: bool,
    ) -> EventResult {
        use y901_ui::Key;
        if repeat && !key.is_repeatable() {
            return EventResult::Handled;
        }
        ctx.clear_ime_candidate();
        match key {
            Key::Enter => {
                if self.commit_cell_edit_with_ctx(ctx).is_some() {
                    EventResult::Relayout
                } else {
                    EventResult::Redraw
                }
            }
            Key::Tab => {
                let Some((row, column)) = self.editing_cell() else {
                    return EventResult::Handled;
                };
                if self.commit_cell_edit_with_ctx(ctx).is_some() {
                    if let Some((row, column)) =
                        self.move_after_commit(row, column, !modifiers.shift)
                    {
                        let _ = self.begin_cell_edit(row, column);
                    }
                    EventResult::Relayout
                } else {
                    EventResult::Redraw
                }
            }
            Key::Escape => {
                self.cancel_cell_edit();
                EventResult::Redraw
            }
            Key::Backspace => {
                if self.backspace_edit() {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Delete => {
                if self.delete_edit_forward() {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Left | Key::Right | Key::Home | Key::End => {
                if self.move_edit_cursor(key) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Char(ch) if !ch.is_control() && !modifiers.ctrl && !modifiers.alt => {
                if self.insert_edit_text(&ch.to_string()) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Handled,
        }
    }
}

/// Table 跨整树重建时保留的用户驱动状态。
///
/// 选择、配置与编辑/悬停态由应用层或新树负责，刻意不在快照里；仍在进行的
/// 滚动条、列宽与按压手势则随活动指针捕获一起迁移并继续消费后续事件。
struct TableSnapshot {
    sort_keys: Vec<(usize, SortOrder)>,
    column_widths: Vec<Option<f32>>,
    offset: f32,
    active_col: usize,
    bar_dragging: bool,
    resize_drag: Option<ColumnResize>,
    pressed: Option<TablePressTarget>,
}

impl Widget for Table {
    /// **键盘导航可达**：`UiTree` 只把 `Key` 发给焦点节点，且 `set_focus` 拒绝
    /// 非 `focusable` 节点。不声明这一条，`event` 里整套 ↓/↑/Home/End/PageUp/PageDown
    /// 与 `scroll_selected_into_view` 永远不会被调用（模块文档承诺的键盘导航是死的）。
    fn focusable(&self) -> bool {
        !self.disabled && !self.columns.is_empty() && self.visible_count > 0
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }
    /// 编辑态下由表格自己处理 Tab/Shift+Tab：提交当前格并移动到下一格。
    ///
    /// 非编辑态仍交给框架做焦点遍历，避免形成键盘陷阱。
    fn wants_tab(&self) -> bool {
        self.edit.is_some() && !self.disabled
    }
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    /// 保存用户驱动的排序、列宽、滚动、活动列与活动指针手势；不保存选择或悬停态。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(TableSnapshot {
            sort_keys: self.sort_keys.clone(),
            column_widths: self.column_widths.clone(),
            offset: self.offset,
            active_col: self.active_col,
            bar_dragging: self.bar_dragging,
            resize_drag: self.resize_drag,
            pressed: self.pressed,
        }))
    }

    /// 恢复与当前列结构兼容的部分，并夹取所有可能越界的字段。
    ///
    /// 选择集合、配置项、编辑态和悬停态均保持新表当前值；活动指针手势在
    /// 列/行结构仍兼容时迁移，否则清理。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<TableSnapshot>() else {
            return;
        };
        let TableSnapshot {
            sort_keys,
            mut column_widths,
            offset,
            active_col,
            bar_dragging,
            resize_drag,
            pressed,
        } = *state;

        self.sort_keys = sort_keys
            .into_iter()
            .filter(|(column, _)| *column < self.columns.len())
            .collect();
        self.order_dirty = true;

        column_widths.resize(self.columns.len(), None);
        self.column_widths = column_widths;

        self.active_col = active_col.min(self.columns.len().saturating_sub(1));
        self.offset = if offset.is_finite() {
            offset.clamp(0.0, self.max_offset())
        } else {
            0.0
        };
        self.bar_dragging = bar_dragging;
        self.resize_drag = resize_drag.filter(|drag| {
            drag.boundary
                .checked_add(1)
                .is_some_and(|right| right < self.columns.len())
                && drag.start_x.is_finite()
                && drag.left_width.is_finite()
                && drag.right_width.is_finite()
                && drag.left_width > 0.0
                && drag.right_width > 0.0
        });
        if self.resize_drag.is_some() {
            self.bar_dragging = false;
        }
        self.pressed = pressed.filter(|press| match press {
            TablePressTarget::Header { column } => *column < self.columns.len(),
            TablePressTarget::Row { row, column } => {
                *row < self.rows.len() && column.is_none_or(|column| column < self.columns.len())
            }
        });
        if self.bar_dragging || self.resize_drag.is_some() {
            self.pressed = None;
        }
        if self.disabled {
            self.focused = false;
            self.focus_visible = false;
            self.bar_dragging = false;
            self.resize_drag = None;
            self.pressed = None;
        }

        self.invalidate_ime_anchor();
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器按"表格"播报（配色仍走 list 槽，见 `Theme::slot`）。
        Role::TABLE
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.apply_layout_metrics(m);
        self.ensure_order();
        // **小表按内容高度、大表按可用高度**：这样 v0.2.x 的"表格自然撑开"
        // 行为对小数据不变，只有超出可用高度的表才进入虚拟滚动。
        let want_h = self.wanted_height().min(c.max.h);
        let want_w = c.max.w;
        c.constrain(Size::new(want_w, want_h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.ensure_order();
        self.invalidate_ime_anchor();
        self.relayout_geometry(rect, m);
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.viewport
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn cursor_at(&self, pos: Pos) -> Cursor {
        if !self.disabled && (self.resize_drag.is_some() || self.resize_boundary_at(pos).is_some())
        {
            Cursor::ResizeHorizontal
        } else {
            Cursor::Default
        }
    }

    fn clip(&self) -> Option<Rect> {
        Some(self.viewport)
    }

    fn pointer_capture_lost(&mut self) {
        self.bar_dragging = false;
        self.resize_drag = None;
        self.pressed = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            if self.disabled {
                if self.focused || self.focus_visible {
                    self.focused = false;
                    self.focus_visible = false;
                    return EventResult::Redraw;
                }
                return EventResult::Ignored;
            }
            let had_edit = self.edit.is_some();
            let had_preedit = if !*focused {
                self.edit
                    .as_ref()
                    .is_some_and(|edit| !edit.preedit.is_empty())
            } else {
                false
            };
            if !*focused && had_edit {
                if let Some(edit) = self.edit.as_mut() {
                    edit.preedit.clear();
                }
                self.invalidate_ime_anchor();
                ctx.clear_ime_candidate();
            }
            let visible = *focused && ctx.is_focus_visible();
            let state_changed = self.focused != *focused || self.focus_visible != visible;
            self.focused = *focused;
            self.focus_visible = visible;
            return if state_changed || had_preedit {
                EventResult::Redraw
            } else if had_edit {
                EventResult::Handled
            } else {
                EventResult::Ignored
            };
        }
        if self.disabled {
            return EventResult::Ignored;
        }
        if ctx.phase == EventPhase::Capture {
            return EventResult::Ignored;
        }
        self.sync_double_click_window(ctx);
        for command in std::mem::take(&mut self.pending_commands) {
            ctx.emit_command(command);
        }
        self.ensure_order();
        // 顺序即优先级：滚动条 → 列宽边界 → 表头 → 行。
        match event {
            UiEvent::MouseDown { pos, button, .. }
                if self.bar_visible
                    && self.bar_rect.contains(*pos)
                    && *button == y901_ui::MouseButton::Left =>
            {
                ctx.set_pointer_capture(self.id.clone());
                self.bar_dragging = true;
                let ratio = self.bar_ratio_at(pos.y) - self.bar_thumb_ratio * 0.5;
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseDown { pos, button, .. } if *button == y901_ui::MouseButton::Left => {
                if let Some(boundary) = self.resize_boundary_at(*pos) {
                    let cols = self.column_layout();
                    let Some((_, left_px)) = cols.get(boundary).copied() else {
                        return EventResult::Ignored;
                    };
                    let Some((_, right_px)) = cols.get(boundary + 1).copied() else {
                        return EventResult::Ignored;
                    };
                    let scale = self.scale.max(f32::EPSILON);
                    self.pressed = None;
                    self.resize_drag = Some(ColumnResize {
                        boundary,
                        start_x: pos.x,
                        left_width: left_px / scale,
                        right_width: right_px / scale,
                        moved: false,
                    });
                    ctx.set_pointer_capture(self.id.clone());
                    return EventResult::Handled;
                }
                let Some(target) = self.press_target_at(*pos) else {
                    self.pressed = None;
                    return EventResult::Ignored;
                };
                ctx.request_focus(self.id.clone());
                ctx.set_pointer_capture(self.id.clone());
                self.pressed = Some(target);
                EventResult::Handled
            }
            UiEvent::MouseMove { pos } if self.resize_drag.is_some() => {
                let Some(drag) = self.resize_drag else {
                    return EventResult::Handled;
                };
                let (lower, upper) = self.resize_delta_limits(drag);
                let delta =
                    ((pos.x - drag.start_x) / self.scale.max(f32::EPSILON)).clamp(lower, upper);
                if delta.abs() < 0.01 {
                    return EventResult::Handled;
                }
                let changed = self.apply_column_resize(drag, delta);
                if let Some(active) = self.resize_drag.as_mut() {
                    active.moved |= changed;
                }
                if changed {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseUp {
                button: y901_ui::MouseButton::Left,
                ..
            } if self.resize_drag.is_some() => {
                let Some(drag) = self.resize_drag.take() else {
                    return EventResult::Handled;
                };
                ctx.release_pointer_capture();
                if !drag.moved {
                    return EventResult::Handled;
                }
                self.emit_column_resize(ctx, drag.boundary);
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } if self.bar_dragging => {
                let ratio = self.bar_ratio_at(pos.y) - self.bar_thumb_ratio * 0.5;
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseUp {
                button: y901_ui::MouseButton::Left,
                ..
            } if self.bar_dragging => {
                self.bar_dragging = false;
                ctx.release_pointer_capture();
                EventResult::Redraw
            }
            UiEvent::MouseLeave if self.resize_drag.is_none() && !self.bar_dragging => {
                if self.hovered_header.take().is_some() || self.hovered_row.take().is_some() {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseMove { pos } => {
                let header = self.header_at(*pos);
                let row = self.row_at(*pos);
                let changed = header != self.hovered_header || row != self.hovered_row;
                self.hovered_header = header;
                self.hovered_row = row;
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers,
            } if self.pressed.is_some() => {
                let press = self.pressed.take().expect("pressed 已在守卫中检查");
                ctx.release_pointer_capture();
                match press {
                    TablePressTarget::Header { column } => {
                        if self.header_at(*pos) == Some(column) {
                            self.cycle_sort(column, self.multi_sort);
                            self.emit_sort(ctx);
                            EventResult::Relayout
                        } else {
                            EventResult::Handled
                        }
                    }
                    TablePressTarget::Row { row, column } => {
                        if self.row_at(*pos) == Some(row) && self.column_at(*pos) == column {
                            self.commit_row_pointer_click(ctx, row, column, *modifiers)
                        } else {
                            EventResult::Handled
                        }
                    }
                }
            }
            UiEvent::Wheel { pos, delta, .. } => {
                if !self.viewport.contains(*pos) {
                    return EventResult::Ignored;
                }
                let step = *delta / 120.0 * self.row_h() * 3.0;
                if self.set_offset(self.offset - step) {
                    EventResult::Relayout
                } else {
                    // **滚不动就放行**（滚动链 / scroll chaining）：返回 `Ignored` 让事件冒泡给
                    // 外层容器。之前返回 `Handled` 是**滚动陷阱** —— 表格里滚到底之后，
                    // 鼠标停在表格上再也滚不动外层页面，用户被卡住。
                    // `TreeView` 一直是对的（滚不动就 `Ignored`），表格与列表漏了。
                    EventResult::Ignored
                }
            }
            UiEvent::Text(text) => {
                if !self.editable || text.is_empty() {
                    return EventResult::Ignored;
                }
                if self.edit.is_some() {
                    return if self.insert_edit_text(text) {
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                let column = self.active_col_effective();
                let Some(row) = self.selected.filter(|row| self.row_visible(*row)) else {
                    return EventResult::Ignored;
                };
                if !self.begin_cell_edit_replace(row, column) {
                    return EventResult::Ignored;
                }
                self.insert_edit_text(text);
                ctx.clear_ime_candidate();
                EventResult::Redraw
            }
            UiEvent::Compose(text) => {
                if self.edit.is_none() {
                    return EventResult::Ignored;
                }
                let anchor = self.last_ime_anchor;
                if !self.set_edit_preedit(text.clone()) {
                    return EventResult::Handled;
                }
                if let Some(anchor) = anchor {
                    // 只使用上一帧渲染确认过的正确插入符坐标；没有缓存时让
                    // `focused_ime_anchor()` 在本帧 render 后接管，避免候选窗
                    // 先跳到单元格左边缘再回跳。
                    ctx.set_ime_candidate(anchor);
                }
                EventResult::Redraw
            }
            UiEvent::ComposeSnapshot(preedit) => {
                if self.edit.is_none() {
                    return EventResult::Ignored;
                }
                let anchor = self.last_ime_anchor;
                if !self.set_edit_preedit(preedit.text().to_owned()) {
                    return EventResult::Handled;
                }
                if let Some(anchor) = anchor {
                    ctx.set_ime_candidate(anchor);
                }
                EventResult::Redraw
            }
            UiEvent::DeleteSurroundingText(request) => {
                if !self.editable || !self.focused {
                    return EventResult::Ignored;
                }
                let Some(edit) = self.edit.as_ref() else {
                    return EventResult::Ignored;
                };
                let selection = DocumentSelection::new(edit.cursor, edit.cursor);
                if !request.matches_buffer(self.text_store_revision, &edit.text, selection) {
                    return EventResult::Ignored;
                }
                let range = request.range();
                let removed = range.end - range.start;
                let next_cursor = if edit.cursor <= range.start {
                    edit.cursor
                } else if edit.cursor >= range.end {
                    edit.cursor - removed
                } else {
                    range.start
                };
                if let Some(edit) = self.edit.as_mut() {
                    edit.text.replace_range(range, "");
                    edit.cursor = next_cursor;
                    edit.preedit.clear();
                    edit.error = None;
                }
                self.touch_ime_text_state();
                ctx.clear_ime_candidate();
                EventResult::Redraw
            }
            UiEvent::ReplaceTextRange(request) => {
                if !self.editable || !self.focused {
                    return EventResult::Ignored;
                }
                let Some(edit) = self.edit.as_ref() else {
                    return EventResult::Ignored;
                };
                let replacement = single_line_text(request.replacement().to_owned());
                if replacement != request.replacement() {
                    return EventResult::Ignored;
                }
                let selection = DocumentSelection::new(edit.cursor, edit.cursor);
                if !request.matches_buffer(self.text_store_revision, &edit.text, selection) {
                    return EventResult::Ignored;
                }
                let range = request.range();
                let removed = range.end - range.start;
                let added = replacement.len();
                let next_cursor = if edit.cursor < range.start {
                    edit.cursor
                } else if edit.cursor >= range.end {
                    edit.cursor - removed + added
                } else {
                    range.start + added
                };
                if let Some(edit) = self.edit.as_mut() {
                    edit.text.replace_range(range, &replacement);
                    let settled = if y901_ui::snap(&edit.text, next_cursor) == next_cursor {
                        next_cursor
                    } else {
                        y901_ui::next_boundary(&edit.text, next_cursor).unwrap_or(edit.text.len())
                    };
                    edit.cursor = settled;
                    edit.preedit.clear();
                    edit.error = None;
                }
                self.touch_ime_text_state();
                ctx.clear_ime_candidate();
                EventResult::Redraw
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                use y901_ui::Key;
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                if self.edit.is_some() {
                    return self.handle_edit_key(ctx, *key, *modifiers, repeat);
                }
                if self.editable && matches!(key, Key::Enter | Key::Function(2)) {
                    if repeat {
                        return EventResult::Handled;
                    }
                    let column = self.active_col_effective();
                    if column < self.columns.len() {
                        let row = self
                            .selected
                            .filter(|row| self.row_visible(*row))
                            .or_else(|| self.order.first().copied());
                        if let Some(row) = row {
                            if self.begin_cell_edit(row, column) {
                                return EventResult::Redraw;
                            }
                        }
                    }
                }
                let n = self.visible_count;
                // **键盘等价物：Alt+←/→ 调整当前列与右邻列的宽度。**
                // 鼠标拖拽不是唯一入口：只用键盘的用户也必须能完成同一操作。
                if modifiers.alt && matches!(key, Key::Left | Key::Right) {
                    let boundary = self.active_col_effective();
                    if boundary + 1 >= self.columns.len()
                        || !self.columns[boundary].resizable
                        || !self.columns[boundary + 1].resizable
                    {
                        return EventResult::Ignored;
                    }
                    let widths = self.column_widths();
                    let (Some(left_width), Some(right_width)) =
                        (widths.get(boundary), widths.get(boundary + 1))
                    else {
                        return EventResult::Ignored;
                    };
                    let drag = ColumnResize {
                        boundary,
                        start_x: 0.0,
                        left_width: *left_width,
                        right_width: *right_width,
                        moved: false,
                    };
                    let (lower, upper) = self.resize_delta_limits(drag);
                    let step_amount = self.resize_key_step();
                    let step = if *key == Key::Right {
                        step_amount
                    } else {
                        -step_amount
                    };
                    if self.apply_column_resize(drag, step.clamp(lower, upper)) {
                        self.emit_column_resize(ctx, boundary);
                        return EventResult::Relayout;
                    }
                    return EventResult::Handled;
                }
                let cur_display = match self.selected {
                    Some(sel) => self.display_of(sel),
                    None => None,
                };
                // **键盘等价物：`Enter` 在当前活动列上切换排序**（无 → 升 → 降 → 无）。
                // 为什么需要：鼠标点表头能排序，键盘却不能 —— 只用键盘的用户
                // 对着一个"可排序表格"完全无计可施。三态与鼠标点击共用 `cycle_sort`，
                // 命令上报也走同一条路径（`sort_command`）。
                if *key == Key::Enter {
                    // 长按回车不能连续翻转排序。
                    if repeat {
                        return EventResult::Handled;
                    }
                    let col = self.active_col_effective();
                    if col >= self.columns.len() || !self.columns[col].sortable {
                        return EventResult::Ignored;
                    }
                    // 行还没选中时先选中第一行，让"当前列 + 当前行"成立（读屏器才有位置感）
                    if self.selected.is_none() && n > 0 {
                        if let Some(first) = self.order.first().copied() {
                            let _ = self.select(Some(first));
                        }
                    }
                    self.cycle_sort(col, self.multi_sort);
                    self.emit_sort(ctx);
                    return EventResult::Relayout;
                }
                // `←/→` 只在列之间移动"当前单元格"，不动行选中（读屏器靠它播报列）。
                if matches!(key, Key::Left | Key::Right) {
                    let ncols = self.columns.len();
                    if ncols == 0 {
                        return EventResult::Ignored;
                    }
                    let next = match key {
                        Key::Left => self.active_col.saturating_sub(1),
                        _ => (self.active_col + 1).min(ncols - 1),
                    };
                    if next == self.active_col {
                        return EventResult::Handled;
                    }
                    self.active_col = next;
                    return EventResult::Redraw;
                }
                // **多选键盘入口**：Ctrl+A 全选当前可见行。只选可见行，
                // 被过滤掉的数据不会因为"全选"而意外进入业务操作集合。
                if self.multi_select && modifiers.ctrl && matches!(key, Key::Char('a' | 'A')) {
                    if repeat {
                        return EventResult::Handled;
                    }
                    if n == 0 {
                        return EventResult::Ignored;
                    }
                    let active = self
                        .selected
                        .filter(|row| self.row_visible(*row))
                        .or_else(|| self.order.first().copied());
                    let all: BTreeSet<usize> = self.order.iter().copied().collect();
                    if self.selection == all && self.selected == active {
                        return EventResult::Handled;
                    }
                    self.selection = all;
                    self.selected = active;
                    self.anchor = active;
                    if let Some(active) = active {
                        self.emit_select(ctx, active);
                    }
                    return EventResult::Relayout;
                }
                // Space 切换当前活动行（与文件列表一致）；长按不能反复切换。
                if self.multi_select && *key == Key::Char(' ') && !modifiers.ctrl && !modifiers.alt
                {
                    if repeat || n == 0 {
                        return EventResult::Handled;
                    }
                    let target = self
                        .selected
                        .filter(|row| self.row_visible(*row))
                        .or_else(|| self.order.first().copied());
                    let Some(target) = target else {
                        return EventResult::Handled;
                    };
                    self.toggle_row_selection(target);
                    self.emit_select(ctx, target);
                    return EventResult::Redraw;
                }
                if n == 0 {
                    return EventResult::Ignored;
                }
                let target_display = match (key, cur_display) {
                    (Key::Down, None) => Some(0),
                    (Key::Down, Some(d)) => Some((d + 1).min(n - 1)),
                    (Key::Up, None) => Some(n - 1),
                    (Key::Up, Some(d)) => Some(d.saturating_sub(1)),
                    (Key::Home, _) => Some(0),
                    (Key::End, _) => Some(n - 1),
                    (Key::PageDown, None) => Some(0),
                    (Key::PageDown, Some(d)) => Some((d + self.page_rows).min(n - 1)),
                    (Key::PageUp, None) => Some(n - 1),
                    (Key::PageUp, Some(d)) => Some(d.saturating_sub(self.page_rows)),
                    _ => None,
                };
                match target_display {
                    Some(d) => {
                        let data = self.order.get(d).copied().unwrap_or(d);
                        // Shift 扩展范围；Ctrl+Shift 把范围并进现有集合。
                        // 到边界时仍要重算：例如锚点在下方、活动行已到顶部，
                        // 第一次按 Shift+↑ 不应被"位置没变"提前吞掉。
                        if self.multi_select && modifiers.shift {
                            if self.select_range_to(data, modifiers.ctrl) {
                                self.emit_select(ctx, data);
                                return EventResult::Relayout;
                            }
                            return EventResult::Handled;
                        }
                        if Some(data) == self.selected {
                            // 到边界：不重绘，但表示"键已被消费"（避免父容器再滚一层）。
                            return EventResult::Handled;
                        }
                        let _ = self.select(Some(data));
                        self.emit_select(ctx, data);
                        EventResult::Relayout
                    }
                    None => EventResult::Ignored,
                }
            }
            UiEvent::Action { name, args } if name == "sort" => {
                let Some(col) = crate::action_arg_integer(args, "column") else {
                    return EventResult::Ignored;
                };
                if col >= self.columns.len() {
                    return EventResult::Ignored;
                }
                let desc = args
                    .get("descending")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    > 0.0;
                let order = if desc {
                    SortOrder::Descending
                } else {
                    SortOrder::Ascending
                };
                if self.sort_by(col, order) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "select_row" => {
                let Some(row) = crate::action_arg_integer(args, "row") else {
                    return EventResult::Ignored;
                };
                if !self.row_visible(row) {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                self.select(Some(row));
                self.emit_select(ctx, row);
                EventResult::Relayout
            }
            UiEvent::Action { name, args } if name == "sort_column" => {
                let Some(col) = crate::action_arg_integer(args, "column") else {
                    return EventResult::Ignored;
                };
                if col >= self.columns.len() || !self.columns[col].sortable {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                if self.selected.is_none() && self.visible_count > 0 {
                    if let Some(first) = self.order.first().copied() {
                        let _ = self.select(Some(first));
                    }
                }
                self.active_col = col;
                let additive = args
                    .get("additive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(self.multi_sort);
                self.cycle_sort(col, additive);
                self.emit_sort(ctx);
                EventResult::Relayout
            }
            UiEvent::Action { name, args } if name == "select_cell" => {
                let Some(row) = crate::action_arg_integer(args, "row") else {
                    return EventResult::Ignored;
                };
                let Some(col) = crate::action_arg_integer(args, "column") else {
                    return EventResult::Ignored;
                };
                if row >= self.rows.len() || !self.row_visible(row) || col >= self.columns.len() {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                self.select(Some(row));
                self.active_col = col;
                self.emit_select(ctx, row);
                EventResult::Relayout
            }
            _ => EventResult::Ignored,
        }
    }

    /// 表格的**可见行 + 单元格**进无障碍树（虚拟化行不是真实 widget）。
    ///
    /// 只导出**当前可见**的行（与 `visible_range()` 同源）：10 万行全导出会把
    /// 每次 a11y 推送变成 O(总行数)，而读屏器此刻能触及的也只是可见的那几十行。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        use y901_ui::{Role, Semantics};
        if self.columns.is_empty() || self.inner.h <= 0.0 {
            return Vec::new();
        }
        let cols = self.column_layout();
        let mut out = Vec::new();
        // **列标题**：读屏器读单元格时要能说"数量，3" —— 没有表头节点就只剩"3"。
        // 结构上按 ARIA 惯例给一行 `row`，里面每列一个 `column_header`。
        if self.inner.h > 0.0 {
            let hh = self.header_height();
            let hy = self.viewport.y;
            let mut heads = Vec::with_capacity(cols.len());
            for (ci, (cx, cw)) in cols.iter().enumerate() {
                let title = self
                    .columns
                    .get(ci)
                    .map(|c| c.title.clone())
                    .unwrap_or_default();
                let sort_state = self
                    .sort_keys
                    .iter()
                    .find(|(column, _)| *column == ci)
                    .map(|(_, order)| match order {
                        SortOrder::Ascending => "ascending",
                        SortOrder::Descending => "descending",
                    })
                    .unwrap_or("none");
                let mut sem = Semantics::default()
                    .exposed(true)
                    .label(title)
                    .state("sort", sort_state)
                    .disabled(self.disabled);
                if !self.disabled
                    && self.visible_count > 0
                    && self.columns.get(ci).is_some_and(|column| column.sortable)
                {
                    // 读屏器的默认激活始终是 DOM click；可排序表头必须显式声明
                    // `click`，再由 `a11y_virtual_event` 翻译成带 column 参数的
                    // `sort_column`。只有 `sort_column` 时 Web 默认激活层无法命中。
                    sem = sem.action("click").action("sort_column");
                }
                heads.push(y901_ui::NodeInfo {
                    id: format!("{}#hc{}", self.id, ci),
                    role: Role::COLUMN_HEADER,
                    rect: y901_ui::Rect::new(*cx, hy, *cw, hh),
                    focused: false,
                    semantics: sem,
                    active_descendant: None,
                    children: Vec::new(),
                });
            }
            out.push(y901_ui::NodeInfo {
                id: format!("{}#hdr", self.id),
                role: Role::ROW,
                rect: y901_ui::Rect::new(self.inner.x, hy, self.inner.w, hh),
                focused: false,
                semantics: Semantics::default()
                    .exposed(true)
                    .prop("header", "true")
                    .disabled(self.disabled),
                active_descendant: None,
                children: heads,
            });
        }
        for display in self.visible_range() {
            let Some(&data) = self.order.get(display) else {
                continue;
            };
            let Some(row) = self.rows.get(data) else {
                continue;
            };
            let rrect = self.display_row_rect(display);
            if !self.display_row_intersects_inner(display) {
                continue;
            }
            let mut cells = Vec::with_capacity(cols.len());
            for (ci, (cx, cw)) in cols.iter().enumerate() {
                let text = row.get(ci).cloned().unwrap_or_default();
                let edit = self
                    .edit
                    .as_ref()
                    .filter(|edit| edit.row == data && edit.column == ci);
                let mut csem = Semantics::default()
                    .exposed(true)
                    .label(text)
                    .disabled(self.disabled);
                if !self.disabled {
                    csem = csem.action("select_cell");
                }
                if let Some(edit) = edit {
                    csem = csem
                        .label(edit.text.clone())
                        .value(edit.text.clone())
                        .invalid(edit.error.is_some())
                        .state("editing", true)
                        .state("invalid", edit.error.is_some())
                        .prop("preedit", edit.preedit.clone());
                    if let Some(error) = edit.error.as_ref() {
                        csem = csem.description(error.clone()).prop("error", error.clone());
                    }
                }
                // **当前单元格**：行选中 + 活动列同时命中的那一格。
                // 读屏器据此播报"第 N 行第 M 列"；其他单元格不加任何标记。
                if edit.is_some()
                    || (self.edit.is_none()
                        && ci == self.active_col_effective()
                        && self.selected == Some(data))
                {
                    csem = csem.state("active", true);
                }
                cells.push(y901_ui::NodeInfo {
                    id: format!("{}#r{}c{}", self.id, display, ci),
                    role: Role::CELL,
                    rect: y901_ui::Rect::new(*cx, rrect.y, *cw, rrect.h),
                    focused: false,
                    semantics: csem,
                    active_descendant: None,
                    children: Vec::new(),
                });
            }
            let selected = self.selection.contains(&data);
            let sem = Semantics::default()
                .exposed(true)
                .prop("index", data.to_string())
                .prop("row", display.to_string())
                .selected(selected)
                .disabled(self.disabled);
            let sem = if self.disabled {
                sem
            } else {
                sem.action("select_row")
            };
            out.push(y901_ui::NodeInfo {
                id: format!("{}#r{}", self.id, display),
                role: Role::ROW,
                rect: rrect,
                focused: false,
                semantics: sem,
                active_descendant: None,
                children: cells,
            });
        }
        out
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        if let Some((display, column)) = self.virtual_cell(target) {
            return self
                .virtual_cell_is_exported(display, column)
                .then(|| self.id.clone());
        }
        if let Some(display) = self.virtual_row(target) {
            return self
                .virtual_row_is_exported(display)
                .then(|| self.id.clone());
        }
        if let Some(column) = self.virtual_header(target) {
            return self
                .virtual_header_is_exported(column)
                .then(|| self.id.clone());
        }
        (self.virtual_area_available() && self.virtual_header_row(target)).then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if self.disabled {
            return None;
        }
        let UiEvent::Action { name, .. } = event else {
            return None;
        };
        if let Some((display, column)) = self.virtual_cell(target) {
            if !self.virtual_cell_is_exported(display, column)
                || !matches!(name.as_str(), "click" | "select_cell")
            {
                return None;
            }
            let row = self.order.get(display).copied().unwrap_or(display);
            return Some(UiEvent::Action {
                name: "select_cell".to_string(),
                args: y901_ui::Json::obj()
                    .set("row", row as i32)
                    .set("column", column as i32),
            });
        }
        if let Some(display) = self.virtual_row(target) {
            if !self.virtual_row_is_exported(display)
                || !matches!(name.as_str(), "click" | "select_row")
            {
                return None;
            }
            let row = self.order.get(display).copied().unwrap_or(display);
            return Some(UiEvent::Action {
                name: "select_row".to_string(),
                args: y901_ui::Json::obj().set("row", row as i32),
            });
        }
        if let Some(column) = self.virtual_header(target) {
            if !self.virtual_header_is_exported(column)
                || self.visible_count == 0
                || !self.columns[column].sortable
                || !matches!(name.as_str(), "click" | "sort_column")
            {
                return None;
            }
            return Some(UiEvent::Action {
                name: "sort_column".to_string(),
                args: y901_ui::Json::obj().set("column", column as i32),
            });
        }
        None
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.viewport.w <= 0.0 || self.viewport.h <= 0.0 {
            self.invalidate_ime_anchor();
            return;
        }
        let viewport = self.viewport;
        let ctx_tokens = *ctx.theme().tokens();
        // arrange 之后窗口可能只缩放 / 换字体而不重新分配 rect；此时必须先用
        // 当前度量重建派生几何，否则表头、行、滚动条与正文会混用两套尺度。
        if self.scale != crate::normalized_scale(ctx.scale())
            || self.layout_generation != Some(ctx.font_generation())
            || self.tokens != ctx_tokens
        {
            {
                let metrics: &dyn TextMetrics = &*ctx;
                self.relayout_geometry(viewport, metrics);
            }
            self.invalidate_ime_anchor();
        }
        self.ensure_order();
        if self.disabled {
            ctx.push_opacity(ctx.theme().tokens().disabled_alpha());
        }
        let tokens = ctx_tokens;
        let typography = self.typography.clone();
        let cell_pad = token_metric_or(tokens.spacing.md, CELL_PAD) * self.scale;
        let border_width = token_metric_or(tokens.border.width, 1.0) * self.scale;
        // **先把用到的颜色全部取成值**：`ctx.theme()` 是借用，取完才能再可变借用
        // `ctx` 去绘制（否则每个 `fill_rect` 都会被借用检查判冲突）。
        let (header_bg, row_bg, alt_bg, hover_bg, sel_bg, text_fg, muted, sep, header_hover_bg) = {
            let theme = ctx.theme();
            let table_state = if self.disabled {
                State::Disabled
            } else {
                State::Normal
            };
            let header_state = if self.disabled {
                State::Disabled
            } else {
                State::Normal
            };
            let hover_state = if self.disabled {
                State::Disabled
            } else {
                State::Hovered
            };
            (
                self.style
                    .and_then(|s| s.bg)
                    .unwrap_or(theme.style(Role::COLUMN_HEADER, header_state).bg),
                self.style
                    .and_then(|s| s.bg)
                    .unwrap_or(theme.style(Role::TABLE, table_state).bg),
                theme.style(Role::PANEL, State::Hovered).bg,
                theme.style(Role::ROW, hover_state).bg,
                theme.style(Role::ROW, State::Pressed).bg,
                theme.style(Role::TEXT, table_state).fg,
                theme.muted_text_color(),
                theme.style(Role::PANEL, State::Disabled).bg,
                theme.style(Role::COLUMN_HEADER, State::Hovered).bg,
            )
        };
        let cell_style = match typography.as_ref() {
            Some(style) => crate::style::typography_text_style(style, text_fg),
            None => TextStyle::fg(text_fg),
        };
        let header_style = match typography.as_ref() {
            Some(style) => crate::style::typography_text_style(style, muted),
            None => TextStyle::fg(muted),
        };
        let active_header_style = match typography.as_ref() {
            Some(style) => crate::style::typography_text_style(style, text_fg),
            None => TextStyle::fg(text_fg),
        };
        let surface_radius = self
            .style
            .map(|style| {
                if style.radius.is_finite() {
                    style.radius.max(0.0)
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0);

        // 自定义容器样式先铺满整个视口；行/表头只在语义状态或默认主题路径
        // 需要时覆盖，避免不透明底色把渐变与圆角完全盖住。
        if let Some(style) = self.style {
            if style.has_bg() {
                style.paint_bg(ctx, self.viewport);
            } else if surface_radius > 0.0 {
                ctx.fill_round_rect(self.viewport, row_bg, surface_radius);
            } else {
                ctx.fill_rect(self.viewport, row_bg);
            }
        }

        ctx.push_clip(self.viewport);

        // ---- 行（先画，表头覆盖在上面，保证滚动时表头是"粘"的）
        if self.style.is_none() {
            ctx.fill_rect(self.inner, row_bg);
        }
        let cols = self.column_layout();
        let range = self.visible_range();
        let mut rendered_ime_anchor = None;
        let mut rendered_ime_caret_rect = None;
        for display in range {
            let Some(&data) = self.order.get(display) else {
                continue;
            };
            let row_rect = self.display_row_rect(display);
            if row_rect.bottom() < self.inner.y || row_rect.y > self.inner.bottom() {
                continue;
            }
            let semantic = if self.selection.contains(&data) {
                Some(sel_bg)
            } else if self.hovered_row == Some(data) {
                Some(hover_bg)
            } else if display % 2 == 1 {
                Some(alt_bg)
            } else {
                None
            };
            if let Some(bg) = semantic {
                ctx.fill_rect(row_rect, bg);
            } else if self.style.is_none() {
                ctx.fill_rect(row_rect, row_bg);
            }
            if let Some(cells) = self.rows.get(data) {
                for (i, col) in self.columns.iter().enumerate() {
                    let Some((x, w)) = cols.get(i).copied() else {
                        break;
                    };
                    if let Some(edit) = self
                        .edit
                        .as_ref()
                        .filter(|edit| edit.row == data && edit.column == i)
                    {
                        let caret = draw_editing_cell(
                            ctx,
                            col,
                            edit,
                            x,
                            row_rect.y,
                            w,
                            row_rect.h,
                            typography.as_ref(),
                            self.scale,
                        );
                        rendered_ime_anchor = Some(caret.anchor);
                        rendered_ime_caret_rect = caret.rect;
                    } else {
                        let text = cells.get(i).map(String::as_str).unwrap_or("");
                        draw_cell(
                            ctx,
                            col,
                            text,
                            x,
                            row_rect.y,
                            w,
                            row_rect.h,
                            &cell_style,
                            typography.as_ref(),
                            self.scale,
                        );
                    }
                }
            }
        }
        self.last_ime_anchor = rendered_ime_anchor;
        self.last_ime_caret_rect = rendered_ime_caret_rect;

        // ---- 表头（固定）
        let header = self.header_rect();
        if self.style.is_none() {
            ctx.fill_rect(header, header_bg);
        }
        for (i, col) in self.columns.iter().enumerate() {
            let Some((x, w)) = cols.get(i).copied() else {
                break;
            };
            if w <= 0.0 || header.h <= 0.0 {
                continue;
            }
            let sort_rank = self.sort_keys.iter().position(|(column, _)| *column == i);
            let style = if sort_rank.is_some() {
                &active_header_style
            } else {
                &header_style
            };
            let cell = Rect::new(x, header.y, w, header.h);
            if self.style.and_then(|style| style.bg).is_none()
                && !self.disabled
                && self.hovered_header == Some(i)
            {
                ctx.fill_rect(cell, header_hover_bg);
            }
            ctx.push_clip(cell);
            // 标题 + 排序指示（三角 + 多键序号）作为整体按列对齐，
            // 避免 Center/End 列把指示器画到标题上或单元格之外。
            let label = col.title.clone();
            let tw = if label.is_empty() {
                0.0
            } else {
                shaped_text_width(ctx, &label, style, typography.as_ref())
            };
            let tri = 6.0 * self.scale;
            let gap = 6.0 * self.scale;
            let rank_gap = 3.0 * self.scale;
            let rank_label = if self.sort_keys.len() > 1 {
                sort_rank.map(|rank| (rank + 1).to_string())
            } else {
                None
            };
            let rank_w = rank_label
                .as_deref()
                .map(|text| shaped_text_width(ctx, text, style, typography.as_ref()))
                .unwrap_or(0.0);
            let marker_w = if sort_rank.is_some() {
                gap + tri
                    + if rank_label.is_some() {
                        rank_gap + rank_w
                    } else {
                        0.0
                    }
            } else {
                0.0
            };
            let content_w = tw + marker_w;
            let group_x = match col.align {
                Align::Center => x + (w - content_w) * 0.5,
                Align::End => x + w - cell_pad - content_w,
                _ => x + cell_pad,
            };
            let line_h = text_line_height(ctx, style, typography.as_ref());
            let text_y = header.y + (header.h - line_h) * 0.5;
            if !label.is_empty() {
                let direction = y901_ui::bidi_paragraph_direction(&label);
                match typography.as_ref() {
                    Some(typography) => {
                        ctx.draw_text_directional_styled(
                            Pos::new(group_x, text_y),
                            &label,
                            style,
                            typography,
                            direction,
                        );
                    }
                    None => {
                        ctx.draw_text_directional(
                            Pos::new(group_x, text_y),
                            &label,
                            style,
                            direction,
                        );
                    }
                }
            }
            if let Some(rank) = sort_rank {
                let (_, order) = self.sort_keys[rank];
                let tx = group_x + tw + gap + tri * 0.5;
                let ty_tri = header.y + (header.h - tri) * 0.5;
                crate::triangle::draw_triangle(
                    ctx,
                    tx,
                    ty_tri,
                    tri,
                    matches!(order, SortOrder::Descending),
                    style.fg,
                );
                // 多键排序时把优先级画在三角右侧；否则用户只看到“几列都在排”，
                // 不知道哪一列先比较。
                if let Some(rank_label) = rank_label.as_deref() {
                    let rank_x = group_x + tw + gap + tri + rank_gap;
                    let rank_y = text_y;
                    match typography.as_ref() {
                        Some(typography) => {
                            ctx.draw_text_styled(
                                Pos::new(rank_x, rank_y),
                                rank_label,
                                style,
                                typography,
                            );
                        }
                        None => {
                            ctx.draw_text(Pos::new(rank_x, rank_y), rank_label, style);
                        }
                    }
                }
            }
            // 表头底部分隔线：宽度来自边框令牌。
            if border_width > 0.0 {
                ctx.fill_rect(
                    Rect::new(x, header.bottom() - border_width, w, border_width),
                    sep,
                );
            }
            ctx.pop_clip();
        }

        ctx.pop_clip();
        self.render_bar(ctx);
        if let Some(style) = self.style {
            style.paint_border(ctx, self.viewport);
        }
        if self.focused && self.focus_visible && !self.disabled {
            match self.style {
                Some(style) if style.focus_border.is_some() => {
                    style.paint_focus(ctx, self.viewport, true);
                }
                _ => crate::style::paint_focus_ring(ctx, self.viewport, surface_radius),
            }
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let semantic_active_col = self
            .edit
            .as_ref()
            .map(|edit| edit.column)
            .unwrap_or_else(|| self.active_col_effective());
        let mut s = Semantics::default()
            .exposed(true)
            // 名字里不念 id（真机 UIA 验收的缺陷之一）；行数留在 `state`/`prop` 里。
            .label(self.label.clone())
            .prop("rows", self.rows.len().to_string())
            .prop("visible_rows", self.visible_count.to_string())
            .state("filtered", self.row_filter_active())
            .state("multi_select", self.multi_select)
            .state("selected_count", self.selection.len() as u32)
            // **活动列**：读屏器要知道"当前单元格在哪一列"，只报整行等于让用户自己数格子。
            .state("active_col", semantic_active_col as u32)
            .state("editing", self.is_editing())
            .prop("columns", self.columns.len().to_string())
            .state("offset", self.offset)
            .state("first_visible", self.visible_range().start as u32)
            .disabled(self.disabled);
        let can_select = !self.disabled && !self.columns.is_empty() && self.visible_count > 0;
        if can_select {
            s = s.action_spec_named("select_row", InputKind::Number, "row");
        }
        if can_select && self.columns.iter().any(|column| column.sortable) {
            s = s.action_spec_named("sort", InputKind::Number, "column");
        }
        if let Some(edit) = self.edit.as_ref() {
            s = s
                .state("edit_row", edit.row as u32)
                .state("edit_column", edit.column as u32)
                .state("edit_invalid", edit.error.is_some())
                .prop("edit_value", edit.text.clone())
                .prop("edit_preedit", edit.preedit.clone());
            if let Some(error) = edit.error.as_ref() {
                s = s.prop("edit_error", error.clone());
            }
        }
        // **活动后代**：焦点留在表格容器上，但键盘移动的是"当前单元格" ——
        // 读屏器要跟着念那个格子（ARIA `aria-activedescendant`）。
        // id 格式与 `a11y_virtual_children` 里合成的单元格 id 一致。
        if let Some((row, col)) = self.active_cell_position() {
            // Windows `accesskit_windows 0.35` 还没有映射 AccessKit 的
            // `active_descendant`，但会把 `description` 映射为 UIA 的
            // FullDescription，并在值变化时发 PropertyChanged。这里只报
            // 行列位置，不复制单元格内容，避免把敏感数据带进 UIA。
            let mut description = format!("当前单元格：第 {} 行，第 {} 列", row + 1, col + 1);
            if let Some(error) = self.edit.as_ref().and_then(|edit| edit.error.as_ref()) {
                description.push('；');
                description.push_str(error);
            }
            s = s.description(description);
        }
        if let Some(active) = self.active_cell_id() {
            s = s.active_descendant(active);
        }
        if let Some(i) = self.selected {
            s = s.value(format!("row {i}")).state("selected", i as u32);
        }
        if let Some((col, order)) = self.sort_keys.first().copied() {
            s = s.prop("sort_column", col.to_string()).prop(
                "sort_order",
                match order {
                    SortOrder::Ascending => "ascending",
                    SortOrder::Descending => "descending",
                },
            );
        }
        if !self.sort_keys.is_empty() {
            let keys = self
                .sort_keys
                .iter()
                .map(|(column, order)| {
                    format!(
                        "{column}:{}",
                        match order {
                            SortOrder::Ascending => "asc",
                            SortOrder::Descending => "desc",
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            s = s
                .prop("sort_keys", keys)
                .state("sort_count", self.sort_keys.len() as u32);
        }
        s
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if self.disabled {
            return None;
        }
        self.edit.as_ref()?;
        self.last_ime_anchor
    }

    fn ime_caret_rect(&self) -> Option<Rect> {
        if self.disabled {
            return None;
        }
        self.edit.as_ref()?;
        self.last_ime_caret_rect
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.disabled {
            return None;
        }
        let edit = self.edit.as_ref()?;
        let selection = DocumentSelection::new(edit.cursor, edit.cursor);
        let window = ime_surrounding_window(&edit.text, selection)?;
        TextStoreSnapshot::capture(
            self.text_store_revision,
            &edit.text,
            window,
            selection,
            true,
            !edit.preedit.is_empty(),
            capabilities,
        )
    }
}

/// 单元格比较：两侧都是数字时比数值，否则比小写字典序。
fn compare_cells(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

fn measure_text_for(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
) -> Size {
    match typography {
        Some(typography) => metrics.measure_text_styled(text, typography),
        None => metrics.measure_text(text, style),
    }
}

fn text_line_height(
    metrics: &dyn TextMetrics,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
) -> f32 {
    match typography {
        Some(typography) => metrics.line_height_styled(typography),
        None => metrics.line_height(style),
    }
}

/// 一段单行文本的 shaped 宽度；后端不支持完整方向化结果时退回对应度量。
fn shaped_text_width(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
) -> f32 {
    let direction = y901_ui::bidi_paragraph_direction(text);
    let shape = match typography {
        Some(typography) => {
            metrics.shaped_line_full_directional_styled(text, typography, direction)
        }
        None => metrics.shaped_line_full_directional(text, style, direction),
    };
    if let Some(shape) = shape {
        if shape.width.is_finite() {
            return shape.width.max(0.0);
        }
    }
    if metrics.shaping_fail_closed() {
        return 0.0;
    }
    measure_text_for(metrics, text, style, typography)
        .w
        .max(0.0)
}

fn shaped_caret_x(shape: &ShapedLineLayout, offset: usize) -> Option<f32> {
    shape
        .carets
        .iter()
        .find(|caret| caret.offset == offset)
        .map(|caret| caret.x)
        .filter(|x| x.is_finite())
}

/// 从完整 display 的 bidi 视觉 run 派生绘制段。
///
/// preedit 只改变段内样式；RTL run 内按视觉逆序切分，绝不能把
/// before/preedit/after 当作独立字符串重新判方向。
fn display_visual_runs(
    display: &str,
    preedit: Range<usize>,
) -> (TextDirection, Vec<(Range<usize>, TextDirection, bool)>) {
    let bidi = BidiParagraph::new(display, TextDirection::Auto);
    let direction = bidi.direction();
    let mut runs = bidi.runs_for_line(0..display.len());
    let covered = runs
        .iter()
        .filter(|run| run.range.start < run.range.end && run.range.end <= display.len())
        .map(|run| run.range.len())
        .sum::<usize>();
    if covered != display.len() {
        runs = vec![TextRun {
            range: 0..display.len(),
            direction,
        }];
    }

    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let start = run.range.start.min(display.len());
        let end = run.range.end.min(display.len()).max(start);
        if start >= end {
            continue;
        }
        let preedit_start = preedit.start.clamp(start, end);
        let preedit_end = preedit.end.clamp(start, end);
        if preedit_start >= preedit_end {
            out.push((start..end, run.direction, false));
            continue;
        }

        let before = start..preedit_start;
        let inside = preedit_start..preedit_end;
        let after = preedit_end..end;
        if run.direction == TextDirection::Rtl {
            for (range, styled) in [(after, false), (inside, true), (before, false)] {
                if !range.is_empty() {
                    out.push((range, run.direction, styled));
                }
            }
        } else {
            for (range, styled) in [(before, false), (inside, true), (after, false)] {
                if !range.is_empty() {
                    out.push((range, run.direction, styled));
                }
            }
        }
    }
    (direction, out)
}

/// 在单元格矩形内按 `col.align` 画一行文字。
#[allow(clippy::too_many_arguments)] // 纯内部绘制辅助：坐标/尺寸/样式都是显式输入
fn draw_cell(
    ctx: &mut dyn RenderCtx,
    col: &TableColumn,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    scale: f32,
) {
    if text.is_empty() || w <= 0.0 || h <= 0.0 {
        return;
    }
    let cell = Rect::new(x, y, w, h);
    ctx.push_clip(cell);
    let direction = y901_ui::bidi_paragraph_direction(text);
    let tw = shaped_text_width(ctx, text, style, typography);
    let cell_pad = token_metric_or(ctx.theme().tokens().spacing.md, CELL_PAD) * scale;
    let tx = match col.align {
        Align::Center => x + (w - tw) * 0.5,
        Align::End => x + w - cell_pad - tw,
        _ => x + cell_pad,
    };
    let line_h = text_line_height(ctx, style, typography);
    let ty = y + (h - line_h) * 0.5;
    match typography {
        Some(typography) => {
            ctx.draw_text_directional_styled(Pos::new(tx, ty), text, style, typography, direction);
        }
        None => {
            ctx.draw_text_directional(Pos::new(tx, ty), text, style, direction);
        }
    }
    ctx.pop_clip();
}

#[derive(Clone, Copy, Debug)]
struct EditingCaret {
    anchor: Pos,
    rect: Option<Rect>,
}

fn editing_caret_rect(caret_x: f32, y: f32, h: f32, scale: f32) -> Option<Rect> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    if !caret_x.is_finite() || !y.is_finite() || !h.is_finite() || h <= 0.0 {
        return None;
    }
    let top_inset = (4.0 * scale).clamp(0.0, (h - 1.0).max(0.0));
    let width = (1.5 * scale).max(1.0);
    let height = (h - top_inset).clamp(1.0, h);
    Some(Rect::new(caret_x, y + top_inset, width, height))
}

/// 画编辑单元格：缓冲、IME 预编辑、光标、焦点/错误描边与错误文字。
#[allow(clippy::too_many_arguments)] // 纯内部绘制辅助：几何与状态都显式传入
fn draw_editing_cell(
    ctx: &mut dyn RenderCtx,
    col: &TableColumn,
    edit: &TableCellEdit,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    typography: Option<&TypographyStyle>,
    scale: f32,
) -> EditingCaret {
    let (background, border, caret, error_color, text_color, muted, cell_pad, border_width) = {
        let theme = ctx.theme();
        let tokens = theme.tokens();
        (
            theme.style(Role::TEXT_INPUT, State::Focused).bg,
            theme.style(Role::TEXT_INPUT, State::Focused).border,
            theme.style(Role::TEXT_INPUT, State::Focused).caret,
            theme.error_color(),
            theme.style(Role::TEXT, State::Normal).fg,
            theme.muted_text_color(),
            token_metric_or(tokens.spacing.md, CELL_PAD) * scale,
            token_metric_or(tokens.border.width, 1.0) * scale,
        )
    };
    let cell = Rect::new(x, y, w, h);
    ctx.fill_rect(cell, background);
    ctx.push_clip(cell);

    let before = &edit.text[..edit.cursor];
    let display = format!("{before}{}{}", edit.preedit, &edit.text[edit.cursor..]);
    let text_style = match typography {
        Some(style) => crate::style::typography_text_style(style, text_color),
        None => TextStyle::fg(text_color),
    };
    let preedit_style = match typography {
        Some(style) => crate::style::typography_text_style(style, muted),
        None => TextStyle::fg(muted),
    };
    let error_style = match typography {
        Some(style) => crate::style::typography_text_style(style, error_color),
        None => TextStyle::fg(error_color),
    };
    let error_line_height = text_line_height(ctx, &error_style, typography);
    let error_view = edit.error.as_deref().and_then(|error| {
        if error.is_empty() {
            return None;
        }
        let error_width = measure_text_for(ctx, error, &error_style, typography).w;
        let available = (w - cell_pad * 2.0).max(0.0);
        // 宽列也要给编辑缓冲留出独立的一行；行高不够时统一退化为 `!`，
        // 完整说明仍由 `edit_error()` / 语义描述提供。
        let show_full = error_width <= available && h >= error_line_height * 2.0;
        let label = if show_full { error } else { "!" };
        let label_width = if show_full {
            error_width
        } else {
            measure_text_for(ctx, label, &error_style, typography).w
        };
        Some((label, label_width, show_full))
    });
    let badge_reserve = error_view
        .as_ref()
        .filter(|(_, _, show_full)| !show_full)
        .map(|(_, width, _)| width + cell_pad)
        .unwrap_or(0.0);
    let text_area = Rect::new(x, y, (w - badge_reserve).max(0.0), h);
    if badge_reserve > 0.0 {
        ctx.push_clip(text_area);
    }
    let preedit_start = before.len();
    let preedit_end = preedit_start + edit.preedit.len();
    let (direction, visual_runs) = display_visual_runs(&display, preedit_start..preedit_end);
    let display_shape = match typography {
        Some(typography) => {
            ctx.shaped_line_full_directional_styled(&display, typography, direction)
        }
        None => ctx.shaped_line_full_directional(&display, &text_style, direction),
    };
    let shaped_valid = display_shape
        .as_ref()
        .is_some_and(|shape| shape.width.is_finite());
    let strict_failure = ctx.shaping_fail_closed() && !shaped_valid;
    let display_width = if strict_failure {
        0.0
    } else {
        display_shape
            .as_ref()
            .map(|shape| shape.width)
            .filter(|width| width.is_finite())
            .unwrap_or_else(|| measure_text_for(ctx, &display, &text_style, typography).w)
            .max(0.0)
    };
    let text_x = match col.align {
        Align::Center => x + (text_area.w - display_width) * 0.5,
        Align::End => text_area.right() - cell_pad - display_width,
        _ => x + cell_pad,
    };
    let text_line_height = text_line_height(ctx, &text_style, typography);
    let text_y = if error_view
        .as_ref()
        .is_some_and(|(_, _, show_full)| *show_full)
    {
        let text_area_height = (h - error_line_height).max(0.0);
        y + (text_area_height - text_line_height).max(0.0) * 0.5
    } else {
        y + (h - text_line_height) * 0.5
    };
    let before_width = if strict_failure {
        0.0
    } else {
        display_shape
            .as_ref()
            .and_then(|shape| shaped_caret_x(shape, before.len()))
            .unwrap_or_else(|| measure_text_for(ctx, before, &text_style, typography).w)
            .max(0.0)
    };
    let mut pen_x = text_x;
    for (range, run_direction, is_preedit) in visual_runs {
        let style = if is_preedit {
            &preedit_style
        } else {
            &text_style
        };
        let advance = match typography {
            Some(typography) => ctx.draw_text_directional_styled(
                Pos::new(pen_x, text_y),
                &display[range],
                style,
                typography,
                run_direction,
            ),
            None => ctx.draw_text_directional(
                Pos::new(pen_x, text_y),
                &display[range],
                style,
                run_direction,
            ),
        };
        pen_x += advance;
    }

    let caret_x = text_x + before_width;
    let caret_bottom = y + h;
    let caret_rect = editing_caret_rect(caret_x, y, h, scale);
    if let Some(rect) = caret_rect {
        ctx.fill_rect(rect, caret);
    }
    if badge_reserve > 0.0 {
        ctx.pop_clip();
    }
    if let Some((label, label_width, _)) = error_view {
        ctx.stroke_rect(cell, error_color, border_width);
        let error_x = (cell.right() - cell_pad - label_width).max(cell.x);
        let error_y = cell.bottom() - error_line_height;
        match typography {
            Some(typography) => {
                ctx.draw_text_styled(Pos::new(error_x, error_y), label, &error_style, typography);
            }
            None => {
                ctx.draw_text(Pos::new(error_x, error_y), label, &error_style);
            }
        }
    } else {
        ctx.stroke_rect(cell, border, border_width);
    }
    ctx.pop_clip();
    EditingCaret {
        anchor: Pos::new(caret_x, caret_bottom),
        rect: caret_rect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{FocusRing, Style, ThemeTokens};
    use y901_ui::{Color, TextDirection, Theme, UiTree};

    struct Metrics;
    impl TextMetrics for Metrics {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0, 14.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[derive(Clone, Copy)]
    struct ScaledMetrics {
        scale: f32,
    }

    impl TextMetrics for ScaledMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                14.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }
    }

    #[derive(Default)]
    struct RectRecorder {
        fills: Vec<Rect>,
        strokes: Vec<Rect>,
        texts: Vec<String>,
        text_origins: Vec<Pos>,
        text_clips: Vec<Option<Rect>>,
        clip_stack: Vec<Rect>,
    }

    impl TextMetrics for RectRecorder {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0, 14.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for RectRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 300.0)
        }
        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.push(rect);
        }
        fn stroke_rect(&mut self, rect: Rect, _color: Color, _width: f32) {
            self.strokes.push(rect);
        }
        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(text.to_string());
            self.text_origins.push(origin);
            self.text_clips.push(self.clip_stack.last().copied());
            0.0
        }
        fn push_clip(&mut self, rect: Rect) {
            self.clip_stack.push(rect);
        }
        fn pop_clip(&mut self) {
            self.clip_stack.pop();
        }
    }

    struct PaintFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    struct PaintStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct PaintText {
        text: String,
        origin: Pos,
        opacity: f32,
    }

    type RecordedGradient = (Rect, Color, Color, (f32, f32), f32, f32);

    struct PaintRecorder {
        theme: Theme,
        fills: Vec<PaintFill>,
        strokes: Vec<PaintStroke>,
        texts: Vec<PaintText>,
        gradients: Vec<RecordedGradient>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
        clip_mismatch: bool,
    }

    impl PaintRecorder {
        fn new(theme: Theme) -> Self {
            Self {
                theme,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                gradients: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
                clip_mismatch: false,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.iter().copied().product()
        }
    }

    impl TextMetrics for PaintRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for PaintRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(PaintFill {
                rect,
                color,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push(PaintFill {
                rect,
                color,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn fill_gradient_round_rect(
            &mut self,
            rect: Rect,
            from: Color,
            to: Color,
            dir: (f32, f32),
            radius: f32,
        ) {
            self.gradients
                .push((rect, from, to, dir, radius, self.current_opacity()));
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(PaintStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(PaintStroke {
                rect,
                color,
                width,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(PaintText {
                text: text.to_string(),
                origin,
                opacity: self.current_opacity(),
            });
            text.chars().count() as f32 * 8.0
        }

        fn draw_text_directional(
            &mut self,
            origin: Pos,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.texts.push(PaintText {
                text: text.to_string(),
                origin,
                opacity: self.current_opacity(),
            });
            text.chars().count() as f32 * 8.0
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
            if self.clip_depth < 0 {
                self.clip_mismatch = true;
            }
        }

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_stack.push(opacity);
            self.opacity_pushes.push(opacity);
        }

        fn pop_opacity(&mut self) {
            if self.opacity_stack.pop().is_none() {
                self.opacity_mismatch = true;
            }
        }

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    struct ReflowRecorder {
        theme: Theme,
        scale: f32,
        generation: FontGeneration,
        line_h: f32,
        char_w: f32,
        fills: Vec<(Rect, Color)>,
        texts: Vec<(Pos, String)>,
    }

    impl ReflowRecorder {
        fn new(scale: f32, generation: FontGeneration, line_h: f32) -> Self {
            Self {
                theme: Theme::DARK,
                scale,
                generation,
                line_h,
                char_w: 8.0 * scale,
                fills: Vec::new(),
                texts: Vec::new(),
            }
        }
    }

    impl TextMetrics for ReflowRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * self.char_w, self.line_h)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            self.line_h
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn font_generation(&self) -> FontGeneration {
            self.generation
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for ReflowRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, _radius: f32) {
            self.fills.push((rect, color));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push((origin, text.to_string()));
            text.chars().count() as f32 * self.char_w
        }

        fn draw_text_directional(
            &mut self,
            origin: Pos,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.texts.push((origin, text.to_string()));
            text.chars().count() as f32 * self.char_w
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[derive(Default)]
    struct DirectionalRecorder {
        draws: Vec<(Pos, String, TextDirection)>,
        draw_styles: Vec<TextStyle>,
        shaped: RefCell<Vec<(String, TextDirection)>>,
    }

    impl TextMetrics for DirectionalRecorder {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 70.0, 14.0)
        }

        fn shaped_line_full_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            self.shaped.borrow_mut().push((text.to_string(), direction));
            let width = text.chars().count() as f32 * 5.0;
            Some(ShapedLineLayout {
                width,
                carets: (0..=text.len())
                    .map(|offset| y901_ui::TextCaret {
                        offset,
                        x: offset as f32 * 5.0,
                    })
                    .collect(),
                glyphs: Vec::new(),
            })
        }

        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for DirectionalRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 300.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            panic!("单元格必须走方向化绘制");
        }

        fn draw_text_directional(
            &mut self,
            origin: Pos,
            text: &str,
            style: &TextStyle,
            direction: TextDirection,
        ) -> f32 {
            self.draws.push((origin, text.to_string(), direction));
            self.draw_styles.push(*style);
            text.chars().count() as f32 * 5.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    #[derive(Default)]
    struct StrictFailureRecorder {
        measure_calls: std::cell::Cell<usize>,
        draws: Vec<(Pos, String, TextDirection)>,
    }

    impl TextMetrics for StrictFailureRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            self.measure_calls.set(self.measure_calls.get() + 1);
            Size::new(text.chars().count() as f32 * 77.0, 14.0)
        }

        fn shaped_line_full_directional(
            &self,
            _text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            None
        }

        fn shaping_fail_closed(&self) -> bool {
            true
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for StrictFailureRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 300.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }

        fn draw_text_directional(
            &mut self,
            origin: Pos,
            text: &str,
            _style: &TextStyle,
            direction: TextDirection,
        ) -> f32 {
            self.draws.push((origin, text.to_owned(), direction));
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    #[test]
    fn strict_shaping_failure_does_not_fall_back_to_cell_measure() {
        let mut recorder = StrictFailureRecorder::default();
        let column = TableColumn::fixed("c", 100.0).align(Align::Center);
        draw_cell(
            &mut recorder,
            &column,
            "abc",
            0.0,
            0.0,
            100.0,
            28.0,
            &TextStyle::default(),
            None,
            1.0,
        );
        assert_eq!(
            recorder.measure_calls.get(),
            0,
            "严格 shaped 失败不得回退 measure_text 计算列对齐"
        );
        assert_eq!(recorder.draws.len(), 1);
        assert_eq!(
            recorder.draws[0].0.x, 50.0,
            "零 shaped 宽度必须直接按 0 宽居中，不能使用 legacy 宽度"
        );

        let mut editing = StrictFailureRecorder::default();
        let column = TableColumn::fixed("c", 200.0);
        let edit = TableCellEdit {
            row: 0,
            column: 0,
            text: "abc".into(),
            preedit: String::new(),
            cursor: 3,
            error: None,
        };
        let caret = draw_editing_cell(
            &mut editing,
            &column,
            &edit,
            0.0,
            0.0,
            200.0,
            28.0,
            None,
            1.0,
        );
        assert_eq!(
            editing.measure_calls.get(),
            0,
            "编辑单元格严格失败不得用 legacy measure_text 定位光标"
        );
        assert_eq!(caret.anchor.x, CELL_PAD);
    }

    #[test]
    fn cell_alignment_uses_shaped_advance_and_directional_draw() {
        let mut recorder = DirectionalRecorder::default();
        let column = TableColumn::fixed("c", 100.0).align(Align::Center);
        draw_cell(
            &mut recorder,
            &column,
            "abc",
            0.0,
            0.0,
            100.0,
            28.0,
            &TextStyle::default(),
            None,
            1.0,
        );

        assert_eq!(recorder.draws.len(), 1);
        let (origin, text, direction) = &recorder.draws[0];
        assert_eq!(text, "abc");
        assert_eq!(*direction, TextDirection::Ltr);
        assert_eq!(
            origin.x, 42.5,
            "居中必须用 shaped 宽 15px，而不是 measure_text 的 210px"
        );
    }

    #[test]
    fn editing_cell_shapes_full_display_and_keeps_preedit_inside_rtl_run() {
        let mut recorder = DirectionalRecorder::default();
        let column = TableColumn::fixed("c", 200.0);
        let edit = TableCellEdit {
            row: 0,
            column: 0,
            text: "אבג".into(),
            preedit: "דה".into(),
            cursor: 2,
            error: None,
        };
        let caret = draw_editing_cell(
            &mut recorder,
            &column,
            &edit,
            0.0,
            0.0,
            200.0,
            28.0,
            None,
            1.0,
        );

        assert_eq!(
            *recorder.shaped.borrow(),
            vec![("אדהבג".to_string(), TextDirection::Rtl)],
            "必须只对完整 display 做一次 bidi/shaping，不能分别 shaping 三段"
        );
        let drawn: Vec<&str> = recorder
            .draws
            .iter()
            .map(|(_, text, _)| text.as_str())
            .collect();
        assert_eq!(
            drawn,
            vec!["בג", "דה", "א"],
            "RTL run 内必须按视觉逆序切分 preedit 样式段"
        );
        assert_eq!(
            recorder.draw_styles[1].fg,
            y901_ui::theme::DARK_THEME.muted_text_color(),
            "preedit 只允许作为 run 内样式差异"
        );
        assert_eq!(
            caret.anchor.x, 22.0,
            "caret 必须使用完整 display shaped 结果中的 offset=2，而不是子串测量"
        );
    }

    fn arrange(t: &mut Table, w: f32, h: f32) -> &mut Table {
        let mut cache = LayoutCache::new();
        t.measure(&Metrics, Constraints::loose(Size::new(w, h)), &mut cache);
        t.arrange(Rect::new(0.0, 0.0, w, h), &Metrics, &mut cache);
        t
    }

    fn arrange_scaled(t: &mut Table, w: f32, h: f32, scale: f32) -> &mut Table {
        let metrics = ScaledMetrics { scale };
        let mut cache = LayoutCache::new();
        t.measure(&metrics, Constraints::loose(Size::new(w, h)), &mut cache);
        t.arrange(Rect::new(0.0, 0.0, w, h), &metrics, &mut cache);
        t
    }

    fn sorted_table(rows: Vec<Vec<String>>) -> Table {
        let mut t = Table::new("t").column(TableColumn::fixed("name", 100.0));
        t.set_rows(rows);
        t
    }

    fn names(t: &mut Table) -> Vec<String> {
        t.ensure_order();
        t.order
            .iter()
            .map(|i| t.rows[*i][0].clone())
            .collect::<Vec<_>>()
    }

    #[test]
    fn construct_and_measure() {
        let mut t = Table::new("t")
            .column(TableColumn::flex("名称"))
            .column(TableColumn::fixed("大小", 80.0))
            .row(vec!["a".into(), "1".into()])
            .row(vec!["b".into(), "2".into()])
            .selected(Some(1));
        assert_eq!(t.len(), 2);
        assert_eq!(t.selected_index(), Some(1));
        let mut cache = LayoutCache::new();
        let s = t.measure(
            &Metrics,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(s.h, HEADER_H + 2.0 * ROW_H, "小表按内容高度");
        assert!(s.w <= 400.0);
    }

    #[test]
    fn table_geometry_render_and_resize_consume_theme_tokens() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.height = 40.0;
        tokens.spacing.md = 10.0;
        tokens.spacing.xs = 6.0;
        tokens.spacing.sm = 5.0;
        tokens.spacing.xl = 40.0;
        tokens.border.width = 3.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = PaintRecorder::new(theme);
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 80.0))
            .column(TableColumn::fixed("b", 80.0))
            .editable(true);
        t.set_rows(
            (0..10)
                .map(|index| vec![index.to_string(), "b".to_string()])
                .collect(),
        );
        let mut cache = LayoutCache::new();
        let measured = t.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 90.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(200.0, 90.0));
        t.arrange(Rect::new(0.0, 0.0, 200.0, 90.0), &metrics, &mut cache);

        assert_eq!(t.header_rect(), Rect::new(0.0, 0.0, 194.0, 40.0));
        assert!(t.bar_visible);
        assert_eq!(t.bar_thumb().h, 40.0);
        assert_eq!(
            t.resize_boundary_at(Pos::new(85.0, 20.0)),
            Some(0),
            "边界命中半径必须消费 spacing.xs"
        );

        let mut ctx = EventCtx::new(None, Size::new(200.0, 90.0));
        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Right,
                    modifiers: Modifiers {
                        alt: true,
                        ..Modifiers::default()
                    },
                }
            ),
            EventResult::Relayout
        );
        let widths = t.column_widths();
        assert!(
            (widths[0] - 85.0).abs() < 0.01 && (widths[1] - 75.0).abs() < 0.01,
            "键盘调宽步长必须消费 spacing.sm：{widths:?}"
        );

        let mut recorder = PaintRecorder::new(theme);
        t.render(&mut recorder);
        assert!(recorder
            .fills
            .iter()
            .any(|fill| { fill.rect == Rect::new(0.0, 37.0, 85.0, 3.0) }));
        assert!(recorder
            .texts
            .iter()
            .any(|text| { text.text == "0" && text.origin == Pos::new(10.0, 44.0) }));

        assert!(t.begin_cell_edit(0, 0));
        let mut editing = PaintRecorder::new(theme);
        t.render(&mut editing);
        assert!(editing.strokes.iter().any(|stroke| {
            stroke.rect == Rect::new(0.0, 40.0, 85.0, 28.0) && (stroke.width - 3.0).abs() < 0.001
        }));
    }

    #[test]
    fn large_table_is_capped_to_available_height() {
        let mut t = Table::new("t").column(TableColumn::flex("a"));
        for i in 0..10_000 {
            t = t.row(vec![format!("r{i}")]);
        }
        let mut cache = LayoutCache::new();
        let s = t.measure(
            &Metrics,
            Constraints::loose(Size::new(400.0, 300.0)),
            &mut cache,
        );
        assert_eq!(s.h, 300.0, "超出可用高度时被裁到可用高度");
    }

    #[test]
    fn top_down_row_geometry_matches_hit_testing() {
        let mut t = Table::new("t")
            .column(TableColumn::flex("c"))
            .row(vec!["first".into()])
            .row(vec!["second".into()]);
        arrange(&mut t, 200.0, 120.0);

        let header = t.header_rect();
        let row0 = t.display_row_rect(0);
        let row1 = t.display_row_rect(1);
        assert_eq!(header, Rect::new(0.0, 0.0, 200.0, HEADER_H));
        assert_eq!(row0, Rect::new(0.0, HEADER_H, 200.0, ROW_H));
        assert_eq!(row1, Rect::new(0.0, HEADER_H + ROW_H, 200.0, ROW_H));
        assert!(header.bottom() <= row0.y, "表头应在第一行上方");

        let x = 4.0;
        assert_eq!(t.row_at(Pos::new(x, header.y + 1.0)), None, "表头不命中行");
        assert_eq!(t.row_at(Pos::new(x, row0.y + row0.h * 0.5)), Some(0));
        assert_eq!(t.row_at(Pos::new(x, row1.y + row1.h * 0.5)), Some(1));
        assert_eq!(
            t.row_at(Pos::new(x, row0.bottom())),
            Some(1),
            "边界归属下行"
        );

        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        let click = Pos::new(x, row1.y + row1.h * 0.5);
        t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: click,
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: click,
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(t.selected_index(), Some(1));
    }

    #[test]
    fn render_draws_rows_then_sticky_header() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("c", 100.0))
            .row(vec!["first".into()])
            .row(vec!["second".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = RectRecorder::default();
        t.render(&mut ctx);
        // 背景 + 2 行 + 表头 + 表头分隔线
        assert!(ctx.fills.len() >= 4, "至少画背景/两行/表头");
        assert_eq!(ctx.fills[0], t.inner, "第一笔是行区域背景");
        assert_eq!(
            ctx.fills[ctx.fills.len() - 2],
            t.header_rect(),
            "表头在行之后绘制（因此滚动时始终可见）"
        );
    }

    #[test]
    fn only_visible_rows_are_drawn() {
        let mut t = Table::new("t").column(TableColumn::fixed("c", 100.0));
        for i in 0..5000 {
            t = t.row(vec![format!("r{i}")]);
        }
        arrange(&mut t, 200.0, 200.0);
        let mut ctx = RectRecorder::default();
        t.render(&mut ctx);
        // 200 高处约 6 行 + 背景 + 表头 + 分隔线；远小于 5000
        assert!(ctx.fills.len() < 20, "只画可见行，实画 {}", ctx.fills.len());
        assert!(t.visible_range().len() <= 8);
    }

    #[test]
    fn sorting_numbers_and_text_and_toggles_three_states() {
        let mut t = sorted_table(vec![vec!["10".into()], vec!["2".into()], vec!["1".into()]]);
        t.sort_by(0, SortOrder::Ascending);
        assert_eq!(names(&mut t), vec!["1", "2", "10"], "数字按数值排序");
        t.sort_by(0, SortOrder::Descending);
        assert_eq!(names(&mut t), vec!["10", "2", "1"]);

        let mut text = sorted_table(vec![vec!["b".into()], vec!["A".into()], vec!["c".into()]]);
        text.sort_by(0, SortOrder::Ascending);
        assert_eq!(names(&mut text), vec!["A", "b", "c"], "文本忽略大小写");

        // 三态循环：升 → 降 → 取消
        text.cycle_sort(0, false);
        assert_eq!(
            text.sort_state(),
            Some((0, SortOrder::Descending)),
            "升 → 降"
        );
        text.cycle_sort(0, false);
        assert_eq!(text.sort_state(), None, "降 → 取消排序");
        assert_eq!(names(&mut text), vec!["b", "A", "c"], "取消后恢复原始顺序");
    }

    #[test]
    fn multi_key_sort_uses_key_priority_and_preserves_ties() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("group", 100.0))
            .column(TableColumn::fixed("size", 100.0))
            .column(TableColumn::fixed("id", 100.0));
        t.set_rows(vec![
            vec!["x".into(), "2".into(), "first".into()],
            vec!["x".into(), "1".into(), "second".into()],
            vec!["a".into(), "9".into(), "third".into()],
            vec!["x".into(), "2".into(), "fourth".into()],
        ]);

        assert!(t.set_sort_keys([(0, SortOrder::Ascending), (1, SortOrder::Descending)]));
        t.ensure_order();
        assert_eq!(
            t.order,
            vec![2, 0, 3, 1],
            "先按组升序，再按大小降序；完全相等的行保持原顺序"
        );
        assert_eq!(t.sort_state(), Some((0, SortOrder::Ascending)));
        assert_eq!(
            t.sort_keys(),
            &[(0, SortOrder::Ascending), (1, SortOrder::Descending)]
        );

        assert!(t.set_sort_keys([(1, SortOrder::Ascending), (0, SortOrder::Descending)]));
        t.ensure_order();
        assert_eq!(t.order, vec![1, 0, 3, 2], "键链顺序决定比较优先级");
    }

    #[test]
    fn set_sort_keys_rejects_invalid_chains_and_disable_collapses_to_primary() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("fixed", 100.0).not_sortable())
            .column(TableColumn::fixed("b", 100.0));

        assert!(!t.set_sort_keys([(9, SortOrder::Ascending)]));
        assert!(!t.set_sort_keys([(1, SortOrder::Ascending)]), "不可排序列");
        assert!(!t.set_sort_keys([(0, SortOrder::Ascending), (0, SortOrder::Descending)]));
        assert!(t.sort_keys().is_empty(), "非法键链必须整次拒绝");

        assert!(t.set_sort_keys([(0, SortOrder::Ascending), (2, SortOrder::Descending)]));
        assert!(!t.set_sort_keys([(0, SortOrder::Ascending), (2, SortOrder::Descending)]));
        assert!(t.set_multi_sort(true));
        assert!(t.set_multi_sort(false));
        assert_eq!(
            t.sort_keys(),
            &[(0, SortOrder::Ascending)],
            "关闭多键手势时只保留主键，避免隐藏排序继续生效"
        );
        assert!(t.clear_sort());
        assert!(t.sort_keys().is_empty());
    }

    #[test]
    fn multi_sort_mode_toggles_independent_columns_on_header_click() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .multi_sort(true)
            .row(vec!["x".into(), "1".into()])
            .row(vec!["y".into(), "2".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        let click = |t: &mut Table, ctx: &mut EventCtx, x: f32| click_header(t, ctx, x);

        click(&mut t, &mut ctx, 50.0);
        assert_eq!(t.sort_keys(), &[(0, SortOrder::Ascending)]);
        click(&mut t, &mut ctx, 150.0);
        assert_eq!(
            t.sort_keys(),
            &[(0, SortOrder::Ascending), (1, SortOrder::Ascending)]
        );
        click(&mut t, &mut ctx, 50.0);
        assert_eq!(
            t.sort_keys(),
            &[(0, SortOrder::Descending), (1, SortOrder::Ascending)]
        );
        click(&mut t, &mut ctx, 50.0);
        assert_eq!(t.sort_keys(), &[(1, SortOrder::Ascending)]);
        click(&mut t, &mut ctx, 150.0);
        assert_eq!(t.sort_keys(), &[(1, SortOrder::Descending)]);
        click(&mut t, &mut ctx, 150.0);
        assert!(t.sort_keys().is_empty());
    }

    #[test]
    fn sort_command_reports_the_full_multi_key_chain() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .multi_sort(true)
            .sort_command(y901_ui::Command::app("sorted", y901_ui::json::Json::Null))
            .row(vec!["a".into(), "2".into()])
            .row(vec!["a".into(), "1".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        for x in [50.0, 150.0] {
            click_header(&mut t, &mut ctx, x);
        }
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.last() else {
            panic!("多键排序必须发出 sort_command");
        };
        assert_eq!(name, "sorted");
        assert_eq!(args.get("column").and_then(|v| v.as_f64()), Some(0.0));
        assert_eq!(args.get("descending").and_then(|v| v.as_f64()), Some(0.0));
        let Some(y901_ui::json::Json::Arr(keys)) = args.get("sort_keys") else {
            panic!("sort_command 应带完整 sort_keys 数组");
        };
        assert!(args.get("rows").is_none(), "排序命令 args 不得携带选择集合");
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].get("column").and_then(|v| v.as_f64()), Some(0.0));
        assert_eq!(keys[1].get("column").and_then(|v| v.as_f64()), Some(1.0));
    }

    #[test]
    fn enter_adds_secondary_keys_in_multi_sort_mode() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .multi_sort(true)
            .row(vec!["x".into(), "1".into()])
            .row(vec!["y".into(), "2".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        let press = |t: &mut Table, ctx: &mut EventCtx, key| {
            t.event(
                ctx,
                &UiEvent::Key {
                    key,
                    modifiers: y901_ui::Modifiers::default(),
                },
            )
        };
        press(&mut t, &mut ctx, y901_ui::Key::Enter);
        press(&mut t, &mut ctx, y901_ui::Key::Right);
        press(&mut t, &mut ctx, y901_ui::Key::Enter);
        assert_eq!(
            t.sort_keys(),
            &[(0, SortOrder::Ascending), (1, SortOrder::Ascending)]
        );
    }

    #[test]
    fn semantics_exposes_the_full_sort_chain() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0));
        t.set_sort_keys([(0, SortOrder::Ascending), (1, SortOrder::Descending)]);
        let s = t.semantics();
        let props: Vec<_> = s
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert!(props.contains(&("sort_column", "0")));
        assert!(props.contains(&("sort_order", "ascending")));
        assert!(props.contains(&("sort_keys", "0:asc,1:desc")));
        assert_eq!(
            s.state.get("sort_count").and_then(|v| v.as_f64()),
            Some(2.0)
        );
    }

    #[test]
    fn row_filter_drives_order_geometry_and_keyboard_navigation() {
        let mut t = sorted_table(
            (0..6)
                .map(|i| vec![i.to_string()])
                .collect::<Vec<Vec<String>>>(),
        );
        t.selected = Some(0);
        assert!(t.set_visible_rows([1, 3, 5]));
        assert_eq!(t.len(), 6, "过滤不改变总数据行数");
        assert_eq!(t.visible_len(), 3);
        assert!(t.row_filter_active());
        assert_eq!(t.selected_index(), None, "被过滤掉的选中行必须清空");
        assert_eq!(t.visible_indices(), &[1, 3, 5]);
        assert_eq!(t.data_index_at(0), Some(1));
        assert_eq!(t.data_index_at(2), Some(5));
        assert_eq!(t.data_index_at(3), None);
        assert_eq!(t.display_index_of(3), Some(1));
        assert_eq!(t.display_index_of(2), None, "隐藏行没有显示位置");
        assert_eq!(t.display_index_of(99), None, "越界数据下标没有显示位置");
        assert_eq!(names(&mut t), vec!["1", "3", "5"]);

        let mut cache = LayoutCache::new();
        let size = t.measure(
            &Metrics,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(size.h, HEADER_H + 3.0 * ROW_H, "控件高度只计算可见行");
        arrange(&mut t, 200.0, 120.0);
        assert_eq!(t.visible_range(), 0..3);

        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        let press = |t: &mut Table, ctx: &mut EventCtx, key| {
            t.event(
                ctx,
                &UiEvent::Key {
                    key,
                    modifiers: y901_ui::Modifiers::default(),
                },
            )
        };
        press(&mut t, &mut ctx, y901_ui::Key::Down);
        assert_eq!(t.selected_index(), Some(1), "键盘只走可见行");
        press(&mut t, &mut ctx, y901_ui::Key::Down);
        assert_eq!(t.selected_index(), Some(3));

        assert!(t.select(Some(2)));
        assert_eq!(
            t.selected_index(),
            None,
            "不可见的数据行不能被选中，现有选中被清空"
        );
    }

    #[test]
    fn row_filter_rejects_invalid_sets_and_normalizes_toggles() {
        let mut t = sorted_table(vec![vec!["0".into()], vec!["1".into()], vec!["2".into()]]);
        assert!(t.set_visible_rows([0, 2]));
        assert!(!t.set_visible_rows([0, 0]), "重复下标整次拒绝");
        assert!(!t.set_visible_rows([0, 9]), "越界下标整次拒绝");
        assert_eq!(names(&mut t), vec!["0", "2"], "失败的调用不改现有过滤");

        assert!(t.set_row_visible(1, true));
        assert!(!t.row_filter_active(), "全部可见时归一化为无过滤状态");
        assert_eq!(t.visible_len(), 3);
        assert!(!t.set_row_visible(1, true), "状态未变化不报告变更");
        assert!(t.set_row_visible(1, false));
        assert_eq!(names(&mut t), vec!["0", "2"]);
        assert!(t.show_all_rows());
        assert!(!t.show_all_rows());
        assert_eq!(t.visible_len(), 3);
    }

    #[test]
    fn row_filter_keeps_sort_and_set_rows_clears_stale_filter() {
        let mut t = sorted_table(vec![
            vec!["3".into()],
            vec!["1".into()],
            vec!["2".into()],
            vec!["4".into()],
        ]);
        t.sort_by(0, SortOrder::Ascending);
        assert!(t.set_visible_rows([0, 2, 3]));
        assert_eq!(names(&mut t), vec!["2", "3", "4"], "过滤后仍按排序键链展示");
        assert_eq!(t.visible_indices(), &[2, 0, 3]);
        assert_eq!(
            t.sort_keys(),
            &[(0, SortOrder::Ascending)],
            "过滤不能丢失排序状态"
        );

        assert!(t.set_rows(vec![vec!["9".into()], vec!["8".into()]]));
        assert!(!t.row_filter_active(), "数据刷新必须清掉旧显示下标");
        assert_eq!(t.visible_len(), 2);
        assert_eq!(names(&mut t), vec!["8", "9"]);
    }

    #[test]
    fn semantics_reports_visible_row_count_and_filter_state() {
        let mut t = sorted_table(vec![vec!["0".into()], vec!["1".into()], vec!["2".into()]]);
        assert!(t.set_visible_rows([0, 2]));
        let s = t.semantics();
        let props: Vec<_> = s
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert!(props.contains(&("rows", "3")));
        assert!(props.contains(&("visible_rows", "2")));
        assert_eq!(
            s.state.get("filtered").and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn keyboard_sort_still_works_when_filter_hides_every_row() {
        let mut t = sorted_table(vec![vec!["2".into()], vec!["1".into()], vec!["3".into()]]);
        arrange(&mut t, 200.0, 120.0);
        assert!(t.set_visible_rows(std::iter::empty()));
        assert_eq!(t.visible_len(), 0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: y901_ui::Modifiers::default(),
                },
            ),
            EventResult::Relayout
        );
        assert_eq!(t.sort_state(), Some((0, SortOrder::Ascending)));
        assert_eq!(t.selected_index(), None, "零可见行时不能伪造选中行");
    }

    #[test]
    fn selection_follows_data_row_not_display_position() {
        let mut t = sorted_table(vec![vec!["3".into()], vec!["1".into()], vec!["2".into()]]);
        t.selected = Some(0); // 数据行 "3"
        t.sort_by(0, SortOrder::Ascending);
        assert_eq!(names(&mut t), vec!["1", "2", "3"]);
        assert_eq!(
            t.selected_index(),
            Some(0),
            "排序不应改变选中的数据行（仍是 '3'）"
        );
        // 显示位置是最后一个
        assert_eq!(t.display_of(0), Some(2));
    }

    #[test]
    fn keyboard_navigation_and_page_keys() {
        let mut t = Table::new("t").column(TableColumn::fixed("c", 100.0));
        for i in 0..100 {
            t = t.row(vec![format!("r{i}")]);
        }
        arrange(&mut t, 200.0, 200.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        let press = |t: &mut Table, ctx: &mut EventCtx, key| {
            t.event(
                ctx,
                &UiEvent::Key {
                    key,
                    modifiers: y901_ui::Modifiers::default(),
                },
            )
        };
        press(&mut t, &mut ctx, y901_ui::Key::Down);
        assert_eq!(t.selected_index(), Some(0), "↓ 从无选中开始选第一行");
        press(&mut t, &mut ctx, y901_ui::Key::End);
        assert_eq!(t.selected_index(), Some(99), "End 选最后一行");
        press(&mut t, &mut ctx, y901_ui::Key::Home);
        assert_eq!(t.selected_index(), Some(0), "Home 选第一行");
        press(&mut t, &mut ctx, y901_ui::Key::PageDown);
        // 旧版只断言 `>= 3`：page_rows 恰好是 3 时它永远成立，
        // 就算 PageDown 被实现成"前进 3 行"（一页的巧合）也抓不到。
        // 现在要求**精确等于一页的步长**，并从第 0 行出发（不是从中间）。
        assert!(
            t.page_rows >= 2,
            "前置：PageDown 才有意义（page_rows={}，200px 高 / 每行高度算出来至少 2 行）",
            t.page_rows
        );
        assert_eq!(
            t.selected_index(),
            Some(t.page_rows.min(99)),
            "PageDown 必须恰好前进 page_rows 行（page_rows={}）",
            t.page_rows
        );
        press(&mut t, &mut ctx, y901_ui::Key::PageUp);
        assert_eq!(
            t.selected_index(),
            Some(0),
            "PageUp 必须恰好退回一页（不是退到 -1 也不是原地不动）"
        );
    }

    #[test]
    fn wheel_scrolls_and_clamps() {
        let mut t = Table::new("t").column(TableColumn::fixed("c", 100.0));
        for i in 0..100 {
            t = t.row(vec![format!("r{i}")]);
        }
        arrange(&mut t, 200.0, 200.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        t.event(
            &mut ctx,
            &UiEvent::Wheel {
                pos: Pos::new(10.0, 100.0),
                delta: -360.0,
                mods: y901_ui::Modifiers::default(),
            },
        );
        assert!(t.offset > 0.0, "向下滚动应增加 offset");
        let max = t.max_offset();
        t.set_offset(100_000.0);
        assert_eq!(t.offset, max, "offset 被 clamp 到最大偏移");
        assert_eq!(t.selected_index(), None, "滚动不改变选中");
    }

    #[test]
    fn sticky_header_hit_test_sorts_on_click() {
        let mut t = sorted_table(vec![vec!["b".into()], vec!["a".into()]]);
        arrange(&mut t, 200.0, 200.0);
        let header = t.header_rect();
        assert_eq!(
            t.header_at(Pos::new(header.x + 5.0, header.y + 5.0)),
            Some(0)
        );
        let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
        click_header(&mut t, &mut ctx, header.x + 5.0);
        assert_eq!(t.sort_state(), Some((0, SortOrder::Ascending)));
        assert_eq!(names(&mut t), vec!["a", "b"]);
    }

    #[test]
    fn resize_boundary_hit_testing_and_cursor() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0));
        arrange(&mut t, 240.0, 120.0);
        let edge = Pos::new(100.0, 10.0);
        assert_eq!(t.resize_boundary_at(edge), Some(0));
        assert_eq!(t.cursor_at(edge), Cursor::ResizeHorizontal);
        assert_eq!(t.resize_boundary_at(Pos::new(50.0, 10.0)), None);
        assert_eq!(
            t.resize_boundary_at(Pos::new(100.0, 60.0)),
            None,
            "行区域不能命中列宽边界"
        );

        let locked = Table::new("locked")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0).not_resizable());
        let mut locked = locked;
        arrange(&mut locked, 240.0, 120.0);
        assert_eq!(
            locked.resize_boundary_at(edge),
            None,
            "任一侧锁定后边界不可拖动"
        );
        assert_eq!(locked.cursor_at(edge), Cursor::Default);
    }

    #[test]
    fn drag_boundary_redistributes_width_without_sorting() {
        let mut t = Table::new("t")
            .column(TableColumn::flex("a"))
            .column(TableColumn::flex("b"))
            .row(vec!["a".into(), "b".into()])
            .column_resize_command(y901_ui::Command::app(
                "persist_columns",
                y901_ui::Json::Null,
            ));
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));

        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(100.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Handled
        );
        assert!(matches!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture(ref id)) if id == "t"
        ));

        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(100.0, 20.0),
                },
            ),
            EventResult::Handled,
            "零位移不能把 flex/percent 静默转成显式宽度"
        );
        assert!(
            t.resize_drag.is_some_and(|drag| !drag.moved),
            "零位移不算拖拽"
        );

        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(130.0, 20.0),
                },
            ),
            EventResult::Relayout
        );
        let cols = t.column_layout();
        assert!((cols[0].1 - 130.0).abs() < 0.01, "左列应变为 130：{cols:?}");
        assert!((cols[1].1 - 70.0).abs() < 0.01, "右列应变为 70：{cols:?}");
        assert_eq!(t.sort_state(), None);

        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(130.0, 20.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert!(ctx
            .pointer_capture
            .is_some_and(|capture| matches!(capture, y901_ui::PointerCapture::Release)));
        assert!(t.resize_drag.is_none(), "MouseUp 后必须结束拖拽");
        assert_eq!(
            t.sort_state(),
            None,
            "拖动列宽后不能在 MouseUp 上误触发表头排序"
        );
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.last() else {
            panic!("拖拽结束应发出列宽持久化命令");
        };
        assert_eq!(name, "persist_columns");
        assert_eq!(args.get("column").and_then(|v| v.as_f64()), Some(0.0));
        assert_eq!(args.get("width").and_then(|v| v.as_f64()), Some(130.0));
        assert_eq!(args.get("next_width").and_then(|v| v.as_f64()), Some(70.0));
        assert!(args.get("rows").is_none(), "列宽命令 args 不得携带选择集合");
    }

    #[test]
    fn non_left_release_does_not_cancel_press_resize_or_scrollbar_drag() {
        let columns = || {
            Table::new("t")
                .column(TableColumn::fixed("a", 100.0))
                .column(TableColumn::fixed("b", 100.0))
        };

        // 列宽拖拽：非左键抬起不得结束拖拽，也不得释放捕获。
        let mut t = columns();
        arrange(&mut t, 240.0, 120.0);
        let edge = Pos::new(100.0, 10.0);
        let mut down_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            t.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: edge,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(t.resize_drag.is_some());
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("t".to_string()))
        );
        let mut right_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            t.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(130.0, 10.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(t.resize_drag.is_some(), "非左键抬起不得结束列宽拖拽");
        assert!(right_ctx.pointer_capture.is_none());
        let mut up_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            t.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(100.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(t.resize_drag.is_none());
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        // 滚动条拖拽：非左键抬起不得结束拖拽。
        let mut t = Table::new("t").column(TableColumn::fixed("c", 100.0));
        for row in 0..20 {
            t = t.row(vec![format!("row-{row}")]);
        }
        arrange(&mut t, 200.0, 80.0);
        assert!(t.bar_visible, "测试前置条件：必须出现滚动条");
        let bar_start = Pos::new(
            t.bar_rect.x + t.bar_rect.w * 0.5,
            t.bar_rect.y + t.bar_rect.h * 0.5,
        );
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            t.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: bar_start,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Relayout
        );
        assert!(t.bar_dragging);
        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            t.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: bar_start,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(t.bar_dragging, "非左键抬起不得结束滚动条拖拽");
        assert!(right_ctx.pointer_capture.is_none());
        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            t.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: bar_start,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!t.bar_dragging);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        // 表头按压：非左键抬起不得吞掉左键按压状态。
        let mut t = columns();
        arrange(&mut t, 240.0, 120.0);
        let header = Pos::new(50.0, 10.0);
        let mut down_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            t.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: header,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(t.pressed, Some(TablePressTarget::Header { column: 0 }));
        let mut right_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            t.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: header,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            t.pressed,
            Some(TablePressTarget::Header { column: 0 }),
            "非左键抬起不得取消表头左键按压"
        );
        assert!(t.sort_state().is_none(), "非左键抬起不得触发表头排序");
        assert!(right_ctx.pointer_capture.is_none());
        let mut up_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            t.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: header,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(t.pressed, None);
        assert!(t.sort_state().is_some(), "随后的左键抬起仍必须提交排序");
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn resize_respects_min_and_max_widths() {
        let mut t = Table::new("t")
            .column(
                TableColumn::fixed("a", 100.0)
                    .min_width(80.0)
                    .max_width(120.0),
            )
            .column(TableColumn::fixed("b", 100.0));
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));

        t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(100.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        t.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(200.0, 20.0),
            },
        );
        let cols = t.column_layout();
        assert!((cols[0].1 - 120.0).abs() < 0.01, "最大宽度应生效：{cols:?}");
        assert!(
            (cols[1].1 - 80.0).abs() < 0.01,
            "右列应吸收剩余宽度：{cols:?}"
        );
        t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(120.0, 20.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(120.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        t.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(0.0, 20.0),
            },
        );
        let cols = t.column_layout();
        assert!((cols[0].1 - 80.0).abs() < 0.01, "最小宽度应生效：{cols:?}");
        assert!((cols[1].1 - 120.0).abs() < 0.01, "右列应恢复宽度：{cols:?}");

        arrange(&mut t, 160.0, 120.0);
        let total: f32 = t.column_layout().iter().map(|(_, width)| *width).sum();
        assert!(
            total <= 160.0 + 0.01,
            "窗口变窄后手工列宽应按比例压缩，不能把右列静默裁掉（total={total}）"
        );
    }

    #[test]
    fn programmatic_column_width_and_reset_support_flex_layouts() {
        let mut t = Table::new("t")
            .column(TableColumn::flex("a"))
            .column(TableColumn::flex("b").min_width(40.0));
        arrange(&mut t, 200.0, 120.0);
        assert_eq!(t.column_widths(), vec![100.0, 100.0]);

        assert!(t.set_column_width(0, 150.0));
        let widths = t.column_widths();
        assert!((widths[0] - 150.0).abs() < 0.01, "{widths:?}");
        assert!(
            (widths[1] - 50.0).abs() < 0.01,
            "剩余 flex 列吸收空间：{widths:?}"
        );
        assert!(!t.set_column_width(0, 150.0), "相同宽度不应重复失效");

        assert!(t.set_column_width(0, 1.0));
        assert!(
            (t.column_width(0).unwrap_or_default() - DEFAULT_COL_MIN_W).abs() < 0.01,
            "编程设置也遵守最小宽度"
        );

        assert!(t.reset_column_widths());
        assert_eq!(t.column_widths(), vec![100.0, 100.0]);
        assert!(!t.reset_column_widths(), "已无覆盖时不应重复失效");
    }

    #[test]
    fn alt_arrows_resize_columns_with_the_same_clamps_and_command() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0).max_width(110.0))
            .column(TableColumn::fixed("b", 100.0).min_width(90.0))
            .column_resize_command(y901_ui::Command::app(
                "persist_columns",
                y901_ui::Json::Null,
            ));
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        let alt = y901_ui::Modifiers {
            alt: true,
            ..y901_ui::Modifiers::default()
        };

        for _ in 0..3 {
            t.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Right,
                    modifiers: alt,
                },
            );
        }
        let cols = t.column_layout();
        assert!((cols[0].1 - 110.0).abs() < 0.01, "最大宽度应生效：{cols:?}");
        assert!(
            (cols[1].1 - 90.0).abs() < 0.01,
            "右列最小宽度应生效：{cols:?}"
        );
        assert_eq!(ctx.commands.len(), 2, "只有真正改变宽度的按键才发命令");
        assert_eq!(t.active_col_effective(), 0, "调整列宽不移动当前列");

        let mut left = EventCtx::new(None, Size::new(200.0, 120.0));
        t.event(
            &mut left,
            &UiEvent::Key {
                key: y901_ui::Key::Left,
                modifiers: alt,
            },
        );
        let cols = t.column_layout();
        assert!((cols[0].1 - 102.0).abs() < 0.01, "{cols:?}");
        assert!((cols[1].1 - 98.0).abs() < 0.01, "{cols:?}");
        assert_eq!(left.commands.len(), 1);
    }

    #[test]
    fn percent_column_takes_share_of_total_width() {
        let mut t = Table::new("t")
            .column(TableColumn::flex("a"))
            .column(TableColumn {
                title: "b".to_string(),
                width: Dimension::Percent(50.0),
                align: Align::Start,
                sortable: true,
                resizable: true,
                min_width: DEFAULT_COL_MIN_W,
                max_width: None,
            })
            .row(vec!["a".into(), "b".into()]);
        arrange(&mut t, 400.0, 200.0);
        let cols = t.column_layout();
        assert!(
            (cols[1].1 - 200.0).abs() < 0.5,
            "Percent(50) 应为 200，实测 {}",
            cols[1].1
        );
        assert!(
            (cols[0].1 - 200.0).abs() < 0.5,
            "flex 应剩 200，实测 {}",
            cols[0].1
        );
    }

    #[test]
    fn column_layout_scales_auto_and_flex_minimum_widths_with_dpi() {
        fn auto_column(title: &str) -> TableColumn {
            let mut column = TableColumn::flex(title);
            column.width = Dimension::Auto;
            column
        }

        let mut auto_one = Table::new("auto-one")
            .column(auto_column("a"))
            .column(TableColumn::flex("b"))
            .column(TableColumn::flex("c"));
        let mut auto_two = Table::new("auto-two")
            .column(auto_column("a"))
            .column(TableColumn::flex("b"))
            .column(TableColumn::flex("c"));
        arrange_scaled(&mut auto_one, 800.0, 120.0, 1.0);
        arrange_scaled(&mut auto_two, 1600.0, 240.0, 2.0);
        let one = auto_one.column_layout();
        let two = auto_two.column_layout();
        for (left, right) in one.iter().zip(two.iter()) {
            assert!(
                (right.1 - left.1 * 2.0).abs() < 0.01,
                "Auto/Flex 列宽必须随 DPI 等比缩放：{left:?} -> {right:?}"
            );
        }

        let low_weight = |title: &str, weight: f32| {
            let mut column = TableColumn::flex(title);
            column.width = Dimension::Flex(weight);
            column
        };
        let mut flex_one = Table::new("flex-one")
            .column(low_weight("low", 0.5))
            .column(low_weight("high", 10.0));
        let mut flex_two = Table::new("flex-two")
            .column(low_weight("low", 0.5))
            .column(low_weight("high", 10.0));
        arrange_scaled(&mut flex_one, 900.0, 120.0, 1.0);
        arrange_scaled(&mut flex_two, 1800.0, 240.0, 2.0);
        let one = flex_one.column_layout();
        let two = flex_two.column_layout();
        for (left, right) in one.iter().zip(two.iter()) {
            assert!(
                (right.1 - left.1 * 2.0).abs() < 0.01,
                "Flex 最小宽度参与计算时仍须按 DPI 缩放：{left:?} -> {right:?}"
            );
        }
    }

    #[test]
    fn exposes_select_and_sort_actions() {
        let t = Table::new("t")
            .column(TableColumn::flex("a"))
            .row(vec!["x".into()]);
        let acts = t.semantics().actions;
        assert!(acts.iter().any(|a| a.name == "select_row"));
        assert!(acts.iter().any(|a| a.name == "sort"));
    }

    #[test]
    fn semantics_reports_sort_and_visible_window() {
        let mut t = Table::new("t").column(TableColumn::flex("a"));
        for i in 0..50 {
            t = t.row(vec![format!("r{i}")]);
        }
        arrange(&mut t, 200.0, 200.0);
        t.sort_by(0, SortOrder::Descending);
        let s = t.semantics();
        assert_eq!(
            s.state.get("first_visible").and_then(|v| v.as_f64()),
            Some(0.0)
        );
        let props: Vec<_> = s
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert!(props.contains(&("sort_column", "0")));
        assert!(props.contains(&("sort_order", "descending")));
    }

    #[test]
    fn style_is_stored_for_container_surface() {
        let st = crate::style::WidgetStyle::default().bg(Color::rgba(0.2, 0.2, 0.2, 1.0));
        let t = Table::new("t").column(TableColumn::flex("a")).style(st);
        assert_eq!(t.style, Some(st));
    }

    #[test]
    fn widget_style_gradient_border_radius_and_focus_render_directly() {
        let from = Color::rgba(0.1, 0.3, 0.7, 1.0);
        let to = Color::rgba(0.7, 0.2, 0.4, 1.0);
        let focus = Color::rgba(1.0, 0.9, 0.2, 1.0);
        let mut table = Table::new("styled")
            .column(TableColumn::flex("a"))
            .row(vec!["one".into()])
            .row(vec!["two".into()])
            .style(
                crate::style::WidgetStyle::default()
                    .gradient(from, to, (1.0, 0.0))
                    .radius(7.0)
                    .border(Color::WHITE, 2.0)
                    .focus_border(focus, 3.0),
            );
        arrange(&mut table, 200.0, 120.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        event_ctx.focus_visible = true;
        assert_eq!(
            table.event(&mut event_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );

        let mut rec = PaintRecorder::new(Theme::DARK);
        table.render(&mut rec);
        assert_eq!(
            rec.gradients,
            vec![(table.viewport, from, to, (1.0, 0.0), 7.0, 1.0)]
        );
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == table.viewport
                && stroke.color == Color::WHITE
                && stroke.width == 2.0
                && stroke.radius == 7.0
        }));
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == table.viewport
                && stroke.color == focus
                && stroke.width == 3.0
                && stroke.radius == 7.0
        }));
        let ring = Theme::DARK.tokens().focus_ring;
        assert!(rec.strokes.iter().all(|stroke| stroke.color != ring.color));
    }

    #[test]
    fn widget_style_without_background_keeps_theme_surface_and_focus_ring() {
        let mut table = Table::new("styled.radius")
            .column(TableColumn::flex("a"))
            .row(vec!["one".into()])
            .style(
                crate::style::WidgetStyle::default()
                    .radius(5.0)
                    .border(Color::WHITE, 1.5),
            );
        arrange(&mut table, 200.0, 100.0);
        let mut event_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        event_ctx.focus_visible = true;
        table.event(&mut event_ctx, &UiEvent::Focus(true));

        let theme = Theme::DARK;
        let mut rec = PaintRecorder::new(theme);
        table.render(&mut rec);
        let base = theme.style(Role::TABLE, State::Normal).bg;
        assert!(rec.fills.iter().any(|fill| {
            fill.rect == table.viewport && fill.color == base && fill.radius == 5.0
        }));
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == table.viewport
                && stroke.color == Color::WHITE
                && stroke.width == 1.5
                && stroke.radius == 5.0
        }));
        let ring = theme.tokens().focus_ring;
        let ring_rect = Rect::new(
            table.viewport.x + ring.offset,
            table.viewport.y + ring.offset,
            table.viewport.w - ring.offset * 2.0,
            table.viewport.h - ring.offset * 2.0,
        );
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == ring_rect
                && stroke.color == ring.color
                && stroke.width == ring.width
                && (stroke.radius - (5.0 - ring.offset)).abs() < 0.001
        }));
    }

    #[test]
    fn set_rows_preserves_sort_and_drops_out_of_range_selection() {
        let mut t = sorted_table(vec![vec!["2".into()], vec!["1".into()]]);
        t.sort_by(0, SortOrder::Ascending);
        t.selected = Some(1);
        t.set_rows(vec![vec!["9".into()]]);
        assert_eq!(t.selected_index(), None, "越界选中被清空");
        assert_eq!(names(&mut t), vec!["9"], "新行沿用当前排序");
    }

    fn click_row(
        t: &mut Table,
        ctx: &mut EventCtx,
        display: usize,
        modifiers: Modifiers,
    ) -> EventResult {
        let row = t.display_row_rect(display);
        let pos = Pos::new(row.x + 4.0, row.y + row.h * 0.5);
        let down = t.event(
            ctx,
            &UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers,
            },
        );
        assert!(
            down.is_handled(),
            "行内左键按下必须建立可提交手势：{down:?}"
        );
        t.event(
            ctx,
            &UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers,
            },
        )
    }

    fn click_header(t: &mut Table, ctx: &mut EventCtx, x: f32) -> EventResult {
        let pos = Pos::new(x, HEADER_H * 0.5);
        let down = t.event(
            ctx,
            &UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(
            down.is_handled(),
            "可排序列标题按下必须建立可提交手势：{down:?}"
        );
        t.event(
            ctx,
            &UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        )
    }

    #[test]
    fn multi_select_api_replaces_toggles_and_validates_rows() {
        let mut t = sorted_table(vec![
            vec!["0".into()],
            vec!["1".into()],
            vec!["2".into()],
            vec!["3".into()],
        ]);
        assert!(t.set_multi_select(true));
        assert!(t.is_multi_select());
        assert!(t.select_many([0, 2]));
        assert_eq!(t.selected_index(), Some(0), "活动行取显示顺序第一行");
        assert_eq!(t.anchor_index(), Some(0));
        assert_eq!(t.selected_indices(), vec![0, 2]);
        assert_eq!(t.selection_len(), 2);
        assert!(t.is_selected(2) && !t.is_selected(1));

        assert!(
            !t.select_many([0, 9]),
            "越界下标必须整次拒绝，不能留下半套选择"
        );
        assert_eq!(t.selected_indices(), vec![0, 2], "失败调用不改变现有选择");

        assert!(t.select(Some(1)), "select() 始终是单选语义");
        assert_eq!(t.selected_indices(), vec![1]);
        assert!(t.clear_selection());
        assert_eq!(t.selected_index(), None);
        assert!(t.selected_indices().is_empty());

        assert!(t.select_many([0, 2]));
        assert!(t.set_multi_select(false));
        assert_eq!(t.selected_indices(), vec![0], "关闭多选时集合收缩到活动行");
        assert!(!t.set_multi_select(false), "重复关闭不应报告状态变化");
    }

    #[test]
    fn multi_select_pointer_modifiers_use_visible_sorted_order() {
        let mut t = sorted_table(vec![
            vec!["30".into()],
            vec!["10".into()],
            vec!["20".into()],
            vec!["40".into()],
        ]);
        assert!(t.set_multi_select(true));
        t.sort_by(0, SortOrder::Ascending);
        arrange(&mut t, 200.0, 300.0);
        assert_eq!(names(&mut t), vec!["10", "20", "30", "40"]);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 300.0));

        click_row(&mut t, &mut ctx, 0, Modifiers::default());
        assert_eq!(t.selected_index(), Some(1), "显示第 0 行是数据行 1");
        assert_eq!(t.selected_indices(), vec![1]);

        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        click_row(&mut t, &mut ctx, 2, shift);
        assert_eq!(
            t.selected_indices(),
            vec![0, 1, 2],
            "Shift 范围按显示顺序取，不按数据下标区间取"
        );
        assert_eq!(t.selected_index(), Some(0), "活动行移动到目标行");
        assert_eq!(t.anchor_index(), Some(1), "锚点保持第一次点击的数据行");

        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        click_row(&mut t, &mut ctx, 1, ctrl);
        assert_eq!(t.selected_indices(), vec![0, 1], "Ctrl 单击切换单行");
        assert_eq!(t.selected_index(), Some(2));
        click_row(&mut t, &mut ctx, 1, ctrl);
        assert_eq!(
            t.selected_indices(),
            vec![0, 1, 2],
            "再次 Ctrl 单击恢复该行"
        );

        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };
        click_row(&mut t, &mut ctx, 3, ctrl_shift);
        assert_eq!(
            t.selected_indices(),
            vec![0, 1, 2, 3],
            "Ctrl+Shift 把范围并进现有集合"
        );
    }

    #[test]
    fn multi_select_filtering_removes_hidden_rows_and_keeps_activity_valid() {
        let mut t = sorted_table(vec![
            vec!["0".into()],
            vec!["1".into()],
            vec!["2".into()],
            vec!["3".into()],
        ]);
        assert!(t.set_multi_select(true));
        assert!(t.select_many([0, 2, 3]));
        assert_eq!(t.selected_index(), Some(0));

        assert!(t.set_visible_rows([0, 2, 3]));
        assert_eq!(t.selected_indices(), vec![0, 2, 3]);
        assert!(t.set_row_visible(0, false));
        assert_eq!(
            t.selected_indices(),
            vec![2, 3],
            "被过滤掉的选中行必须从集合移除"
        );
        assert_eq!(
            t.selected_index(),
            Some(2),
            "活动行被隐藏时按显示顺序接管到仍可见的已选行"
        );

        assert!(t.clear_selection());
        assert!(t.select_many([2, 3]));
        assert!(t.set_rows(vec![vec!["9".into()]]));
        assert_eq!(
            t.selected_indices(),
            Vec::<usize>::new(),
            "数据刷新后越界选择必须清空"
        );
        assert_eq!(t.selected_index(), None);
    }

    #[test]
    fn multi_select_keyboard_space_select_all_and_shift_extension() {
        let mut t = sorted_table(vec![
            vec!["0".into()],
            vec!["1".into()],
            vec!["2".into()],
            vec!["3".into()],
        ]);
        assert!(t.set_multi_select(true));
        arrange(&mut t, 200.0, 300.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 300.0));
        let press = |t: &mut Table, ctx: &mut EventCtx, key, modifiers| {
            t.event(ctx, &UiEvent::Key { key, modifiers })
        };

        press(&mut t, &mut ctx, y901_ui::Key::Down, Modifiers::default());
        assert_eq!(t.selected_indices(), vec![0]);
        press(
            &mut t,
            &mut ctx,
            y901_ui::Key::Char(' '),
            Modifiers::default(),
        );
        assert!(
            t.selected_indices().is_empty(),
            "Space 应取消当前活动行的选择"
        );
        assert_eq!(
            t.selected_index(),
            Some(0),
            "取消选择不移动活动行（与桌面文件列表一致）"
        );
        press(
            &mut t,
            &mut ctx,
            y901_ui::Key::Char(' '),
            Modifiers::default(),
        );
        assert_eq!(t.selected_indices(), vec![0]);

        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        press(&mut t, &mut ctx, y901_ui::Key::Down, shift);
        assert_eq!(t.selected_indices(), vec![0, 1], "Shift+↓ 扩展可见范围");
        assert_eq!(t.anchor_index(), Some(0));

        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        press(&mut t, &mut ctx, y901_ui::Key::Char('a'), ctrl);
        assert_eq!(t.selected_indices(), vec![0, 1, 2, 3], "Ctrl+A 全选可见行");
        assert_eq!(t.selected_index(), Some(1), "全选不抢走当前活动行");
    }

    #[test]
    fn multi_select_semantics_and_command_payload_report_the_whole_set() {
        let mut t = sorted_table(vec![
            vec!["30".into()],
            vec!["10".into()],
            vec!["20".into()],
            vec!["40".into()],
        ]);
        assert!(t.set_multi_select(true));
        t = t.command(y901_ui::Command::app("picked", y901_ui::json::Json::Null));
        t.sort_by(0, SortOrder::Ascending);
        arrange(&mut t, 200.0, 300.0);
        assert_eq!(names(&mut t), vec!["10", "20", "30", "40"]);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 300.0));

        click_row(&mut t, &mut ctx, 0, Modifiers::default());
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.last() else {
            panic!("点击行必须发出选择命令");
        };
        assert_eq!(name, "picked");
        assert_eq!(
            args.dump(),
            r#"{"row":1,"rows":[1],"selected_count":1}"#,
            "单选命令用数据下标，而不是排序后的显示下标"
        );

        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        click_row(&mut t, &mut ctx, 2, ctrl);
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Ctrl 点击也必须发出选择命令");
        };
        assert_eq!(args.dump(), r#"{"row":0,"rows":[0,1],"selected_count":2}"#);

        click_row(&mut t, &mut ctx, 3, ctrl);
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Ctrl 追加也必须发出选择命令");
        };
        assert_eq!(
            args.dump(),
            r#"{"row":3,"rows":[0,1,3],"selected_count":3}"#,
            "rows 必须是完整、升序的数据下标集合，selected_count 与 rows.len() 一致"
        );

        let s = t.semantics();
        assert_eq!(
            s.state.get("selected_count").and_then(|v| v.as_f64()),
            Some(3.0)
        );
        assert_eq!(
            s.state.get("multi_select").and_then(|v| v.as_bool()),
            Some(true)
        );
        let children = t.a11y_virtual_children();
        for display in 0..4 {
            let id = format!("t#r{display}");
            let row = children
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("缺少行节点 {id}"));
            assert_eq!(
                row.semantics.selected,
                Some(display == 0 || display == 2 || display == 3),
                "行 {display} 的 selected 状态错误"
            );
        }

        click_row(&mut t, &mut ctx, 3, ctrl);
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Ctrl 取消也必须发出选择命令");
        };
        assert_eq!(
            args.dump(),
            r#"{"row":3,"rows":[0,1],"selected_count":2}"#,
            "取消后活动行可不在集合中，但 row 和 selected_count 仍必须与集合一致"
        );

        click_row(&mut t, &mut ctx, 2, ctrl);
        click_row(&mut t, &mut ctx, 0, ctrl);
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Ctrl 取消最后一行也必须发出选择命令");
        };
        assert_eq!(
            args.dump(),
            r#"{"row":1,"rows":[],"selected_count":0}"#,
            "选择集合为空时 selected_count 为 0，row 仍保留活动行"
        );
        assert_eq!(t.selected_index(), Some(1));
        assert!(t.selected_indices().is_empty());
    }

    #[test]
    fn table_state_roundtrip_preserves_single_and_multi_key_sort_order() {
        let rows = vec![
            vec!["x".into(), "2".into()],
            vec!["x".into(), "1".into()],
            vec!["a".into(), "9".into()],
            vec!["x".into(), "2".into()],
            vec!["a".into(), "8".into()],
        ];
        let mut source = Table::new("t")
            .column(TableColumn::fixed("group", 100.0))
            .column(TableColumn::fixed("size", 100.0));
        source.set_rows(rows.clone());

        assert!(source.set_sort_keys([(0, SortOrder::Ascending)]));
        source.ensure_order();
        let single_order = source.order.clone();
        let single_state = source.save_state().expect("table state");
        let mut single = Table::new("t")
            .column(TableColumn::fixed("group", 100.0))
            .column(TableColumn::fixed("size", 100.0));
        single.set_rows(rows.clone());
        single.restore_state(single_state);
        assert_eq!(single.sort_keys(), &[(0, SortOrder::Ascending)]);
        assert!(single.order_dirty, "恢复排序后必须让显示顺序失效");
        single.ensure_order();
        assert_eq!(single.order, single_order);

        assert!(source.set_sort_keys([(0, SortOrder::Ascending), (1, SortOrder::Descending)]));
        source.ensure_order();
        assert_eq!(source.order, vec![2, 4, 0, 3, 1]);
        let multi_order = source.order.clone();
        let multi_state = source.save_state().expect("table state");
        let mut multi = Table::new("t")
            .column(TableColumn::fixed("group", 100.0))
            .column(TableColumn::fixed("size", 100.0));
        multi.set_rows(rows);
        multi.restore_state(multi_state);
        assert_eq!(
            multi.sort_keys(),
            &[(0, SortOrder::Ascending), (1, SortOrder::Descending)]
        );
        multi.ensure_order();
        assert_eq!(multi.order, multi_order);
    }

    #[test]
    fn table_state_roundtrip_restores_widths_offset_and_active_column() {
        let rows = (0..20)
            .map(|i| vec![format!("r{i}"), i.to_string(), "x".into()])
            .collect::<Vec<_>>();
        let mut source = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .column(TableColumn::fixed("c", 100.0));
        source.set_rows(rows.clone());
        assert!(source.set_column_width(0, 130.0));
        assert!(source.set_column_width(2, 90.0));
        source.active_col = 2;
        arrange(&mut source, 360.0, 120.0);
        assert!(source.set_offset(73.0));

        let state = source.save_state().expect("table state");
        let mut restored = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .column(TableColumn::fixed("c", 100.0));
        restored.set_rows(rows);
        arrange(&mut restored, 360.0, 120.0);
        restored.last_ime_anchor = Some(Pos::new(1.0, 2.0));
        restored.restore_state(state);

        assert_eq!(restored.column_widths, vec![Some(130.0), None, Some(90.0)]);
        assert!((restored.offset - 73.0).abs() < 0.01);
        assert_eq!(restored.active_col_effective(), 2);
        assert!(
            restored.last_ime_anchor.is_none(),
            "恢复空间状态后必须使 IME 锚点缓存失效"
        );
        let widths = restored.column_widths();
        assert!((widths[0] - 130.0).abs() < 0.01);
        assert!((widths[2] - 90.0).abs() < 0.01);
    }

    #[test]
    fn table_state_restore_keeps_application_selection() {
        let rows = (0..5)
            .map(|i| vec![format!("r{i}"), i.to_string()])
            .collect::<Vec<_>>();
        let mut source = Table::new("t")
            .column(TableColumn::fixed("name", 100.0))
            .column(TableColumn::fixed("value", 100.0));
        source.set_rows(rows.clone());
        assert!(source.set_sort_keys([(1, SortOrder::Descending)]));
        assert!(source.set_column_width(0, 120.0));
        assert!(source.set_multi_select(true));
        assert!(source.select_many([0, 2]));

        let multi_state = source.save_state().expect("table state");
        let mut multi = Table::new("t")
            .column(TableColumn::fixed("name", 100.0))
            .column(TableColumn::fixed("value", 100.0));
        multi.set_rows(rows.clone());
        assert!(multi.set_multi_select(true));
        assert!(multi.select_many([1, 4]));
        let active = multi.selected_index();
        multi.restore_state(multi_state);
        assert_eq!(
            multi.selected_indices(),
            vec![1, 4],
            "restore 不得用旧快照改写应用层的新多选集合"
        );
        assert_eq!(multi.selected_index(), active);
        assert_eq!(multi.anchor_index(), active);
        assert!(multi.is_multi_select(), "配置必须来自新表");

        let single_state = source.save_state().expect("table state");
        let mut single = Table::new("t")
            .column(TableColumn::fixed("name", 100.0))
            .column(TableColumn::fixed("value", 100.0));
        single.set_rows(rows);
        single = single.selected(Some(3));
        single.restore_state(single_state);
        assert_eq!(single.selected_indices(), vec![3]);
        assert_eq!(single.selected_index(), Some(3));
        assert_eq!(single.anchor_index(), Some(3));
        assert!(!single.is_multi_select());
    }

    #[test]
    fn table_state_restore_sanitizes_changed_column_structure() {
        let rows = vec![
            vec!["b".into(), "2".into(), "x".into()],
            vec!["a".into(), "9".into(), "y".into()],
            vec!["a".into(), "1".into(), "z".into()],
        ];
        let mut source = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .column(TableColumn::fixed("c", 100.0));
        source.set_rows(rows.clone());
        assert!(source.set_sort_keys([(0, SortOrder::Ascending), (2, SortOrder::Descending)]));
        assert!(source.set_column_width(0, 120.0));
        assert!(source.set_column_width(2, 90.0));
        source.active_col = 2;
        arrange(&mut source, 300.0, 100.0);
        assert!(source.set_offset(10.0));

        let narrow_state = source.save_state().expect("table state");
        let mut narrow = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0));
        narrow.set_rows(rows.clone());
        arrange(&mut narrow, 300.0, 400.0);
        narrow.restore_state(narrow_state);
        assert_eq!(narrow.sort_keys(), &[(0, SortOrder::Ascending)]);
        assert_eq!(narrow.column_widths, vec![Some(120.0), None]);
        assert_eq!(narrow.active_col_effective(), 1);
        assert_eq!(narrow.offset, 0.0, "旧偏移必须夹到新表的最大滚动范围");
        narrow.ensure_order();

        let wide_state = source.save_state().expect("table state");
        let mut wide = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .column(TableColumn::fixed("c", 100.0))
            .column(TableColumn::fixed("d", 100.0));
        wide.set_rows(rows);
        arrange(&mut wide, 500.0, 400.0);
        wide.restore_state(wide_state);
        assert_eq!(
            wide.sort_keys(),
            &[(0, SortOrder::Ascending), (2, SortOrder::Descending)]
        );
        assert_eq!(
            wide.column_widths,
            vec![Some(120.0), None, Some(90.0), None]
        );
        assert_eq!(wide.active_col_effective(), 2);
    }

    #[test]
    fn table_state_roundtrip_continues_scrollbar_drag() {
        let rows = (0..20)
            .map(|index| vec![format!("row-{index}")])
            .collect::<Vec<_>>();
        let mut source = Table::new("t").column(TableColumn::fixed("c", 100.0));
        source.set_rows(rows.clone());
        arrange(&mut source, 200.0, 80.0);
        assert!(source.bar_visible);
        let start = Pos::new(
            source.bar_rect.x + source.bar_rect.w * 0.5,
            source.bar_rect.y + source.bar_rect.h * 0.35,
        );
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: start,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert!(source.bar_dragging);
        let state = source.save_state().expect("table state");

        let mut restored = Table::new("t").column(TableColumn::fixed("c", 100.0));
        restored.set_rows(rows);
        arrange(&mut restored, 200.0, 80.0);
        restored.restore_state(state);
        assert!(restored.bar_dragging, "活动滚动条拖拽必须随快照迁移");
        let before = restored.offset;
        let mut move_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(
                        restored.bar_rect.x + restored.bar_rect.w * 0.5,
                        restored.bar_rect.y + restored.bar_rect.h * 0.9,
                    ),
                }
            ),
            EventResult::Relayout
        );
        assert!(restored.offset > before, "恢复后的新表必须继续消费拖拽移动");

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 80.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(100.0, 70.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!restored.bar_dragging);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn table_state_roundtrip_continues_column_resize() {
        let mut source = Table::new("t")
            .column(TableColumn::flex("a"))
            .column(TableColumn::flex("b"))
            .row(vec!["a".into(), "b".into()]);
        arrange(&mut source, 200.0, 120.0);
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(100.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(source.resize_drag.is_some());
        let state = source.save_state().expect("table state");

        let mut restored = Table::new("t")
            .column(TableColumn::flex("a"))
            .column(TableColumn::flex("b"))
            .row(vec!["a".into(), "b".into()]);
        arrange(&mut restored, 200.0, 120.0);
        restored.restore_state(state);
        assert_eq!(
            restored.resize_drag.map(|drag| drag.boundary),
            Some(0),
            "列宽拖拽必须随快照迁移"
        );
        assert!(!restored.bar_dragging);
        assert!(restored.pressed.is_none());

        let mut move_ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(130.0, 10.0),
                }
            ),
            EventResult::Relayout
        );
        let columns = restored.column_layout();
        assert!((columns[0].1 - 130.0).abs() < 0.01);
        assert!((columns[1].1 - 70.0).abs() < 0.01);

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(130.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(restored.resize_drag.is_none());
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn table_state_roundtrip_preserves_header_press_for_click_commit() {
        let mut source = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["b".into(), "2".into()])
            .row(vec!["a".into(), "1".into()]);
        arrange(&mut source, 240.0, 120.0);
        let mut down_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(50.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(source.pressed, Some(TablePressTarget::Header { column: 0 }));
        let state = source.save_state().expect("table state");

        let mut restored = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["b".into(), "2".into()])
            .row(vec!["a".into(), "1".into()]);
        arrange(&mut restored, 240.0, 120.0);
        restored.restore_state(state);
        assert_eq!(
            restored.pressed,
            Some(TablePressTarget::Header { column: 0 })
        );

        let mut up_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(50.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(restored.sort_state(), Some((0, SortOrder::Ascending)));
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn table_state_restore_sanitizes_interaction_targets() {
        let mut table = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["a".into(), "b".into()]);
        arrange(&mut table, 200.0, 120.0);

        table.restore_state(Box::new(TableSnapshot {
            sort_keys: Vec::new(),
            column_widths: Vec::new(),
            offset: 0.0,
            active_col: 0,
            bar_dragging: true,
            resize_drag: Some(ColumnResize {
                boundary: 1,
                start_x: 0.0,
                left_width: 50.0,
                right_width: 50.0,
                moved: false,
            }),
            pressed: Some(TablePressTarget::Row {
                row: 9,
                column: Some(4),
            }),
        }));
        assert!(table.resize_drag.is_none(), "越界列边界的拖拽记录必须丢弃");
        assert!(table.bar_dragging);
        assert!(
            table.pressed.is_none(),
            "活动滚动条拖拽期间不得保留按压目标"
        );

        table.restore_state(Box::new(TableSnapshot {
            sort_keys: Vec::new(),
            column_widths: Vec::new(),
            offset: 0.0,
            active_col: 0,
            bar_dragging: true,
            resize_drag: Some(ColumnResize {
                boundary: 0,
                start_x: 0.0,
                left_width: 50.0,
                right_width: 50.0,
                moved: false,
            }),
            pressed: Some(TablePressTarget::Header { column: 0 }),
        }));
        assert!(table.resize_drag.is_some());
        assert!(!table.bar_dragging, "列宽拖拽与滚动条拖拽必须互斥");
        assert!(table.pressed.is_none());
    }

    #[test]
    fn table_state_restore_ignores_wrong_type() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0));
        t.set_rows(
            (0..10)
                .map(|i| vec![format!("r{i}"), i.to_string()])
                .collect(),
        );
        assert!(t.set_sort_keys([(1, SortOrder::Ascending)]));
        assert!(t.set_column_width(0, 130.0));
        arrange(&mut t, 240.0, 100.0);
        assert!(t.set_offset(7.0));
        t.active_col = 1;
        t.last_ime_anchor = Some(Pos::new(3.0, 4.0));

        let sort_keys = t.sort_keys().to_vec();
        let column_widths = t.column_widths.clone();
        let offset = t.offset;
        let active_col = t.active_col;
        let ime_anchor = t.last_ime_anchor;
        t.restore_state(Box::new(7u32));

        assert_eq!(t.sort_keys(), sort_keys.as_slice());
        assert_eq!(t.column_widths, column_widths);
        assert_eq!(t.offset, offset);
        assert_eq!(t.active_col, active_col);
        assert_eq!(t.last_ime_anchor, ime_anchor);
    }

    fn editable_table(rows: Vec<Vec<String>>) -> Table {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("name", 120.0))
            .column(TableColumn::fixed("value", 120.0))
            .editable(true)
            .edit_command(y901_ui::Command::app("edited", y901_ui::json::Json::Null));
        t.set_rows(rows);
        t
    }

    fn ui_tree_with_table(table: Table) -> UiTree {
        let mut tree = UiTree::new(Box::new(table));
        tree.layout(Size::new(300.0, 160.0), &Metrics);
        tree.set_focus(Some("t".to_string()))
            .expect("Table 应能成为焦点节点");
        tree
    }

    fn table_mut(tree: &mut UiTree) -> &mut Table {
        tree.find_mut("t")
            .and_then(|widget| widget.as_any_mut())
            .and_then(|widget| widget.downcast_mut::<Table>())
            .expect("树中应存在 Table")
    }

    fn ui_tree_with_table_and_button(table: Table) -> UiTree {
        let mut tree = UiTree::new(Box::new(
            y901_ui::Flex::column("root")
                .push(Box::new(table))
                .push(Box::new(crate::Button::new("after", "后一项"))),
        ));
        tree.layout(Size::new(300.0, 200.0), &Metrics);
        tree.set_focus(Some("t".to_string()))
            .expect("Table 应能成为焦点节点");
        tree
    }

    fn table_cell_center(tree: &mut UiTree, display: usize, column: usize) -> Pos {
        let table = table_mut(tree);
        let row = table.display_row_rect(display);
        let (x, width) = table.column_layout()[column];
        Pos::new(x + width * 0.5, row.y + row.h * 0.5)
    }

    fn left_click(tree: &mut UiTree, pos: Pos) -> EventResult {
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        tree.dispatch(&UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        })
    }

    fn percent_column(title: &str, percent: f32) -> TableColumn {
        let mut column = TableColumn::flex(title);
        column.width = Dimension::Percent(percent);
        column
    }

    fn header_sort_state(t: &Table) -> String {
        let row = t
            .a11y_virtual_children()
            .into_iter()
            .next()
            .expect("应导出表头行");
        let header = row.children.into_iter().next().expect("应导出列标题");
        header
            .semantics
            .state
            .get("sort")
            .and_then(|value| value.as_str())
            .expect("列标题应报告排序状态")
            .to_string()
    }

    fn select_cell(t: &mut Table, row: usize, column: usize) {
        assert!(t.select(Some(row)));
        t.active_col = column;
    }

    fn edit_text(t: &mut Table, ctx: &mut EventCtx, text: &str) -> EventResult {
        t.event(ctx, &UiEvent::Text(text.to_string()))
    }

    fn edit_key(
        t: &mut Table,
        ctx: &mut EventCtx,
        key: y901_ui::Key,
        modifiers: Modifiers,
    ) -> EventResult {
        t.event(ctx, &UiEvent::Key { key, modifiers })
    }

    fn edit_key_repeat(
        t: &mut Table,
        ctx: &mut EventCtx,
        key: y901_ui::Key,
        modifiers: Modifiers,
    ) -> EventResult {
        t.event(ctx, &UiEvent::KeyRepeat { key, modifiers })
    }

    #[test]
    fn editing_defaults_off_and_preserves_enter_sort() {
        let mut t = sorted_table(vec![vec!["b".into()], vec!["a".into()]]);
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));

        assert!(!t.is_editable());
        assert_eq!(
            edit_text(&mut t, &mut ctx, "x"),
            EventResult::Ignored,
            "默认表格不接收直接输入"
        );
        assert!(!t.begin_cell_edit(0, 0));
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default()),
            EventResult::Relayout
        );
        assert_eq!(t.sort_state(), Some((0, SortOrder::Ascending)));
        assert!(!t.is_editing(), "默认 Enter 仍只执行原有排序行为");
    }

    #[test]
    fn enter_starts_editing_selected_cell() {
        let mut t = editable_table(vec![
            vec!["zero".into(), "one".into()],
            vec!["two".into(), "three".into()],
        ]);
        select_cell(&mut t, 1, 1);
        arrange(&mut t, 300.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 160.0));

        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default()),
            EventResult::Redraw
        );
        assert_eq!(t.editing_cell(), Some((1, 1)));
        assert_eq!(t.editing_text(), Some("three"));
        assert_eq!(t.editing_cursor(), Some(5));
        assert_eq!(t.rows[1][1], "three", "开始编辑不能提前改数据");
    }

    #[test]
    fn f2_starts_editing_selected_cell() {
        let mut t = editable_table(vec![vec!["zero".into(), "one".into()]]);
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        assert_eq!(
            edit_key(
                &mut t,
                &mut ctx,
                y901_ui::Key::Function(2),
                Modifiers::default()
            ),
            EventResult::Redraw
        );
        assert_eq!(t.editing_cell(), Some((0, 0)));
        assert_eq!(t.editing_text(), Some("zero"));
    }

    #[test]
    fn direct_text_starts_replace_edit_then_inserts() {
        let mut t = editable_table(vec![vec!["name".into(), "old".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        assert_eq!(edit_text(&mut t, &mut ctx, "X"), EventResult::Redraw);
        assert_eq!(t.editing_cell(), Some((0, 1)));
        assert_eq!(t.editing_text(), Some("X"), "直接键入从新值开始");
        assert_eq!(t.rows[0][1], "old", "提交前 rows 不变");

        assert_eq!(edit_text(&mut t, &mut ctx, "Y"), EventResult::Redraw);
        assert_eq!(t.editing_text(), Some("XY"));
        assert_eq!(t.rows[0][1], "old");
    }

    #[test]
    fn compose_updates_only_preedit_and_text_commits_buffer() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        assert!(t.begin_cell_edit(0, 1));
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        t.event(&mut ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(t.editing_preedit(), Some("ni"));
        assert_eq!(t.editing_text(), Some("one"));
        assert_eq!(t.rows[0][1], "one", "preedit 不得写入 rows");

        t.event(&mut ctx, &UiEvent::Text("你".into()));
        assert_eq!(t.editing_preedit(), Some(""));
        assert_eq!(t.editing_text(), Some("one你"));
        assert_eq!(t.rows[0][1], "one", "Text 先留在编辑缓冲");

        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());
        assert_eq!(t.rows[0][1], "one你");
        assert!(!t.is_editing());
    }

    #[test]
    fn cell_edit_normalizes_every_single_line_text_entry() {
        let mut t = editable_table(vec![vec!["name".into(), "old".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        assert!(t.begin_cell_edit(0, 1));
        assert!(t.set_editing_text("a\u{0085}b"));
        assert_eq!(t.editing_text(), Some("a b"));
        assert_eq!(t.editing_cursor(), Some(3), "光标必须按归一化后的字节数走");

        t.event(&mut ctx, &UiEvent::Compose("组\u{2028}字".into()));
        assert_eq!(t.editing_preedit(), Some("组 字"));
        assert_eq!(
            t.editing_text(),
            Some("a b"),
            "Compose 只能改预编辑串且也必须单行化"
        );

        t.event(&mut ctx, &UiEvent::Text("c\u{001C}d".into()));
        assert_eq!(t.editing_text(), Some("a bc d"));
        assert_eq!(t.editing_preedit(), Some(""));

        assert_eq!(edit_text(&mut t, &mut ctx, "e\r\nf"), EventResult::Redraw);
        assert_eq!(t.editing_text(), Some("a bc de f"));
        assert!(!t
            .editing_text()
            .unwrap()
            .chars()
            .any(|ch| matches!(ch, '\r' | '\n' | '\u{0085}')));
    }

    #[test]
    fn clicking_another_cell_commits_the_current_edit_before_switching() {
        let mut tree =
            ui_tree_with_table(editable_table(vec![vec!["left".into(), "right".into()]]));
        {
            let table = table_mut(&mut tree);
            assert!(table.begin_cell_edit(0, 0));
            assert!(table.set_editing_text("committed"));
        }

        let pos = table_cell_center(&mut tree, 0, 1);
        let _ = left_click(&mut tree, pos);
        {
            let table = table_mut(&mut tree);
            assert_eq!(table.rows[0][0], "committed");
            assert!(!table.is_editing(), "切换单元格前必须先提交旧编辑");
            assert_eq!(table.selected_index(), Some(0));
            assert_eq!(table.active_col_effective(), 1);
        }

        let _ = tree.dispatch(&UiEvent::Text("right-edit".into()));
        let _ = tree.dispatch(&UiEvent::Key {
            key: y901_ui::Key::Enter,
            modifiers: Modifiers::default(),
        });
        let table = table_mut(&mut tree);
        assert_eq!(table.rows[0][0], "committed", "旧格不得再接收后续输入");
        assert_eq!(table.rows[0][1], "right-edit");
    }

    #[test]
    fn clicking_another_cell_keeps_edit_when_validation_fails() {
        let mut t =
            editable_table(vec![vec!["left".into(), "right".into()]]).cell_validator(|value| {
                if value == "invalid" {
                    Err("保留当前编辑".into())
                } else {
                    Ok(())
                }
            });
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 300.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 120.0));
        assert!(t.begin_cell_edit(0, 0));
        assert!(t.set_editing_text("invalid"));

        let row = t.display_row_rect(0);
        let (x, width) = t.column_layout()[1];
        let pos = Pos::new(x + width * 0.5, row.y + row.h * 0.5);
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );

        assert!(t.is_editing(), "验证失败时不得退出旧格编辑态");
        assert_eq!(t.editing_cell(), Some((0, 0)));
        assert_eq!(t.selected_index(), Some(0));
        assert_eq!(t.active_col_effective(), 0);
        assert_eq!(t.edit_error(), Some("保留当前编辑"));
        assert_eq!(t.rows[0][0], "left");
        assert!(
            !ctx.commands.iter().any(|command| matches!(
                command,
                y901_ui::Command::App { name, .. } if name == "edited"
            )),
            "验证失败不得发提交命令"
        );
    }

    #[test]
    fn ime_anchor_tracks_cell_caret_after_render() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        assert!(t.begin_cell_edit(0, 1));

        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let end = t.ime_anchor().expect("编辑单元格渲染后必须发布 IME 锚点");

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Home, Modifiers::default());
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let home = t.ime_anchor().expect("光标移到行首后仍应发布 IME 锚点");
        assert!(
            home.x < end.x,
            "IME 锚点必须跟随单元格插入符：home={} end={}",
            home.x,
            end.x
        );

        edit_key(&mut t, &mut ctx, y901_ui::Key::Escape, Modifiers::default());
        assert!(t.ime_anchor().is_none(), "退出编辑后不得残留旧锚点");
        assert!(t.begin_cell_edit(0, 0));
        assert!(
            t.ime_anchor().is_none(),
            "新编辑单元格在重新渲染前不得复用旧单元格锚点"
        );
    }

    #[test]
    fn ime_anchor_invalidates_on_edit_navigation_scroll_and_sort() {
        let rows = (0..20)
            .map(|i| vec![format!("r{i:02}"), format!("v{i:02}")])
            .collect();
        let mut t = editable_table(rows);
        arrange(&mut t, 300.0, 120.0);
        select_cell(&mut t, 0, 1);
        assert!(t.begin_cell_edit(0, 1));

        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let initial = t.ime_anchor().expect("首次渲染必须发布 IME 锚点");

        assert!(t.set_editing_text("changed"));
        assert!(
            t.ime_anchor().is_none(),
            "程序化改文本后、重渲染前不得返回旧插入符坐标"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert!(t.ime_anchor().is_some());

        let mut ctx = EventCtx::new(None, Size::new(300.0, 120.0));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Home, Modifiers::default());
        assert!(
            t.ime_anchor().is_none(),
            "移动编辑光标后、重渲染前不得返回旧插入符坐标"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert!(t.ime_anchor().is_some());

        assert!(t.set_offset(4.0), "测试表格必须有可滚动空间");
        assert!(
            t.ime_anchor().is_none(),
            "滚动后、重渲染前不得返回旧单元格坐标"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let scrolled = t.ime_anchor().expect("编辑行仍在视口内时必须重建锚点");
        assert!(
            scrolled.y < initial.y,
            "锚点必须随滚动上移：initial={} scrolled={}",
            initial.y,
            scrolled.y
        );

        assert!(t.sort_by(0, SortOrder::Ascending));
        assert!(
            t.ime_anchor().is_none(),
            "排序改变显示位置后、重渲染前不得复用旧锚点"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let rendered_anchor = t.ime_anchor().expect("排序重绘后必须发布 IME 锚点");

        let mut ctx = EventCtx::new(None, Size::new(300.0, 120.0));
        t.event(&mut ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(
            ctx.ime_candidate,
            Some(rendered_anchor),
            "组字事件必须复用渲染确认过的插入符锚点"
        );
        let column_left = t.column_layout()[1].0;
        assert!(
            ctx.ime_candidate.expect("候选锚点").x > column_left,
            "候选窗不得先跳到单元格左边缘"
        );
        assert!(
            t.ime_anchor().is_none(),
            "组字串变化后不得把系统候选窗继续钉在旧插入符"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert!(t.ime_anchor().is_some());
        t.event(&mut ctx, &UiEvent::Focus(false));
        assert!(t.ime_anchor().is_none(), "失焦清空组字串后不得保留旧锚点");
    }

    #[test]
    fn ime_caret_rect_matches_anchor_and_fails_closed_across_edit_states() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        arrange(&mut t, 300.0, 100.0);
        select_cell(&mut t, 0, 1);
        assert!(t.begin_cell_edit(0, 1));
        assert!(
            Widget::ime_caret_rect(&t).is_none(),
            "首次渲染前不得发明 caret 矩形"
        );

        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let anchor = Widget::ime_anchor(&t).expect("编辑单元格渲染后必须发布锚点");
        let initial = Widget::ime_caret_rect(&t).expect("编辑单元格渲染后必须发布矩形");
        assert!(initial.x.is_finite() && initial.y.is_finite());
        assert_eq!(initial.x, anchor.x);
        assert_eq!(initial.bottom(), anchor.y);
        assert_eq!((initial.w, initial.h), (1.5, 24.0));

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Home, Modifiers::default());
        assert!(Widget::ime_anchor(&t).is_none());
        assert!(
            Widget::ime_caret_rect(&t).is_none(),
            "移动插入符后、重渲染前不得复用旧矩形"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let home = Widget::ime_caret_rect(&t).expect("Home 后应重建 caret 矩形");
        let home_anchor = Widget::ime_anchor(&t).expect("Home 后应重建锚点");
        assert!(home.x < initial.x);
        assert_eq!(home.x, home_anchor.x);
        assert_eq!(home.bottom(), home_anchor.y);

        assert_eq!(
            t.event(&mut ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert!(Widget::ime_caret_rect(&t).is_none());
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        let composing = Widget::ime_caret_rect(&t).expect("活动组合态仍应发布几何矩形");
        let composing_anchor = Widget::ime_anchor(&t).expect("活动组合态仍应发布锚点");
        assert_eq!(composing.x, composing_anchor.x);
        assert_eq!(composing.bottom(), composing_anchor.y);

        assert!(t.set_disabled(true));
        assert!(Widget::ime_anchor(&t).is_none());
        assert!(Widget::ime_caret_rect(&t).is_none());
        assert!(t.set_disabled(false));
        assert!(
            Widget::ime_caret_rect(&t).is_none() && Widget::ime_anchor(&t).is_none(),
            "重新启用后、重渲染前不得复活禁用前的旧坐标"
        );
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert!(Widget::ime_caret_rect(&t).is_some());
        assert!(Widget::ime_anchor(&t).is_some());
    }

    #[test]
    fn ime_surrounding_snapshot_is_revisioned_bounded_and_fail_closed() {
        let mut t = editable_table(vec![vec!["e\u{0301}x".into(), "two".into()]]);
        arrange(&mut t, 300.0, 100.0);
        select_cell(&mut t, 0, 0);
        assert!(t.begin_cell_edit(0, 0));
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING
            .with_caret_rect(true)
            .with_delete_surrounding_text(true);

        let initial = Widget::ime_text_store_snapshot(&t, capabilities)
            .expect("编辑单元格应导出完整 surrounding 快照");
        assert_eq!(initial.revision(), t.text_store_revision);
        assert_eq!(initial.text(), "e\u{0301}x");
        assert_eq!(initial.window_start(), 0);
        assert_eq!(initial.window_end(), 4);
        assert_eq!(initial.document_len(), 4);
        assert_eq!(initial.selection(), DocumentSelection::new(4, 4));
        assert!(initial.is_editable());
        assert!(initial.is_full_document());
        assert_eq!(initial.capabilities(), capabilities);

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Home, Modifiers::default());
        let moved =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("光标移动后仍应导出快照");
        assert!(moved.revision() > initial.revision());
        assert_eq!(moved.text(), "e\u{0301}x");
        assert_eq!(moved.selection(), DocumentSelection::new(0, 0));

        assert_eq!(
            t.event(&mut ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert!(
            Widget::ime_text_store_snapshot(&t, capabilities).is_none(),
            "活动组合态不得伪装成已提交正文快照"
        );
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Compose(String::new())),
            EventResult::Redraw
        );
        let after_compose =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("取消组合后必须恢复只读快照");
        assert_eq!(
            after_compose.revision(),
            moved.revision(),
            "preedit lifecycle must not advance the committed revision"
        );
        assert!(after_compose.is_full_document());

        assert_eq!(
            t.event(&mut ctx, &UiEvent::Text("你".into())),
            EventResult::Redraw
        );
        let inserted =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("提交文本后应导出新快照");
        assert!(inserted.revision() > after_compose.revision());
        assert_eq!(inserted.text(), "你e\u{0301}x");
        assert_eq!(inserted.selection(), DocumentSelection::new(3, 3));

        let text = format!("{}e\u{0301}x{}", "a".repeat(600), "b".repeat(600));
        assert!(t.set_editing_text(&text));
        let bounded = Widget::ime_text_store_snapshot(&t, capabilities)
            .expect("长文本应返回包含插入符的有界窗口");
        assert!(!bounded.is_full_document());
        assert!(bounded.text().len() <= crate::text_input::IME_SURROUNDING_MAX_BYTES);
        assert_eq!(bounded.document_len(), text.len());
        assert_eq!(bounded.window_end(), text.len());
        assert_eq!(
            bounded.selection(),
            DocumentSelection::new(text.len(), text.len())
        );
        assert_eq!(
            y901_ui::snap(&text, bounded.window_start()),
            bounded.window_start()
        );

        t.event(&mut ctx, &UiEvent::Compose("组字".into()));
        let before_disable = t.text_store_revision;
        assert!(t.set_disabled(true));
        assert!(Widget::ime_text_store_snapshot(&t, capabilities).is_none());
        assert!(t.text_store_revision > before_disable);
        assert!(t.set_disabled(false));
        let after_disable = Widget::ime_text_store_snapshot(&t, capabilities)
            .expect("重新启用后必须导出不含旧组合态的正文");
        assert_eq!(after_disable.revision(), t.text_store_revision);

        t.cancel_cell_edit();
        assert!(Widget::ime_text_store_snapshot(&t, capabilities).is_none());
    }

    #[test]
    fn ime_delete_surrounding_text_updates_cell_buffer_and_rejects_stale_requests() {
        let mut t = editable_table(vec![vec!["a中e\u{0301}x".into(), "two".into()]]);
        arrange(&mut t, 300.0, 100.0);
        select_cell(&mut t, 0, 0);
        assert!(t.begin_cell_edit(0, 0));
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = t.text_store_revision;
        let snapshot = Widget::ime_text_store_snapshot(&t, capabilities)
            .expect("editing cell must expose a writable snapshot");
        let request = y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, 41, 1, 0)
            .expect("delete trailing x");

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            t.event(&mut ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored,
            "未聚焦的表格不得接受直接投递的 IME 写回"
        );
        assert_eq!(t.editing_text(), Some("a中e\u{0301}x"));
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(
            t.event(&mut ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Redraw
        );
        assert_eq!(t.editing_text(), Some("a中e\u{0301}"));
        assert_eq!(t.editing_cursor(), Some(snapshot.selection().cursor() - 1));
        assert!(t.text_store_revision > revision);

        let before_stale = t.editing_text().map(str::to_owned);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored
        );
        assert_eq!(t.editing_text().map(str::to_owned), before_stale);

        let next =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("fresh snapshot after delete");
        let delete_cluster = y901_ui::TextStoreDeleteRequest::from_wayland(&next, 42, 3, 0)
            .expect("delete full combining cluster");
        assert_eq!(
            t.event(&mut ctx, &UiEvent::DeleteSurroundingText(delete_cluster)),
            EventResult::Redraw
        );
        assert_eq!(t.editing_text(), Some("a中"));
        assert_eq!(t.editing_cursor(), Some(4));

        let before_focus_loss = t.editing_text().map(str::to_owned);
        let unfocused_snapshot =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("snapshot before focus loss");
        let during_unfocused =
            y901_ui::TextStoreDeleteRequest::from_wayland(&unfocused_snapshot, 43, 3, 0)
                .expect("delete 中 while the revision is still current");
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert_eq!(
            t.event(&mut ctx, &UiEvent::DeleteSurroundingText(during_unfocused)),
            EventResult::Ignored
        );
        assert_eq!(t.editing_text().map(str::to_owned), before_focus_loss);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );

        let before_compose = t.editing_text().map(str::to_owned);
        let fresh =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("snapshot before composition");
        let stale_after_compose = y901_ui::TextStoreDeleteRequest::from_wayland(&fresh, 44, 3, 0)
            .expect("delete 中 against pre-composition revision");
        let revision_before_composition = t.text_store_revision;
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(
            t.text_store_revision, revision_before_composition,
            "preedit lifecycle must not advance the committed revision"
        );
        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::DeleteSurroundingText(stale_after_compose)
            ),
            EventResult::Redraw
        );
        assert_ne!(t.editing_text().map(str::to_owned), before_compose);
        assert_eq!(t.editing_text(), Some("a"));
        assert_eq!(t.editing_cursor(), Some(1));
        assert_eq!(t.editing_preedit(), Some(""));
        assert!(t.text_store_revision > revision_before_composition);
    }

    #[test]
    fn ime_replace_text_range_updates_cell_buffer_and_fails_closed_when_invalid() {
        let mut t = editable_table(vec![vec!["a中e\u{0301}x".into(), "two".into()]]);
        arrange(&mut t, 300.0, 100.0);
        select_cell(&mut t, 0, 0);
        assert!(t.begin_cell_edit(0, 0));
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = t.text_store_revision;
        let snapshot = Widget::ime_text_store_snapshot(&t, capabilities)
            .expect("editing cell must expose a writable snapshot");
        let request = y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, 41, 1..4, "文")
            .expect("replace a complete CJK cluster");

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Ignored,
            "未聚焦的表格不得接受直接投递的 IME 写回"
        );
        assert_eq!(t.editing_text(), Some("a中e\u{0301}x"));
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Redraw
        );
        assert_eq!(t.editing_text(), Some("a文e\u{0301}x"));
        assert_eq!(t.editing_cursor(), Some(8));
        assert!(t.text_store_revision > revision);

        let before_stale = t.editing_text().map(str::to_owned);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(request)),
            EventResult::Ignored
        );
        assert_eq!(t.editing_text().map(str::to_owned), before_stale);

        let fresh = Widget::ime_text_store_snapshot(&t, capabilities)
            .expect("fresh snapshot after replace");
        let newline = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 42, 0..1, "\n")
            .expect("request is range-valid; single-line cell must reject it");
        let before_invalid = t.text_store_revision;
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(newline)),
            EventResult::Ignored
        );
        assert_eq!(t.editing_text().map(str::to_owned), before_stale);
        assert_eq!(t.text_store_revision, before_invalid);

        let cluster = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 43, 4..7, "好")
            .expect("replace combining cluster");
        let revision_before_compose = t.text_store_revision;
        assert_eq!(
            t.event(&mut ctx, &UiEvent::Compose("ni".into())),
            EventResult::Redraw
        );
        assert_eq!(t.text_store_revision, revision_before_compose);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(cluster)),
            EventResult::Redraw
        );
        assert_eq!(t.editing_text(), Some("a文好x"));
        assert_eq!(t.editing_cursor(), Some(8));
        assert_eq!(t.editing_preedit(), Some(""));
        assert!(t.text_store_revision > revision_before_compose);

        let insert_snapshot =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("snapshot before insertion");
        let insert =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&insert_snapshot, 44, 8..8, "中")
                .expect("insert at the collapsed caret");
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(insert)),
            EventResult::Redraw
        );
        assert_eq!(t.editing_text(), Some("a文好x中"));
        assert_eq!(t.editing_cursor(), Some(11));

        let delete_snapshot =
            Widget::ime_text_store_snapshot(&t, capabilities).expect("snapshot before deletion");
        let delete =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&delete_snapshot, 45, 7..11, "")
                .expect("delete x and trailing CJK scalar");
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(delete)),
            EventResult::Redraw
        );
        assert_eq!(t.editing_text(), Some("a文好"));
        assert_eq!(t.editing_cursor(), Some(7));

        t.cancel_cell_edit();
        let non_editing =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&delete_snapshot, 46, 0..1, "z")
                .expect("range remains structurally valid");
        assert_eq!(
            t.event(&mut ctx, &UiEvent::ReplaceTextRange(non_editing)),
            EventResult::Ignored,
            "non-editing tables must reject direct IME replacement"
        );
    }

    #[test]
    fn real_tree_exposes_table_ime_rect_and_surrounding_snapshot() {
        let mut tree = ui_tree_with_table(editable_table(vec![vec![
            "e\u{0301}x".into(),
            "two".into(),
        ]]));
        let table = table_mut(&mut tree);
        assert!(table.begin_cell_edit(0, 0));
        let revision = table.text_store_revision;
        let mut recorder = RectRecorder::default();
        tree.render(&mut recorder);

        let anchor = tree
            .focused_ime_anchor()
            .expect("焦点表格渲染后必须发布锚点");
        let rect = tree
            .focused_ime_caret_rect()
            .expect("焦点表格渲染后必须发布完整 caret 矩形");
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);

        let snapshot = tree
            .focused_ime_text_store_snapshot(TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .expect("焦点表格必须导出只读快照");
        assert_eq!(snapshot.text(), "e\u{0301}x");
        assert_eq!(snapshot.selection(), DocumentSelection::new(4, 4));
        assert_eq!(snapshot.revision(), revision);
    }

    #[test]
    fn ime_text_commit_and_blur_clear_tree_pending_candidate() {
        let mut tree = ui_tree_with_table(editable_table(vec![vec!["name".into(), "one".into()]]));
        {
            let table = table_mut(&mut tree);
            assert!(table.begin_cell_edit(0, 1));
        }
        let mut recorder = RectRecorder::default();
        tree.render(&mut recorder);

        tree.dispatch(&UiEvent::Compose("ni".into()));
        assert!(
            tree.take_pending_ime().is_some(),
            "组字事件必须产生候选窗请求"
        );
        tree.dispatch(&UiEvent::Compose("ni".into()));
        tree.dispatch(&UiEvent::Text("你".into()));
        assert_eq!(
            tree.take_pending_ime(),
            None,
            "提交单元格文本后必须清掉提交前的候选窗坐标"
        );

        let mut recorder = RectRecorder::default();
        tree.render(&mut recorder);
        tree.dispatch(&UiEvent::Compose("ma".into()));
        assert!(
            tree.take_pending_ime().is_some(),
            "再次组字必须产生候选窗请求"
        );

        let mut recorder = RectRecorder::default();
        tree.render(&mut recorder);
        tree.dispatch(&UiEvent::Compose("mb".into()));
        tree.dispatch(&UiEvent::Focus(false));
        assert_eq!(
            tree.take_pending_ime(),
            None,
            "失焦后必须清掉尚未消费的候选窗坐标"
        );
        assert!(
            table_mut(&mut tree).ime_anchor().is_none(),
            "失焦后不得继续返回旧插入符锚点"
        );
    }

    #[test]
    fn escape_cancels_without_writing_rows() {
        let mut t = editable_table(vec![vec!["name".into(), "old".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        edit_text(&mut t, &mut ctx, "discard");
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Escape, Modifiers::default()),
            EventResult::Redraw
        );
        assert!(!t.is_editing());
        assert_eq!(t.editing_text(), None);
        assert_eq!(t.rows[0][1], "old");
        assert!(ctx.commands.is_empty(), "取消不发提交命令");
    }

    #[test]
    fn enter_commit_updates_rows_and_emits_exact_command_args() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        edit_text(&mut t, &mut ctx, "two");
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default()),
            EventResult::Relayout
        );
        assert_eq!(t.rows[0][1], "two");
        assert!(!t.is_editing());
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.last() else {
            panic!("成功提交必须发 edit_command");
        };
        assert_eq!(name, "edited");
        assert_eq!(args.get("row").and_then(|v| v.as_f64()), Some(0.0));
        assert_eq!(args.get("column").and_then(|v| v.as_f64()), Some(1.0));
        assert_eq!(args.get("old").and_then(|v| v.as_str()), Some("one"));
        assert_eq!(args.get("new").and_then(|v| v.as_str()), Some("two"));
        assert!(args.get("rows").is_none(), "编辑命令 args 不得携带选择集合");
    }

    #[test]
    fn validator_failure_keeps_buffer_error_and_rows() {
        let mut t =
            editable_table(vec![vec!["name".into(), "one".into()]]).cell_validator(|value| {
                if value == "bad" {
                    Err("不能使用 bad".into())
                } else {
                    Ok(())
                }
            });
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        edit_text(&mut t, &mut ctx, "bad");
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default()),
            EventResult::Redraw
        );
        assert!(t.is_editing());
        assert_eq!(t.editing_text(), Some("bad"));
        assert_eq!(t.edit_error(), Some("不能使用 bad"));
        assert_eq!(t.rows[0][1], "one");
        assert!(ctx.commands.is_empty(), "验证失败不得发命令");
    }

    #[test]
    fn failed_tab_does_not_move_or_drop_input() {
        let mut t = editable_table(vec![
            vec!["a".into(), "one".into()],
            vec!["b".into(), "two".into()],
        ])
        .cell_validator(|_| Err("保留".into()));
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 160.0));

        edit_text(&mut t, &mut ctx, "keep");
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Tab, Modifiers::default()),
            EventResult::Redraw
        );
        assert_eq!(t.editing_cell(), Some((0, 1)));
        assert_eq!(t.selected_index(), Some(0));
        assert_eq!(t.active_col_effective(), 1);
        assert_eq!(t.editing_text(), Some("keep"));
        assert_eq!(t.edit_error(), Some("保留"));
        assert_eq!(t.rows[0][1], "one");
    }

    #[test]
    fn successful_tab_commits_then_moves_forward() {
        let mut t = editable_table(vec![
            vec!["a".into(), "one".into()],
            vec!["b".into(), "two".into()],
        ]);
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 300.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 160.0));

        edit_text(&mut t, &mut ctx, "A");
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Tab, Modifiers::default()),
            EventResult::Relayout
        );
        assert_eq!(t.rows[0][0], "A");
        assert!(t.is_editing(), "Tab 提交后应直接进入下一格编辑");
        assert_eq!(t.editing_cell(), Some((0, 1)));
        assert_eq!(t.editing_text(), Some("one"));
        assert_eq!(t.selected_index(), Some(0));
        assert_eq!(t.active_col_effective(), 1);
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Tab 提交也要发命令");
        };
        assert_eq!(args.get("row").and_then(|v| v.as_f64()), Some(0.0));
        assert_eq!(args.get("column").and_then(|v| v.as_f64()), Some(0.0));
    }

    #[test]
    fn shift_tab_commits_then_moves_backward() {
        let mut t = editable_table(vec![
            vec!["a".into(), "one".into()],
            vec!["b".into(), "two".into()],
        ]);
        select_cell(&mut t, 1, 1);
        arrange(&mut t, 300.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 160.0));

        edit_text(&mut t, &mut ctx, "TWO");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(
            edit_key(&mut t, &mut ctx, y901_ui::Key::Tab, shift),
            EventResult::Relayout
        );
        assert_eq!(t.rows[1][1], "TWO");
        assert!(t.is_editing(), "Shift+Tab 提交后应直接进入上一格编辑");
        assert_eq!(t.editing_cell(), Some((1, 0)));
        assert_eq!(t.editing_text(), Some("b"));
        assert_eq!(t.selected_index(), Some(1), "行优先回退到本行上一格");
        assert_eq!(t.active_col_effective(), 0);
    }

    #[test]
    fn numeric_sort_keeps_data_indices_but_recomputes_display() {
        let mut t = editable_table(vec![
            vec!["10".into(), "a".into()],
            vec!["2".into(), "b".into()],
            vec!["1".into(), "c".into()],
        ]);
        t.sort_by(0, SortOrder::Ascending);
        select_cell(&mut t, 2, 0);
        arrange(&mut t, 300.0, 200.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 200.0));

        edit_text(&mut t, &mut ctx, "3");
        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());
        assert_eq!(t.rows[2][0], "3");
        assert_eq!(t.display_index_of(2), Some(1), "值变化后按数字重新排序");
        assert_eq!(t.selected_index(), Some(2), "活动行仍是数据行 2");
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("缺少提交命令");
        };
        assert_eq!(args.get("row").and_then(|v| v.as_f64()), Some(2.0));
        assert_eq!(args.get("old").and_then(|v| v.as_str()), Some("1"));
        assert_eq!(args.get("new").and_then(|v| v.as_str()), Some("3"));
    }

    #[test]
    fn lexical_sort_keeps_data_indices_but_recomputes_display() {
        let mut t = editable_table(vec![
            vec!["b".into(), "i".into()],
            vec!["A".into(), "j".into()],
            vec!["c".into(), "k".into()],
        ]);
        t.sort_by(0, SortOrder::Ascending);
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 300.0, 200.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 200.0));

        edit_text(&mut t, &mut ctx, "a");
        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());
        assert_eq!(t.rows[0][0], "a");
        assert_eq!(
            t.display_index_of(0),
            Some(0),
            "大小写相同时稳定排序保持原数据顺序"
        );
        assert_eq!(t.selected_index(), Some(0));
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("缺少提交命令");
        };
        assert_eq!(args.get("row").and_then(|v| v.as_f64()), Some(0.0));
    }

    #[test]
    fn filtered_table_commits_by_data_index_and_keeps_filter() {
        let mut t = editable_table(vec![
            vec!["a".into(), "one".into()],
            vec!["b".into(), "two".into()],
            vec!["c".into(), "three".into()],
        ]);
        assert!(t.set_visible_rows([0, 2]));
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 160.0));

        edit_text(&mut t, &mut ctx, "filtered");
        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());
        assert_eq!(t.rows[0][1], "filtered");
        assert!(t.row_filter_active());
        assert_eq!(t.visible_indices(), &[0, 2]);
        assert_eq!(t.selected_index(), Some(0));
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("缺少提交命令");
        };
        assert_eq!(args.get("row").and_then(|v| v.as_f64()), Some(0.0));
    }

    #[test]
    fn editing_state_survives_scrolling_out_and_back() {
        let rows = (0..12)
            .map(|i| vec![format!("r{i}"), format!("v{i}")])
            .collect::<Vec<_>>();
        let mut t = editable_table(rows);
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 200.0, HEADER_H + 2.0 * ROW_H);
        assert!(t.begin_cell_edit(0, 0));
        let mut ctx = EventCtx::new(None, Size::new(200.0, HEADER_H + 2.0 * ROW_H));
        edit_text(&mut t, &mut ctx, "x");
        assert_eq!(t.editing_text(), Some("r0x"));

        assert!(t.set_offset(6.0 * ROW_H));
        assert_eq!(t.editing_cell(), Some((0, 0)));
        assert_eq!(t.editing_text(), Some("r0x"));
        let children = t.a11y_virtual_children();
        assert!(
            !children.iter().any(|node| node.id == "t#r0"),
            "滚出虚拟窗口的行不得被导出"
        );
        assert!(
            !children.iter().any(|node| node.id == "t#r0c0"),
            "滚出虚拟窗口的编辑格不得被导出"
        );

        assert!(t.set_offset(0.0));
        let children = t.a11y_virtual_children();
        let row = children
            .iter()
            .find(|node| node.id == "t#r0")
            .expect("滚回后应重新导出编辑行");
        let cell = row
            .children
            .iter()
            .find(|node| node.id == "t#r0c0")
            .expect("滚回后应重新导出编辑格");
        assert_eq!(cell.semantics.value, "r0x");
        assert_eq!(
            cell.semantics
                .state
                .get("editing")
                .and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn semantics_report_edit_value_preedit_invalid_and_error() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]])
            .cell_validator(|_| Err("必须填写".into()));
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_text(&mut t, &mut ctx, "bad");
        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());

        let state = t.semantics();
        assert_eq!(
            state.state.get("editing").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            state.state.get("edit_invalid").and_then(|v| v.as_bool()),
            Some(true)
        );
        let props = state
            .props
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect::<Vec<_>>();
        assert!(props.contains(&("edit_value", "bad")));
        assert!(props.contains(&("edit_error", "必须填写")));

        let children = t.a11y_virtual_children();
        let row = children
            .iter()
            .find(|node| node.id == "t#r0")
            .expect("活动编辑行应导出");
        let cell = row
            .children
            .iter()
            .find(|node| node.id == "t#r0c1")
            .expect("活动编辑格应导出");
        assert_eq!(cell.semantics.value, "bad");
        assert_eq!(
            cell.semantics.invalid,
            Some(true),
            "编辑格必须通过顶层 invalid 字段暴露校验失败"
        );
        assert_eq!(
            cell.semantics.description, "必须填写",
            "编辑格必须把校验错误暴露为可访问描述"
        );
        assert_eq!(
            cell.semantics
                .state
                .get("invalid")
                .and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(cell
            .semantics
            .props
            .iter()
            .any(|(key, value)| key == "error" && value == "必须填写"));
    }

    #[test]
    fn cursor_editing_is_utf8_safe_and_covers_all_navigation_keys() {
        let mut t = editable_table(vec![vec!["name".into(), "a中b".into()]]);
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        assert!(t.begin_cell_edit(0, 1));
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        edit_key(&mut t, &mut ctx, y901_ui::Key::Home, Modifiers::default());
        assert_eq!(t.editing_cursor(), Some(0));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Right, Modifiers::default());
        assert_eq!(t.editing_cursor(), Some(1));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Right, Modifiers::default());
        assert_eq!(t.editing_cursor(), Some(4), "右移按完整 UTF-8 字符");
        edit_key(&mut t, &mut ctx, y901_ui::Key::Left, Modifiers::default());
        assert_eq!(t.editing_cursor(), Some(1));
        edit_key(&mut t, &mut ctx, y901_ui::Key::End, Modifiers::default());
        assert_eq!(t.editing_cursor(), Some(5));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Left, Modifiers::default());
        edit_key(
            &mut t,
            &mut ctx,
            y901_ui::Key::Backspace,
            Modifiers::default(),
        );
        assert_eq!(t.editing_text(), Some("ab"));
        assert_eq!(t.editing_cursor(), Some(1));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Delete, Modifiers::default());
        assert_eq!(t.editing_text(), Some("a"));
        assert_eq!(t.editing_cursor(), Some(1));
    }

    #[test]
    fn repeated_enter_and_tab_are_one_shot_actions() {
        let mut t = editable_table(vec![
            vec!["a".into(), "one".into()],
            vec!["b".into(), "two".into()],
        ]);
        select_cell(&mut t, 0, 0);
        arrange(&mut t, 300.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 160.0));

        edit_text(&mut t, &mut ctx, "A");
        assert_eq!(
            edit_key_repeat(&mut t, &mut ctx, y901_ui::Key::Tab, Modifiers::default()),
            EventResult::Handled
        );
        assert!(t.is_editing());
        assert_eq!(t.selected_index(), Some(0));
        assert_eq!(t.active_col_effective(), 0);
        assert!(ctx.commands.is_empty());

        edit_key(&mut t, &mut ctx, y901_ui::Key::Tab, Modifiers::default());
        assert_eq!(t.rows[0][0], "A");
        assert!(t.is_editing(), "普通 Tab 提交后继续编辑下一格");
        assert_eq!(t.editing_cell(), Some((0, 1)));
        assert_eq!(t.active_col_effective(), 1);

        edit_text(&mut t, &mut ctx, "!");
        assert_eq!(
            edit_key_repeat(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default()),
            EventResult::Handled
        );
        assert!(t.is_editing());
        assert_eq!(t.editing_text(), Some("one!"));
        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());
        assert_eq!(t.rows[0][1], "one!");
        assert!(!t.is_editing());
    }

    #[test]
    fn empty_and_nonpositive_tables_do_not_panic() {
        let mut empty = Table::new("empty")
            .column(TableColumn::fixed("c", 80.0))
            .editable(true);
        let mut ctx = EventCtx::new(None, Size::new(100.0, 100.0));
        assert!(!empty.begin_cell_edit(0, 0));
        edit_text(&mut empty, &mut ctx, "x");
        edit_key(
            &mut empty,
            &mut ctx,
            y901_ui::Key::Enter,
            Modifiers::default(),
        );
        empty.event(&mut ctx, &UiEvent::Compose("ni".into()));
        arrange(&mut empty, 0.0, 0.0);
        let mut recorder = RectRecorder::default();
        empty.render(&mut recorder);

        let mut t = editable_table(vec![vec!["a".into(), "b".into()]]);
        select_cell(&mut t, 0, 0);
        let mut cache = LayoutCache::new();
        t.measure(
            &Metrics,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        t.arrange(Rect::new(0.0, 0.0, -10.0, -10.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        edit_text(&mut t, &mut ctx, "x");
        t.render(&mut recorder);
    }

    #[test]
    fn table_stays_send_sync_with_validator() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Table>();
        let t = Table::new("t")
            .column(TableColumn::fixed("c", 80.0))
            .editable(true)
            .cell_validator(|_| Ok(()));
        assert!(t.is_editable());
    }

    #[test]
    fn invalid_edit_renders_buffer_caret_border_and_error_text() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]])
            .cell_validator(|_| Err("required".into()));
        select_cell(&mut t, 0, 1);
        arrange(&mut t, 300.0, 100.0);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_text(&mut t, &mut ctx, "bad");
        edit_key(&mut t, &mut ctx, y901_ui::Key::Enter, Modifiers::default());

        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert!(recorder.texts.iter().any(|text| text == "bad"));
        assert!(recorder.texts.iter().any(|text| text == "required"));
        let body = recorder
            .texts
            .iter()
            .position(|text| text == "bad")
            .expect("编辑缓冲应被绘制");
        let error = recorder
            .texts
            .iter()
            .position(|text| text == "required")
            .expect("宽列应显示完整错误文本");
        assert!(
            recorder.text_origins[error].y >= recorder.text_origins[body].y + 14.0,
            "完整错误文本必须位于编辑缓冲下方，不能覆盖输入内容"
        );
        assert_eq!(
            recorder.text_clips[body],
            Some(Rect::new(120.0, HEADER_H, 120.0, ROW_H))
        );
        assert_eq!(
            recorder.text_clips[error],
            Some(Rect::new(120.0, HEADER_H, 120.0, ROW_H))
        );
        assert!(recorder
            .strokes
            .iter()
            .any(|rect| *rect == Rect::new(120.0, HEADER_H, 120.0, ROW_H)));
    }

    #[test]
    fn long_cell_and_header_text_are_clipped_to_their_columns() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("very-long-header", 40.0))
            .column(TableColumn::fixed("two", 40.0));
        t.set_rows(vec![vec![
            "abcdefghijklmnopqrstuvwxyz".into(),
            "second".into(),
        ]]);
        arrange(&mut t, 120.0, 100.0);

        let columns = t.column_layout();
        let row = t.display_row_rect(0);
        let body_cell = Rect::new(columns[0].0, row.y, columns[0].1, row.h);
        let header_cell = Rect::new(columns[0].0, row.y - HEADER_H, columns[0].1, HEADER_H);
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);

        let body = recorder
            .texts
            .iter()
            .position(|text| text == "abcdefghijklmnopqrstuvwxyz")
            .expect("长正文应被绘制");
        assert_eq!(
            recorder.text_clips[body],
            Some(body_cell),
            "正文必须裁剪到自己的列，而不是只裁到整个 viewport"
        );

        let header = recorder
            .texts
            .iter()
            .position(|text| text == "very-long-header")
            .expect("长表头应被绘制");
        assert_eq!(
            recorder.text_clips[header],
            Some(header_cell),
            "表头文字必须裁剪到自己的列"
        );
        assert!(recorder.clip_stack.is_empty(), "渲染结束必须平衡 push/pop");
    }

    #[test]
    fn zero_width_column_does_not_draw_cell_or_header_text() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("hidden", 0.0))
            .column(TableColumn::fixed("shown", 80.0));
        t.set_rows(vec![vec!["hidden-cell".into(), "visible".into()]]);
        arrange(&mut t, 120.0, 100.0);

        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert!(!recorder.texts.iter().any(|text| text == "hidden"));
        assert!(!recorder.texts.iter().any(|text| text == "hidden-cell"));
        assert!(recorder.texts.iter().any(|text| text == "visible"));
        assert!(recorder.clip_stack.is_empty(), "渲染结束必须平衡 push/pop");
    }

    #[test]
    fn programmatic_edit_queries_and_commit_share_the_same_buffer() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        assert!(!t.is_editing());
        assert_eq!(t.editing_cell(), None);
        assert_eq!(t.editing_text(), None);
        assert_eq!(t.edit_error(), None);
        assert!(t.begin_cell_edit(0, 1));
        assert!(t.begin_cell_edit(0, 1), "同格重复开始保留现有缓冲");
        assert_eq!(t.editing_cell(), Some((0, 1)));
        assert_eq!(t.editing_text(), Some("one"));
        assert_eq!(t.edit_state().map(TableCellEdit::cursor), Some(3));

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_text(&mut t, &mut ctx, "!");
        assert_eq!(t.editing_text(), Some("one!"));
        assert!(t.commit_cell_edit());
        assert_eq!(t.rows[0][1], "one!");
        assert!(!t.is_editing());
        assert_eq!(t.editing_text(), None);
    }

    #[test]
    fn programmatic_commit_queues_the_configured_command() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        assert!(t.begin_cell_edit(0, 1));
        assert!(t.set_editing_text("two"));
        assert_eq!(t.editing_text(), Some("two"));
        assert_eq!(t.editing_cursor(), Some(3));
        assert!(t.commit_cell_edit_with_command());
        assert_eq!(t.rows[0][1], "two");
        assert!(!t.is_editing());

        let commands = t.take_pending_commands();
        assert_eq!(commands.len(), 1);
        match &commands[0] {
            y901_ui::Command::App { name, args } => {
                assert_eq!(name, "edited");
                assert_eq!(args.get("row").and_then(|v| v.as_f64()), Some(0.0));
                assert_eq!(args.get("column").and_then(|v| v.as_f64()), Some(1.0));
                assert_eq!(args.get("old").and_then(|v| v.as_str()), Some("one"));
                assert_eq!(args.get("new").and_then(|v| v.as_str()), Some("two"));
            }
            other => panic!("期望 App 命令，得到 {other:?}"),
        }
        assert!(t.take_pending_commands().is_empty());
    }

    #[test]
    fn queued_programmatic_commit_command_flushes_on_next_event() {
        let mut t = editable_table(vec![vec!["name".into(), "one".into()]]);
        assert!(t.begin_cell_edit(0, 1));
        assert!(t.set_editing_text("two"));
        assert!(t.commit_cell_edit_with_command());

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseMove {
                pos: Pos::new(-10.0, -10.0),
            },
        );
        assert_eq!(ctx.commands.len(), 1);
        assert!(t.take_pending_commands().is_empty());
    }

    #[test]
    fn editing_text_replacement_clears_old_validation_error() {
        let mut t =
            editable_table(vec![vec!["name".into(), "one".into()]]).cell_validator(|text| {
                if text == "bad" {
                    Err("bad value".into())
                } else {
                    Ok(())
                }
            });
        assert!(t.begin_cell_edit(0, 1));
        assert!(t.set_editing_text("bad"));
        assert!(!t.commit_cell_edit());
        assert_eq!(t.edit_error(), Some("bad value"));

        assert!(t.set_editing_text("good"));
        assert_eq!(t.edit_error(), None);
        assert_eq!(t.editing_text(), Some("good"));
        assert_eq!(t.editing_cursor(), Some(4));
        assert!(t.commit_cell_edit());
        assert_eq!(t.rows[0][1], "good");
    }

    #[test]
    fn table_tab_in_real_tree_commits_and_keeps_focus() {
        let mut tree = ui_tree_with_table(editable_table(vec![
            vec!["a0".into(), "a1".into()],
            vec!["b0".into(), "b1".into()],
        ]));
        assert!(!tree.find("t").expect("应找到 Table").wants_tab());
        assert!(table_mut(&mut tree).begin_cell_edit(0, 0));
        assert!(tree.find("t").expect("应找到 Table").wants_tab());

        assert_eq!(
            tree.dispatch(&UiEvent::Text("X".into())),
            EventResult::Redraw
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: y901_ui::Key::Tab,
                modifiers: Modifiers::default(),
            }),
            EventResult::Relayout
        );

        let table = table_mut(&mut tree);
        assert_eq!(table.rows[0][0], "a0X");
        assert!(table.is_editing(), "Tab 提交后应直接进入下一格编辑");
        assert_eq!(table.editing_cell(), Some((0, 1)));
        assert_eq!(table.editing_text(), Some("a1"));
        assert_eq!(table.selected_index(), Some(0));
        assert_eq!(table.active_col_effective(), 1);
        assert_eq!(tree.focus(), Some("t"), "Tab 必须留在表格内移动单元格");
    }

    #[test]
    fn table_shift_tab_in_real_tree_commits_and_moves_backward() {
        let mut tree = ui_tree_with_table(editable_table(vec![
            vec!["a0".into(), "a1".into()],
            vec!["b0".into(), "b1".into()],
        ]));
        assert!(table_mut(&mut tree).begin_cell_edit(1, 1));
        assert_eq!(
            tree.dispatch(&UiEvent::Text("Y".into())),
            EventResult::Redraw
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: y901_ui::Key::Tab,
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            }),
            EventResult::Relayout
        );

        let table = table_mut(&mut tree);
        assert_eq!(table.rows[1][1], "b1Y");
        assert!(table.is_editing(), "Shift+Tab 提交后应直接进入上一格编辑");
        assert_eq!(table.editing_cell(), Some((1, 0)));
        assert_eq!(table.editing_text(), Some("b0"));
        assert_eq!(table.selected_index(), Some(1));
        assert_eq!(table.active_col_effective(), 0);
        assert_eq!(tree.focus(), Some("t"));
    }

    #[test]
    fn table_tab_on_last_cell_commits_without_entering_another_edit() {
        let mut tree = ui_tree_with_table(editable_table(vec![vec!["a0".into(), "a1".into()]]));
        assert!(table_mut(&mut tree).begin_cell_edit(0, 1));
        assert_eq!(
            tree.dispatch(&UiEvent::Text("Z".into())),
            EventResult::Redraw
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: y901_ui::Key::Tab,
                modifiers: Modifiers::default(),
            }),
            EventResult::Relayout
        );

        let table = table_mut(&mut tree);
        assert_eq!(table.rows[0][1], "a1Z");
        assert!(!table.is_editing());
        assert!(!tree.find("t").expect("应找到 Table").wants_tab());
        assert_eq!(tree.focus(), Some("t"));
    }

    #[test]
    fn table_tab_validator_failure_stays_in_edit() {
        let mut tree = ui_tree_with_table(
            editable_table(vec![vec!["a0".into(), "a1".into()]])
                .cell_validator(|_| Err("必须保留".into())),
        );
        assert!(table_mut(&mut tree).begin_cell_edit(0, 0));
        assert_eq!(
            tree.dispatch(&UiEvent::Text("X".into())),
            EventResult::Redraw
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: y901_ui::Key::Tab,
                modifiers: Modifiers::default(),
            }),
            EventResult::Redraw
        );

        let table = table_mut(&mut tree);
        assert!(table.is_editing());
        assert_eq!(table.editing_cell(), Some((0, 0)));
        assert_eq!(table.editing_text(), Some("a0X"));
        assert_eq!(table.edit_error(), Some("必须保留"));
        assert_eq!(table.rows[0][0], "a0");
        assert_eq!(tree.focus(), Some("t"), "校验失败时焦点不得离开表格");
    }

    #[test]
    fn table_filter_hiding_edit_row_cancels_without_writeback() {
        let mut t = editable_table(vec![
            vec!["a0".into(), "a1".into()],
            vec!["b0".into(), "b1".into()],
        ]);
        arrange(&mut t, 300.0, 160.0);
        assert!(t.begin_cell_edit(0, 0));
        t.edit.as_mut().expect("编辑态").text = "stale".into();

        assert!(t.set_visible_rows([1]));
        assert!(!t.is_editing(), "过滤隐藏编辑行时必须取消编辑");
        assert!(!t.commit_cell_edit());
        assert_eq!(t.rows[0][0], "a0", "隐藏行不得被写回");

        // 直接注入一个过期编辑状态，验证提交守卫本身也检查可见性，
        // 而不是只依赖过滤入口清理。
        t.edit = Some(TableCellEdit {
            row: 0,
            column: 0,
            cursor: 5,
            text: "stale".into(),
            preedit: String::new(),
            error: None,
        });
        assert!(!t.commit_cell_edit());
        assert!(!t.is_editing(), "拒绝隐藏行后也必须退出编辑态");
        assert_eq!(t.rows[0][0], "a0");
    }

    #[test]
    fn table_percent_columns_compress_to_available_width() {
        for percent in [100.0, 60.0] {
            let mut t = Table::new("t")
                .column(percent_column("a", percent))
                .column(percent_column("b", percent));
            arrange(&mut t, 200.0, 100.0);
            let columns = t.column_layout();
            assert_eq!(columns.len(), 2);
            let total = columns.iter().map(|(_, width)| *width).sum::<f32>();
            let right = columns[1].0 + columns[1].1;
            assert!(
                total <= t.inner.w + 0.01,
                "Percent({percent}) + Percent({percent}) 总宽 {total} 超过 {}",
                t.inner.w
            );
            assert!(
                right <= t.inner.right() + 0.01,
                "Percent({percent}) + Percent({percent}) 第二列右边界 {right} 超过 {}",
                t.inner.right()
            );
        }
    }

    #[test]
    fn table_editing_cell_aria_label_uses_current_buffer() {
        let mut t = editable_table(vec![vec!["a0".into(), "a1".into()]]);
        arrange(&mut t, 300.0, 100.0);
        assert!(t.begin_cell_edit(0, 0));
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        edit_text(&mut t, &mut ctx, "X");

        let row = t
            .a11y_virtual_children()
            .into_iter()
            .find(|node| node.id == "t#r0")
            .expect("应导出编辑行");
        let cell = row
            .children
            .into_iter()
            .find(|node| node.id == "t#r0c0")
            .expect("应导出编辑格");
        assert_eq!(cell.semantics.label, "a0X");
        assert_eq!(cell.semantics.value, "a0X");
    }

    #[test]
    fn table_column_header_semantics_report_sort_state() {
        let mut t = editable_table(vec![vec!["a0".into(), "a1".into()]]);
        arrange(&mut t, 300.0, 100.0);
        assert_eq!(header_sort_state(&t), "none");

        assert!(t.sort_by(0, SortOrder::Ascending));
        assert_eq!(header_sort_state(&t), "ascending");

        assert!(t.sort_by(0, SortOrder::Descending));
        assert_eq!(header_sort_state(&t), "descending");

        assert!(t.clear_sort());
        assert_eq!(header_sort_state(&t), "none");
    }

    #[test]
    fn table_pointer_click_sets_active_cell_in_real_tree() {
        let mut tree = ui_tree_with_table(editable_table(vec![
            vec!["a0".into(), "a1".into()],
            vec!["b0".into(), "b1".into()],
        ]));
        let pos = table_cell_center(&mut tree, 0, 1);

        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);
        let table = table_mut(&mut tree);
        assert_eq!(table.selected_index(), Some(0));
        assert_eq!(table.active_col_effective(), 1);
        assert!(!table.is_editing());

        let snapshot = tree.snapshot();
        let table_node = snapshot.find("t").expect("快照中应有 Table");
        assert_eq!(table_node.active_descendant.as_deref(), Some("t#r0c1"));
        let cell = snapshot.find("t#r0c1").expect("活动单元格应存在");
        assert_eq!(
            cell.semantics
                .state
                .get("active")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn table_mouse_down_focuses_and_enables_keyboard_without_prefocus() {
        let mut tree = UiTree::new(Box::new(
            y901_ui::Flex::column("root")
                .push(Box::new(editable_table(vec![
                    vec!["a0".into(), "a1".into()],
                    vec!["b0".into(), "b1".into()],
                ])))
                .push(Box::new(crate::Button::new("after", "后一项"))),
        ));
        tree.layout(Size::new(300.0, 200.0), &Metrics);
        tree.set_focus(Some("after".to_string()))
            .expect("Button 应能成为初始焦点");
        assert_eq!(tree.focus(), Some("after"));

        let pos = table_cell_center(&mut tree, 0, 0);
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        assert_eq!(
            tree.focus(),
            Some("t"),
            "表格左键按下必须立即请求焦点，而不是等 MouseUp 或应用自行 set_focus"
        );
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        });
        assert_eq!(table_mut(&mut tree).selected_index(), Some(0));

        let _ = tree.dispatch(&UiEvent::Key {
            key: y901_ui::Key::Right,
            modifiers: Modifiers::default(),
        });
        assert_eq!(
            table_mut(&mut tree).active_col_effective(),
            1,
            "点击取得焦点后方向键必须直接作用于表格"
        );
    }

    #[test]
    fn table_pointer_commits_only_the_matching_pressed_cell() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["r0a".into(), "r0b".into()])
            .row(vec!["r1a".into(), "r1b".into()]);
        arrange(&mut t, 200.0, 160.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 160.0));
        let p0 = Pos::new(4.0, t.display_row_rect(0).y + ROW_H * 0.5);
        let p1 = Pos::new(4.0, t.display_row_rect(1).y + ROW_H * 0.5);

        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(
            t.selected_index(),
            None,
            "没有 MouseDown 的孤立 MouseUp 不得提交点击"
        );

        let down = t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(down.is_handled());
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: p1,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(
            t.selected_index(),
            None,
            "按下第 0 行、在第 1 行抬手不得选中第 1 行"
        );

        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(t.selected_index(), Some(0));
    }

    #[test]
    fn table_header_commits_only_the_matching_pressed_column() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["1".into(), "2".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        let p0 = Pos::new(50.0, HEADER_H * 0.5);
        let p1 = Pos::new(150.0, HEADER_H * 0.5);

        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: p1,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(t.sort_state(), None, "跨列抬手不得触发排序");

        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        let _ = t.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: p0,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(t.sort_state(), Some((0, SortOrder::Ascending)));
    }

    #[test]
    fn table_a11y_exports_only_rows_that_intersect_the_viewport() {
        let mut t = Table::new("t").column(TableColumn::fixed("a", 100.0));
        for index in 0..6 {
            t = t.row(vec![format!("r{index}")]);
        }
        arrange(&mut t, 200.0, HEADER_H + 4.0 * ROW_H);
        assert_eq!(t.visible_range(), 0..5, "visible_range 保留 overscan 行");

        let children = t.a11y_virtual_children();
        assert!(children.iter().any(|node| node.id == "t#r3"));
        assert!(
            children.iter().all(|node| node.id != "t#r4"),
            "第 5 行从视口底边开始、像素面积为 0，不得进入无障碍树"
        );

        t.selected = Some(4);
        t.active_col = 0;
        assert!(t.active_cell_position().is_none());
        assert!(t.semantics().active_descendant.is_none());
    }

    #[test]
    fn table_a11y_keeps_headers_for_zero_rows_and_drops_non_sortable_action() {
        let mut empty = Table::new("empty")
            .column(TableColumn::fixed("名称", 100.0))
            .column(TableColumn::fixed("数量", 100.0));
        arrange(&mut empty, 200.0, 100.0);
        let children = empty.a11y_virtual_children();
        let header = children
            .iter()
            .find(|node| node.id == "empty#hdr")
            .expect("零行表仍应导出表头行");
        assert_eq!(header.children.len(), 2);
        assert!(children.iter().all(|node| !node.id.starts_with("empty#r")));

        let mut fixed = Table::new("fixed")
            .column(TableColumn::fixed("不可排序", 100.0).not_sortable())
            .column(TableColumn::fixed("可排序", 100.0))
            .row(vec!["a".into(), "b".into()]);
        arrange(&mut fixed, 200.0, 100.0);
        let headers = fixed
            .a11y_virtual_children()
            .into_iter()
            .find(|node| node.id == "fixed#hdr")
            .expect("表头行");
        assert!(
            headers.children[0]
                .semantics
                .actions
                .iter()
                .all(|action| action.name != "sort_column" && action.name != "click"),
            "not_sortable 列不得声明虚假的 sort_column/click 动作"
        );
        assert!(
            headers.children[1]
                .semantics
                .actions
                .iter()
                .any(|action| action.name == "click"),
            "可排序列必须声明 click，读屏器默认激活才能落到 sort_column"
        );
        assert!(
            headers.children[1]
                .semantics
                .actions
                .iter()
                .any(|action| action.name == "sort_column"),
            "可排序列仍应保留 sort_column 动作"
        );
    }

    #[test]
    fn table_a11y_virtual_actions_accept_canonical_names_and_validate_targets() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("A", 100.0))
            .column(TableColumn::fixed("B", 100.0).not_sortable())
            .row(vec!["r0".into(), "b0".into()])
            .row(vec!["r1".into(), "b1".into()])
            .row(vec!["r2".into(), "b2".into()]);
        assert!(t.set_visible_rows([1, 2]));
        arrange(&mut t, 200.0, HEADER_H + 2.0 * ROW_H + 4.0);
        assert_eq!(t.visible_len(), 2);

        for name in ["click", "select_row"] {
            let translated = t
                .a11y_virtual_event(
                    "t#r0",
                    &UiEvent::Action {
                        name: name.to_string(),
                        args: y901_ui::Json::obj(),
                    },
                )
                .expect("visible row must accept click/select_row");
            assert!(matches!(
                translated,
                UiEvent::Action { ref name, ref args }
                    if name == "select_row"
                        && args.get("row").and_then(|v| v.as_f64()) == Some(1.0)
            ));
        }
        for name in ["click", "select_cell"] {
            let translated = t
                .a11y_virtual_event(
                    "t#r1c1",
                    &UiEvent::Action {
                        name: name.to_string(),
                        args: y901_ui::Json::obj(),
                    },
                )
                .expect("visible cell must accept click/select_cell");
            assert!(matches!(
                translated,
                UiEvent::Action { ref name, ref args }
                    if name == "select_cell"
                        && args.get("row").and_then(|v| v.as_f64()) == Some(2.0)
                        && args.get("column").and_then(|v| v.as_f64()) == Some(1.0)
            ));
        }
        for name in ["click", "sort_column"] {
            let translated = t
                .a11y_virtual_event(
                    "t#hc0",
                    &UiEvent::Action {
                        name: name.to_string(),
                        args: y901_ui::Json::obj(),
                    },
                )
                .expect("sortable header must accept click/sort_column");
            assert!(matches!(
                translated,
                UiEvent::Action { ref name, ref args }
                    if name == "sort_column"
                        && args.get("column").and_then(|v| v.as_f64()) == Some(0.0)
            ));
        }

        let click = |name: &str| UiEvent::Action {
            name: name.to_string(),
            args: y901_ui::Json::obj(),
        };
        assert!(
            t.a11y_virtual_event("t#hc1", &click("click")).is_none(),
            "不可排序列不得翻译默认激活"
        );
        assert!(t.a11y_virtual_parent("t#hc1").is_some());
        assert!(t
            .a11y_virtual_event("t#hc0", &click("select_row"))
            .is_none());
        assert!(t.a11y_virtual_event("t#r2", &click("click")).is_none());
        assert!(t.a11y_virtual_parent("t#r2").is_none());
        assert!(t
            .a11y_virtual_event("t#r0c2", &click("select_cell"))
            .is_none());
        assert!(t.a11y_virtual_parent("t#r0c2").is_none());
        assert!(t.a11y_virtual_event("t#hdr", &click("click")).is_none());
        assert!(t.a11y_virtual_parent("t#hdr").is_some());

        let mut empty = Table::new("empty").column(TableColumn::fixed("A", 100.0));
        arrange(&mut empty, 200.0, 100.0);
        assert!(
            empty
                .a11y_virtual_event("empty#hc0", &click("click"))
                .is_none(),
            "零行表的表头不声明默认激活，翻译层也不得放行"
        );
    }

    #[test]
    fn table_double_click_visible_editable_cell_starts_edit_in_real_tree() {
        let mut tree = ui_tree_with_table(editable_table(vec![
            vec!["a0".into(), "a1".into()],
            vec!["b0".into(), "b1".into()],
        ]));
        let pos = table_cell_center(&mut tree, 0, 1);

        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);
        assert!(!table_mut(&mut tree).is_editing());
        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);

        let table = table_mut(&mut tree);
        assert!(table.is_editing());
        assert_eq!(table.editing_cell(), Some((0, 1)));
        assert_eq!(table.editing_text(), Some("a1"));
        assert_eq!(tree.focus(), Some("t"));
    }

    #[test]
    fn table_double_click_timestamp_resets_after_edit_commit() {
        let mut tree = ui_tree_with_table(editable_table(vec![vec!["a0".into(), "a1".into()]]));
        let pos = table_cell_center(&mut tree, 0, 1);

        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);
        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);
        let table = table_mut(&mut tree);
        assert!(table.is_editing());
        assert!(table.set_editing_text("done"));
        assert!(table.commit_cell_edit());

        let _ = left_click(&mut tree, pos);
        assert!(
            !table_mut(&mut tree).is_editing(),
            "提交后紧接的单击不应复用上一轮双击时间戳"
        );
    }

    #[test]
    fn table_scrollbar_ignores_non_left_mouse_down() {
        let mut table = Table::new("t").column(TableColumn::fixed("c", 100.0));
        for row in 0..20 {
            table = table.row(vec![format!("row-{row}")]);
        }
        arrange(&mut table, 200.0, 80.0);
        assert!(table.bar_visible, "测试前置条件：必须出现滚动条");
        let pos = Pos::new(
            table.bar_rect.x + table.bar_rect.w * 0.5,
            table.bar_rect.y + table.bar_rect.h * 0.5,
        );
        let mut ctx = EventCtx::new(None, Size::new(200.0, 80.0));

        assert_eq!(
            table.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(!table.bar_dragging, "非左键不得启动滚动条拖动");
    }

    #[test]
    fn table_double_click_non_editable_cell_does_not_edit() {
        let mut tree = ui_tree_with_table(
            Table::new("t")
                .column(TableColumn::fixed("name", 120.0))
                .row(vec!["a0".into()]),
        );
        let pos = table_cell_center(&mut tree, 0, 0);

        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);
        assert_eq!(left_click(&mut tree, pos), EventResult::Handled);
        assert!(!table_mut(&mut tree).is_editing());
    }

    #[test]
    fn table_double_click_window_is_injectable_and_zero_disables_editing() {
        let table = editable_table(vec![vec!["a0".into(), "a1".into()]])
            .double_click_window(Duration::ZERO);
        assert!(table.get_double_click_window().is_zero());
        let mut tree = ui_tree_with_table(table);
        let pos = table_cell_center(&mut tree, 0, 1);

        assert_eq!(left_click(&mut tree, pos), EventResult::Redraw);
        assert_eq!(left_click(&mut tree, pos), EventResult::Handled);
        assert!(
            !table_mut(&mut tree).is_editing(),
            "Duration::ZERO 必须禁用双击进入编辑"
        );
    }

    #[test]
    fn table_follows_tree_double_click_window_without_explicit_override() {
        let mut tree = ui_tree_with_table(editable_table(vec![vec!["a0".into(), "a1".into()]]));
        tree.set_double_click_window(Duration::ZERO);
        let pos = table_cell_center(&mut tree, 0, 1);

        let _ = left_click(&mut tree, pos);
        let _ = left_click(&mut tree, pos);
        assert!(
            !table_mut(&mut tree).is_editing(),
            "控件未显式覆盖时应采用树级平台双击间隔"
        );
        assert!(table_mut(&mut tree).get_double_click_window().is_zero());
    }

    #[test]
    fn table_explicit_double_click_window_overrides_tree_value() {
        let table = editable_table(vec![vec!["a0".into(), "a1".into()]])
            .double_click_window(Duration::from_secs(10));
        let mut tree = ui_tree_with_table(table);
        tree.set_double_click_window(Duration::ZERO);
        let pos = table_cell_center(&mut tree, 0, 1);

        let _ = left_click(&mut tree, pos);
        let _ = left_click(&mut tree, pos);
        assert!(
            table_mut(&mut tree).is_editing(),
            "控件显式间隔必须优先于树级平台值"
        );
        assert_eq!(
            table_mut(&mut tree).get_double_click_window(),
            Duration::from_secs(10)
        );
    }

    #[test]
    fn table_sort_action_keeps_active_descendant_aligned_until_relayout() {
        let mut tree = ui_tree_with_table(editable_table(vec![
            vec!["b".into(), "B".into()],
            vec!["a".into(), "A".into()],
        ]));
        assert!(table_mut(&mut tree).sort_by(0, SortOrder::Ascending));
        tree.layout(Size::new(300.0, 160.0), &Metrics);

        assert_eq!(
            tree.dispatch(&UiEvent::Action {
                name: "select_row".into(),
                args: y901_ui::json::Json::obj().set("row", 0),
            }),
            EventResult::Relayout
        );
        assert_eq!(
            tree.snapshot()
                .find("t")
                .expect("快照中应有 Table")
                .active_descendant
                .as_deref(),
            Some("t#r1c0"),
            "升序后数据行 0 显示在第 2 行"
        );

        assert_eq!(
            tree.dispatch(&UiEvent::Action {
                name: "sort".into(),
                args: y901_ui::json::Json::obj()
                    .set("column", 0)
                    .set("descending", 1),
            }),
            EventResult::Relayout
        );
        assert_eq!(
            tree.snapshot()
                .find("t")
                .expect("快照中应有 Table")
                .active_descendant
                .as_deref(),
            Some("t#r1c0"),
            "重排前必须沿用虚拟树当前顺序，不能拿数据下标冒充显示下标"
        );

        tree.layout(Size::new(300.0, 160.0), &Metrics);
        assert_eq!(
            tree.snapshot()
                .find("t")
                .expect("快照中应有 Table")
                .active_descendant
                .as_deref(),
            Some("t#r0c0"),
            "降序重排后活动后代应跟随新的显示位置"
        );
    }

    #[test]
    fn table_numeric_actions_reject_fraction_and_non_finite_values() {
        let mut tree = ui_tree_with_table(editable_table(vec![
            vec!["a".into(), "A".into()],
            vec!["b".into(), "B".into()],
        ]));
        {
            let table = table_mut(&mut tree);
            assert!(table.select(Some(0)));
            table.active_col = 0;
            assert_eq!(table.sort_state(), None);
        }

        let invalid = [
            ("select_row", y901_ui::json::Json::obj().set("row", 1.5_f64)),
            (
                "select_cell",
                y901_ui::json::Json::obj()
                    .set("row", 0_i32)
                    .set("column", 1.5_f64),
            ),
            ("sort", y901_ui::json::Json::obj().set("column", 0.5_f64)),
            (
                "sort_column",
                y901_ui::json::Json::obj().set("column", f64::NAN),
            ),
        ];
        for (name, args) in invalid {
            assert_eq!(
                tree.dispatch(&UiEvent::Action {
                    name: name.to_string(),
                    args,
                }),
                EventResult::Ignored,
                "{name} 必须拒绝非整数/非有限参数"
            );
        }

        let table = table_mut(&mut tree);
        assert_eq!(table.selected_index(), Some(0));
        assert_eq!(table.active_col_effective(), 0);
        assert_eq!(table.sort_state(), None);
    }

    #[test]
    fn table_filter_hiding_edit_row_releases_tab_focus_in_real_tree() {
        let mut tree = ui_tree_with_table_and_button(editable_table(vec![
            vec!["a0".into(), "a1".into()],
            vec!["b0".into(), "b1".into()],
        ]));
        assert!(table_mut(&mut tree).begin_cell_edit(0, 0));
        assert!(tree.find("t").expect("应找到 Table").wants_tab());

        assert!(table_mut(&mut tree).set_visible_rows([1]));
        assert!(!table_mut(&mut tree).is_editing());
        assert!(!tree.find("t").expect("应找到 Table").wants_tab());

        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: y901_ui::Key::Tab,
                modifiers: Modifiers::default(),
            }),
            EventResult::Redraw
        );
        assert_eq!(
            tree.focus(),
            Some("after"),
            "编辑被过滤取消后，Tab 必须恢复普通焦点遍历"
        );
    }

    #[test]
    fn table_narrow_edit_error_uses_compact_badge() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("value", 20.0))
            .editable(true)
            .cell_validator(|_| Err("错误文本非常长".into()));
        t.set_rows(vec![vec!["a".into()]]);
        arrange(&mut t, 40.0, 100.0);
        assert!(t.begin_cell_edit(0, 0));
        assert!(!t.commit_cell_edit());

        let (x, width) = t.column_layout()[0];
        let row = t.display_row_rect(0);
        let cell = Rect::new(x, row.y, width, row.h);
        let mut recorder = RectRecorder::default();
        t.render(&mut recorder);
        assert_eq!(t.edit_error(), Some("错误文本非常长"));
        assert!(
            !recorder.texts.iter().any(|text| text == "错误文本非常长"),
            "窄列不应绘制会被裁成半截的完整错误文本"
        );
        let error = recorder
            .texts
            .iter()
            .position(|text| text == "!")
            .expect("窄列错误应退化为紧凑标记");
        assert_eq!(
            recorder.text_clips[error],
            Some(cell),
            "紧凑错误标记仍必须裁剪到单元格内"
        );
        assert!(recorder.clip_stack.is_empty(), "渲染结束必须平衡 push/pop");
    }

    #[test]
    fn mouse_leave_clears_row_and_header_hover() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["a0".into(), "b0".into()])
            .row(vec!["a1".into(), "b1".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));

        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, HEADER_H * 0.5),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(t.hovered_header, Some(0));
        assert_eq!(t.hovered_row, None);

        let row = t.display_row_rect(0);
        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(row.x + 110.0, row.y + row.h * 0.5),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(t.hovered_header, None);
        assert_eq!(t.hovered_row, Some(0));

        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw,
            "指针离开表格必须清除行与表头悬停"
        );
        assert_eq!(t.hovered_header, None);
        assert_eq!(t.hovered_row, None);
        assert_eq!(
            t.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Ignored,
            "无悬停状态时重复离焦不得重复标脏"
        );
    }

    #[test]
    fn scrollbar_geometry_scales_with_dpi_and_clamps_short_track() {
        let mut t = Table::new("t").column(TableColumn::fixed("c", 120.0));
        for i in 0..100 {
            t = t.row(vec![format!("r{i}")]);
        }
        arrange_scaled(&mut t, 220.0, 90.0, 2.0);

        assert_eq!(t.scale, 2.0);
        assert!(t.show_bar);
        assert_eq!(t.bar_rect.w, BAR_W * 2.0, "滚动条宽度必须随 DPI 缩放");
        assert_eq!(
            t.inner.w,
            220.0 - BAR_W * 2.0,
            "行区域必须预留同一缩放后的滚动条宽度"
        );
        assert_eq!(
            t.bar_rect,
            Rect::new(
                220.0 - BAR_W * 2.0,
                HEADER_H * 2.0,
                BAR_W * 2.0,
                90.0 - HEADER_H * 2.0,
            )
        );

        let short_thumb = t.bar_thumb();
        assert_eq!(short_thumb.x, t.bar_rect.x + 4.0);
        assert_eq!(short_thumb.w, t.bar_rect.w - 8.0);
        assert_eq!(
            short_thumb.h, t.bar_rect.h,
            "短轨道上的滑块不得超过轨道高度"
        );
        assert_eq!(short_thumb.y, t.bar_rect.y);
        assert!(short_thumb.bottom() <= t.bar_rect.bottom() + 0.001);

        arrange_scaled(&mut t, 220.0, 300.0, 2.0);
        let tall_thumb = t.bar_thumb();
        assert_eq!(
            tall_thumb.h,
            24.0 * 2.0,
            "足够高的轨道仍使用随 DPI 缩放的最小滑块高度"
        );
        assert!(tall_thumb.bottom() <= t.bar_rect.bottom() + 0.001);
    }

    #[test]
    fn render_uses_table_and_column_header_theme_roles() {
        let table_bg = Color::rgba(0.11, 0.22, 0.33, 1.0);
        let header_hover_bg = Color::rgba(0.55, 0.44, 0.33, 1.0);
        let theme = Theme::DARK
            .with_role_style(
                Role::TABLE,
                State::Normal,
                Style::new(Color::WHITE, table_bg),
            )
            .with_role_style(
                Role::COLUMN_HEADER,
                State::Hovered,
                Style::new(Color::WHITE, header_hover_bg),
            );
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .row(vec!["value".into(), "x".into()]);
        arrange(&mut t, 200.0, 120.0);
        let mut recorder = PaintRecorder::new(theme);
        t.render(&mut recorder);

        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| fill.rect == t.inner && fill.color == table_bg),
            "行区域背景必须消费 Role::TABLE"
        );
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| fill.rect == t.header_rect() && fill.color == table_bg),
            "静止表头必须消费 Role::COLUMN_HEADER 的 Normal 槽位"
        );
        assert!(
            !recorder
                .fills
                .iter()
                .any(|fill| fill.color == header_hover_bg),
            "未悬停表头不得使用 Hovered 背景"
        );

        let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));
        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, HEADER_H * 0.5),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(t.hovered_header, Some(0));
        let mut hover0 = PaintRecorder::new(theme);
        t.render(&mut hover0);
        assert!(
            hover0.fills.iter().any(|fill| {
                fill.rect == Rect::new(0.0, 0.0, 100.0, HEADER_H) && fill.color == header_hover_bg
            }),
            "悬停第 0 列必须只给该列表头铺 Hovered 背景"
        );
        assert_eq!(
            hover0
                .fills
                .iter()
                .filter(|fill| fill.color == header_hover_bg)
                .count(),
            1,
            "悬停背景不得扩散到未悬停的列"
        );
        assert!(hover0
            .fills
            .iter()
            .any(|fill| fill.rect == t.header_rect() && fill.color == table_bg));

        assert_eq!(
            t.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(110.0, HEADER_H * 0.5),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(t.hovered_header, Some(1));
        let mut hover1 = PaintRecorder::new(theme);
        t.render(&mut hover1);
        assert!(
            hover1.fills.iter().any(|fill| {
                fill.rect == Rect::new(100.0, 0.0, 100.0, HEADER_H) && fill.color == header_hover_bg
            }),
            "悬停列切换后必须更新高亮列"
        );
        assert_eq!(
            hover1
                .fills
                .iter()
                .filter(|fill| fill.color == header_hover_bg)
                .count(),
            1
        );
        assert!(recorder.opacity_stack.is_empty());
        assert_eq!(recorder.clip_depth, 0);
    }

    #[test]
    fn header_sort_marker_follows_center_and_end_alignment() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("ab", 120.0).align(Align::Center))
            .column(TableColumn::fixed("cd", 120.0).align(Align::End))
            .row(vec!["r0".into(), "r1".into()])
            .multi_sort(true);
        assert!(t.set_sort_keys([(0, SortOrder::Ascending), (1, SortOrder::Descending)]));
        arrange(&mut t, 240.0, 120.0);
        assert_eq!(
            t.column_layout(),
            vec![(0.0, 120.0), (120.0, 120.0)],
            "两列必须等宽且首尾相接"
        );
        let mut rec = PaintRecorder::new(Theme::DARK);
        t.render(&mut rec);

        let header_h = HEADER_H;
        let text_y = (header_h - 20.0) * 0.5;
        let tw = 16.0;
        let marker_w = 6.0 + 6.0 + 3.0 + 8.0;
        let content_w = tw + marker_w;
        let cases = [
            (
                0.0f32,
                120.0f32,
                "ab",
                "1",
                (120.0 - content_w) * 0.5,
                (120.0 - content_w) * 0.5 + tw + 9.0,
            ),
            (
                120.0,
                120.0,
                "cd",
                "2",
                120.0 + 120.0 - 12.0 - content_w,
                120.0 + 120.0 - 12.0 - content_w + tw + 9.0,
            ),
        ];
        for (cell_x, cell_w, label, rank, group_x, tri_cx) in cases {
            let label_draw = rec
                .texts
                .iter()
                .find(|text| text.text == label)
                .expect("表头标题必须绘制");
            assert_eq!(
                label_draw.origin,
                Pos::new(group_x, text_y),
                "{label} 标题必须随列对齐移动"
            );
            let rank_x = group_x + tw + 6.0 + 6.0 + 3.0;
            let rank_draw = rec
                .texts
                .iter()
                .find(|text| text.text == rank)
                .expect("多键排序序号必须绘制");
            assert_eq!(rank_draw.origin, Pos::new(rank_x, text_y));

            let cell = Rect::new(cell_x, 0.0, cell_w, header_h);
            let tri_fills: Vec<Rect> = rec
                .fills
                .iter()
                .map(|fill| fill.rect)
                .filter(|rect| {
                    rect.h == 1.0
                        && rect.y >= cell.y
                        && rect.y < cell.bottom() - 1.0
                        && rect.x >= cell.x
                        && rect.x + rect.w <= cell.right()
                        && rect.w <= 6.0
                })
                .collect();
            assert!(!tri_fills.is_empty(), "排序三角必须画出横条");
            for rect in tri_fills {
                assert!(
                    (rect.x + rect.w * 0.5 - tri_cx).abs() < 0.01,
                    "三角必须围绕标题右侧的固定中心绘制：{rect:?}"
                );
                assert!(
                    rect.x >= cell.x && rect.x + rect.w <= cell.right(),
                    "三角不得越出单元格：{rect:?}"
                );
                assert!(rect.x >= group_x + tw, "三角不得覆盖标题：{rect:?}");
                assert!(rect.x + rect.w <= rank_x, "三角不得覆盖多键序号：{rect:?}");
            }
            assert!(
                rank_x + 8.0 <= cell.right() - 12.0 + 0.01,
                "多键序号必须留在单元格内"
            );
        }
    }

    #[test]
    fn render_only_scale_and_generation_changes_rebuild_table_geometry() {
        let mut t = Table::new("t")
            .column(TableColumn::flex("a"))
            .editable(true)
            .row(vec!["x".into()]);
        arrange(&mut t, 200.0, 120.0);
        assert!(t.begin_cell_edit(0, 0));

        let mut base = ReflowRecorder::new(1.0, FontGeneration::legacy(0), 20.0);
        t.render(&mut base);
        assert_eq!(t.last_ime_anchor, Some(Pos::new(20.0, 60.0)));
        let old_anchor = t.last_ime_anchor;
        assert_eq!(t.header_rect(), Rect::new(0.0, 0.0, 200.0, 32.0));

        let generation = FontGeneration::legacy(3);
        let mut scaled = ReflowRecorder::new(2.0, generation, 40.0);
        t.render(&mut scaled);

        assert_eq!(t.scale, 2.0);
        assert_eq!(t.layout_generation, Some(generation));
        assert_eq!(t.header_rect(), Rect::new(0.0, 0.0, 200.0, 64.0));
        assert_eq!(t.inner, Rect::new(0.0, 64.0, 200.0, 56.0));
        assert_eq!(t.bar_rect, Rect::new(188.0, 64.0, 12.0, 56.0));
        assert_eq!(t.display_row_rect(0), Rect::new(0.0, 64.0, 200.0, 56.0));
        assert!(
            scaled
                .fills
                .iter()
                .any(|(rect, _)| *rect == Rect::new(0.0, 0.0, 200.0, 64.0)),
            "表头背景必须按新尺度重建：{:?}",
            scaled.fills
        );
        assert!(
            scaled
                .fills
                .iter()
                .any(|(rect, _)| *rect == Rect::new(0.0, 64.0, 200.0, 56.0)),
            "行区域背景必须按新尺度重建"
        );
        assert!(
            scaled
                .texts
                .iter()
                .any(|(origin, text)| text == "a" && *origin == Pos::new(24.0, 12.0)),
            "表头标题必须按新尺度排版：{:?}",
            scaled.texts
        );
        assert_eq!(t.last_ime_anchor, Some(Pos::new(40.0, 120.0)));
        assert_ne!(t.last_ime_anchor, old_anchor, "旧 IME 锚点缓存必须失效");
        assert_eq!(
            t.last_ime_caret_rect,
            Some(Rect::new(40.0, 72.0, 3.0, 48.0))
        );
        assert!(
            scaled
                .fills
                .iter()
                .any(|(rect, _)| *rect == Rect::new(40.0, 72.0, 3.0, 48.0)),
            "编辑 caret 必须使用重建后的行几何"
        );
    }

    #[test]
    fn render_only_font_generation_change_rebuilds_typography_row_geometry() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 120.0))
            .typography(TypographyStyle::new("DejaVu Sans"))
            .row(vec!["x".into()]);
        arrange(&mut t, 120.0, 140.0);
        assert_eq!(t.header_height_px, 32.0);
        assert_eq!(t.row_height_px, 28.0);

        let mut first = ReflowRecorder::new(1.0, FontGeneration::legacy(1), 20.0);
        t.render(&mut first);
        assert!(first
            .texts
            .iter()
            .any(|(origin, text)| text == "a" && *origin == Pos::new(12.0, 6.0)));
        assert!(first
            .texts
            .iter()
            .any(|(origin, text)| text == "x" && *origin == Pos::new(12.0, 36.0)));

        let generation = FontGeneration::legacy(2);
        let mut second = ReflowRecorder::new(1.0, generation, 40.0);
        t.render(&mut second);
        assert_eq!(t.layout_generation, Some(generation));
        assert_eq!(t.header_height_px, 40.0);
        assert_eq!(t.row_height_px, 40.0);
        assert_eq!(t.header_rect(), Rect::new(0.0, 0.0, 120.0, 40.0));
        assert_eq!(t.inner, Rect::new(0.0, 40.0, 120.0, 100.0));
        assert_eq!(t.display_row_rect(0), Rect::new(0.0, 40.0, 120.0, 40.0));
        assert!(
            second
                .texts
                .iter()
                .any(|(origin, text)| text == "a" && *origin == Pos::new(12.0, 0.0)),
            "表头标题必须按新 generation 的行高重新居中：{:?}",
            second.texts
        );
        assert!(
            second
                .texts
                .iter()
                .any(|(origin, text)| text == "x" && *origin == Pos::new(12.0, 40.0)),
            "单元格正文必须按新 generation 的行高重新居中：{:?}",
            second.texts
        );
    }

    #[test]
    fn focus_ring_tracks_keyboard_pointer_source_and_draws_inside_viewport() {
        let mut tokens = ThemeTokens::DEFAULT;
        let ring_color = Color::rgba(1.0, 0.25, 0.1, 1.0);
        tokens.focus_ring = FocusRing {
            width: 4.0,
            offset: 3.0,
            color: ring_color,
        };
        let theme = Theme::DARK.with_tokens(tokens);
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 150.0))
            .row(vec!["value".into()]);
        arrange(&mut t, 200.0, 120.0);

        let mut pointer_ctx = EventCtx::new(Some("t".into()), Size::new(200.0, 120.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            t.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(t.focused && !t.focus_visible);
        let mut pointer_recorder = PaintRecorder::new(theme);
        t.render(&mut pointer_recorder);
        assert!(
            pointer_recorder
                .strokes
                .iter()
                .all(|stroke| stroke.color != ring_color),
            "指针聚焦不得绘制键盘焦点环"
        );

        let mut keyboard_ctx = EventCtx::new(Some("t".into()), Size::new(200.0, 120.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            t.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "焦点来源从指针切到键盘时必须刷新焦点环"
        );
        assert!(t.focused && t.focus_visible);
        let mut keyboard_recorder = PaintRecorder::new(theme);
        t.render(&mut keyboard_recorder);
        let ring = keyboard_recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == ring_color)
            .expect("键盘聚焦必须绘制主题焦点环");
        assert_eq!(ring.width, 4.0);
        assert_eq!(
            ring.rect,
            Rect::new(
                t.viewport.x + 3.0,
                t.viewport.y + 3.0,
                t.viewport.w - 6.0,
                t.viewport.h - 6.0,
            ),
            "焦点环应使用主题 offset 内缩，避免被父级裁剪"
        );

        assert_eq!(
            t.event(&mut keyboard_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!t.focused && !t.focus_visible);
        let mut blur_recorder = PaintRecorder::new(theme);
        t.render(&mut blur_recorder);
        assert!(blur_recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != ring_color));
    }

    #[test]
    fn table_focusability_and_semantic_actions_follow_supported_interaction() {
        let empty = Table::new("empty");
        assert!(!empty.focusable(), "无列表不能进入 Tab 顺序");
        assert!(
            empty.semantics().actions.is_empty(),
            "无列表不得声明选择或排序动作"
        );

        let mut column_only = Table::new("column_only").column(TableColumn::flex("a"));
        arrange(&mut column_only, 200.0, 100.0);
        assert!(!column_only.focusable(), "零行表不能进入 Tab 顺序");
        assert!(column_only.semantics().actions.is_empty());

        let mut non_sortable = Table::new("non_sortable")
            .column(TableColumn::flex("a").not_sortable())
            .row(vec!["x".into()]);
        arrange(&mut non_sortable, 200.0, 100.0);
        assert!(non_sortable.focusable());
        let mut names: Vec<_> = non_sortable
            .semantics()
            .actions
            .iter()
            .map(|action| action.name.clone())
            .collect();
        names.sort();
        assert_eq!(names, vec!["select_row"], "不可排序列不得声明 sort 动作");

        let mut sortable = Table::new("sortable")
            .column(TableColumn::flex("a"))
            .row(vec!["x".into()]);
        arrange(&mut sortable, 200.0, 100.0);
        let mut names: Vec<_> = sortable
            .semantics()
            .actions
            .iter()
            .map(|action| action.name.clone())
            .collect();
        names.sort();
        assert_eq!(names, vec!["select_row", "sort"]);

        let mut filtered = Table::new("filtered")
            .column(TableColumn::flex("a"))
            .row(vec!["x".into()])
            .row(vec!["y".into()]);
        arrange(&mut filtered, 200.0, 100.0);
        assert!(filtered.set_visible_rows(std::iter::empty::<usize>()));
        assert!(!filtered.focusable(), "过滤后零可见行时不得保留焦点入口");
        assert!(filtered.semantics().actions.is_empty());
        let children = filtered.a11y_virtual_children();
        let header = children
            .iter()
            .find(|node| node.id == "filtered#hdr")
            .expect("零可见行表仍可暴露列标题");
        assert!(header
            .children
            .iter()
            .all(|column| column.semantics.actions.is_empty()));
    }

    #[test]
    fn disabled_table_rejects_input_and_preserves_state_with_opacity() {
        let mut t = Table::new("t")
            .column(TableColumn::fixed("a", 100.0))
            .column(TableColumn::fixed("b", 100.0))
            .multi_select(true);
        t.set_rows(
            (0..30)
                .map(|i| vec![i.to_string(), format!("v{i}")])
                .collect(),
        );
        arrange(&mut t, 200.0, 100.0);
        assert!(t.sort_by(0, SortOrder::Descending));
        assert!(t.select_many([1, 3, 5]));
        let _ = t.set_offset(24.0);

        let selected = t.selected_indices();
        let active = t.selected_index();
        let offset = t.offset;
        let sort_keys = t.sort_keys().to_vec();
        let rows = t.rows.clone();

        let mut focus_ctx = EventCtx::new(Some("t".into()), Size::new(200.0, 100.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            t.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(t.focused && t.focus_visible);
        let row = t.display_row_rect(1);
        let mut hover_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            t.event(
                &mut hover_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(row.x + 4.0, row.y + row.h * 0.5),
                },
            ),
            EventResult::Redraw
        );
        assert!(t.hovered_row.is_some());
        t.bar_dragging = true;
        t.resize_drag = Some(ColumnResize {
            boundary: 0,
            start_x: 10.0,
            left_width: 100.0,
            right_width: 100.0,
            moved: false,
        });
        t.pressed = Some(TablePressTarget::Header { column: 0 });
        t.last_cell_click = Some((Instant::now(), 0, 0));

        assert!(t.set_disabled(true));
        assert!(!t.set_disabled(true), "重复禁用不报告状态变化");
        assert!(t.is_disabled());
        assert!(!t.focusable());
        assert!(!t.focused && !t.focus_visible);
        assert_eq!(t.hovered_row, None);
        assert_eq!(t.hovered_header, None);
        assert!(!t.bar_dragging);
        assert!(t.resize_drag.is_none());
        assert!(t.pressed.is_none());
        assert!(t.last_cell_click.is_none());
        assert_eq!(t.selected_indices(), selected);
        assert_eq!(t.selected_index(), active);
        assert_eq!(t.offset, offset);
        assert_eq!(t.sort_keys(), sort_keys.as_slice());
        assert_eq!(t.rows, rows);

        let semantics = t.semantics();
        assert!(semantics.disabled);
        assert!(
            semantics.actions.is_empty(),
            "禁用表不得声明可执行的无障碍动作"
        );
        let children = t.a11y_virtual_children();
        assert!(!children.is_empty());
        assert!(children.iter().all(|node| node.semantics.disabled));
        assert!(t
            .a11y_virtual_event(
                "t#r0c0",
                &UiEvent::Action {
                    name: "click".into(),
                    args: y901_ui::json::Json::obj(),
                },
            )
            .is_none());

        let mut input_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let row = t.display_row_rect(0);
        let row_pos = Pos::new(row.x + 4.0, row.y + row.h * 0.5);
        assert_eq!(
            t.event(
                &mut input_ctx,
                &UiEvent::MouseDown {
                    pos: row_pos,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            t.event(
                &mut input_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Down,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            t.event(
                &mut input_ctx,
                &UiEvent::Wheel {
                    pos: row_pos,
                    delta: -120.0,
                    mods: Modifiers::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            t.event(
                &mut input_ctx,
                &UiEvent::Action {
                    name: "select_row".into(),
                    args: y901_ui::json::Json::obj().set("row", 7_i32),
                },
            ),
            EventResult::Ignored
        );
        let (boundary_x, boundary_w) = t.column_layout()[0];
        assert_eq!(
            t.cursor_at(Pos::new(boundary_x + boundary_w, HEADER_H * 0.5)),
            Cursor::Default
        );

        let mut tokens = ThemeTokens::DEFAULT;
        tokens.disabled_opacity = 0.6;
        let mut recorder = PaintRecorder::new(Theme::DARK.with_tokens(tokens));
        t.render(&mut recorder);
        assert_eq!(recorder.opacity_pushes, vec![0.6]);
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert!(recorder
            .fills
            .iter()
            .all(|fill| (fill.opacity - 0.6).abs() < 1e-6));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| (stroke.opacity - 0.6).abs() < 1e-6));
        assert!(recorder
            .texts
            .iter()
            .all(|text| (text.opacity - 0.6).abs() < 1e-6));
        assert!(recorder.texts.iter().any(|text| text.text == "a"));
        assert_eq!(recorder.clip_depth, 0);
        assert!(!recorder.clip_mismatch);

        assert!(t.set_disabled(false));
        assert!(!t.is_disabled());
        assert!(t.focusable());
        assert_eq!(
            t.cursor_at(Pos::new(boundary_x + boundary_w, HEADER_H * 0.5)),
            Cursor::ResizeHorizontal
        );
        let mut action_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            t.event(
                &mut action_ctx,
                &UiEvent::Action {
                    name: "select_row".into(),
                    args: y901_ui::json::Json::obj().set("row", 7_i32),
                },
            ),
            EventResult::Relayout
        );
        assert_eq!(t.selected_index(), Some(7));
    }

    #[test]
    fn typography_table_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut table = Table::new("styled.table")
            .label("Styled table")
            .typography(typography.clone())
            .column(TableColumn::fixed("Name", 120.0))
            .column(TableColumn::fixed("Size", 80.0))
            .row(vec!["Alpha".into(), "1".into()])
            .row(vec!["Beta".into(), "2".into()]);
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = table.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );

        assert_eq!(
            table.row_h(),
            ROW_H,
            "20px styled line fits the 28px baseline row"
        );
        assert_eq!(
            table.header_height(),
            HEADER_H,
            "20px styled line fits the 32px baseline header"
        );
        assert_eq!(size.h, HEADER_H + 2.0 * ROW_H);
        assert_eq!(table.ink_overflow(&probe), Some(6.0));
        assert!(probe.line_height_styled_calls.get() >= 2);

        table.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &probe, &mut cache);
        let mut render_probe = StyledProbe::default();
        table.render(&mut render_probe);

        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        let texts = calls
            .iter()
            .map(|call| call.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(texts, vec!["Alpha", "1", "Beta", "2", "Name", "Size"]);
        let pad = ThemeTokens::DEFAULT.spacing.md;
        let first_row_y = HEADER_H + (ROW_H - STYLED_HEIGHT) * 0.5;
        let second_row_y = HEADER_H + ROW_H + (ROW_H - STYLED_HEIGHT) * 0.5;
        let header_y = (HEADER_H - STYLED_HEIGHT) * 0.5;
        let expected_y = [
            first_row_y,
            first_row_y,
            second_row_y,
            second_row_y,
            header_y,
            header_y,
        ];
        let expected_x = [pad, 120.0 + pad, pad, 120.0 + pad, pad, 120.0 + pad];
        for (index, call) in calls.iter().enumerate() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
            assert!((call.origin.x - expected_x[index]).abs() < 1e-4);
            assert!((call.origin.y - expected_y[index]).abs() < 1e-4);
        }
    }

    struct TallStyledProbe {
        draws: RefCell<Vec<(Pos, String)>>,
        legacy_draws: std::cell::Cell<usize>,
    }

    impl Default for TallStyledProbe {
        fn default() -> Self {
            Self {
                draws: RefCell::new(Vec::new()),
                legacy_draws: std::cell::Cell::new(0),
            }
        }
    }

    impl TextMetrics for TallStyledProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn styled_metrics_supported(&self) -> bool {
            true
        }

        fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
            Size::new(text.chars().count() as f32 * 6.0, 48.0)
        }

        fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
            48.0
        }

        fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
            (0.0, 48.0)
        }
    }

    impl RenderCtx for TallStyledProbe {
        fn size(&self) -> Size {
            Size::new(200.0, 200.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            self.legacy_draws.set(self.legacy_draws.get() + 1);
            0.0
        }

        fn draw_text_directional_styled(
            &mut self,
            origin: Pos,
            text: &str,
            _style: &TextStyle,
            _typography: &TypographyStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.draws.borrow_mut().push((origin, text.to_owned()));
            text.chars().count() as f32 * 6.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    #[test]
    fn typography_table_grows_rows_and_header_to_fit_styled_line_height() {
        use crate::typography_test_support::probe_typography;

        let mut table = Table::new("styled.tall")
            .typography(probe_typography())
            .column(TableColumn::fixed("Name", 120.0))
            .column(TableColumn::fixed("Size", 80.0))
            .row(vec!["Alpha".into(), "1".into()])
            .row(vec!["Beta".into(), "2".into()]);
        let metrics = TallStyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = table.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 300.0)),
            &mut cache,
        );

        assert_eq!(table.header_height(), 48.0);
        assert_eq!(table.row_h(), 48.0);
        assert_eq!(size.h, 48.0 + 2.0 * 48.0);

        table.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &metrics, &mut cache);
        assert_eq!(table.display_row_rect(0).y, 48.0);
        assert_eq!(table.display_row_rect(0).h, 48.0);
        assert_eq!(table.display_row_rect(1).y, 96.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 300.0));
        assert_eq!(
            table.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, table.display_row_rect(1).y + 1.0),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(
            table.hovered_row,
            Some(1),
            "hit testing must use the grown row geometry"
        );

        let mut render_probe = TallStyledProbe::default();
        table.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let draws = render_probe.draws.borrow();
        let texts = draws
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(texts, vec!["Alpha", "1", "Beta", "2", "Name", "Size"]);
        assert!((draws[0].0.y - table.display_row_rect(0).y).abs() < 1e-4);
        assert!((draws[2].0.y - table.display_row_rect(1).y).abs() < 1e-4);
        assert!(draws[4].0.y.abs() < 1e-4);
        assert!(draws[5].0.y.abs() < 1e-4);
    }

    #[test]
    fn typography_table_editing_cell_uses_styled_hooks_for_buffer_and_error() {
        use crate::typography_test_support::{probe_typography, StyledProbe};

        let typography = probe_typography();
        let mut table = Table::new("styled.edit")
            .typography(typography.clone())
            .column(TableColumn::fixed("Name", 200.0))
            .row(vec!["Alpha".into()])
            .editable(true)
            .cell_validator(|_| Err("invalid value".to_string()));
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = table.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        table.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &probe, &mut cache);
        assert!(table.begin_cell_edit(0, 0));
        assert!(table.set_editing_text("Beta"));
        assert!(
            !table.commit_cell_edit(),
            "validator must keep the edit active"
        );
        assert_eq!(table.edit_error(), Some("invalid value"));

        let mut render_probe = StyledProbe::default();
        table.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        let texts = calls
            .iter()
            .map(|call| call.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(texts, vec!["Beta", "!", "Name"]);
        assert!(calls.iter().all(|call| call.typography == typography));
        assert!(calls.iter().all(|call| call.style.size == Some(18.0)));
        assert!(
            calls[1].origin.x > calls[0].origin.x,
            "error badge stays at the right edge"
        );
        assert!(
            table.last_ime_caret_rect.is_some(),
            "styled editing must still publish the caret rectangle"
        );
    }

    #[test]
    fn legacy_table_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut table = Table::new("legacy.table")
            .column(TableColumn::fixed("Name", 120.0))
            .column(TableColumn::fixed("Size", 80.0))
            .row(vec!["Alpha".into(), "1".into()])
            .row(vec!["Beta".into(), "2".into()]);
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = table.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(table.row_h(), ROW_H);
        assert_eq!(table.header_height(), HEADER_H);
        assert_eq!(table.ink_overflow(&probe), None);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        table.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &probe, &mut cache);

        let mut render_probe = StyledProbe::default();
        table.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(render_probe.legacy_draws.get(), 6);
    }
}
