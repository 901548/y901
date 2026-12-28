//! 通用虚拟列表：**只管滚动、可见区间、虚拟化裁剪**，不规定行长什么样。
//!
//! ```text
//! let list = ListView::new("log", 20.0)
//!     .len(entries.len())
//!     .painter(move |index, rect, ctx| {
//!         ctx.draw_text(Pos::new(rect.x + 8.0, rect.y + 2.0), &entries[index], &style);
//!     });
//! ```
//!
//! 为什么不存数据：早期的 `ListView` 存 `RowData { cells, icon }`，
//! 那是"文件表格"这一个业务的形状。聊天气泡、图片流、日志行
//! 都装不进去。现在框架只提供"**第 i 行在这个矩形里，你自己画**"。
//! 例外是 [`ListView::from_strings`] 便利构造：它保存用于默认文本行的字符串，
//! 以便在 opt-in `.typography(...)` 下走 styled 绘制；设置 `painter` 会覆盖它。
//!
//! 多选：`.multi_select(true)` 开启后，指针支持 `Ctrl+单击` 切换、
//! `Shift+单击` 选择锚点范围、`Ctrl+Shift+单击` 追加范围；键盘支持
//! `Space` 切换活动行、`Ctrl+A` 全选、`Shift+方向键/Home/End/PageUp/PageDown`
//! 扩展范围。集合用 `selected_indices()` / `is_selected()` / `selection_len()`
//! 读取，变化回调是 `on_selection_changed`。
//!
//! 过滤：应用先用 `set_visible_rows()` / `set_row_visible()` 告诉框架哪些
//! **数据下标**需要显示；列表只重排显示位置，不改业务数据。选中集合始终保存
//! 数据下标，过滤隐藏行会被自动清空。`data_index_at()` / `display_index_of()`
//! 提供显示位置与数据下标之间的换算。

use std::collections::BTreeSet;

use y901_ui::{
    Constraints, EventCtx, EventPhase, EventResult, FlexItem, FontGeneration, InputKind, Modifiers,
    Pos, Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle,
    UiEvent, Widget,
};

use crate::scroll::Scrollbar;

/// 行绘制回调：`(index, rect, ctx)`。
///
/// 框架已经把 `ctx` 裁剪到可见区，回调里只需直接画。
pub type RowPainter = Box<dyn FnMut(usize, Rect, &mut dyn RenderCtx)>;

/// 选择集合变化回调的内部存储类型。
type SelectionChanged = Box<dyn FnMut(Option<usize>, Vec<usize>)>;

/// 滚动条槽宽。
///
/// 主题没有独立的 scrollbar thickness 令牌；用最小间距与小圆角组合出 6px
/// 默认槽宽，并随紧凑密度和 DPI 一起缩放。默认值保持历史几何不变。
fn scrollbar_width(tokens: y901_ui::theme::ThemeTokens, scale: f32) -> f32 {
    let logical =
        (tokens.spacing.xs.max(0.0) + tokens.radius.sm.max(0.0)).max(tokens.border.width.max(0.0));
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    (logical * scale).max(scale)
}

fn normalize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// 虚拟化列表（数据由回调提供）。
pub struct ListView {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称。
    label: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    row_height: f32,
    /// 总行数（由调用方告知，框架不存数据）。
    len: usize,
    /// 行过滤掩码（按数据下标）；`None` = 全部可见。
    row_filter: Option<Vec<bool>>,
    /// 显示顺序：显示下标 -> 数据下标，只含可见行且按数据下标升序。
    order: Vec<usize>,
    /// 当前可见行数（`order` 的缓存）。
    visible_count: usize,
    offset: f32,
    viewport: Rect,
    inner: Rect,
    item: FlexItem,
    show_bar: bool,
    bar: Scrollbar,
    arranged_rows: usize,
    selected: Option<usize>,
    /// 多选集合（数据下标；过滤不会改变集合里的行标识）。
    selection: BTreeSet<usize>,
    /// Shift 范围选择的锚点。
    anchor: Option<usize>,
    /// 是否允许一次选择多行。
    multi_select: bool,
    /// 禁用后拒绝全部输入，并从 Tab 顺序和可执行无障碍动作中退出。
    disabled: bool,
    /// 是否持有键盘焦点（由 `UiEvent::Focus` 镜像）。
    focused: bool,
    /// 焦点环是否可见：键盘/程序化聚焦为 true，指针聚焦为 false。
    focus_visible: bool,
    hovered: Option<usize>,
    on_select: Option<Box<dyn FnMut(usize)>>,
    /// 选择集合变化回调：`(活动行, 完整集合)`。活动行可以不在集合里
    /// （Ctrl+单击取消选择后焦点仍留在该行）。
    on_selection_changed: Option<SelectionChanged>,
    /// 用户交互改变选择后发出的命令
    /// （args = {"row": 最近交互行, "rows": [已选行，升序], "selected_count": 已选行数}）。
    select_command: Option<y901_ui::Command>,
    stick_to_bottom: bool,
    stick_armed: bool,
    painter: Option<RowPainter>,
    /// 行可访问名称提供者（可选）。
    ///
    /// `ListView` 自己不存数据，无法从 painter 回调反推文本；但虚拟行进入
    /// 无障碍树时必须有一个名字，否则读屏器只能报“列表项”，说不出是哪一项。
    row_labeler: Option<Box<dyn Fn(usize) -> String>>,
    /// 动态行高（可选）；未设置时用 `row_height`。
    row_height_provider: Option<Box<dyn Fn(usize) -> f32>>,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径与行高。
    typography: Option<TypographyStyle>,
    /// `from_strings` 保存的默认文本行数据；设置 `painter` 时清空。
    strings: Option<Vec<String>>,
    /// opt-in Typography 下每行至少容纳的 styled 行高（含 4px 余量）。
    styled_min_row_h: f32,
    /// 最近一次同步 styled 行几何时使用的缩放。
    layout_scale: f32,
    /// 最近一次同步 styled 行高时消费的字体 generation。
    layout_generation: Option<FontGeneration>,
    /// 行顶部累加高度（长度 `len + 1`）；用于 O(log n) 查行。
    prefix: Vec<f32>,
    /// `prefix` 是否已失效（len/提供者变了）。
    prefix_dirty: bool,
}

/// 虚拟化列表的语义别名。
///
/// 与 [`ListView`] 完全等价：只渲染可见行窗口，不持有业务数据。
pub type VirtualizedList = ListView;

/// 面向普通数据行的虚拟列表别名。
///
/// 与 [`VirtualizedList`] 指向同一个 [`ListView`]；保留两个名称用于区分
/// “按行虚拟化”和通用虚拟化容器的语义入口，不引入第二套实现。
pub type VirtualList = ListView;

