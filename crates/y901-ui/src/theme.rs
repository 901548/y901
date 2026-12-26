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

/// 间距刻度（逻辑像素，组件按 DPI 缩放后使用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingTokens {
    /// 最小间距。
    pub xs: f32,
    /// 紧凑间距。
    pub sm: f32,
    /// 默认间距。
    pub md: f32,
    /// 宽松间距。
    pub lg: f32,
    /// 分区间距。
    pub xl: f32,
}

impl SpacingTokens {
    /// 默认 4/8/12/16/24 刻度。
    pub const DEFAULT: Self = Self {
        xs: 4.0,
        sm: 8.0,
        md: 12.0,
        lg: 16.0,
        xl: 24.0,
    };
}

/// 圆角刻度（逻辑像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusTokens {
    /// 小圆角。
    pub sm: f32,
    /// 默认圆角。
    pub md: f32,
    /// 大圆角。
    pub lg: f32,
}

impl RadiusTokens {
    /// 默认圆角刻度。
    pub const DEFAULT: Self = Self {
        sm: 2.0,
        md: 4.0,
        lg: 8.0,
    };
}

/// 边框宽度令牌（逻辑像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderTokens {
    /// 常态边框宽度。
    pub width: f32,
    /// 焦点/高对比边框宽度。
    pub emphasis: f32,
}

impl BorderTokens {
    /// 默认边框宽度。
    pub const DEFAULT: Self = Self {
        width: 1.0,
        emphasis: 2.0,
    };
}

/// 阴影令牌（逻辑像素，alpha 为 0..=1）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowTokens {
    /// 垂直偏移。
    pub offset_y: f32,
    /// 模糊半径。
    pub blur: f32,
    /// 阴影不透明度。
    pub alpha: f32,
}

impl ShadowTokens {
    /// 默认阴影。
    pub const DEFAULT: Self = Self {
        offset_y: 2.0,
        blur: 8.0,
        alpha: 0.28,
    };
}

/// 控件尺寸与内距令牌（逻辑像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlMetrics {
    /// 标准控件高度。
    pub height: f32,
    /// 水平内距。
    pub padding_x: f32,
    /// 垂直内距。
    pub padding_y: f32,
    /// 控件组间距。
    pub gap: f32,
    /// 图标尺寸。
    pub icon_size: f32,
}

impl ControlMetrics {
    /// 默认控件度量。
    pub const DEFAULT: Self = Self {
        height: 32.0,
        padding_x: 12.0,
        padding_y: 6.0,
        gap: 8.0,
        icon_size: 16.0,
    };
}

/// 焦点环令牌。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FocusRing {
    /// 环宽。
    pub width: f32,
    /// 环与控件边缘的间距。
    pub offset: f32,
    /// 环颜色。
    pub color: Color,
}

impl FocusRing {
    /// 默认焦点环。
    pub const DEFAULT: Self = Self {
        width: 2.0,
        offset: 2.0,
        color: Color::rgba(0.38, 0.66, 1.0, 1.0),
    };
}

/// 字体刻度令牌（逻辑像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypographyTokens {
    /// 正文尺寸。
    pub body_size: f32,
    /// 标签尺寸。
    pub label_size: f32,
    /// 辅助说明尺寸。
    pub caption_size: f32,
    /// 行高。
    pub line_height: f32,
}

impl TypographyTokens {
    /// 默认字体刻度。
    pub const DEFAULT: Self = Self {
        body_size: 14.0,
        label_size: 12.0,
        caption_size: 11.0,
        line_height: 20.0,
    };
}

/// 完整主题令牌：间距、圆角、边框、阴影、控件度量、焦点环与字体刻度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeTokens {
    /// 间距刻度。
    pub spacing: SpacingTokens,
    /// 圆角刻度。
    pub radius: RadiusTokens,
    /// 边框宽度。
    pub border: BorderTokens,
    /// 阴影。
    pub shadow: ShadowTokens,
    /// 控件度量。
    pub control: ControlMetrics,
    /// 焦点环。
    pub focus_ring: FocusRing,
    /// 字体刻度。
    pub typography: TypographyTokens,
    /// 禁用态整体不透明度（0..=1）。
    pub disabled_opacity: f32,
}

