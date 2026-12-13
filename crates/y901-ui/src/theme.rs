//! 主题契约：把颜色/尺寸从组件里抽出来，按 `(角色, 状态)` 查表。
//!
//! 刻意做成**固定数组**而不是 HashMap：`Theme::DARK` 必须是 `const`，
//! 这样 `RenderCtx::theme()` 能返回 `&'static`，组件零成本查表。

use crate::color::Color;
use crate::geometry::Edges;
use crate::widget::Role;

/// 组件的交互状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    /// 常态。
    Normal,
    /// 悬停态（鼠标在上）。
    Hovered,
    /// 按下态。
    Pressed,
    /// 键盘焦点态。
    Focused,
    /// 禁用态；同时应拒绝动作。
    Disabled,
    /// 持久选中态（按钮组单选）。**没有独立主题列**——由 Normal 向 Pressed 混色派生。
    Selected,
}

impl State {
    /// 主题表的列数（`Normal..=Disabled` 五列；`Selected` 是派生状态，不占列）。
    pub const COUNT: usize = 5;

    /// 主题表列下标。`Selected` 没有列，返回 `None`。
    pub const fn table_index(self) -> Option<usize> {
        match self {
            State::Normal => Some(0),
            State::Hovered => Some(1),
            State::Pressed => Some(2),
            State::Focused => Some(3),
            State::Disabled => Some(4),
            State::Selected => None,
        }
    }
}

/// 一套视觉属性。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// 前景色（文字/图形）。
    pub fg: Color,
    /// 背景色。
    pub bg: Color,
    /// 边框色。
    pub border: Color,
    /// 圆角半径（像素）。
    pub radius: f32,
    /// 内边距。
    pub padding: Edges,
    /// 选区高亮色。
    pub selection: Color,
    /// 光标颜色。
    pub caret: Color,
}

impl Style {
    /// 只给前景与背景，其余取中性默认值——最常用的构造入口。
    pub const fn new(fg: Color, bg: Color) -> Self {
        Self {
            fg,
            bg,
            border: Color::TRANSPARENT,
            radius: 0.0,
            padding: Edges::ZERO,
            selection: Color::rgba(0.24, 0.45, 0.75, 0.55),
            caret: Color::rgba(0.85, 0.90, 1.0, 1.0),
        }
    }

    /// 把背景与边框向 `other` 混色 `t`（0..=1），其余字段保持不变。
    ///
    /// 用途：`State::Selected` 的派生（Normal → Pressed 方向混 55%）。
    /// 输入：`other` 目标样式、`t` 混合比例（越界自动 clamp）。
    /// 返回：新 `Style`（Copy，无分配）。
    pub fn blend_toward(self, other: Style, t: f32) -> Style {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: Color, b: Color| {
            Color::rgba(
                a.r + (b.r - a.r) * t,
                a.g + (b.g - a.g) * t,
                a.b + (b.b - a.b) * t,
                a.a + (b.a - a.a) * t,
            )
        };
        Style {
            bg: mix(self.bg, other.bg),
            border: mix(self.border, other.border),
            ..self
        }
    }

    /// 设置内边距并返回自身。
    pub const fn with_padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self
    }

    /// 设置圆角半径并返回自身。
    pub const fn with_radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }
}

/// 主题：`Role` → 槽位，`State` → 列。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    slots: [&'static str; Theme::SLOTS],
    table: [[Style; State::COUNT]; Theme::SLOTS],
}

impl Theme {
    /// 槽位数。新增角色必须落在这几个槽里，否则会被折叠到 panel。
    pub const SLOTS: usize = 8;

