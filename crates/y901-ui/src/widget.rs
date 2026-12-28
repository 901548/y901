//! Widget trait 与三类上下文。
//!
//! 框架的全部"平台假设"都收敛在 `TextMetrics` 和 `RenderCtx` 两个 trait 里：
//! 框架自己不知道 D3D11、DirectWrite、Win32，也不知道任何具体业务。
//! 应用层提供实现，组件只依赖 trait。

use crate::color::{Color, TextStyle};
use crate::event::{EventResult, FocusSource, MouseButton, PointerId, PointerKind, UiEvent};
use crate::geometry::{Affine2D, Edges, Pos, Rect, Size};
use crate::image::TextureId;
use crate::text_store::{TextStoreCapabilities, TextStoreSnapshot};
use crate::theme::ThemeTokens;
use crate::typography::{FontGeneration, FontMetrics, TypographyStyle};
use std::ops::Range;
use std::sync::Arc;
use web_time::Duration;

/// 平台未提供双击时间时的通用兜底（400ms）。
///
/// 桌面运行时会在读取系统设置后通过 [`crate::UiTree::set_double_click_window`]
/// 注入真实值；Web 或无法查询平台设置的宿主继续使用该默认值。
pub const DEFAULT_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);

/// 文本行的基础方向。
///
/// `Auto` 保持历史行为：由后端按文本内容自行判定。显式方向用于让调用方
/// 把一个只含中性标点的样式片段放进 RTL/LTR 上下文中 shaping 与绘制，
/// 例如 RTL 段落里的 `()`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextDirection {
    /// 由文本内容自动判定（默认、兼容旧像素行为）。
    #[default]
    Auto,
    /// 强制从左到右。
    Ltr,
    /// 强制从右到左。
    Rtl,
}

/// 一条已经按段落级 Bidi 解析、可直接按视觉顺序绘制的文本 run。
///
/// `range` 相对所属行文本的起点，按 UTF-8 字节计。run 列表必须覆盖行内的
/// 非空文本且保持视觉顺序；同一 run 内的字符共享 `direction` 上下文。
///
/// 与逐行重新调用 Bidi 算法相比，保留段落级 run 可以避免软换行改变中性字符、
/// 数字与标点的层级，从而保证排版光标和最终像素顺序一致。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRun {
    /// 行内视觉 run 的 UTF-8 字节区间。
    pub range: std::ops::Range<usize>,
    /// 该 run 的显式方向。
    pub direction: TextDirection,
}

/// 一个"请求挂浮层"的工厂：组件在事件里只提交工厂，
/// 真正构建 + 挂载由框架在 `finish_dispatch` 统一做。
///
/// 为什么是工厂而不是现成 widget：事件处理期间组件只有 `&mut EventCtx`，
/// 拿不到 `UiTree`；工厂在分发结束后才调用，避开借用冲突，
/// 也避免了"弹出失败但已经构造了一半"的浪费。
pub struct PopupRequest {
    /// 上层提交的工厂（只调一次）。
    pub factory: Box<dyn FnOnce() -> Box<dyn Widget>>,
    /// 触发控件的屏幕矩形。
    pub anchor: Rect,
    /// 是否模态（阻塞底层事件）。
    pub modal: bool,
}

/// `EventCtx::popup_requests` 中某个请求的动态锚点元数据。
///
/// 独立于公开的 [`PopupRequest`] 保存，避免给它增加字段而破坏下游结构体字面量。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FollowingPopupRequest {
    pub index: usize,
    pub owner: String,
}

/// 鼠标光标形状。框架只声明"想要什么"，具体映射到平台由应用层负责。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    /// 默认输入类型：只声明动作名，不约定参数形状。
    Default,
    /// 可点击（按钮、链接）
    Pointer,
    /// 文本输入
    Text,
    /// 左右拖拽（竖向分割条）
    ResizeHorizontal,
    /// 上下拖拽（横向分割条）
    ResizeVertical,
    /// 抓取/拖动中
    Grab,
}

/// 挂载上下文：组件在 `on_mount` 里订阅响应式数据时用。
pub struct MountCtx {
    /// 本节点 id（订阅时用作 owner）。
    pub id: String,
    /// 共享失效队列：Signal 变化时往里推 id。
    pub invalidation: crate::signal::Invalidation,
}

impl MountCtx {
    /// 建立挂载上下文。`invalidation` 是后台任务请求重绘的通道——组件挂载时拿到它，就能在不持有 `UiTree` 的情况下通知界面刷新。
    pub fn new(id: impl Into<String>, invalidation: crate::signal::Invalidation) -> Self {
        Self {
            id: id.into(),
            invalidation,
        }
    }
}
/// 组件的语义角色。给外部工具看的那一层。
///
/// **不是枚举**：框架只提供一组约定常量（panel / button / text …），
/// 业务角色（例如终端、文件树）由组件库或应用自己定义：
///
/// ```
/// use y901_ui::Role;
/// pub const ROLE_TIMELINE: Role = Role("timeline");
/// ```
///
/// 这样框架永远不会因为"多了一种业务"而需要改代码。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Role(pub &'static str);

impl Role {
    /// 容器面板；也是未知角色的回退槽位。
    pub const PANEL: Role = Role("panel");
    /// 窗口背景（与面板分开：窗口色通常是整屏底色）。
    pub const WINDOW: Role = Role("window");
    /// 普通文本。
    pub const TEXT: Role = Role("text");
    /// 按钮；同时被用作"可交互块"的通用外观。
    pub const BUTTON: Role = Role("button");
    /// 文本输入框。
    pub const TEXT_INPUT: Role = Role("text_input");
    /// 搜索输入框。
    ///
    /// 与 [`Role::TEXT_INPUT`] 共用单行编辑与主题槽，但无障碍层导出独立的
    /// 搜索语义（AccessKit `SearchInput`、ARIA `searchbox`）。
    pub const SEARCH_INPUT: Role = Role("search_input");
    /// 数值输入框（读屏器念"数值调节框"，带当前值、范围与步长）。
    ///
    /// 视觉上仍复用 `text_input` 色槽（见 `Theme::slot`），但它不是普通
    /// 文本框：平台层据此导出 `SpinButton` / `spinbutton` 语义，同时仍把它
    /// 当作可编辑文本控件处理键盘与 IME。
    pub const NUMBER_INPUT: Role = Role("number_input");
    /// 列表容器。
    pub const LIST: Role = Role("list");
    /// 列表项（与容器分开：选中态通常只作用于项）。
    pub const LIST_ITEM: Role = Role("list_item");
    /// 滚动条。
    pub const SCROLLBAR: Role = Role("scrollbar");

    // ---- 语义角色（给无障碍用；与"主题色槽"是两回事）----
    //
    // 为什么要分开：`Role` 原本被当成**主题色槽**用（`Theme` 只有 8 个槽位），于是
    // 开关/滑杆/复选框只能报 `BUTTON`、告警只能报 `PANEL` —— 读屏器因此把它们**念成按钮/分组**。
    // 正确做法是让 `role()` 报真实语义，而**主题槽位**在 `Theme::slot()` 里做别名映射
    // （switch/slider/checkbox → button 槽，alert → panel 槽），颜色与以前完全一致。

    /// 开关（读屏器念"开关"，带开/关状态）。
    pub const SWITCH: Role = Role("switch");
    /// 滑杆（读屏器念"滑杆" + 当前值 + 范围）。
    pub const SLIDER: Role = Role("slider");
    /// 复选框（读屏器念"复选框" + 勾选状态）。
    pub const CHECKBOX: Role = Role("checkbox");
    /// 告警（assertive 实时区域，读屏器应主动播报）。
    pub const ALERT: Role = Role("alert");
    /// 表格/列表的一行（虚拟化行由容器合成，不是真实 widget）。
    pub const ROW: Role = Role("row");
    /// 表格的一个单元格。
    pub const CELL: Role = Role("cell");
    /// 网格的一个单元格（日历等二维交互网格；普通表格仍用 [`Role::CELL`]）。
    ///
    /// 与 `CELL` 分开是因为 WAI-ARIA / AccessKit 对 `gridcell` 的键盘与
    /// 活动后代语义有专门约定：读屏器会把网格单元格当作可在二维方向键中
    /// 移动的交互项，而不是静态表格单元。
    pub const GRID_CELL: Role = Role("grid_cell");
    /// 树的一个节点项。
    pub const TREE_ITEM: Role = Role("tree_item");
    /// 表格（读屏器按"表格"播报，可进入其行/单元格）。
    pub const TABLE: Role = Role("table");
    /// 树视图（读屏器按"树"播报，可展开/折叠）。
    pub const TREE: Role = Role("tree");
    /// 表格的列标题（读屏器念"名称"，再念该列的值）。
    pub const COLUMN_HEADER: Role = Role("column_header");
    /// 下拉框（读屏器念"下拉框/组合框"，带展开/折叠）。
    pub const COMBOBOX: Role = Role("combobox");
    /// 列表框（下拉框弹出的选项容器）。
    pub const LISTBOX: Role = Role("listbox");
    /// 列表框中的一个选项。
    pub const OPTION: Role = Role("option");
    /// 进度条（读屏器念"进度条" + 百分比）。
    pub const PROGRESS: Role = Role("progress");
    /// 单选组（读屏器念"单选组"，组内各项是 radio）。
    pub const RADIO_GROUP: Role = Role("radio_group");
    /// 单选组中的一个选项（虚拟节点，由组容器合成）。
    pub const RADIO: Role = Role("radio");
    /// 菜单（右键菜单/下拉菜单容器）。
    pub const MENU: Role = Role("menu");
    /// 菜单栏。
    pub const MENU_BAR: Role = Role("menu_bar");
    /// 菜单项（菜单栏标题或下拉菜单中的一项）。
    pub const MENU_ITEM: Role = Role("menu_item");
    /// 分隔条（读屏器念"分隔条" + 当前比例，可键盘调整）。
    pub const SPLITTER: Role = Role("splitter");
    /// 标签栏（容纳多个标签，读屏器念"标签列表"）。
    pub const TAB_LIST: Role = Role("tab_list");
    /// 单个标签页签。
    pub const TAB: Role = Role("tab");
    /// 工具提示（随鼠标出现的说明文字）。
    pub const TOOLTIP: Role = Role("tooltip");
    /// 表单字段包装（读屏器按“分组”播报，随后进入真正的输入控件）。
    pub const FORM_FIELD: Role = Role("form_field");
    /// 通用分组容器（读屏器按“分组”播报，不暗示表单语义）。
    pub const GROUP: Role = Role("group");
    /// 状态栏或状态摘要（读屏器作为 polite live region 播报）。
    pub const STATUS: Role = Role("status");
    /// 图像、图表等以视觉内容为主的节点。
    ///
    /// 无障碍层映射为 AccessKit `Image` / ARIA `img`；调用方仍需提供
    /// 非空的 `label` 或 `description`，不能只依赖像素表达信息。
    pub const IMAGE: Role = Role("image");

    /// 角色名；语义树与主题查表都用它作为稳定标识。
    pub const fn as_str(self) -> &'static str {
        self.0
    }

    /// 是否是会直接编辑文本的角色。
    ///
    /// 平台层不要逐处比较 `TEXT_INPUT`：数值框同样是可编辑文本控件，
    /// 新增一种文本编辑角色时，漏改一处就会让某个后端的按键 / IME 行为失效。
    pub fn is_text_editing(self) -> bool {
        self == Role::TEXT_INPUT || self == Role::SEARCH_INPUT || self == Role::NUMBER_INPUT
    }
}

impl Default for Role {
    fn default() -> Self {
        Role::PANEL
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// 主轴方向。只有这两种——够了，也是刻意保持简单。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Axis {
    #[default]
    /// 水平主轴（子控件从左到右排列）。
    Horizontal,
    /// 垂直主轴（从上到下）。
    Vertical,
}

/// 单个维度的尺寸约束。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Dimension {
    /// 由内容决定。
    #[default]
    Auto,
    /// 固定逻辑像素。
    Px(f32),
    /// 占父容器剩余空间的权重（flex-grow）。
    Flex(f32),
    /// 父容器尺寸的百分比。
    Percent(f32),
}

impl Dimension {
    /// 把"可用空间 + 内容尺寸"解析成最终长度。为什么需要它：`Auto` 要知道内容多大、`Fill` 要吃掉剩余、`Fixed` 无视两者——三者必须用同一处逻辑，否则父容器各写一遍就会不一致。
    pub fn resolve(&self, available: f32, content: f32) -> f32 {
        match *self {
            Dimension::Auto => content,
            Dimension::Px(v) => v,
            Dimension::Flex(_) => content,
            Dimension::Percent(p) => available * (p / 100.0),
        }
    }

    /// 弹性权重（`Flex(f)` 返回 `Some(f)`，其余 `None`）。父容器据此分配剩余空间。
    pub fn flex_factor(&self) -> Option<f32> {
        match *self {
            Dimension::Flex(f) if f > 0.0 => Some(f),
            _ => None,
        }
    }

    /// 是否是弹性尺寸（`Fill` 或 `Flex`）。
    pub fn is_flex(&self) -> bool {
        matches!(self, Dimension::Flex(f) if *f > 0.0)
    }
}

/// **交叉轴对齐**（Flex 的 `align-items`）。
///
/// 默认 `Stretch` = **加这个能力之前的行为**（Auto 子项拿满交叉轴），
/// 所以不显式设置的布局**逐像素不变**。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    /// 交叉轴起点（`Stretch` 之外的子项按内容尺寸）。
    Start,
    /// 交叉轴居中。
    Center,
    /// 交叉轴终点。
    End,
    /// 按子控件首基线对齐（仅水平 Flex 的主轴行内有效；其余位置退化为起点）。
    Baseline,
    /// 占满交叉轴（默认；`Dimension::Auto` 子项拿满）。
    #[default]
    Stretch,
}

/// 布局方向（Flex 逻辑轴）。
///
/// 只影响 Flex 的物理落位：`Horizontal` 主轴反向，`Vertical` 交叉轴
/// （水平方向）的起点/终点互换。树序、绘制遍历与焦点遍历保持不变。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutDirection {
    /// 从左到右（默认）。
    #[default]
    Ltr,
    /// 从右到左。
    Rtl,
}

/// 控件可见性。
///
/// 隐藏控件仍参与父容器的测量与排布（保留占位），但从绘制、命中、焦点遍历、
/// 拖放目标、指针捕获有效性与无障碍快照中移除。需要彻底不占位时，应从父容器
/// 移除节点（走正常卸载生命周期），而不是依赖布局跳过。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    /// 正常显示并参与交互（默认）。
    #[default]
    Visible,
    /// 保留布局占位，但不绘制、不命中、不可聚焦、不进入语义树。
    Hidden,
}

/// **主轴分布**（Flex 的 `justify-content`）。
///
/// 默认 `Start` = **加这个能力之前的行为**（从起点依次紧排，剩余空间留在尾部）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Justify {
    /// 起点紧排（默认）。
    #[default]
    Start,
    /// 居中。
    Center,
    /// 靠终点。
    End,
    /// 首尾贴边，间距均分（`n == 1` 时退化为 `Start`）。
    SpaceBetween,
    /// 每项两侧等间距（首尾也有半份间距）。
    SpaceAround,
}

/// 绝对定位锚点（逻辑像素，按 DPI 缩放，相对父容器内容盒）。
///
/// 每一边为 `Some(v)` 表示距对应边的偏移；`None` 表示该边不约束。
/// 两个相对边同时给出且对应轴尺寸为 `Auto` / `Flex` 时，该项沿该轴拉伸。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AbsolutePlacement {
    /// 距父容器内容盒左边的偏移。
    pub left: Option<f32>,
    /// 距父容器内容盒上边的偏移。
    pub top: Option<f32>,
    /// 距父容器内容盒右边的偏移。
    pub right: Option<f32>,
    /// 距父容器内容盒下边的偏移。
    pub bottom: Option<f32>,
}

impl AbsolutePlacement {
    /// 无偏移（定位到父容器内容盒左上角）。
    pub const fn new() -> Self {
        Self {
            left: None,
            top: None,
            right: None,
            bottom: None,
        }
    }

    /// 四边贴满父容器内容盒。
    pub const fn fill() -> Self {
        Self {
            left: Some(0.0),
            top: Some(0.0),
            right: Some(0.0),
            bottom: Some(0.0),
        }
    }

    /// 设置左边偏移。
    pub const fn left(mut self, value: f32) -> Self {
        self.left = Some(value);
        self
    }

    /// 设置上边偏移。
    pub const fn top(mut self, value: f32) -> Self {
        self.top = Some(value);
        self
    }

    /// 设置右边偏移。
    pub const fn right(mut self, value: f32) -> Self {
        self.right = Some(value);
        self
    }

    /// 设置下边偏移。
    pub const fn bottom(mut self, value: f32) -> Self {
        self.bottom = Some(value);
        self
    }

    /// 水平方向贴满（`left = right = offset`）。
    pub const fn stretch_x(mut self, offset: f32) -> Self {
        self.left = Some(offset);
        self.right = Some(offset);
        self
    }

    /// 垂直方向贴满（`top = bottom = offset`）。
    pub const fn stretch_y(mut self, offset: f32) -> Self {
        self.top = Some(offset);
        self.bottom = Some(offset);
        self
    }
}

/// 组件在父容器里的伸缩参数。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlexItem {
    /// 宽度约束。
    pub width: Dimension,
    /// 高度约束。
    pub height: Dimension,
    /// 主轴基准尺寸（flex-basis）。
    ///
    /// `Auto` 时主轴按 `width` / `height`（或内容）解析；非 `Auto` 时优先于
    /// `width` / `height` 作为主轴基准，并参与剩余空间与溢出计算。
    pub basis: Dimension,
    /// 主轴收缩权重（flex-shrink）。默认 `0.0` = 不收缩（保持历史溢出行为）。
    ///
    /// 主轴内容总长超过容器可用长度时，可收缩项按 `shrink × 基准尺寸`
    /// 的比例分担缺口，且不会低于各自的 min 约束。
    pub shrink: f32,
    /// 元素外边距（逻辑像素，按 DPI 缩放）。布局分配给元素的矩形之外的空间。
    pub margin: Edges,
    /// 宽高比（`width / height`）。仅正有限值生效。
    ///
    /// 一条轴为 `Auto` 时，由另一轴的确定尺寸按比例推导；两轴都显式时不覆盖。
    pub aspect_ratio: Option<f32>,
    /// 绝对定位（`position: absolute`）。`None`（默认）= 参与 Flex 正常流。
    ///
    /// `Some` 时该项脱离主轴/交叉轴分配，不贡献容器自然尺寸，也不参与换行分组；
    /// 在 arrange 阶段按 [`AbsolutePlacement`] 相对**父容器内容盒**（去掉 padding）
    /// 定位。`basis` / grow / shrink 对绝对定位项不生效。
    pub absolute: Option<AbsolutePlacement>,
    /// 宽度下界；`Px(0.0)`（默认）= 无下界。
    pub min_width: Dimension,
    /// 宽度上界；`Auto`（默认）= 无上界。
    pub max_width: Dimension,
    /// 高度下界；`Px(0.0)`（默认）= 无下界。
    pub min_height: Dimension,
    /// 高度上界；`Auto`（默认）= 无上界。
    pub max_height: Dimension,
    /// 视觉相对偏移（DIP）：只平移最终子矩形，不参与测量、自然尺寸、
    /// 兄弟排列或 Grid 轨道分配。Flex 与 Grid 共享该规则；默认 `(0.0, 0.0)`。
    pub relative_offset: (f32, f32),
    /// Flex 视觉顺序（`order`）。数值小的项先排；相等时保持树序。
    ///
    /// 只改变 Flex 的布局/绘制落位，不重排 `children()`，因此组件身份、
    /// 指针捕获与树遍历顺序保持稳定。默认 `0`。
    pub order: i32,
}

impl FlexItem {
    /// 无 min/max 限制的默认值（供各构造器 `..` 展开）。
    pub const NO_LIMITS: Self = Self {
        width: Dimension::Auto,
        height: Dimension::Auto,
        basis: Dimension::Auto,
        shrink: 0.0,
        margin: Edges::ZERO,
        aspect_ratio: None,
        absolute: None,
        min_width: Dimension::Px(0.0),
        max_width: Dimension::Auto,
        min_height: Dimension::Px(0.0),
        max_height: Dimension::Auto,
        relative_offset: (0.0, 0.0),
        order: 0,
    };

    /// 两个方向都填满可用空间（最常用）。
    pub const fn fill() -> Self {
        Self {
            width: Dimension::Flex(1.0),
            height: Dimension::Flex(1.0),
            ..Self::NO_LIMITS
        }
    }

    /// 固定尺寸。任一轴传 0.0 表示"该轴不强制"，交给内容或父容器决定。
    pub const fn fixed(w: f32, h: f32) -> Self {
        Self {
            width: if w > 0.0 {
                Dimension::Px(w)
            } else {
                Dimension::Auto
            },
            height: if h > 0.0 {
                Dimension::Px(h)
            } else {
                Dimension::Auto
            },
            ..Self::NO_LIMITS
        }
    }

    /// 固定宽度，高度按内容。
    pub const fn width(w: f32) -> Self {
        Self {
            width: Dimension::Px(w),
            height: Dimension::Auto,
            ..Self::NO_LIMITS
        }
    }

    /// 固定高度，宽度按内容。
    pub const fn height(h: f32) -> Self {
        Self {
            width: Dimension::Auto,
            height: Dimension::Px(h),
            ..Self::NO_LIMITS
        }
    }

    /// 按权重瓜分剩余空间（`factor` 越大占比越高）。
    pub const fn grow(factor: f32) -> Self {
        Self {
            width: Dimension::Flex(factor),
            height: Dimension::Flex(factor),
            ..Self::NO_LIMITS
        }
    }

    /// 主轴基准尺寸（`flex-basis`）。
    pub const fn basis(mut self, basis: Dimension) -> Self {
        self.basis = basis;
        self
    }

    /// 主轴收缩权重（`flex-shrink`）；负值按 0 处理。
    pub const fn shrink(mut self, factor: f32) -> Self {
        self.shrink = if factor > 0.0 { factor } else { 0.0 };
        self
    }

    /// 设置四边外边距（逻辑像素）。
    pub const fn margin(mut self, margin: Edges) -> Self {
        self.margin = margin;
        self
    }

    /// 设置宽高比（`width / height`）；非正值等同于不设置。
    pub const fn aspect_ratio(mut self, ratio: f32) -> Self {
        self.aspect_ratio = if ratio > 0.0 { Some(ratio) } else { None };
        self
    }

    /// 设置视觉相对偏移（DIP）；非有限值按 0 处理。
    ///
    /// 只影响最终子矩形的位置，不改变测量尺寸、兄弟 flow 或 Grid
    /// 轨道。用于 badge、焦点环和浮层内容的轻微视觉微调。
    pub const fn relative_offset(mut self, x: f32, y: f32) -> Self {
        self.relative_offset = (x, y);
        self
    }

    /// 设置 Flex 视觉顺序；相等顺序保持树序。
    pub const fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// 设置绝对定位（脱离 Flex 流，相对父容器内容盒定位）。
    pub const fn absolute(mut self, placement: AbsolutePlacement) -> Self {
        self.absolute = Some(placement);
        self
    }

    /// 宽度下界（逻辑像素）。
    pub const fn min_width(mut self, w: f32) -> Self {
        self.min_width = Dimension::Px(w);
        self
    }

    /// 宽度上界（逻辑像素）。
    pub const fn max_width(mut self, w: f32) -> Self {
        self.max_width = Dimension::Px(w);
        self
    }

    /// 高度下界（逻辑像素）。
    pub const fn min_height(mut self, h: f32) -> Self {
        self.min_height = Dimension::Px(h);
        self
    }

    /// 高度上界（逻辑像素）。
    pub const fn max_height(mut self, h: f32) -> Self {
        self.max_height = Dimension::Px(h);
        self
    }

    /// 两个方向同一下界。
    pub const fn min(mut self, v: f32) -> Self {
        self.min_width = Dimension::Px(v);
        self.min_height = Dimension::Px(v);
        self
    }

    /// 两个方向同一上界。
    pub const fn max(mut self, v: f32) -> Self {
        self.max_width = Dimension::Px(v);
        self.max_height = Dimension::Px(v);
        self
    }
}

/// 轴掩码：用来表达"哪个方向无界"。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Axis2(u8);

impl Axis2 {
    /// 无轴。
    pub const NONE: Axis2 = Axis2(0);
    /// 仅水平轴。
    pub const H: Axis2 = Axis2(1);
    /// 仅垂直轴。
    pub const V: Axis2 = Axis2(2);
    /// 两个轴。
    pub const BOTH: Axis2 = Axis2(3);

    /// 是否包含某个轴（位运算，用于约束传播）。
    pub const fn contains(self, other: Axis2) -> bool {
        self.0 & other.0 != 0
    }

    /// 合并两个轴集合。
    pub const fn union(self, other: Axis2) -> Axis2 {
        Axis2(self.0 | other.0)
    }

    /// 是否至少含一个轴。
    pub const fn any(self) -> bool {
        self.0 != 0
    }
}

/// 布局约束：父节点给子节点的可用空间上下限。
///
/// `unbounded` 显式标记哪个方向"没有上限"（ScrollView 的内容测量）。
/// 关键约定：**`measure` 返回的永远是有限的内容尺寸**，约束里的 `INFINITY`
/// 只表示"你可以任意高/宽"，绝不允许出现在返回值里。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Constraints {
    /// 尺寸上限。`f32::INFINITY` 表示该方向不设限（滚动内容常用）。
    pub max: Size,
    /// 尺寸下限；布局不会把子控件压到比它更小。
    pub min: Size,
    /// 哪些方向是无界的。为什么单独一个字段：`max` 里的 `INFINITY` 无法区分"父容器允许无限"与"测量时人为放开"，布局需要知道是哪种。
    pub unbounded: Axis2,
}

impl Constraints {
    /// 宽松约束：上界给定，下界为 0（子控件可以更小）。
    pub const fn loose(max: Size) -> Self {
        Self {
            max,
            min: Size::ZERO,
            unbounded: Axis2::NONE,
        }
    }

    /// 紧约束：上下界都是 `size`（子控件必须正好这么大）。
    pub const fn tight(size: Size) -> Self {
        Self {
            max: size,
            min: size,
            unbounded: Axis2::NONE,
        }
    }