impl ThemeTokens {
    /// 默认令牌。
    pub const DEFAULT: Self = Self {
        spacing: SpacingTokens::DEFAULT,
        radius: RadiusTokens::DEFAULT,
        border: BorderTokens::DEFAULT,
        shadow: ShadowTokens::DEFAULT,
        control: ControlMetrics::DEFAULT,
        focus_ring: FocusRing::DEFAULT,
        typography: TypographyTokens::DEFAULT,
        disabled_opacity: 0.45,
    };

    /// 高对比令牌：更粗边框、更大焦点环与更高的禁用可读性。
    pub const HIGH_CONTRAST: Self = Self {
        spacing: SpacingTokens::DEFAULT,
        radius: RadiusTokens {
            sm: 1.0,
            md: 2.0,
            lg: 4.0,
        },
        border: BorderTokens {
            width: 2.0,
            emphasis: 3.0,
        },
        shadow: ShadowTokens {
            offset_y: 0.0,
            blur: 0.0,
            alpha: 0.0,
        },
        control: ControlMetrics::DEFAULT,
        focus_ring: FocusRing {
            width: 3.0,
            offset: 2.0,
            color: Color::rgba(1.0, 0.86, 0.18, 1.0),
        },
        typography: TypographyTokens::DEFAULT,
        disabled_opacity: 0.65,
    };

    /// 禁用态不透明度并夹到 0..=1。
    pub const fn disabled_alpha(self) -> f32 {
        if self.disabled_opacity < 0.0 {
            0.0
        } else if self.disabled_opacity > 1.0 {
            1.0
        } else {
            self.disabled_opacity
        }
    }
}

/// 主题变体。用于诊断与 System 模式解析。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeVariant {
    /// 暗色。
    Dark,
    /// 浅色。
    Light,
    /// 高对比暗色。
    HighContrast,
}

/// 应用请求的主题模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    /// 固定暗色。
    #[default]
    Dark,
    /// 固定浅色。
    Light,
    /// 高对比。
    HighContrast,
    /// 跟随系统（由调用方传入系统状态）。
    System,
}

/// 平台报告的当前系统主题状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemTheme {
    /// 系统当前是否为暗色。
    pub dark: bool,
    /// 系统是否启用高对比/强制对比模式。
    pub high_contrast: bool,
}

impl SystemTheme {
    /// 系统浅色。
    pub const LIGHT: Self = Self {
        dark: false,
        high_contrast: false,
    };
    /// 系统暗色。
    pub const DARK: Self = Self {
        dark: true,
        high_contrast: false,
    };
    /// 系统高对比。
    pub const HIGH_CONTRAST: Self = Self {
        dark: true,
        high_contrast: true,
    };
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
    tokens: ThemeTokens,
    variant: ThemeVariant,
}

impl Theme {
    /// 槽位数。新增角色必须落在这几个槽里，否则会被折叠到 panel。
    pub const SLOTS: usize = 8;

    /// 当前主题的完整设计令牌。
    pub const fn tokens(&self) -> &ThemeTokens {
        &self.tokens
    }

    /// 当前主题变体。
    pub const fn variant(&self) -> ThemeVariant {
        self.variant
    }

    /// 是否高对比主题。
    pub const fn is_high_contrast(&self) -> bool {
        matches!(self.variant, ThemeVariant::HighContrast)
    }

    /// 替换全部设计令牌（返回新主题，不修改原值）。
    pub const fn with_tokens(mut self, tokens: ThemeTokens) -> Self {
        self.tokens = tokens;
        self
    }

    /// 按角色/状态覆盖单个颜色槽位（返回新主题）。
    ///
    /// `State::Selected` 没有独立列，传入时忽略并保持派生语义；请覆盖
    /// `Normal` / `Pressed` 来影响选中态。
    pub fn with_role_style(mut self, role: Role, state: State, style: Style) -> Self {
        let Some(state_index) = state.table_index() else {
            return self;
        };
        let slot = self.slot_index(role);
        self.table[slot][state_index] = style;
        self
    }