    /// **弱化文字色**：比 `text` 暗、比 `border` 亮，用于说明文字 / 状态栏。
    ///
    /// 为什么做成方法而不是新槽位：`SLOTS = 8` 是对外契约（`slot()` 线性查表），
    /// 加槽会破坏所有既有 `Theme` 常量；而"弱化文字"是**派生色**，不是独立角色。
    pub fn muted_text_color(&self) -> Color {
        // 弱化文字 = text fg 向 panel bg 插值 35%（自动适配 DARK/LIGHT）
        let fg = self.style(Role::TEXT, State::Normal).fg;
        let bg = self.style(Role::PANEL, State::Normal).bg;
        let t = 0.35;
        let l = |a: f32, b: f32| a + (b - a) * t;
        let floor = if self.is_dark() { 0.35 } else { 0.30 };
        let c = |a: f32, b: f32| l(a, b).max(floor).min(1.0);
        Color::rgba(c(fg.r, bg.r), c(fg.g, bg.g), c(fg.b, bg.b), 1.0)
    }

    /// **分割线颜色**：比 `border` 亮一点、比输入框边框暗，保证 1px 线在深底上可见。
    pub fn divider_color(&self) -> Color {
        // 分割线 = panel bg 向 text fg 插值 12%（DARK → 稍亮灰；LIGHT → 稍暗灰）
        let fg = self.style(Role::TEXT, State::Normal).fg;
        let bg = self.style(Role::PANEL, State::Normal).bg;
        let t = 0.12;
        let l = |a: f32, b: f32| a + (b - a) * t;
        Color::rgba(l(bg.r, fg.r), l(bg.g, fg.g), l(bg.b, fg.b), 1.0)
    }

    /// 主题是否为深色（用 panel bg 亮度判定）。
    pub fn is_dark(&self) -> bool {
        let bg = self.style(Role::PANEL, State::Normal).bg;
        0.299 * bg.r + 0.587 * bg.g + 0.114 * bg.b < 0.5
    }

    /// **信息色**（蓝）。
    pub fn info_color(&self) -> Color {
        if self.is_dark() {
            Color::rgba(0.36, 0.62, 0.96, 1.0)
        } else {
            Color::rgba(0.16, 0.42, 0.76, 1.0)
        }
    }

    /// **成功色**（绿）。
    pub fn success_color(&self) -> Color {
        if self.is_dark() {
            Color::rgba(0.36, 0.80, 0.52, 1.0)
        } else {
            Color::rgba(0.18, 0.58, 0.32, 1.0)
        }
    }

    /// **警告色**（黄）。
    pub fn warning_color(&self) -> Color {
        if self.is_dark() {
            Color::rgba(0.95, 0.78, 0.32, 1.0)
        } else {
            Color::rgba(0.72, 0.56, 0.12, 1.0)
        }
    }

    /// **错误色**（红）；Alert / ErrorState 共用同一个红。
    pub fn error_color(&self) -> Color {
        if self.is_dark() {
            Color::rgba(0.95, 0.38, 0.38, 1.0)
        } else {
            Color::rgba(0.76, 0.18, 0.18, 1.0)
        }
    }

    /// 把任意角色映射到槽位；未知角色落到 "panel"。
    ///
    /// # 语义角色 → 视觉槽位的别名
    ///
    /// `Role` 承担两个职责：**无障碍语义**（读屏器念什么）与**主题色槽**（用什么颜色）。
    /// 主题只有 8 个槽位，而语义角色远多于 8 个 —— 于是开关/滑杆/复选框过去只能报
    /// `BUTTON`，告警只能报 `PANEL`，读屏器因此把它们念成"按钮/分组"。
    ///
    /// 现在 `role()` 报真实语义，颜色靠这里**别名映射**回原有槽位，画面上一个像素都不变：
    ///
    /// | 语义角色 | 视觉槽位 |
    /// |---|---|
    /// | `switch` / `slider` / `checkbox` | `button` |
    /// | `alert` / `group` / `status` | `panel` |
    pub const fn slot(role: Role) -> usize {
        let name = role.0;
        // 语义别名先查（"读屏器念对"与"配色不变"两件事都要成立）。
        if str_eq(name, "switch")
            || str_eq(name, "slider")
            || str_eq(name, "checkbox")
            || str_eq(name, "tab")
        {
            return 1; // button 槽
        }
        if str_eq(name, "alert") || str_eq(name, "group") || str_eq(name, "status") {
            return 0; // panel 槽
        }
        if str_eq(name, "table")
            || str_eq(name, "tree")
            || str_eq(name, "tree_item")
            || str_eq(name, "row")
            || str_eq(name, "cell")
            || str_eq(name, "grid_cell")
        {
            return 4; // list 槽（表格/树一直用这个槽取色）
        }
        if str_eq(name, "column_header") {
            return 4; // list 槽
        }
        if str_eq(name, "combobox") {
            return 2; // text_input 槽（下拉框一直按输入框配色）
        }
        if str_eq(name, "number_input") {
            return 2; // text_input 槽（数值框与文本框共用配色）
        }
        if str_eq(name, "progress")
            || str_eq(name, "menu")
            || str_eq(name, "splitter")
            || str_eq(name, "tab_list")
            || str_eq(name, "tooltip")
        {
            return 0; // panel 槽
        }
        if str_eq(name, "radio_group") {
            return 1; // button 槽
        }
        if str_eq(name, "menu_bar") {
            return 4; // list 槽
        }
        if str_eq(name, "listbox") {
            return 4; // list 槽
        }
        if str_eq(name, "option") {
            return 6; // list_item 槽
        }
        // Role 是开放字符串，只能线性比对（8 次 str 比较，可忽略）
        let mut i = 0;
        while i < Theme::SLOTS {
            if str_eq(name, Theme::slot_name(i)) {
                return i;
            }
            i += 1;
        }
        0
    }