    /// 主轴无界：ScrollView 用它测量"内容到底多高/多宽"。
    ///
    /// `cross` 是交叉轴的有限上限。返回值里 `max` 对应轴是 `INFINITY`，
    /// 但 `constrain()` 会把它夹成内容尺寸，永不外泄。
    pub fn unbounded_main(axis: crate::Axis, cross: Size) -> Self {
        match axis {
            crate::Axis::Vertical => Self {
                max: Size::new(cross.w, f32::INFINITY),
                min: Size::ZERO,
                unbounded: Axis2::V,
            },
            crate::Axis::Horizontal => Self {
                max: Size::new(f32::INFINITY, cross.h),
                min: Size::ZERO,
                unbounded: Axis2::H,
            },
        }
    }

    /// 该方向是否无界（滚动容器据此决定要不要撑开）。
    pub fn is_unbounded(&self, axis: crate::Axis) -> bool {
        match axis {
            crate::Axis::Horizontal => self.unbounded.contains(Axis2::H),
            crate::Axis::Vertical => self.unbounded.contains(Axis2::V),
        }
    }

    /// 把内容尺寸夹进约束。
    ///
    /// 注意：`min` 可能是 0，`max` 可能是 ∞ —— 结果是**内容尺寸**，
    /// 不会因为 `∞` 而产生 `inf` / `NaN`。
    pub fn constrain(&self, size: Size) -> Size {
        // 先保证输入有限：万一组件的 measure 算飞了，这里兜底成 0。
        let safe = Size::new(
            if size.w.is_finite() { size.w } else { 0.0 },
            if size.h.is_finite() { size.h } else { 0.0 },
        );
        let clamped = safe.max(self.min).min(self.max);
        Size::new(
            if clamped.w.is_finite() {
                clamped.w
            } else {
                0.0
            },
            if clamped.h.is_finite() {
                clamped.h
            } else {
                0.0
            },
        )
    }
}

/// shaped 行中的一个逻辑光标停靠点。
///
/// `offset` 是相对传入文本的字节偏移（落在 grapheme cluster 边界），
/// `x` 是相对行首的视觉 X。bidi 行的 X 不随逻辑偏移单调变化，调用方
/// 反查时必须线性扫描。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextCaret {
    /// 相对传入文本的字节偏移。
    pub offset: usize,
    /// 相对行首的视觉 X。
    pub x: f32,
}

/// shaped 行中的一个视觉 caret 及其所属视觉 run。
///
/// 相邻 bidi run 可能在同一个 X 上各有一个 caret。`run_index` 对应传入
/// [`TextRun`] 切片的视觉顺序，用于在点击边界时判断鼠标落在 run 的哪一侧，
/// 以及在视觉方向键导航中保留全部逻辑停靠点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualCaretStop {
    /// 该视觉停靠点的逻辑偏移与行内 X。
    pub caret: TextCaret,
    /// 所属视觉 run 在输入 run 列表中的下标。
    pub run_index: usize,
}

/// 全局 UTF-8 byte partition 中的一个 grapheme cluster。
///
/// **Experimental / layout-local**：这是只读诊断快照，不提供可跨布局复用的
/// grapheme identity。`ordinal` 仅在所属 [`TextLayoutReport`] 内有效；
/// `source_range` 是相对查询文本起点的半开 UTF-8 byte range。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGraphemeSpan {
    /// 零起始的全局 grapheme ordinal。
    pub ordinal: u32,
    /// 该 grapheme 的全局 UTF-8 byte range。
    pub source_range: Range<usize>,
}

/// 某个 fragment 内的一个 shaping cluster。
///
/// **Experimental / layout-local**：cluster ordinal 仅在所属 fragment/report
/// 内有效。一个 cluster 可覆盖多个 grapheme（连字）或被 Bidi fragment 切进
/// 一个全局 grapheme（此时多个 cluster 共享同一 grapheme ordinal）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextClusterOwnership {
    /// fragment 内零起始、按 ledger 顺序编号的 cluster ordinal。
    pub cluster_ordinal: u32,
    /// shaping item ordinal；仅在该 fragment 内用于诊断。
    pub item_ordinal: u32,
    /// cluster 覆盖的 UTF-8 byte range。
    pub source_range: Range<usize>,
    /// shaper 提供的 cluster anchor；等于 `source_range.start`。
    pub anchor: usize,
    /// 归属该 cluster 的 fragment-local glyph ordinal。
    pub glyph_ordinals: Vec<u32>,
    /// 与该 cluster 重叠的全局 grapheme ordinal。
    pub grapheme_ordinals: Vec<u32>,
}

/// fragment ownership ledger 中的一个 glyph。
///
/// **Experimental / layout-local**：`glyph_ordinal` 是 fragment-local 的源序
/// ordinal，不是可跨布局复用的字形身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGlyphOwnership {
    /// fragment 内零起始的 glyph ordinal。
    pub glyph_ordinal: u32,
    /// 所属 shaping cluster 覆盖的 UTF-8 byte range。
    pub source_range: Range<usize>,
    /// fallback chain 中的 face slot。
    pub face_slot: u16,
    /// 字体内部 glyph id；`0` 表示 `.notdef`。
    pub glyph_id: u32,
}

/// ownership ledger 中一个 fragment 的只读投影。
///
/// **Experimental / layout-local**：fragment ordinal 按本次 mapping 的 fragment
/// 顺序编号；Bidi 场景下该顺序是视觉 run 顺序，不保证按源码升序。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFragmentOwnership {
    /// 本次布局内零起始的 fragment ordinal。
    pub fragment_ordinal: u32,
    /// fragment 覆盖的 UTF-8 byte range。
    pub source_range: Range<usize>,
    /// 该 fragment 的实际 shaping 方向。
    pub rtl: bool,
    /// fragment 内 shaping cluster partition。
    pub clusters: Vec<TextClusterOwnership>,
    /// fragment 内按源序编号的 glyph ownership。
    pub glyphs: Vec<TextGlyphOwnership>,
}

/// 一条合法的 glyph → source/grapheme association。
///
/// **Experimental / layout-local**：连字可让同一个 glyph 出现多条 association
/// （每个被覆盖的 grapheme 一条）；Bidi 切簇时同一个 grapheme ordinal 也可能
/// 对应多个 fragment 中的 glyph。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGlyphAssociation {
    /// glyph 所属 fragment ordinal。
    pub fragment_ordinal: u32,
    /// fragment-local glyph ordinal。
    pub glyph_ordinal: u32,
    /// glyph 所属 cluster 在 fragment 内的 ordinal。
    pub cluster_ordinal: u32,
    /// cluster 覆盖的 UTF-8 byte range。
    pub source_range: Range<usize>,
    /// 关联的全局 grapheme ordinal。
    pub grapheme_ordinal: u32,
}

/// source partition 的证据完整度。
///
/// **Experimental / layout-local**：与 renderer 内部 mapping 模型一一映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSourceCompleteness {
    /// 所有 fragment 连续覆盖完整输入文本。
    Complete,
    /// 只观察到部分源码覆盖。
    Partial,
    /// 没有可用的源码分区证据。
    Unavailable,
}

/// ownership accounting 的证据完整度。
///
/// **Experimental / layout-local**：与 renderer 内部 mapping 模型一一映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOwnershipCompleteness {
    /// 每个输入 glyph 都有且仅有一条 ownership 记录。
    Complete,
    /// 只观察到部分 ownership evidence。
    Partial,
    /// 没有可用的 ownership evidence。
    Unavailable,
}

/// 是否存在至少一个可用的有效 glyph owner。
///
/// **Experimental / layout-local**：与 renderer 内部 mapping 模型一一映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOwnershipAvailability {
    /// 至少存在一条有效 owner。
    Available,
    /// 没有任何有效 owner（例如空文本）。
    Unavailable,
}

/// cluster → 全局 grapheme association 的证据完整度。
///
/// **Experimental / layout-local**：与 renderer 内部 mapping 模型一一映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAssociationCompleteness {
    /// source evidence 连续覆盖全文且每个全局 grapheme 都有 association。
    Complete,
    /// 只观察到部分 association evidence。
    Partial,
    /// 没有可用的 association evidence。
    Unavailable,
}

/// 一次 shaped 布局的四类 ledger 完整度。
///
/// **Experimental / layout-local**：这些值描述同一个 [`TextLayoutReport`]，
/// 不得当作其他文本、方向或字号的全局字体能力缓存。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextLayoutCompleteness {
    /// 全局 source partition 完整度。
    pub source: TextSourceCompleteness,
    /// glyph ownership accounting 完整度。
    pub ownership_accounting: TextOwnershipCompleteness,
    /// 是否存在有效 glyph owner。
    pub ownership_availability: TextOwnershipAvailability,
    /// cluster → grapheme association 完整度。
    pub association: TextAssociationCompleteness,
}

/// structured missing-glyph 诊断原因。
///
/// **Experimental / layout-local**：该枚举只描述当前布局实际观察到的证据，
/// 不推断字体或脚本的全局能力。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextMissingGlyphReason {
    /// 至少一个必需标量在所有候选中都没有有效的非零 cmap 映射。
    MissingCmap,
    /// shaping 输出包含 `.notdef`（glyph 0）。
    GlyphZeroAfterShaping,
    /// 单标量覆盖完整，但序列级 shaping 行为尚未满足预期。
    PartialSequence,
    /// 当前无法保证切换字体后仍保持复杂文字 shaping 上下文。
    ComplexScriptContextUnsafe,
    /// 没有单个 face 覆盖整个 cluster。
    NoSingleFaceCoversCluster,
    /// 请求的 face 无法解析，或 shaping face 与选中 face 不一致。
    InvalidFace,
    /// 字体字节损坏或无法构造 shaper face。
    CorruptFont,
    /// 非空且已覆盖的源码没有产生任何 glyph 输出。
    NoGlyphOutput,
    /// shaper 的 cluster anchor 非法。
    InvalidClusterAnchor,
    /// fragment/item 分区、ownership、association 或全局 mapping 契约失败。
    MappingStructuralFailure,
}

/// 一条缺失字形诊断的公共只读投影。
///
/// **Experimental / layout-local**：byte range、fragment/glyph ordinal 只在
/// 产生该报告的布局内有效。私有 `FragmentId` / `GraphemeId` 不会出现在本 DTO；
/// `face_slot` 是 fallback chain slot，`face_index` 是可选 collection face 序号，
/// 二者都不是跨字体上下文的稳定资源身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextMissingGlyphDiagnostic {
    /// 实际观察到的失败原因。
    pub reason: TextMissingGlyphReason,
    /// 原始文本中的完整逻辑 UTF-8 byte range。
    pub source_range: Range<usize>,
    /// 所属 fragment ordinal；fragment 级结构失败时为 `None`。
    pub fragment_ordinal: Option<u32>,
    /// 关联 glyph 的 fragment-local ordinal。
    ///
    /// 若证据中包含实际 `.notdef`（glyph id `0`），优先指向该 glyph；
    /// 否则指向首个关联 glyph。
    pub glyph_ordinal: Option<u32>,
    /// 所选关联 glyph 的 fallback face slot。
    pub face_slot: Option<u16>,
    /// 选中/主 face 的 collection face 序号（如可得）。
    pub face_index: Option<u32>,
    /// 所选关联 glyph 的字体内部 glyph id；`0` 表示 `.notdef`。
    pub glyph_id: Option<u32>,
    /// shaping item 的解析方向；fragment 级结构失败时为 `None`。
    pub direction: Option<TextDirection>,
    /// 完整源码范围内的 Unicode 标量值，保持逻辑文本顺序。
    pub codepoints: Vec<u32>,
    /// 该源码范围内实际关联的 glyph 0 数量。
    pub notdef_count: usize,
}

/// 一次真实 shaped layout 的只读 mapping/diagnostics 快照。
///
/// **Experimental / layout-local**：报告拥有全部 ordinal 与 byte range，
/// 不借用查询文本；所有 `source_range` 都相对查询文本起点，并且落在 UTF-8
/// 字符边界上。report 与产生它的文本、方向、字号和字体 generation 绑定，
/// 不能跨布局复用 ordinal。可通过 [`TextMetrics::shaped_layout_report_directional`]
/// 查询；后端无同一份 ledger 时应返回
/// [`TextLayoutReportLookup::Unavailable`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLayoutReport {
    /// 查询文本的 UTF-8 byte 长度。
    pub text_len: usize,
    /// 全局 grapheme partition，按源码顺序编号。
    pub graphemes: Vec<TextGraphemeSpan>,
    /// fragment ownership ledger，按本次 mapping 的 fragment 顺序排列。
    pub fragments: Vec<TextFragmentOwnership>,
    /// 合法的 glyph → source/grapheme association。
    pub associations: Vec<TextGlyphAssociation>,
    /// 四类 completeness。
    pub completeness: TextLayoutCompleteness,
    /// 本次布局去重并受上限约束的缺字诊断。
    pub diagnostics: Vec<TextMissingGlyphDiagnostic>,
    /// 因诊断数量或 payload 上限而未被保留的诊断事件数；`0` 表示未截断。
    ///
    /// 这是事件计数而非跨布局唯一身份计数；后端不维护无界去重表，正常布局
    /// 不会因截断失败。
    pub diagnostics_dropped: usize,
}

impl TextLayoutReport {
    /// 估算本报告及其嵌套容器当前保留的字节数。
    ///
    /// 计入各 `Vec` 的 `capacity()` 与嵌套 payload，不包含分配器元数据；
    /// 该值是缓存预算的保守估算，不是进程 RSS 的精确测量。
    #[doc(hidden)]
    pub fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>();
        bytes = bytes.saturating_add(
            self.graphemes
                .capacity()
                .saturating_mul(std::mem::size_of::<TextGraphemeSpan>()),
        );
        bytes = bytes.saturating_add(
            self.fragments
                .capacity()
                .saturating_mul(std::mem::size_of::<TextFragmentOwnership>()),
        );
        for fragment in &self.fragments {
            bytes = bytes.saturating_add(
                fragment
                    .clusters
                    .capacity()
                    .saturating_mul(std::mem::size_of::<TextClusterOwnership>()),
            );
            for cluster in &fragment.clusters {
                bytes = bytes.saturating_add(
                    cluster
                        .glyph_ordinals
                        .capacity()
                        .saturating_mul(std::mem::size_of::<u32>()),
                );
                bytes = bytes.saturating_add(
                    cluster
                        .grapheme_ordinals
                        .capacity()
                        .saturating_mul(std::mem::size_of::<u32>()),
                );
            }
            bytes = bytes.saturating_add(
                fragment
                    .glyphs
                    .capacity()
                    .saturating_mul(std::mem::size_of::<TextGlyphOwnership>()),
            );
        }
        bytes = bytes.saturating_add(
            self.associations
                .capacity()
                .saturating_mul(std::mem::size_of::<TextGlyphAssociation>()),
        );
        bytes = bytes.saturating_add(
            self.diagnostics
                .capacity()
                .saturating_mul(std::mem::size_of::<TextMissingGlyphDiagnostic>()),
        );
        for diagnostic in &self.diagnostics {
            bytes = bytes.saturating_add(
                diagnostic
                    .codepoints
                    .capacity()
                    .saturating_mul(std::mem::size_of::<u32>()),
            );
        }
        bytes
    }
}

/// [`TextMetrics`] 的 layout-local report 查询结果。
///
/// **Experimental**：`Available` 中的 `Arc` 与后端 shaped-layout 缓存共享同一
/// 份 report，缓存命中不会重新分配 ledger 大对象。`Unavailable` 表示该后端
/// 没有与本次 shaping 同源的 ledger（例如旧 cell 路径、无 Typography 身份或
/// shaping 失败），调用方必须安全退回普通度量/命中逻辑。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextLayoutReportLookup {
    /// 与真实 shaping 同源的只读 report。
    Available(Arc<TextLayoutReport>),
    /// 当前后端/文本没有可用的同源 ledger。
    Unavailable,
}

/// 一段文本的 shaped 行结果。
///
/// 默认后端返回 `None`，继续走逐字符 cell 契约；支持 shaping 的后端可以
/// 返回真实推进宽度与光标表，让多行控件在折行、命中和选区上共用同一份
/// 排版结果。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedLineMetrics {
    /// shaped 后的整行推进宽度。
    pub width: f32,
    /// 逻辑字节偏移 → 视觉 X（按字节升序，含 `0` 与文本末尾）。
    pub carets: Vec<TextCaret>,
}

/// shaped 行中的一个已定位字形。
///
/// 坐标相对该行文本原点：`x` 向右，`y` 相对基线向下。`offset` 是该字形对应的
/// 行内逻辑 UTF-8 字节偏移，必须落在 UTF-8 字符边界；正常整簇 shaping 落在
/// 字素簇边界，Bidi visual run 切分全局 grapheme 时可为 fragment 的字符边界。
/// 连字会让多个偏移共享同一字形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextGlyph {
    /// 源文本中的行内字节偏移。
    pub offset: usize,
    /// 回退链中的字体面序号。
    pub face: u16,
    /// 字体内部字形 id。
    pub glyph: u32,
    /// 相对行首的 X。
    pub x: f32,
    /// 相对基线的 Y（屏幕坐标，正 = 向下）。
    pub y: f32,
}

/// 比例排版所需的完整 shaped 行结果。
///
/// 与 [`ShapedLineMetrics`] 的区别：这里**总是**请求真实 shaping（即使文本只含
/// Latin），并携带可绘制的字形位置。旧控件继续使用 `ShapedLineMetrics`，不会
/// 因为新引擎启用而改变像素。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedLineLayout {
    /// shaped 后的整行推进宽度。
    pub width: f32,
    /// 逻辑字节偏移 → 视觉 X（按字节升序，含 `0` 与文本末尾）。
    pub carets: Vec<TextCaret>,
    /// 已完成定位的字形。
    pub glyphs: Vec<TextGlyph>,
}