impl ListView {
    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 语义里曾经把内部 id（和行数）拼进名字，读屏器会把实现细节念出来。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 禁用列表（构建器版）。
    ///
    /// 禁用列表保留内容与当前选择用于展示，但拒绝键盘、指针、滚轮和无障碍
    /// 动作，不再参与 Tab 顺序，并用主题的 `disabled_opacity` 统一弱化绘制。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.apply_disabled(disabled);
        self
    }

    /// 运行时切换禁用状态。
    ///
    /// 返回状态是否真的变化。变为禁用时会立即清除悬停、焦点环与滚动条拖拽
    /// 的瞬时状态；选择集合和滚动偏移保持不变。调用方仍应触发一次布局，让
    /// `UiTree` 撤销既有焦点与指针捕获并刷新结构索引。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.apply_disabled(disabled);
        true
    }

    fn apply_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.hovered = None;
            self.bar.dragging = false;
        }
    }

    /// 新建空列表。
    ///
    /// 输入：`id`（树内唯一；滚动条 id 为 `{id}.bar`）、`row_height`（像素，最小 1）。
    /// 返回：未设行数/回调的实例。副作用：无。
    pub fn new(id: impl Into<String>, row_height: f32) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            bar: Scrollbar::new(format!("{id}.bar"), id.clone()),
            label: String::new(),
            id,
            key,
            row_height: row_height.max(1.0),
            len: 0,
            row_filter: None,
            order: Vec::new(),
            visible_count: 0,
            offset: 0.0,
            viewport: Rect::ZERO,
            inner: Rect::ZERO,
            item: FlexItem::default(),
            show_bar: false,
            arranged_rows: 0,
            selected: None,
            selection: BTreeSet::new(),
            anchor: None,
            multi_select: false,
            disabled: false,
            focused: false,
            focus_visible: false,
            hovered: None,
            on_select: None,
            on_selection_changed: None,
            select_command: None,
            stick_to_bottom: false,
            stick_armed: false,
            painter: None,
            row_labeler: None,
            row_height_provider: None,
            typography: None,
            strings: None,
            styled_min_row_h: 0.0,
            layout_scale: 1.0,
            layout_generation: None,
            prefix: vec![0.0],
            prefix_dirty: true,
        }
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 设置后：`from_strings` 文本行走 styled 度量/绘制 hook，行高至少为 styled
    /// 行高加 4px 余量；自定义 `painter` 仍自行绘制，但行几何同样按 styled 行高
    /// 增高。未设置时保持 legacy 行高与文本路径不变。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self.prefix_dirty = true;
        self
    }

    /// 设置动态行高提供者（例：聊天气泡高低不一）。
    ///
    /// 输入：`provider(index) -> 像素高度`。传入 `None` 或不调用就用固定 `row_height`。
    /// 副作用：作废高度缓存（下次 `measure`/`arrange` 重算前缀和）。
    pub fn set_row_height_provider(&mut self, provider: impl Fn(usize) -> f32 + 'static) {
        self.row_height_provider = Some(Box::new(provider));
        self.prefix_dirty = true;
    }

    /// 清除动态行高，回到固定行高。
    pub fn clear_row_height_provider(&mut self) {
        self.row_height_provider = None;
        self.prefix_dirty = true;
    }

    /// 第 `index` 行的高度（动态提供者优先，否则固定值）。
    ///
    /// opt-in Typography 下不低于 styled 行高加 4px 余量；返回：至少 1。
    pub fn row_height_at(&self, index: usize) -> f32 {
        let base = match &self.row_height_provider {
            Some(p) => p(index).max(1.0),
            None => self.row_height,
        };
        base.max(self.styled_min_row_h)
    }

    /// 让 styled 行几何始终与当前度量身份一致。
    ///
    /// `measure` / `arrange` 之后可能只发生 DPI 或字体 generation 变化，而下一帧
    /// 直接进入 `render`；若不重算 styled 最小行高，行矩形、命中与文字会混用两套
    /// 几何。未设置 typography 时保持 legacy 行高不变。
    fn sync_typography_metrics(&mut self, metrics: &dyn TextMetrics) -> bool {
        let Some(typography) = self.typography.as_ref() else {
            return false;
        };
        let scale = normalize_scale(metrics.scale());
        let generation = metrics.font_generation();
        let mut changed = false;
        if self.layout_generation != Some(generation)
            || (self.layout_scale - scale).abs() > f32::EPSILON
        {
            let line_h = metrics.line_height_styled(typography);
            let line_h = if line_h.is_finite() {
                line_h.max(0.0)
            } else {
                0.0
            };
            let min_row_h = if line_h > 0.0 {
                line_h + 4.0 * scale
            } else {
                0.0
            };
            if (self.styled_min_row_h - min_row_h).abs() > f32::EPSILON {
                self.styled_min_row_h = min_row_h;
                self.prefix_dirty = true;
            }
            self.layout_scale = scale;
            self.layout_generation = Some(generation);
            changed = true;
        }
        if self.prefix_dirty {
            self.ensure_prefix();
            self.offset = self.offset.clamp(0.0, self.max_offset());
            changed = true;
        }
        changed
    }

    /// 按当前视口与行高重建内部区域、滚动条和可见行数。
    fn relayout_scroll_geometry(&mut self, m: &dyn TextMetrics) {
        let rect = self.viewport;
        self.show_bar = self.content_height() > rect.h;
        let bar_w = if self.show_bar {
            scrollbar_width(m.theme_tokens(), m.scale())
        } else {
            0.0
        };
        self.inner = Rect::new(rect.x, rect.y, (rect.w - bar_w).max(0.0), rect.h);
        self.offset = self.offset.clamp(0.0, self.max_offset());
        if self.stick_armed {
            self.offset = self.max_offset();
        }
        self.arranged_rows = self.visible_range().len();

        self.bar.set_scale(m.scale());
        self.bar.arrange_at(
            Rect::new(rect.right() - bar_w, rect.y, bar_w, rect.h),
            if self.content_height() > 0.0 {
                (rect.h / self.content_height()).min(1.0)
            } else {
                1.0
            },
            if self.max_offset() > 0.0 {
                self.offset / self.max_offset()
            } else {
                0.0
            },
            self.show_bar,
        );
    }

    /// 重算显示顺序与前缀和（`prefix` 长度 `visible_count + 1`）。
    ///
    /// `order` 只含可见行，按数据下标升序；没有过滤时就是 `0..len`。
    fn ensure_prefix(&mut self) {
        if !self.prefix_dirty
            && self.prefix.len() == self.visible_count + 1
            && self.order.len() == self.visible_count
        {
            return;
        }
        self.order.clear();
        self.order.reserve(self.visible_count);
        match &self.row_filter {
            Some(mask) => {
                for (row, visible) in mask.iter().copied().enumerate().take(self.len) {
                    if visible {
                        self.order.push(row);
                    }
                }
            }
            None => self.order.extend(0..self.len),
        }
        self.visible_count = self.order.len();

        self.prefix.clear();
        self.prefix.reserve(self.visible_count + 1);
        let mut acc = 0.0;
        self.prefix.push(0.0);
        for display in 0..self.visible_count {
            let row = self.order[display];
            acc += self.row_height_at(row);
            self.prefix.push(acc);
        }
        self.prefix_dirty = false;
    }

    /// 数据下标在显示顺序中的位置；隐藏行或越界返回 `None`。
    ///
    /// 只读版本依赖 `order` 已经由布局/过滤更新；不会触发重算。
    fn display_of(&self, row: usize) -> Option<usize> {
        if !self.row_visible(row) || self.order.len() != self.visible_count {
            return None;
        }
        if self.row_filter.is_none() && self.order.len() == self.len {
            return (row < self.len).then_some(row);
        }
        self.order.binary_search(&row).ok()
    }

    /// 第 `row` 个数据行顶部相对于内容顶部的偏移。
    fn row_top(&self, row: usize) -> f32 {
        match self.display_of(row) {
            Some(display) => self.prefix.get(display).copied().unwrap_or(0.0),
            None => self.prefix.last().copied().unwrap_or(0.0),
        }
    }

    /// 用二分搜索把"内容坐标 y"换成数据下标。
    ///
    /// 返回：`None` = 超出内容范围。
    fn index_at_content_y(&self, y: f32) -> Option<usize> {
        if y < 0.0 || self.visible_count == 0 {
            return None;
        }
        let total = self.prefix.last().copied().unwrap_or(0.0);
        if y >= total {
            return None;
        }
        // 找第一个 prefix[i+1] > y 的 i
        let mut lo = 0usize;
        let mut hi = self.visible_count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.prefix[mid + 1] <= y {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        self.order.get(lo).copied()
    }

    /// 设置总行数（构建器版）。
    pub fn len(mut self, n: usize) -> Self {
        self.len = n;
        self.row_filter = None;
        self.order.clear();
        self.visible_count = n;
        self.prefix_dirty = true;
        self
    }

    /// 设置总行数（运行时版）。
    pub fn set_len(&mut self, n: usize) -> bool {
        if self.len == n {
            return false;
        }
        self.len = n;
        // `set_len` 表示调用方换了一份数据；旧过滤掩码的行下标记已无法信任。
        // 需要继续过滤时在设置新长度后重新调用 `set_visible_rows()`。
        self.row_filter = None;
        self.visible_count = n;
        self.prefix_dirty = true;
        self.ensure_prefix();
        // 选中项、集合与锚点都必须夹进新长度：否则 `selected_index()` 报一个
        // 不存在的行，语义面与 `state("selected", …)` 一起说谎，
        // `invalidate_row` 静默无效。
        self.normalize_selection();
        self.offset = self.offset.clamp(0.0, self.max_offset());
        if self.stick_armed {
            self.offset = self.max_offset();
        }
        true
    }

    /// 设置可见数据行集合（程序化过滤）。
    ///
    /// - 传入的是**数据下标**，不是显示位置；
    /// - 空集合表示全部隐藏；
    /// - 任一越界或重复下标会整次拒绝，现有过滤保持不变；
    /// - 传入全部行等价于 [`ListView::show_all_rows`]；
    /// - 过滤变化会清空被隐藏的选中行 / 锚点 / 悬停行，并把滚动位置归零。
    pub fn set_visible_rows(&mut self, rows: impl IntoIterator<Item = usize>) -> bool {
        let mut mask = vec![false; self.len];
        for row in rows {
            if row >= self.len || mask[row] {
                return false;
            }
            mask[row] = true;
        }
        self.apply_row_filter(Self::normalized_row_filter(mask))
    }

    /// 当前可见数据下标，按显示顺序排列；无过滤时就是 `0..len`。
    pub fn visible_indices(&mut self) -> &[usize] {
        self.ensure_prefix();
        &self.order
    }

    /// 第 `display` 个显示行对应的数据下标；越界返回 `None`。
    pub fn data_index_at(&mut self, display: usize) -> Option<usize> {
        self.ensure_prefix();
        self.order.get(display).copied()
    }

    /// 数据下标在当前显示顺序中的位置；隐藏行或越界返回 `None`。
    pub fn display_index_of(&mut self, data_index: usize) -> Option<usize> {
        if !self.row_visible(data_index) {
            return None;
        }
        self.ensure_prefix();
        if self.row_filter.is_none() {
            return Some(data_index);
        }
        self.order.binary_search(&data_index).ok()
    }

    /// 设置单个数据行的可见性；越界或状态未变化时返回 `false`。
    pub fn set_row_visible(&mut self, row: usize, visible: bool) -> bool {
        if row >= self.len || self.row_visible(row) == visible {
            return false;
        }
        let mut mask = match &self.row_filter {
            Some(mask) => mask.clone(),
            None => vec![true; self.len],
        };
        mask[row] = visible;
        self.apply_row_filter(Self::normalized_row_filter(mask))
    }

    /// 清除行过滤，恢复全部数据行可见。
    pub fn show_all_rows(&mut self) -> bool {
        self.apply_row_filter(None)
    }

    /// 当前是否启用了行过滤。
    pub fn row_filter_active(&self) -> bool {
        self.row_filter.is_some()
    }

    /// 某个数据行当前是否可见；越界返回 `false`。
    pub fn row_visible(&self, row: usize) -> bool {
        row < self.len
            && self
                .row_filter
                .as_ref()
                .is_none_or(|mask| mask.get(row).copied().unwrap_or(false))
    }

    /// 当前可见行数（受行过滤影响）。
    pub fn visible_len(&self) -> usize {
        self.visible_count
    }

    /// 全部可见的掩码归一化为 `None`，避免“名义上过滤、实际全显示”的状态
    /// 让语义树与调试工具误以为用户正在筛选。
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
            None => self.len,
        };
        self.prefix_dirty = true;
        self.ensure_prefix();
        self.offset = 0.0;
        if self.stick_armed {
            self.offset = self.max_offset();
        }
        if self.hovered.is_some_and(|row| !self.row_visible(row)) {
            self.hovered = None;
        }
        self.normalize_selection();
        true
    }

    /// 设置行绘制回调（构建器版）。
    pub fn painter(mut self, f: impl FnMut(usize, Rect, &mut dyn RenderCtx) + 'static) -> Self {
        self.painter = Some(Box::new(f));
        self.strings = None;
        self
    }

    /// 设置**行可访问名称**提供者（构建器版）。
    ///
    /// 输入：`labeler(index) -> 文本`。`ListView` 仍不拥有业务数据；这个回调只用于
    /// 把当前可见虚拟行映射成读屏器可播报的名字。为空时回退为“第 N 项”。
    ///
    /// 为什么需要：画出来的行不是真实 widget，若没有名字，
    /// `aria-activedescendant` 虽能移动，用户却只听到“列表项”而不知道内容。
    pub fn row_labeler(mut self, labeler: impl Fn(usize) -> String + 'static) -> Self {
        self.row_labeler = Some(Box::new(labeler));
        self
    }

    /// 设置行绘制回调（运行时版）。
    pub fn set_painter(
        &mut self,
        f: impl FnMut(usize, Rect, &mut dyn RenderCtx) + 'static,
    ) -> bool {
        self.painter = Some(Box::new(f));
        self.strings = None;
        true
    }

    /// 便利构造：纯文本行（每行居左画一行字）。
    ///
    /// 文本保存在 `ListView` 的私有字段里，仅用于默认文本行的 legacy / styled
    /// 绘制；调用 `.painter(...)` 会用应用回调覆盖该默认文本路径。
    pub fn from_strings(id: impl Into<String>, items: Vec<String>) -> Self {
        let mut list = Self::new(id, 20.0).len(items.len());
        list.strings = Some(items);
        list
    }

    /// 开启/关闭粘底（日志/聊天场景）。
    pub fn set_stick_to_bottom(&mut self, on: bool) -> bool {
        self.stick_to_bottom = on;
        self.stick_armed = on;
        if on {
            self.offset = self.max_offset();
        }
        true
    }

    /// 构建期开启粘底。
    pub fn stick_to_bottom(mut self, on: bool) -> Self {
        self.stick_to_bottom = on;
        self.stick_armed = on;
        self
    }

    /// 是否已在底部（容差 0.5px）。
    pub fn is_at_bottom(&self) -> bool {
        self.offset >= self.max_offset() - 0.5
    }

    /// 滚到底部并重新激活粘底。
    pub fn scroll_to_end(&mut self) {
        self.stick_armed = true;
        self.offset = self.max_offset();
    }

    /// 滚到指定行（尽量让它在可见区顶部）。
    pub fn scroll_to_row(&mut self, index: usize) -> bool {
        if !self.row_visible(index) {
            return false;
        }
        let target = self.row_top(index).min(self.max_offset()).max(0.0);
        if (self.offset - target).abs() < 0.01 {
            return false;
        }
        self.set_offset(target);
        true
    }

    /// 某行在滚动内容中的完整屏幕矩形（不裁到可见区）。
    ///
    /// 绘制回调与无障碍虚拟行需要完整行矩形，真正的可视裁剪由
    /// `render` 的 `push_clip(self.inner)` / 树级 clip 完成；否则部分露出的
    /// 行会被压成半高，内容布局随之跳变。
    fn full_row_rect(&self, index: usize) -> Option<Rect> {
        if !self.row_visible(index) {
            return None;
        }
        let y = self.inner.y + self.row_top(index) - self.offset;
        let h = self.row_height_at(index);
        Some(Rect::new(self.inner.x, y, self.inner.w, h))
    }

    /// 某行当前的屏幕矩形（已裁到可见区；不可见返回 `None`）。
    ///
    /// 用于配合 `UiTree::invalidate_rect()` 做**单行**标脏。
    pub fn row_rect(&self, index: usize) -> Option<Rect> {
        let visible = self.full_row_rect(index)?.intersect(self.inner);
        (!visible.is_empty()).then_some(visible)
    }

    /// 单行标脏矩形（已裁到可见区）。
    pub fn invalidate_row(&self, index: usize) -> Option<Rect> {
        self.row_rect(index)
    }

    /// 当前可见的**显示区间** `[start, end)`。
    ///
    /// 过滤开启后显示下标不再等于数据下标；用 [`ListView::data_index_at`]
    /// 换算成需要绘制/读取的数据行。
    pub fn visible_range(&self) -> std::ops::Range<usize> {
        if self.visible_count == 0
            || self.inner.h <= 0.0
            || self.prefix.len() != self.visible_count + 1
            || self.order.len() != self.visible_count
        {
            return 0..0;
        }
        let Some(first) = self.index_at_content_y(self.offset.max(0.0)) else {
            // 偏移落在内容之外（空列表/越界）
            return 0..0;
        };
        let bottom = self.offset + self.inner.h;
        // `index_at_content_y` 返回数据下标；二分回显示位置用于区间推进。
        let first_display = self
            .order
            .binary_search(&first)
            .unwrap_or_else(|_| first.min(self.visible_count.saturating_sub(1)));
        let mut end = first_display;
        while end < self.visible_count && self.prefix[end] < bottom {
            end += 1;
        }
        first_display..end
    }

    /// 设置迪归属的 flex 参数。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 设置选中行（构建器版）。
    ///
    /// 这是**单选**入口：会把选择集合收缩到这一行。
    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.selected = index;
        self.selection = index.into_iter().collect();
        self.anchor = index;
        self
    }

    /// 选中回调（应用层自己决定含义）。
    ///
    /// 只报**活动行**。多选时完整集合请用 [`ListView::on_selection_changed`]。
    pub fn on_row_selected(mut self, f: impl FnMut(usize) + 'static) -> Self {
        self.on_select = Some(Box::new(f));
        self
    }

    /// 选择集合变化回调：`(活动行, 完整集合)`。
    ///
    /// 指针选择、`Space`、`Ctrl+A` 与 `Shift` 范围扩展都会触发；纯键盘上下移动
    /// 也会触发（集合随活动行替换）。`select` / `select_many` 等程序化调用
    /// 不触发回调，避免应用在初始化时收到伪事件。
    pub fn on_selection_changed(
        mut self,
        f: impl FnMut(Option<usize>, Vec<usize>) + 'static,
    ) -> Self {
        self.on_selection_changed = Some(Box::new(f));
        self
    }

    /// 设置用户交互改变选择后的命令。
    ///
    /// `args` 为
    /// `{"row": 最近一次交互行, "rows": [全部已选行，升序], "selected_count": 已选行数}`。
    /// 所有下标都是数据下标，不受行过滤或显示顺序影响；无活动行时 `row` 为 0。
    /// 点击、键盘与无障碍选择都会触发；[`ListView::selected`]、[`ListView::select`]
    /// 与 [`ListView::select_many`] 等程序化入口不会发命令。
    pub fn select_command(mut self, cmd: y901_ui::Command) -> Self {
        self.select_command = Some(cmd);
        self
    }

    /// 当前活动行（多选模式下它可能不在选择集合里）。
    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    /// 以编程方式单选一行；越界会被忽略并清空选择。
    ///
    /// 与 [`ListView::select_many`] 不同，本方法始终是单选语义；多选模式下
    /// 也会清掉其它已选行。返回选择是否真的变化。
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

    /// 开启/关闭多选（构建器版）。
    pub fn multi_select(mut self, enabled: bool) -> Self {
        self.set_multi_select(enabled);
        self
    }

    /// 开启/关闭多选；返回状态是否真的变化。
    ///
    /// 关闭多选时选择集合收缩为当前活动行，避免留下用户看不见的多选状态。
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
        true
    }

    /// 当前是否处于多选模式。
    pub fn is_multi_select(&self) -> bool {
        self.multi_select
    }

    /// Shift 范围选择的锚点。
    pub fn anchor_index(&self) -> Option<usize> {
        self.anchor
    }

    /// 全部已选行（升序）。
    pub fn selected_indices(&self) -> Vec<usize> {
        self.selection.iter().copied().collect()
    }

    /// 某行是否在当前选择集合里。
    pub fn is_selected(&self, index: usize) -> bool {
        self.selection.contains(&index)
    }

    /// 已选行数量。
    pub fn selection_len(&self) -> usize {
        self.selection.len()
    }

    /// 用一组行下标替换选择集合。
    ///
    /// - 空集合等价于 [`ListView::clear_selection`]；
    /// - 任一越界或当前不可见的下标会整次拒绝，现有选择保持不变；
    /// - 重复下标会被忽略；
    /// - 单选模式下传入多于一行同样整次拒绝；
    /// - 活动行优先保持当前活动行，否则取集合中的最小下标。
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
        self.ensure_prefix();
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

    /// 解析合成行 id（`<id>#item<index>`）。
    fn virtual_row(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#item")?
            .parse()
            .ok()
    }

    fn row_is_exported(&self, row: usize) -> bool {
        let Some(display) = self.display_of(row) else {
            return false;
        };
        self.visible_range().contains(&display) && self.full_row_rect(row).is_some()
    }

    /// 当前滚动偏移（像素）。
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// 本次布局中参与绘制的可见行数。
    pub fn arranged_rows(&self) -> usize {
        self.arranged_rows
    }

    /// 内容总高度（解析值）。
    pub fn content_height(&self) -> f32 {
        if self.prefix.len() == self.visible_count + 1 && self.order.len() == self.visible_count {
            self.prefix.last().copied().unwrap_or(0.0)
        } else if let Some(p) = &self.row_height_provider {
            if self.order.len() == self.visible_count {
                self.order
                    .iter()
                    .copied()
                    .map(|row| p(row).max(1.0).max(self.styled_min_row_h))
                    .sum()
            } else {
                (0..self.len)
                    .filter(|row| self.row_visible(*row))
                    .map(|row| p(row).max(1.0).max(self.styled_min_row_h))
                    .sum()
            }
        } else {
            self.visible_count as f32 * self.row_height.max(self.styled_min_row_h)
        }
    }

    /// 总行数。
    pub fn row_count(&self) -> usize {
        self.len
    }

    /// 设置滚动条样式。
    pub fn set_bar_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        self.bar.set_style(style)
    }

    fn max_offset(&self) -> f32 {
        (self.content_height() - self.inner.h).max(0.0)
    }

    fn set_offset(&mut self, v: f32) -> bool {
        if !v.is_finite() {
            return false;
        }
        let v = v.clamp(0.0, self.max_offset());
        if (self.offset - v).abs() < 0.01 {
            return false;
        }
        self.offset = v;
        self.stick_armed = self.stick_to_bottom && self.is_at_bottom();
        true
    }

    /// 屏幕坐标命中的行下标（已考虚滚动偏移）。
    ///
    /// 输入：`pos`（客户区坐标）。
    /// 返回：`Some(i)` = 命中第 i 行；`None` = 在可见区外或超出行数。
    pub fn row_at(&self, pos: Pos) -> Option<usize> {
        if !self.inner.contains(pos) {
            return None;
        }
        let y = pos.y - self.inner.y + self.offset;
        self.index_at_content_y(y)
    }

    fn page_target_display(&self, selected_display: usize, down: bool) -> usize {
        let last = self.visible_count.saturating_sub(1);
        let current = selected_display.min(last);
        let top = self.prefix.get(current).copied().unwrap_or(0.0);
        let goal = if down {
            top + self.inner.h.max(0.0)
        } else {
            (top - self.inner.h).max(0.0)
        };
        let landed = self
            .prefix
            .partition_point(|position| *position <= goal)
            .saturating_sub(1)
            .min(last);
        if down {
            landed.max((current + 1).min(last))
        } else {
            landed.min(current.saturating_sub(1))
        }
    }

    /// 修复选择集合、活动行与锚点之间的派生关系。
    fn normalize_selection(&mut self) {
        self.ensure_prefix();
        let rows_len = self.len;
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
            self.selected = self
                .order
                .iter()
                .copied()
                .find(|row| self.selection.contains(row));
        }
        if self.anchor.is_none() {
            self.anchor = self.selected;
        }
    }

    /// 把活动行滚进可见区。
    fn scroll_selected_into_view(&mut self) -> bool {
        let Some(selected) = self.selected.filter(|row| self.row_visible(*row)) else {
            return false;
        };
        self.ensure_prefix();
        let top = self.row_top(selected);
        let bottom = top + self.row_height_at(selected);
        if top < self.offset {
            return self.set_offset(top);
        }
        if bottom > self.offset + self.inner.h {
            return self.set_offset(bottom - self.inner.h);
        }
        false
    }

    /// Ctrl+单击 / Space：切换一行，活动行始终落到这一行。
    fn toggle_row_selection(&mut self, index: usize) -> bool {
        if !self.row_visible(index) {
            return false;
        }
        if !self.selection.remove(&index) {
            self.selection.insert(index);
        }
        self.selected = Some(index);
        self.anchor = Some(index);
        self.scroll_selected_into_view();
        true
    }

    /// Shift+单击 / Shift+方向键：选择锚点到目标的连续范围。
    ///
    /// `additive` 为 `true` 时（Ctrl+Shift）把范围并进现有集合。
    fn select_range_to(&mut self, target: usize, additive: bool) -> bool {
        if !self.row_visible(target) {
            return false;
        }
        self.ensure_prefix();
        let anchor = self
            .anchor
            .filter(|row| self.row_visible(*row))
            .or_else(|| self.selected.filter(|row| self.row_visible(*row)));
        let Some(anchor) = anchor else {
            return self.select(Some(target));
        };
        let (Some(anchor_display), Some(target_display)) =
            (self.display_of(anchor), self.display_of(target))
        else {
            return self.select(Some(target));
        };
        let (lower, upper) = if anchor_display <= target_display {
            (anchor_display, target_display)
        } else {
            (target_display, anchor_display)
        };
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
    /// 单选模式忽略修饰键；多选模式：无修饰替换、Ctrl 切换、Shift 范围、
    /// Ctrl+Shift 把范围并进现有集合。
    fn apply_pointer_selection(&mut self, target: usize, modifiers: Modifiers) -> bool {
        if !self.multi_select {
            return self.select(Some(target));
        }
        if modifiers.shift {
            self.select_range_to(target, modifiers.ctrl)
        } else if modifiers.ctrl {
            self.toggle_row_selection(target)
        } else {
            self.select(Some(target))
        }
    }

    fn notify_active(&mut self, index: usize) {
        if let Some(callback) = self.on_select.as_mut() {
            callback(index);
        }
    }

    /// 用户交互选择变化的统一出口。
    ///
    /// 回调保持原有语义（包括重复点击同一行也通知）；命令只在选择集合
    /// 真的变化时发出，避免无效点击产生冗余事件。
    fn notify_selection_changed(&mut self, ctx: &mut EventCtx, changed: bool) {
        let active = self.selected;
        let rows: Vec<usize> = self.selection.iter().copied().collect();
        if let Some(callback) = self.on_selection_changed.as_mut() {
            callback(active, rows);
        }
        if changed {
            self.emit_select_command(ctx);
        }
    }

    /// 发出当前选择集合；没有配置命令时是空操作。
    fn emit_select_command(&self, ctx: &mut EventCtx) {
        let Some(cmd) = self.select_command.as_ref() else {
            return;
        };
        let rows: Vec<usize> = self.selection.iter().copied().collect();
        let selected_count = rows.len();
        let args = y901_ui::json::Json::obj()
            .set("row", self.selected.unwrap_or(0))
            .set("rows", rows)
            .set("selected_count", selected_count);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }
}