    /// 槽位名；主题文件与调试输出用它做稳定标识。
    pub const fn slot_name(i: usize) -> &'static str {
        match i {
            0 => "panel",
            1 => "button",
            2 => "text_input",
            3 => "text",
            4 => "list",
            5 => "scrollbar",
            6 => "list_item",
            _ => "window",
        }
    }

    /// 本主题实际使用的槽位名（长度恒为 [`Theme::SLOTS`]）。
    ///
    /// 为什么保留这个字段：主题可以在**运行期**给槽位改名（`text` → `caption`），
    /// 组件只认槽位名，`Role` 是业务传入的开放字符串。用 `Theme::slot_name()`
    /// 的编译期表就永远看不到这种改名 —— 那让 `slots` 变成死数据。
    pub fn slot_names(&self) -> &[&'static str; Theme::SLOTS] {
        &self.slots
    }

    /// 按**本主题的**槽位名解析角色；未知角色回退到 `panel`（槽位 0）。
    ///
    /// 与 [`Theme::slot`] 的区别：那个用编译期常量表（可在 const 上下文用），
    /// 这个用实例里的 `slots`（能看到运行期改名）。`style()` 走这一个。
    pub fn slot_index(&self, role: Role) -> usize {
        let name = role.0;
        // 与 `Theme::slot` 的语义别名保持一致（否则"编译期查表"与"运行期查表"会分叉）。
        if name == "switch" || name == "slider" || name == "checkbox" {
            return 1;
        }
        if name == "alert" || name == "group" || name == "status" {
            return 0;
        }
        if name == "table"
            || name == "tree"
            || name == "tree_item"
            || name == "row"
            || name == "cell"
            || name == "grid_cell"
            || name == "column_header"
        {
            return 4; // list 槽
        }
        if name == "combobox" {
            return 2; // text_input 槽
        }
        if name == "number_input" {
            return 2; // text_input 槽
        }
        if name == "progress" || name == "menu" || name == "splitter" {
            return 0; // panel 槽
        }
        if name == "radio_group" {
            return 1; // button 槽
        }
        if name == "menu_bar" {
            return 4; // list 槽
        }
        let mut i = 0;
        while i < Theme::SLOTS {
            if self.slots[i] == name {
                return i;
            }
            i += 1;
        }
        0
    }

    /// 查表。未知角色回退到 panel。
    ///
    /// `State::Selected`（持久选中）没有独立列：由该角色的 `Normal` 向 `Pressed`
    /// 混色 55% 得到——比 Normal 深、比 Pressed 浅，符合"选中"的视觉预期。
    /// 这样所有角色都自动拥有选中态，不必给 12 行主题表各加一列。
    pub fn style(&self, role: Role, state: State) -> Style {
        let slot = self.slot_index(role);
        match state.table_index() {
            Some(index) => self.table[slot][index],
            None => {
                let normal = self.table[slot][State::Normal.table_index().unwrap_or(0)];
                let pressed = self.table[slot][State::Pressed.table_index().unwrap_or(2)];
                normal.blend_toward(pressed, 0.55)
            }
        }
    }

    /// 把某个槽位改名后，`style()` 必须按**新名字**解析角色。
    ///
    /// 这条用例存在的意义：`slots` 字段以前是纯死数据（`style()` 走的是编译期
    /// 常量表），改名完全没效果，而没有任何测试能发现。
    #[cfg(test)]
    pub(crate) fn renamed_for_test(mut self, from: usize, to: &'static str) -> Self {
        self.slots[from] = to;
        self
    }

    /// 默认暗色主题。组件不得再硬编码颜色。
    pub const DARK: Theme = Theme {
        slots: [
            "panel",
            "button",
            "text_input",
            "text",
            "list",
            "scrollbar",
            "list_item",
            "window",
        ],
        table: [
            // panel
            [
                Style::new(
                    Color::rgba(0.92, 0.94, 0.98, 1.0),
                    Color::rgba(0.07, 0.08, 0.10, 1.0),
                ),
                Style::new(
                    Color::rgba(0.92, 0.94, 0.98, 1.0),
                    Color::rgba(0.10, 0.12, 0.15, 1.0),
                ),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.10, 0.10, 0.13, 1.0),
                ),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.07, 0.07, 0.09, 1.0),
                ),
                Style::new(
                    Color::rgba(0.50, 0.52, 0.58, 1.0),
                    Color::rgba(0.05, 0.05, 0.07, 1.0),
                ),
            ],
            // button
            [
                Style::new(
                    Color::rgba(0.96, 0.97, 1.0, 1.0),
                    Color::rgba(0.18, 0.21, 0.28, 1.0),
                )
                .with_padding(Edges::symmetric(12.0, 6.0))
                .with_radius(4.0),
                Style::new(
                    Color::rgba(0.99, 1.0, 1.0, 1.0),
                    Color::rgba(0.24, 0.29, 0.38, 1.0),
                )
                .with_padding(Edges::symmetric(12.0, 6.0))
                .with_radius(4.0),
                Style::new(
                    Color::rgba(1.0, 1.0, 1.0, 1.0),
                    Color::rgba(0.26, 0.44, 0.72, 1.0),
                )
                .with_padding(Edges::symmetric(12.0, 6.0))
                .with_radius(4.0),
                Style::new(
                    Color::rgba(1.0, 1.0, 1.0, 1.0),
                    Color::rgba(0.20, 0.33, 0.55, 1.0),
                )
                .with_padding(Edges::symmetric(12.0, 6.0))
                .with_radius(4.0),
                Style::new(
                    Color::rgba(0.55, 0.56, 0.60, 1.0),
                    Color::rgba(0.12, 0.13, 0.16, 1.0),
                )
                .with_padding(Edges::symmetric(12.0, 6.0))
                .with_radius(4.0),
            ],
            // text_input
            [
                Style {
                    // **可见边框**：原先只有"比 panel 亮一档"的底色，在深色主题里
                    // 输入框几乎融进背景（`static_page` 观察到的第一个问题）。
                    // 中性灰（旧值 B-R = 0.10：输入框边框不应带蓝）
                    border: Color::rgba(0.27, 0.27, 0.27, 1.0),
                    ..Style::new(
                        Color::rgba(0.92, 0.94, 0.98, 1.0),
                        Color::rgba(0.11, 0.12, 0.16, 1.0),
                    )
                }
                .with_padding(Edges::symmetric(8.0, 4.0))
                .with_radius(4.0),
                Style {
                    // 悬停态更亮，但仍然中性（旧值 B-R = 0.22，是全页最偏蓝的一处）
                    border: Color::rgba(0.40, 0.40, 0.40, 1.0),
                    ..Style::new(
                        Color::rgba(0.94, 0.96, 1.0, 1.0),
                        Color::rgba(0.13, 0.15, 0.19, 1.0),
                    )
                }
                .with_padding(Edges::symmetric(8.0, 4.0))
                .with_radius(4.0),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.13, 0.14, 0.18, 1.0),
                )
                .with_padding(Edges::symmetric(8.0, 4.0)),
                Style::new(
                    Color::rgba(0.96, 0.98, 1.0, 1.0),
                    Color::rgba(0.10, 0.11, 0.14, 1.0),
                )
                .with_padding(Edges::symmetric(8.0, 4.0)),
                Style::new(
                    Color::rgba(0.55, 0.56, 0.60, 1.0),
                    Color::rgba(0.08, 0.08, 0.10, 1.0),
                )
                .with_padding(Edges::symmetric(8.0, 4.0)),
            ],
            // text
            [
                Style::new(Color::rgba(0.88, 0.90, 0.94, 1.0), Color::TRANSPARENT),
                Style::new(Color::rgba(0.88, 0.90, 0.94, 1.0), Color::TRANSPARENT),
                Style::new(Color::rgba(0.88, 0.90, 0.94, 1.0), Color::TRANSPARENT),
                Style::new(Color::rgba(0.96, 0.98, 1.0, 1.0), Color::TRANSPARENT),
                Style::new(Color::rgba(0.50, 0.52, 0.58, 1.0), Color::TRANSPARENT),
            ],
            // list
            [
                Style::new(
                    Color::rgba(0.86, 0.88, 0.92, 1.0),
                    Color::rgba(0.06, 0.06, 0.08, 1.0),
                ),
                Style::new(
                    Color::rgba(0.92, 0.95, 1.0, 1.0),
                    Color::rgba(0.16, 0.19, 0.26, 1.0),
                ),
                Style::new(
                    Color::rgba(1.0, 1.0, 1.0, 1.0),
                    Color::rgba(0.20, 0.26, 0.36, 1.0),
                ),
                Style::new(
                    Color::rgba(1.0, 1.0, 1.0, 1.0),
                    Color::rgba(0.10, 0.12, 0.16, 1.0),
                ),
                Style::new(
                    Color::rgba(0.50, 0.52, 0.58, 1.0),
                    Color::rgba(0.06, 0.06, 0.08, 1.0),
                ),
            ],
            // scrollbar
            [
                Style::new(Color::TRANSPARENT, Color::rgba(0.30, 0.33, 0.42, 1.0)),
                Style::new(Color::TRANSPARENT, Color::rgba(0.38, 0.42, 0.53, 1.0)),
                Style::new(Color::TRANSPARENT, Color::rgba(0.48, 0.54, 0.68, 1.0)),
                Style::new(Color::TRANSPARENT, Color::rgba(0.30, 0.33, 0.42, 1.0)),
                Style::new(Color::TRANSPARENT, Color::rgba(0.18, 0.20, 0.26, 1.0)),
            ],
            // list_item —— A1：暂与 panel 同色（零视觉变化）
            // list_item —— A2a：逐字复制 list 槽位（列表项的 hover/selected 本就是项语义）
            [
                Style::new(
                    Color::rgba(0.86, 0.88, 0.92, 1.0),
                    Color::rgba(0.06, 0.06, 0.08, 1.0),
                ),
                Style::new(
                    Color::rgba(0.92, 0.95, 1.0, 1.0),
                    Color::rgba(0.16, 0.19, 0.26, 1.0),
                ),
                Style::new(
                    Color::rgba(1.0, 1.0, 1.0, 1.0),
                    Color::rgba(0.20, 0.26, 0.36, 1.0),
                ),
                Style::new(
                    Color::rgba(1.0, 1.0, 1.0, 1.0),
                    Color::rgba(0.10, 0.12, 0.16, 1.0),
                ),
                Style::new(
                    Color::rgba(0.50, 0.52, 0.58, 1.0),
                    Color::rgba(0.06, 0.06, 0.08, 1.0),
                ),
            ],
            // window —— A1：暂与 panel 同色（零视觉变化）
            // window —— A2b：窗口底色（比 panel 深一档）
            [
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.03, 0.03, 0.04, 1.0),
                ),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.03, 0.03, 0.04, 1.0),
                ),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.03, 0.03, 0.04, 1.0),
                ),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.03, 0.03, 0.04, 1.0),
                ),
                Style::new(
                    Color::rgba(0.90, 0.92, 0.96, 1.0),
                    Color::rgba(0.03, 0.03, 0.04, 1.0),
                ),
            ],
        ],
    };
}