/// 文本度量：布局阶段需要的全部字体信息。
pub trait TextMetrics {
    /// 单行文本的墨迹外框尺寸。
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size;
    /// 返回一段文本的 shaped 行结果；`None` = 该后端/这段文本继续走
    /// 逐字符 cell 契约。
    ///
    /// 复杂脚本、RTL 与组合记号不能靠"前面所有字符宽度之和"推导光标，
    /// 控件应优先消费本方法。默认实现返回 `None`，保持所有既有后端的
    /// 行为与像素基线不变。
    fn shaped_line(&self, _text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
        None
    }
    /// 按指定基础方向返回 shaped 行结果。
    ///
    /// 默认实现只在 [`TextDirection::Auto`] 时转调 [`TextMetrics::shaped_line`]，
    /// 显式方向返回 `None`，让不支持方向化 shaping 的后端继续走兼容度量路径。
    /// 支持 shaping 的后端应覆盖本方法，并对显式方向绕过“是否复杂脚本”的
    /// 启发式判断。
    fn shaped_line_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        match direction {
            TextDirection::Auto => self.shaped_line(text, style),
            TextDirection::Ltr | TextDirection::Rtl => None,
        }
    }
    /// 返回**强制 shaping** 的完整行结果，供比例排版引擎使用。
    ///
    /// 默认实现回退到旧 [`TextMetrics::shaped_line`]，且不携带字形位置；只支持
    /// 逐字符度量的测试替身仍可工作。真实字体后端应覆盖本方法：即使文本只含
    /// Latin，也要让 kerning/ligature 与实际绘制一致。
    fn shaped_line_full(&self, text: &str, style: &TextStyle) -> Option<ShapedLineLayout> {
        self.shaped_line(text, style)
            .map(|metrics| ShapedLineLayout {
                width: metrics.width,
                carets: metrics.carets,
                glyphs: Vec::new(),
            })
    }
    /// 按显式基础方向返回强制 shaping 的完整行结果。
    ///
    /// 默认实现只在 `Auto` 时转调 [`TextMetrics::shaped_line_full`]；支持方向化
    /// shaping 的后端应同时覆盖本方法。
    fn shaped_line_full_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        match direction {
            TextDirection::Auto => self.shaped_line_full(text, style),
            TextDirection::Ltr | TextDirection::Rtl => self
                .shaped_line_directional(text, style, direction)
                .map(|metrics| ShapedLineLayout {
                    width: metrics.width,
                    carets: metrics.carets,
                    glyphs: Vec::new(),
                }),
        }
    }
    /// 返回与真实 shaping/mapping 同源的只读 layout report。
    ///
    /// **Experimental / layout-local**：默认实现委托
    /// [`TextMetrics::shaped_layout_report_directional`] 的 `Auto` 分支，因此
    /// 旧后端和 cell 路径会安全得到 [`TextLayoutReportLookup::Unavailable`]。
    /// 返回的 report 按查询文本、方向与 `style` 中的字号/字体 generation
    /// 局部有效，不提供跨布局 identity。
    fn shaped_layout_report(&self, text: &str, style: &TextStyle) -> TextLayoutReportLookup {
        self.shaped_layout_report_directional(text, style, TextDirection::Auto)
    }
    /// 按显式基础方向返回与真实 shaping/mapping 同源的只读 layout report。
    ///
    /// **Experimental / layout-local**：后端必须从产生 shaped layout 的同一份
    /// `MappedLayout` 投影此报告；不得在 UI 层另算一套映射。默认返回
    /// [`TextLayoutReportLookup::Unavailable`]，保持所有既有后端的公共 API
    /// 与运行时行为兼容。
    fn shaped_layout_report_directional(
        &self,
        _text: &str,
        _style: &TextStyle,
        _direction: TextDirection,
    ) -> TextLayoutReportLookup {
        TextLayoutReportLookup::Unavailable
    }
    /// 使用调用方已解析的段落级视觉 run 一次完成整行 shaping。
    ///
    /// 返回整行布局与每个视觉 run 自己的 caret 停靠点。默认实现保留旧的逐 run
    /// shaping 语义，供测试替身与尚未实现整行 mapping 的第三方后端使用；内置
    /// 后端应覆盖本方法，确保同一行的所有 run 共享一份全局 grapheme partition。
    #[doc(hidden)]
    fn shaped_line_full_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
        crate::text_bidi::shape_line_runs_fallback(self, text, style, runs)
    }
    /// shaped 入口返回 `None` 时，本实现是否把它视为结构失败而不是
    /// “不支持 shaping，继续走 legacy 回退”。
    ///
    /// T2-B1 / A1 之后，内置真实字体后端在完整文本、run 与字体上下文
    /// 已经确定时，shaping 失败属于输入契约或字体契约失败，必须 fail
    /// closed；而测试替身、DirectWrite legacy 引擎与第三方尚未接入新
    /// Typography 身份的后端仍允许退回逐字符 cell 契约。默认 `false`
    /// 保持所有既有实现的行为不变。
    #[doc(hidden)]
    fn shaping_fail_closed(&self) -> bool {
        false
    }
    /// 单行文本中逻辑字节偏移 `offset` 对应的行内光标 X。
    ///
    /// 默认实现按字符顺序累加 [`TextMetrics::measure_text`] 的单字宽度，
    /// 与历史行为一致。支持 shaping 的后端必须覆盖它：RTL、连字与
    /// 印度语系重排后，逻辑偏移不再对应"前面所有字符宽度之和"。
    ///
    /// `offset` 必须是 `text` 的合法字符边界；调用方一般已吸附到
    /// grapheme cluster 边界。
    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        let offset = char_boundary_at_or_before(text, offset);
        let mut x = 0.0;
        let mut buf = [0u8; 4];
        for ch in text[..offset].chars() {
            x += self.measure_text(ch.encode_utf8(&mut buf), style).w;
        }
        x
    }

    /// 行内光标 X 反推最近的逻辑字节偏移。
    ///
    /// 默认实现逐字符扫描并取物理距离最近的边界（平局取前一个）。
    /// shaped 后端应覆盖为 shaped 光标表查表：bidi 行的 X 通常不随
    /// 逻辑偏移单调，不能二分。
    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        let mut best = 0;
        let mut best_dist = x.abs();
        let mut pen = 0.0;
        let mut buf = [0u8; 4];
        for (idx, ch) in text.char_indices() {
            pen += self.measure_text(ch.encode_utf8(&mut buf), style).w;
            let boundary = idx + ch.len_utf8();
            let dist = (x - pen).abs();
            if dist < best_dist {
                best = boundary;
                best_dist = dist;
            }
        }
        best
    }
    /// 行高（基线间距）。
    ///
    /// **这是行距，不是墨迹深度**：它等于 1em 字身框（`round(px)`）。
    /// 真实墨迹深度是 `ascent + descent`，通常比它大 1~2px（下伸字与圆字母 overshoot），
    /// 需要"框必须装得下墨迹"的地方请用 [`TextMetrics::ink_bounds`]。
    fn line_height(&self, style: &TextStyle) -> f32;

    /// 首个基线相对文本原点的 Y 偏移。
    ///
    /// 默认实现退回行高，只用于没有字体 ascent 信息的测试替身与第三方后端。
    /// 本仓库内置的 Win32 / X11 / Web 路径都已覆盖为真实字体 ascent；
    /// 比例排版引擎用它做混排基线对齐。
    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        self.line_height(style)
    }

    /// **墨迹相对文本原点的上下外扩**：`(原点以上, 原点以下)`，单位像素。
    ///
    /// 用途：定高控件（`TextLabel` 等）与脏区必须保证**装得下墨迹**，
    /// 否则下伸字/overshoot 会画到框外，局部重绘时那几行像素不会被清掉
    /// （`snapshot_harness::invalidate_rect_partial_equals_full` 当初就是靠
    /// 手工把测试脏区加宽 4px 才变绿的，根因就在这里）。
    ///
    /// 默认实现 = `(0, line_height)`：保持既有后端/测试度量的行为不变；
    /// 真实后端应覆盖为字体实际的 `ascent + descent`。
    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        (0.0, self.line_height(style))
    }
    /// DPI 缩放，1.0 = 100%。
    fn scale(&self) -> f32;

    /// 布局阶段使用的主题设计令牌。
    ///
    /// 控件在 `measure` 中拿不到 [`RenderCtx`]，但控件高度、内距与间距必须
    /// 与绘制使用同一套令牌；真实后端应返回当前主题的
    /// [`ThemeTokens`]，测试替身与旧后端默认返回
    /// [`ThemeTokens::DEFAULT`]，从而保持既有布局逐像素不变。布局缓存的
    /// `MetricIdentity` 会对比这些令牌的精确位模式，因此返回值变化会使
    /// 相关测量保守 miss。
    fn theme_tokens(&self) -> ThemeTokens {
        ThemeTokens::DEFAULT
    }

    /// 当前字体内容的单调版本号。
    ///
    /// `scale()` 只能说明字号/DPI，不能说明字形集合是否换了字体。比例排版缓存
    /// 必须同时把本值纳入键：运行时换到另一套字体但字号不变时，旧行盒与旧
    /// advance 不能继续命中。默认 `0` 让无字体替换能力的测试替身保持兼容；
    /// 真实后端在换字体时应递增。
    fn font_revision(&self) -> u64 {
        0
    }

    /// 当前字体上下文的 generation（[`FontGeneration`]）。
    ///
    /// 默认实现把旧 [`TextMetrics::font_revision`] 编码为 legacy generation，
    /// 保持所有既有后端与测试替身的行为不变。新后端应覆盖本方法，返回由
    /// `FontContext` 身份与 revision 组成的真实 generation；只有真实 generation
    /// 才能区分"重建后端但 revision 相同"的生命周期。
    fn font_generation(&self) -> FontGeneration {
        FontGeneration::legacy(self.font_revision())
    }

    /// 当前样式的主字体逻辑像素度量。
    ///
    /// 默认实现从 [`TextMetrics::line_height`] 与 [`TextMetrics::baseline_offset`]
    /// 推导一个保守近似（`line_gap = 0`，`units_per_em = 0`），保证测试替身与
    /// 未覆盖本方法的第三方后端行为不变。真实后端应覆盖为字体自身的
    /// ascent / descent / line gap（符号约定见 [`FontMetrics`]）。
    fn font_metrics(&self, style: &TextStyle) -> FontMetrics {
        let line_height = self.line_height(style);
        let line_height = if line_height.is_finite() {
            line_height.max(0.0)
        } else {
            0.0
        };
        let baseline = self.baseline_offset(style);
        let ascent = if baseline.is_finite() {
            baseline.clamp(0.0, line_height)
        } else {
            0.0
        };
        let descent = (line_height - ascent).max(0.0);
        let size_px = style
            .size
            .filter(|px| px.is_finite() && *px > 0.0)
            .unwrap_or(line_height);
        FontMetrics::new(ascent, descent, 0.0, size_px, 0)
    }

    /// 当前行所有字体 run 的最大 ascent / descent 与 primary line gap。
    ///
    /// T1 只有单字体上下文，因此默认委托给 [`TextMetrics::font_metrics`]。
    /// 当后端接入真实 fallback run 后应覆盖本方法：取本行所有 run 的最大
    /// ascent 与 descent，但 `line_gap` 始终来自主字体（primary face）。
    fn line_font_metrics(&self, _text: &str, style: &TextStyle) -> FontMetrics {
        self.font_metrics(style)
    }

    /// 按显式基础方向聚合一行内所有字体 run 的最大 ascent / descent，
    /// `line_gap` 始终来自主字体。
    ///
    /// 默认实现回退到 [`TextMetrics::line_font_metrics`]（Auto），保持旧后端与
    /// 第三方实现兼容。支持方向化 shaping 的后端应覆盖本方法，使行度量与
    /// shaping 使用相同的方向化选面结果。
    #[doc(hidden)]
    fn line_font_metrics_directional(
        &self,
        text: &str,
        style: &TextStyle,
        _direction: TextDirection,
    ) -> FontMetrics {
        self.line_font_metrics(text, style)
    }

    /// 按调用方已解析的视觉 run 聚合一行内所有字体 run 的最大 ascent / descent，
    /// `line_gap` 始终来自主字体。
    ///
    /// 默认实现回退到 [`TextMetrics::line_font_metrics`]（Auto），保持旧后端与
    /// 第三方实现兼容。支持 runs shaping 的后端应覆盖本方法，使行度量与
    /// shaping 使用相同的视觉 run 选面结果。
    #[doc(hidden)]
    fn line_font_metrics_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        _runs: &[TextRun],
    ) -> FontMetrics {
        self.line_font_metrics(text, style)
    }

    /// 该后端是否已实现逐调用的 [`TypographyStyle`] 度量与绘制。
    ///
    /// 默认 `false`：旧后端、测试替身与第三方实现继续走 legacy `TextStyle`
    /// 路径。内置 shaped 后端在启用 `shaping` 且引擎具备字体上下文身份时
    /// 返回 `true`；控件只有在该值为 `true` 时才会使用下面的 styled hooks，
    /// 否则整体退回旧路径，避免"排版用新语义、绘制用旧语义"的错位。
    #[doc(hidden)]
    fn styled_metrics_supported(&self) -> bool {
        false
    }

    /// 带 [`TypographyStyle`] 的文本度量。
    ///
    /// 默认实现忽略 Typography 轴并委托旧 [`TextMetrics::measure_text`]。
    /// 支持 styled 路径的后端按 `style` 的 family / weight / style / fallback /
    /// language 选择字体候选与 shaping 上下文。
    #[doc(hidden)]
    fn measure_text_styled(&self, text: &str, style: &TypographyStyle) -> Size {
        self.measure_text(text, &style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 的 shaped 行度量。
    #[doc(hidden)]
    fn shaped_line_styled(&self, text: &str, style: &TypographyStyle) -> Option<ShapedLineMetrics> {
        self.shaped_line(text, &style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 与显式基础方向的 shaped 行度量。
    #[doc(hidden)]
    fn shaped_line_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        self.shaped_line_directional(text, &style.legacy_text_style(), direction)
    }

    /// 带 [`TypographyStyle`] 与显式基础方向的完整 forced shaping 行结果。
    #[doc(hidden)]
    fn shaped_line_full_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        self.shaped_line_full_directional(text, &style.legacy_text_style(), direction)
    }

    /// 带 [`TypographyStyle`] 与已解析视觉 run 的整行 forced shaping 行结果。
    #[doc(hidden)]
    fn shaped_line_full_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<crate::widget::VisualCaretStop>)> {
        self.shaped_line_full_with_runs(text, &style.legacy_text_style(), runs)
    }

    /// 带 [`TypographyStyle`] 的只读 layout report。
    #[doc(hidden)]
    fn shaped_layout_report_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> TextLayoutReportLookup {
        self.shaped_layout_report_directional(text, &style.legacy_text_style(), direction)
    }

    /// 带 [`TypographyStyle`] 的行内光标 X。
    #[doc(hidden)]
    fn caret_x_styled(&self, text: &str, offset: usize, style: &TypographyStyle) -> f32 {
        self.caret_x(text, offset, &style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 的行内光标反查。
    #[doc(hidden)]
    fn caret_offset_styled(&self, text: &str, x: f32, style: &TypographyStyle) -> usize {
        self.caret_offset(text, x, &style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 的行距。
    #[doc(hidden)]
    fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
        self.line_height(&style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 的首基线偏移。
    #[doc(hidden)]
    fn baseline_offset_styled(&self, style: &TypographyStyle) -> f32 {
        self.baseline_offset(&style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 的墨迹上下外扩。
    #[doc(hidden)]
    fn ink_bounds_styled(&self, style: &TypographyStyle) -> (f32, f32) {
        self.ink_bounds(&style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 的主字体度量。
    #[doc(hidden)]
    fn font_metrics_styled(&self, style: &TypographyStyle) -> FontMetrics {
        self.font_metrics(&style.legacy_text_style())
    }

    /// 带 [`TypographyStyle`] 与显式方向的整行多 face 度量聚合。
    #[doc(hidden)]
    fn line_font_metrics_directional_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        direction: TextDirection,
    ) -> FontMetrics {
        self.line_font_metrics_directional(text, &style.legacy_text_style(), direction)
    }

    /// 带 [`TypographyStyle`] 与已解析视觉 run 的整行多 face 度量聚合。
    #[doc(hidden)]
    fn line_font_metrics_with_runs_styled(
        &self,
        text: &str,
        style: &TypographyStyle,
        runs: &[TextRun],
    ) -> FontMetrics {
        self.line_font_metrics_with_runs(text, &style.legacy_text_style(), runs)
    }

    /// **按可用宽度量文本**：返回折行后的尺寸（`w ≤ avail_width`，`h` = 行数 × 行高）。
    ///
    /// 这是"先量后排"的入口：调用方拿它决定控件要多高（`TextLabel` 的自动高度、
    /// 聊天气泡、表格行高等），而不必自己再实现一套折行规则 —— 那必然与渲染时的
    /// 折行不一致（同一段文字量出 2 行、画成 3 行）。
    ///
    /// 默认实现 = **用 [`crate::wrap()`] 按词贪心折行**（`TextLabel` 渲染时用同一个函数），
    /// 于是"量"与"画"在构造上一致；后端只要保证 `measure_text` / `line_height` 正确，
    /// 折行测量就自动正确 —— 支持 shaping 的后端也不需要额外实现（`measure_text`
    /// 内部按 shaping 推进量宽，折行判断自然用真实字宽）。
    ///
    /// `avail_width` 非有限/非正时**不折行**（每段一行），与 `wrap` 的语义一致。
    fn measure_with(&self, text: &str, style: &TextStyle, avail_width: f32) -> Size {
        let line_h = self.line_height(style);
        let lines = crate::wrap(text, avail_width, |s| self.measure_text(s, style).w);
        let w = lines
            .iter()
            .map(|l| self.measure_text(&l.text, style).w)
            .fold(0.0f32, f32::max);
        Size::new(w, line_h * lines.len() as f32)
    }
}

/// 把任意字节偏移向下吸附到合法 UTF-8 字符边界。
fn char_boundary_at_or_before(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 墨迹边距的唯一算法：`max(ink_depth − line_height, 2px)`，上限一行。
///
/// 为什么要有 2px 下限：名义度量常常"刚好等于行高"（实测 SimSun 16px 的
/// `ascent+descent` 就是 16），但真实墨迹仍会越过行框 1~2px（字形 overshoot +
/// 抗锯齿覆盖），名义度量预测不到。
///
/// 为什么上限是一行：异常字体度量（畸形 hhea）不该把脏区撑到整屏，
/// 那会让局部重绘退化成整窗重绘。
///
/// 这个函数是**树级默认**与**各控件 per-node 覆盖**的共同实现 ——
/// 两处各写一份就会出现"16px 对了、24px 漏了"那种分叉（本轮修的就是它）。
pub fn ink_margin_for(metrics: &dyn TextMetrics, style: &TextStyle) -> f32 {
    let (_, ink_depth) = metrics.ink_bounds(style);
    let line_h = metrics.line_height(style);
    const MIN_INK_MARGIN: f32 = 2.0;
    (ink_depth - line_h)
        .max(MIN_INK_MARGIN)
        .min(line_h.max(0.0))
}

/// 渲染上下文：框架唯一的出图接口。
///
/// 后端实现它（D3D11 / 软件 / 测试用的记录器），组件只往里画。
/// 计算一个点在渐变方向上的归一化投影 `t`（0..1）。
///
/// 与 GPU 着色器口径一致：四角投影求区间，再归一化。
fn gradient_t(rect: Rect, dir: (f32, f32), x: f32, y: f32) -> f32 {
    let (dx, dy) = dir;
    let len2 = dx * dx + dy * dy;
    if len2 <= f32::EPSILON {
        return 0.0;
    }
    let proj = |px: f32, py: f32| ((px - rect.x) * dx + (py - rect.y) * dy) / len2;
    let corners = [
        proj(rect.x, rect.y),
        proj(rect.right(), rect.y),
        proj(rect.x, rect.bottom()),
        proj(rect.right(), rect.bottom()),
    ];
    let t_min = corners.iter().cloned().fold(f32::MAX, f32::min);
    let t_max = corners.iter().cloned().fold(f32::MIN, f32::max);
    let span = t_max - t_min;
    if span <= f32::EPSILON {
        return 0.0;
    }
    ((proj(x, y) - t_min) / span).clamp(0.0, 1.0)
}

/// 渐变背景的条带数（默认实现用）。
///
/// 为什么是常量而不是参数：条带数按像素切会让 draw 次数随控件高度线性增长，
/// 32 条在 200~1000px 高度上都足够平滑，且开销固定。
pub const GRADIENT_STEPS: usize = 32;

fn finite_color(color: Color) -> bool {
    color.r.is_finite() && color.g.is_finite() && color.b.is_finite() && color.a.is_finite()
}

fn finite_gradient_rect(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.right().is_finite()
        && rect.bottom().is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
}

/// 标准正态分布 CDF，用于默认 Gaussian 阴影壳层采样。
///
/// Abramowitz–Stegun 7.1.26 有理逼近，最大绝对误差约 `1.5e-7`；只在
/// `y901-ui` 的兜底路径使用，不替代后端的可分离卷积。
fn gaussian_cdf(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * ax);
    let poly = ((((1.061_405_4 * t - 1.453_152_1) * t + 1.421_413_8) * t - 0.284_496_72) * t
        + 0.254_829_6)
        * t;
    let erf = sign * (1.0 - poly * (-ax * ax).exp());
    0.5 * (1.0 + erf)
}

fn radial_gradient_t(center: (f32, f32), radius: f32, x: f32, y: f32) -> f32 {
    ((x - center.0).hypot(y - center.1) / radius).clamp(0.0, 1.0)
}

fn conical_gradient_t(center: (f32, f32), start_angle: f32, x: f32, y: f32) -> f32 {
    let dx = x - center.0;
    let dy = y - center.1;
    if dx * dx + dy * dy <= 1e-12 {
        return 0.0;
    }
    let tau = std::f32::consts::TAU;
    (dy.atan2(dx) - start_angle.rem_euclid(tau)).rem_euclid(tau) / tau
}

/// 圆角矩形有向距离（内部为负、外部为正），供默认内阴影采样使用。
///
/// 与 `y901-render` 的 SDF 定义保持一致；`y901-ui` 不依赖渲染 crate，
/// 因此这里保留一份仅用于统一兜底实现的私有副本。
fn rounded_rect_sdf(x: f32, y: f32, rect: Rect, radius: f32) -> f32 {
    let half_w = rect.w * 0.5;
    let half_h = rect.h * 0.5;
    let r = radius.clamp(0.0, half_w.min(half_h));
    let qx = (x - (rect.x + half_w)).abs() - half_w + r;
    let qy = (y - (rect.y + half_h)).abs() - half_h + r;
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r
}

/// 通用居中退化实现：对任意 `RenderCtx` 用最多 `GRADIENT_STEPS²` 个矩形近似
/// 二维渐变。内置后端会覆盖为逐像素精确实现；这里只保证旧自定义后端也能画出
/// 结果，且颜色始终按**原始**逻辑坐标采样（裁剪由底层 `fill_rect` 处理）。
fn fill_gradient_grid<C: RenderCtx + ?Sized>(
    ctx: &mut C,
    rect: Rect,
    from: Color,
    to: Color,
    t_at: impl Fn(f32, f32) -> f32,
) {
    let cols = (rect.w.ceil() as i32).clamp(1, GRADIENT_STEPS as i32);
    let rows = (rect.h.ceil() as i32).clamp(1, GRADIENT_STEPS as i32);
    for row in 0..rows {
        let y0 = rect.y + (rect.h * row as f32 / rows as f32).round();
        let y1 = rect.y + (rect.h * (row + 1) as f32 / rows as f32).round();
        if y1 <= y0 {
            continue;
        }
        let cy = (y0 + y1) * 0.5;
        for col in 0..cols {
            let x0 = rect.x + (rect.w * col as f32 / cols as f32).round();
            let x1 = rect.x + (rect.w * (col + 1) as f32 / cols as f32).round();
            if x1 <= x0 {
                continue;
            }
            let cx = (x0 + x1) * 0.5;
            ctx.fill_rect(
                Rect::new(x0, y0, x1 - x0, y1 - y0),
                from.lerp(to, t_at(cx, cy)),
            );
        }
    }
}

/// 圆角抗锯齿的竖直超采样数（每个像素行内部再切几份）。
pub const AA_SAMPLES: usize = 4;

/// 离屏图层合成到父目标时使用的混合模式。
///
/// 所有模式都保持**图层隔离**：层内图元先写入独立目标，弹栈时再把整层一次性
/// 合成到父目标；组透明度只在这次合成中乘一次。`Normal`、`Add` 使用预乘
/// alpha 快速公式；其余模式遵循 W3C Compositing and Blending Level 1 的
/// 可分离/不可分离混合公式，再与目标按 Porter-Duff source-over 组合。
///
/// 该枚举标记为 `#[non_exhaustive]`：后续可以增加更多模式，后端遇到不支持的
/// 模式必须 fail closed（返回 `false`），不得静默退化成 `Normal`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BlendMode {
    /// 标准预乘 source-over：`src + dst * (1 - src_alpha)`，等价于旧的 `push_layer`。
    #[default]
    Normal,
    /// 预乘 alpha 逐通道相加并钳制到 `[0, 1]`：`clamp(dst + src, 0, 1)`。
    ///
    /// RGB 与 alpha 都相加，适用于发光、粒子叠加等效果；这是 Y901 的扩展
    /// 模式，不属于 W3C `mix-blend-mode` 列表。
    Add,
    /// W3C Multiply：`Cb * Cs`。
    Multiply,
    /// W3C Screen：`Cb + Cs - Cb * Cs`。
    Screen,
    /// W3C Overlay：按 backdrop 决定 multiply/screen。
    Overlay,
    /// W3C Darken：逐通道 `min(Cb, Cs)`。
    Darken,
    /// W3C Lighten：逐通道 `max(Cb, Cs)`。
    Lighten,
    /// W3C ColorDodge：按 source 提亮 backdrop。
    ColorDodge,
    /// W3C ColorBurn：按 source 压暗 backdrop。
    ColorBurn,
    /// W3C HardLight：按 source 决定 multiply/screen。
    HardLight,
    /// W3C SoftLight：带平滑过渡的柔光。
    SoftLight,
    /// W3C Difference：逐通道 `|Cb - Cs|`。
    Difference,
    /// W3C Exclusion：`Cb + Cs - 2 * Cb * Cs`。
    Exclusion,
    /// W3C Hue：采用 source 的色相，保留 backdrop 的饱和度与亮度。
    Hue,
    /// W3C Saturation：采用 source 的饱和度，保留 backdrop 的色相与亮度。
    Saturation,
    /// W3C Color：保留 backdrop 的亮度，采用 source 的色相与饱和度。
    Color,
    /// W3C Luminosity：保留 backdrop 的色相与饱和度，采用 source 的亮度。
    Luminosity,
}

/// 图层遮罩采样模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MaskMode {
    /// 使用遮罩纹理的 alpha 通道。
    #[default]
    Alpha,
    /// 使用相对亮度 `0.2126 R + 0.7152 G + 0.0722 B`，并乘以 alpha。
    Luminance,
}

/// 隔离图层弹栈时使用的遮罩源。
///
/// 遮罩纹理与普通图片纹理共用 [`TextureId`] 空间。`rect` 是遮罩在父目标
/// 设备像素坐标系中的放置矩形；`rect` 内的采样坐标按 `(p - rect.origin) /
/// rect.size` 线性映射到整张遮罩纹理，边缘钳制到最后一个 texel。`rect` 外
/// 的遮罩值为 `0`，随后再应用 `invert`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerMask {
    /// 遮罩纹理句柄；必须指向已上传、有效的纹理。
    pub texture: TextureId,
    /// 遮罩值提取模式。
    pub mode: MaskMode,
    /// 是否对提取后的遮罩值取反（`1 - m`）。
    pub invert: bool,
    /// 遮罩在父目标设备像素坐标中的放置矩形。
    pub rect: Rect,
}

impl LayerMask {
    /// 构造一个遮罩。
    pub const fn new(texture: TextureId, mode: MaskMode, invert: bool, rect: Rect) -> Self {
        Self {
            texture,
            mode,
            invert,
            rect,
        }
    }

    /// 句柄与放置矩形是否满足基本有效性。
    pub fn is_valid(&self) -> bool {
        self.texture.is_valid()
            && self.rect.x.is_finite()
            && self.rect.y.is_finite()
            && self.rect.w.is_finite()
            && self.rect.h.is_finite()
            && self.rect.right().is_finite()
            && self.rect.bottom().is_finite()
            && !self.rect.is_empty()
    }
}

/// 一次隔离图层录制的完整描述。
///
/// 这是 [`RenderCtx::push_layer_spec`] 的参数集合，也是旧快捷方法
/// [`RenderCtx::push_layer`]、[`RenderCtx::push_layer_with_blend`] 的统一
/// 语义来源。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerSpec {
    /// 图层局部设备像素边界。
    ///
    /// 没有 `transform`/`gaussian_blur` 时，它与旧 `push_layer` 相同，会与
    /// 当前裁剪链求交；启用二者时，内容先在 `bounds` 内完整录制，外层裁剪在
    /// 最终合成阶段应用，避免裁剪边先截断再模糊/变换而产生边缘误差。
    pub bounds: Rect,
    /// 组透明度；非有限值按 `0` 处理并钳制到 `[0, 1]`。
    pub opacity: f32,
    /// 合成到父目标时使用的混合模式。
    pub blend: BlendMode,
    /// 可选的图层遮罩。
    pub mask: Option<LayerMask>,
    /// 可选的仿射变换，将图层局部设备坐标映射到父设备坐标。
    ///
    /// 该矩阵必须可逆；奇异或非有限矩阵使压栈 fail closed。仿射只作用于
    /// 图层合成，不改变调用方后续绘制坐标，也不改变布局/命中测试。
    pub transform: Option<Affine2D>,
    /// 合成前对图层执行的 σ 高斯模糊；`0.0` 表示不模糊。
    ///
    /// 模糊核在图层局部设备像素中计算，截断到 `3σ`。负值、NaN 或无穷值
    /// 使压栈 fail closed。
    pub gaussian_blur: f32,
}

impl Default for LayerSpec {
    fn default() -> Self {
        Self {
            bounds: Rect::ZERO,
            opacity: 1.0,
            blend: BlendMode::Normal,
            mask: None,
            transform: None,
            gaussian_blur: 0.0,
        }
    }
}

impl LayerSpec {
    /// 以边界与组透明度构造一个普通 `Normal` 图层。
    pub fn new(bounds: Rect, opacity: f32) -> Self {
        Self {
            bounds,
            opacity,
            ..Self::default()
        }
    }

    /// 指定混合模式。
    pub fn with_blend(mut self, blend: BlendMode) -> Self {
        self.blend = blend;
        self
    }

    /// 指定遮罩。
    pub fn with_mask(mut self, mask: LayerMask) -> Self {
        self.mask = Some(mask);
        self
    }

    /// 指定仿射变换。
    pub fn with_transform(mut self, transform: Affine2D) -> Self {
        self.transform = Some(transform);
        self
    }

    /// 指定高斯模糊 σ。
    pub fn with_gaussian_blur(mut self, sigma: f32) -> Self {
        self.gaussian_blur = sigma;
        self
    }
}

/// 渲染上下文：框架唯一的出图接口。后端实现它（D3D11 / 软件 / 测试记录器），组件只往里画。为什么继承 `TextMetrics`：测量与绘制必须用**同一套字体度量**，否则文字会与布局错位。
pub trait RenderCtx: TextMetrics {
    /// **一帧的开始**：由 [`crate::UiTree::render`] 在每次渲染前调用一次。
    ///
    /// 为什么需要这个钩子，而不是让各后端自己找入口：软渲染有**三条**独立路径
    /// （X11、Win32 `--force-soft`、Web）各自调 `tree.render`，任何一处漏调都会让
    /// 同一份 `MyFontEngine` 在不同后端表现分叉——`begin_frame` / `take_dirty`
    /// 以前只有 D3D11 后端调用，导致软路径的图集帧号恒为 0（LRU 热集保护失效）、
    /// 脏区只增不减（RENDER-BUG-02 / issue #8）。挂在 trait 上就只有一个入口。
    ///
    /// 默认空实现：GPU 后端与测试 mock 有各自的图集记账入口，保持原样。
    fn begin_frame(&mut self) {}

    /// 某个动画 key 的当前进度（0..=1）。
    ///
    /// 默认返回 `1.0`："没有动画 → 就是终态"。这是现有控件不改一行也不受影响的原因。
    fn animation(&self, _key: u64) -> f32 {
        1.0
    }

    /// 注入本帧的动画快照（由 `UiTree::render` 调用）。
    ///
    /// 为什么是"注入快照"而不是传 `&UiTree`：`RenderCtx` 由各后端实现，
    /// 它不应认识 UiTree（否则 UI 层与后端反向耦合）。
    fn set_animations(&mut self, _snapshot: &crate::animation::AnimSnapshot) {}

    /// 压入一层坐标变换：以 `origin` 为中心、按 `scale` 缩放后续绘制。
    ///
    /// 默认空实现：不支持变换的后端（以及测试 mock）保持原样，绘制仍按绝对坐标。
    /// 为什么允许"不支持"：变换是**视觉增强**，不是正确性前提——没有它界面也应完整可用。
    fn push_transform(&mut self, _origin: Pos, _scale: f32) {}

    /// 弹出最近一层变换（与 [`RenderCtx::push_transform`] 配对）。
    fn pop_transform(&mut self) {}

    /// 上传一张 RGBA 纹理，返回句柄。
    ///
    /// 默认返回 [`crate::image::TextureId::INVALID`]（= 0）：不支持纹理的后端
    /// 会得到一个无效句柄，随后 `draw_image` 什么都不画——**不崩、不报错**。
    /// 这是为什么现有后端与测试 mock 不改一行也不会坏。
    fn upload_texture(
        &mut self,
        _width: u32,
        _height: u32,
        _rgba: &[u8],
    ) -> crate::image::TextureId {
        crate::image::TextureId::INVALID
    }

    /// 按适配模式绘制纹理。
    ///
    /// 默认空实现（不画任何东西），与 [`RenderCtx::upload_texture`] 配套。
    fn draw_image(
        &mut self,
        _rect: Rect,
        _texture: crate::image::TextureId,
        _style: crate::image::ImageStyle,
    ) {
    }

    /// 增加一次引用计数。
    ///
    /// 配套 [`crate::image::TextureId`] 的共享场景：`Image::from_texture` 收养一张**已存在**的纹理时，
    /// 必须先 retain 一次，否则它卸载时会把别人还在用的纹理释放掉。
    /// 默认空实现（不支持纹理的后端无需实现）。
    fn retain_texture(&mut self, _id: crate::image::TextureId) {}

    /// 减少一次引用计数，归零时真正释放。
    ///
    /// 默认空实现（与 [`RenderCtx::retain_texture`] 配套）。
    fn release_texture(&mut self, _id: crate::image::TextureId) {}

    /// 某个节点当前是否被鼠标悬停。
    ///
    /// 默认 `false`：不支持悬停的后端（与测试 mock）不受影响。
    fn is_hovered(&self, _id: &str) -> bool {
        false
    }

    /// 注入本帧的悬停目标（由 `UiTree::render` 调用）。
    fn set_hovered(&mut self, _id: Option<&str>) {}

    /// 当前背景色（用于淡入/淡出遮罩）。
    ///
    /// 默认黑色：没有主题信息时至少能给出可用的中性遮罩色。
    fn background_color(&self) -> Color {
        Color::rgba(0.0, 0.0, 0.0, 1.0)
    }

    /// 视口尺寸（逻辑像素）。
    fn size(&self) -> Size;

    /// 填充一个轴对齐矩形（屏幕坐标，像素对齐）。alpha < 1 时与已有内容混合。
    fn fill_rect(&mut self, rect: Rect, color: Color);

    /// 画矩形边框。`width` 向内收：边框完全落在 `rect` 内，不会撑大占位。
    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32);

    /// 在 `origin`（左上角）画一行文本，返回前进宽度。
    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32;

    /// 按指定基础方向绘制一行文本，返回前进宽度。
    ///
    /// [`TextDirection::Auto`] 必须逐像素保持 [`RenderCtx::draw_text`] 的旧行为。
    /// 不支持方向化 shaping 的后端可以沿用默认实现；支持 shaping 的后端应
    /// 对显式方向强制走 shaped 路径。
    fn draw_text_directional(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> f32 {
        let _ = direction;
        self.draw_text(origin, text, style)
    }

    /// 按已解析的视觉 run 顺序绘制一行文本，返回总推进宽度。
    ///
    /// 默认实现逐个 run 调用 [`RenderCtx::draw_text_directional`]：既不会让后端
    /// 对整行重新执行 Bidi，也允许后端覆写为一次批量提交。`runs` 使用行内相对
    /// 字节区间；区间无效时跳过该 run，不能 panic。
    fn draw_text_runs(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> f32 {
        let mut pen_x = origin.x;
        for run in runs {
            let Some(slice) = text.get(run.range.clone()) else {
                continue;
            };
            if slice.is_empty() {
                continue;
            }
            pen_x +=
                self.draw_text_directional(Pos::new(pen_x, origin.y), slice, style, run.direction);
        }
        pen_x - origin.x
    }

    /// 在 `origin` 绘制一条已完成排版与 bidi 解析的视觉行，返回推进宽度。
    ///
    /// `runs` 与 `text` 使用行内相对字节区间，`direction` 是该行的基础方向。
    /// 默认实现把整行交给 [`RenderCtx::draw_text_directional`] 一次 shaping，
    /// 适用于不区分 run 的后端与测试替身；内置后端覆写为
    /// [`RenderCtx::draw_text_runs`]，避免在软换行边界重新解析中性字符方向。
    fn draw_text_line(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
        direction: TextDirection,
    ) -> f32 {
        let _ = runs;
        self.draw_text_directional(origin, text, style, direction)
    }

    /// 在 `origin` 按完整 [`TypographyStyle`] 绘制一行文本。
    ///
    /// 默认实现忽略 Typography 轴并委托 [`RenderCtx::draw_text_directional`]。
    /// 支持 styled 路径的内置后端覆盖本方法，与
    /// [`TextMetrics::styled_metrics_supported`] 保持同一能力口径。
    #[doc(hidden)]
    fn draw_text_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
    ) -> f32 {
        let _ = typography;
        self.draw_text(origin, text, style)
    }

    /// 按显式基础方向与完整 [`TypographyStyle`] 绘制一行文本。
    ///
    /// 默认实现忽略 Typography 轴并委托
    /// [`RenderCtx::draw_text_directional`]。
    #[doc(hidden)]
    fn draw_text_directional_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        direction: TextDirection,
    ) -> f32 {
        let _ = typography;
        self.draw_text_directional(origin, text, style, direction)
    }

    /// 按已解析视觉 run 与完整 [`TypographyStyle`] 绘制一行文本。
    ///
    /// `baseline_offset` 是该行基线相对 `origin.y` 的偏移（来自同一份排版几何），
    /// 让 styled 绘制与多种字体混排的行盒基线一致。默认实现忽略
    /// `baseline_offset` 与 Typography 轴，委托
    /// [`RenderCtx::draw_text_line`]。
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    fn draw_text_line_styled(
        &mut self,
        origin: Pos,
        baseline_offset: f32,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        runs: &[TextRun],
        direction: TextDirection,
    ) -> f32 {
        let _ = (baseline_offset, typography);
        self.draw_text_line(origin, text, style, runs, direction)
    }

    /// 绘制单个字符，返回实际占用宽度（像素）。
    ///
    /// 默认实现用**栈上** `[u8; 4]` 编码成 UTF-8 后转调 [`RenderCtx::draw_text`]，
    /// 零堆分配。终端这类"每格一个字符"的场景必须用它，否则每格一次 `String` 分配
    /// （80×24 = 每帧 1920 次）。
    ///
    /// 后端可以覆盖（例如直接查字形缓存），但默认实现对所有后端都够用。
    fn draw_char(&mut self, pos: Pos, ch: char, style: &TextStyle) -> f32 {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        self.draw_text(pos, s, style)
    }

    /// 圆角矩形填充。
    ///
    /// 输入：`rect`（外接矩形）、`color`（含 alpha）、`radius`（像素，自动夹到半宽/半高）。
    /// 副作用：在 `rect` 内（含裁剪）绘制。
    /// 默认实现：逐扫描线用 [`RenderCtx::fill_rect`] 拼出圆角——对任何后端都可用，
    /// 不需要新增 GPU 图元；`radius <= 0` 时退化成普通矩形。
    /// 性能：中间部分合并成一整块，只有上下各 `radius` 行逐行绘制。
    fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if r <= 0.5 {
            self.fill_rect(rect, color);
            return;
        }
        self.fill_rect(
            Rect::new(rect.x, rect.y + r, rect.w, rect.h - 2.0 * r),
            color,
        );

        // 上下各 r 行：逐扫描线画，并在左右边界做**覆盖率混合**（Coverage AA）。
        // 把每个像素行在竖直方向再切 AA_SAMPLES 份，各自代入圆方程求
        // 内缩量，取平均；平均内缩的小数部分就是边界像素被覆盖的比例。
        let rows = r.ceil() as i32;
        for i in 0..rows {
            let mut inset_sum = 0.0f32;
            for k in 0..AA_SAMPLES {
                let dy = r - (i as f32 + (k as f32 + 0.5) / AA_SAMPLES as f32);
                inset_sum += r - (r * r - dy * dy).max(0.0).sqrt();
            }
            let inset = inset_sum / AA_SAMPLES as f32;
            self.fill_round_row(rect, rect.y + i as f32, inset, color);
            self.fill_round_row(rect, rect.bottom() - 1.0 - i as f32, inset, color);
        }
    }

    /// 圆角 + 线性渐变（"苹果风按钮"底座）。
    ///
    /// 输入：`rect`、`from`/`to`、`dir`（任意方向向量）、`radius`。
    /// 默认实现（CPU 兜底）：按圆角逐行算左右内缩，
    /// 在每一行里用水平条带近似渐变（对竖直渐变是精确的，对斜向是近似）。
    /// GPU 后端应覆盖为 SDF + 渐变单实例。
    fn fill_gradient_round_rect(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
        radius: f32,
    ) {
        let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if r <= 0.5 {
            self.fill_gradient_rect_dir(rect, from, to, dir);
            return;
        }
        // 中间整块（不受圆角影响）：直接用渐变
        self.fill_gradient_rect_dir(
            Rect::new(rect.x, rect.y + r, rect.w, rect.h - 2.0 * r),
            from,
            to,
            dir,
        );
        // 上下圆角行：每行只画 [x0, x1] 范围内的渐变条带
        let steps = (r.ceil() as i32).max(1);
        for i in 0..steps {
            let dy = r - (i as f32 + 0.5);
            let inset = r - (r * r - dy * dy).max(0.0).sqrt();
            let row = Rect::new(rect.x + inset, rect.y + i as f32, rect.w - 2.0 * inset, 1.0);
            // 1px 高的行里按 x 切 8 条（CPU 兜底的精度折衷）
            let n = 8;
            for k in 0..n {
                let t0 = k as f32 / n as f32;
                let t1 = (k + 1) as f32 / n as f32;
                let x0 = row.x + row.w * t0;
                let x1 = row.x + row.w * t1;
                // 用整个矩形的投影算 t（与 GPU 口径一致）
                let t = gradient_t(rect, dir, (x0 + x1) * 0.5, row.y + 0.5);
                self.fill_rect(Rect::new(x0, row.y, x1 - x0, 1.0), from.lerp(to, t));
            }
            let y = rect.bottom() - 1.0 - i as f32;
            let row = Rect::new(rect.x + inset, y, rect.w - 2.0 * inset, 1.0);
            for k in 0..n {
                let t0 = k as f32 / n as f32;
                let t1 = (k + 1) as f32 / n as f32;
                let x0 = row.x + row.w * t0;
                let x1 = row.x + row.w * t1;
                let t = gradient_t(rect, dir, (x0 + x1) * 0.5, y + 0.5);
                self.fill_rect(Rect::new(x0, y, x1 - x0, 1.0), from.lerp(to, t));
            }
        }
    }

    /// 绘制圆角外阴影。
    ///
    /// 输入：`rect` 是被投影的原始圆角矩形形状；`color` 含阴影不透明度；
    /// `radius` 是形状圆角半径；`offset` 是阴影相对原形状的位移（正 y 向下）；
    /// `blur` 是向外的线性衰减距离（像素），不是高斯模糊半径。
    ///
    /// 覆盖率契约：对平移后的圆角矩形有向距离 `d`（内部为负、外部为正），
    /// 令 `softness = max(2 * blur, 1)`，则
    /// `coverage = clamp(0.5 - d / softness, 0, 1)`。因此形状边界处覆盖率为
    /// `0.5`，向外 `blur` 像素降为 `0`，向内 `blur` 像素升为 `1`。
    ///
    /// 默认实现用分层圆角矩形近似该衰减，供不支持阴影图元的后端使用；内置
    /// Soft/GPU 后端会覆盖为逐像素精确的 SDF 实现。非有限输入、空矩形、
    /// 负 `blur` 或 `color.a <= 0` 不产生任何绘制。
    fn fill_shadow(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        blur: f32,
    ) {
        self.fill_shadow_with_spread(rect, color, radius, offset, blur, 0.0);
    }

    /// 绘制带 `spread` 的圆角外阴影。
    ///
    /// 语义是在原始投射圆角矩形上四边同时外扩 `spread`（负值内收），圆角半径
    /// 同步加 `spread` 后再钳制；随后再按 `offset` 平移、按 `blur` 做线性衰减。
    /// 若收缩后形状宽或高不大于 0，则不产生任何绘制。`spread` 是形状扩展量，
    /// 不是高斯模糊半径，也不等价于完整 CSS 阴影。
    ///
    /// 默认实现与 [`RenderCtx::fill_shadow`] 的分层近似一致；旧方法等价于
    /// `spread == 0.0`。`spread` 非有限时同样不产生绘制。
    fn fill_shadow_with_spread(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        blur: f32,
        spread: f32,
    ) {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !color.r.is_finite()
            || !color.g.is_finite()
            || !color.b.is_finite()
            || !color.a.is_finite()
            || color.a <= 0.0
            || !radius.is_finite()
            || !offset.0.is_finite()
            || !offset.1.is_finite()
            || !blur.is_finite()
            || blur < 0.0
            || !spread.is_finite()
        {
            return;
        }

        let expanded_w = rect.w + 2.0 * spread;
        let expanded_h = rect.h + 2.0 * spread;
        if !expanded_w.is_finite()
            || !expanded_h.is_finite()
            || expanded_w <= 0.0
            || expanded_h <= 0.0
        {
            return;
        }
        let shape = Rect::new(
            rect.x + offset.0 - spread,
            rect.y + offset.1 - spread,
            expanded_w,
            expanded_h,
        );
        if !shape.x.is_finite() || !shape.y.is_finite() {
            return;
        }
        let base_radius = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        let radius = (base_radius + spread).clamp(0.0, shape.w.min(shape.h) * 0.5);
        if blur <= 0.0 {
            self.fill_round_rect(shape, color, radius);
            return;
        }

        // 将 [blur 外缘, -blur 内缘] 切成等距壳层。每层先直接算出目标累计
        // 不透明度，再反解 source-over 所需的单层 alpha，使嵌套绘制后的累计
        // 结果沿距离近似线性。对于 alpha=1，最内层 alpha 自然为 1，只影响
        // 应完全覆盖的内部，不会把外层壳一次性涂满。
        const LAYERS: usize = 16;
        let alpha = color.a.clamp(0.0, 1.0);
        for layer in 1..=LAYERS {
            let fraction = layer as f32 / LAYERS as f32;
            let expansion = blur * (1.0 - 2.0 * fraction);
            let layer_rect = Rect::new(
                shape.x - expansion,
                shape.y - expansion,
                shape.w + 2.0 * expansion,
                shape.h + 2.0 * expansion,
            );
            if layer_rect.w <= 0.0 || layer_rect.h <= 0.0 {
                continue;
            }
            let target = alpha * fraction;
            let previous = alpha * (layer - 1) as f32 / LAYERS as f32;
            let step_alpha = if target >= 1.0 {
                1.0
            } else if previous >= 1.0 {
                0.0
            } else {
                ((target - previous) / (1.0 - previous)).clamp(0.0, 1.0)
            };
            if step_alpha <= 0.0 {
                continue;
            }
            let layer_radius =
                (radius + expansion).clamp(0.0, layer_rect.w.min(layer_rect.h) * 0.5);
            self.fill_round_rect(layer_rect, color.with_alpha(step_alpha), layer_radius);
        }
    }

    /// 绘制圆角内阴影。
    ///
    /// 内阴影只出现在 `rect` 的圆角形状内部，并被该形状裁剪：
    /// - `offset` 是阴影投射形状相对原形状的平移（正 y 向下）；`(0, 0)` 表示
    ///   阴影沿四边向内衰减，正偏移在左上侧留下更深的阴影带。
    /// - `blur` 是向内线性衰减距离（像素），不是高斯模糊半径。
    /// - `radius` 是圆角半径，自动钳制到短边一半。
    ///
    /// 覆盖率契约：`d0` 是原形状的有向距离，`d1` 是同一形状平移 `offset` 后的
    /// 有向距离，`softness = max(2 * blur, 1)`，则
    /// `coverage = clamp(0.5 - d0, 0, 1) * clamp(0.5 + d1 / softness, 0, 1)`。
    /// 第一项把结果限制在原形状内部并保留 1px 抗锯边；第二项在平移形状边界处为
    /// `0.5`，向其内部 `blur` 像素线性降到 `0`，向外 `blur` 像素升到 `1`。
    /// 因而 `offset == (0, 0)` 且 `blur == 0` 时除抗锯边外不产生覆盖面积。
    ///
    /// 默认实现用最多 `32 × 32` 个矩形单元格按上述 SDF 采样兜底，供不支持
    /// 内阴影图元的后端使用；内置 Soft/GPU/D3D11 后端会覆盖为逐像素或单实例
    /// 精确实现。非有限输入、空矩形、`blur < 0` 或 `color.a <= 0` 不产生任何绘制。
    fn fill_inner_shadow(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        blur: f32,
    ) {
        self.fill_inner_shadow_with_spread(rect, color, radius, offset, blur, 0.0);
    }

    /// 绘制带 `spread` 的圆角内阴影。
    ///
    /// 原始 `rect` 仍是唯一裁剪区域，不随 `spread` 改变。投射形状相对原形状
    /// 平移 `offset` 后四边内缩 `spread`（负值外扩），圆角半径同步减 `spread`
    /// 后再钳制；因此正 `spread` 会缩小未阴影的“孔洞”、扩大内阴影范围，
    /// 负值则相反。若孔洞收缩为空，整个原形状内部都按完全投影处理。
    ///
    /// 默认实现使用与 [`RenderCtx::fill_inner_shadow`] 相同的单元格采样兜底；
    /// 旧方法等价于 `spread == 0.0`。`spread` 非有限时不产生绘制。
    fn fill_inner_shadow_with_spread(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        blur: f32,
        spread: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_color(color)
            || color.a <= 0.0
            || !radius.is_finite()
            || !offset.0.is_finite()
            || !offset.1.is_finite()
            || !blur.is_finite()
            || blur < 0.0
            || !spread.is_finite()
        {
            return;
        }

        let original_radius = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        let hole_w = rect.w - 2.0 * spread;
        let hole_h = rect.h - 2.0 * spread;
        if !hole_w.is_finite() || !hole_h.is_finite() {
            return;
        }
        let hole_empty = hole_w <= 0.0 || hole_h <= 0.0;
        let shifted = Rect::new(
            rect.x + offset.0 + spread,
            rect.y + offset.1 + spread,
            hole_w.max(0.0),
            hole_h.max(0.0),
        );
        let shifted_radius = if hole_empty {
            0.0
        } else {
            (original_radius - spread).clamp(0.0, shifted.w.min(shifted.h) * 0.5)
        };
        let softness = (2.0 * blur).max(1.0);
        let alpha = color.a.clamp(0.0, 1.0);
        let cols = (rect.w.ceil() as i32).clamp(1, GRADIENT_STEPS as i32);
        let rows = (rect.h.ceil() as i32).clamp(1, GRADIENT_STEPS as i32);
        for row in 0..rows {
            let y0 = rect.y + (rect.h * row as f32 / rows as f32).round();
            let y1 = rect.y + (rect.h * (row + 1) as f32 / rows as f32).round();
            if y1 <= y0 {
                continue;
            }
            let cy = (y0 + y1) * 0.5;
            for col in 0..cols {
                let x0 = rect.x + (rect.w * col as f32 / cols as f32).round();
                let x1 = rect.x + (rect.w * (col + 1) as f32 / cols as f32).round();
                if x1 <= x0 {
                    continue;
                }
                let cx = (x0 + x1) * 0.5;
                let inside = (0.5 - rounded_rect_sdf(cx, cy, rect, radius)).clamp(0.0, 1.0);
                if inside <= 0.0 {
                    continue;
                }
                let falloff = if hole_empty {
                    1.0
                } else {
                    (0.5 + rounded_rect_sdf(cx, cy, shifted, shifted_radius) / softness)
                        .clamp(0.0, 1.0)
                };
                let coverage = inside * falloff;
                if coverage <= 0.0 {
                    continue;
                }
                self.fill_rect(
                    Rect::new(x0, y0, x1 - x0, y1 - y0),
                    color.with_alpha(alpha * coverage),
                );
            }
        }
    }

    /// 绘制真正的 σ 高斯圆角外阴影。
    ///
    /// 与 [`RenderCtx::fill_shadow`] 的线性 SDF 衰减不同，这里把平移、扩展后的
    /// 圆角形状与各向同性高斯核
    /// `G(x, y) = exp(-(x²+y²)/(2σ²)) / (2πσ²)` 做卷积，截断到 `3σ`。
    /// `sigma` 是高斯标准差（像素），必须有限且 `>= 0`；`sigma <= 0` 时退化为
    /// 普通抗锯边圆角填充。`offset` 与 `spread` 的几何语义同
    /// [`RenderCtx::fill_shadow_with_spread`]。
    ///
    /// 默认实现使用按高斯 CDF 分层的圆角矩形近似，供不实现图层模糊的旧后端
    /// 使用；内置 Soft/GPU/D3D11 后端以图层隔离 + 可分离高斯卷积覆盖。
    fn fill_gaussian_shadow(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        sigma: f32,
    ) {
        self.fill_gaussian_shadow_with_spread(rect, color, radius, offset, sigma, 0.0);
    }

    /// 绘制带 `spread` 的 σ 高斯圆角外阴影。
    ///
    /// 先按 `spread` 外扩（负值内收）并同步调整圆角半径，再平移 `offset`，
    /// 最后与标准差为 `sigma`（像素）的二维高斯核卷积。截断半径为 `3 * sigma`，
    /// 核能量归一化，因此阴影总覆盖量不随 `sigma` 漂移。非有限输入、空矩形、
    /// `color.a <= 0`、负 `sigma` 或收缩后形状为空时不产生任何绘制。
    ///
    /// 默认实现按高斯 CDF 增量绘制嵌套圆角壳层；这是旧后端的可移植兜底，
    /// 不依赖离屏层。支持 [`LayerSpec::gaussian_blur`] 的后端应覆盖为精确的
    /// 可分离卷积，避免壳层离散化误差。
    fn fill_gaussian_shadow_with_spread(
        &mut self,
        rect: Rect,
        color: Color,
        radius: f32,
        offset: (f32, f32),
        sigma: f32,
        spread: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_color(color)
            || color.a <= 0.0
            || !radius.is_finite()
            || !offset.0.is_finite()
            || !offset.1.is_finite()
            || !sigma.is_finite()
            || sigma < 0.0
            || !spread.is_finite()
        {
            return;
        }
        let expanded_w = rect.w + 2.0 * spread;
        let expanded_h = rect.h + 2.0 * spread;
        if !expanded_w.is_finite()
            || !expanded_h.is_finite()
            || expanded_w <= 0.0
            || expanded_h <= 0.0
        {
            return;
        }
        let shape = Rect::new(
            rect.x + offset.0 - spread,
            rect.y + offset.1 - spread,
            expanded_w,
            expanded_h,
        );
        if !shape.x.is_finite() || !shape.y.is_finite() {
            return;
        }
        let base_radius = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        let shape_radius = (base_radius + spread).clamp(0.0, shape.w.min(shape.h) * 0.5);
        if sigma <= 0.0 {
            self.fill_round_rect(shape, color, shape_radius);
            return;
        }

        // 从最外壳（+3σ）向最内壳（-3σ）依次绘制。每层先求该边界处的目标
        // 高斯覆盖率 Φ(-e/σ)，再反解 source-over 增量，使嵌套累计结果贴近
        // 连续高斯 CDF，而不是线性衰减。
        const SHELLS: usize = 24;
        let alpha = color.a.clamp(0.0, 1.0);
        let mut previous = 0.0f32;
        for index in 0..SHELLS {
            let t = index as f32 / (SHELLS - 1) as f32;
            let expansion = 3.0 * sigma * (1.0 - 2.0 * t);
            let target = gaussian_cdf(-expansion / sigma).clamp(0.0, 1.0);
            let step = if previous >= 1.0 {
                0.0
            } else {
                ((target - previous) / (1.0 - previous)).clamp(0.0, 1.0)
            };
            previous = previous + step * (1.0 - previous);
            if step <= 0.0 {
                continue;
            }
            let layer_rect = Rect::new(
                shape.x - expansion,
                shape.y - expansion,
                shape.w + 2.0 * expansion,
                shape.h + 2.0 * expansion,
            );
            if layer_rect.w <= 0.0 || layer_rect.h <= 0.0 {
                continue;
            }
            let layer_radius =
                (shape_radius + expansion).clamp(0.0, layer_rect.w.min(layer_rect.h) * 0.5);
            self.fill_round_rect(layer_rect, color.with_alpha(alpha * step), layer_radius);
        }
    }

    /// 圆角描边（只画轮廓，不填内部）。
    ///
    /// 输入：`rect`、`color`、`width`（描边宽度，居中于边界）、`radius`。
    /// 默认实现（CPU 兜底）：先画外圆角再用背景色挖内部是不行的（会覆盖下层），
    /// 所以这里抽象为"上下左右四条带 + 四个圆角环"：直边用 `fill_rect`，
    /// 圆角用逐行弦长差异画出带宽度的弧。后端（D3D）应覆盖为 SDF 单实例。
    fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
        let w = width.max(0.0);
        if w <= 0.0 || rect.is_empty() {
            return;
        }
        let r = radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
        if r <= 0.5 {
            self.stroke_rect(rect, color, w);
            return;
        }
        // 直边（上下各一条、左右两条只到圆角起点）
        self.fill_rect(Rect::new(rect.x + r, rect.y, rect.w - 2.0 * r, w), color);
        self.fill_rect(
            Rect::new(rect.x + r, rect.bottom() - w, rect.w - 2.0 * r, w),
            color,
        );
        self.fill_rect(Rect::new(rect.x, rect.y + r, w, rect.h - 2.0 * r), color);
        self.fill_rect(
            Rect::new(rect.right() - w, rect.y + r, w, rect.h - 2.0 * r),
            color,
        );
        // 四个圆角：逐行画出弦长差（外弧 - 内弧）
        let steps = (r.ceil() as i32).max(1);
        for i in 0..steps {
            let dy = r - (i as f32 + 0.5);
            let outer = (r * r - dy * dy).max(0.0).sqrt();
            let inner_r = (r - w).max(0.0);
            let inner = if dy.abs() <= inner_r {
                (inner_r * inner_r - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let band = (outer - inner).max(0.0);
            if band <= 0.0 {
                continue;
            }
            // 左上 / 右上
            self.fill_rect(
                Rect::new(rect.x + r - outer, rect.y + i as f32, band, 1.0),
                color,
            );
            self.fill_rect(
                Rect::new(rect.right() - r + inner, rect.y + i as f32, band, 1.0),
                color,
            );
            // 左下 / 右下
            let y = rect.bottom() - 1.0 - i as f32;
            self.fill_rect(Rect::new(rect.x + r - outer, y, band, 1.0), color);
            self.fill_rect(Rect::new(rect.right() - r + inner, y, band, 1.0), color);
        }
    }

    /// 圆角单行：左/右边界像素按覆盖率给 alpha，中间实色。
    fn fill_round_row(&mut self, rect: Rect, y: f32, inset: f32, color: Color) {
        let x0 = rect.x + inset;
        let x1 = rect.right() - inset;
        if x1 <= x0 {
            return;
        }
        let left_px = x0.floor();
        let right_px = x1.ceil();
        let left_frac = (x0 - left_px).clamp(0.0, 1.0);
        let right_frac = (right_px - x1).clamp(0.0, 1.0);

        if left_frac > 0.001 {
            self.fill_rect(
                Rect::new(left_px, y, 1.0, 1.0),
                color.with_alpha(color.a * (1.0 - left_frac)),
            );
        }
        if right_frac > 0.001 {
            self.fill_rect(
                Rect::new(right_px - 1.0, y, 1.0, 1.0),
                color.with_alpha(color.a * (1.0 - right_frac)),
            );
        }
        let body_x0 = left_px + if left_frac > 0.001 { 1.0 } else { 0.0 };
        let body_x1 = right_px - if right_frac > 0.001 { 1.0 } else { 0.0 };
        if body_x1 > body_x0 {
            self.fill_rect(Rect::new(body_x0, y, body_x1 - body_x0, 1.0), color);
        }
    }

    /// 全方向线性渐变：`dir = (dx, dy)`（任意向量，不需归一化）。
    ///
    /// 默认实现：沿主导轴切 1px 条带，每条按其中心在 `dir` 上的投影取色。
    /// 对轴向渐变是精确的；对斜向渐变是“沿主导轴逐行/逐列变色”的近似
    /// （`fill_rect` 只能画轴对齐矩形，真正的任意角渐变需要 GPU 图元）。
    fn fill_gradient_rect_dir(&mut self, rect: Rect, from: Color, to: Color, dir: (f32, f32)) {
        if rect.is_empty() || (from.a <= 0.0 && to.a <= 0.0) {
            return;
        }
        let (dx, dy) = dir;
        let len2 = dx * dx + dy * dy;
        if len2 <= f32::EPSILON {
            self.fill_rect(rect, from);
            return;
        }
        let proj = |x: f32, y: f32| -> f32 { ((x - rect.x) * dx + (y - rect.y) * dy) / len2 };
        let corners = [
            proj(rect.x, rect.y),
            proj(rect.right(), rect.y),
            proj(rect.x, rect.bottom()),
            proj(rect.right(), rect.bottom()),
        ];
        let t_min = corners.iter().cloned().fold(f32::MAX, f32::min);
        let t_max = corners.iter().cloned().fold(f32::MIN, f32::max);
        let span = t_max - t_min;
        if span <= f32::EPSILON {
            self.fill_rect(rect, from);
            return;
        }

        let vertical = dx.abs() >= dy.abs();
        let extent = if vertical { rect.w } else { rect.h };
        let count = (extent.round() as i32).clamp(1, 512);
        let steps = (GRADIENT_STEPS as i32).max(1);
        // 颜色按 steps 档量化：既保证平滑，又避免每个 1px 条带都算一次 lerp
        let _ = steps;
        for i in 0..count {
            let a0 = i as f32 / count as f32;
            let a1 = (i + 1) as f32 / count as f32;
            let t = if vertical {
                let cx = rect.x + rect.w * (a0 + a1) * 0.5;
                ((proj(cx, rect.y + rect.h * 0.5) - t_min) / span).clamp(0.0, 1.0)
            } else {
                let cy = rect.y + rect.h * (a0 + a1) * 0.5;
                ((proj(rect.x + rect.w * 0.5, cy) - t_min) / span).clamp(0.0, 1.0)
            };
            let c = from.lerp(to, t);
            if vertical {
                let x0 = (rect.w * a0).round();
                let x1 = (rect.w * a1).round();
                if x1 > x0 {
                    self.fill_rect(Rect::new(rect.x + x0, rect.y, x1 - x0, rect.h), c);
                }
            } else {
                let y0 = (rect.h * a0).round();
                let y1 = (rect.h * a1).round();
                if y1 > y0 {
                    self.fill_rect(Rect::new(rect.x, rect.y + y0, rect.w, y1 - y0), c);
                }
            }
        }
    }

    /// 一维渐变（兼容旧接口）：等价于 dir = (1,0) 或 (0,1)。
    fn fill_gradient_rect(&mut self, rect: Rect, from: Color, to: Color, horizontal: bool) {
        let dir = if horizontal { (1.0, 0.0) } else { (0.0, 1.0) };
        self.fill_gradient_rect_dir(rect, from, to, dir);
    }

    /// 径向渐变：在 `rect` 内绘制以逻辑坐标 `center` 为圆心、`radius` 为半径的
    /// 两色圆形渐变。
    ///
    /// 颜色参数：`t = clamp(distance(pixel_center, center) / radius, 0, 1)`，
    /// `t == 0` 为 `from`，`t == 1` 为 `to`。`center` 与 `radius` 和 `rect` 使用
    /// 同一逻辑坐标系，并随 `push_transform` 的均匀缩放一起缩放。裁剪只缩小
    /// 可见区域，不重新基准化圆心或半径。
    ///
    /// 默认实现用最多 `32 × 32` 个矩形单元格采样原坐标，供自定义后端兜底；
    /// `SoftBackend`、`GpuCanvas` 与 D3D11 覆盖为逐像素精确实例/光栅。
    /// 非有限输入、空矩形或 `radius <= 0` 不产生绘制。
    fn fill_radial_gradient(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        center: (f32, f32),
        radius: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_color(from)
            || !finite_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
        {
            return;
        }
        fill_gradient_grid(self, rect, from, to, |x, y| {
            radial_gradient_t(center, radius, x, y)
        });
    }

    /// 锥形渐变：在 `rect` 内绘制以逻辑坐标 `center` 为圆心、从 `start_angle`
    /// 开始顺时针扫描一周的两色角度渐变。
    ///
    /// 角度单位为弧度：`0` 指向 `+x`，正方向指向屏幕坐标系的 `+y`（视觉顺时针）。
    /// 令 `a = atan2(y - center.y, x - center.x)`，则
    /// `t = frac((a - start_angle) / 2π)`；`t == 0` 为 `from`，`t == 1` 边缘为 `to`，
    /// 旋转一周后回到 `from`。圆心处定义为 `t == 0`。裁剪与变换语义同
    /// [`RenderCtx::fill_radial_gradient`]。
    ///
    /// 默认实现用最多 `32 × 32` 个矩形单元格采样原坐标；`SoftBackend`、
    /// `GpuCanvas` 与 D3D11 覆盖为逐像素精确实例/光栅。非有限输入、空矩形或
    /// 非有限 `start_angle` 不产生绘制。
    fn fill_conical_gradient(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        center: (f32, f32),
        start_angle: f32,
    ) {
        if !finite_gradient_rect(rect)
            || !finite_color(from)
            || !finite_color(to)
            || !center.0.is_finite()
            || !center.1.is_finite()
            || !start_angle.is_finite()
        {
            return;
        }
        fill_gradient_grid(self, rect, from, to, |x, y| {
            conical_gradient_t(center, start_angle, x, y)
        });
    }

    /// 裁剪栈：滚动容器由框架自动压栈，组件不需要手动调用。
    fn push_clip(&mut self, rect: Rect);
    /// 弹出最近一次 `push_clip`。必须与 push 严格配对——不配对会让后续绘制被错误裁剪。
    fn pop_clip(&mut self);

    /// 压入一层不透明度。
    ///
    /// 默认空实现：旧后端（以及测试用的 mock）不必实现就能编译。
    /// 真正支持的后端应将其与栈上其他层**乘积**，
    /// 并在最终像素输出时作用于 alpha。
    fn push_opacity(&mut self, _opacity: f32) {}

    /// 弹出栈顶不透明度（默认空实现）。
    fn pop_opacity(&mut self) {}

    /// 压入一个离屏 layer（图层隔离 + 组透明度）。
    ///
    /// 语义：`bounds` 与当前裁剪链求交后作为离屏区域；layer 内所有图元先按各自的
    /// 逐图元透明度画进隔离缓冲，弹栈时再以 `opacity` 一次性 source-over 到父层。
    /// 这与 [`RenderCtx::push_opacity`] 的“逐图元乘 alpha”不同：重叠图元在 layer 内
    /// 只合成一次，不会重复叠加。
    ///
    /// 返回 `false` 表示后端不支持、`bounds` 无效或嵌套过深；**调用方仍必须配对调用
    /// [`RenderCtx::pop_layer`]**。收到 `false` 时调用方不得绘制 layer 内容（跳过该
    /// layer），也不得退化成逐图元透明度：支持隔离的后端（如软后端）会同时把该层
    /// 内容丢弃（fail closed），而默认不支持的后端本来就不隔离。内置
    /// `SoftBackend`、`GpuCanvas` 与 GPU 后端（WebGL2/GLES3/D3D11）实现该契约，
    /// 但生产 `UiTree` 目前没有调用者。`bounds` 与 `push_clip` 同为设备像素坐标，
    /// 不跟随变换缩放。
    ///
    /// 默认实现返回 `false`。旧后端只需保留/实现本方法即可维持原有行为；
    /// 支持混合模式的后端应实现 [`RenderCtx::push_layer_with_blend`]，并保持
    /// 本方法严格等价于 `Normal`。
    fn push_layer(&mut self, _bounds: Rect, _opacity: f32) -> bool {
        false
    }

    /// 压入一个带指定混合模式的离屏 layer（图层隔离 + 组透明度）。
    ///
    /// `Normal` 与 [`RenderCtx::push_layer`] 的 source-over 语义完全相同；`Add`
    /// 在弹栈时按预乘 alpha 逐通道相加并钳制。`bounds`、失败配对规则和组透明度
    /// 语义均与 `push_layer` 相同。
    ///
    /// 默认实现仅在 `Normal` 时委托给 [`RenderCtx::push_layer`]；其他模式通过
    /// `push_layer(Rect::ZERO, opacity)` 走既有“无效 bounds 压入占位层”契约并
    /// 返回 `false`，保证调用方随后配对调用 [`RenderCtx::pop_layer`] 时不会误弹
    /// 外层，同时避免旧后端把新语义静默退化成 `Normal`。不支持的模式必须 fail
    /// closed，调用方不得绘制层内容。
    fn push_layer_with_blend(&mut self, bounds: Rect, opacity: f32, mode: BlendMode) -> bool {
        match mode {
            BlendMode::Normal => self.push_layer(bounds, opacity),
            _ => {
                let _ = self.push_layer(Rect::ZERO, opacity);
                false
            }
        }
    }

    /// 按完整 [`LayerSpec`] 压入一个隔离图层。
    ///
    /// 这是混合模式、遮罩、仿射变换与高斯模糊的统一入口。返回 `false` 时
    /// 后端**必须已经压入占位层**，调用方仍需配对调用 [`RenderCtx::pop_layer`]，
    /// 且不得向该层绘制内容；支持的后端会丢弃占位层内容，不会误弹外层。
    ///
    /// 默认实现只把无遮罩、无变换、无模糊的请求转发给
    /// [`RenderCtx::push_layer_with_blend`]；任何扩展能力都 fail closed。
    fn push_layer_spec(&mut self, spec: LayerSpec) -> bool {
        if spec.mask.is_none()
            && spec.transform.is_none()
            && spec.gaussian_blur.is_finite()
            && spec.gaussian_blur == 0.0
        {
            self.push_layer_with_blend(spec.bounds, spec.opacity, spec.blend)
        } else {
            let _ = self.push_layer(Rect::ZERO, spec.opacity);
            false
        }
    }

    /// 压入带遮罩的普通图层（`Normal` 混合、无变换、无模糊）。
    fn push_layer_with_mask(&mut self, bounds: Rect, opacity: f32, mask: LayerMask) -> bool {
        self.push_layer_spec(LayerSpec::new(bounds, opacity).with_mask(mask))
    }

    /// 压入带仿射变换的普通图层（`Normal` 混合、无遮罩、无模糊）。
    fn push_layer_with_affine(&mut self, bounds: Rect, transform: Affine2D, opacity: f32) -> bool {
        self.push_layer_spec(LayerSpec::new(bounds, opacity).with_transform(transform))
    }

    /// 弹出栈顶 layer 并合成（默认空实现，必须与 [`RenderCtx::push_layer`] 配对）。
    fn pop_layer(&mut self) {}

    /// 当前主题。默认返回内置暗色主题，应用可注入自己的。
    fn theme(&self) -> &crate::theme::Theme {
        &crate::theme::DARK_THEME
    }
}

/// 事件上下文：组件通过它向框架提请"焦点/重绘/重排"。
///
/// 刻意不借用树的字段：只有值拷贝，组件无法从事件里偷改树结构。
pub struct EventCtx {
    /// 当前焦点节点 id（快照）。
    pub focus: Option<String>,
    /// 组件请求把焦点移交给谁（分发结束后由框架统一执行）。
    pub focus_request: Option<String>,
    #[doc(hidden)]
    pub redraw: bool,
    #[doc(hidden)]
    pub relayout: bool,
    /// 本帧的视口尺寸；事件坐标换算与边界判断都用它。
    pub viewport: Size,
    /// 本次分发中组件产生的意图。框架只负责搬运，不解释。
    #[doc(hidden)]
    pub commands: Vec<crate::command::Command>,

    /// 当前处于哪个路由阶段。
    pub phase: crate::event::EventPhase,
    /// 本次事件命中/捕获的目标节点 id。
    pub target: String,
    /// 置 true 后，框架立刻停止后续阶段（捕获拦截 / 冒泡截断）。
    pub stop_propagation: bool,
    /// 当前事件对应的指针身份；非指针事件为 `None`。
    ///
    /// 传统 `Mouse*` 事件归一化为 [`PointerId::MOUSE`]。控件可用它区分
    /// 多指针手势（例如两根手指分别拖拽两个滑块）。
    #[doc(hidden)]
    pub pointer_id: Option<PointerId>,
    /// 当前指针的设备类型；非指针事件为 [`PointerKind::Mouse`]。
    #[doc(hidden)]
    pub pointer_kind: PointerKind,
    /// 本次指针事件按下的鼠标键（`None` 表示移动或非指针事件）。
    #[doc(hidden)]
    pub pointer_button: Option<MouseButton>,
    /// 本次聚焦后焦点环是否应显示（`:focus-visible` 语义）。
    #[doc(hidden)]
    pub focus_visible: bool,
    /// 本次事件推导出的焦点来源（指针/键盘/程序化）。
    #[doc(hidden)]
    pub focus_source: Option<FocusSource>,
    /// 是否有处理器调用了 [`EventCtx::prevent_default`]。
    #[doc(hidden)]
    pub default_prevented: bool,
    /// 本次分发里**真正要求重排**的节点 id（框架内部记账，组件不要读写）。
    ///
    /// 用途：`Relayout` 的脏区要标在"请求者"身上，而不是命中目标身上
    /// （滚动时命中目标是行，请求者是外层滚动容器）。
    #[doc(hidden)]
    pub relayout_from: Option<String>,
    /// 置 true 时，即使返回 `Handled` 也继续冒泡（罕见，需显式请求）。
    #[doc(hidden)]
    pub propagate: bool,
    /// 指针捕获请求，分发结束后由框架落实。
    pub pointer_capture: Option<crate::event::PointerCapture>,
    /// 拖拽开始请求：控件在指针按下并移动超过阈值后调用
    /// [`EventCtx::begin_drag`]，树会建立拖放会话并在同一帧派发 `DragStart`。
    ///
    /// 一次分发里只有第一个请求生效；`None` 表示本事件不发起拖拽。
    #[doc(hidden)]
    pub drag_start: Option<crate::event::DragPayload>,
    /// 焦点守卫：在处理 `Focus` 事件时置 true 可以拒绝这次焦点变更。
    #[doc(hidden)]
    pub focus_vetoed: bool,
    /// 请求把 IME 候选窗钉在某个屏幕坐标（组件算好光标位置后填）。
    #[doc(hidden)]
    pub ime_candidate: Option<Pos>,
    /// 本次分发是否显式失效了旧的 IME 候选锚点。
    ///
    /// `ime_candidate=None` 也可能是“本事件与 IME 无关”，不能据此清树里的
    /// pending；只有组件明确调用 [`EventCtx::clear_ime_candidate`] 才置位。
    #[doc(hidden)]
    pub(crate) ime_candidate_cleared: bool,
    /// 本次分发中组件提交的浮层请求（分发结束后由 `UiTree` 统一挂载）。
    #[doc(hidden)]
    pub popup_requests: Vec<PopupRequest>,
    /// 与 `popup_requests` 同下标对应的 owner 绑定；仅由 `request_popup_following`
    /// 系列方法写入。公开请求列表仍保持原样，供既有内部测试和诊断读取。
    pub(crate) following_popup_requests: Vec<FollowingPopupRequest>,
    /// 请求关闭的浮层 id（分发结束后由树执行）。
    pub close_popup_requests: Vec<String>,
    /// 组件请求启动的属性动画（`key`, `Animate`）。
    ///
    /// 为何是"请求队列"而不是直接调 `UiTree::animate`：`EventCtx` 刻意不持有树
    /// （只有值拷贝，见结构体文档），所以用与 `popup_requests` 完全同构的方式交给 UiTree 消费。
    #[doc(hidden)]
    pub anim_requests: Vec<(u64, crate::animation::Animate)>,
    /// **DPI 缩放**（96 = 100%）。
    ///
    /// 为何要在事件里有它：命中测试必须与绘制用**同一个**尺寸。
    /// 在 125% DPI 下，菜单项高 26×1.25=32.5px；若命中还按 26px 算，
    /// 就会出现"点得到但画在别处"。
    ///
    /// 由 `UiTree` 在 `layout()` 时从 `metrics.scale()` 写入，分发前拷贝到每个 ctx。
    pub scale: f32,
    /// 平台双击判定间隔（同一位置两次按下/抬起的最大间隔）。
    ///
    /// 由 [`crate::UiTree::set_double_click_window`] 注入；组件应优先使用该值，
    /// 只有显式配置了自身语义时才覆盖。`Duration::ZERO` 表示禁用双击手势。
    pub double_click_window: Duration,
}

impl EventCtx {
    /// 建立事件上下文。`focus` 是当前焦点节点（组件据此判断自己是否持有键盘），`viewport` 用于把点击位置换算成布局坐标。
    pub fn new(focus: Option<String>, viewport: Size) -> Self {
        Self {
            focus,
            focus_request: None,
            redraw: false,
            relayout: false,
            viewport,
            commands: Vec::new(),
            phase: crate::event::EventPhase::Target,
            target: String::new(),
            stop_propagation: false,
            pointer_id: None,
            pointer_kind: PointerKind::Mouse,
            pointer_button: None,
            focus_visible: true,
            focus_source: None,
            default_prevented: false,
            relayout_from: None,
            propagate: false,
            pointer_capture: None,
            drag_start: None,
            focus_vetoed: false,
            ime_candidate: None,
            ime_candidate_cleared: false,
            popup_requests: Vec::new(),
            following_popup_requests: Vec::new(),
            close_popup_requests: Vec::new(),
            anim_requests: Vec::new(),
            // 默认 1.0：测试与非布局路径行为不变；真实值由 `UiTree` 在 `layout()` 后写入。
            scale: 1.0,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
        }
    }

    /// 请求把 IME 候选窗钉到这个屏幕坐标（由应用层落实）。
    pub fn set_ime_candidate(&mut self, pos: Pos) {
        self.ime_candidate = Some(pos);
        self.ime_candidate_cleared = false;
    }

    /// 显式失效上一次 IME 候选锚点。
    ///
    /// 文本提交、光标移动或失焦后，旧候选坐标已经不再对应插入符。组件必须
    /// 调用本方法，`UiTree` 才会清掉尚未被应用层取走的 `pending_ime`；
    /// 仅让 `ime_candidate=None` 表示“本事件没有新的定位请求”，不会清旧值。
    pub fn clear_ime_candidate(&mut self) {
        self.ime_candidate = None;
        self.ime_candidate_cleared = true;
    }

    /// 发起控件间拖拽。
    ///
    /// 典型用法：在 `MouseDown`/`PointerDown` 里记下起点并捕获指针，移动超过
    /// 阈值后调用本方法；树会在本帧建立拖放会话，把 `DragStart` 发给源控件，
    /// 之后按指针位置向声明了 `Widget::drop_target` 的控件派发
    /// `DragEnter` / `DragOver` / `DragLeave` / `Drop`。
    ///
    /// 约束：同一时刻只允许一个拖放会话；已有会话时新请求被忽略。会话结束
    /// 时树会释放源控件的指针捕获，并向源派发一次 `DragEnd`（`dropped` 表示
    /// 目标是否接受了放置），源据此提交或回滚预览状态。
    pub fn begin_drag(&mut self, payload: crate::event::DragPayload) {
        if self.drag_start.is_none() {
            self.drag_start = Some(payload);
        }
    }

    /// 拒绝本次焦点变更（只能在 `UiEvent::Focus` 的处理中调用）。
    pub fn veto_focus(&mut self) {
        self.focus_vetoed = true;
    }

    /// 立刻终止后续阶段（Capture 里拦事件、Bubble 里截断都用它）。
    pub fn stop_propagation(&mut self) {
        self.stop_propagation = true;
    }

    /// 当前事件的指针身份。
    ///
    /// 传统 `Mouse*` 事件返回 [`PointerId::MOUSE`]；键盘/文本等非指针事件返回
    /// `None`。规范 `Pointer*` 事件返回其携带的身份。
    pub fn pointer_id(&self) -> Option<PointerId> {
        self.pointer_id
    }

    /// 当前事件的指针设备类型；非指针事件返回 [`PointerKind::Mouse`]。
    pub fn pointer_kind(&self) -> PointerKind {
        self.pointer_kind
    }

    /// 当前焦点（在 `Focus(true)` 处理中）是否应显示焦点环。
    ///
    /// 键盘遍历与程序化聚焦为 `true`；指针点击引发的聚焦为 `false`。
    /// 不关心焦点的控件可以忽略它。
    pub fn is_focus_visible(&self) -> bool {
        self.focus_visible
    }

    /// 本次事件推导出的焦点来源；非输入事件返回 `None`。
    pub fn focus_source(&self) -> Option<FocusSource> {
        self.focus_source
    }

    /// 取消本事件的宿主默认动作，但不停止传播。
    ///
    /// 宿主或平台层（例如浏览器后端）通过 [`crate::DispatchOutcome`] 的
    /// `default_prevented` 读取结果；在捕获阶段调用也会作用于整个派发。
    pub fn prevent_default(&mut self) {
        self.default_prevented = true;
    }

    /// 本次派发里是否已有处理器取消默认动作。
    pub fn is_default_prevented(&self) -> bool {
        self.default_prevented
    }

    /// 即使 `Handled` 也继续冒泡。
    pub fn allow_propagation(&mut self) {
        self.propagate = true;
    }

    /// 请求指针捕获：直到 `release_pointer_capture` 之前，
    /// 所有 `MouseMove` / `MouseUp` 都强制派发给这个节点（无视坐标）。
    pub fn set_pointer_capture(&mut self, id: impl Into<String>) {
        self.pointer_capture = Some(crate::event::PointerCapture::Capture(id.into()));
    }

    /// 释放指针捕获。
    pub fn release_pointer_capture(&mut self) {
        self.pointer_capture = Some(crate::event::PointerCapture::Release);
    }

    /// **当前 DPI 缩放**（96 = 100%）。
    ///
    /// 用途：命中测试里计算"随 scale 变化的尺寸"（如菜单项高、标签栏高），
    /// 保证与 `render` 用的 `ctx.scale()`（同一 trait 方法）**一致**。
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// 当前平台双击判定间隔。
    pub fn double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 当前是否处于目标阶段。
    pub fn is_target(&self) -> bool {
        self.phase == crate::event::EventPhase::Target
    }

    /// 请应用层做一件事。框架不理解 `name` 的含义。
    pub fn emit_app(&mut self, name: impl Into<String>, args: crate::json::Json) {
        self.commands.push(crate::command::Command::app(name, args));
    }

    /// 请某个节点执行一个动作（组件不需要认识对方）。
    pub fn emit_node(
        &mut self,
        target: impl Into<String>,
        action: impl Into<String>,
        args: crate::json::Json,
    ) {
        self.commands
            .push(crate::command::Command::node(target, action, args));
    }

    /// 直接投递一条命令。
    pub fn emit(&mut self, cmd: crate::command::Command) {
        self.commands.push(cmd);
    }

    /// 请求把键盘焦点交给某个节点。为什么要"请求"而不是直接改：焦点是**树的状态**，必须在分发结束后统一落实，否则同一次事件里两个组件会各自以为自己拿到了焦点。
    pub fn request_focus(&mut self, id: impl Into<String>) {
        self.focus_request = Some(id.into());
    }

    /// 请求重绘（脏区由树在分发后统一标）。
    pub fn request_redraw(&mut self) {
        self.redraw = true;
    }

    /// 请求重排。只有尺寸/结构真的变了才该用它——它会触发整棵子树的测量。
    pub fn request_relayout(&mut self) {
        self.relayout = true;
        self.redraw = true;
    }

    /// 某个节点是否持有键盘焦点。
    pub fn is_focused(&self, id: &str) -> bool {
        self.focus.as_deref() == Some(id)
    }

    /// 把组件的返回值与已累积的标志合并。
    /// 请求打开一个浮层（非模态）。
    ///
    /// 输入：`factory`（分发结束后才调用）、`anchor`（触发控件屏幕矩形）。
    /// 副作用：追加一条请求并标记重绘。
    pub fn request_popup(&mut self, factory: Box<dyn FnOnce() -> Box<dyn Widget>>, anchor: Rect) {
        self.popup_requests.push(PopupRequest {
            factory,
            anchor,
            modal: false,
        });
        self.redraw = true;
    }

    /// 请求打开一个锚点跟随指定 owner 控件移动的非模态浮层。
    ///
    /// `owner` 必须是树内（或更早打开浮层内）控件的稳定 id；浮层在每次布局时
    /// 重新解析 owner 的当前矩形，因此滚动、容器重排、窗口缩放后锚点会同步移动。
    /// owner 暂时隐藏、被移除或落在尚未布局的后续浮层里时，浮层保留上一次锚点，
    /// 不会跳回 `(0, 0)`。若要锚定指针坐标等一次性位置，继续使用
    /// [`EventCtx::request_popup`]。
    pub fn request_popup_following(
        &mut self,
        factory: Box<dyn FnOnce() -> Box<dyn Widget>>,
        owner: impl Into<String>,
        anchor: Rect,
    ) {
        let index = self.popup_requests.len();
        self.popup_requests.push(PopupRequest {
            factory,
            anchor,
            modal: false,
        });
        self.following_popup_requests.push(FollowingPopupRequest {
            index,
            owner: owner.into(),
        });
        self.redraw = true;
    }

    /// 请求关闭一个浮层。
    ///
    /// 为什么需要它：控件可以通过 `request_popup` **开**浮层，
    /// 但没有回手就只能等外部点击关闭——Tooltip 必须"鼠标离开就消失"。
    /// 传入不存在的 id 不会 panic（树侧返回 false）。
    pub fn request_close_popup(&mut self, id: impl Into<String>) {
        self.close_popup_requests.push(id.into());
        self.redraw = true;
    }

    /// 请求启动一个**属性动画**：分发结束后由 `UiTree` 提交到 `animate()`。
    ///
    /// 输入：`key`（用 `animation::key_of(&format!("{id}-xxx"))` 生成）与 `anim`。
    /// 副作用：只压入请求；**同 key 重复请求 = 覆盖**（与 `UiTree::animate` 一致）。
    pub fn start_animation(&mut self, key: u64, anim: crate::animation::Animate) {
        self.anim_requests.push((key, anim));
        self.redraw = true;
    }

    /// 发送一条**意图命令**：`App` 走应用层（`Host::command`），`Node` 由树路由到目标节点
    /// 并转成 `UiEvent::Action`。这是组件联动的唯一通道（互不认识对方）。
    pub fn emit_command(&mut self, cmd: crate::command::Command) {
        match cmd {
            crate::command::Command::App { name, args } => self.emit_app(name, args),
            node @ crate::command::Command::Node { .. } => self.commands.push(node),
        }
    }

    /// 请求打开一个**模态**浮层（阻塞底层事件）。
    pub fn request_modal_popup(
        &mut self,
        factory: Box<dyn FnOnce() -> Box<dyn Widget>>,
        anchor: Rect,
    ) {
        self.popup_requests.push(PopupRequest {
            factory,
            anchor,
            modal: true,
        });
        self.redraw = true;
    }

    /// 请求打开一个锚点跟随指定 owner 控件移动的模态浮层。
    ///
    /// 跟随与失败闭合语义同 [`EventCtx::request_popup_following`]；仅把请求标记为
    /// 模态，底层控件在浮层关闭前不接收事件。
    pub fn request_modal_popup_following(
        &mut self,
        factory: Box<dyn FnOnce() -> Box<dyn Widget>>,
        owner: impl Into<String>,
        anchor: Rect,
    ) {
        let index = self.popup_requests.len();
        self.popup_requests.push(PopupRequest {
            factory,
            anchor,
            modal: true,
        });
        self.following_popup_requests.push(FollowingPopupRequest {
            index,
            owner: owner.into(),
        });
        self.redraw = true;
    }

    /// 取走本次分发积累的浮层请求，并把 owner 元数据按请求下标合并。
    ///
    /// 外部手动改过 `popup_requests` 时，越界元数据会被安全忽略；缺省 owner 的
    /// 请求仍按传统静态锚点处理。
    pub(crate) fn take_popup_requests(&mut self) -> Vec<(PopupRequest, Option<String>)> {
        let requests = std::mem::take(&mut self.popup_requests);
        let metadata = std::mem::take(&mut self.following_popup_requests);
        let mut owners: Vec<Option<String>> = (0..requests.len()).map(|_| None).collect();
        for item in metadata {
            if let Some(slot) = owners.get_mut(item.index) {
                if !item.owner.is_empty() {
                    *slot = Some(item.owner);
                }
            }
        }
        requests.into_iter().zip(owners).collect()
    }

    /// 把组件返回值与本次累积的"请求重绘/重排"合并。组件不需要自己拼 `EventResult`。
    pub fn finish(&mut self, result: EventResult) -> EventResult {
        let mut out = result;
        if self.relayout {
            out = out.merge(EventResult::Relayout);
        } else if self.redraw {
            out = out.merge(EventResult::Redraw);
        }
        out
    }
}

/// 动作参数的形态。网关据此做类型校验，外部工具据此知道该传什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// 无参数（纯动作，例如"关闭"）。
    None,
    /// 文本参数。
    Text,
    /// 数值参数。
    Number,
    /// 布尔参数。
    Bool,
}

impl InputKind {
    /// 参数名（约定：每个动作最多一个入参）。
    pub fn arg_name(self) -> &'static str {
        match self {
            InputKind::None => "",
            InputKind::Text => "text",
            InputKind::Number => "value",
            InputKind::Bool => "flag",
        }
    }

    /// 校验一个 JSON 值是否匹配。
    pub fn accepts(self, value: &crate::json::Json) -> bool {
        use crate::json::Json;
        match self {
            InputKind::None => matches!(value, Json::Null),
            InputKind::Text => matches!(value, Json::Str(_)),
            InputKind::Number => matches!(value, Json::Num(_)),
            InputKind::Bool => matches!(value, Json::Bool(_)),
        }
    }

    fn json_type_name(self) -> &'static str {
        match self {
            InputKind::None => "none",
            InputKind::Text => "text",
            InputKind::Number => "number",
            InputKind::Bool => "bool",
        }
    }
}