    /// 按槽位下标覆盖单个状态样式；越界下标安全忽略。
    pub fn with_slot_style(mut self, slot: usize, state: State, style: Style) -> Self {
        let Some(state_index) = state.table_index() else {
            return self;
        };
        if let Some(row) = self.table.get_mut(slot) {
            row[state_index] = style;
        }
        self
    }

    /// 根据应用模式与系统状态解析出实际主题。
    pub const fn resolve(mode: ThemeMode, system: SystemTheme) -> Theme {
        match mode {
            ThemeMode::Dark => Theme::DARK,
            ThemeMode::Light => Theme::LIGHT,
            ThemeMode::HighContrast => Theme::HIGH_CONTRAST,
            ThemeMode::System => {
                if system.high_contrast {
                    Theme::HIGH_CONTRAST
                } else if system.dark {
                    Theme::DARK
                } else {
                    Theme::LIGHT
                }
            }
        }
    }

    /// 浅色主题别名（与模块级 [`LIGHT`] 等价）。
    pub const LIGHT: Theme = crate::theme::LIGHT;

    /// 高对比主题别名。
    pub const HIGH_CONTRAST: Theme = crate::theme::HIGH_CONTRAST;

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

    /// 语义角色到视觉槽位的固定别名。
    ///
    /// 常量表和运行期实例表必须共用这一份映射，避免两个入口对同一角色
    /// 给出不同槽位。返回 `None` 时再由槽位名表解析。
    const fn visual_alias(role: Role) -> Option<usize> {
        let name = role.0;
        if str_eq(name, "switch")
            || str_eq(name, "slider")
            || str_eq(name, "checkbox")
            || str_eq(name, "tab")
        {
            return Some(1); // button 槽
        }
        if str_eq(name, "alert") || str_eq(name, "group") || str_eq(name, "status") {
            return Some(0); // panel 槽
        }
        if str_eq(name, "table")
            || str_eq(name, "tree")
            || str_eq(name, "tree_item")
            || str_eq(name, "row")
            || str_eq(name, "cell")
            || str_eq(name, "grid_cell")
            || str_eq(name, "column_header")
        {
            return Some(4); // list 槽（表格/树一直用这个槽取色）
        }
        if str_eq(name, "combobox") {
            return Some(2); // text_input 槽（下拉框一直按输入框配色）
        }
        if str_eq(name, "number_input") || str_eq(name, "search_input") {
            return Some(2); // text_input 槽（数值框、搜索框与文本框共用配色）
        }
        if str_eq(name, "progress")
            || str_eq(name, "menu")
            || str_eq(name, "splitter")
            || str_eq(name, "tab_list")
            || str_eq(name, "tooltip")
        {
            return Some(0); // panel 槽
        }
        if str_eq(name, "radio_group") {
            return Some(1); // button 槽
        }
        if str_eq(name, "menu_bar") {
            return Some(4); // list 槽
        }
        if str_eq(name, "listbox") {
            return Some(4); // list 槽
        }
        if str_eq(name, "option") {
            return Some(6); // list_item 槽
        }
        None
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
        if let Some(slot) = Self::visual_alias(role) {
            return slot;
        }
        let name = role.0;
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
        if let Some(slot) = Self::visual_alias(role) {
            return slot;
        }
        let name = role.0;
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
                Style {
                    border: Color::rgba(0.40, 0.40, 0.40, 1.0),
                    ..Style::new(
                        Color::rgba(0.90, 0.92, 0.96, 1.0),
                        Color::rgba(0.13, 0.14, 0.18, 1.0),
                    )
                }
                .with_padding(Edges::symmetric(8.0, 4.0))
                .with_radius(4.0),
                Style {
                    border: Color::rgba(0.48, 0.52, 0.62, 1.0),
                    ..Style::new(
                        Color::rgba(0.96, 0.98, 1.0, 1.0),
                        Color::rgba(0.10, 0.11, 0.14, 1.0),
                    )
                }
                .with_padding(Edges::symmetric(8.0, 4.0))
                .with_radius(4.0),
                Style {
                    border: Color::rgba(0.22, 0.22, 0.24, 1.0),
                    ..Style::new(
                        Color::rgba(0.55, 0.56, 0.60, 1.0),
                        Color::rgba(0.08, 0.08, 0.10, 1.0),
                    )
                }
                .with_padding(Edges::symmetric(8.0, 4.0))
                .with_radius(4.0),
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
        tokens: ThemeTokens::DEFAULT,
        variant: ThemeVariant::Dark,
    };
}