/// 高对比主题：证明"换肤"是真的（组件不持有任何颜色）。
pub const LIGHT: Theme = Theme {
    slots: [
        "panel",
        "button",
        "text_input",
        "text",
        "list",
        "scrollbar",
        "list_item",
        "window",
    ],
    table: [
        [
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.96, 0.96, 0.97, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.94, 0.94, 0.96, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.92, 0.92, 0.94, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.95, 0.95, 0.96, 1.0),
            ),
            Style::new(
                Color::rgba(0.45, 0.45, 0.48, 1.0),
                Color::rgba(0.96, 0.96, 0.97, 1.0),
            ),
        ],
        [
            Style::new(
                Color::rgba(0.12, 0.12, 0.14, 1.0),
                Color::rgba(0.88, 0.89, 0.92, 1.0),
            )
            .with_padding(Edges::symmetric(12.0, 6.0))
            .with_radius(4.0),
            Style::new(
                Color::rgba(0.12, 0.12, 0.14, 1.0),
                Color::rgba(0.82, 0.85, 0.92, 1.0),
            )
            .with_padding(Edges::symmetric(12.0, 6.0))
            .with_radius(4.0),
            Style::new(
                Color::rgba(1.0, 1.0, 1.0, 1.0),
                Color::rgba(0.30, 0.45, 0.75, 1.0),
            )
            .with_padding(Edges::symmetric(12.0, 6.0))
            .with_radius(4.0),
            Style::new(
                Color::rgba(1.0, 1.0, 1.0, 1.0),
                Color::rgba(0.35, 0.50, 0.80, 1.0),
            )
            .with_padding(Edges::symmetric(12.0, 6.0))
            .with_radius(4.0),
            Style::new(
                Color::rgba(0.55, 0.55, 0.58, 1.0),
                Color::rgba(0.90, 0.90, 0.92, 1.0),
            )
            .with_padding(Edges::symmetric(12.0, 6.0))
            .with_radius(4.0),
        ],
        [
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.99, 0.99, 1.0, 1.0),
            )
            .with_padding(Edges::symmetric(8.0, 4.0)),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.97, 0.97, 0.99, 1.0),
            )
            .with_padding(Edges::symmetric(8.0, 4.0)),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.95, 0.96, 0.99, 1.0),
            )
            .with_padding(Edges::symmetric(8.0, 4.0)),
            Style::new(
                Color::rgba(0.05, 0.05, 0.08, 1.0),
                Color::rgba(0.99, 0.99, 1.0, 1.0),
            )
            .with_padding(Edges::symmetric(8.0, 4.0)),
            Style::new(
                Color::rgba(0.60, 0.60, 0.62, 1.0),
                Color::rgba(0.94, 0.94, 0.95, 1.0),
            )
            .with_padding(Edges::symmetric(8.0, 4.0)),
        ],
        [
            Style::new(Color::rgba(0.14, 0.14, 0.16, 1.0), Color::TRANSPARENT),
            Style::new(Color::rgba(0.14, 0.14, 0.16, 1.0), Color::TRANSPARENT),
            Style::new(Color::rgba(0.14, 0.14, 0.16, 1.0), Color::TRANSPARENT),
            Style::new(Color::rgba(0.05, 0.05, 0.08, 1.0), Color::TRANSPARENT),
            Style::new(Color::rgba(0.60, 0.60, 0.62, 1.0), Color::TRANSPARENT),
        ],
        [
            Style::new(
                Color::rgba(0.16, 0.16, 0.18, 1.0),
                Color::rgba(0.95, 0.95, 0.96, 1.0),
            ),
            Style::new(
                Color::rgba(0.16, 0.16, 0.18, 1.0),
                Color::rgba(0.88, 0.90, 0.95, 1.0),
            ),
            Style::new(
                Color::rgba(1.0, 1.0, 1.0, 1.0),
                Color::rgba(0.72, 0.80, 0.95, 1.0),
            ),
            Style::new(
                Color::rgba(0.05, 0.05, 0.08, 1.0),
                Color::rgba(0.97, 0.97, 0.99, 1.0),
            ),
            Style::new(
                Color::rgba(0.60, 0.60, 0.62, 1.0),
                Color::rgba(0.95, 0.95, 0.96, 1.0),
            ),
        ],
        [
            Style::new(Color::TRANSPARENT, Color::rgba(0.80, 0.81, 0.85, 1.0)),
            Style::new(Color::TRANSPARENT, Color::rgba(0.72, 0.74, 0.80, 1.0)),
            Style::new(Color::TRANSPARENT, Color::rgba(0.60, 0.64, 0.75, 1.0)),
            Style::new(Color::TRANSPARENT, Color::rgba(0.80, 0.81, 0.85, 1.0)),
            Style::new(Color::TRANSPARENT, Color::rgba(0.88, 0.88, 0.90, 1.0)),
        ],
        // list_item —— A1：暂与 panel 同色（零视觉变化）
        // list_item —— A2a：逐字复制 list 槽位（列表项的 hover/selected 本就是项语义）
        [
            Style::new(
                Color::rgba(0.16, 0.16, 0.18, 1.0),
                Color::rgba(0.95, 0.95, 0.96, 1.0),
            ),
            Style::new(
                Color::rgba(0.16, 0.16, 0.18, 1.0),
                Color::rgba(0.88, 0.90, 0.95, 1.0),
            ),
            Style::new(
                Color::rgba(1.0, 1.0, 1.0, 1.0),
                Color::rgba(0.72, 0.80, 0.95, 1.0),
            ),
            Style::new(
                Color::rgba(0.05, 0.05, 0.08, 1.0),
                Color::rgba(0.97, 0.97, 0.99, 1.0),
            ),
            Style::new(
                Color::rgba(0.60, 0.60, 0.62, 1.0),
                Color::rgba(0.95, 0.95, 0.96, 1.0),
            ),
        ],
        // window —— A1：暂与 panel 同色（零视觉变化）
        // window —— A2b：窗口底色（比 panel 亮一档）
        [
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.99, 0.99, 0.995, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.99, 0.99, 0.995, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.99, 0.99, 0.995, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.99, 0.99, 0.995, 1.0),
            ),
            Style::new(
                Color::rgba(0.10, 0.10, 0.12, 1.0),
                Color::rgba(0.99, 0.99, 0.995, 1.0),
            ),
        ],
    ],
};