/// 一个可被外部工具调用的动作。
#[derive(Clone, Debug, PartialEq)]
pub struct ActionSpec {
    /// 动作名。
    pub name: String,
    /// 参数形状；网关据此做类型校验，避免把字符串传进数值参数。
    pub input: InputKind,
    /// 自定义参数名；`None` 时回退到 [`InputKind::arg_name`]（text/value/flag）。
    ///
    /// 用于参数名不落俗套的动作（例如 `set_color` 的参数叫 `color` 而非 `text`）。
    pub arg_name: Option<&'static str>,
}

impl ActionSpec {
    /// 用默认参数名（由 `InputKind` 决定）构造。
    pub fn new(name: impl Into<String>, input: InputKind) -> Self {
        Self {
            name: name.into(),
            input,
            arg_name: None,
        }
    }

    /// 用自定义参数名构造（参数名固定为 `'static str`，避免运行期分配）。
    pub fn named(name: impl Into<String>, input: InputKind, arg_name: &'static str) -> Self {
        Self {
            name: name.into(),
            input,
            arg_name: Some(arg_name),
        }
    }

    /// 网关从 `args` 里取参数时用的键名。
    ///
    /// 返回：自定义名（若有），否则 `input.arg_name()`。
    pub fn arg_name(&self) -> &str {
        self.arg_name.unwrap_or_else(|| self.input.arg_name())
    }