/// ListView 跨整树重建时保留的用户驱动状态。
///
/// 选择、配置与悬停态由应用层或新树负责，刻意不在快照里；仍在进行的滚动条
/// 拖拽随活动指针捕获一起迁移，以便重建后的列表继续消费后续移动与松手。
struct ListViewSnapshot {
    offset: f32,
    bar_dragging: bool,
}

impl Widget for ListView {
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    /// 保存用户驱动的滚动偏移与活动滚动条拖拽；不保存选择或悬停态。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(ListViewSnapshot {
            offset: self.offset,
            bar_dragging: self.bar.dragging,
        }))
    }

    /// 只恢复滚动偏移，并夹取到当前内容范围。
    ///
    /// 选择集合、活动行、过滤、配置与悬停态均保持新列表当前值；活动滚动条
    /// 拖拽会恢复。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<ListViewSnapshot>() else {
            return;
        };
        if state.offset.is_finite() {
            self.offset = state.offset.clamp(0.0, self.max_offset());
        }
        self.bar.dragging = state.bar_dragging;
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    /// **有行时可聚焦**：列表要能用键盘选。
    ///
    /// 之前是默认 `false` —— 键盘用户 Tab 不到列表，也就选不了任何一行。
    fn focusable(&self) -> bool {
        self.visible_count > 0 && !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor(&self) -> y901_ui::Cursor {
        if self.disabled {
            y901_ui::Cursor::Default
        } else {
            y901_ui::Cursor::Pointer
        }
    }

    fn cursor_at(&self, pos: Pos) -> y901_ui::Cursor {
        if !self.disabled
            && (self.row_at(pos).is_some() || (self.show_bar && self.bar.rect.contains(pos)))
        {
            y901_ui::Cursor::Pointer
        } else {
            y901_ui::Cursor::Default
        }
    }

    fn role(&self) -> Role {
        Role::LIST
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.sync_typography_metrics(m);
        self.normalize_selection();
        // 动态行高需要在布局前就知道内容高度
        self.ensure_prefix();
        c.constrain(Size::new(c.max.w, c.max.h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.sync_typography_metrics(m);
        self.normalize_selection();
        self.ensure_prefix();
        self.viewport = rect;
        self.relayout_scroll_geometry(m);
    }

    fn rect(&self) -> Rect {
        self.viewport
    }

    fn clip(&self) -> Option<Rect> {
        Some(self.viewport)
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn pointer_capture_lost(&mut self) {
        self.bar.dragging = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        // 焦点是状态镜像，即使控件刚变为禁用也要先消费失焦，避免旧的
        // `focused` / `focus_visible` 残留在组件内部。
        if let UiEvent::Focus(focused) = event {
            if self.disabled {
                if self.focused || self.focus_visible {
                    self.focused = false;
                    self.focus_visible = false;
                    return EventResult::Redraw;
                }
                return EventResult::Ignored;
            }
            let visible = *focused && ctx.is_focus_visible();
            if self.focused == *focused && self.focus_visible == visible {
                return EventResult::Ignored;
            }
            self.focused = *focused;
            self.focus_visible = visible;
            return EventResult::Redraw;
        }
        if self.disabled {
            return EventResult::Ignored;
        }
        if ctx.phase == EventPhase::Capture {
            return EventResult::Ignored;
        }
        // 顺序即优先级：滚动条必须抢在行点击之前
        match event {
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.show_bar && self.bar.rect.contains(*pos) => {
                ctx.set_pointer_capture(self.id.clone());
                self.bar.dragging = true;
                let ratio = self.bar.start_ratio_at(pos.y);
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseMove { pos } if self.bar.dragging => {
                let ratio = self.bar.start_ratio_at(pos.y);
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseUp {
                button: y901_ui::MouseButton::Left,
                ..
            } if self.bar.dragging => {
                self.bar.dragging = false;
                ctx.release_pointer_capture();
                EventResult::Redraw
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                modifiers,
            } => {
                if let Some(index) = self.row_at(*pos) {
                    // 指针激活把键盘焦点交给列表本身；`UiTree` 会把焦点来源标为
                    // Pointer，因此 `Focus(true)` 不会点亮 `:focus-visible` 环。
                    ctx.request_focus(self.id.clone());
                    let changed = self.apply_pointer_selection(index, *modifiers);
                    self.notify_active(index);
                    self.notify_selection_changed(ctx, changed);
                    return if changed {
                        EventResult::Relayout
                    } else {
                        EventResult::Handled
                    };
                }
                EventResult::Ignored
            }
            UiEvent::MouseMove { pos } => {
                let was = self.hovered;
                self.hovered = self.row_at(*pos);
                if was != self.hovered {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseLeave => {
                if self.hovered.take().is_some() {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            // **键盘选择**：`↑/↓` 移动、`Home/End` 到首/末、`PageUp/PageDown`
            // 翻页；`Enter` 确认。多选模式下 `Space` 切换活动行、`Ctrl+A`
            // 全选，`Shift+方向键/Home/End/PageUp/PageDown` 扩展范围，
            // `Ctrl+Shift+方向键` 把范围并进现有集合。
            //
            // 之前 `ListView` **完全不处理键盘**：能点击选中，键盘却毫无反应，
            // 且 `focusable()` 为 false —— 连焦点都拿不到。
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                use y901_ui::Key;
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                // Alt 组合键留给外层/平台快捷键，列表不得抢在其它分支之前消费
                // Enter / Ctrl+A 等组合键。
                if modifiers.alt {
                    return EventResult::Ignored;
                }
                self.ensure_prefix();
                if self.visible_count == 0 {
                    return EventResult::Ignored;
                }
                let last = self.visible_count - 1;
                let first_visible = self.order[0];
                let selected_display = self.selected.and_then(|row| self.display_of(row));

                // Ctrl+A 全选。长按不能反复触发。
                if self.multi_select && modifiers.ctrl && matches!(key, Key::Char('a' | 'A')) {
                    if repeat {
                        return EventResult::Handled;
                    }
                    let active = self
                        .selected
                        .filter(|row| self.row_visible(*row))
                        .unwrap_or(first_visible);
                    let all: BTreeSet<usize> = self.order.iter().copied().collect();
                    if self.selection == all && self.selected == Some(active) {
                        return EventResult::Handled;
                    }
                    self.selection = all;
                    self.selected = Some(active);
                    self.anchor = Some(active);
                    self.notify_selection_changed(ctx, true);
                    return EventResult::Relayout;
                }

                // Space 切换活动行；长按不能反复切换。
                if self.multi_select && *key == Key::Char(' ') && !modifiers.ctrl && !modifiers.alt
                {
                    if repeat {
                        return EventResult::Handled;
                    }
                    let target = self
                        .selected
                        .filter(|row| self.row_visible(*row))
                        .unwrap_or(first_visible);
                    let changed = self.toggle_row_selection(target);
                    self.notify_active(target);
                    self.notify_selection_changed(ctx, changed);
                    return EventResult::Redraw;
                }

                if *key == Key::Enter {
                    // 长按回车不能反复触发确认回调。
                    if repeat {
                        return EventResult::Handled;
                    }
                    // 回车 = 确认当前选中项（与鼠标点击同一条副作用：`on_select` 回调）
                    if let Some(i) = self.selected {
                        if let Some(cb) = self.on_select.as_mut() {
                            cb(i);
                        }
                        return EventResult::Redraw;
                    }
                    return EventResult::Ignored;
                }

                let target_display = match key {
                    Key::Down => Some(match selected_display {
                        Some(i) => (i + 1).min(last),
                        None => 0,
                    }),
                    Key::Up => Some(match selected_display {
                        Some(i) => i.saturating_sub(1),
                        None => 0,
                    }),
                    Key::Home => Some(0),
                    Key::End => Some(last),
                    Key::PageDown => Some(match selected_display {
                        Some(i) => self.page_target_display(i, true),
                        None => 0,
                    }),
                    Key::PageUp => Some(match selected_display {
                        Some(i) => self.page_target_display(i, false),
                        None => 0,
                    }),
                    _ => None,
                };
                let Some(target_display) = target_display else {
                    return EventResult::Ignored;
                };
                let Some(next) = self.order.get(target_display).copied() else {
                    return EventResult::Handled;
                };

                if self.multi_select && modifiers.shift {
                    if self.select_range_to(next, modifiers.ctrl) {
                        self.notify_selection_changed(ctx, true);
                        return EventResult::Relayout;
                    }
                    return EventResult::Handled;
                }

                if self.selected == Some(next) {
                    return EventResult::Handled;
                }
                let changed = self.select(Some(next));
                self.notify_selection_changed(ctx, changed);
                EventResult::Relayout
            }
            UiEvent::Wheel { pos, delta, .. } => {
                if !self.inner.contains(*pos) {
                    return EventResult::Ignored;
                }
                let step = *delta / 120.0 * self.row_height * 3.0;
                if self.set_offset(self.offset - step) {
                    EventResult::Relayout
                } else {
                    // **滚不动就放行**（滚动链）：与 `TreeView` 一致，避免"滚到边界后
                    // 外层容器再也滚不动"的滚动陷阱。
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, args } if name == "scroll_to_ratio" => {
                let Some(ratio) = crate::action_arg_finite_f32(args, "ratio") else {
                    return EventResult::Ignored;
                };
                let ratio = ratio.clamp(0.0, 1.0);
                if self.set_offset(ratio * self.max_offset()) {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "select_row" => {
                let Some(index) = crate::action_arg_index(args, self.len) else {
                    return EventResult::Ignored;
                };
                if !self.row_visible(index) {
                    return EventResult::Ignored;
                }
                // 虚拟行点击必须和鼠标点击一样把焦点交给列表本身。
                ctx.request_focus(self.id.clone());
                let changed = self.select(Some(index));
                self.notify_active(index);
                self.notify_selection_changed(ctx, changed);
                if changed {
                    EventResult::Relayout
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    /// 可见行作为**列表项**进无障碍树（虚拟化行不是真实 widget）。
    ///
    /// 为什么有用：`ListView` 自己不存数据（只有 `len`），但读屏器**必须**知道
    /// "这是个列表、有多少项、当前选的是哪一项"，否则键盘用户在列表里按方向键时
    /// 没有任何播报反馈。名字优先取 `row_labeler`，未提供时退化为“第 N 项”。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        use y901_ui::{Role, Semantics};
        let mut out = Vec::new();
        for display in self.visible_range() {
            let Some(i) = self.order.get(display).copied() else {
                continue;
            };
            let Some(r) = self.full_row_rect(i) else {
                continue;
            };
            let label = self
                .row_labeler
                .as_ref()
                .map(|labeler| labeler(i))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| format!("第 {} 项", i + 1));
            let mut sem = Semantics::default()
                .exposed(true)
                .label(label)
                .prop("index", i.to_string())
                .prop("posinset", (display + 1).to_string())
                .prop("setsize", self.visible_count.to_string())
                .selected(self.selection.contains(&i))
                .disabled(self.disabled);
            if !self.disabled {
                sem = sem.action("select_row");
            }
            out.push(y901_ui::NodeInfo {
                id: format!("{}#item{}", self.id, i),
                role: Role::LIST_ITEM,
                rect: r,
                focused: false,
                semantics: sem,
                active_descendant: None,
                children: Vec::new(),
            });
        }
        out
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_row(target)
            .filter(|row| self.row_is_exported(*row))
            .map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if self.disabled {
            return None;
        }
        let index = self.virtual_row(target)?;
        if !self.row_is_exported(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "select_row" => {
                Some(UiEvent::Action {
                    name: "select_row".to_string(),
                    args: y901_ui::Json::obj().set("index", index as i32),
                })
            }
            _ => None,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.viewport.is_empty() {
            return;
        }
        let metrics_changed = {
            let metrics: &dyn TextMetrics = &*ctx;
            self.sync_typography_metrics(metrics)
        };
        if metrics_changed {
            let metrics: &dyn TextMetrics = &*ctx;
            self.relayout_scroll_geometry(metrics);
        }
        let tokens = *ctx.theme().tokens();
        let raw_scale = ctx.scale();
        let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
            raw_scale
        } else {
            1.0
        };
        let surface_state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let surface = ctx.theme().style(Role::LIST, surface_state);

        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }

        ctx.fill_rect(self.viewport, surface.bg);
        let border_width = tokens.border.width.max(0.0) * scale;
        if surface.border.a > 0.0 && border_width > 0.0 {
            ctx.stroke_rect(self.viewport, surface.border, border_width);
        }

        // 可见行：框架画选中/悬停底色，内容交给回调。
        let range = self.visible_range();
        let sel_bg = ctx.theme().style(Role::LIST_ITEM, State::Selected).bg;
        let hov_bg = ctx.theme().style(Role::LIST_ITEM, State::Hovered).bg;
        let fg = ctx.theme().style(Role::TEXT, State::Normal).fg;
        let typography = self.typography.clone();
        let styled_line_h = typography.as_ref().map(|ty| {
            let line_h = ctx.line_height_styled(ty);
            if line_h.is_finite() {
                line_h.max(0.0)
            } else {
                0.0
            }
        });
        let mut painter = self.painter.take();
        ctx.push_clip(self.inner);
        for display in range {
            let Some(index) = self.order.get(display).copied() else {
                continue;
            };
            let Some(rect) = self.full_row_rect(index) else {
                continue;
            };
            if self.selection.contains(&index) {
                ctx.fill_rect(rect, sel_bg);
            } else if !self.disabled && Some(index) == self.hovered {
                ctx.fill_rect(rect, hov_bg);
            }
            if let Some(f) = painter.as_mut() {
                f(index, rect, ctx);
            } else if let Some(text) = self.strings.as_ref().and_then(|items| items.get(index)) {
                match typography.as_ref() {
                    Some(ty) => {
                        let style = crate::style::typography_text_style(ty, fg);
                        let line_h = styled_line_h.unwrap_or(0.0);
                        let y = rect.y + (rect.h - line_h) * 0.5;
                        ctx.draw_text_directional_styled(
                            Pos::new(rect.x + 8.0, y),
                            text,
                            &style,
                            ty,
                            y901_ui::bidi_paragraph_direction(text),
                        );
                    }
                    None => {
                        let style = TextStyle::fg(fg);
                        ctx.draw_text(Pos::new(rect.x + 8.0, rect.y + 2.0), text, &style);
                    }
                }
            }
        }
        self.painter = painter;
        ctx.pop_clip();

        self.bar.render_bar(ctx);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, self.viewport, 0.0);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let visible = self.visible_range();
        let mut sem = Semantics::default()
            .exposed(true)
            // 名字里不念行数（读屏器改成播报"列表，N 项"由 state 里的 rows 驱动）。
            .label(self.label.clone())
            .state("rows", self.len as u32)
            .state("visible_rows", self.visible_count as u32)
            .state("filtered", self.row_filter.is_some())
            .state("offset", self.offset)
            .state("arranged", self.arranged_rows as u32)
            .state("first_visible", visible.start as u32)
            .state("multi_select", self.multi_select)
            .state("selected_count", self.selection.len() as u32)
            .state(
                "selected",
                self.selected.map(|i| i as u32).unwrap_or(u32::MAX),
            )
            .disabled(self.disabled);
        if !self.disabled {
            sem = sem
                .action_spec_named("scroll_to_ratio", InputKind::Number, "ratio")
                .action_spec_named("select_row", InputKind::Number, "index");
        }
        // 活动后代 = 选中行（与 `a11y_virtual_children` 合成的项 id 同构）。
        // 无选中或选中行滚出可见区时不写悬空 id：ARIA 映射会丢弃它，
        // 但语义层仍会留下一个不存在的引用。
        if let Some(i) = self.selected.filter(|i| {
            self.display_of(*i)
                .is_some_and(|display| visible.contains(&display))
        }) {
            sem = sem.active_descendant(format!("{}#item{}", self.id, i));
        }
        sem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use y901_ui::theme::{FocusRing, ThemeTokens};
    use y901_ui::{layout::LayoutCache, Color, TextStyle, Theme, UiTree};

    struct Mono;
    impl TextMetrics for Mono {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 8.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            20.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn big_list(painted: Rc<Cell<usize>>) -> ListView {
        let n = 10_000;
        ListView::new("list", 20.0)
            .len(n)
            .painter(move |_i, _r, _ctx| painted.set(painted.get() + 1))
            .flex_item(FlexItem::fill())
    }

    fn layout_five_rows(list: &mut ListView) {
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
    }

    fn mouse_down(list: &mut ListView, ctx: &mut EventCtx, y: f32, modifiers: Modifiers) {
        let _ = list.event(
            ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(10.0, y),
                button: y901_ui::MouseButton::Left,
                modifiers,
            },
        );
    }

    fn press(list: &mut ListView, ctx: &mut EventCtx, key: y901_ui::Key, modifiers: Modifiers) {
        let _ = list.event(ctx, &UiEvent::Key { key, modifiers });
    }

    #[derive(Clone, Copy)]
    struct ProbeMetrics {
        scale: f32,
        tokens: ThemeTokens,
    }

    impl TextMetrics for ProbeMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 8.0 * self.scale,
                16.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            self.tokens
        }
    }

    fn layout_with_metrics(list: &mut ListView, metrics: &dyn TextMetrics, rect: Rect) {
        let mut cache = LayoutCache::new();
        list.measure(
            metrics,
            Constraints::loose(Size::new(rect.w, rect.h)),
            &mut cache,
        );
        list.arrange(rect, metrics, &mut cache);
    }

    fn custom_tokens() -> ThemeTokens {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.xs = 5.0;
        tokens.radius.sm = 3.0;
        tokens.border.width = 2.0;
        tokens.focus_ring = FocusRing {
            width: 4.0,
            offset: 3.0,
            color: Color::rgba(1.0, 0.86, 0.18, 1.0),
        };
        tokens.disabled_opacity = 0.7;
        tokens
    }

    struct RecordedFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct RecordedText {
        origin: Pos,
        text: String,
        opacity: f32,
    }

    struct DrawRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<RecordedFill>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<RecordedText>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
        clip_pushes: Vec<Rect>,
    }

    impl DrawRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
                clip_pushes: Vec::new(),
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.iter().copied().product()
        }
    }

    impl TextMetrics for DrawRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 8.0 * self.scale,
                16.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for DrawRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(RecordedText {
                origin,
                text: text.to_string(),
                opacity: self.current_opacity(),
            });
            text.chars().count() as f32 * 8.0 * self.scale
        }

        fn push_clip(&mut self, rect: Rect) {
            self.clip_depth += 1;
            self.clip_pushes.push(rect);
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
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

    #[test]
    fn only_visible_rows_are_painted() {
        let painted = Rc::new(Cell::new(0));
        let mut list = big_list(painted.clone());
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);

        assert_eq!(list.content_height(), 200_000.0, "内容高度是解析值");
        assert_eq!(list.row_count(), 10_000);
        assert!(
            list.arranged_rows() <= 7,
            "10k 行只应算可见的几行，实际 {}",
            list.arranged_rows()
        );
        assert_eq!(list.children().len(), 0, "行不再是子节点（由回调画）");
    }

    #[test]
    fn partially_visible_row_keeps_full_rect_for_painter_and_a11y() {
        let painted = Rc::new(RefCell::new(Vec::<(usize, Rect)>::new()));
        let painter_sink = Rc::clone(&painted);
        let mut list = ListView::new("list", 20.0)
            .len(10)
            .painter(move |index, rect, _ctx| {
                painter_sink.borrow_mut().push((index, rect));
            })
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut list);

        let mut wheel_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut wheel_ctx,
                &UiEvent::Wheel {
                    pos: Pos::new(10.0, 10.0),
                    delta: -50.0,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(list.offset(), 25.0);
        layout_five_rows(&mut list);

        let clipped = list.row_rect(1).expect("第二行只露出下半部分");
        assert_eq!(
            clipped,
            Rect::new(list.inner.x, list.inner.y, list.inner.w, 15.0),
            "公开 row_rect 必须继续返回裁剪到可视区的矩形"
        );
        assert_eq!(list.invalidate_row(1), Some(clipped));

        let mut recorder = DrawRecorder::new(Theme::DARK, 1.0);
        list.render(&mut recorder);
        let painted_row = painted
            .borrow()
            .iter()
            .find(|(index, _)| *index == 1)
            .map(|(_, rect)| *rect)
            .expect("部分可见的绘制行也必须进入 painter");
        let full_rect = Rect::new(list.inner.x, list.inner.y - 5.0, list.inner.w, 20.0);
        assert_eq!(
            painted_row, full_rect,
            "painter 必须拿到完整行矩形，而不是被 clip 压成 15px 高"
        );
        assert_eq!(
            recorder.clip_pushes,
            vec![list.inner],
            "裁剪仍必须由列表 inner rect 承担"
        );
        assert_eq!(recorder.clip_depth, 0);

        let rows = list.a11y_virtual_children();
        let row = rows
            .iter()
            .find(|row| row.id == "list#item1")
            .expect("可见虚拟行");
        assert_eq!(row.rect, full_rect, "无障碍虚拟行边界必须与完整绘制行一致");
    }

    #[test]
    fn hover_move_requests_redraw_and_leave_clears_hover() {
        let painted = Rc::new(Cell::new(0));
        let mut list = big_list(painted);
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, 45.0),
                }
            ),
            EventResult::Redraw,
            "hover 只影响绘制，不应触发重新布局"
        );
        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, 45.0),
                }
            ),
            EventResult::Ignored,
            "hover 未变化时不得重复标脏"
        );
        assert_eq!(
            list.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw,
            "指针离开列表必须清除 hover"
        );
        assert_eq!(
            list.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Ignored
        );
    }

    #[test]
    fn scroll_keeps_visible_window_small() {
        let painted = Rc::new(Cell::new(0));
        let mut list = big_list(painted);
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        for _ in 0..20 {
            list.event(
                &mut ctx,
                &UiEvent::Wheel {
                    pos: Pos::new(10.0, 10.0),
                    delta: -120.0,
                    mods: y901_ui::Modifiers::default(),
                },
            );
            list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        }

        assert!(list.offset() > 0.0, "应真的滚动了");
        assert!(
            list.arranged_rows() <= 7,
            "滚动后仍只算可见行：{}",
            list.arranged_rows()
        );
    }

    #[test]
    fn visible_range_follows_offset() {
        let mut list = big_list(Rc::new(Cell::new(0)));
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        assert_eq!(list.visible_range().start, 0);

        // 滚到第 50 行（=1000px）
        list.scroll_to_row(50);
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        assert_eq!(list.visible_range().start, 50, "可见区应从第 50 行开始");
        assert!(
            list.row_rect(50).is_some() && list.row_rect(49).is_none(),
            "第 50 行可见、第 49 行不可见"
        );
    }

    #[test]
    fn sticky_bottom_follows_len_growth() {
        let mut list = ListView::new("log", 20.0)
            .len(5)
            .stick_to_bottom(true)
            .flex_item(FlexItem::fill());
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        assert!(list.is_at_bottom());

        // 新行进来：应自动跟到底
        list.set_len(50);
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        assert!(list.is_at_bottom(), "粘底应跟着新内容");
        assert!(
            list.visible_range().end == 50,
            "可见区应到最后一行：{:?}",
            list.visible_range()
        );
    }

    #[test]
    fn dynamic_row_heights_shape_total_and_rects() {
        // 三行，高度 10/30/50
        let mut list = ListView::new("chat", 20.0)
            .len(3)
            .flex_item(FlexItem::fill());
        let heights = [10.0f32, 30.0, 50.0];
        list.set_row_height_provider(move |i| heights.get(i).copied().unwrap_or(20.0));

        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 400.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 400.0), &Mono, &mut cache);

        assert_eq!(list.content_height(), 90.0, "总高度 = 10+30+50");
        assert_eq!(list.row_height_at(1), 30.0);
        assert_eq!(list.row_rect(0).unwrap().h, 10.0);
        assert_eq!(list.row_rect(1).unwrap().y, 10.0, "第二行顶部 = 10");
        assert_eq!(list.row_rect(2).unwrap().y, 40.0);
        assert_eq!(list.row_rect(2).unwrap().h, 50.0);
    }

    #[test]
    fn row_at_matches_row_rect_with_variable_heights() {
        let mut list = ListView::new("chat", 20.0)
            .len(3)
            .flex_item(FlexItem::fill());
        let heights = [10.0f32, 30.0, 50.0];
        list.set_row_height_provider(move |i| heights.get(i).copied().unwrap_or(20.0));
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 400.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 400.0), &Mono, &mut cache);

        for i in 0..3 {
            let r = list.row_rect(i).unwrap();
            // 行中心和上沿都应命中该行
            assert_eq!(list.row_at(Pos::new(r.x + 1.0, r.y + r.h * 0.5)), Some(i));
            assert_eq!(list.row_at(Pos::new(r.x + 1.0, r.y + 0.5)), Some(i));
            // 下沿（y + h - 0.5）仍属于该行
            assert_eq!(list.row_at(Pos::new(r.x + 1.0, r.y + r.h - 0.5)), Some(i));
        }
        // 内容之外（> 90px）不命中
        assert_eq!(list.row_at(Pos::new(1.0, 95.0)), None);
    }

    #[test]
    fn visible_range_with_variable_heights() {
        // 100 行，每行 10px；视口 95px → 可见约 10 行
        let mut list = ListView::new("chat", 20.0)
            .len(100)
            .flex_item(FlexItem::fill());
        list.set_row_height_provider(|_| 10.0);
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 95.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 95.0), &Mono, &mut cache);

        let r = list.visible_range();
        assert_eq!(r.start, 0);
        assert!(
            (9..=11).contains(&r.len()),
            "95px 视口、每行 10px 应约 10 行，实际 {:?}",
            r
        );

        // 滚到第 50 行：起点应是 50
        list.scroll_to_row(50);
        list.arrange(Rect::new(0.0, 0.0, 300.0, 95.0), &Mono, &mut cache);
        assert_eq!(list.visible_range().start, 50);
    }

    #[test]
    fn keyboard_page_navigation_uses_dynamic_row_heights() {
        let mut list = ListView::new("chat", 20.0)
            .len(12)
            .flex_item(FlexItem::fill());
        list.set_row_height_provider(|_| 60.0);
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        assert_eq!(list.content_height(), 720.0);
        assert!(list.select(Some(0)));
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::PageDown,
            Modifiers::default(),
        );
        assert_eq!(
            list.selected_index(),
            Some(1),
            "100px 视口内各行 60px，PageDown 不得沿用固定 row_height 跳过 5 行"
        );
        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::PageDown,
            Modifiers::default(),
        );
        assert_eq!(list.selected_index(), Some(2));
        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::PageUp,
            Modifiers::default(),
        );
        assert_eq!(
            list.selected_index(),
            Some(0),
            "PageUp 必须按实际前缀和回到包含目标内容位置的显示行"
        );
    }

    #[test]
    fn keyboard_page_navigation_advances_at_least_one_row_for_tall_rows() {
        let mut list = ListView::new("chat", 20.0)
            .len(4)
            .flex_item(FlexItem::fill());
        list.set_row_height_provider(|row| if row == 0 { 200.0 } else { 20.0 });
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 100.0), &Mono, &mut cache);
        assert!(list.select(Some(0)));
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::PageDown,
            Modifiers::default(),
        );
        assert_eq!(
            list.selected_index(),
            Some(1),
            "单行高于视口时 PageDown 仍必须推进至少一行"
        );
    }

    #[test]
    fn height_provider_change_recomputes_layout() {
        let mut list = ListView::new("chat", 20.0)
            .len(4)
            .flex_item(FlexItem::fill());
        list.set_row_height_provider(|_| 10.0);
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 200.0)),
            &mut cache,
        );
        assert_eq!(list.content_height(), 40.0);

        // 换一个提供者：内容高度必须变
        list.set_row_height_provider(|_| 25.0);
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 200.0)),
            &mut cache,
        );
        assert_eq!(list.content_height(), 100.0, "新提供者应生效");

        // 清掉提供者：回到固定 20px
        list.clear_row_height_provider();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 200.0)),
            &mut cache,
        );
        assert_eq!(list.content_height(), 80.0);
    }

    #[test]
    fn a11y_rows_get_labels_positions_and_a_real_active_descendant() {
        let labels = ["构建成功", "运行测试", "生成报告", "清理缓存"];
        let mut list = ListView::new("tasks", 20.0)
            .label("最近任务")
            .len(labels.len())
            .row_labeler(move |i| labels.get(i).copied().unwrap_or("").to_string())
            .flex_item(FlexItem::fill());
        let mut cache = LayoutCache::new();
        list.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 80.0)),
            &mut cache,
        );
        list.arrange(Rect::new(0.0, 0.0, 300.0, 80.0), &Mono, &mut cache);

        assert!(
            list.semantics().active_descendant.is_none(),
            "无选中时不应报悬空的活动项"
        );
        list.selected = Some(2);
        let sem = list.semantics();
        assert_eq!(
            sem.active_descendant.as_deref(),
            Some("tasks#item2"),
            "活动项必须指向当前可见的虚拟行"
        );

        let rows = list.a11y_virtual_children();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[2].semantics.label, "生成报告");
        assert!(
            rows[2]
                .semantics
                .props
                .iter()
                .any(|(k, v)| k == "posinset" && v == "3"),
            "读屏器需要 posinset 才知道当前是第几项"
        );
        assert!(
            rows[2]
                .semantics
                .props
                .iter()
                .any(|(k, v)| k == "setsize" && v == "4"),
            "读屏器需要 setsize 才知道列表总项数"
        );
    }

    #[test]
    fn multi_select_api_replaces_toggles_and_validates_rows() {
        let mut list = ListView::new("list", 20.0).len(5);
        assert!(!list.is_multi_select());
        assert!(!list.select_many([0, 2]), "单选模式下多行集合必须整次拒绝");
        assert!(list.select_many([1]));
        assert_eq!(list.selected_index(), Some(1));

        assert!(list.set_multi_select(true));
        assert!(list.is_multi_select());
        assert!(list.select_many([0, 2, 4]));
        assert_eq!(list.selected_indices(), vec![0, 2, 4]);
        assert_eq!(list.selection_len(), 3);
        assert_eq!(list.selected_index(), Some(0), "活动行优先取集合首行");
        assert_eq!(list.anchor_index(), Some(0));
        assert!(list.is_selected(2));

        assert!(!list.select_many([0, 9]), "越界下标必须整次拒绝");
        assert_eq!(list.selected_indices(), vec![0, 2, 4], "失败调用不改变集合");

        assert!(list.set_multi_select(false));
        assert_eq!(list.selected_indices(), vec![0], "关闭多选收缩到活动行");
        assert!(!list.set_multi_select(false), "重复关闭不应报告变化");

        assert!(list.clear_selection());
        assert_eq!(list.selected_index(), None);
        assert!(list.selected_indices().is_empty());
        assert!(!list.clear_selection());
    }

    #[test]
    fn multi_select_pointer_modifiers_use_anchor_range() {
        let mut list = ListView::new("list", 20.0).len(5).multi_select(true);
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };

        mouse_down(&mut list, &mut ctx, 30.0, Modifiers::default());
        assert_eq!(list.selected_indices(), vec![1]);
        assert_eq!(list.anchor_index(), Some(1));

        mouse_down(&mut list, &mut ctx, 70.0, ctrl);
        assert_eq!(list.selected_indices(), vec![1, 3]);
        assert_eq!(list.anchor_index(), Some(3));

        mouse_down(&mut list, &mut ctx, 90.0, shift);
        assert_eq!(list.selected_indices(), vec![3, 4], "Shift 按锚点范围替换");
        assert_eq!(list.selected_index(), Some(4));
        assert_eq!(list.anchor_index(), Some(3), "范围选择不移动锚点");

        mouse_down(&mut list, &mut ctx, 10.0, ctrl_shift);
        assert_eq!(
            list.selected_indices(),
            vec![0, 1, 2, 3, 4],
            "Ctrl+Shift 把范围并进现有集合"
        );
        assert_eq!(list.selected_index(), Some(0));

        mouse_down(&mut list, &mut ctx, 90.0, ctrl);
        assert_eq!(list.selected_indices(), vec![0, 1, 2, 3]);
        assert_eq!(
            list.selected_index(),
            Some(4),
            "Ctrl 取消选择后活动行仍留在该行"
        );
        assert!(!list.is_selected(4));
    }

    #[test]
    fn multi_select_keyboard_space_select_all_and_shift_extension() {
        let mut list = ListView::new("list", 20.0).len(5).multi_select(true);
        layout_five_rows(&mut list);
        assert!(list.select(Some(0)));
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };

        press(&mut list, &mut ctx, y901_ui::Key::Char('a'), ctrl);
        assert_eq!(list.selected_indices(), vec![0, 1, 2, 3, 4]);
        assert_eq!(list.selected_index(), Some(0));

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Char(' '),
            Modifiers::default(),
        );
        assert_eq!(list.selected_indices(), vec![1, 2, 3, 4]);
        assert_eq!(list.selected_index(), Some(0), "Space 切换后焦点不跳行");

        press(&mut list, &mut ctx, y901_ui::Key::Down, shift);
        assert_eq!(list.selected_indices(), vec![0, 1], "Shift+↓ 扩展范围");
        assert_eq!(list.selected_index(), Some(1));

        press(&mut list, &mut ctx, y901_ui::Key::Down, ctrl_shift);
        assert_eq!(
            list.selected_indices(),
            vec![0, 1, 2],
            "Ctrl+Shift+↓ 把范围并进集合"
        );
        assert_eq!(list.selected_index(), Some(2));

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Down,
            Modifiers::default(),
        );
        assert_eq!(list.selected_indices(), vec![3], "无修饰键移动替换为单选");
        assert_eq!(list.selected_index(), Some(3));
    }

    #[test]
    fn alt_combinations_do_not_confirm_or_select_all() {
        let confirmed = Rc::new(Cell::new(0usize));
        let sink = confirmed.clone();
        let mut list = ListView::new("list", 20.0)
            .len(4)
            .multi_select(true)
            .selected(Some(1))
            .on_row_selected(move |index| sink.set(sink.get() + index + 1));
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let ctrl_alt = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::default()
        };

        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: alt,
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Char('a'),
                    modifiers: ctrl_alt,
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(list.selected_indices(), vec![1]);
        assert_eq!(confirmed.get(), 0, "Alt 组合键不得触发确认回调");
    }

    #[test]
    fn select_row_actions_use_strict_indices_and_match_virtual_contract() {
        let mut list = ListView::new("list", 20.0).len(4).multi_select(true);
        layout_five_rows(&mut list);

        for bad in [
            y901_ui::Json::from(1.5_f64),
            y901_ui::Json::from(f64::NAN),
            y901_ui::Json::from(f64::INFINITY),
            y901_ui::Json::from(-1.0_f64),
            y901_ui::Json::from(4.0_f64),
            y901_ui::Json::from("0"),
        ] {
            let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
            assert_eq!(
                list.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "select_row".to_string(),
                        args: y901_ui::Json::obj().set("index", bad),
                    }
                ),
                EventResult::Ignored
            );
            assert_eq!(list.selected_index(), None);
        }

        assert!(list.set_visible_rows([0, 2]));
        let mut hidden_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut hidden_ctx,
                &UiEvent::Action {
                    name: "select_row".to_string(),
                    args: y901_ui::Json::obj().set("index", 1_i32),
                }
            ),
            EventResult::Ignored,
            "被过滤隐藏的数据行不能被无障碍选择"
        );

        let children = list.a11y_virtual_children();
        assert!(children.iter().all(|node| node
            .semantics
            .actions
            .iter()
            .any(|a| a.name == "select_row")));
        for action_name in ["click", "select_row"] {
            let translated = list
                .a11y_virtual_event(
                    "list#item2",
                    &UiEvent::Action {
                        name: action_name.to_string(),
                        args: y901_ui::Json::obj(),
                    },
                )
                .expect("enabled virtual row must translate");
            assert!(matches!(
                translated,
                UiEvent::Action { ref name, ref args }
                    if name == "select_row"
                        && args.get("index").and_then(|v| v.as_f64()) == Some(2.0)
            ));
        }

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let translated = list
            .a11y_virtual_event(
                "list#item2",
                &UiEvent::Action {
                    name: "select_row".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("canonical select_row");
        assert_eq!(list.event(&mut ctx, &translated), EventResult::Relayout);
        assert_eq!(list.selected_index(), Some(2));
    }

    #[test]
    fn scroll_to_ratio_rejects_non_finite_offsets() {
        let mut list = big_list(Rc::new(Cell::new(0)));
        layout_five_rows(&mut list);
        assert!(list.set_offset(800.0));
        let before = list.offset();

        for ratio in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
            assert_eq!(
                list.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "scroll_to_ratio".to_string(),
                        args: y901_ui::Json::obj().set("ratio", y901_ui::Json::from(ratio)),
                    }
                ),
                EventResult::Ignored
            );
            assert_eq!(list.offset(), before);
            assert!(list.offset().is_finite());
        }

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "scroll_to_ratio".to_string(),
                    args: y901_ui::Json::obj(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(list.offset(), before);
    }

    #[test]
    fn virtual_rows_fail_closed_outside_the_current_viewport() {
        let mut list = ListView::new("list", 20.0).len(20);
        layout_five_rows(&mut list);
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: y901_ui::Json::obj(),
        };
        assert_eq!(
            list.a11y_virtual_parent("list#item0").as_deref(),
            Some("list")
        );
        assert!(list.a11y_virtual_event("list#item0", &click).is_some());

        assert!(list.scroll_to_row(10));
        layout_five_rows(&mut list);
        assert_eq!(list.a11y_virtual_parent("list#item0"), None);
        assert!(
            list.a11y_virtual_event("list#item0", &click).is_none(),
            "滚出视口后旧的虚拟行目标必须失效"
        );
        assert_eq!(
            list.a11y_virtual_parent("list#item10").as_deref(),
            Some("list")
        );
        assert!(list.a11y_virtual_event("list#item10", &click).is_some());
    }

    #[test]
    fn multi_select_semantics_and_callbacks_report_the_whole_set() {
        let active = Rc::new(Cell::new(usize::MAX));
        let changed = Rc::new(RefCell::new(Vec::<(Option<usize>, Vec<usize>)>::new()));
        let active_cb = active.clone();
        let changed_cb = changed.clone();
        let mut list = ListView::new("list", 20.0)
            .len(5)
            .multi_select(true)
            .on_row_selected(move |index| active_cb.set(index))
            .on_selection_changed(move |index, rows| {
                changed_cb.borrow_mut().push((index, rows));
            });
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        mouse_down(&mut list, &mut ctx, 50.0, Modifiers::default());
        mouse_down(
            &mut list,
            &mut ctx,
            10.0,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        );

        assert_eq!(active.get(), 0, "on_row_selected 报活动行");
        let events = changed.borrow();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], (Some(2), vec![2]));
        assert_eq!(events[1], (Some(0), vec![0, 2]));
        drop(events);

        let sem = list.semantics();
        assert_eq!(
            sem.state.get("selected_count").and_then(|v| v.as_f64()),
            Some(2.0)
        );
        assert_eq!(
            sem.state.get("multi_select").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            sem.active_descendant.as_deref(),
            Some("list#item0"),
            "活动项应指向当前活动行"
        );

        let rows = list.a11y_virtual_children();
        let selected = |index: usize| {
            rows.iter()
                .find(|node| node.id == format!("list#item{index}"))
                .and_then(|node| node.semantics.selected)
                .unwrap_or(false)
        };
        assert!(selected(0));
        assert!(!selected(1));
        assert!(selected(2));
    }

    #[test]
    fn select_command_reports_click_and_multi_select_payload() {
        let mut list = ListView::new("list", 20.0)
            .len(5)
            .multi_select(true)
            .select_command(y901_ui::Command::app("list:picked", y901_ui::Json::Null));
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        mouse_down(&mut list, &mut ctx, 30.0, Modifiers::default());
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.last() else {
            panic!("点击选择必须发出选择命令");
        };
        assert_eq!(name, "list:picked");
        assert_eq!(args.dump(), r#"{"row":1,"rows":[1],"selected_count":1}"#);

        mouse_down(
            &mut list,
            &mut ctx,
            70.0,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        );
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Ctrl+点击必须发出选择命令");
        };
        assert_eq!(
            args.dump(),
            r#"{"row":3,"rows":[1,3],"selected_count":2}"#,
            "rows 必须是全部已选数据下标，按升序排列"
        );

        mouse_down(
            &mut list,
            &mut ctx,
            30.0,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        );
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Ctrl 取消选择也必须发出选择命令");
        };
        assert_eq!(
            args.dump(),
            r#"{"row":1,"rows":[3],"selected_count":1}"#,
            "取消后活动行可以不在 rows 里，selected_count 必须与集合一致"
        );
    }

    #[test]
    fn select_command_fires_on_keyboard_selection() {
        let mut list = ListView::new("list", 20.0)
            .len(5)
            .multi_select(true)
            .select_command(y901_ui::Command::app("list:picked", y901_ui::Json::Null));
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Down,
            Modifiers::default(),
        );
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("键盘移动活动行必须发出选择命令");
        };
        assert_eq!(args.dump(), r#"{"row":0,"rows":[0],"selected_count":1}"#);

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Down,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        let Some(y901_ui::Command::App { args, .. }) = ctx.commands.last() else {
            panic!("Shift+方向键扩展选择必须发出选择命令");
        };
        assert_eq!(args.dump(), r#"{"row":1,"rows":[0,1],"selected_count":2}"#);
    }

    #[test]
    fn select_command_ignores_programmatic_selection() {
        let mut tree = UiTree::new(Box::new(
            ListView::new("list", 20.0)
                .len(5)
                .select_command(y901_ui::Command::app("list:picked", y901_ui::Json::Null))
                .selected(Some(2)),
        ));
        tree.layout(Size::new(300.0, 100.0), &Mono);
        assert!(
            tree.drain_commands().is_empty(),
            "构造期的 .selected() 不得发出选择命令"
        );

        {
            let list = tree
                .node_as_mut::<ListView>("list")
                .expect("能拿到 ListView");
            assert!(list.set_multi_select(true));
            assert!(list.select_many([0, 4]));
            assert!(list.select(Some(3)));
            assert!(list.clear_selection());
        }
        assert!(
            tree.drain_commands().is_empty(),
            "程序化选择入口不得发出选择命令"
        );
    }

    #[test]
    fn active_descendant_is_cleared_when_the_active_row_scrolls_out() {
        let mut list = ListView::new("list", 20.0).len(100);
        layout_five_rows(&mut list);
        assert!(list.select(Some(50)));
        assert_eq!(
            list.semantics().active_descendant.as_deref(),
            Some("list#item50")
        );
        assert!(list.scroll_to_row(0));
        assert!(
            list.semantics().active_descendant.is_none(),
            "活动行滚出可见区后不得留下悬空引用"
        );
    }

    #[test]
    fn filter_maps_display_positions_to_data_rows() {
        let mut list = ListView::new("list", 20.0).len(5);
        layout_five_rows(&mut list);

        assert!(list.set_visible_rows([1, 3, 4]));
        assert!(list.row_filter_active());
        assert_eq!(list.row_count(), 5, "总行数不变");
        assert_eq!(list.visible_len(), 3);
        assert_eq!(list.visible_indices(), &[1, 3, 4]);
        assert_eq!(list.data_index_at(0), Some(1));
        assert_eq!(list.data_index_at(1), Some(3));
        assert_eq!(list.data_index_at(3), None);
        assert_eq!(list.display_index_of(4), Some(2));
        assert_eq!(list.display_index_of(2), None, "隐藏行没有显示位置");
        assert_eq!(list.display_index_of(99), None);

        layout_five_rows(&mut list);
        assert_eq!(list.visible_range(), 0..3);
        assert_eq!(list.content_height(), 60.0);
        assert_eq!(
            list.row_rect(3),
            Some(Rect::new(0.0, 20.0, 300.0, 20.0)),
            "显示顺序决定几何，数据下标 3 在第二个显示位置"
        );
        assert_eq!(list.row_rect(2), None, "隐藏行不可见");
        assert_eq!(list.row_at(Pos::new(10.0, 25.0)), Some(3));
        assert_eq!(list.row_at(Pos::new(10.0, 45.0)), Some(4));
        assert_eq!(list.row_at(Pos::new(10.0, 65.0)), None);
    }

    #[test]
    fn filter_rejects_invalid_sets_and_normalizes_single_row_toggles() {
        let mut list = ListView::new("list", 20.0).len(5);
        layout_five_rows(&mut list);

        assert!(!list.set_visible_rows([0, 9]), "越界下标整次拒绝");
        assert!(!list.row_filter_active());
        assert!(!list.set_visible_rows([0, 0]), "重复下标整次拒绝");
        assert!(!list.row_filter_active());

        assert!(list.set_visible_rows([0, 2, 4]));
        assert_eq!(list.visible_indices(), &[0, 2, 4]);
        assert!(list.set_row_visible(1, true));
        assert_eq!(list.visible_indices(), &[0, 1, 2, 4]);
        assert!(list.set_row_visible(3, true));
        assert!(!list.row_filter_active(), "全部恢复后过滤归一化为关闭");
        assert!(!list.set_row_visible(3, true), "状态未变化不报告变更");

        assert!(list.set_visible_rows([1, 3]));
        assert_eq!(list.visible_len(), 2);
        assert!(list.set_len(7));
        assert!(!list.row_filter_active(), "替换数据长度后旧行过滤失效");
        assert_eq!(list.visible_len(), 7);
        assert_eq!(list.visible_indices(), &[0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn filter_prunes_hidden_selection_and_anchor() {
        let mut list = ListView::new("list", 20.0).len(5).multi_select(true);
        layout_five_rows(&mut list);

        assert!(list.select_many([1, 3]));
        assert_eq!(list.selected_index(), Some(1));
        assert!(list.set_visible_rows([0, 2]));
        assert_eq!(list.selected_indices(), Vec::<usize>::new());
        assert_eq!(list.selected_index(), None);
        assert_eq!(list.anchor_index(), None);
        assert!(!list.select_many([1, 3]), "隐藏行整次拒绝");
        assert_eq!(list.selection_len(), 0, "拒绝时保持原选择");

        assert!(list.select_many([0, 2]));
        assert_eq!(list.selected_index(), Some(0));
        assert!(list.set_row_visible(0, false));
        assert_eq!(list.selected_indices(), vec![2]);
        assert_eq!(list.selected_index(), Some(2), "活动行回落到第一个可见选项");

        assert!(list.set_visible_rows(std::iter::empty()));
        assert_eq!(list.visible_len(), 0);
        assert_eq!(list.selection_len(), 0);
        assert_eq!(list.selected_index(), None);
        assert!(!list.focusable(), "全部隐藏时列表不可聚焦");
        layout_five_rows(&mut list);
        assert_eq!(list.visible_range(), 0..0);
        assert_eq!(list.content_height(), 0.0);
    }

    #[test]
    fn filter_pointer_and_keyboard_follow_visible_order() {
        let mut list = ListView::new("list", 20.0).len(6).multi_select(true);
        layout_five_rows(&mut list);
        assert!(list.set_visible_rows([0, 2, 4]));
        layout_five_rows(&mut list);
        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };

        mouse_down(&mut list, &mut ctx, 25.0, Modifiers::default());
        assert_eq!(list.selected_index(), Some(2));
        mouse_down(&mut list, &mut ctx, 45.0, shift);
        assert_eq!(list.selected_indices(), vec![2, 4]);
        assert_eq!(list.anchor_index(), Some(2));

        press(&mut list, &mut ctx, y901_ui::Key::Char('a'), ctrl);
        assert_eq!(list.selected_indices(), vec![0, 2, 4]);
        assert_eq!(list.selected_index(), Some(4), "全选保留当前活动行");

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Down,
            Modifiers::default(),
        );
        assert_eq!(list.selected_index(), Some(4));
        assert_eq!(
            list.selected_indices(),
            vec![0, 2, 4],
            "已到可见末尾时不改变集合"
        );
        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Down,
            Modifiers::default(),
        );
        assert_eq!(list.selected_index(), Some(4), "到底后不越界");
        press(&mut list, &mut ctx, y901_ui::Key::Up, Modifiers::default());
        assert_eq!(list.selected_index(), Some(2));
        assert_eq!(list.selected_indices(), vec![2], "无修饰移动替换为单选");
        press(&mut list, &mut ctx, y901_ui::Key::Up, shift);
        assert_eq!(list.selected_indices(), vec![0, 2]);
        assert_eq!(list.selected_index(), Some(0));

        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Char(' '),
            Modifiers::default(),
        );
        assert_eq!(list.selected_indices(), vec![2], "Space 切换活动行");
        assert_eq!(list.selected_index(), Some(0));
        press(
            &mut list,
            &mut ctx,
            y901_ui::Key::Home,
            Modifiers::default(),
        );
        assert_eq!(list.selected_index(), Some(0));
        press(&mut list, &mut ctx, y901_ui::Key::End, Modifiers::default());
        assert_eq!(list.selected_index(), Some(4));
    }

    #[test]
    fn filter_semantics_report_visible_rows_and_positions() {
        let mut list = ListView::new("list", 20.0)
            .len(5)
            .multi_select(true)
            .row_labeler(|row| format!("row {row}"));
        layout_five_rows(&mut list);
        assert!(list.select(Some(3)));
        assert!(list.select_many([1, 3]));
        assert!(list.set_visible_rows([1, 3]));
        layout_five_rows(&mut list);

        let sem = list.semantics();
        let state = |name: &str| sem.state.get(name).and_then(|v| v.as_f64());
        assert_eq!(state("rows"), Some(5.0));
        assert_eq!(state("visible_rows"), Some(2.0));
        assert_eq!(state("first_visible"), Some(0.0));
        assert_eq!(
            sem.state.get("filtered").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            sem.active_descendant.as_deref(),
            Some("list#item3"),
            "活动行按数据下标留在无障碍树里"
        );

        let rows = list.a11y_virtual_children();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "list#item1");
        assert_eq!(rows[1].id, "list#item3");
        fn prop<'a>(node: &'a y901_ui::NodeInfo, name: &str) -> Option<&'a str> {
            node.semantics
                .props
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }
        assert_eq!(prop(&rows[0], "posinset"), Some("1"));
        assert_eq!(prop(&rows[1], "posinset"), Some("2"));
        assert!(rows.iter().all(|row| {
            prop(row, "setsize") == Some("2") && row.semantics.selected == Some(true)
        }));
        assert_eq!(rows[0].semantics.label, "row 1", "行名称回调仍接收数据下标");

        assert!(list.set_visible_rows([1]));
        layout_five_rows(&mut list);
        assert_eq!(
            list.semantics().active_descendant.as_deref(),
            Some("list#item1"),
            "活动行被过滤后回落到唯一可见项"
        );
    }

    #[test]
    fn filter_uses_only_visible_rows_for_dynamic_heights() {
        let mut list = ListView::new("list", 10.0).len(5);
        list.set_row_height_provider(|row| (row as f32 + 1.0) * 10.0);
        layout_five_rows(&mut list);
        assert_eq!(list.content_height(), 150.0);

        assert!(list.set_visible_rows([1, 3, 4]));
        layout_five_rows(&mut list);
        assert_eq!(list.content_height(), 110.0, "只累计可见行高度");
        assert_eq!(list.row_height_at(3), 40.0);
        assert_eq!(list.row_rect(1), Some(Rect::new(0.0, 0.0, 294.0, 20.0)));
        assert_eq!(list.row_rect(3), Some(Rect::new(0.0, 20.0, 294.0, 40.0)));
        assert_eq!(list.row_rect(4), Some(Rect::new(0.0, 60.0, 294.0, 40.0)));
        assert!(!list.scroll_to_row(2), "隐藏行不能滚动定位");
        assert!(list.scroll_to_row(4));
        assert!(list.offset() > 0.0);
        assert_eq!(
            list.row_rect(4),
            Some(Rect::new(0.0, 50.0, 294.0, 50.0)),
            "滚动后数据行 4 的可见矩形来自动态高度与可见前缀和"
        );
    }

    #[test]
    fn tree_owns_list_and_hit_tests_rows() {
        let mut tree = UiTree::new(Box::new(big_list(Rc::new(Cell::new(0)))));
        tree.layout(Size::new(300.0, 100.0), &Mono);
        assert_eq!(tree.hit_test(Pos::new(10.0, 10.0)).as_deref(), Some("list"));
    }

    #[test]
    fn tree_hit_tests_and_drags_scaled_list_scrollbar() {
        let metrics = ProbeMetrics {
            scale: 2.0,
            tokens: ThemeTokens::DEFAULT,
        };
        let mut tree = UiTree::new(Box::new(
            ListView::new("list", 20.0)
                .len(100)
                .flex_item(FlexItem::fill()),
        ));
        tree.layout(Size::new(300.0, 200.0), &metrics);

        let (bar, max_offset) = {
            let list = tree.node_as_mut::<ListView>("list").expect("list node");
            assert!(list.show_bar);
            assert_eq!(list.bar.rect, Rect::new(288.0, 0.0, 12.0, 200.0));
            assert_eq!(
                list.bar.thumb().h,
                48.0,
                "2x DPI 下滑块最小高度必须是 24px × 2"
            );
            (list.bar.rect, list.max_offset())
        };
        assert_eq!(max_offset, 1800.0);

        let thumb_center = Pos::new(bar.x + bar.w * 0.5, bar.y + 24.0);
        assert_eq!(
            tree.hit_test(thumb_center).as_deref(),
            Some("list"),
            "滚动条槽在自身可命中矩形内，不能被内容区 clip 排除"
        );
        assert_eq!(tree.cursor_at(thumb_center), y901_ui::Cursor::Pointer);

        assert_eq!(
            tree.dispatch(&UiEvent::MouseDown {
                pos: thumb_center,
                button: y901_ui::MouseButton::Right,
                modifiers: Modifiers::default(),
            }),
            EventResult::Ignored
        );
        {
            let list = tree.node_as_mut::<ListView>("list").expect("list node");
            assert!(!list.bar.dragging, "非左键不得启动滚动条拖拽");
            assert_eq!(list.selected_index(), None);
        }

        assert_eq!(
            tree.dispatch(&UiEvent::MouseDown {
                pos: thumb_center,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            }),
            EventResult::Handled,
            "抓住滑块中心按下不得首帧跳变"
        );
        {
            let list = tree.node_as_mut::<ListView>("list").expect("list node");
            assert!(list.bar.dragging);
            assert_eq!(list.offset(), 0.0);
            assert_eq!(list.selected_index(), None);
        }

        let bottom_center = Pos::new(bar.x + bar.w * 0.5, bar.bottom() - 24.0);
        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove { pos: bottom_center }),
            EventResult::Relayout
        );
        tree.layout(Size::new(300.0, 200.0), &metrics);
        {
            let list = tree.node_as_mut::<ListView>("list").expect("list node");
            assert!(list.bar.dragging);
            assert!(
                (list.offset() - max_offset).abs() < 0.01,
                "滑块中心拖到轨道底部时必须到达最大偏移，实际 {}",
                list.offset()
            );
        }

        assert_eq!(
            tree.dispatch(&UiEvent::MouseUp {
                pos: Pos::new(10.0, 50.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            }),
            EventResult::Redraw
        );
        tree.layout(Size::new(300.0, 200.0), &metrics);
        assert_eq!(
            tree.dispatch(&UiEvent::MouseMove {
                pos: Pos::new(10.0, 10.0),
            }),
            EventResult::Redraw
        );
        let list = tree.node_as_mut::<ListView>("list").expect("list node");
        assert!(!list.bar.dragging);
        assert!((list.offset() - max_offset).abs() < 0.01);
    }

    #[test]
    fn non_left_row_click_does_not_select_focus_or_emit() {
        let active = Rc::new(Cell::new(usize::MAX));
        let active_cb = Rc::clone(&active);
        let selection_calls = Rc::new(Cell::new(0u32));
        let selection_calls_cb = Rc::clone(&selection_calls);
        let selected_rows = Rc::new(RefCell::new(Vec::<usize>::new()));
        let selected_rows_cb = Rc::clone(&selected_rows);
        let mut list = ListView::new("list", 20.0)
            .len(5)
            .selected(Some(1))
            .on_row_selected(move |row| active_cb.set(row))
            .on_selection_changed(move |_row, rows| {
                selection_calls_cb.set(selection_calls_cb.get() + 1);
                *selected_rows_cb.borrow_mut() = rows;
            })
            .select_command(y901_ui::Command::app("list:picked", y901_ui::Json::Null));
        layout_five_rows(&mut list);

        for button in [y901_ui::MouseButton::Right, y901_ui::MouseButton::Middle] {
            let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
            assert_eq!(
                list.event(
                    &mut ctx,
                    &UiEvent::MouseDown {
                        pos: Pos::new(10.0, 50.0),
                        button,
                        modifiers: Modifiers::default(),
                    }
                ),
                EventResult::Ignored
            );
            assert!(ctx.focus_request.is_none());
            assert!(ctx.commands.is_empty());
            assert_eq!(list.selected_index(), Some(1));
            assert_eq!(list.selected_indices(), vec![1]);
            assert_eq!(list.anchor, Some(1));
        }
        assert_eq!(active.get(), usize::MAX);
        assert_eq!(selection_calls.get(), 0);
        assert!(selected_rows.borrow().is_empty());

        let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(10.0, 50.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("list"));
        assert_eq!(list.selected_index(), Some(2));
        assert_eq!(list.selected_indices(), vec![2]);
        assert_eq!(list.anchor, Some(2));
        assert_eq!(active.get(), 2);
        assert_eq!(selection_calls.get(), 1);
        assert_eq!(*selected_rows.borrow(), vec![2]);
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn non_left_up_does_not_end_scrollbar_drag() {
        let mut list = ListView::new("list", 20.0)
            .len(100)
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut list);
        let on_bar = Pos::new(
            list.bar.rect.x + list.bar.rect.w * 0.5,
            list.bar.rect.y + list.bar.rect.h * 0.35,
        );

        let mut down_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: on_bar,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert!(list.bar.dragging);

        let mut wrong_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut wrong_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 20.0),
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(list.bar.dragging, "非左键抬起不得结束左键滚动条拖拽");
        assert!(wrong_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 20.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!list.bar.dragging);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn list_state_roundtrip_restores_offset_and_visible_range() {
        let mut source = big_list(Rc::new(Cell::new(0)));
        layout_five_rows(&mut source);
        assert!(source.set_offset(1234.5));

        let state = source.save_state().expect("list state");
        let mut restored = big_list(Rc::new(Cell::new(0)));
        layout_five_rows(&mut restored);
        restored.restore_state(state);

        assert!(
            (restored.offset() - 1234.5).abs() < 0.01,
            "offset 应往返一致，实际 {}",
            restored.offset()
        );
        assert_eq!(
            restored.visible_range(),
            61..67,
            "恢复后可见区应对应新的偏移"
        );
    }

    #[test]
    fn list_state_roundtrip_continues_scrollbar_drag() {
        let mut source = big_list(Rc::new(Cell::new(0)));
        layout_five_rows(&mut source);
        assert!(source.show_bar);
        let start = Pos::new(
            source.bar.rect.x + source.bar.rect.w * 0.5,
            source.bar.rect.y + source.bar.rect.h * 0.35,
        );
        let mut down_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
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
        assert!(source.bar.dragging);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("list".to_string()))
        );
        let state = source.save_state().expect("list state");

        let mut restored = big_list(Rc::new(Cell::new(0)));
        layout_five_rows(&mut restored);
        restored.restore_state(state);
        assert!(restored.bar.dragging, "活动滚动条拖拽必须随快照迁移");
        let before = restored.offset();

        let mut move_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(
                        restored.bar.rect.x + restored.bar.rect.w * 0.5,
                        restored.bar.rect.y + restored.bar.rect.h * 0.9,
                    ),
                }
            ),
            EventResult::Relayout
        );
        assert!(
            restored.offset() > before,
            "恢复后的列表必须继续消费拖拽移动"
        );

        let mut up_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(295.0, 90.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!restored.bar.dragging);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn list_state_restore_clamps_offset_to_shorter_list() {
        let mut source = ListView::new("list", 20.0)
            .len(100)
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut source);
        assert!(source.set_offset(1500.0));
        let state = source.save_state().expect("list state");

        let mut shorter = ListView::new("list", 20.0)
            .len(30)
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut shorter);
        shorter.restore_state(state);

        assert!((shorter.max_offset() - 500.0).abs() < 0.01);
        assert!((shorter.offset() - shorter.max_offset()).abs() < 0.01);
        assert_eq!(shorter.visible_range(), 25..30);
    }

    #[test]
    fn list_state_restore_ignores_non_finite_offset() {
        let mut list = ListView::new("list", 20.0)
            .len(100)
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut list);
        assert!(list.set_offset(137.0));
        let offset = list.offset();

        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            list.restore_state(Box::new(ListViewSnapshot {
                offset: invalid,
                bar_dragging: false,
            }));
            assert!(
                (list.offset() - offset).abs() < 0.01,
                "非有限偏移必须保持当前 offset"
            );
        }
    }

    #[test]
    fn list_state_restore_preserves_new_selection() {
        let mut source = ListView::new("list", 20.0)
            .len(100)
            .selected(Some(4))
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut source);
        assert!(source.set_offset(800.0));
        let state = source.save_state().expect("list state");

        let mut restored = ListView::new("list", 20.0)
            .len(100)
            .selected(Some(1))
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut restored);
        restored.restore_state(state);

        assert!((restored.offset() - 800.0).abs() < 0.01);
        assert_eq!(restored.selected_index(), Some(1));
        assert_eq!(restored.selected_indices(), vec![1]);
        assert_eq!(restored.anchor_index(), Some(1));
    }

    #[test]
    fn list_state_restore_ignores_wrong_type() {
        let mut list = ListView::new("list", 20.0)
            .len(100)
            .flex_item(FlexItem::fill());
        layout_five_rows(&mut list);
        assert!(list.set_offset(42.0));
        let offset = list.offset();

        list.restore_state(Box::new(7u32));

        assert!((list.offset() - offset).abs() < 0.01);
    }

    #[test]
    fn focus_ring_tracks_pointer_keyboard_source_and_mouse_click_requests_focus() {
        let tokens = custom_tokens();
        let metrics = ProbeMetrics { scale: 1.0, tokens };
        let viewport = Rect::new(2.0, 3.0, 300.0, 100.0);
        let mut list = ListView::new("list", 20.0).len(5);
        layout_with_metrics(&mut list, &metrics, viewport);

        let mut down_ctx = EventCtx::new(None, Size::new(320.0, 140.0));
        mouse_down(&mut list, &mut down_ctx, 10.0, Modifiers::default());
        assert_eq!(
            down_ctx.focus_request.as_deref(),
            Some("list"),
            "点击行必须把焦点交给列表"
        );
        assert_eq!(list.selected_index(), Some(0));
        assert_eq!(
            list.cursor_at(Pos::new(10.0, 10.0)),
            y901_ui::Cursor::Pointer,
            "可交互行使用指针光标"
        );

        let theme = Theme::DARK.with_tokens(tokens);
        let mut pointer_ctx = EventCtx::new(Some("list".to_string()), Size::new(320.0, 140.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            list.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut pointer_rec = DrawRecorder::new(theme, 1.0);
        list.render(&mut pointer_rec);
        assert!(
            pointer_rec
                .strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针来源聚焦不得绘制焦点环"
        );
        assert!(pointer_rec.opacity_pushes.is_empty());
        assert_eq!(
            pointer_rec
                .fills
                .iter()
                .find(|fill| fill.rect == viewport)
                .expect("列表表面背景")
                .color,
            theme.style(Role::LIST, State::Focused).bg,
            "聚焦表面颜色来自主题槽位"
        );

        let mut focus_ctx = EventCtx::new(Some("list".to_string()), Size::new(320.0, 140.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            list.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "焦点来源从指针切到键盘时焦点环可见性必须刷新"
        );
        let mut focus_rec = DrawRecorder::new(theme, 1.0);
        list.render(&mut focus_rec);
        let ring = focus_rec
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘聚焦必须绘制主题焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(ring.radius, 0.0, "矩形列表的焦点环保持直角");
        assert_eq!(
            ring.rect,
            Rect::new(
                viewport.x + tokens.focus_ring.offset,
                viewport.y + tokens.focus_ring.offset,
                viewport.w - tokens.focus_ring.offset * 2.0,
                viewport.h - tokens.focus_ring.offset * 2.0,
            )
        );

        let mut blur_ctx = EventCtx::new(Some("list".to_string()), Size::new(320.0, 140.0));
        assert_eq!(
            list.event(&mut blur_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut blur_rec = DrawRecorder::new(theme, 1.0);
        list.render(&mut blur_rec);
        assert!(blur_rec
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
    }

    #[test]
    fn scrollbar_gutter_and_focus_ring_scale_with_theme_tokens_and_dpi() {
        let tokens = custom_tokens();
        let metrics = ProbeMetrics { scale: 2.0, tokens };
        let viewport = Rect::new(0.0, 0.0, 300.0, 100.0);
        let mut list = ListView::new("list", 20.0).len(100);
        layout_with_metrics(&mut list, &metrics, viewport);

        let expected_gutter = (tokens.spacing.xs + tokens.radius.sm) * 2.0;
        assert!(list.show_bar);
        assert_eq!(
            list.bar.rect,
            Rect::new(300.0 - expected_gutter, 0.0, expected_gutter, 100.0),
            "滚动条槽宽必须来自间距/圆角令牌并乘 DPI"
        );
        assert_eq!(list.inner.w, 300.0 - expected_gutter);

        let mut focus_ctx = EventCtx::new(Some("list".to_string()), Size::new(300.0, 100.0));
        focus_ctx.focus_visible = true;
        list.event(&mut focus_ctx, &UiEvent::Focus(true));

        let mut recorder = DrawRecorder::new(Theme::DARK.with_tokens(tokens), 2.0);
        list.render(&mut recorder);
        let track = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == list.bar.rect)
            .expect("滚动条轨道使用同一槽宽");
        assert_eq!(
            track.color,
            Theme::DARK.style(Role::SCROLLBAR, State::Disabled).bg
        );

        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("高 DPI 下仍应绘制焦点环");
        let offset = tokens.focus_ring.offset * 2.0;
        assert_eq!(ring.width, tokens.focus_ring.width * 2.0);
        assert_eq!(
            ring.rect,
            Rect::new(
                viewport.x + offset,
                viewport.y + offset,
                viewport.w - offset * 2.0,
                viewport.h - offset * 2.0,
            )
        );
    }

    #[test]
    fn disabled_list_rejects_all_input_and_exposes_consistent_semantics() {
        let selected = Rc::new(Cell::new(0usize));
        let selected_cb = selected.clone();
        let mut list = ListView::new("list", 20.0)
            .len(24)
            .disabled(true)
            .on_row_selected(move |row| selected_cb.set(selected_cb.get() + row + 1));
        layout_five_rows(&mut list);

        assert!(list.is_disabled());
        assert!(!list.focusable(), "禁用列表不得进入 Tab 顺序");
        assert!(list.semantics().disabled);
        assert!(
            list.semantics().actions.is_empty(),
            "禁用列表不得声明不可执行的动作"
        );
        assert_eq!(list.cursor(), y901_ui::Cursor::Default);
        assert!(list.show_bar);

        let mut hover_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut hover_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, 10.0),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(list.hovered, None, "禁用态不得建立 hover 视效");

        let bar_pos = Pos::new(
            list.bar.rect.x + list.bar.rect.w * 0.5,
            list.bar.rect.y + list.bar.rect.h * 0.35,
        );
        let mut bar_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut bar_ctx,
                &UiEvent::MouseDown {
                    pos: bar_pos,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored,
            "禁用列表不得启动滚动条拖拽"
        );
        assert!(bar_ctx.pointer_capture.is_none());
        assert!(!list.bar.dragging);

        let mut click_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut click_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(10.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(click_ctx.focus_request.is_none());
        assert_eq!(list.selected_index(), None);
        assert_eq!(selected.get(), 0);

        let mut wheel_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut wheel_ctx,
                &UiEvent::Wheel {
                    pos: Pos::new(10.0, 10.0),
                    delta: -120.0,
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(list.offset(), 0.0);

        let mut key_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(list.selected_index(), None);

        let mut action_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut action_ctx,
                &UiEvent::Action {
                    name: "select_row".to_string(),
                    args: y901_ui::Json::obj().set("index", 0),
                }
            ),
            EventResult::Ignored
        );
        assert!(action_ctx.commands.is_empty());
        assert_eq!(selected.get(), 0);

        let rows = list.a11y_virtual_children();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|row| row.semantics.disabled));
        assert!(rows.iter().all(|row| row.semantics.actions.is_empty()));
        assert!(list
            .a11y_virtual_event(
                "list#item0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                }
            )
            .is_none());

        assert!(!list.set_disabled(true), "重复禁用不报告变化");
        assert!(list.set_disabled(false));
        assert!(!list.is_disabled());
        assert!(list.focusable());
        assert_eq!(
            list.cursor_at(Pos::new(10.0, 10.0)),
            y901_ui::Cursor::Pointer
        );
        let mut enabled_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut enabled_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(list.selected_index(), Some(0));
        assert_eq!(
            selected.get(),
            0,
            "纯方向键导航沿用既有语义：只移动选择，不触发 on_row_selected"
        );
        assert_eq!(
            list.event(
                &mut enabled_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(selected.get(), 1, "Enter 确认仍走 on_row_selected 回调");
    }

    #[test]
    fn set_disabled_clears_transient_state_without_losing_selection_or_offset() {
        let mut list = ListView::new("list", 20.0)
            .len(100)
            .multi_select(true)
            .selected(Some(3));
        layout_five_rows(&mut list);
        assert!(list.select_many([1, 3]));
        assert!(list.scroll_to_row(30));

        let mut hover_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        assert_eq!(
            list.event(
                &mut hover_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(10.0, 10.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(list.hovered, Some(30), "滚动后命中当前可见的数据行");

        let mut focus_ctx = EventCtx::new(Some("list".to_string()), Size::new(300.0, 100.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            list.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(list.focused && list.focus_visible);

        let bar_pos = Pos::new(
            list.bar.rect.x + list.bar.rect.w * 0.5,
            list.bar.rect.y + list.bar.rect.h * 0.35,
        );
        let mut drag_ctx = EventCtx::new(None, Size::new(300.0, 100.0));
        let _ = list.event(
            &mut drag_ctx,
            &UiEvent::MouseDown {
                pos: bar_pos,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(list.bar.dragging);
        let offset = list.offset();
        let selection = list.selected_indices();

        assert!(list.set_disabled(true));
        assert_eq!(list.hovered, None, "禁用后悬停视效立即清空");
        assert!(!list.bar.dragging, "禁用后滚动条拖拽立即清空");
        assert!(!list.focused && !list.focus_visible, "禁用后焦点环立即清空");
        assert_eq!(list.offset(), offset, "禁用不得改变滚动位置");
        assert_eq!(list.selected_indices(), selection, "禁用不得丢失选择");

        assert!(list.set_disabled(false));
        assert!(list.focusable());
        assert_eq!(list.offset(), offset);
        assert_eq!(list.selected_indices(), selection);
    }

    #[test]
    fn disabled_render_applies_opacity_token_to_surface_scrollbar_and_painter() {
        let tokens = custom_tokens();
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = ProbeMetrics { scale: 1.0, tokens };
        let viewport = Rect::new(0.0, 0.0, 300.0, 100.0);
        let mut list = ListView::new("list", 20.0)
            .len(100)
            .disabled(true)
            .selected(Some(0))
            .painter(|i, rect, ctx| {
                ctx.fill_rect(
                    Rect::new(rect.x + 1.0, rect.y + 1.0, 3.0, 3.0),
                    Color::WHITE,
                );
                ctx.fill_round_rect(
                    Rect::new(rect.x + 6.0, rect.y + 1.0, 3.0, 3.0),
                    Color::WHITE,
                    1.0,
                );
                ctx.stroke_rect(
                    Rect::new(rect.x + 12.0, rect.y + 1.0, 3.0, 3.0),
                    Color::WHITE,
                    1.0,
                );
                ctx.draw_text(
                    Pos::new(rect.x + 16.0, rect.y + 2.0),
                    &format!("row {i}"),
                    &TextStyle::fg(Color::WHITE),
                );
            });
        layout_with_metrics(&mut list, &metrics, viewport);

        let mut recorder = DrawRecorder::new(theme, 1.0);
        list.render(&mut recorder);

        assert_eq!(recorder.opacity_pushes, vec![tokens.disabled_opacity]);
        assert!(
            recorder.opacity_stack.is_empty(),
            "opacity push/pop 必须配对"
        );
        assert!(!recorder.opacity_mismatch);
        assert_eq!(recorder.clip_depth, 0);
        assert!(!recorder.fills.is_empty());
        assert!(!recorder.strokes.is_empty());
        assert!(!recorder.texts.is_empty());
        assert!(recorder
            .fills
            .iter()
            .all(|fill| fill.opacity == tokens.disabled_opacity));
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| (fill.radius - 1.0).abs() < 0.001),
            "painter 的圆角填充也必须被记录"
        );
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.opacity == tokens.disabled_opacity));
        assert!(recorder
            .texts
            .iter()
            .all(|text| text.opacity == tokens.disabled_opacity));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));

        assert_eq!(
            recorder
                .fills
                .iter()
                .find(|fill| fill.rect == viewport)
                .expect("禁用列表表面")
                .color,
            theme.style(Role::LIST, State::Disabled).bg
        );
        assert!(recorder.fills.iter().any(|fill| {
            fill.color == theme.style(Role::LIST_ITEM, State::Selected).bg && fill.rect.h == 20.0
        }));
        assert!(recorder.fills.iter().any(|fill| fill.rect == list.bar.rect));
        assert!(recorder
            .texts
            .iter()
            .any(|text| text.text.starts_with("row ")));
        assert!(recorder
            .texts
            .iter()
            .any(|text| text.text == "row 0" && text.origin == Pos::new(16.0, 2.0)));
        assert_eq!(list.selected_index(), Some(0), "渲染禁用列表不得丢失选择");
    }

    #[test]
    fn typography_list_view_from_strings_uses_styled_geometry_and_draw() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut legacy = ListView::from_strings("legacy.list", vec!["alpha".into(), "beta".into()]);
        let legacy_probe = StyledProbe::default();
        layout_with_metrics(
            &mut legacy,
            &legacy_probe,
            Rect::new(0.0, 0.0, 200.0, 100.0),
        );
        assert_eq!(legacy_probe.line_height_styled_calls.get(), 0);
        assert_eq!(legacy.row_height_at(0), 20.0);
        assert_eq!(legacy.content_height(), 40.0);
        assert_eq!(legacy.ink_overflow(&legacy_probe), None);
        let mut legacy_draw = DrawRecorder::new(Theme::DARK, 1.0);
        legacy.render(&mut legacy_draw);
        let legacy_texts: Vec<(&str, Pos)> = legacy_draw
            .texts
            .iter()
            .map(|text| (text.text.as_str(), text.origin))
            .collect();
        assert_eq!(
            legacy_texts,
            vec![("alpha", Pos::new(8.0, 2.0)), ("beta", Pos::new(8.0, 22.0))],
            "未设置 typography 时必须保持原有 legacy 文本原点"
        );

        let mut styled = ListView::from_strings("styled.list", vec!["alpha".into(), "beta".into()])
            .typography(typography.clone());
        let metrics = StyledProbe::default();
        let mut cache = LayoutCache::new();
        styled.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        assert!(
            metrics.line_height_styled_calls.get() >= 1,
            "styled 行高必须来自 TextMetrics::line_height_styled"
        );
        assert_eq!(styled.row_height_at(0), STYLED_HEIGHT + 4.0);
        assert_eq!(styled.row_height_at(1), STYLED_HEIGHT + 4.0);
        assert_eq!(styled.content_height(), 2.0 * (STYLED_HEIGHT + 4.0));
        assert_eq!(styled.ink_overflow(&metrics), Some(6.0));
        styled.arrange(Rect::new(0.0, 0.0, 200.0, 100.0), &metrics, &mut cache);
        assert_eq!(
            styled.full_row_rect(0),
            Some(Rect::new(0.0, 0.0, 200.0, STYLED_HEIGHT + 4.0))
        );
        assert_eq!(
            styled.full_row_rect(1),
            Some(Rect::new(
                0.0,
                STYLED_HEIGHT + 4.0,
                200.0,
                STYLED_HEIGHT + 4.0
            ))
        );

        let mut render_probe = StyledProbe::default();
        styled.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        let texts: Vec<&str> = calls.iter().map(|call| call.text.as_str()).collect();
        assert_eq!(texts, vec!["alpha", "beta"]);
        for (row, call) in calls.iter().enumerate() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
            assert!((call.origin.x - 8.0).abs() < 1e-4, "row {row} x");
            let expected_y =
                row as f32 * (STYLED_HEIGHT + 4.0) + ((STYLED_HEIGHT + 4.0) - STYLED_HEIGHT) * 0.5;
            assert!((call.origin.y - expected_y).abs() < 1e-4, "row {row} y");
        }
    }

    #[test]
    fn typography_list_view_raises_provider_rows_to_fit_styled_line_height() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let metrics = StyledProbe::default();
        let viewport = Rect::new(0.0, 0.0, 200.0, 100.0);
        let mut legacy = ListView::new("legacy.provider", 20.0).len(2);
        legacy.set_row_height_provider(|row| if row == 0 { 10.0 } else { 40.0 });
        layout_with_metrics(&mut legacy, &metrics, viewport);
        assert_eq!(legacy.row_height_at(0), 10.0);
        assert_eq!(legacy.row_height_at(1), 40.0);
        assert_eq!(legacy.content_height(), 50.0);

        let mut styled = ListView::new("styled.provider", 20.0)
            .len(2)
            .typography(probe_typography());
        styled.set_row_height_provider(|row| if row == 0 { 10.0 } else { 40.0 });
        layout_with_metrics(&mut styled, &metrics, viewport);
        assert_eq!(styled.row_height_at(0), STYLED_HEIGHT + 4.0);
        assert_eq!(styled.row_height_at(1), 40.0, "更高行高保持提供者语义");
        assert_eq!(styled.content_height(), STYLED_HEIGHT + 4.0 + 40.0);
        assert_eq!(
            styled.full_row_rect(1),
            Some(Rect::new(0.0, STYLED_HEIGHT + 4.0, 200.0, 40.0))
        );
    }

    #[test]
    fn render_only_metrics_changes_reflow_typography_list_rows_without_arrange() {
        use crate::typography_test_support::{probe_typography, ReflowProbe};
        use y901_ui::FontGeneration;

        let mut list = ListView::from_strings("reflow.list", vec!["a".into(), "b".into()])
            .typography(probe_typography());
        let base = ReflowProbe::new(1.0, FontGeneration::legacy(1), 20.0);
        let mut cache = LayoutCache::new();
        list.measure(
            &base,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        list.arrange(Rect::new(10.0, 20.0, 200.0, 100.0), &base, &mut cache);
        assert_eq!(list.row_height_at(0), 24.0);
        assert_eq!(
            list.full_row_rect(1),
            Some(Rect::new(10.0, 44.0, 200.0, 24.0))
        );

        let generation = FontGeneration::legacy(2);
        let mut scaled = ReflowProbe::new(2.0, generation, 50.0);
        list.render(&mut scaled);
        let expected_bar_w = scrollbar_width(*scaled.theme().tokens(), 2.0);

        assert_eq!(list.layout_scale, 2.0);
        assert_eq!(list.layout_generation, Some(generation));
        assert_eq!(list.row_height_at(0), 58.0);
        assert_eq!(list.row_height_at(1), 58.0);
        assert_eq!(list.content_height(), 116.0);
        assert_eq!(
            list.full_row_rect(1),
            Some(Rect::new(10.0, 78.0, 200.0 - expected_bar_w, 58.0))
        );
        let texts: Vec<(&str, Pos)> = scaled
            .draws
            .iter()
            .map(|call| (call.text.as_str(), call.origin))
            .collect();
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].0, "a");
        assert_eq!(texts[1].0, "b");
        assert!(scaled.draws.iter().all(|call| call.typography.is_some()));
        assert!((texts[0].1.x - 18.0).abs() < 1e-4);
        assert!((texts[0].1.y - 24.0).abs() < 1e-4);
        assert!((texts[1].1.x - 18.0).abs() < 1e-4);
        assert!((texts[1].1.y - 82.0).abs() < 1e-4);
        assert!(scaled.clips_balanced());
        assert!(
            list.show_bar,
            "render-only 行高增长越过视口后必须显示滚动条"
        );
        assert!(list.bar.visible);
        assert_eq!(list.inner.w, 200.0 - expected_bar_w);
        assert_eq!(
            list.bar.rect,
            Rect::new(10.0 + 200.0 - expected_bar_w, 20.0, expected_bar_w, 100.0)
        );
        assert!((list.bar.thumb_ratio - (100.0 / 116.0)).abs() < 1e-4);

        let mut shrunk = ReflowProbe::new(1.0, FontGeneration::legacy(3), 20.0);
        list.render(&mut shrunk);
        assert!(!list.show_bar, "内容重新落入视口后必须收起滚动条");
        assert!(!list.bar.visible);
        assert_eq!(list.inner.w, 200.0);
        assert!(shrunk.clips_balanced());
    }

    #[test]
    fn typography_list_view_painter_overrides_from_strings_and_uses_styled_geometry() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let painted = Rc::new(RefCell::new(Vec::<(usize, Rect)>::new()));
        let sink = Rc::clone(&painted);
        let painter_style = probe_typography();
        let mut list = ListView::from_strings("paint.override", vec!["hidden".into()])
            .painter(move |index, rect, ctx| {
                sink.borrow_mut().push((index, rect));
                let style = TextStyle::fg(Color::WHITE);
                ctx.draw_text_styled(
                    Pos::new(rect.x + 4.0, rect.y),
                    "custom",
                    &style,
                    &painter_style,
                );
            })
            .typography(probe_typography());
        let metrics = StyledProbe::default();
        layout_with_metrics(&mut list, &metrics, Rect::new(0.0, 0.0, 120.0, 60.0));
        assert_eq!(list.row_height_at(0), STYLED_HEIGHT + 4.0);
        let mut probe = StyledProbe::default();
        list.render(&mut probe);
        assert_eq!(
            *painted.borrow(),
            vec![(0, Rect::new(0.0, 0.0, 120.0, STYLED_HEIGHT + 4.0))]
        );
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 1, "默认 from_strings 文本不得再画一次");
        assert_eq!(calls[0].text, "custom");
        assert_eq!(probe.legacy_draws.get(), 0);
    }
}