/// `const` 环境下的字符串比较。
const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// 供 RenderCtx::theme() 默认返回的静态主题。
pub static DARK_THEME: Theme = Theme::DARK;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_and_light_differ() {
        let dark = Theme::DARK.style(Role::BUTTON, State::Normal);
        let light = LIGHT.style(Role::BUTTON, State::Normal);
        assert_ne!(dark.bg, light.bg, "换主题必须真的换颜色");
    }

    #[test]
    fn renamed_slot_is_resolved_at_runtime_not_from_the_const_table() {
        // 把 `text` 槽改名为 `caption`：`Role("caption")` 必须命中原 `text` 槽的样式，
        // 而 `Role("text")` 必须落到 panel 回退（它已经不在槽位表里了）。
        // 旧实现 `style()` 走编译期常量表，这条用例会失败 —— 正是它该抓的回归。
        let themed = Theme::DARK.renamed_for_test(3, "caption");
        let caption = themed.style(Role("caption"), State::Normal);
        let old_text = Theme::DARK.style(Role::TEXT, State::Normal);
        assert_eq!(caption, old_text, "改名后的槽位必须仍取到同一份样式");
        assert_eq!(
            themed.slot_index(Role("caption")),
            3,
            "slot_index 必须看实例里的 slots"
        );
        assert_eq!(
            themed.slot_index(Role::TEXT),
            0,
            "旧名字不再命中，应回退 panel"
        );
        // 常量表仍是编译期契约（组件可以 const 上下文用），不受改名影响。
        assert_eq!(Theme::slot(Role::TEXT), 3);
    }

    #[test]
    fn unknown_role_falls_back_to_panel() {
        let custom = Role("terminal");
        let a = Theme::DARK.style(custom, State::Normal);
        let b = Theme::DARK.style(Role::PANEL, State::Normal);
        assert_eq!(a, b);
    }

    /// **`LIST_ITEM` / `WINDOW` 必须各自命中独立槽位**（不再回退 panel）。
    ///
    /// 这条测试守护 A1 的成果：槽位一旦被误删/改名，这里会立刻红，
    /// 而不是等到"菜单项 hover 看不见"才被发现。
    #[test]
    fn list_item_and_window_have_own_slots() {
        assert_eq!(Theme::slot(Role::LIST_ITEM), 6, "LIST_ITEM 应命中槽位 6");
        assert_eq!(Theme::slot(Role::WINDOW), 7, "WINDOW 应命中槽位 7");
        // 回退行为不变：业务自定义角色仍落 panel。
        assert_eq!(Theme::slot(Role("timeline")), 0, "未知角色仍回退 panel");
        // 已有槽位的映射不能被新槽位打乱。
        assert_eq!(Theme::slot(Role::SCROLLBAR), 5, "scrollbar 应仍在槽位 5");
    }

    /// 数值框是独立语义角色，但必须复用文本框配色槽。
    ///
    /// 两件事分开：读屏器需要 `spinbutton`；主题只有 8 个槽位，不能为它
    /// 新增第 9 种颜色。漏掉 `slot` 别名会让数值框静默变成 panel 底色。
    #[test]
    fn number_input_uses_text_input_slot_but_keeps_its_own_role() {
        assert_eq!(Theme::slot(Role::NUMBER_INPUT), 2);
        assert_eq!(Theme::DARK.slot_index(Role::NUMBER_INPUT), 2);
        assert_eq!(
            Theme::DARK.style(Role::NUMBER_INPUT, State::Normal),
            Theme::DARK.style(Role::TEXT_INPUT, State::Normal)
        );
        assert_ne!(Role::NUMBER_INPUT, Role::TEXT_INPUT);
        assert!(Role::NUMBER_INPUT.is_text_editing());
        assert!(Role::TEXT_INPUT.is_text_editing());
        assert!(!Role::BUTTON.is_text_editing());
    }

    /// **列表项 hover 必须与面板 hover 不同** —— 否则菜单/下拉的 hover 高亮看不见。
    ///
    /// 只断言"不等于"，不锁死具体数值（配色可调）。
    #[test]
    fn list_item_differs_from_panel_on_hover() {
        let item = Theme::DARK.style(Role::LIST_ITEM, State::Hovered).bg;
        let panel = Theme::DARK.style(Role::PANEL, State::Hovered).bg;
        assert_ne!(
            item, panel,
            "列表项 hover 必须与面板 hover 不同，否则菜单 hover 看不见"
        );
    }

    /// **窗口底色必须与面板不同** —— 否则"面板浮在窗口上"的层次感丢失。
    ///
    /// 只断言"不等于"，不锁死具体数值（深一档/亮一档都可）。
    #[test]
    fn window_bg_differs_from_panel_in_dark() {
        let w = Theme::DARK.style(Role::WINDOW, State::Normal).bg;
        let p = Theme::DARK.style(Role::PANEL, State::Normal).bg;
        assert_ne!(w, p, "窗口底色应与面板不同，否则层次感丢失");
    }

    #[test]
    fn states_have_distinct_backgrounds() {
        let normal = Theme::DARK.style(Role::BUTTON, State::Normal).bg;
        let hovered = Theme::DARK.style(Role::BUTTON, State::Hovered).bg;
        let pressed = Theme::DARK.style(Role::BUTTON, State::Pressed).bg;
        assert_ne!(normal, hovered);
        assert_ne!(hovered, pressed);
    }
}