/// 为整张样式表统一设置文本选区/光标色（`selection` 与 `caret` 不在
/// `Style::new` 的首参里，浅色主题需要覆盖暗色默认值）。
const fn with_text_selection(
    mut table: [[Style; State::COUNT]; Theme::SLOTS],
    selection: Color,
    caret: Color,
) -> [[Style; State::COUNT]; Theme::SLOTS] {
    let mut slot = 0;
    while slot < Theme::SLOTS {
        let mut state = 0;
        while state < State::COUNT {
            table[slot][state].selection = selection;
            table[slot][state].caret = caret;
            state += 1;
        }
        slot += 1;
    }
    table
}

/// 浅色主题：证明"换肤"是真的（组件不持有任何颜色）。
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
    table: with_text_selection(
        [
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
        Color::rgba(0.20, 0.45, 0.85, 0.32),
        Color::rgba(0.06, 0.15, 0.42, 1.0),
    ),
    tokens: ThemeTokens::DEFAULT,
    variant: ThemeVariant::Light,
};

/// 在高对比暗色主题下提亮前景与边框、压暗背景，并提高禁用态可读性。
const fn high_contrast_table() -> [[Style; State::COUNT]; Theme::SLOTS] {
    let mut table = Theme::DARK.table;
    let mut slot = 0;
    while slot < Theme::SLOTS {
        let mut state = 0;
        while state < State::COUNT {
            let mut style = table[slot][state];

            if style.fg.a > 0.0 {
                let floor = if state == 4 { 0.72 } else { 0.94 };
                style.fg = Color::rgba(
                    if style.fg.r < floor {
                        floor
                    } else {
                        style.fg.r
                    },
                    if style.fg.g < floor {
                        floor
                    } else {
                        style.fg.g
                    },
                    if style.fg.b < floor {
                        floor
                    } else {
                        style.fg.b
                    },
                    style.fg.a,
                );
            }

            if slot == 5 {
                // 滚动条滑块：使用高对比前景，而不是沿用暗色低对比滑块。
                let thumb = if state == 4 { 0.64 } else { 0.92 };
                style.bg = Color::rgba(thumb, thumb, thumb, style.bg.a);
            } else if style.bg.a > 0.0 {
                // 压暗表面并保留轻微层次差，避免背景色纹理干扰文字。
                let scale = if state == 4 { 0.55 } else { 0.35 };
                style.bg = Color::rgba(
                    style.bg.r * scale,
                    style.bg.g * scale,
                    style.bg.b * scale,
                    style.bg.a,
                );
            }

            if slot != 3 && slot != 5 && style.bg.a > 0.0 {
                let border = if state == 4 {
                    0.70
                } else if slot == 2 || state == 3 {
                    1.0
                } else {
                    0.86
                };
                style.border = Color::rgba(border, border, border, 1.0);
            }

            style.selection = Color::rgba(0.20, 0.46, 0.95, 1.0);
            style.caret = Color::rgba(1.0, 0.86, 0.18, 1.0);
            table[slot][state] = style;
            state += 1;
        }
        slot += 1;
    }
    table
}