    /// 校验外部传入的 `args` 是否满足本动作声明的参数契约。
    ///
    /// 无参数动作不限制 `args`，保持与既有调用方兼容；带参数动作要求
    /// `args` 是对象且包含 [`Self::arg_name`] 键，值的 JSON 类型由
    /// [`InputKind::accepts`] 判定。额外键允许存在，供需要多个可选参数的
    /// 复合动作使用。
    pub fn validate_args(&self, args: &crate::json::Json) -> Result<(), String> {
        if self.input == InputKind::None {
            return Ok(());
        }
        let arg_name = self.arg_name();
        let Some(value) = args.get(arg_name) else {
            return Err(format!(
                "action {:?} 缺少 {} 参数 {:?}",
                self.name,
                self.input.json_type_name(),
                arg_name
            ));
        };
        if !self.input.accepts(value) {
            return Err(format!(
                "action {:?} 的参数 {:?} 必须是 {}，实际是 {}",
                self.name,
                arg_name,
                self.input.json_type_name(),
                json_type_name(value)
            ));
        }
        Ok(())
    }

    /// 按**严格外部调用契约**校验并规范化 `args`。
    ///
    /// 与 [`Self::validate_args`] 的区别：
    /// - 无参动作只接受 `null` 或空对象，不接受任何夹带字段；
    /// - 带参动作只接受 `args` 中恰好一个键，且必须是声明的参数名；
    /// - 所有数值递归检查有限性，拒绝 `NaN` / `±Infinity`；
    /// - 返回只含声明参数的规范化对象，调用方不应再原样透传未校验的输入。
    ///
    /// 这个方法面向调试网关、无障碍 DOM 动作等“外部工具可以构造任意 JSON”的
    /// 入口。控件内部的复合动作仍可使用宽松的 [`Self::validate_args`]。
    pub fn validated_args(&self, args: &crate::json::Json) -> Result<crate::json::Json, String> {
        use crate::json::Json;

        if !args.is_finite() {
            return Err(format!("action {:?} 的参数包含非有限数值", self.name));
        }
        let empty = match args {
            Json::Null => true,
            Json::Obj(fields) => fields.is_empty(),
            _ => false,
        };
        if self.input == InputKind::None {
            return if empty {
                Ok(Json::obj())
            } else {
                Err(format!("action {:?} 不接受参数", self.name))
            };
        }
        if empty {
            return Err(format!(
                "action {:?} 缺少 {} 参数 {:?}",
                self.name,
                self.input.json_type_name(),
                self.arg_name()
            ));
        }
        let Json::Obj(fields) = args else {
            return Err(format!("action {:?} 的参数必须是 JSON 对象", self.name));
        };
        let arg_name = self.arg_name();
        if fields.len() != 1 || fields.first().map(|(key, _)| key.as_str()) != Some(arg_name) {
            return Err(format!(
                "action {:?} 只接受参数 {:?}，不能夹带其它字段",
                self.name, arg_name
            ));
        }
        self.validate_args(args)?;
        let value = args
            .get(arg_name)
            .expect("validated_args 已确认声明的参数键存在");
        Ok(Json::obj().set(arg_name, value.clone()))
    }

    /// 语义树里的紧凑表示：`{"name":"click","input":"none"}`。
    ///
    /// `arg_name` 为 `Some` 时额外输出 `"arg"` 字段（外部工具据此知道参数名）；
    /// 默认参数名的动作**不输出**该字段——保持既有 JSON 形状不变。
    pub fn to_json(&self) -> crate::json::Json {
        let obj = crate::json::Json::obj().set("name", self.name.clone()).set(
            "input",
            match self.input {
                InputKind::None => "none",
                InputKind::Text => "text",
                InputKind::Number => "number",
                InputKind::Bool => "bool",
            },
        );
        match self.arg_name {
            Some(name) => obj.set("arg", name),
            None => obj,
        }
    }
}

fn json_type_name(value: &crate::json::Json) -> &'static str {
    use crate::json::Json;
    match value {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Num(_) => "number",
        Json::Str(_) => "字符串",
        Json::Arr(_) => "数组",
        Json::Obj(_) => "对象",
    }
}

/// 文本编辑控件的选区（UTF-8 字节偏移）。
///
/// `anchor` 是选区起点，`focus` 是活动端；两者相等表示只有光标、没有选区。
/// 偏移始终相对同一节点 [`Semantics::value`] 的 UTF-8 字节序列，**不是**
/// UTF-16 或字符索引。无障碍出口会把它转换成平台要求的 TextRun 字符索引；
/// 组件必须保证偏移落在 `value` 的合法字素边界上，越界值由出口 fail-safe
/// 收敛到文本末尾。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelectionSemantics {
    /// 选区锚点（UTF-8 字节偏移）。
    pub anchor: usize,
    /// 选区活动端/光标（UTF-8 字节偏移）。
    pub focus: usize,
}

/// 语义描述：给外部工具与**无障碍桥**读的节点信息。
///
/// `#[non_exhaustive]`：语义字段只会增加（a11y 需求会陆续补），
/// 不允许下游用结构体字面量构造，否则每加一个字段都是破坏性变更。
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct Semantics {
    /// 给人和外部工具看的文字标签。
    ///
    /// **契约：label 是静态元数据**（字段名、按钮名、菜单项名），不得拼接
    /// 用户输入或密码；敏感载荷应放在 [`Self::value`] / [`Self::description`]，
    /// 这两个字段会在 `sensitive` 节点上自动脱敏。若业务确实需要动态内容，
    /// 必须由业务层先脱敏再写入 label。
    pub label: String,
    /// 当前值的字符串形式（外部工具直接消费，不做类型推断）。
    pub value: String,
    /// **补充说明**（无障碍的 accessible description）：比 label 更长的解释。
    ///
    /// 为什么与 `prop("description", …)` 不同：它是**一等字段**，
    /// 因为屏幕阅读器的"名称/描述"是两个独立槽位，不是自定义属性。
    pub description: String,
    /// 角色（query 用；由框架在遍历时从 Widget::role() 自动注入）。
    pub role: Role,
    /// 该节点支持的动作名，例如 ["click", "set_text"]。
    pub actions: Vec<ActionSpec>,
    /// 额外键值（终端会填 cols/rows/scroll_offset）。
    pub props: Vec<(String, String)>,
    /// 结构化状态：外部工具直接消费（文本、光标、禁用…）。
    /// 是否被禁用（不参与 Tab 遍历，也不接收事件）。
    pub disabled: bool,
    /// 是否对外部开放（网关据此过滤，false 的节点外部不可见也不可操作）。
    pub exposed_to_ai: bool,
    /// 是否敏感（网关返回 JSON 时把 value / description / state / props 打码）。
    ///
    /// label 不参与打码，因为它被定义为稳定字段名；这也保证读屏器仍能播报
    /// “密码”“令牌”等字段语义。动态用户数据不得写入 label（见其文档）。
    pub sensitive: bool,
    /// 是否持有键盘焦点。**框架拥有**：由 `UiTree::focus_path` 注入，
    /// 组件不得自行设置（组件自己的 focused 字段只用于渲染/按键门控）。
    pub focused: bool,
    /// 结构化状态：外部工具直接消费。
    pub state: crate::json::Json,
    // ---------------------------------------------------------------- 无障碍字段
    /// 展开状态（`Some(false)` 才有意义；折叠/展开控件必须报）。
    pub expanded: Option<bool>,
    /// 本节点触发的弹出层类型（ARIA `aria-haspopup` 等价物）。
    ///
    /// `None` = 没有弹出层；`Some(Menu)` / `Some(Grid)` 等让读屏器知道
    /// 默认激活会打开什么，而不是只听到一个普通按钮。
    pub has_popup: Option<PopupKind>,
    /// 被本节点控制的节点 id（ARIA `aria-controls` 等价物）。
    ///
    /// 引用目标必须与节点处在同一棵**已暴露**语义树里；平台出口会过滤
    /// 悬空引用，但组件仍应只在目标真实存在时添加。
    pub controls: Vec<String>,
    /// **活动后代**的节点 id（ARIA `aria-activedescendant` 等价物）。
    ///
    /// `None` = 没有"活动后代"概念。设置后必须指向同一棵树里真实存在的节点。
    pub active_descendant: Option<String>,
    /// 勾选状态（三态控件用 `Some(false)` + `props["mixed"]="true"`）。
    pub checked: Option<bool>,
    /// 选中状态（列表/表格行/标签页）。
    pub selected: Option<bool>,
    /// 层级（标题、树节点；1 = 第一级）。
    pub level: Option<u32>,
    /// 值范围 `(min, max)`：滑杆/数值输入必须报，否则屏幕阅读器说不出"3 / 100"。
    pub value_range: Option<(f64, f64)>,
    /// 值步进（滑杆/数值输入的 ↑↓ 粒度）。
    pub value_step: Option<f64>,
    /// 主轴方向（分隔条等有方向语义的控件；对应 `aria-orientation`）。
    pub orientation: Option<Axis>,
    /// 该节点的名称由哪些节点的文本决定（accessible name from other elements）。
    pub labelled_by: Vec<String>,
    /// 该节点的描述由哪些节点决定。
    pub described_by: Vec<String>,
    /// 实时区域：内容变化时是否要主动播报（错误提示/进度/日志）。
    pub live: LiveRegion,
    /// 模态状态（对应 ARIA `aria-modal`）。
    ///
    /// 只对 `dialog` / `alertdialog` 角色有意义。`None` = 不声明；
    /// `Some(true)` = 该对话框打开时阻塞其后的交互。
    pub modal: Option<bool>,
    /// 是否必填（ARIA `aria-required` 等价物）。
    ///
    /// `None` = 控件没有这个概念；`Some(false)` = 明确非必填；
    /// `Some(true)` = 用户必须提供值。它描述的是**语义**，不负责校验。
    pub required: Option<bool>,
    /// 当前输入是否无效（ARIA `aria-invalid` 等价物）。
    ///
    /// `None` = 控件没有这个概念；`Some(false)` = 明确有效；
    /// `Some(true)` = 当前值未通过校验。错误文案仍由 `.description(..)`
    /// 或组件自己的 `.error(..)` 表达。
    pub invalid: Option<bool>,
    /// 文本编辑控件的选区/光标（UTF-8 字节偏移，相对 [`Self::value`]）。
    ///
    /// 只在文本类控件上设置；`sensitive` 节点由无障碍出口整体忽略该字段
    /// （密码的字节偏移会泄露原文结构）。非文本控件保持 `None`。
    pub text_selection: Option<TextSelectionSemantics>,
}

impl std::fmt::Debug for Semantics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const REDACTED: &str = "<redacted>";
        let value: &dyn std::fmt::Debug = if self.sensitive {
            &REDACTED
        } else {
            &self.value
        };
        let description: &dyn std::fmt::Debug = if self.sensitive {
            &REDACTED
        } else {
            &self.description
        };
        let props: &dyn std::fmt::Debug = if self.sensitive {
            &REDACTED
        } else {
            &self.props
        };
        let state: &dyn std::fmt::Debug = if self.sensitive {
            &REDACTED
        } else {
            &self.state
        };
        let text_selection: &dyn std::fmt::Debug = if self.sensitive {
            &REDACTED
        } else {
            &self.text_selection
        };

        f.debug_struct("Semantics")
            .field("label", &self.label)
            .field("value", value)
            .field("description", description)
            .field("role", &self.role)
            .field("actions", &self.actions)
            .field("props", props)
            .field("disabled", &self.disabled)
            .field("exposed_to_ai", &self.exposed_to_ai)
            .field("sensitive", &self.sensitive)
            .field("focused", &self.focused)
            .field("state", state)
            .field("expanded", &self.expanded)
            .field("has_popup", &self.has_popup)
            .field("controls", &self.controls)
            .field("active_descendant", &self.active_descendant)
            .field("checked", &self.checked)
            .field("selected", &self.selected)
            .field("level", &self.level)
            .field("value_range", &self.value_range)
            .field("value_step", &self.value_step)
            .field("orientation", &self.orientation)
            .field("labelled_by", &self.labelled_by)
            .field("described_by", &self.described_by)
            .field("live", &self.live)
            .field("modal", &self.modal)
            .field("required", &self.required)
            .field("invalid", &self.invalid)
            .field("text_selection", text_selection)
            .finish()
    }
}

/// 无障碍"实时区域"级别（对应 ARIA `aria-live`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveRegion {
    /// 不主动播报（默认）。
    #[default]
    Off,
    /// 空闲时播报（进度、状态栏）。
    Polite,
    /// 立即播报（错误、告警）。
    Assertive,
}

impl LiveRegion {
    /// 稳定的字符串形式（进 JSON / 属性表用）。
    pub fn as_str(self) -> &'static str {
        match self {
            LiveRegion::Off => "off",
            LiveRegion::Polite => "polite",
            LiveRegion::Assertive => "assertive",
        }
    }
}

/// 弹出层类型（ARIA `aria-haspopup` 的取值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PopupKind {
    /// 菜单。
    Menu,
    /// 列表框。
    Listbox,
    /// 树。
    Tree,
    /// 网格（日历等）。
    Grid,
    /// 对话框。
    Dialog,
}

impl PopupKind {
    /// 稳定的 WAI-ARIA 属性值。
    pub const fn as_str(self) -> &'static str {
        match self {
            PopupKind::Menu => "menu",
            PopupKind::Listbox => "listbox",
            PopupKind::Tree => "tree",
            PopupKind::Grid => "grid",
            PopupKind::Dialog => "dialog",
        }
    }
}

impl Default for Semantics {
    fn default() -> Self {
        Self {
            label: String::new(),
            value: String::new(),
            description: String::new(),
            role: Role(""),
            actions: Vec::new(),
            props: Vec::new(),
            disabled: false,
            // 默认封禁：组件必须显式 .exposed(true) 才对外部可见
            exposed_to_ai: false,
            sensitive: false,
            focused: false,
            state: crate::json::Json::Null,
            expanded: None,
            has_popup: None,
            controls: Vec::new(),
            active_descendant: None,
            checked: None,
            selected: None,
            level: None,
            value_range: None,
            value_step: None,
            orientation: None,
            labelled_by: Vec::new(),
            described_by: Vec::new(),
            live: LiveRegion::Off,
            modal: None,
            required: None,
            invalid: None,
            text_selection: None,
        }
    }
}

impl Semantics {
    /// 设置标签。
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// 设置当前值。
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }

    /// 设置**补充说明**（无障碍 accessible description）。
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// 报展开状态（折叠面板 / 下拉框 / 树节点）。
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    /// 声明本控件会触发哪类弹出层（ARIA `aria-haspopup`）。
    pub fn has_popup(mut self, kind: PopupKind) -> Self {
        self.has_popup = Some(kind);
        self
    }

    /// 声明本控件控制的一个节点 id（ARIA `aria-controls`）。
    ///
    /// 目标必须在同一棵已暴露语义树里；平台出口会丢弃悬空引用。
    pub fn controls(mut self, id: impl Into<String>) -> Self {
        self.controls.push(id.into());
        self
    }

    /// 报焦点状态（顶层字段）。
    ///
    /// 为什么需要构建器：`focused` 一直是 `pub` 字段，但**没有链式设置入口**，
    /// 于是组件只能写成 `.prop("focused", ...)` —— 同一件事两个来源，
    /// 读屏器读顶层字段时拿到 `false`，props 里却是 `"true"`。
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// 报**活动后代**（ARIA `aria-activedescendant` 等价物）。
    ///
    /// 什么时候用：焦点留在容器上（例如虚拟化表格），键盘移动的是"当前项"，
    /// 而读屏器应当跟着念那个项。传入的 id 必须**在同一棵树里真实存在** ——
    /// 悬空的 id 会让平台层崩。
    pub fn active_descendant(mut self, id: impl Into<String>) -> Self {
        self.active_descendant = Some(id.into());
        self
    }

    /// 声明模态对话框状态（ARIA `aria-modal`）。
    pub fn modal(mut self, modal: bool) -> Self {
        self.modal = Some(modal);
        self
    }

    /// 报必填状态（ARIA `aria-required`）。
    pub fn required(mut self, required: bool) -> Self {
        self.required = Some(required);
        self
    }

    /// 报无效状态（ARIA `aria-invalid`）。
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = Some(invalid);
        self
    }

    /// 报文本选区/光标（UTF-8 字节偏移，相对 [`Self::value`]）。
    ///
    /// 只用于文本编辑控件。无障碍出口会为设置了本字段的非敏感节点生成
    /// 一个 `Role::TextRun` 子节点，并把字节偏移转换成该子节点的字符索引；
    /// 敏感节点忽略本字段，不做 TextRun 导出。
    pub fn text_selection(mut self, anchor: usize, focus: usize) -> Self {
        self.text_selection = Some(TextSelectionSemantics { anchor, focus });
        self
    }

    /// 报勾选状态（复选框 / 开关）。
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    /// 报选中状态（列表项 / 表格行 / 标签页）。
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    /// 报层级（标题 / 树节点；`1` = 第一级）。
    pub fn level(mut self, level: u32) -> Self {
        self.level = Some(level);
        self
    }

    /// 报值范围与步进（滑杆 / 数值输入）。
    pub fn value_range(mut self, min: f64, max: f64) -> Self {
        if min.is_finite() && max.is_finite() && min <= max {
            self.value_range = Some((min, max));
        }
        self
    }

    /// 报值步进。
    pub fn value_step(mut self, step: f64) -> Self {
        if step.is_finite() && step > 0.0 {
            self.value_step = Some(step);
        }
        self
    }

    /// 报主轴方向（分隔条等有方向语义的控件）。
    pub fn orientation(mut self, axis: Axis) -> Self {
        self.orientation = Some(axis);
        self
    }

    /// 名称来自哪些节点（例如 `<label for>` 的等价物）。
    pub fn labelled_by(mut self, id: impl Into<String>) -> Self {
        self.labelled_by.push(id.into());
        self
    }

    /// 描述来自哪些节点。
    pub fn described_by(mut self, id: impl Into<String>) -> Self {
        self.described_by.push(id.into());
        self
    }

    /// 标注实时区域（内容变化时是否主动播报）。
    pub fn live(mut self, live: LiveRegion) -> Self {
        self.live = live;
        self
    }

    /// 标记为禁用；网关据此拒绝在其上执行动作。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 是否向外部暴露这个节点（网关据此过滤）。
    pub fn exposed(mut self, exposed: bool) -> Self {
        self.exposed_to_ai = exposed;
        self
    }

    /// 标记敏感：网关返回 JSON 时会把 value 打码。
    pub fn sensitive(mut self, sensitive: bool) -> Self {
        self.sensitive = sensitive;
        self
    }

    /// 写一个结构化状态字段（保留类型：数字还是数字、布尔还是布尔）。
    pub fn state(mut self, key: impl Into<String>, value: impl Into<crate::json::Json>) -> Self {
        let key = key.into();
        self.state = self.state.clone().set(&key, value.into());
        self
    }

    /// 声明一个动作（无参数）。
    pub fn action(mut self, name: impl Into<String>) -> Self {
        self.actions.push(ActionSpec::new(name, InputKind::None));
        self
    }

    /// 声明一个带参数类型的动作（参数名由 `input` 决定：text / value / flag）。
    pub fn action_spec(mut self, name: impl Into<String>, input: InputKind) -> Self {
        self.actions.push(ActionSpec::new(name, input));
        self
    }

    /// 声明一个**参数名自定义**的带参动作。
    ///
    /// 输入：动作名、参数类型、参数键名（`'static`，不分配）。
    /// 返回：自身。
    /// 用在哪：参数名不落俗套时（如 `set_color` 用 `color` 而不是 `text`）。
    /// 影响：网关按这个键从 `args` 取值，`to_json` 会额外输出 `"arg"` 字段。
    pub fn action_spec_named(
        mut self,
        name: impl Into<String>,
        input: InputKind,
        arg_name: &'static str,
    ) -> Self {
        self.actions.push(ActionSpec::named(name, input, arg_name));
        self
    }

    /// 追加一项自定义属性。为什么用扁平键值而不是结构体：组件自定义的属性无法事先枚举。
    pub fn prop(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.props.push((key.into(), value.into()));
        self
    }
}

/// 组件。
///
/// 生命周期：`measure` → `arrange` → `render`；事件随时来。
/// 只实现这一个 trait，就能被框架当普通节点对待。
///
/// 布局是**框架驱动**的：容器在 `measure`/`arrange` 里通过
/// [`crate::layout::LayoutCache`] 访问子节点，缓存、去重、脏标记都由框架负责。
pub trait Widget {
    /// 树内唯一 id，例如 `"panel.list"`。
    ///
    /// 返回：稳定字符串引用（框架会大量比较它，别每次返回新分配的 `String`）。
    /// 约束：**同一棵树内必须唯一**——重复 id 会让 `add_node` 拒绝插入，
    /// 也会让 `find` / `dispatch_to` / 语义查询指向错误的节点。
    /// 一旦挂载就不应改变（`step` 会按 id 缓存矩形与 revision）。
    fn id(&self) -> &str;

    /// 语义角色：给外部工具与 `query` 用的分类标签。
    ///
    /// 返回：`Role`（不是枚举，业务可自定义常量）。默认 `PANEL`。
    /// 副作用：无。`role` 会参与语义面哈希，改动它会让 revision +1。
    fn role(&self) -> Role {
        Role::PANEL
    }

    /// 自己在父容器里的伸缩参数（宽/高的 `Dimension`）。
    ///
    /// 返回：`FlexItem`；默认 `Auto`（由内容决定）。
    /// 副作用：无。容器在 `measure`/`arrange` 里读取它决定分配，**不写回**组件。
    fn flex(&self) -> FlexItem {
        FlexItem::default()
    }