/// 高对比暗色主题：更亮前景、更粗强调边框与更清晰的焦点环。
pub const HIGH_CONTRAST: Theme = Theme {
    slots: Theme::DARK.slots,
    table: high_contrast_table(),
    tokens: ThemeTokens::HIGH_CONTRAST,
    variant: ThemeVariant::HighContrast,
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

    #[test]
    fn search_input_uses_text_input_slot_but_keeps_its_own_role() {
        assert_eq!(Theme::slot(Role::SEARCH_INPUT), 2);
        assert_eq!(Theme::DARK.slot_index(Role::SEARCH_INPUT), 2);
        assert_eq!(
            Theme::DARK.style(Role::SEARCH_INPUT, State::Normal),
            Theme::DARK.style(Role::TEXT_INPUT, State::Normal)
        );
        assert_ne!(Role::SEARCH_INPUT, Role::TEXT_INPUT);
        assert!(Role::SEARCH_INPUT.is_text_editing());
    }

    #[test]
    fn const_and_instance_slot_mapping_agree_for_all_semantic_aliases() {
        let roles = [
            Role::SWITCH,
            Role::SLIDER,
            Role::CHECKBOX,
            Role::TAB,
            Role::ALERT,
            Role::GROUP,
            Role::STATUS,
            Role::TABLE,
            Role::TREE,
            Role::TREE_ITEM,
            Role::ROW,
            Role::CELL,
            Role::GRID_CELL,
            Role::COLUMN_HEADER,
            Role::COMBOBOX,
            Role::NUMBER_INPUT,
            Role::SEARCH_INPUT,
            Role::PROGRESS,
            Role::MENU,
            Role::SPLITTER,
            Role::TAB_LIST,
            Role::TOOLTIP,
            Role::RADIO_GROUP,
            Role::MENU_BAR,
            Role::LISTBOX,
            Role::OPTION,
        ];
        for role in roles {
            assert_eq!(
                Theme::slot(role),
                Theme::DARK.slot_index(role),
                "编译期与运行期槽位映射分叉：{}",
                role.0
            );
        }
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

    #[test]
    fn theme_variants_and_tokens_match_constants() {
        assert_eq!(Theme::DARK.variant(), ThemeVariant::Dark);
        assert_eq!(LIGHT.variant(), ThemeVariant::Light);
        assert_eq!(HIGH_CONTRAST.variant(), ThemeVariant::HighContrast);
        assert_eq!(Theme::DARK.tokens(), &ThemeTokens::DEFAULT);
        assert_eq!(Theme::LIGHT.tokens(), &ThemeTokens::DEFAULT);
        assert_eq!(Theme::HIGH_CONTRAST.tokens(), &ThemeTokens::HIGH_CONTRAST);
        assert!(!Theme::DARK.is_high_contrast());
        assert!(!Theme::LIGHT.is_high_contrast());
        assert!(Theme::HIGH_CONTRAST.is_high_contrast());
    }

    #[test]
    fn with_role_style_and_tokens_return_modified_copies() {
        let custom = Style::new(
            Color::rgba(0.1, 0.2, 0.3, 1.0),
            Color::rgba(0.9, 0.8, 0.7, 1.0),
        );
        let original = Theme::DARK.style(Role::BUTTON, State::Hovered);
        let themed = Theme::DARK.with_role_style(Role::BUTTON, State::Hovered, custom);

        assert_eq!(
            themed.style(Role::BUTTON, State::Hovered),
            custom,
            "覆盖后的角色/状态必须命中自定义样式"
        );
        assert_eq!(
            Theme::DARK.style(Role::BUTTON, State::Hovered),
            original,
            "原主题不可被修改"
        );

        let selected_before = Theme::DARK.style(Role::BUTTON, State::Selected);
        let ignored = Theme::DARK.with_role_style(Role::BUTTON, State::Selected, custom);
        assert_eq!(
            ignored.style(Role::BUTTON, State::Selected),
            selected_before,
            "Selected 是派生列，覆盖必须被忽略"
        );

        let mut tokens = ThemeTokens::DEFAULT;
        tokens.disabled_opacity = 2.5;
        let retuned = Theme::DARK.with_tokens(tokens);
        assert_eq!(retuned.tokens().disabled_opacity, 2.5);
        assert_eq!(retuned.tokens().disabled_alpha(), 1.0);
        tokens.disabled_opacity = -1.0;
        assert_eq!(tokens.disabled_alpha(), 0.0);
        assert_eq!(Theme::DARK.tokens(), &ThemeTokens::DEFAULT);
    }

    #[test]
    fn with_slot_style_ignores_out_of_bounds_slot() {
        let custom = Style::new(Color::WHITE, Color::BLACK);
        let themed = Theme::DARK.with_slot_style(Theme::SLOTS, State::Normal, custom);
        assert_eq!(themed, Theme::DARK);
    }

    #[test]
    fn resolve_supports_fixed_and_system_modes() {
        assert_eq!(
            Theme::resolve(ThemeMode::Dark, SystemTheme::LIGHT).variant(),
            ThemeVariant::Dark
        );
        assert_eq!(
            Theme::resolve(ThemeMode::Light, SystemTheme::DARK).variant(),
            ThemeVariant::Light
        );
        assert_eq!(
            Theme::resolve(ThemeMode::HighContrast, SystemTheme::LIGHT).variant(),
            ThemeVariant::HighContrast
        );
        assert_eq!(
            Theme::resolve(ThemeMode::System, SystemTheme::LIGHT).variant(),
            ThemeVariant::Light
        );
        assert_eq!(
            Theme::resolve(ThemeMode::System, SystemTheme::DARK).variant(),
            ThemeVariant::Dark
        );
        assert_eq!(
            Theme::resolve(ThemeMode::System, SystemTheme::HIGH_CONTRAST).variant(),
            ThemeVariant::HighContrast
        );
    }

    fn relative_luminance(color: Color) -> f32 {
        0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
    }

    fn contrast_ratio(a: Color, b: Color) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (light, dark) = if la >= lb { (la, lb) } else { (lb, la) };
        (light + 0.05) / (dark + 0.05)
    }

    #[test]
    fn high_contrast_improves_text_and_disabled_readability() {
        for state in [State::Normal, State::Hovered, State::Disabled] {
            let normal = Theme::DARK.style(Role::PANEL, state);
            let high = Theme::HIGH_CONTRAST.style(Role::PANEL, state);
            assert!(
                contrast_ratio(high.fg, high.bg) > contrast_ratio(normal.fg, normal.bg),
                "高对比主题必须提高 {:?} 状态的前景/背景对比度",
                state
            );
        }

        let disabled_dark = Theme::DARK.style(Role::BUTTON, State::Disabled).fg;
        let disabled_high = Theme::HIGH_CONTRAST.style(Role::BUTTON, State::Disabled).fg;
        assert!(
            relative_luminance(disabled_high) > relative_luminance(disabled_dark),
            "高对比主题必须提高禁用态文字亮度"
        );
        assert_eq!(
            Theme::HIGH_CONTRAST
                .tokens()
                .focus_ring
                .width
                .partial_cmp(&Theme::DARK.tokens().focus_ring.width),
            Some(std::cmp::Ordering::Greater),
            "高对比主题必须使用更宽的焦点环"
        );
    }

    #[test]
    fn text_selection_and_caret_are_theme_specific_and_readable() {
        let dark = Theme::DARK.style(Role::TEXT_INPUT, State::Normal);
        let light = LIGHT.style(Role::TEXT_INPUT, State::Normal);
        let high = HIGH_CONTRAST.style(Role::TEXT_INPUT, State::Focused);

        assert_ne!(
            dark.selection, light.selection,
            "浅色主题必须覆盖暗色默认选区色"
        );
        assert_ne!(
            dark.caret, light.caret,
            "浅色主题不能沿用近白色光标（在浅底上不可见）"
        );
        assert!(
            contrast_ratio(light.caret, light.bg) >= 4.5,
            "浅色光标对输入框背景对比度不足：{} vs {}",
            light.caret.r,
            light.bg.r
        );
        assert!(
            contrast_ratio(dark.caret, dark.bg) >= 4.5,
            "暗色光标对输入框背景对比度不足"
        );
        assert!(
            contrast_ratio(high.caret, high.bg) >= 4.5,
            "高对比光标对输入框背景对比度不足"
        );

        let custom = Style {
            selection: Color::rgba(0.1, 0.2, 0.3, 0.5),
            caret: Color::rgba(0.4, 0.5, 0.6, 1.0),
            ..light
        };
        let themed = Theme::LIGHT.with_role_style(Role::TEXT_INPUT, State::Normal, custom);
        assert_eq!(
            themed.style(Role::TEXT_INPUT, State::Normal).selection,
            custom.selection
        );
        assert_eq!(
            themed.style(Role::TEXT_INPUT, State::Normal).caret,
            custom.caret
        );
    }
}