    /// 首基线相对自身矩形顶边的偏移（物理像素）。
    ///
    /// 返回：`Some(offset)` 表示文本等有明确首基线的控件；`None` 表示没有
    /// 可报告基线，Flex 的 [`Align::Baseline`] 会退化为按底边（含下外边距）
    /// 对齐。`height` 是父容器准备分配给本控件的交叉轴尺寸，供内部会垂直居中
    /// 行盒的控件换算最终基线。默认 `None` 保持所有现有控件的逐像素行为。
    fn baseline_offset(&self, _metrics: &dyn TextMetrics, _height: f32) -> Option<f32> {
        None
    }

    /// 控件可见性（默认 [`Visibility::Visible`]）。
    ///
    /// `Hidden` 保留布局占位、挂载生命周期与可迁移状态，但框架会把它从绘制
    /// 顺序、命中测试、定向/广播事件、焦点顺序、拖放目标、指针捕获、调试查询
    /// 和语义树中排除；其子节点也随祖先一起隐藏。翻转可见性后应返回
    /// `EventResult::Relayout` 或显式标脏，以便重建索引并清掉旧画面。
    /// 默认返回 `Visible`，现有控件行为不变。
    fn visibility(&self) -> Visibility {
        Visibility::Visible
    }

    /// 是否可以获得键盘焦点（Tab 遍历、Modal 自动聚焦都用它）。
    ///
    /// 返回：`true` 表示愿意接收焦点。默认 `false`。
    /// 约束：返回 true **不等于**当前持有焦点——焦点由 `UiTree::focus_path` 决定，
    /// 组件应通过 `UiEvent::Focus(bool)` 得知自己拿到/失去焦点。
    /// 禁用控件应返回 `false`；`UiTree` 仍会按 `is_disabled()` 做树级兜底门控。
    fn focusable(&self) -> bool {
        false
    }

    /// 当前 IME 候选窗锚点（主窗口客户区像素坐标）。
    ///
    /// 默认 `None`。可编辑控件在持有焦点时应返回插入符附近的位置；平台后端
    /// 会在没有显式 `Compose` 请求时用它持续校准候选窗。微软拼音等 TSF
    /// 输入法可能只发送最终 `WM_CHAR`、不产生 `WM_IME_COMPOSITION`，没有这条
    /// 回退时候选窗会落在屏幕角落。
    fn ime_anchor(&self) -> Option<Pos> {
        None
    }

    /// 当前 IME 插入符的完整布局矩形（主窗口客户区像素坐标）。
    ///
    /// 与 [`Widget::ime_anchor`] 的退化点不同，候选窗/平台文本存储需要的高度
    /// 信息必须来自真实布局。默认 `None` 表示控件不提供矩形；调用方不得用
    /// `(0, 0)` 或点坐标伪造它。滚动、换行或缩放改变几何后应返回最新矩形。
    fn ime_caret_rect(&self) -> Option<Rect> {
        None
    }

    /// 返回当前控件可供平台 IME 读取的有界 surrounding-text 只读快照。
    ///
    /// 默认 `None` 表示控件不是可编辑文本存储，或无法在安全边界内提供上下文；
    /// 平台适配器不得伪造文本。可编辑文本控件应在不泄露密码、禁用态、矩形
    /// 选区或活动组合态明文的前提下返回快照，并把窗口裁到包含完整选区与
    /// 插入符附近的有界上下文。快照偏移始终是完整正文的 UTF-8 字节坐标。
    fn ime_text_store_snapshot(
        &self,
        _capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        None
    }

    /// 语义版本：组件自己维护的单调计数器，状态变化时 +1。
    ///
    /// 返回：当前版本；`0` 表示组件不自己维护。
    /// 副作用：无。框架的 `effective_revision = 本值 + 框架计数器`，
    /// 因此返回 0 只是"框架计数器独立生效"，**不是**关闭版本锁。
    fn revision(&self) -> u64 {
        0
    }

    /// 挂载：申请资源（订阅 Signal、启动后台任务）。
    ///
    /// 输入：`ctx.id`（本节点 id）、`ctx.invalidation`（共享失效队列）。
    /// 时机：树构建时与 `add_node` / `insert_node` 插入后立即调用，**先于首次布局**。
    /// 副作用：允许任意（这是唯一可以"申请资源"的地方）。
    /// 失败：无返回值；资源申请失败请自己 `eprintln!` 并降级，不要 panic。
    fn on_mount(&mut self, _ctx: &mut MountCtx) {}

    /// 卸载：释放资源（取消订阅、关闭 PTY）。
    ///
    /// 时机：`remove_node` 时对整棵被摘掉的子树**自底向上**调用，随后节点被 drop。
    /// 副作用：允许任意，但**不得**再访问树（此时树已不包含该节点）。
    /// 注意：关闭浮层（`is_open=false`）**不会**触发卸载——只是不画不命中。
    fn on_unmount(&mut self) {}

    /// 保存可跨整树重建迁移的内部状态。
    ///
    /// 返回：`Some` 时由 [`crate::UiTree::save_widget_states`] 以节点 id 为键收集；
    /// `None` 表示该控件没有需要保留的状态（默认）。
    ///
    /// 约束：返回值的具体类型由控件自己定义并保持私有；恢复时若类型不匹配，
    /// 框架会安全忽略。不要在这里保存焦点——焦点由 `UiTree` 统一管理。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        None
    }

    /// 保存/迁移状态时遍历子控件（默认走 [`Widget::children`]）。
    ///
    /// 容器若还持有不进入当前活动树、但属于同一逻辑控件的子节点
    /// （例如 `DockLayout` 的隐藏面板），应覆盖本方法把它们一并暴露出来。
    #[doc(hidden)]
    fn for_each_state_child(&self, f: &mut dyn FnMut(&dyn Widget)) {
        for child in self.children() {
            f(child.as_ref());
        }
    }

    /// 恢复状态时可变遍历子控件（默认走 [`Widget::children_mut_for_traversal`]）。
    #[doc(hidden)]
    fn for_each_state_child_mut(&mut self, f: &mut dyn FnMut(&mut dyn Widget)) {
        if let Some(children) = self.children_mut_for_traversal() {
            for child in children {
                f(child.as_mut());
            }
        }
    }

    /// 恢复由 [`Widget::save_state`] 产生的内部状态。
    ///
    /// 默认实现忽略状态，因此不实现状态迁移的控件保持原行为。实现方应自行
    /// 校验 `Any` 的具体类型；缺失或类型不匹配时必须安全忽略，不能 panic。
    fn restore_state(&mut self, _state: Box<dyn std::any::Any>) {}

    /// 框架收回了本控件的指针捕获（关闭浮层、节点卸载、捕获失效等）。
    ///
    /// 为什么需要单独钩子：拖拽控件通常会在内部保存 `dragging` 状态；
    /// 如果捕获被框架静默清掉，它下次移动时仍以为自己持有指针，界面会卡在
    /// "永远按着"的状态。该回调发生在控件仍存活、但捕获已不再有效时。
    ///
    /// 默认空实现：不关心指针捕获的控件无需改动。
    fn pointer_capture_lost(&mut self) {}

    /// 框架关闭任意 Popup 后的通知（默认空实现）。
    ///
    /// 收到通知时树已经移除该浮层，控件只应同步自身状态，不得假设还能访问浮层。
    #[doc(hidden)]
    fn on_popup_closed(&mut self, _popup_id: &str) {}

    /// 声明本控件是拖放目标。
    ///
    /// 返回 `Some(target)` 时，控件间拖拽经过本控件会依次收到
    /// [`UiEvent::DragEnter`] / [`UiEvent::DragOver`] / [`UiEvent::DragLeave`]，
    /// 指针在控件上松开时收到 [`UiEvent::Drop`]。返回 `None`（默认）表示
    /// 不参与拖放命中，事件继续向祖先冒泡。
    ///
    /// `accepts` 只做载荷类型协商；业务校验应在 `Drop` 里做并返回 `Ignored`
    /// 拒绝放置。目标被禁用或关闭时树不会派发拖放事件。
    fn drop_target(&self) -> Option<crate::event::DropTarget> {
        None
    }

    /// 在卸载前申报"我占用了哪些纹理"。
    ///
    /// 为什么单独一个钩子而不是在 `on_unmount` 里直接释放：
    /// 卸载时**手里没有 `RenderCtx`**（资源在后端手里），
    /// 所以只能先记下来，等下一帧渲染时由树统一转交后端。
    fn release_textures(&mut self, _out: &mut Vec<crate::image::TextureId>) {}

    /// 是否处于已打开状态。关闭的浮层不参与绘制、命中与索引。
    ///
    /// 返回：`true` 默认（普通节点永远"打开"）；浮层组件按自身状态返回。
    /// 副作用：无（框架把它当纯查询）。
    /// 重要：翻转它必须返回 `EventResult::Relayout`，否则索引不会重建，
    /// 关闭的节点会残留在 `paint_order` 里（既占绘制又可能被误命中）。
    fn is_open(&self) -> bool {
        true
    }

    /// 是否自己消费 Tab 键（而不是让框架切换焦点）。
    ///
    /// 返回：`true` = Tab 会派发给本组件（终端用它做补全）；默认 `false`。
    /// 副作用：无。框架在 `UiTree::dispatch` 里先问焦点节点，`true` 才放行。
    /// 注意：只有**当前焦点**组件会被询问，非焦点组件的返回值无意义。
    fn wants_tab(&self) -> bool {
        false
    }

    /// **虚拟子节点**（默认空）：虚拟化容器合成的行/项。
    ///
    /// 为什么需要这个钩子：表格、树视图、虚拟列表**只渲染可见的几十行**，
    /// 那些行不是真实 widget（没有 `Box<dyn Widget>`），于是它们天然不在
    /// `children()` 里 —— 无障碍树里也就没有它们。读屏器用户进入表格后
    /// **念不到任何单元格**，键盘也走不进去。这是真实可及性缺陷，不是细节。
    ///
    /// 约定：
    /// - 返回的节点必须**已经布局好矩形**（与绘制/命中一致），并把 `exposed(true)` 打开；
    /// - 只返回**当前可见**的行/项（与 `visible_range` 同源），不要整表展开 ——
    ///   10 万行全导出会把每次推送变成 O(n)；
    /// - 这些节点只进**无障碍树**（`snapshot()`），不进 RPC 的 `get_tree`
    ///   （后者按真实 widget 遍历，合成节点的 id 不存在于注入/命中体系）。
    fn a11y_virtual_children(&self) -> Vec<crate::tree::NodeInfo> {
        Vec::new()
    }

    /// 把本控件合成的**虚拟无障碍子节点** id 映射回真实控件 id（默认 `None`）。
    ///
    /// 为什么需要：`a11y_virtual_children` 产生的行/项/单元格不是真实
    /// `Box<dyn Widget>`，不在 `children()` 里，因此 `find_path` / `dispatch_to`
    /// 都找不到它们。读屏器对这些节点发出 Click / Focus 时，框架必须先问
    /// 合成它们的容器"这是你的哪个真实控件"，再把动作交给该控件处理。
    ///
    /// 实现约定：
    /// - 只认自己 `id()` 前缀下的虚拟 id（例如 `list#item3`）；
    /// - 返回的 id 必须是**当前树里真实存在**的控件（通常是 `self.id()`）；
    /// - 不要在这里做状态变更（会被高频调用，只做解析）。
    fn a11y_virtual_parent(&self, _target: &str) -> Option<String> {
        None
    }

    /// 把发往虚拟子节点的通用事件翻译成父控件能处理的 [`UiEvent`]。
    ///
    /// 默认 `None` = 该虚拟节点不接受动作。典型实现是把 AccessKit 的
    /// `UiEvent::Action { name: "click" }` 翻译成父控件自己的
    /// `Action { name: "select_row", args: { index } }`，避免平台后端认识
    /// 每种控件的内部 id 结构。
    ///
    /// 只有 [`Widget::a11y_virtual_parent`] 返回 `Some` 的 id 才会走到这里。
    fn a11y_virtual_event(&self, _target: &str, _event: &UiEvent) -> Option<UiEvent> {
        None
    }

    /// 布局缓存键（可选）。返回 `Some` 时框架直接用它，避免对 `id()` 做字符串哈希。
    ///
    /// 返回：`Some(key)` = 调用方保证在同一 widget 生命周期内稳定且全局唯一；
    /// `None` = 框架退回 `id()` 的 FNV-1a 哈希。
    /// 用途：容器（`Flex`/`Stack`）在构造时算一次，`measure`/`arrange` 就不再碰字符串。
    /// 注意：不要用会随布局变化的值（尺寸、约束）做键，否则缓存会失效或串味。
    fn cache_key(&self) -> Option<u64> {
        None
    }

    /// 是否订阅 `UiEvent::Tick`（每帧心跳）。
    ///
    /// 返回：`true` = 广播 `Tick` 时调用本组件的 `event`；默认 `false`。
    /// 副作用：无。框架据此把 `Tick` 广播从"遍历全树"降为"只发给订阅者"。
    /// 用途：需要周期性拉取外设数据的组件（终端读 PTY、动画）。
    /// 注意：不订阅就永远收不到 `Tick`——需要心跳的组件必须覆写它。
    fn wants_tick(&self) -> bool {
        false
    }

    /// 是否处于"模态"状态（模态时焦点与点击都被限制在该子树内）。
    ///
    /// 返回：`true` = 此时它是模态层；默认 `false`。
    /// 它描述的是**交互语义**（是否阻塞底层），与绘制层级无关——
    /// 想表达"画在上层但不阻塞"的浮层，`is_open` 为真、`is_modal` 为假即可。
    fn is_modal(&self) -> bool {
        false
    }

    /// 是否被禁用。
    ///
    /// 返回：`true` 表示控件不可交互。
    ///
    /// 框架契约（P6.5）：
    /// - 禁用节点及其整棵子树不进入 Tab 顺序，不能获得焦点，已有焦点会在结构
    ///   校正时收到 `Focus(false)`；
    /// - 禁用节点上的指针捕获无效，变为禁用时捕获会被撤销并回调
    ///   [`Widget::pointer_capture_lost`]；
    /// - `UiTree` 在派发层统一拦截交互事件（按下/抬起/滚轮/滚动/文件拖放/
    ///   键盘/文本/动作）：命中禁用子树时事件被吞掉，不会穿透到同层控件；
    ///   滚轮与精确滚动例外，会截断到禁用节点之前的已启用祖先（外层
    ///   `ScrollView` 仍可滚动）；
    /// - Hover 类事件（`MouseMove`/`MouseEnter`/`MouseLeave`）不在门控内，
    ///   以便 Tooltip 说明禁用原因；控件可在 `event` 中忽略 hover 视效。
    ///
    /// 副作用：无。直接调用 `widget.event(...)` 的单元测试不经过树级门控，
    /// 组件仍应自行检查 `disabled` 并保持不变式。
    /// 与 `semantics().disabled` 不一致会导致外部工具看到的状态与行为不符。
    fn is_disabled(&self) -> bool {
        false
    }

    /// 子控件的裁剪矩形（`Some` 时每个子控件的绘制被限制在**它自己的格子**里）。
    ///
    /// 输入：该子控件的格子矩形（`arrange` 给它的那个）。
    /// 输出：`None` = 不裁剪（默认，现有控件零影响）。
    /// 用途：`Grid` 用它把"固定列宽"变成硬约束——内容太大就裁掉，而不是撑破布局。
    ///
    /// 为什么不能用 `clip()` 代替：`clip()` 裁的是**节点自己及其整棵子树**（滚动容器的视口），
    /// 而这里要的是**逐个子控件**各裁各的格子，两者作用域不同。
    fn children_clip(&self, _cell_rect: Rect) -> Option<Rect> {
        None
    }

    /// 本节点及其子树的裁剪矩形（与 `rect()` 同一坐标系）。
    ///
    /// 返回：`Some(rect)` 表示裁剪到该矩形（滚动容器声明视口）；`None` 不裁剪。
    /// 副作用：无。框架在渲染时自动 `push_clip` / `pop_clip`，组件无需手写。
    /// 注意：命中测试用 `rect ∩ clip` —— 看不见的区域点不到。
    fn clip(&self) -> Option<Rect> {
        None
    }

    /// 向下转型：容器需要就地修改子节点（虚拟化行复用）时用。
    ///
    /// 返回：`Some(self as &mut dyn Any)` 才能被 `downcast_mut`；默认 `None`（不支持）。
    /// 副作用：返回的是可变借用，调用方拿到的期间不能再借用树。
    /// 失败：`None` 表示该组件不支持向下转型，调用方应回退到"重建节点"。
    ///
    /// **逃逸警告**：通过返回的 `Any` 修改内部字段不会触发 `UiTree` 的缓存失效、
    /// 索引重建或布局请求。仅视觉/语义状态变更优先经
    /// [`crate::UiTree::with_node_state_mut`] / [`crate::UiTree::with_popup_state_mut`]；
    /// 几何或结构变更使用 [`crate::UiTree::with_node_mut`] /
    /// [`crate::UiTree::with_popup_mut`]；增删或替换子节点、修改自身或后代 id
    /// 必须走 `UiTree` 的结构接口（`add_node` / `insert_node` / `remove_node` /
    /// `replace_root` 或重新打开浮层），否则会绕过挂载/卸载生命周期与 generation，
    /// 并可由 [`crate::UiTree::debug_verify_invariants`] 检出索引不一致。
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }

    /// 鼠标悬停时的光标形状（静态声明）。
    ///
    /// 返回：`Cursor`，由应用层映射到平台（框架不认识 `IDC_*`）。
    /// 副作用：无；但框会在**每次 MouseMove** 都问一次（实现要够快）。
    fn cursor(&self) -> Cursor {
        Cursor::Default
    }

    /// 按指针位置计算光标形状（需要几何判断的组件覆写它）。
    ///
    /// 输入：`pos` 为屏幕坐标（同一坐标系下的指针位置）。
    /// 返回：该位置对应的光标；默认退回 `cursor()`。
    /// 副作用：无。仅当节点被命中时调用。
    fn cursor_at(&self, _pos: Pos) -> Cursor {
        self.cursor()
    }

    /// 子节点（容器才有）。
    ///
    /// 返回：只读切片；默认空切片（叶子组件）。
    /// 副作用：无。框架用它建索引、算焦点顺序、递归查询语义。
    /// 约束：返回的顺序就是**树序**（影响绘制先后与 Tab 顺序）。
    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    /// 可变子节点。返回 `None` 表示叶子组件。
    ///
    /// 返回：`Some(&mut Vec<..>)` 才能被 `add_node` / `insert_node` / `remove_node`
    /// 修改；默认 `None`（叶子）。
    /// 副作用：调用方拿到可变借用期间不能再借用树。
    ///
    /// **结构性逃逸警告**：直接增删、重排或替换这个 Vec **不会**触发布局缓存失效、
    /// 索引重建、挂载/卸载回调或 generation 分配，也不能通过 [`crate::UiTree::with_node_mut`]
    /// 的回调进行。结构性修改必须走 `UiTree` 的 `add_node` / `insert_node` /
    /// `remove_node` / `replace_root`（浮层内部则关闭后用新控件重新打开）。
    /// 公开的原始可变接口只应为测试/诊断或由框架自身布局实现使用；调试构建可用
    /// [`crate::UiTree::debug_verify_invariants`] 检查重复 id、索引与绘制序是否脱节。
    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        None
    }

    /// **仅供框架内部沿路径下钻**（渲染、事件分发、挂载/查找）。
    ///
    /// 为什么需要单独一个方法：这些遍历需要 `&mut dyn Widget` 才能走到子节点，
    /// 但**不会增删子节点**。而 `children_mut()` 的契约是"外部要改这个 Vec 了"，
    /// 有些实现会顺带把索引/布局缓存标脏（`Grid` 就是）。
    /// 若遍历也走 `children_mut()`，**每帧渲染都会把 Grid 的落位缓存标脏**，
    /// 下一次布局白跑一遍 `auto_cells()`（100×100 网格 = 1 万个找空格 + 建位图）。
    ///
    /// 返回：与 `children_mut()` 相同的借用；默认实现直接转调它，
    /// 因此自定义控件行为不变。带"标脏"副作用的实现应覆盖本方法，只返回子节点。
    /// 副作用：**不得**有任何副作用（框架依赖这一点）。
    ///
    /// **结构不可变契约**：调用方（框架遍历）只读不写，**不得**增删、重排或替换
    /// 返回的 Vec。需要结构变更请走 `UiTree` 的增删接口；违反该契约会绕过挂载/
    /// 卸载生命周期并使节点索引、绘制序与焦点路径失配。
    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        self.children_mut()
    }

    /// 内容版本号：**内在尺寸**可能变化时 +1（文本变了、行数变了…）。
    ///
    /// 返回：当前版本；默认 0 表示"尺寸永不变化"。
    /// 副作用：无。框架用它判断 `measure` 结果能否复用。
    /// 约束：只有**影响尺寸**的状态才 bump；纯颜色/悬停态不要 bump，
    /// 否则每帧都会白白失效重算。
    fn layout_version(&self) -> u64 {
        0
    }

    /// 是否可能实现宽度相关高度。
    ///
    /// 返回：`true` 表示父容器可以调用 [`Widget::height_for_width`]；默认 `false`
    /// 让旧控件与纯固定尺寸控件完全跳过第二遍布局。
    ///
    /// 实现 [`Widget::height_for_width`] 并可能返回 `Some` 的控件**必须**同时覆盖
    /// 本方法为 `true`。约束：必须廉价、无副作用，不得在其中测量或修改状态。
    fn is_width_dependent_height(&self) -> bool {
        false
    }

    /// 最小内容尺寸（`min-content`）。
    ///
    /// 这是"在不发生不必要折行/裁切的前提下，控件能被压到多窄/多矮"。布局容器
    /// 用它在空间不足时决定可压缩下限；比例字体下它必须来自真实字形测量，不能
    /// 再用"字符数 × 格宽"推导。
    ///
    /// 默认实现暂以 [`Widget::max_content_size`] 作为安全上界；这保证旧控件不会
    /// 因为新增契约而变小或裁字。文本类控件会在阶段 4 迁移时覆盖为真实
    /// min-content。
    fn min_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        cache: &mut crate::layout::LayoutCache,
    ) -> Size {
        // 默认 min-content 等于 max-content，是避免行为变化的保守上界；已迁移的
        // 文本控件（TextLabel/Button/TextInput/TextArea/Table/TreeView/RichText）
        // 按真实字形覆盖本方法。自定义控件若知道更窄的下限，应自行实现。
        self.max_content_size(metrics, cache)
    }

    /// intrinsic 查询入口：必须返回测量结果，但不得提交正式布局快照。
    ///
    /// 默认实现兼容只读 `measure` 的控件；Flex/Grid/FormField/ScrollView 等
    /// 在 `measure` 中写入 arrange 所需快照的容器必须覆盖本方法，隔离这些字段。
    /// 查询期间 `LayoutCache` 会使用独立 entry 表，不回写正式父链或 dirty 状态。
    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut crate::layout::LayoutCache,
    ) -> Size {
        self.measure(metrics, constraints, cache)
    }

    /// 最大内容尺寸（`max-content`）：不因父宽度而折行时的自然尺寸。
    ///
    /// 默认实现用两轴无界约束调用 [`Widget::measure_intrinsic`]，因此旧控件
    /// 无需改动即可获得一个可用的保守值，同时不会污染正式布局缓存与快照。
    ///
    /// 覆盖实现同样必须保持查询语义：需要执行 `measure` 时调用
    /// [`Widget::measure_intrinsic`]，不得直接提交正式 arrange 快照。框架的生产
    /// intrinsic 入口会把整个查询包在隔离作用域中，第三方调用方也应遵守此契约。
    fn max_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        cache: &mut crate::layout::LayoutCache,
    ) -> Size {
        let constraints = Constraints {
            max: Size::new(f32::INFINITY, f32::INFINITY),
            min: Size::ZERO,
            unbounded: Axis2::BOTH,
        };
        cache.with_intrinsic(|cache| self.measure_intrinsic(metrics, constraints, cache))
    }

    /// 最终宽度已知后，回填依赖宽度的内容高度。
    ///
    /// 返回：`Some(height)` = 本控件的高度会随排入宽度变化（典型是自动换行文本）；
    /// `None` = 高度与宽度无关，容器继续使用首次 `measure` 的结果。
    ///
    /// `width` 是本控件最终分到的**外层矩形宽度**（含 padding），不是内容区宽度。
    /// 容器只会在宽度有限且该轴允许 `Auto` 时调用。
    ///
    /// 这是两遍布局的第二次测量入口：`measure` 先给出宽高，容器完成轨道/弹性
    /// 分配后再用**最终宽度**调用本方法。实现只能更新度量缓存，不得修改可见状态。
    /// 默认 `None` 保证现有控件行为不变。
    fn height_for_width(
        &mut self,
        _metrics: &dyn TextMetrics,
        _width: f32,
        _cache: &mut crate::layout::LayoutCache,
    ) -> Option<f32> {
        None
    }

    /// 上报期望尺寸。父容器据此做 flex 分配。
    ///
    /// 输入：`metrics`（字体度量）、`constraints`（父给的最小/最大尺寸）、`cache`（布局缓存）。
    /// 返回：受 `constraints` 约束后的尺寸。
    /// 副作用：允许缓存内部测量结果（通常由 `cache` 代劳），**不得**修改树结构。
    /// 约束：容器必须用 `cache.measure(child, …)` 而不是 `child.measure(…)`，
    /// 否则会绕过缓存与去重，大树上退化成指数级重复测量。
    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut crate::layout::LayoutCache,
    ) -> Size;

    /// 父容器算好绝对矩形后回传。
    ///
    /// 输入：`rect`（父坐标系里的绝对矩形）、`metrics`、`cache`。
    /// 返回：无。
    /// 副作用：**应当**把 `rect` 存下来（`rect()` 后续要靠它），容器还要给子节点排布。
    /// 约束：递归由容器驱动（`layout::flex_arrange`），框架不预设子节点怎么摆。
    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        cache: &mut crate::layout::LayoutCache,
    );

    /// 自己当前的矩形（`arrange` 之后有效）。
    ///
    /// 返回：父坐标系矩形；布局前是 `Rect::ZERO`（因此 `rect_of` 会拒绝未布局的节点）。
    /// 副作用：无（框架把它当纯查询，会高频调用）。
    fn rect(&self) -> Rect;

    /// 事件。返回 `Ignored` 表示不关心，让框架继续找别人。
    ///
    /// 输入：`ctx`（可提请焦点/捕获/重绘/发命令）、`event`（三阶段之一）。
    /// 返回：`EventResult`；`Handled` 阻止继续冒泡，`Redraw`/`Relayout` 追加标志。
    /// 副作用：允许改自身状态（这是唯一的状态变更入口之一，另一个是 `on_mount`）。
    /// 约束：**Capture 阶段只拦截，不要在这里做响应**——否则响应会执行两次。
    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    /// 是否直接接收规范指针事件族。
    ///
    /// 返回 `false`（默认）时，树会把 [`UiEvent::PointerDown`] /
    /// [`UiEvent::PointerMove`] / [`UiEvent::PointerUp`] 翻译为传统 `Mouse*`
    /// 事件，既有控件无需改动即可处理触摸与手写笔输入。
    ///
    /// 返回 `true` 时控件收到原始 `Pointer*` 事件，可读取
    /// [`EventCtx::pointer_id`] 与 [`EventCtx::pointer_kind`]，并自行处理
    /// [`UiEvent::PointerCancel`]；树不再为它合成 `Mouse*`。
    fn accepts_pointer_events(&self) -> bool {
        false
    }

    /// 出图。只允许通过 `RenderCtx`。
    ///
    /// 输入：`ctx`（`fill_rect` / `draw_text` / `draw_char` / 裁剪栈 / 主题）。
    /// 返回：无。
    /// 副作用：**不得有任何副作用**——不能改自身状态、不能 dispatch、不能读写外部可变状态。
    /// 原因：revision 的哈希时机在 `layout()` 之前，`render` 里改的状态不会被捕获。
    fn render(&mut self, _ctx: &mut dyn RenderCtx);

    /// 语义信息。给外部工具看的**唯一**来源。
    ///
    /// 返回：`Semantics`；默认 `exposed_to_ai = false`（不对外部开放）。
    /// 副作用：无（但会被高频调用：查询、哈希、推送）。
    /// 约束：会参与语义面哈希（label/value/state/props、全部无障碍字段与动作），
    /// 因此**不要**把悬停、动画帧等瞬时状态放进去，否则 revision 会被淹没。
    fn semantics(&self) -> Semantics {
        Semantics::default()
    }

    /// 修饰**直接子控件**的语义（默认原样返回）。
    ///
    /// 什么时候用：容器本身要为一个真实子控件补充名称/描述/校验状态，
    /// 例如表单字段把标签、帮助文字、必填与无效状态挂到里面的输入框上。
    ///
    /// 边界：
    /// - 只在构建无障碍快照时调用，不改变布局、事件或 RPC 的节点身份；
    /// - 只作用于直接子节点（`children()` 的第一层），不会自动下钻；
    /// - 实现应保持纯函数：不得修改自身状态，也不得依赖调用次数；
    /// - 子控件已经显式提供的非空字段优先，容器不得覆盖。
    fn decorate_child_semantics(&self, _child_id: &str, semantics: Semantics) -> Semantics {
        semantics
    }

    /// 修饰**任意后代控件**的语义（默认原样返回）。
    ///
    /// 什么时候用：容器需要把自身元数据投影到不是直接子节点的控件上，
    /// 例如 `FormField` 包着 `Flex`、`Flex` 再包输入框。快照构建时会从
    /// 直接父节点开始逐级向上调用；实现只应填充空字段，从而保证
    /// **子控件 > 近祖先 > 远祖先** 的优先级。
    ///
    /// 边界：
    /// - 只在构建无障碍/语义快照时调用，不改变布局、事件或 RPC 节点身份；
    /// - 实现应保持纯函数：不得修改自身状态，也不得依赖调用次数；
    /// - 只有 `descendant_id` 确实是应投影的目标时才返回修改后的语义。
    fn decorate_descendant_semantics(
        &self,
        _descendant_id: &str,
        semantics: Semantics,
    ) -> Semantics {
        semantics
    }

    /// 内边距：容器用它把子节点内缩。
    ///
    /// 返回：`Edges`（逻辑像素）；默认 `ZERO`。
    /// 副作用：无。只影响容器的排布，不改变自身矩形。
    fn padding(&self) -> Edges {
        Edges::ZERO
    }

    /// 本节点绘制内容越出 `rect()` 的量（像素，四边统一取最大值）。
    ///
    /// 返回：`Some(margin)` = 本节点自己的墨迹边距；`None` = 沿用框架的树级默认
    /// （用 `TextStyle::default()` 度量算出的那一份）。
    ///
    /// 该边距同时覆盖文字墨迹与图层外溢（例如 `LayerSpec::gaussian_blur` 的
    /// blur halo 或阴影扩散）：`UiTree` 在标脏扩展与局部重绘候选筛选中都使用它，
    /// 节点消失/移动时也会按旧边距清理原位置。因此自绘图层特效的控件必须把
    /// 模糊/阴影超出 `rect()` 的部分计入返回值，否则局部重绘会留下残影。
    ///
    /// **为什么必须是 per-node**：树级默认只按 16px 算一次（实测边距 4.63px），
    /// 而 `TextLabel::size(24/32/48)` 的真实墨迹溢出随字号线性增长
    /// （6.95 / 9.27 / 13.90px）。用同一个常数套所有节点时，
    /// 大字号文本的局部重绘会留下残影 —— 实测 24px 差 72 像素、48px 差 312 像素。
    ///
    /// 约束：返回值应随字号单调（通常就是 `max(ink_depth − line_height, 2px)`），
    /// 且**不得超过一行**——异常字体度量不该把脏区撑到离谱。
    fn ink_overflow(&self, _metrics: &dyn TextMetrics) -> Option<f32> {
        None
    }

    /// 本帧是否必须全量重绘（例如全屏遮罩、动画）。
    ///
    /// 返回：`true` 表示忽略脏区、整棵子树都画；默认 `false`。
    /// 副作用：无。返回 true 会让脏区剪枝失效，**只给真正每帧都变的节点用**。
    fn always_paints(&self) -> bool {
        false
    }

    /// 脏区剪枝：与脏区不相交就可以整棵子树跳过。
    ///
    /// 输入：当前帧脏区。返回：是否需要绘制本节点。
    /// 副作用：无。默认实现是 `always_paints() || dirty.intersects(rect())`。
    /// 注意：节点矩形为空（未布局）时 `intersects` 为 false → 整棵跳过，
    /// 这是"未布局不绘制"的机制保证。
    fn needs_paint(&self, dirty: &crate::tree::DirtyRegion) -> bool {
        self.always_paints() || dirty.intersects(self.rect())
    }
}

#[cfg(test)]
mod action_spec_tests {
    use super::*;

    #[test]
    fn parameterless_action_keeps_backward_compatible_args() {
        let spec = ActionSpec::new("click", InputKind::None);
        assert!(spec.validate_args(&crate::json::Json::Null).is_ok());
        assert!(spec
            .validate_args(&crate::json::Json::obj().set("ignored", 1))
            .is_ok());
    }

    #[test]
    fn named_text_action_requires_matching_value() {
        let spec = ActionSpec::named("set_color", InputKind::Text, "color");
        assert!(spec
            .validate_args(&crate::json::Json::obj().set("color", "red"))
            .is_ok());
        assert!(spec
            .validate_args(&crate::json::Json::obj().set("text", "red"))
            .is_err());
        assert!(spec
            .validate_args(&crate::json::Json::obj().set("color", 1))
            .is_err());
    }

    #[test]
    fn number_action_validates_type_and_keeps_optional_extra_args() {
        let spec = ActionSpec::new("select_row", InputKind::Number);
        assert!(spec
            .validate_args(
                &crate::json::Json::obj()
                    .set("value", 2)
                    .set("descending", true)
            )
            .is_ok());
        assert!(spec
            .validate_args(&crate::json::Json::obj().set("value", "2"))
            .is_err());
        assert!(spec.validate_args(&crate::json::Json::Null).is_err());
    }

    #[test]
    fn strict_action_args_reject_extra_fields_and_normalize_null() {
        let none = ActionSpec::new("click", InputKind::None);
        assert_eq!(
            none.validated_args(&crate::json::Json::Null),
            Ok(crate::json::Json::obj())
        );
        assert_eq!(
            none.validated_args(&crate::json::Json::obj()),
            Ok(crate::json::Json::obj())
        );
        assert!(none
            .validated_args(&crate::json::Json::obj().set("secret", "hunter2"))
            .is_err());

        let named = ActionSpec::named("set_text", InputKind::Text, "text");
        assert_eq!(
            named.validated_args(&crate::json::Json::obj().set("text", "hello")),
            Ok(crate::json::Json::obj().set("text", "hello"))
        );
        assert!(named
            .validated_args(
                &crate::json::Json::obj()
                    .set("text", "hello")
                    .set("secret", "hunter2")
            )
            .is_err());
        assert!(named.validated_args(&crate::json::Json::Null).is_err());
    }

    #[test]
    fn strict_action_args_reject_non_finite_numbers_without_changing_validate_args() {
        use crate::json::Json;

        let spec = ActionSpec::new("select_row", InputKind::Number);
        let finite = Json::obj().set("value", 1e300);
        assert_eq!(spec.validated_args(&finite), Ok(finite.clone()));

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let args = Json::obj().set("value", bad);
            assert!(
                spec.validated_args(&args).is_err(),
                "严格入口必须拒绝非有限数值 {bad}"
            );
            assert!(
                spec.validate_args(&args).is_ok(),
                "宽松 validate_args 兼容入口不能被同步收紧"
            );
        }

        let overflow = Json::parse(r#"{"value":1e999}"#)
            .expect("1e999 是合法 JSON 数字，解析器应交给 f64 处理");
        assert!(
            !overflow.is_finite(),
            "1e999 必须被识别为非有限值，不能静默当成正常参数"
        );
        assert!(
            spec.validated_args(&overflow).is_err(),
            "JSON 解析出的非有限数值必须被严格入口拒绝"
        );
    }
}

#[cfg(test)]
mod event_ctx_scale_tests {
    use super::*;

    /// **`EventCtx::new` 默认 `scale = 1.0`**（测试与非布局路径行为不变）。
    #[test]
    fn event_ctx_scale_defaults_to_one() {
        let ctx = EventCtx::new(None, Size::new(100.0, 100.0));
        assert_eq!(
            ctx.scale(),
            1.0,
            "默认 scale 必须是 1.0，否则现有测试会变尺寸"
        );
    }

    /// **`scale` 可被 `UiTree` 写入并读回**（命中测试依赖它与绘制同源）。
    #[test]
    fn event_ctx_scale_is_settable() {
        let mut ctx = EventCtx::new(None, Size::new(100.0, 100.0));
        ctx.scale = 1.25;
        assert_eq!(ctx.scale(), 1.25);
    }

    /// **平台未注入时使用统一兜底值**，且 `EventCtx` 可被树覆盖。
    #[test]
    fn event_ctx_double_click_window_defaults_and_is_settable() {
        let mut ctx = EventCtx::new(None, Size::new(100.0, 100.0));
        assert_eq!(
            ctx.double_click_window(),
            DEFAULT_DOUBLE_CLICK_WINDOW,
            "默认双击间隔必须与 Table 等控件的兜底值一致"
        );
        ctx.double_click_window = Duration::ZERO;
        assert!(ctx.double_click_window().is_zero());
    }
}

#[cfg(test)]
mod shadow_contract_tests {
    use super::*;

    #[derive(Default)]
    struct ShadowRecorder {
        size: Size,
        calls: Vec<(Rect, Color, f32)>,
        rects: Vec<(Rect, Color)>,
    }

    impl TextMetrics for ShadowRecorder {
        fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
            Size::new(0.0, 0.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            0.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for ShadowRecorder {
        fn size(&self) -> Size {
            self.size
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.rects.push((rect, color));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.calls.push((rect, color, radius));
        }
    }

    #[test]
    fn default_shadow_fallback_uses_nested_linear_layers() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_shadow(
            Rect::new(10.0, 10.0, 20.0, 20.0),
            Color::WHITE,
            4.0,
            (2.0, 3.0),
            4.0,
        );
        assert_eq!(recorder.calls.len(), 16);
        let first = recorder.calls[0];
        let last = recorder.calls[15];
        assert_eq!(first.0, Rect::new(8.5, 9.5, 27.0, 27.0));
        assert_eq!(first.1.a, 0.0625);
        assert_eq!(first.2, 7.5);
        assert_eq!(last.0, Rect::new(16.0, 17.0, 12.0, 12.0));
        assert_eq!(last.1.a, 1.0);
        assert_eq!(last.2, 0.0);
    }

    #[test]
    fn zero_blur_shadow_degenerates_to_one_offset_shape() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        let color = Color::rgba(0.2, 0.3, 0.4, 0.5);
        recorder.fill_shadow(
            Rect::new(10.0, 10.0, 20.0, 20.0),
            color,
            4.0,
            (2.0, 3.0),
            0.0,
        );
        assert_eq!(
            recorder.calls,
            vec![(Rect::new(12.0, 13.0, 20.0, 20.0), color, 4.0)]
        );
    }

    #[test]
    fn default_shadow_rejects_invalid_inputs() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_shadow(
            Rect::new(0.0, 0.0, 0.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
        );
        recorder.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::rgba(0.0, 0.0, 0.0, 0.0),
            2.0,
            (0.0, 0.0),
            4.0,
        );
        recorder.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            -1.0,
        );
        recorder.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            f32::NAN,
            (0.0, 0.0),
            4.0,
        );
        recorder.fill_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (f32::INFINITY, 0.0),
            4.0,
        );
        assert!(recorder.calls.is_empty());
    }

    #[test]
    fn default_shadow_with_spread_expands_and_collapses_exactly() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_shadow_with_spread(
            Rect::new(10.0, 10.0, 20.0, 20.0),
            Color::WHITE,
            4.0,
            (2.0, 3.0),
            0.0,
            3.0,
        );
        assert_eq!(
            recorder.calls,
            vec![(Rect::new(9.0, 10.0, 26.0, 26.0), Color::WHITE, 7.0)]
        );

        recorder.calls.clear();
        recorder.fill_shadow_with_spread(
            Rect::new(10.0, 10.0, 8.0, 8.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            0.0,
            -4.0,
        );
        recorder.fill_shadow_with_spread(
            Rect::new(10.0, 10.0, 8.0, 8.0),
            Color::WHITE,
            4.0,
            (0.0, 0.0),
            0.0,
            f32::NAN,
        );
        assert!(recorder.calls.is_empty());
    }

    #[test]
    fn default_inner_shadow_fallback_clips_to_shape_and_decays_inward() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 2.0, 2.0),
            Color::WHITE,
            0.0,
            (0.0, 0.0),
            2.0,
        );
        assert_eq!(recorder.calls.len(), 0);
        assert_eq!(recorder.rects.len(), 4);
        let expected_rects = [
            Rect::new(0.0, 0.0, 1.0, 1.0),
            Rect::new(1.0, 0.0, 1.0, 1.0),
            Rect::new(0.0, 1.0, 1.0, 1.0),
            Rect::new(1.0, 1.0, 1.0, 1.0),
        ];
        for ((rect, color), expected_rect) in recorder.rects.iter().zip(expected_rects) {
            assert_eq!(*rect, expected_rect);
            assert!(
                (color.a - 0.375).abs() < 1e-6,
                "无平移时 2x2 矩形四个单元中心都在边界内 0.5px，blur=2 应给出 0.375，实测 {}",
                color.a
            );
        }
    }

    #[test]
    fn default_inner_shadow_fallback_applies_offset_inside_only() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::WHITE,
            0.0,
            (2.0, 0.0),
            0.0,
        );
        // 平移 (+2, 0) 后，只有原形状左半侧的单元位于平移形状之外，得到全覆盖；
        // 右半侧位于平移形状内部，内阴影为 0。
        assert_eq!(recorder.rects.len(), 4);
        for (rect, color) in &recorder.rects {
            assert!(rect.x < 2.0, "内阴影不得越过偏移后的投射形状右侧: {rect:?}");
            assert!(
                (color.a - 1.0).abs() < 1e-6,
                "左侧单元应为全覆盖，实测 {}",
                color.a
            );
        }
    }

    #[test]
    fn default_inner_shadow_rejects_invalid_inputs() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 0.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            4.0,
        );
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::rgba(0.0, 0.0, 0.0, 0.0),
            2.0,
            (0.0, 0.0),
            4.0,
        );
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            -1.0,
        );
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            f32::NAN,
            (0.0, 0.0),
            4.0,
        );
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (f32::INFINITY, 0.0),
            4.0,
        );
        recorder.fill_inner_shadow(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            f32::NAN,
        );
        assert!(recorder.rects.is_empty());
        assert!(recorder.calls.is_empty());
    }

    #[test]
    fn default_inner_shadow_spread_can_close_the_uneshadowed_hole() {
        let mut recorder = ShadowRecorder {
            size: Size::new(100.0, 100.0),
            calls: Vec::new(),
            rects: Vec::new(),
        };
        recorder.fill_inner_shadow_with_spread(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
            4.0,
        );
        // spread=4 把 4×4 的未阴影孔洞四边各收 4px，孔洞为空；原形状内部的
        // 64 个单元格都应取得原形状 SDF 覆盖率，而不是留下衰减空洞。
        assert_eq!(recorder.rects.len(), 64);
        assert!(recorder.rects.iter().all(|(_, color)| color.a > 0.0));

        recorder.rects.clear();
        recorder.fill_inner_shadow_with_spread(
            Rect::new(0.0, 0.0, 8.0, 8.0),
            Color::WHITE,
            2.0,
            (0.0, 0.0),
            2.0,
            f32::INFINITY,
        );
        assert!(recorder.rects.is_empty());
    }
}

#[cfg(test)]
mod blend_mode_contract_tests {
    use super::*;

    #[derive(Default)]
    struct LegacyLayerBackend {
        stack: Vec<Option<(Rect, f32)>>,
    }

    impl TextMetrics for LegacyLayerBackend {
        fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
            Size::new(0.0, 0.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            0.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for LegacyLayerBackend {
        fn size(&self) -> Size {
            Size::new(100.0, 100.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn push_layer(&mut self, bounds: Rect, opacity: f32) -> bool {
            let valid = !bounds.is_empty();
            self.stack.push(valid.then_some((bounds, opacity)));
            valid
        }

        fn pop_layer(&mut self) {
            self.stack.pop();
        }
    }

    #[test]
    fn blend_mode_defaults_to_normal_and_non_normal_fails_closed_with_balanced_pop() {
        assert_eq!(BlendMode::default(), BlendMode::Normal);
        let mut backend = LegacyLayerBackend::default();
        let bounds = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(backend.push_layer_with_blend(bounds, 0.5, BlendMode::Normal));
        assert_eq!(backend.stack.len(), 1);

        assert!(
            !backend.push_layer_with_blend(bounds, 0.5, BlendMode::Add),
            "旧后端未实现 Add 时不得静默退化为 Normal"
        );
        assert_eq!(backend.stack.len(), 2, "不支持的模式必须压入可配对占位层");
        assert_eq!(backend.stack[1], None);

        backend.pop_layer();
        assert_eq!(backend.stack.len(), 1);
        assert_eq!(
            backend.stack[0],
            Some((bounds, 0.5)),
            "占位层的 pop 不得误弹外层 Normal 图层"
        );
        backend.pop_layer();
        assert!(backend.stack.is_empty());
    }
}

#[cfg(test)]
mod gradient_contract_tests {
    use super::*;

    #[derive(Default)]
    struct GradientRecorder {
        size: Size,
        fills: Vec<(Rect, Color)>,
    }

    impl TextMetrics for GradientRecorder {
        fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
            Size::new(0.0, 0.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            0.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for GradientRecorder {
        fn size(&self) -> Size {
            self.size
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn assert_color_close(actual: Color, expected: Color) {
        let close = |a: f32, b: f32| (a - b).abs() <= 1e-5;
        assert!(
            close(actual.r, expected.r)
                && close(actual.g, expected.g)
                && close(actual.b, expected.b)
                && close(actual.a, expected.a),
            "actual={actual:?} expected={expected:?}"
        );
    }

    #[test]
    fn default_radial_gradient_fallback_samples_original_center_and_radius() {
        let mut recorder = GradientRecorder {
            size: Size::new(16.0, 16.0),
            fills: Vec::new(),
        };
        recorder.fill_radial_gradient(
            Rect::new(0.0, 0.0, 2.0, 2.0),
            Color::BLACK,
            Color::WHITE,
            (0.25, 0.5),
            2.0,
        );
        assert_eq!(recorder.fills.len(), 4);
        assert_eq!(recorder.fills[0].0, Rect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(recorder.fills[1].0, Rect::new(1.0, 0.0, 1.0, 1.0));
        assert_eq!(recorder.fills[2].0, Rect::new(0.0, 1.0, 1.0, 1.0));
        assert_eq!(recorder.fills[3].0, Rect::new(1.0, 1.0, 1.0, 1.0));

        let expected = [
            0.25_f32.hypot(0.0) / 2.0,
            1.25_f32.hypot(0.0) / 2.0,
            0.25_f32.hypot(1.0) / 2.0,
            1.25_f32.hypot(1.0) / 2.0,
        ];
        for ((_, color), t) in recorder.fills.iter().zip(expected) {
            assert_color_close(*color, Color::BLACK.lerp(Color::WHITE, t));
        }
    }

    #[test]
    fn default_conical_gradient_fallback_is_clockwise_and_wraps() {
        let mut recorder = GradientRecorder {
            size: Size::new(16.0, 16.0),
            fills: Vec::new(),
        };
        recorder.fill_conical_gradient(
            Rect::new(0.0, 0.0, 2.0, 2.0),
            Color::BLACK,
            Color::WHITE,
            (1.0, 1.0),
            0.0,
        );
        assert_eq!(recorder.fills.len(), 4);
        let expected = [0.625, 0.875, 0.375, 0.125];
        for ((_, color), t) in recorder.fills.iter().zip(expected) {
            assert_color_close(*color, Color::BLACK.lerp(Color::WHITE, t));
        }

        recorder.fills.clear();
        recorder.fill_conical_gradient(
            Rect::new(1.0, 0.0, 1.0, 1.0),
            Color::BLACK,
            Color::WHITE,
            (1.5, 0.5),
            0.0,
        );
        assert_eq!(recorder.fills.len(), 1);
        assert_color_close(recorder.fills[0].1, Color::BLACK);

        recorder.fills.clear();
        recorder.fill_conical_gradient(
            Rect::new(0.0, 0.0, 2.0, 2.0),
            Color::BLACK,
            Color::WHITE,
            (1.0, 1.0),
            std::f32::consts::FRAC_PI_2,
        );
        let expected_rotated = [0.375, 0.625, 0.125, 0.875];
        for ((_, color), t) in recorder.fills.iter().zip(expected_rotated) {
            assert_color_close(*color, Color::BLACK.lerp(Color::WHITE, t));
        }
    }

    #[test]
    fn default_radial_and_conical_fallbacks_reject_invalid_inputs() {
        let mut recorder = GradientRecorder {
            size: Size::new(16.0, 16.0),
            fills: Vec::new(),
        };
        recorder.fill_radial_gradient(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Color::WHITE,
            Color::WHITE,
            (2.0, 2.0),
            0.0,
        );
        recorder.fill_radial_gradient(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Color::WHITE,
            Color::WHITE,
            (2.0, 2.0),
            -1.0,
        );
        recorder.fill_radial_gradient(
            Rect::new(f32::NAN, 0.0, 4.0, 4.0),
            Color::WHITE,
            Color::WHITE,
            (2.0, 2.0),
            4.0,
        );
        recorder.fill_radial_gradient(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Color::WHITE,
            Color::WHITE,
            (f32::INFINITY, 2.0),
            4.0,
        );
        recorder.fill_radial_gradient(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Color::rgba(f32::NAN, 0.0, 0.0, 1.0),
            Color::WHITE,
            (2.0, 2.0),
            4.0,
        );
        recorder.fill_conical_gradient(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Color::WHITE,
            Color::WHITE,
            (2.0, 2.0),
            f32::NAN,
        );
        recorder.fill_conical_gradient(
            Rect::new(0.0, 0.0, 0.0, 4.0),
            Color::WHITE,
            Color::WHITE,
            (2.0, 2.0),
            0.0,
        );
        assert!(recorder.fills.is_empty());
    }
}

#[cfg(test)]
mod intrinsic_contract_tests {
    use super::*;
    use crate::layout::LayoutCache;
    use crate::{Axis, TextStyle};

    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32, 10.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            10.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct IntrinsicProbe {
        rect: Rect,
        seen: Vec<Constraints>,
    }

    impl Widget for IntrinsicProbe {
        fn id(&self) -> &str {
            "intrinsic-probe"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.seen.push(constraints);
            Size::new(12.0, 8.0)
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn intrinsic_defaults_measure_with_two_unbounded_axes() {
        let metrics = Mono;
        let mut cache = LayoutCache::new();
        let mut probe = IntrinsicProbe {
            rect: Rect::ZERO,
            seen: Vec::new(),
        };

        let max = probe.max_content_size(&metrics, &mut cache);
        assert_eq!(max, Size::new(12.0, 8.0));
        assert_eq!(probe.seen.len(), 1);
        assert!(probe.seen[0].is_unbounded(Axis::Horizontal));
        assert!(probe.seen[0].is_unbounded(Axis::Vertical));
        assert_eq!(probe.seen[0].max, Size::new(f32::INFINITY, f32::INFINITY));

        let min = probe.min_content_size(&metrics, &mut cache);
        assert_eq!(min, max, "未迁移控件的 min-content 默认是安全上界");
        assert_eq!(probe.seen.len(), 2);
    }

    struct WidthDependentProbe {
        rect: Rect,
        seen_widths: Vec<f32>,
    }

    impl Widget for WidthDependentProbe {
        fn id(&self) -> &str {
            "width-dependent-probe"
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 20.0))
        }

        fn height_for_width(
            &mut self,
            _metrics: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            self.seen_widths.push(width);
            Some(if width < 80.0 { 60.0 } else { 20.0 })
        }

        fn is_width_dependent_height(&self) -> bool {
            true
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn height_for_width_defaults_to_none() {
        let metrics = Mono;
        let mut cache = LayoutCache::new();
        let mut probe = IntrinsicProbe {
            rect: Rect::ZERO,
            seen: Vec::new(),
        };

        assert_eq!(probe.height_for_width(&metrics, 40.0, &mut cache), None);
        assert_eq!(probe.height_for_width(&metrics, 400.0, &mut cache), None);
    }

    #[test]
    fn height_for_width_receives_outer_rect_width() {
        let metrics = Mono;
        let mut cache = LayoutCache::new();
        let mut probe = WidthDependentProbe {
            rect: Rect::ZERO,
            seen_widths: Vec::new(),
        };

        assert_eq!(
            probe.height_for_width(&metrics, 50.0, &mut cache),
            Some(60.0)
        );
        assert_eq!(
            probe.height_for_width(&metrics, 120.0, &mut cache),
            Some(20.0)
        );
        assert_eq!(probe.seen_widths, vec![50.0, 120.0]);
    }
}
