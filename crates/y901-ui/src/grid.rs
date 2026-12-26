//! Grid 布局：按列/行轨道分配空间。
//!
//! ## 定位方式：自动流 + 显式 `place` / `span`
//!
//! 未显式定位的子控件按树序从左到右、从上到下填入第一个可用格；
//! `place(id, col, row)` 显式指定单元格区间，`span(id, cols, rows)` 只声明
//! 自动流项的跨格尺寸。两者互斥：`place` 成功会清除该 id 之前的 `span`；
//! 先 `place` 后 `span` 时以 `place` 为准并忽略本次 `span`（警告一次）。
//! 显式定位与自动流共用一张占用表，冲突在 `place` 时立即返回 `Err`。
//!
//! ## 隐式行
//!
//! 声明的行轨道用完后，自动流和显式 `place` 都会在底部使用隐式行
//! （`GridTrack::Auto`），不会回退到 `(0,0)` 与其他子控件重叠。列数由构造时的
//! 列轨道固定，不生成隐式列。
//!
//! ## 内在尺寸
//!
//! `min_content_size` / `max_content_size` 按子项真实内在尺寸与轨道规则求
//! 自然尺寸（`Fraction` 在无确定可用空间时按内容宽度计），不提交正式
//! `measure` / `arrange` 快照。
//!
//! ## 轨道
//!
//! - `Fixed`：固定像素长度；
//! - `Fraction`：按权重瓜分剩余空间；
//! - `Auto`：取轨道内子控件的内容尺寸；
//! - `MinMax`：内容自适应但夹在 `[min, max]` 内（`max` 可为 `f32::INFINITY`）。
//!
//! 跨格约束按 `(跨度, 起点)` 顺序求解：先扣除区间内部间距，再按轨道增长上限
//! 分配缺口；所有相关轨道都触顶时才均摊超出上限的部分，避免跨格内容被裁掉。

use y901_core::interval::IntervalSet;

use crate::layout::LayoutCache;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::{
    Constraints, Edges, EventCtx, EventResult, Rect, RenderCtx, Role, Semantics, Size, TextMetrics,
    UiEvent, Widget,
};

/// 把轨道表里的非法值（NaN / ±∞ / 负数）收敛为 `Fixed(0)`。
///
/// 为什么在入口做：`Fixed(NaN)` 会让轨道长度与子控件矩形变成 NaN，
/// 而 NaN 矩形在光栅化里是"不可见但不报错"——难排查。
fn sanitize_tracks(tracks: Vec<GridTrack>) -> Vec<GridTrack> {
    tracks
        .into_iter()
        .map(|t| match t {
            GridTrack::Fixed(v) if !v.is_finite() || v < 0.0 => GridTrack::Fixed(0.0),
            GridTrack::Fraction(f) if !f.is_finite() || f < 0.0 => GridTrack::Fraction(0.0),
            GridTrack::MinMax { min, max } => {
                let min = if min.is_finite() && min > 0.0 {
                    min
                } else {
                    0.0
                };
                let max = if max.is_nan() || max < min {
                    min
                } else if max == f32::INFINITY {
                    f32::INFINITY
                } else if !max.is_finite() {
                    min
                } else {
                    max
                };
                GridTrack::MinMax { min, max }
            }
            other => other,
        })
        .collect()
}

/// 一条轨道的尺寸策略。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridTrack {
    /// 固定像素长度
    Fixed(f32),
    /// 按比例瓜分**有界可用空间**的剩余部分（类似 CSS 的 `fr`）。
    ///
    /// 当前不实现 CSS `minmax(auto, 1fr)` 的自动 min-content 下限：可用空间
    /// 不足时 `Fraction` 轨道可以缩到内容以下并溢出。需要内容下限时使用
    /// `Auto` 或 `MinMax`；在无确定可用空间的内在尺寸查询中按内容宽度计。
    Fraction(f32),
    /// 按该轨道内子控件的内容尺寸自适应
    Auto,
    /// 内容自适应但限制在 `[min, max]`（像素；`max` 可为 `f32::INFINITY`）。
    ///
    /// 单格内容会被夹到 `[min, max]`；跨格约束与 `Fixed` 一样仍可把轨道
    /// 撑到超过 `max`，避免跨格内容被硬上限裁掉。
    MinMax {
        /// 轨道下限（非 NaN、非负）。
        min: f32,
        /// 轨道上限；`f32::INFINITY` 表示无上限。
        max: f32,
    },
}

impl GridTrack {
    /// 比例权重（非 `Fraction` 返回 `None`）。
    fn fraction(self) -> Option<f32> {
        match self {
            GridTrack::Fraction(f) => Some(f.max(0.0)),
            _ => None,
        }
    }
}

/// 二维网格容器。
pub struct Grid {
    id: String,
    cols: Vec<GridTrack>,
    rows: Vec<GridTrack>,
    gap: (f32, f32),
    padding: Edges,
    children: Vec<Box<dyn Widget>>,
    rect: Rect,
    /// `measure` 算出的轨道长度，供 `arrange` 复用
    col_widths: Vec<f32>,
    /// 在 Flex 中的尺寸约束
    item: crate::FlexItem,
    row_heights: Vec<f32>,
    /// `measure` 阶段算出的**每列内容宽**。
    ///
    /// 供 `arrange` 在"最终 rect 与 measure 约束不同"时**重解轨道**用 —— 见 `arrange` 里的说明。
    col_content: Vec<f32>,
    /// `measure` 阶段算出的**每行内容高**（同上）。
    row_content: Vec<f32>,
    /// `measure` 第一遍得到的每个子项原始尺寸。
    ///
    /// `arrange` 的最终宽度可能和 `measure` 约束不同。高度回填必须从这些
    /// 原始尺寸重建行内容，不能在上一次回填结果上继续取 `max`，否则窗口
    /// 变宽后文本行数减少，旧的高度会永久残留。
    child_sizes: Vec<Size>,
    /// 每个子控件的 min-content 宽度（与 `children` 下标对齐）。
    ///
    /// 只在 `Auto` 轨道放不下、需要从 max-content 向 min-content 压缩时
    /// 才测量并缓存；正常宽裕布局不会多跑一遍文本排版。`arrange` 的最终
    /// 宽度可能比 `measure` 更窄，因此这里必须按子项缓存，而不能只存
    /// 每列的汇总值——跨格控件需要自己的下限。
    child_min_widths: Vec<f32>,
    /// 显式定位：子控件 id → 占用区间。未出现在这里的走顺序排布。
    placements: HashMap<String, GridSpan>,
    /// 每行一个列占用集；二维冲突检测就是"所有相关行都不重叠"。
    ///
    /// 为什么是"每行一个一维集"而不是一个二维结构：行与行之间互不影响，
    /// 而列方向是一维区间问题——直接复用 `IntervalSet` 比自造矩阵更少出错。
    occupancy: Vec<IntervalSet>,
    /// 内容版本：`place()` 改变布局时 +1，让布局缓存知道要重算。
    version: u64,
    /// 子控件 id → 下标索引（避免 `place` 里做 O(n) 字符串扫描）。
    ///
    /// 失效机制：`children_mut()` 会把 `index_dirty` 置为 `true`；`place()` 入口发现
    /// 脏标记或长度不匹配时重建。宁可多比一次长度，也不能拿到错的下标。
    id_index: HashMap<String, usize>,
    /// 索引是否可能已失效（`children_mut()` 被调用过）。
    index_dirty: bool,
    /// 自动流子控件声明的跨格尺寸：`id → (列数, 行数)`。
    ///
    /// 与 `placements` **互斥**：`place` 定"在哪"，`span` 只定"多大"，
    /// 位置由自动流找。两者都没调 = 自动流 1×1。
    auto_spans: HashMap<String, (u32, u32)>,
    /// 已经警告过"列数超过整个网格"（防御性路径）的 id。
    ///
    /// 为什么去重：布局每帧都跑，不去重的话一个错误布局会刷屏。
    warned_span_ids: HashSet<String>,
    /// 每个子控件**实际生效**的跨格尺寸（与 `children` 下标对齐）。
    ///
    /// 为什么不直接读 `auto_spans`：声明宽度超过列数时会防御性退化为 1×1，
    /// 渲染必须用实际生效的尺寸，否则会画出一个不存在的跨格区。
    auto_effective: Vec<(u32, u32)>,
    /// 自动落位缓存（与 `children` 下标对齐）。
    ///
    /// 为什么要缓存：`auto_cells` 本身是 O(n·rows·cols)。若 `cell_of(i)`
    /// 每次都重算，布局就退化为 **O(n²·rows·cols)**——实测在 10k 节点上直接卡死。
    auto_cache: Vec<(usize, usize)>,
    /// 列宽 / 行高的**前缀和**（长度 = n+1，`prefix[i]` = 前 i 条轨道的总长）。
    /// `children_clip` 的**顺序访问游标**：上次命中的子控件下标。
    ///
    /// 为什么需要：`children_clip(&self, child_rect)` 只拿到矩形，旧实现用
    /// `children.iter().find(|c| c.rect() == cell_rect)` 线性扫描 —— 每个子节点一次，
    /// 整棵树建索引/绘制时是 **O(n²)**。实测 100×100 网格每帧整树重绘 **64 ms**
    /// （10k × 10k 次矩形比较）。调用方都按 `children` 顺序传 rect，所以从上次命中的
    /// 位置往后扫是**均摊 O(1)**；找不到再回退整圈（语义与原实现一致）。
    clip_cursor: std::cell::Cell<usize>,
    /// 每个子控件的**裁切矩形**（格矩形；跨格控件是区间并集），与 `children` 下标对齐。
    ///
    /// 在 `arrange` 里由 `child_rects()` 的结果缓存：`children_clip` 每帧每子控件都会
    /// 读它。若在里边现算"跨格并集"，就要建前缀和 + 查哈希 —— 实测 100×100 网格的
    /// 整帧重绘会从 0.2ms 涨回几十毫秒。
    child_clip_rects: Vec<Rect>,
    /// 落位缓存是否失效（`place` / `span` / `children_mut` 改过）。
    ///
    /// 为什么不能每帧无条件重算：`auto_cells` 要建"行×列占用位图"并给每个子控件
    /// 找空格，是**布局里最贵的一段**；而绝大多数帧的落位根本没变。
    /// 落位缓存**重算次数**（诊断用）。
    ///
    /// 为什么需要：落位重算是 Grid 最贵的一段（O(子控件数 × 行数)），而"被无关遍历
    /// 标脏"这类退化**不改变任何几何**，光看渲染结果看不出来。暴露计数后测试可以直接
    /// 断言"只读操作不应让它增长"。
    placement_revision: u64,
    cells_dirty: bool,
    /// 本次 measure 是否发现子项高度依赖宽度，供父容器继续传播。
    width_dependent_height: bool,
    /// 最近一次 measure/arrange 的 DPI 缩放。
    ///
    /// `child_rects()` 是纯几何查询，拿不到 `TextMetrics`；绝对定位的
    /// `Px` 偏移与 margin 必须和 `measure`/`arrange` 用同一个 scale，
    /// 否则高 DPI 下绝对定位会漂移。
    scale: f32,
    /// `arrange` 为绝对定位子项回填的高度（与 `children` 下标对齐）。
    ///
    /// `child_rects()` 是纯几何查询，拿不到 `TextMetrics`；若不缓存回填结果，
    /// 公开几何会与真实 `arrange` 结果不一致（文本高度按宽度换行后变高）。
    /// `measure` 会清空它：宽度变了，旧回填值不再可信。
    absolute_heights: Vec<Option<f32>>,
}

impl Grid {
    /// 设置在 Flex 中的尺寸约束（链式）。
    pub fn flex_item(mut self, item: crate::FlexItem) -> Self {
        self.item = item;
        self
    }
    /// 创建网格。
    ///
    /// 输入：`id`、列轨道、行轨道。轨道为空时视为"单条弹性轨道"。
    pub fn new(id: impl Into<String>, cols: Vec<GridTrack>, rows: Vec<GridTrack>) -> Self {
        // 空轨道表本身已被 `resolve_tracks` 当作"单条弹性轨道"，
        // 但调用方传入全 0 宽/高的轨道会让单元格退化成负数。
        // 这里在入口就把"非正值"剔除，保证内部不会出现负尺寸。
        let cols = sanitize_tracks(cols);
        let rows = sanitize_tracks(rows);
        Self {
            id: id.into(),
            cols,
            rows,
            gap: (0.0, 0.0),
            padding: Edges::ZERO,
            children: Vec::new(),
            rect: Rect::ZERO,
            col_widths: Vec::new(),
            item: crate::FlexItem::default(),
            row_heights: Vec::new(),
            col_content: Vec::new(),
            row_content: Vec::new(),
            child_sizes: Vec::new(),
            child_min_widths: Vec::new(),
            placements: HashMap::new(),
            occupancy: Vec::new(),
            version: 0,
            id_index: HashMap::new(),
            index_dirty: false,
            auto_spans: HashMap::new(),
            warned_span_ids: HashSet::new(),
            auto_effective: Vec::new(),
            auto_cache: Vec::new(),
            cells_dirty: true,
            placement_revision: 0,
            clip_cursor: std::cell::Cell::new(0),
            child_clip_rects: Vec::new(),
            width_dependent_height: false,
            scale: 1.0,
            absolute_heights: Vec::new(),
        }
    }

    /// 设置行列间距。
    pub fn gap(mut self, horizontal: f32, vertical: f32) -> Self {
        self.gap = (horizontal.max(0.0), vertical.max(0.0));
        self
    }

    /// 设置内边距。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self
    }

    /// 批量设置子控件（链式）。
    pub fn with_children(mut self, children: Vec<Box<dyn Widget>>) -> Self {
        self.children = children;
        self.rebuild_index();
        self.cells_dirty = true;
        self
    }

    /// 重建 id → 下标索引（同名 id 保留第一个）。
    fn rebuild_index(&mut self) {
        self.id_index.clear();
        for (i, c) in self.children.iter().enumerate() {
            self.id_index.entry(c.id().to_string()).or_insert(i);
        }
        self.index_dirty = false;
    }

    /// 子控件 id 当前是否仍在 `children` 中。
    fn has_child(&self, id: &str) -> bool {
        if !self.index_dirty && self.id_index.len() == self.children.len() {
            self.id_index
                .get(id)
                .and_then(|&index| self.children.get(index))
                .is_some_and(|child| child.id() == id)
        } else {
            self.children.iter().any(|child| child.id() == id)
        }
    }

    /// 清理已删除子控件留下的定位/跨度记录并重建占用表。
    ///
    /// 子控件集合通过 `children_mut()` 变化后，旧 id 的 `placements` /
    /// `auto_spans` 不得继续撑开隐式行、占用格子或污染公开查询。
    fn prune_stale_records(&mut self) {
        if self.index_dirty || self.id_index.len() != self.children.len() {
            self.rebuild_index();
        }
        let live = &self.id_index;
        let placement_before = self.placements.len();
        self.placements.retain(|id, _| live.contains_key(id));
        let placement_removed = self.placements.len() != placement_before;
        self.auto_spans.retain(|id, _| live.contains_key(id));
        self.warned_span_ids.retain(|id| live.contains_key(id));
        if placement_removed {
            self.rebuild_occupancy();
        }
    }

    /// 第 `i` 个子控件落在 `(col, row)`。
    ///
    /// 显式定位过的走 `placement`（见 `child_rects`），这里只处理**自动流**：
    /// 按树序逐个找"第一个未被占用的格子"（行优先），而不是按下标硬算。
    ///
    /// 为什么不能用 `index % cols`：一旦有显式定位，下标与格子就脱钩了。
    /// 例：`place("a", 1..2, 0..1)` 之后，第二个子控件应在 `(0,0)`，而 `index % 2` 会给出 `(1,0)`——那格已被 a 占了。
    fn cell_of(&self, index: usize) -> (usize, usize) {
        // 超出子控件个数的查询（诊断/测试用）退回纯下标映射：
        // 它不对应任何实体控件，也就不受显式定位影响。
        if index >= self.children.len() {
            let cols = self.cols.len().max(1);
            return (index % cols, index / cols);
        }
        if self.auto_cache.is_empty() {
            // 未缓存（例如布局前的探查）：退回纯下标映射，不触发重计算
            let cols = self.cols.len().max(1);
            return (index % cols, index / cols);
        }
        self.auto_cache.get(index).copied().unwrap_or((0, 0))
    }

    /// 保证落位缓存是最新的（两个输出：`auto_cache` / `auto_effective`）。
    ///
    /// `place` / `span` / `children_mut` 会置 `cells_dirty`；正常布局帧里这条路径
    /// **直接返回**，不再重复 O(n·rows) 的找空格。
    fn ensure_cells(&mut self) {
        let cols = self.cols.len().max(1);
        let declared_rows = self.rows.len().max(1);
        if !self.cells_dirty
            && self.auto_cache.len() == self.children.len()
            && self.auto_effective.len() == self.children.len()
        {
            return;
        }
        self.cells_dirty = false;
        self.placement_revision = self.placement_revision.wrapping_add(1);
        self.prune_stale_records();

        // 行数可以增长：声明的行用完后，显式定位与自动流都可以使用底部隐式行。
        // 列数由声明固定，不生成隐式列。
        let mut rows = declared_rows;
        for (id, span) in &self.placements {
            if !self.is_absolute_id(id) {
                rows = rows.max(span.row_end as usize);
            }
        }
        // **扁平占用位图**：`rows × cols` 的 bool 放在一个 Vec 里。
        // 旧实现 `vec![vec![false; cols]; rows]` 是 rows+1 次分配（100×100 网格 = 101 次），
        // 每次重排都付一遍。扁平版只有 1 次分配，缓存局部性也更好。
        let mut taken = vec![false; rows * cols];
        // 绝对定位子项脱离网格流：即使它被误 `place` 过，也不占格。
        // （`place` 的冲突检测仍按显式区间走，但几何上以 absolute 为准。）
        for (id, span) in &self.placements {
            if self.is_absolute_id(id) {
                continue;
            }
            for r in span.row_start as usize..(span.row_end as usize).min(rows) {
                let from = (span.col_start as usize).min(cols);
                let to = (span.col_end as usize).min(cols);
                if from < to {
                    let base = r * cols;
                    taken[base + from..base + to].fill(true);
                }
            }
        }

        // 每行游标 + `first_row`：`first_row` 之前的行**全满**。
        //
        // 为什么必须有 `first_row`：1×1 快路每次都从 r=0 开始扫，行满了就
        // `continue` —— 10k 子控件 × 100 行 = 100 万次空循环（实测就是 Grid 布局
        // 1.2ms 里最大的一块）。有了它，被扫过的满行不会再看第二遍。
        let mut cursor = vec![0usize; rows];
        let mut first_row = 0usize;

        // 直接写进既有缓冲：不再 `out.clone()`（那是一次 O(n) 分配 + 拷贝）。
        let mut out = std::mem::take(&mut self.auto_cache);
        out.clear();
        out.reserve(self.children.len());
        let mut effective = std::mem::take(&mut self.auto_effective);
        effective.clear();
        effective.reserve(self.children.len());
        // 警告先收集，循环结束后再写（否则与 `&self.children` 的借用冲突）
        let mut to_warn: Vec<String> = Vec::new();

        for child in &self.children {
            if child.flex().absolute.is_some() {
                // 绝对定位不参与自动流：位置由 `child_rects` 按内容盒解析。
                out.push((0, 0));
                effective.push((1, 1));
                continue;
            }
            if self.placements.contains_key(child.id()) {
                out.push((0, 0));
                effective.push((1, 1));
                continue;
            }
            let (w, h) = self.auto_spans.get(child.id()).copied().unwrap_or((1, 1));
            let (mut w, mut h) = (w.max(1) as usize, h.max(1) as usize);
            if w > cols {
                // 列数固定，比整个网格还宽的跨格无法满足：防御性退化为 1×1。
                // `span()` 已在入口拒绝这种输入，这里兜住内部直接写表的情况。
                to_warn.push(child.id().to_string());
                w = 1;
                h = 1;
            }

            let mut placed = None;
            if w == 1 && h == 1 {
                // 快路：单格用游标，列只增不减；从 `first_row` 开始扫（之前的行全满）
                let mut r = first_row;
                while r < rows {
                    let mut c = cursor[r];
                    while c < cols && taken[r * cols + c] {
                        c += 1;
                    }
                    cursor[r] = c;
                    if c < cols {
                        taken[r * cols + c] = true;
                        placed = Some((c, r));
                        break;
                    }
                    r += 1;
                }
                if placed.is_none() {
                    // 声明的行全满：追加一条隐式行（`Auto` 轨道由
                    // `effective_row_tracks` 补齐），而不是回退 (0,0) 造成重叠。
                    let r = rows;
                    rows += 1;
                    taken.resize(rows * cols, false);
                    cursor.push(0);
                    taken[r * cols] = true;
                    placed = Some((0, r));
                }
                // 维护 `first_row`（只前进，不回退）
                if placed.is_some() {
                    while first_row < rows && cursor[first_row] >= cols {
                        first_row += 1;
                    }
                }
            } else {
                // 跨格：从 (0,0) 起按行优先找第一个"连续 w 列 × h 行全空"
                // 的起点。超出当前 `rows` 的行视为空，命中后按需追加隐式行。
                let search_rows = rows;
                'search: for r in 0..search_rows {
                    for c in 0..=cols.saturating_sub(w) {
                        let free = (r..r + h).all(|row| {
                            if row >= rows {
                                return true;
                            }
                            let base = row * cols;
                            !taken[base + c..base + c + w].iter().any(|x| *x)
                        });
                        if free {
                            let needed = r + h;
                            if needed > rows {
                                rows = needed;
                                taken.resize(rows * cols, false);
                                cursor.resize(rows, 0);
                            }
                            for row in r..r + h {
                                let base = row * cols;
                                taken[base + c..base + c + w].fill(true);
                            }
                            placed = Some((c, r));
                            break 'search;
                        }
                    }
                }
                if placed.is_none() {
                    // 现有起点都排不下：在底部追加 `h` 条隐式行，从第一列开始放置。
                    let r = rows;
                    rows += h;
                    taken.resize(rows * cols, false);
                    cursor.resize(rows, 0);
                    for row in r..r + h {
                        let base = row * cols;
                        taken[base..base + w].fill(true);
                    }
                    placed = Some((0, r));
                }
            }
            let got_span = placed.is_some() && (w > 1 || h > 1);
            effective.push(if got_span {
                (w as u32, h as u32)
            } else {
                (1, 1)
            });
            out.push(placed.unwrap_or((0, 0)));
        }

        for id in to_warn {
            if self.warned_span_ids.insert(id.clone()) {
                eprintln!("[y901] Grid::span 放不下：{id} 的列跨度超过网格列数，已退化为 1×1");
            }
        }

        self.auto_cache = out;
        self.auto_effective = effective;
    }

    /// 当前生效的行数：声明行数、显式定位终点、自动落位（含隐式行）的最大值。
    fn row_count(&self) -> usize {
        let mut rows = self.rows.len().max(1);
        for (id, span) in &self.placements {
            if !self.has_child(id) || self.is_absolute_id(id) {
                // 已删除子项与绝对定位项都不占行。
                continue;
            }
            rows = rows.max(span.row_end as usize);
        }
        if !self.cells_dirty && self.auto_cache.len() == self.children.len() {
            for (i, &(_, row)) in self.auto_cache.iter().enumerate() {
                let h = self
                    .auto_effective
                    .get(i)
                    .map(|&(_, h)| h.max(1) as usize)
                    .unwrap_or(1);
                rows = rows.max(row + h);
            }
        }
        rows
    }

    /// 子控件 `id` 是否是绝对定位项。
    ///
    /// 索引已建立且长度匹配时走 `id_index` 快路径；`child_rects` 允许在
    /// measure 前调用，索引失效时退回按 id 扫描。
    fn is_absolute_id(&self, id: &str) -> bool {
        let child = if !self.index_dirty && self.id_index.len() == self.children.len() {
            self.id_index
                .get(id)
                .and_then(|&index| self.children.get(index))
        } else {
            self.children.iter().find(|child| child.id() == id)
        };
        child.is_some_and(|child| child.flex().absolute.is_some())
    }

    /// 生成与 `row_count()` 对齐的行轨道。
    ///
    /// 声明行不足时补 `Auto`（隐式行）；声明为空时首行保持"单条弹性轨道"
    /// 的既有语义（`Fraction(1.0)`），后续隐式行仍为 `Auto`。
    fn effective_row_tracks(&self, count: usize) -> Vec<GridTrack> {
        let mut tracks = self.rows.clone();
        if tracks.is_empty() {
            tracks.push(GridTrack::Fraction(1.0));
        }
        while tracks.len() < count {
            tracks.push(GridTrack::Auto);
        }
        tracks
    }

    /// 子控件实际占用的网格区间。
    ///
    /// 显式 `place` 优先；自动流使用 `ensure_cells` 解析出的**生效跨格**，
    /// 因而列跨度超过网格、被防御性退化为 1×1 的子项不会继续按错误区间测量。
    fn effective_span(&self, index: usize) -> GridSpan {
        if let Some(span) = self
            .children
            .get(index)
            .and_then(|child| self.placements.get(child.id()))
        {
            return *span;
        }
        let (col, row) = self.cell_of(index);
        let (w, h) = self.auto_effective.get(index).copied().unwrap_or((1, 1));
        let col_limit = self.cols.len().max(1) as u32;
        let col_start = (col as u32).min(col_limit.saturating_sub(1));
        GridSpan {
            col_start,
            col_end: (col_start + w.max(1)).min(col_limit),
            row_start: row as u32,
            row_end: row as u32 + h.max(1),
        }
    }

    /// 从子项第一遍测量尺寸重建列内容与跨列约束。
    ///
    /// 列宽只依赖子项的 max-content 宽；它不会因最终容器变宽而改变，
    /// 因此这里可以安全复用 `measure` 的原始尺寸，不需要重测子树。
    fn column_content_from_sizes(
        &self,
        spans: &[GridSpan],
        sizes: &[Size],
    ) -> (Vec<f32>, Vec<(usize, usize, f32)>) {
        self.column_content_from_widths(spans, |i| {
            sizes
                .get(i)
                .map(|size| size.w)
                .filter(|width| width.is_finite())
                .unwrap_or(0.0)
                .max(0.0)
        })
    }

    /// 从每个子项自己的宽度（max-content 或 min-content）重建列内容与跨列约束。
    fn column_content_from_widths(
        &self,
        spans: &[GridSpan],
        mut width_of: impl FnMut(usize) -> f32,
    ) -> (Vec<f32>, Vec<(usize, usize, f32)>) {
        let cols = self.cols.len().max(1);
        let mut content = vec![0.0f32; cols];
        let mut span_constraints = Vec::new();
        for i in 0..spans.len() {
            if self
                .children
                .get(i)
                .is_some_and(|child| child.flex().absolute.is_some())
            {
                // 绝对定位不贡献轨道内容尺寸。
                continue;
            }
            let span = spans.get(i).copied().unwrap_or(GridSpan {
                col_start: (i % cols) as u32,
                col_end: (i % cols) as u32 + 1,
                row_start: (i / cols) as u32,
                row_end: (i / cols) as u32 + 1,
            });
            let width = width_of(i);
            let width = if width.is_finite() {
                width.max(0.0)
            } else {
                0.0
            };
            let start = span.col_start as usize;
            let end = span.col_end as usize;
            if end.saturating_sub(start) > 1 {
                span_constraints.push((start, end, width));
            } else if start < cols {
                content[start] = content[start].max(width);
            }
        }
        (content, span_constraints)
    }

    /// 测量每个子项的 min-content 宽度。
    ///
    /// 只在 `Auto` 轨道需要压缩时调用。`min_content_size` 会使用控件自己的
    /// 排版缓存，不能按“字符数 × 格宽”近似。
    fn measure_child_min_widths(
        children: &mut [Box<dyn Widget>],
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
    ) -> Vec<f32> {
        children
            .iter_mut()
            .map(|child| {
                if child.flex().absolute.is_some() {
                    // 绝对定位不参与 Auto 轨道压缩。
                    return 0.0;
                }
                // 包装整个 min-content 查询，连第三方 override 内部对后代的
                // cache.measure 也落在 query 表，而不是正式布局缓存。
                let width = cache
                    .with_intrinsic(|cache| child.min_content_size(metrics, cache))
                    .w;
                if width.is_finite() {
                    width.max(0.0)
                } else {
                    0.0
                }
            })
            .collect()
    }

    /// 用内容与跨格约束解析列宽。
    fn resolve_column_tracks(
        &self,
        inner_w: f32,
        content: &[f32],
        mut span_constraints: Vec<(usize, usize, f32)>,
    ) -> Vec<f32> {
        if span_constraints.is_empty() {
            return Self::resolve_tracks(&self.cols, inner_w, self.gap.0, |i| {
                content.get(i).copied().unwrap_or(0.0)
            });
        }
        // Auto / Fraction 的单格内容必须参与最长路，否则有跨格时它们会被忽略。
        // `Fixed` 保持固定值（与无跨格路径一致）；只有跨格约束本身可以撑开它。
        for (i, value) in content.iter().enumerate() {
            if *value > 0.0 && !matches!(self.cols.get(i), Some(GridTrack::Fixed(_))) {
                span_constraints.push((i, i + 1, *value));
            }
        }
        Self::resolve_by_spans(&self.cols, inner_w, self.gap.0, &span_constraints)
    }

    /// 解析列宽；空间不足时只压缩 `Auto` 轨道，最低压到真实 min-content。
    ///
    /// 规则：
    /// - `Fixed` 保持固定宽度（跨格约束仍可把它撑开），不参与压缩；
    /// - `Auto` 在 `[min_content, max_content]` 区间内按可压缩量比例收缩；
    /// - `Fraction` 继续只在有剩余空间时分配，避免把跨格下限误当成弹性宽度；
    /// - 即便所有 `Auto` 都压到 min-content 仍放不下，也允许溢出并由外层裁切，
    ///   不能为了“塞进容器”把文字压到零宽。
    fn resolve_column_tracks_fit(
        &self,
        inner_w: f32,
        max_content: &[f32],
        max_spans: Vec<(usize, usize, f32)>,
        min_content: &[f32],
        min_spans: &[(usize, usize, f32)],
    ) -> Vec<f32> {
        let max_widths = self.resolve_column_tracks(inner_w, max_content, max_spans);
        if !inner_w.is_finite()
            || !self
                .cols
                .iter()
                .any(|t| matches!(t, GridTrack::Auto | GridTrack::MinMax { .. }))
        {
            return max_widths;
        }
        let gaps = self.gap.0 * (max_widths.len().saturating_sub(1)) as f32;
        let total: f32 = max_widths.iter().sum::<f32>() + gaps;
        if total <= inner_w + 0.01 {
            return max_widths;
        }

        let mut min_spans_with_singles = min_spans.to_vec();
        for (i, value) in min_content.iter().enumerate() {
            if *value > 0.0 && !matches!(self.cols.get(i), Some(GridTrack::Fixed(_))) {
                min_spans_with_singles.push((i, i + 1, *value));
            }
        }
        let min_widths = if min_spans_with_singles.is_empty() {
            Self::resolve_tracks_mode(
                &self.cols,
                f32::INFINITY,
                self.gap.0,
                |i| min_content.get(i).copied().unwrap_or(0.0),
                false,
            )
        } else {
            Self::resolve_by_spans_mode(
                &self.cols,
                f32::INFINITY,
                self.gap.0,
                &min_spans_with_singles,
                false,
            )
        };

        let mut widths = max_widths;
        let mut shrinkable = vec![0.0f32; widths.len()];
        for (i, track) in self.cols.iter().enumerate() {
            if i >= widths.len() || !matches!(track, GridTrack::Auto | GridTrack::MinMax { .. }) {
                continue;
            }
            let floor = min_widths.get(i).copied().unwrap_or(0.0).max(0.0);
            shrinkable[i] = (widths[i] - floor).max(0.0);
        }
        let capacity: f32 = shrinkable.iter().sum();
        if capacity <= 0.0 {
            return widths;
        }

        let deficit = (total - inner_w).min(capacity);
        for (i, width) in widths.iter_mut().enumerate() {
            let take = deficit * shrinkable[i] / capacity;
            let floor = min_widths.get(i).copied().unwrap_or(0.0).max(0.0);
            *width = (*width - take).max(floor);
        }
        widths
    }

    /// 从原始子项尺寸重建行内容，并按最终列宽回填宽度相关高度。
    ///
    /// 返回 `(row_content, row_span_constraints, width_dependent)`。
    /// 每次都从零创建 `row_content`，这样窗口变宽、文本行数减少时高度能缩回，
    /// 而不是在历史峰值上继续取 `max`。
    #[allow(clippy::too_many_arguments)]
    fn row_content_for_widths(
        children: &mut [Box<dyn Widget>],
        sizes: &[Size],
        spans: &[GridSpan],
        col_widths: &[f32],
        row_count: usize,
        gap_x: f32,
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
    ) -> (Vec<f32>, Vec<(usize, usize, f32)>, bool) {
        let mut content = vec![0.0f32; row_count];
        let mut span_constraints = Vec::new();
        let col_prefix = Self::prefixes(col_widths);
        let mut width_dependent = false;

        for (i, child) in children.iter_mut().enumerate() {
            let item = child.flex();
            if item.absolute.is_some() {
                // 绝对定位不参与行内容高度。
                continue;
            }
            let span = spans.get(i).copied().unwrap_or(GridSpan {
                col_start: 0,
                col_end: 1,
                row_start: i as u32,
                row_end: i as u32 + 1,
            });
            let mut height = sizes
                .get(i)
                .map(|size| size.h)
                .filter(|height| height.is_finite())
                .unwrap_or(0.0)
                .max(0.0);

            if matches!(item.height, crate::Dimension::Auto) && child.is_width_dependent_height() {
                let c0 = span.col_start as usize;
                let c1 = span.col_end as usize;
                let width = Self::prefix_of(&col_prefix, c1) - Self::prefix_of(&col_prefix, c0)
                    + gap_x * span.col_span().saturating_sub(1) as f32;
                if width.is_finite() {
                    if let Some(backfilled) = child.height_for_width(metrics, width.max(0.0), cache)
                    {
                        width_dependent = true;
                        height = crate::layout::clamp_axis_content(
                            backfilled,
                            item.min_height,
                            item.max_height,
                            f32::INFINITY,
                            metrics.scale(),
                        );
                    }
                }
            }

            let r0 = span.row_start as usize;
            let r1 = span.row_end as usize;
            if r1.saturating_sub(r0) > 1 {
                span_constraints.push((r0, r1, height));
            } else if r0 < row_count {
                content[r0] = content[r0].max(height);
            }
        }

        (content, span_constraints, width_dependent)
    }

    /// 用行内容与跨行约束解析行高。
    fn resolve_row_tracks(
        rows: &[GridTrack],
        content: &[f32],
        mut span_constraints: Vec<(usize, usize, f32)>,
        inner_h: f32,
        gap: f32,
    ) -> Vec<f32> {
        if span_constraints.is_empty() {
            return Self::resolve_tracks(rows, inner_h, gap, |i| {
                content.get(i).copied().unwrap_or(0.0)
            });
        }
        for (i, value) in content.iter().enumerate() {
            if *value > 0.0 && !matches!(rows.get(i), Some(GridTrack::Fixed(_))) {
                span_constraints.push((i, i + 1, *value));
            }
        }
        Self::resolve_by_spans(rows, inner_h, gap, &span_constraints)
    }

    /// 内在高度版本：`Fraction` 行取内容高度，供 `height_for_width` 使用。
    fn resolve_row_tracks_intrinsic(
        rows: &[GridTrack],
        content: &[f32],
        mut span_constraints: Vec<(usize, usize, f32)>,
        gap: f32,
    ) -> Vec<f32> {
        if span_constraints.is_empty() {
            return Self::resolve_tracks_intrinsic(rows, gap, |i| {
                content.get(i).copied().unwrap_or(0.0)
            });
        }
        for (i, value) in content.iter().enumerate() {
            if *value > 0.0 && !matches!(rows.get(i), Some(GridTrack::Fixed(_))) {
                span_constraints.push((i, i + 1, *value));
            }
        }
        Self::resolve_by_spans_mode(rows, f32::INFINITY, gap, &span_constraints, false)
    }

    /// 计算轨道长度。
    ///
    /// 规则：Fixed 先占，Auto 取该轨道内容最大值，剩余按 Fraction 权重分配。
    /// 总量不足时**不压缩** Fixed（允许溢出、由裁剪兜底），否则"固定像素"名不副实。
    fn resolve_tracks(
        tracks: &[GridTrack],
        available: f32,
        gap: f32,
        content_of: impl Fn(usize) -> f32,
    ) -> Vec<f32> {
        Self::resolve_tracks_mode(tracks, available, gap, content_of, true)
    }

    /// **内在高度**版本的轨道解析：`Fraction` 不再吃剩余空间，而是取内容高度。
    ///
    /// 用于 `height_for_width`：此时 Grid 自身的高度正是待求值，不能把父级给的
    /// 无界/剩余空间再分配给弹性轨道。行方向与 `Fraction` 行都按内容回填。
    fn resolve_tracks_intrinsic(
        tracks: &[GridTrack],
        gap: f32,
        content_of: impl Fn(usize) -> f32,
    ) -> Vec<f32> {
        Self::resolve_tracks_mode(tracks, f32::INFINITY, gap, content_of, false)
    }

    fn resolve_tracks_mode(
        tracks: &[GridTrack],
        available: f32,
        gap: f32,
        content_of: impl Fn(usize) -> f32,
        fill_fraction: bool,
    ) -> Vec<f32> {
        if tracks.is_empty() {
            // 无界可用空间（父容器是 `Dimension::Auto`）时不能把 `f32::INFINITY` 传下去：
            // 它会让整棵子树的 rect 变成 inf → 画面全空。有限时填满，无界时用内容。
            return vec![if fill_fraction && available.is_finite() {
                available.max(0.0)
            } else {
                content_of(0).max(0.0)
            }];
        }
        let n = tracks.len();
        let gaps = gap * (n.saturating_sub(1)) as f32;
        let mut out = vec![0.0f32; n];
        let mut used = 0.0f32;
        let mut weight = 0.0f32;
        for (i, t) in tracks.iter().enumerate() {
            match t {
                GridTrack::Fixed(v) => {
                    out[i] = v.max(0.0);
                    used += out[i];
                }
                GridTrack::Auto => {
                    out[i] = content_of(i).max(0.0);
                    used += out[i];
                }
                GridTrack::MinMax { min, max } => {
                    let min = min.max(0.0);
                    let value = content_of(i).max(min).max(0.0);
                    out[i] = if max.is_finite() {
                        value.min(max.max(min))
                    } else {
                        value
                    };
                    used += out[i];
                }
                GridTrack::Fraction(f) => {
                    if fill_fraction && available.is_finite() {
                        weight += f.max(0.0);
                    } else {
                        out[i] = content_of(i).max(0.0);
                        used += out[i];
                    }
                }
            }
        }
        // **无界可用空间时把"自由空间"归零**。
        //
        // 为什么必须处理：父 Flex 用 `Dimension::Auto` 测量子项时会传
        // `Constraints { max: INFINITY }`（见 `layout.rs:248`）。若直接拿它算
        // `free = INF - gaps - used = INF`，每条 `Fraction` 轨道都会得到 `INF`，
        // 于是 `Grid::measure` 返回 `INF`，整棵树被推成 inf 坐标 —— **画面全空**。
        // 这正是 `examples/image_gallery.rs` 修前完全空白的原因。
        let available = if available.is_finite() {
            available
        } else {
            gaps + used
        };
        let free = (available - gaps - used).max(0.0);
        if weight > 0.0 {
            for (i, t) in tracks.iter().enumerate() {
                if let Some(f) = t.fraction() {
                    out[i] = free * f / weight;
                }
            }
        }
        out
    }

    /// 按单格内容、固定下限与跨格约束求轨道尺寸。
    ///
    /// 先建立每条轨道的基线与增长上限：`Fixed` 不主动增长，`MinMax` 可长到
    /// `max`，`Auto`/`Fraction` 不设硬上限。跨格约束按 `(跨度, 起点)` 的确定性
    /// 顺序处理，把缺口优先分配给尚未触顶的轨道；只有跨格内所有轨道都触顶时，
    /// 才把剩余缺口均摊到全部轨道（避免跨格内容被硬上限裁掉）。
    ///
    /// 跨格内容宽度包含区间内部的 `gap`，所以轨道总和约束需要先扣除这些间距，
    /// 不能再重复计入一次。所有增长都是单调的，约束一旦满足，后续增长不会破坏它。
    ///
    /// 注意：跨格约束**可以撑开 `Fixed` 与 `MinMax.max`**（否则跨格内容放不下）。
    fn resolve_by_spans(
        tracks: &[GridTrack],
        available: f32,
        gap: f32,
        spans: &[(usize, usize, f32)],
    ) -> Vec<f32> {
        Self::resolve_by_spans_mode(tracks, available, gap, spans, true)
    }

    fn resolve_by_spans_mode(
        tracks: &[GridTrack],
        available: f32,
        gap: f32,
        spans: &[(usize, usize, f32)],
        fill_fraction: bool,
    ) -> Vec<f32> {
        if tracks.is_empty() {
            return vec![0.0];
        }
        let m = tracks.len();
        // 同 `resolve_tracks`：无界可用空间时退化为"只看内容"，不要算出 inf。
        let available = if available.is_finite() {
            available
        } else {
            0.0
        };
        let mut widths: Vec<f32> = tracks
            .iter()
            .map(|track| match *track {
                GridTrack::Fixed(value) => value.max(0.0),
                GridTrack::MinMax { min, .. } => min.max(0.0),
                GridTrack::Fraction(_) | GridTrack::Auto => 0.0,
            })
            .collect();
        let mut multi_spans: Vec<(usize, usize, f32)> = Vec::new();
        for &(a, b, requested) in spans {
            if a >= b || b > m || !requested.is_finite() {
                continue;
            }
            let requested = requested.max(0.0);
            if b == a + 1 {
                // 单格 MinMax 内容约束不得超过上限；跨格约束仍可超过 max。
                let value = match tracks[a] {
                    GridTrack::MinMax { min, max } if max.is_finite() => {
                        requested.min(max.max(min.max(0.0)))
                    }
                    _ => requested,
                };
                widths[a] = widths[a].max(value);
            } else {
                let inner_gaps = gap * (b - a - 1) as f32;
                multi_spans.push((a, b, (requested - inner_gaps).max(0.0)));
            }
        }

        let limits: Vec<Option<f32>> = tracks
            .iter()
            .enumerate()
            .map(|(index, track)| match *track {
                GridTrack::Fixed(_) => Some(widths[index]),
                GridTrack::MinMax { min, max } if max.is_finite() => {
                    Some(max.max(min.max(0.0)).max(widths[index]))
                }
                GridTrack::MinMax { .. } | GridTrack::Auto | GridTrack::Fraction(_) => None,
            })
            .collect();

        multi_spans.sort_by_key(|&(start, end, _)| (end - start, start, end));
        for (start, end, required) in multi_spans {
            let mut deficit = required - widths[start..end].iter().sum::<f32>();
            if deficit <= 0.0 {
                continue;
            }

            // 先按增长上限水位分配：每轮把缺口均分给仍有增长空间的轨道，
            // 触顶的轨道只拿到剩余容量，其余缺口留给未触顶轨道。
            loop {
                let eligible: Vec<usize> = (start..end)
                    .filter(|&index| limits[index].is_none_or(|limit| widths[index] < limit - 1e-5))
                    .collect();
                if eligible.is_empty() {
                    break;
                }
                let before = deficit;
                let mut remaining = deficit;
                for (position, &index) in eligible.iter().enumerate() {
                    let remaining_tracks = (eligible.len() - position) as f32;
                    let share = remaining / remaining_tracks;
                    let take = match limits[index] {
                        Some(limit) => share.min((limit - widths[index]).max(0.0)),
                        None => share,
                    };
                    widths[index] += take;
                    remaining = (remaining - take).max(0.0);
                }
                deficit = required - widths[start..end].iter().sum::<f32>();
                if deficit <= 1e-4 || (before - deficit).abs() <= 1e-5 {
                    break;
                }
            }

            // 所有轨道都已触顶：跨格约束仍必须成立，缺额均摊到整个跨度。
            if deficit > 1e-4 {
                let share = deficit / (end - start) as f32;
                for width in &mut widths[start..end] {
                    *width += share;
                }
            }
        }

        // 剩余空间给弹性轨道（与 `Fraction` 语义一致）。
        let weight: f32 = tracks
            .iter()
            .filter_map(|track| track.fraction())
            .map(|factor| factor.max(0.0))
            .sum();
        if fill_fraction && weight > 0.0 {
            let used: f32 = widths.iter().sum::<f32>() + gap * (m.saturating_sub(1)) as f32;
            let free = (available - used).max(0.0);
            for (index, track) in tracks.iter().enumerate() {
                if let Some(factor) = track.fraction() {
                    widths[index] += free * factor.max(0.0) / weight;
                }
            }
        }
        widths
    }

    /// 每个子控件的目标矩形（解析后的结果，供测试与调试直接断言）。
    ///
    /// 前提：需要先跑过一次 `measure`（它会缓存自动落位），否则自动流子控件退回纯下标映射。
    ///
    /// 为什么公开：它是纯函数（输入轨道尺寸 + 定位，输出矩形），
    /// 几何断言比像素断言精确得多，错了能直接报出哪个数字不对。
    pub fn child_rects(&self) -> Vec<Rect> {
        // 前缀和现算一次（O(列数 + 行数)），下面每个子控件就是一次减法。
        let colp = Self::prefixes(&self.col_widths);
        let rowp = Self::prefixes(&self.row_heights);
        (0..self.children.len())
            .map(|i| {
                if self.children[i].flex().absolute.is_some() {
                    return self.absolute_child_rect(i);
                }
                if let Some(span) = self.placements.get(self.children[i].id()) {
                    return self.rect_for_span_ps(*span, &colp, &rowp);
                }
                let (col, row) = self.cell_of(i);
                // 自动流但声明了跨格：用"**生效**"尺寸算并集
                if let Some((w, h)) = self.auto_effective.get(i).copied() {
                    if w > 1 || h > 1 {
                        return self.rect_for_span_ps(
                            GridSpan {
                                col_start: col as u32,
                                col_end: col as u32 + w,
                                row_start: row as u32,
                                row_end: row as u32 + h,
                            },
                            &colp,
                            &rowp,
                        );
                    }
                }
                // **前缀和一次减法**（旧实现每个子控件都把前面所有轨道累加一遍）
                let x = self.rect.x
                    + self.padding.left
                    + Self::prefix_of(&colp, col)
                    + self.gap.0 * col as f32;
                let y = self.rect.y
                    + self.padding.top
                    + Self::prefix_of(&rowp, row)
                    + self.gap.1 * row as f32;
                let w = self.col_widths.get(col).copied().unwrap_or(0.0).max(0.0);
                let h = self.row_heights.get(row).copied().unwrap_or(0.0).max(0.0);
                Rect::new(x, y, w, h)
            })
            .collect()
    }

    /// 绝对定位子项的矩形：相对**网格内容盒**（去掉 padding）定位。
    ///
    /// 与 Flex 共用 [`crate::layout::absolute_frame`]，保证 `left/right/top/bottom`、
    /// 拉伸、margin、min/max 与 aspect-ratio 的语义一致。
    fn absolute_child_rect(&self, index: usize) -> Rect {
        let item = self.children[index].flex();
        let content = self.rect.inset(self.padding);
        let size = self
            .child_sizes
            .get(index)
            .copied()
            .filter(|size| size.w.is_finite() && size.h.is_finite())
            // 尚未 measure：从零尺寸起步，避免把"没量过"误当成"填满容器"。
            // 显式 `Px` / `Percent` 尺寸仍由 `resolve_absolute_size` 解析。
            .unwrap_or(Size::ZERO);
        let size = crate::layout::resolve_absolute_size(item, content.size(), size, self.scale);
        let backfilled = self
            .absolute_heights
            .get(index)
            .copied()
            .flatten()
            .filter(|_| matches!(item.height, crate::Dimension::Auto))
            .filter(|_| item.aspect_ratio.is_none());
        crate::layout::absolute_frame(item, size, content, self.scale, backfilled)
    }

    /// 没有 `measure` 结果时，按 rect 直接推算轨道（`arrange` 的兜底）。
    /// 按当前 `col_widths` / `row_heights` 重建前缀和。
    /// 轨道尺寸的**前缀和**（`out[i]` = 前 i 条轨道的总长，长度 = n+1）。
    ///
    /// 为什么要前缀和：算第 i 个子控件的位置要"前面所有轨道的和"，旧实现每个子控件
    /// 都 `col_widths.iter().take(col).sum()` —— 100 列 × 10k 子控件 ≈ 50 万次浮点累加，
    /// 全是重复计算。前缀和把它压成一次减法。
    ///
    /// 为什么**按需现算**而不是存字段：存字段就得在每一处改轨道尺寸的地方同步刷新，
    /// 而白盒测试会直接写 `col_widths`（真实踩过：9 条单元测试因此全红）。
    /// 一次 O(n) 现算换"永不失效"，划算。
    fn prefixes(tracks: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(tracks.len() + 1);
        let mut acc = 0.0f32;
        out.push(acc);
        for v in tracks {
            acc += v.max(0.0);
            out.push(acc);
        }
        out
    }

    /// 前 `n` 条轨道的前缀和（越界取末尾）。
    fn prefix_of(prefix: &[f32], n: usize) -> f32 {
        if prefix.is_empty() {
            return 0.0;
        }
        prefix
            .get(n)
            .copied()
            .unwrap_or_else(|| prefix.last().copied().unwrap_or(0.0))
    }

    fn fallback_tracks(&mut self, rect: Rect) {
        let inner_w = (rect.w - self.padding.left - self.padding.right).max(0.0);
        self.col_widths = Self::resolve_tracks(&self.cols, inner_w, self.gap.0, |_| 0.0);
        let rows = self.row_count();
        let row_tracks = self.effective_row_tracks(rows);
        let inner_h = (rect.h - self.padding.top - self.padding.bottom).max(0.0);
        self.row_heights =
            Self::resolve_tracks(&row_tracks, inner_h, self.gap.1, |_| inner_h / rows as f32);
    }

    /// 用已有列/行内容直接计算最终宽度下的内容高度，不重测整棵子树。
    fn measured_height_for_width(
        &mut self,
        width: f32,
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
    ) -> Option<f32> {
        if !width.is_finite() {
            return None;
        }
        if self.child_sizes.len() != self.children.len() {
            return None;
        }

        let inner_w = (width.max(0.0) - self.padding.horizontal()).max(0.0);
        let rows = self.row_count();
        let spans: Vec<GridSpan> = (0..self.children.len())
            .map(|i| self.effective_span(i))
            .collect();
        let sizes = self.child_sizes.clone();
        let (col_content, col_spans) = self.column_content_from_sizes(&spans, &sizes);
        let provisional = self.resolve_column_tracks(inner_w, &col_content, col_spans.clone());
        let provisional_total = provisional.iter().sum::<f32>()
            + self.gap.0 * (provisional.len().saturating_sub(1)) as f32;
        let needs_min = inner_w.is_finite()
            && provisional_total > inner_w + 0.01
            && self
                .cols
                .iter()
                .any(|t| matches!(t, GridTrack::Auto | GridTrack::MinMax { .. }));
        if needs_min && self.child_min_widths.len() != self.children.len() {
            self.child_min_widths =
                Self::measure_child_min_widths(&mut self.children, metrics, cache);
        }
        let cw = if needs_min {
            let (min_content, min_spans) = self.column_content_from_widths(&spans, |i| {
                self.child_min_widths.get(i).copied().unwrap_or(0.0)
            });
            self.resolve_column_tracks_fit(
                inner_w,
                &col_content,
                col_spans,
                &min_content,
                &min_spans,
            )
        } else {
            provisional
        };
        let (row_content, row_spans, _) = Self::row_content_for_widths(
            &mut self.children,
            &sizes,
            &spans,
            &cw,
            rows,
            self.gap.0,
            metrics,
            cache,
        );
        let row_tracks = self.effective_row_tracks(rows);
        let rh =
            Self::resolve_row_tracks_intrinsic(&row_tracks, &row_content, row_spans, self.gap.1);
        let height = rh.iter().sum::<f32>()
            + self.gap.1 * rh.len().saturating_sub(1) as f32
            + self.padding.vertical();
        height.is_finite().then_some(height.max(0.0))
    }

    /// 计算 Grid 的内在尺寸（`min_content_size` / `max_content_size`）。
    ///
    /// 不提交任何正式布局快照；只读取/更新结构性的自动落位缓存，并把所有
    /// 子项 intrinsic 查询包在 `LayoutCache::with_intrinsic` 作用域内。
    ///
    /// 流程与正式布局一致：
    /// 1. 每个非绝对定位子项取 min-content 或 max-content 尺寸；
    /// 2. 按跨度收集列内容，用无界可用空间求自然列宽；
    /// 3. 用最终列宽回填宽度相关高度（复用 `row_content_for_widths`）；
    /// 4. 按行跨度求内在行高，再加上 gap 与 padding。
    fn intrinsic_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        cache: &mut LayoutCache,
        min_mode: bool,
    ) -> Size {
        self.ensure_cells();
        let spans: Vec<GridSpan> = (0..self.children.len())
            .map(|i| self.effective_span(i))
            .collect();
        let rows = self.row_count();
        let (col_widths, row_content, row_spans) = cache.with_intrinsic(|cache| {
            let mut sizes = Vec::with_capacity(self.children.len());
            for child in self.children.iter_mut() {
                if child.flex().absolute.is_some() {
                    sizes.push(Size::ZERO);
                    continue;
                }
                let size = if min_mode {
                    child.min_content_size(metrics, cache)
                } else {
                    child.max_content_size(metrics, cache)
                };
                sizes.push(Size::new(
                    if size.w.is_finite() {
                        size.w.max(0.0)
                    } else {
                        0.0
                    },
                    if size.h.is_finite() {
                        size.h.max(0.0)
                    } else {
                        0.0
                    },
                ));
            }
            let (col_content, col_spans) = self.column_content_from_sizes(&spans, &sizes);
            let col_widths = self.resolve_column_tracks(f32::INFINITY, &col_content, col_spans);
            let (row_content, row_spans, _) = Self::row_content_for_widths(
                &mut self.children,
                &sizes,
                &spans,
                &col_widths,
                rows,
                self.gap.0,
                metrics,
                cache,
            );
            (col_widths, row_content, row_spans)
        });
        let row_tracks = self.effective_row_tracks(rows);
        let row_heights =
            Self::resolve_row_tracks_intrinsic(&row_tracks, &row_content, row_spans, self.gap.1);
        let width = col_widths.iter().sum::<f32>()
            + self.gap.0 * col_widths.len().saturating_sub(1) as f32
            + self.padding.horizontal();
        let height = row_heights.iter().sum::<f32>()
            + self.gap.1 * row_heights.len().saturating_sub(1) as f32
            + self.padding.vertical();
        Size::new(
            if width.is_finite() {
                width.max(0.0)
            } else {
                0.0
            },
            if height.is_finite() {
                height.max(0.0)
            } else {
                0.0
            },
        )
    }
}

/// 一个子控件显式占用的网格区间：列 `[col_start, col_end)`、行 `[row_start, row_end)`。
///
/// 半开区间与 `Rect` 一致：`0..1` 表示"第 0 列"，`0..3` 表示"横跨三列"。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSpan {
    /// 列区间起点（含）。
    pub col_start: u32,
    /// 列区间终点（不含）。
    pub col_end: u32,
    /// 行区间起点（含）。
    pub row_start: u32,
    /// 行区间终点（不含）。
    pub row_end: u32,
}

impl GridSpan {
    /// 列方向占用的格数。
    pub fn col_span(&self) -> u32 {
        self.col_end.saturating_sub(self.col_start)
    }

    /// 行方向占用的格数。
    pub fn row_span(&self) -> u32 {
        self.row_end.saturating_sub(self.row_start)
    }

    /// 两个区间是否相交（半开语义：仅相邻不算相交）。
    fn intersects(&self, other: &GridSpan) -> bool {
        self.col_start < other.col_end
            && other.col_start < self.col_end
            && self.row_start < other.row_end
            && other.row_start < self.row_end
    }
}

/// `Grid::place` 失败的原因。
///
/// 为什么返回 `Result` 而不是 panic：`place` 接收的是**用户输入**，
/// 冲突是调用方的编程错误，应当可被捕获与报告，而不是让整个界面崩掉。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacementError {
    /// 区间为空或反向（`start >= end`）。
    EmptyRange {
        /// 出错的轴：`"col"` 或 `"row"`。
        axis: &'static str,
        /// 起点。
        start: u32,
        /// 终点。
        end: u32,
    },
    /// 列区间超出固定的列轨道数量。
    ///
    /// 行方向不返回该错误：声明行用完后会生成隐式 `Auto` 行。
    OutOfBounds {
        /// 出错的轴。
        axis: &'static str,
        /// 请求的终点（不含）。
        end: u32,
        /// 该轴已有的轨道数上限。
        limit: u32,
    },
    /// 树上没有这个 id 的子控件。
    UnknownChild {
        /// 请求的 id。
        id: String,
    },
    /// 与已有控件占用重叠。
    Overlap {
        /// 本次请求的 id。
        id: String,
        /// 与之冲突的既有 id（若能在现有定位里找到）。
        with: Option<String>,
        /// 本次请求的区间。
        requested: GridSpan,
        /// 冲突方的区间（若找到）。
        existing: Option<GridSpan>,
    },
}

impl std::fmt::Display for PlacementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlacementError::EmptyRange { axis, start, end } => {
                write!(f, "{axis} 区间无效：{start}..{end}")
            }
            PlacementError::OutOfBounds { axis, end, limit } => {
                write!(f, "{axis} 超出范围：请求 {end} 列/行，上限 {limit}")
            }
            PlacementError::UnknownChild { id } => write!(f, "不存在的子控件 id：{id}"),
            PlacementError::Overlap {
                id,
                with,
                requested,
                ..
            } => {
                write!(f, "定位冲突：{id}")?;
                if let Some(w) = with {
                    write!(f, " 与 {w}")?;
                }
                write!(
                    f,
                    " 在 {}..{}×{}..{}",
                    requested.col_start, requested.col_end, requested.row_start, requested.row_end
                )
            }
        }
    }
}

impl Grid {
    /// 显式定位：把子控件 `id` 放到 `col`×`row` 区间。
    ///
    /// 输入：`id`（必须已在 `children` 里）、列区间、行区间（半开）。
    /// 输出：`Ok` = 已记录；`Err` = 空区间 / 列越界 / 未知 id / 与已有定位重叠。
    /// 副作用：成功时 **触发重排**（自动 bump `layout_version`）——
    /// 否则用户改了定位却看不到变化，是更难排查的 bug。
    ///
    /// 行区间可以超过声明的行轨道数：缺少的行按隐式 `Auto` 行补齐，与自动流
    /// 共享同一套行扩展规则。列数仍由构造时的列轨道固定。
    ///
    /// 对同一个 id 重复调用 = **重新定位**（先释放旧占用再检查新位置）。
    /// 成功定位会清除该 id 之前的 `span` 声明（`place` 与 `span` 互斥）。
    pub fn place(
        &mut self,
        id: impl Into<String>,
        col: Range<u32>,
        row: Range<u32>,
    ) -> Result<(), PlacementError> {
        let id = id.into();
        let span = GridSpan {
            col_start: col.start,
            col_end: col.end,
            row_start: row.start,
            row_end: row.end,
        };

        if span.col_start >= span.col_end {
            return Err(PlacementError::EmptyRange {
                axis: "col",
                start: span.col_start,
                end: span.col_end,
            });
        }
        if span.row_start >= span.row_end {
            return Err(PlacementError::EmptyRange {
                axis: "row",
                start: span.row_start,
                end: span.row_end,
            });
        }

        let col_limit = self.cols.len().max(1) as u32;
        if span.col_end > col_limit {
            return Err(PlacementError::OutOfBounds {
                axis: "col",
                end: span.col_end,
                limit: col_limit,
            });
        }

        // 索引可能失效：长度不匹配或被标脏就重建；同时清掉已删除子项的旧记录。
        self.prune_stale_records();
        if !self.id_index.contains_key(&id) {
            return Err(PlacementError::UnknownChild { id });
        }

        let target_is_absolute = self
            .id_index
            .get(&id)
            .and_then(|&index| self.children.get(index))
            .is_some_and(|child| child.flex().absolute.is_some());

        // 事务性检查：在提交前不得移除目标 id 的旧占用。绝对定位项脱离网格流，
        // 既不占用格子，也不与任何显式定位冲突。
        if !target_is_absolute {
            let occupancy_overlaps = (span.row_start..span.row_end).any(|r| {
                self.occupancy
                    .get(r as usize)
                    .is_some_and(|row| row.overlaps(span.col_start, span.col_end))
            });
            if occupancy_overlaps {
                let conflict = self.placements.iter().find_map(|(other_id, other)| {
                    if other_id == &id || !other.intersects(&span) {
                        return None;
                    }
                    let &index = self.id_index.get(other_id)?;
                    let other_is_absolute = self
                        .children
                        .get(index)
                        .is_some_and(|child| child.flex().absolute.is_some());
                    (!other_is_absolute).then(|| (other_id.clone(), *other))
                });
                if let Some((with, existing)) = conflict {
                    return Err(PlacementError::Overlap {
                        id,
                        with: Some(with),
                        requested: span,
                        existing: Some(existing),
                    });
                }
            }
        }

        self.auto_spans.remove(&id);
        self.placements.insert(id, span);
        self.rebuild_occupancy();
        self.cells_dirty = true;
        self.version = self.version.wrapping_add(1);
        Ok(())
    }

    /// 声明**自动流子控件**的跨格尺寸（不指定位置）。
    ///
    /// 输入：`id`、列数、行数。
    /// 输出：`Ok` = 已记录；`Err` = 未知 id / 零尺寸 / 列数超过声明的列数。
    /// 副作用：成功时 bump `layout_version`（与 `place` 一致）。
    ///
    /// 列数由声明的列轨道固定，超过列数会返回 `OutOfBounds`；行数不受声明
    /// 行数限制——自动流会在底部创建隐式行（`Auto` 轨道）容纳跨行内容。
    ///
    /// 与 `place` 的关系：`place` 定"在哪"，`span` 只定"多大"，
    /// 两者**互斥**。对同一个 id 先 `place` 后 `span`：**以 `place` 为准**并警告一次（不报错，
    /// 因为这是"多写了一句"而不是"请求无法满足"）。反过来先 `span` 后 `place`
    /// 成功时，由 `place` 替换并清除之前声明的自动跨度。
    ///
    /// 现有行里没有足够连续空位时会**追加隐式行**，不会退化为 1×1，也不会
    /// 回退到 `(0,0)` 与其他子控件重叠。
    pub fn span(
        &mut self,
        id: impl Into<String>,
        cols: u32,
        rows: u32,
    ) -> Result<(), PlacementError> {
        let id = id.into();
        if cols == 0 {
            return Err(PlacementError::EmptyRange {
                axis: "cols",
                start: 0,
                end: cols,
            });
        }
        if rows == 0 {
            return Err(PlacementError::EmptyRange {
                axis: "rows",
                start: 0,
                end: rows,
            });
        }
        let col_limit = self.cols.len().max(1) as u32;
        if cols > col_limit {
            return Err(PlacementError::OutOfBounds {
                axis: "cols",
                end: cols,
                limit: col_limit,
            });
        }
        self.prune_stale_records();
        if !self.id_index.contains_key(&id) {
            return Err(PlacementError::UnknownChild { id });
        }
        if self.placements.contains_key(&id) {
            // 以 `place` 为准：不覆盖已定位的控件，但要告诉用户"你这句没生效"
            if self.warned_span_ids.insert(id.clone()) {
                eprintln!("[y901] Grid::span 忽略：{id} 已通过 place() 显式定位");
            }
            return Ok(());
        }
        self.auto_spans.insert(id, (cols, rows));
        self.cells_dirty = true;
        self.version = self.version.wrapping_add(1);
        Ok(())
    }

    /// 落位缓存的**重算次数**（诊断用；单调递增，溢出回绕）。
    ///
    /// 用途：确认"只读操作（渲染 / 事件分发）不会让网格重算落位"。正常应用里它
    /// 应只在子节点集合或 `place` / `span` 真的变化时增长。
    pub fn placement_revision(&self) -> u64 {
        self.placement_revision
    }

    /// 自动流子控件声明的跨格尺寸（未声明则 `None`）。
    ///
    /// 已从 `children` 删除的 id 返回 `None`；其残留记录会在下一次布局时清理。
    pub fn span_of(&self, id: &str) -> Option<(u32, u32)> {
        if !self.has_child(id) {
            return None;
        }
        self.auto_spans.get(id).copied()
    }

    /// 子控件是否有显式定位。
    ///
    /// 已从 `children` 删除的 id 返回 `None`；其残留记录会在下一次布局时清理。
    pub fn placement_of(&self, id: &str) -> Option<GridSpan> {
        if !self.has_child(id) {
            return None;
        }
        self.placements.get(id).copied()
    }

    /// 按已有定位重建占用表（重新定位时用）。
    fn rebuild_occupancy(&mut self) {
        self.occupancy.clear();
        // 绝对定位项不占格：occupancy 只反映流内显式定位。
        let active_spans: Vec<GridSpan> = self
            .placements
            .iter()
            .filter_map(|(id, span)| {
                let &index = self.id_index.get(id)?;
                let child = self.children.get(index)?;
                (child.flex().absolute.is_none()).then_some(*span)
            })
            .collect();
        self.occupancy.clear();
        let rows = active_spans
            .iter()
            .map(|span| span.row_end as usize)
            .max()
            .unwrap_or(0)
            .max(self.rows.len().max(1));
        self.occupancy.resize(rows, IntervalSet::new());
        for span in active_spans {
            for r in span.row_start..span.row_end {
                let _ = self.occupancy[r as usize].insert(span.col_start, span.col_end);
            }
        }
    }

    /// 一个跨格区间对应的屏幕矩形（含区间内的间距）。
    fn rect_for_span_ps(&self, span: GridSpan, colp: &[f32], rowp: &[f32]) -> Rect {
        let c0 = span.col_start as usize;
        let c1 = span.col_end as usize;
        let r0 = span.row_start as usize;
        let r1 = span.row_end as usize;

        let x =
            self.rect.x + self.padding.left + Self::prefix_of(colp, c0) + self.gap.0 * c0 as f32;
        let y = self.rect.y + self.padding.top + Self::prefix_of(rowp, r0) + self.gap.1 * r0 as f32;

        let w: f32 = Self::prefix_of(colp, c1) - Self::prefix_of(colp, c0)
            + self.gap.0 * span.col_span().saturating_sub(1) as f32;
        let h: f32 = Self::prefix_of(rowp, r1) - Self::prefix_of(rowp, r0)
            + self.gap.1 * span.row_span().saturating_sub(1) as f32;
        Rect::new(x, y, w.max(0.0), h.max(0.0))
    }
}

impl Widget for Grid {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        // 外部可以直接改这个 Vec，索引必须标脏；
        // 标脏代价是 O(1)，而"拿到错下标"会定位到错的控件。
        self.index_dirty = true;
        self.cells_dirty = true;
        // 子项集合变了，同长度的旧测量快照也不再可信；清掉后 arrange 会
        // 回退到按最终 rect 解析，直到下一次 measure 重建。
        self.child_sizes.clear();
        self.child_min_widths.clear();
        self.version = self.version.wrapping_add(1);
        Some(&mut self.children)
    }

    /// 框架内部只读遍历：**不标脏**。
    ///
    /// 为什么必须覆盖：渲染/事件分发每帧都会沿路径下钻（`node_at_mut` 等），
    /// 若走 `children_mut()` 就会每帧把这棵网格的落位缓存标脏，下一次布局白跑
    /// 一遍 `auto_cells()`（O(子控件数 × 行数)）。这里只给借用，不动任何标记。
    fn children_mut_for_traversal(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    /// 向下转型：`UiTree::with_node_mut("grid-id", ..)` 能拿到 `&mut Grid`。
    ///
    /// 为什么容器必须支持：运行时调整网格（`place` / `span` / 换子节点）只能从
    /// `&mut Grid` 发起。没有这条，`with_node_mut` 对 Grid **静默无效**（返回 `true`
    /// 但闭包里 `downcast_mut` 永远是 `None`），调用方以为改成功了。
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn padding(&self) -> Edges {
        self.padding
    }

    fn layout_version(&self) -> u64 {
        self.version
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        let cols = self.cols.len().max(1);
        self.scale = metrics.scale();
        // 宽度可能变化：绝对定位的宽度相关高度回填必须重算。
        self.absolute_heights.clear();
        // 先算一次自动落位并缓存：`cell_of` 后续被 O(n) 次调用，不能每次重算。
        self.ensure_cells();
        let inner_w = (constraints.max.w - self.padding.left - self.padding.right).max(0.0);
        let inner_h_max = (constraints.max.h - self.padding.top - self.padding.bottom).max(0.0);
        let rows = self.row_count();

        // 先解析实际区间，再算每个子项的可用宽度：显式跨格与自动跨格走同一条路径。
        let spans: Vec<GridSpan> = (0..self.children.len())
            .map(|i| self.effective_span(i))
            .collect();
        let widths: Vec<f32> = spans
            .iter()
            .map(|span| {
                // 跨格控件**不能**用单格宽去限制：那样它的 min-content
                // 会被裁到一格（实测遇到过：300px 内容询回 133px）。
                // 它的上界是整个内容区宽，真正的轨道分配由最长路决定。
                if span.col_span() > 1 {
                    return inner_w.max(0.0);
                }
                let col = span.col_start as usize;
                match self.cols.get(col) {
                    Some(GridTrack::Fixed(v)) => v.max(0.0),
                    // Auto 轨道要看到子项真实的 max-content 宽，不能用"平均每列"
                    // 作为测量上限，否则长文本会在列宽解析前就被平均宽折行，
                    // Auto 永远长不到内容需要的宽度。
                    Some(GridTrack::Auto) => inner_w.max(0.0),
                    // MinMax：有上限时按上限测量（轨道最终不会超过 max），
                    // 无上限时与 Auto 一样看到完整内容宽。
                    Some(GridTrack::MinMax { min, max }) => {
                        if max.is_finite() {
                            max.max(*min).max(0.0)
                        } else {
                            inner_w.max(0.0)
                        }
                    }
                    _ => (inner_w - self.gap.0 * (cols - 1) as f32) / cols as f32,
                }
            })
            .collect();

        let mut child_sizes = Vec::with_capacity(self.children.len());
        for (child, cell_w) in self.children.iter_mut().zip(widths) {
            // 绝对定位项不参与轨道，测量上界是**整个内容盒**而不是单格宽
            // （与 Flex 的绝对定位测量一致）。
            let max = if child.flex().absolute.is_some() {
                Size::new(inner_w.max(0.0), inner_h_max.max(0.0))
            } else {
                Size::new(cell_w.max(0.0), constraints.max.h.max(0.0))
            };
            let size = cache.measure(
                child.as_mut(),
                metrics,
                Constraints {
                    min: Size::ZERO,
                    max,
                    ..Default::default()
                },
            );
            child_sizes.push(size);
        }

        let (col_content, col_spans) = self.column_content_from_sizes(&spans, &child_sizes);
        let provisional = self.resolve_column_tracks(inner_w, &col_content, col_spans.clone());
        let provisional_total = provisional.iter().sum::<f32>()
            + self.gap.0 * (provisional.len().saturating_sub(1)) as f32;
        let needs_min = inner_w.is_finite()
            && provisional_total > inner_w + 0.01
            && self
                .cols
                .iter()
                .any(|t| matches!(t, GridTrack::Auto | GridTrack::MinMax { .. }));
        let child_min_widths = if needs_min {
            Self::measure_child_min_widths(&mut self.children, metrics, cache)
        } else {
            Vec::new()
        };
        self.col_widths = if needs_min {
            let (min_content, min_spans) = self.column_content_from_widths(&spans, |i| {
                child_min_widths.get(i).copied().unwrap_or(0.0)
            });
            self.resolve_column_tracks_fit(
                inner_w,
                &col_content,
                col_spans,
                &min_content,
                &min_spans,
            )
        } else {
            provisional
        };

        // 第二遍：列宽已确定。宽度相关高度从第一遍的原始尺寸重建，
        // 而不是在上一次结果上取 max；这样 measure/arrange 任一阶段换宽都能收缩。
        let inner_h = (constraints.max.h - self.padding.top - self.padding.bottom).max(0.0);
        let (row_content, row_spans, width_dependent_height) = Self::row_content_for_widths(
            &mut self.children,
            &child_sizes,
            &spans,
            &self.col_widths,
            rows,
            self.gap.0,
            metrics,
            cache,
        );
        let row_tracks = self.effective_row_tracks(rows);
        self.row_heights =
            Self::resolve_row_tracks(&row_tracks, &row_content, row_spans, inner_h, self.gap.1);

        let total_w = self.col_widths.iter().sum::<f32>()
            + self.gap.0 * (self.col_widths.len().saturating_sub(1)) as f32
            + self.padding.left
            + self.padding.right;
        let total_h = self.row_heights.iter().sum::<f32>()
            + self.gap.1 * (self.row_heights.len().saturating_sub(1)) as f32
            + self.padding.top
            + self.padding.bottom;
        // 存下内容尺寸：`arrange` 可能在**不同大小的 rect** 上重新分配（`FlexItem::fill()` 的常见情形）。
        self.col_content = col_content;
        self.row_content = row_content;
        self.child_sizes = child_sizes;
        self.child_min_widths = child_min_widths;
        self.width_dependent_height = width_dependent_height;
        constraints.constrain(Size::new(
            if total_w.is_finite() { total_w } else { 0.0 },
            if total_h.is_finite() { total_h } else { 0.0 },
        ))
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        // Grid.measure 会重建列/行轨道与子项尺寸快照，供后续 arrange 复用。
        // intrinsic 查询只返回尺寸，不提交这些快照；结构性的 auto 落位缓存
        // 不属于尺寸快照，允许保留以避免无谓重算。
        let col_widths = std::mem::take(&mut self.col_widths);
        let row_heights = std::mem::take(&mut self.row_heights);
        let col_content = std::mem::take(&mut self.col_content);
        let row_content = std::mem::take(&mut self.row_content);
        let child_sizes = std::mem::take(&mut self.child_sizes);
        let child_min_widths = std::mem::take(&mut self.child_min_widths);
        let absolute_heights = std::mem::take(&mut self.absolute_heights);
        let width_dependent_height = self.width_dependent_height;

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.measure(metrics, constraints, cache)
        }));

        self.col_widths = col_widths;
        self.row_heights = row_heights;
        self.col_content = col_content;
        self.row_content = row_content;
        self.child_sizes = child_sizes;
        self.child_min_widths = child_min_widths;
        self.absolute_heights = absolute_heights;
        self.width_dependent_height = width_dependent_height;
        match result {
            Ok(size) => size,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn min_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.intrinsic_content_size(metrics, cache, true)
    }

    fn max_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.intrinsic_content_size(metrics, cache, false)
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        self.scale = metrics.scale();
        // **按最终 rect 重解轨道**。
        //
        // 为什么必须重解：`FlexItem::fill()` 的 Grid 会先被 `Flex` 用**无界约束** measure
        // （`Fraction` 轨道此时只能退化为 0 或内容宽），随后才拿到**有限**的 arrange rect。
        // 只信 `measure` 的缓存会让子项被排成 0 尺寸 —— 表现为整块区域**完全空白**
        // （`examples/image_gallery.rs` 修前正是如此）。
        //
        // 跨格/自动跨格也走同一路径：列宽用第一遍子项尺寸重建后重跑
        // `resolve_by_spans`，行高再用最终列宽重建。这样 resize 时跨格控件
        // 不会继续沿用 measure 阶段的旧宽度。
        self.ensure_cells();
        if self.child_sizes.len() == self.children.len() {
            let inner_w = (rect.w - self.padding.left - self.padding.right).max(0.0);
            let inner_h = (rect.h - self.padding.top - self.padding.bottom).max(0.0);
            let rows = self.row_count();
            let spans: Vec<GridSpan> = (0..self.children.len())
                .map(|i| self.effective_span(i))
                .collect();
            let sizes = self.child_sizes.clone();
            let (col_content, col_spans) = self.column_content_from_sizes(&spans, &sizes);
            let provisional = self.resolve_column_tracks(inner_w, &col_content, col_spans.clone());
            let provisional_total = provisional.iter().sum::<f32>()
                + self.gap.0 * (provisional.len().saturating_sub(1)) as f32;
            let needs_min = inner_w.is_finite()
                && provisional_total > inner_w + 0.01
                && self
                    .cols
                    .iter()
                    .any(|t| matches!(t, GridTrack::Auto | GridTrack::MinMax { .. }));
            if needs_min && self.child_min_widths.len() != self.children.len() {
                self.child_min_widths =
                    Self::measure_child_min_widths(&mut self.children, metrics, cache);
            }
            let cw = if needs_min {
                let (min_content, min_spans) = self.column_content_from_widths(&spans, |i| {
                    self.child_min_widths.get(i).copied().unwrap_or(0.0)
                });
                self.resolve_column_tracks_fit(
                    inner_w,
                    &col_content,
                    col_spans,
                    &min_content,
                    &min_spans,
                )
            } else {
                provisional
            };
            let (row_content, row_spans, width_dependent) = Self::row_content_for_widths(
                &mut self.children,
                &sizes,
                &spans,
                &cw,
                rows,
                self.gap.0,
                metrics,
                cache,
            );
            let row_tracks = self.effective_row_tracks(rows);
            let rh =
                Self::resolve_row_tracks(&row_tracks, &row_content, row_spans, inner_h, self.gap.1);
            self.col_widths = cw;
            self.row_heights = rh;
            self.col_content = col_content;
            self.row_content = row_content;
            self.width_dependent_height |= width_dependent;
        } else if self.col_widths.is_empty() {
            self.fallback_tracks(rect);
        }
        let mut rects = self.child_rects();
        // 绝对定位项的宽度可能来自拉伸，文本高度需要按最终宽度回填。
        self.absolute_heights.clear();
        self.absolute_heights.resize(self.children.len(), None);
        for (i, child) in self.children.iter_mut().enumerate() {
            let item = child.flex();
            if item.absolute.is_none()
                || !matches!(item.height, crate::Dimension::Auto)
                || item.aspect_ratio.is_some()
                || !child.is_width_dependent_height()
            {
                continue;
            }
            let Some(r) = rects.get_mut(i) else {
                continue;
            };
            if !r.w.is_finite() {
                continue;
            }
            let Some(value) = child.height_for_width(metrics, r.w.max(0.0), cache) else {
                continue;
            };
            let content = rect.inset(self.padding);
            let height = crate::layout::clamp_axis_content(
                value,
                item.min_height,
                item.max_height,
                content.h,
                self.scale,
            );
            self.absolute_heights[i] = Some(height);
            let size = Size::new(r.w, height);
            *r = crate::layout::absolute_frame(item, size, content, self.scale, Some(height));
        }
        // 缓存裁切矩形：`children_clip` 每帧每子控件都会读它（见字段注释）
        self.child_clip_rects.clear();
        self.child_clip_rects.extend_from_slice(&rects);
        for (child, r) in self.children.iter_mut().zip(rects) {
            let r = crate::layout::relative_rect(child.flex(), r, metrics.scale());
            child.arrange(r, metrics, cache);
        }
    }

    fn flex(&self) -> crate::FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        cache: &mut LayoutCache,
    ) -> Option<f32> {
        if !self.width_dependent_height {
            return None;
        }
        self.measured_height_for_width(width, metrics, cache)
    }

    fn is_width_dependent_height(&self) -> bool {
        self.width_dependent_height
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn children_clip(&self, cell_rect: Rect) -> Option<Rect> {
        // 跨格控件：裁剪到**区间并集**（含区间内的间距），而不是它起始那一格。
        // 否则"跨三列"的控件只能画在第一列里，跨格就白跨了。
        //
        // **按游标顺序查找（均摊 O(1)）**：调用方（建索引 / 绘制遍历）都按 `children`
        // 顺序传 rect，从上次命中的下标往后扫即可；找不到才整圈回退扫描一遍 ——
        // 语义与原来的线性查找完全一致，但把 O(n²) 降成 O(n)。
        let n = self.children.len();
        if n > 0 {
            let start = self.clip_cursor.get() % n;
            for k in 0..n {
                let i = (start + k) % n;
                if self.children[i].rect() == cell_rect {
                    self.clip_cursor.set(i);
                    if self.children[i].flex().absolute.is_some() {
                        // 绝对定位允许溢出容器（与 Flex 一致），不做逐子裁剪。
                        return None;
                    }
                    // 裁切矩形在 `arrange` 里已按"格 / 跨格并集"算好并缓存，
                    // 这里只读数组 —— 不再现算前缀和、也不再查 placements 哈希。
                    if let Some(r) = self.child_clip_rects.get(i).copied() {
                        return Some(r);
                    }
                    break;
                }
            }
        }
        Some(cell_rect)
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {
        // **不画子控件**：框架的渲染模型是"树遍历每个节点各自画自己"
        // （`render_pass` 递归）。容器若再遍历一遍，每个子控件会被**画两次**——
        // 半透明元素会变深，且第二次不带任何剪裁。这是实测抓到的。
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(format!("grid {}", self.id))
            .prop("cols", self.cols.len().to_string())
            .prop("rows", self.row_heights.len().to_string())
            .prop("children", self.children.len().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小占位控件（只用于验证布局矩形）。
    struct TestLeaf {
        id: String,
        rect: Rect,
        item: crate::FlexItem,
    }

    impl TestLeaf {
        fn new(id: &str) -> Self {
            Self {
                id: id.to_string(),
                rect: Rect::ZERO,
                item: crate::FlexItem::NO_LIMITS,
            }
        }

        fn with_item(mut self, item: crate::FlexItem) -> Self {
            self.item = item;
            self
        }
    }

    impl Widget for TestLeaf {
        fn id(&self) -> &str {
            &self.id
        }
        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(10.0, 10.0))
        }
        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }
        fn rect(&self) -> Rect {
            self.rect
        }
        fn flex(&self) -> crate::FlexItem {
            self.item
        }
        fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
            EventResult::Ignored
        }
        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct HeightByWidthLeaf {
        id: &'static str,
        rect: Rect,
    }

    impl Widget for HeightByWidthLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(120.0, 10.0))
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            Some(if width <= 120.0 { 60.0 } else { 20.0 })
        }

        fn is_width_dependent_height(&self) -> bool {
            true
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct WideHeightByWidthLeaf {
        id: &'static str,
        rect: Rect,
    }

    struct CompressibleHeightLeaf {
        rect: Rect,
    }

    impl Widget for CompressibleHeightLeaf {
        fn id(&self) -> &str {
            "compressible-height"
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(80.0, 10.0))
        }

        fn min_content_size(&mut self, _m: &dyn TextMetrics, _cache: &mut LayoutCache) -> Size {
            Size::new(30.0, 10.0)
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            Some(if width <= 40.0 { 90.0 } else { 10.0 })
        }

        fn is_width_dependent_height(&self) -> bool {
            true
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    impl Widget for WideHeightByWidthLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(10.0, 10.0))
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            Some(if width >= 140.0 { 60.0 } else { 10.0 })
        }

        fn is_width_dependent_height(&self) -> bool {
            true
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct ClampedHeightLeaf {
        id: &'static str,
        max_height: crate::Dimension,
        rect: Rect,
    }

    impl Widget for ClampedHeightLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn flex(&self) -> crate::FlexItem {
            crate::FlexItem {
                max_height: self.max_height,
                ..crate::FlexItem::NO_LIMITS
            }
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(80.0, 10.0))
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            _width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            Some(60.0)
        }

        fn is_width_dependent_height(&self) -> bool {
            true
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    fn resolve(tracks: &[GridTrack], avail: f32, gap: f32) -> Vec<f32> {
        Grid::resolve_tracks(tracks, avail, gap, |_| 0.0)
    }

    #[test]
    fn fixed_columns_keep_their_width() {
        let w = resolve(
            &[
                GridTrack::Fixed(100.0),
                GridTrack::Fixed(100.0),
                GridTrack::Fixed(100.0),
            ],
            400.0,
            10.0,
        );
        assert_eq!(w, vec![100.0, 100.0, 100.0], "固定列不应被拉伸");
    }

    #[test]
    fn fractions_split_remaining_space() {
        let w = resolve(
            &[
                GridTrack::Fixed(100.0),
                GridTrack::Fraction(1.0),
                GridTrack::Fraction(1.0),
            ],
            400.0,
            0.0,
        );
        assert_eq!(w, vec![100.0, 150.0, 150.0], "剩余 300 应各分 150");
    }

    #[test]
    fn mixed_tracks_account_for_gaps_and_auto() {
        // 400 - 间距 20 - Fixed 100 - Auto 50 = 230 给 Fraction
        let w = Grid::resolve_tracks(
            &[
                GridTrack::Fixed(100.0),
                GridTrack::Auto,
                GridTrack::Fraction(1.0),
            ],
            400.0,
            10.0,
            |i| if i == 1 { 50.0 } else { 0.0 },
        );
        assert_eq!(w, vec![100.0, 50.0, 230.0]);
    }

    #[test]
    fn auto_uses_largest_content_in_that_track() {
        let w = Grid::resolve_tracks(
            &[GridTrack::Auto, GridTrack::Fraction(1.0)],
            300.0,
            0.0,
            |i| if i == 0 { 120.0 } else { 0.0 },
        );
        assert_eq!(w, vec![120.0, 180.0]);
    }

    #[test]
    fn empty_tracks_take_everything() {
        assert_eq!(resolve(&[], 250.0, 8.0), vec![250.0]);
    }

    #[test]
    fn rows_resolve_independently_of_columns() {
        let h = resolve(
            &[GridTrack::Fixed(40.0), GridTrack::Fraction(1.0)],
            100.0,
            0.0,
        );
        assert_eq!(h, vec![40.0, 60.0]);
    }

    #[test]
    fn cell_mapping_wraps_by_column_count() {
        let g = Grid::new("g", vec![GridTrack::Fixed(10.0); 3], vec![GridTrack::Auto]);
        assert_eq!(g.cell_of(0), (0, 0));
        assert_eq!(g.cell_of(2), (2, 0));
        assert_eq!(g.cell_of(3), (0, 1), "第 4 个应换到第二行首列");
        assert_eq!(g.cell_of(4), (1, 1));
    }

    #[test]
    fn child_rects_follow_tracks_and_gaps() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0), GridTrack::Fixed(20.0)],
        )
        .gap(10.0, 5.0);
        // 用最小占位控件就行：本测试只验证矩形计算。
        for (i, name) in ["a", "b", "c", "d"].iter().enumerate() {
            let _ = i;
            g.children.push(Box::new(TestLeaf::new(name)));
        }
        g.rect = Rect::new(100.0, 200.0, 110.0, 45.0);
        g.col_widths = vec![50.0, 50.0];
        g.row_heights = vec![20.0, 20.0];

        let r = g.child_rects();
        assert_eq!(r[0], Rect::new(100.0, 200.0, 50.0, 20.0), "左上");
        assert_eq!(
            r[1],
            Rect::new(160.0, 200.0, 50.0, 20.0),
            "右上（含列间距 10）"
        );
        assert_eq!(
            r[2],
            Rect::new(100.0, 225.0, 50.0, 20.0),
            "左下（含行间距 5）"
        );
        assert_eq!(r[3], Rect::new(160.0, 225.0, 50.0, 20.0), "右下");
    }

    #[test]
    fn grid_arrange_applies_relative_offset_without_moving_tracks() {
        let mut g = Grid::new(
            "relative",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0), GridTrack::Fixed(20.0)],
        )
        .with_children(vec![
            Box::new(
                TestLeaf::new("a").with_item(crate::FlexItem::NO_LIMITS.relative_offset(4.0, -2.0)),
            ),
            Box::new(TestLeaf::new("b")),
        ]);
        let mut cache = LayoutCache::new();
        let metrics = Mono;
        let _ = g.measure(
            &metrics,
            crate::Constraints::loose(Size::new(50.0, 40.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(Size::new(50.0, 40.0)), &metrics, &mut cache);
        let rects = g.child_rects();

        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(g.children[0].rect(), Rect::new(4.0, -2.0, 50.0, 20.0));
        assert_eq!(g.children[1].rect(), Rect::new(0.0, 20.0, 50.0, 20.0));
        assert_eq!(
            g.children_clip(g.children[0].rect()),
            Some(Rect::new(0.0, 0.0, 50.0, 20.0)),
            "视觉偏移不得移动该控件的格子裁剪"
        );
    }

    // ================= 显式定位（place）=================

    /// 一个 3×3 网格，每列 50 / 每行 20，间距 (10, 5)，原点 (100, 200)。
    fn grid_3x3() -> Grid {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 3],
            vec![GridTrack::Fixed(20.0); 3],
        )
        .gap(10.0, 5.0)
        .with_children(vec![
            Box::new(TestLeaf::new("a")),
            Box::new(TestLeaf::new("b")),
            Box::new(TestLeaf::new("c")),
            Box::new(TestLeaf::new("d")),
        ]);
        g.rect = Rect::new(100.0, 200.0, 200.0, 100.0);
        g.col_widths = vec![50.0, 50.0, 50.0];
        g.row_heights = vec![20.0, 20.0, 20.0];
        g
    }

    fn rect_of(g: &Grid, id: &str) -> Rect {
        let idx = g
            .children
            .iter()
            .position(|c| c.id() == id)
            .expect("子控件存在");
        g.child_rects()[idx]
    }

    #[test]
    fn place_single_cell_matches_sequential_layout() {
        let mut g = grid_3x3();
        g.place("a", 0..1, 0..1).expect("单格");
        // 顺序排布时 "a" 也在 (0,0)：两者必须一致
        assert_eq!(rect_of(&g, "a"), Rect::new(100.0, 200.0, 50.0, 20.0));
    }

    #[test]
    fn place_spanning_columns_matches_union_plus_gaps() {
        let mut g = grid_3x3();
        g.place("a", 0..3, 0..1).expect("跨三列");
        // 宽 = 50 + 10 + 50 + 10 + 50 = 170
        assert_eq!(rect_of(&g, "a"), Rect::new(100.0, 200.0, 170.0, 20.0));
    }

    #[test]
    fn place_spanning_rows_matches_union_plus_gaps() {
        let mut g = grid_3x3();
        g.place("a", 1..2, 0..3).expect("跨三行");
        // x = 100 + 50 + 10 = 160；高 = 20 + 5 + 20 + 5 + 20 = 70
        assert_eq!(rect_of(&g, "a"), Rect::new(160.0, 200.0, 50.0, 70.0));
    }

    #[test]
    fn place_spanning_both_axes() {
        let mut g = grid_3x3();
        g.place("a", 1..3, 1..3).expect("跨两列两行");
        // x = 100 + 50 + 10 = 160；y = 200 + 20 + 5 = 225
        // w = 50 + 10 + 50 = 110；h = 20 + 5 + 20 = 45
        assert_eq!(rect_of(&g, "a"), Rect::new(160.0, 225.0, 110.0, 45.0));
    }

    #[test]
    fn place_rejects_overlapping_spans() {
        let mut g = grid_3x3();
        g.place("a", 0..2, 0..1).expect("先放 a");
        let err = g.place("b", 1..3, 0..1).expect_err("应与 a 冲突");
        match &err {
            PlacementError::Overlap { id, with, .. } => {
                assert_eq!(id, "b");
                assert_eq!(with.as_deref(), Some("a"), "应指出冲突方");
            }
            other => panic!("应为 Overlap，实际 {other:?}"),
        }
    }

    #[test]
    fn place_allows_adjacent_but_disjoint_cells() {
        let mut g = grid_3x3();
        g.place("a", 0..1, 0..1).expect("a");
        g.place("b", 1..2, 0..1).expect("相邻不算冲突");
        g.place("c", 0..1, 1..2).expect("下一行不算冲突");
    }

    #[test]
    fn place_rejects_column_out_of_bounds_and_unknown_ids() {
        let mut g = grid_3x3();
        assert_eq!(
            g.place("a", 0..4, 0..1),
            Err(PlacementError::OutOfBounds {
                axis: "col",
                end: 4,
                limit: 3
            })
        );
        assert_eq!(
            g.place("zzz", 0..1, 0..1),
            Err(PlacementError::UnknownChild {
                id: "zzz".to_string()
            })
        );
        assert!(matches!(
            g.place("a", 2..2, 0..1),
            Err(PlacementError::EmptyRange { axis: "col", .. })
        ));
    }

    #[test]
    fn place_bumps_layout_version_only_on_success() {
        let mut g = grid_3x3();
        assert_eq!(Widget::layout_version(&g), g.version, "Widget 必须暴露版本");
        let before = g.version;
        g.place("a", 0..1, 0..1).expect("ok");
        assert_eq!(g.version, before + 1, "成功应 bump");

        let v = g.version;
        let _ = g.place("b", 0..1, 0..1); // 与 a 冲突
        assert_eq!(g.version, v, "失败不应 bump");
    }

    #[test]
    fn replace_placement_frees_the_old_cells() {
        let mut g = grid_3x3();
        g.place("a", 0..2, 0..1).expect("a 占 0..2");
        g.place("a", 2..3, 0..1).expect("改到 2..3（已释放旧格）");
        g.place("b", 0..2, 0..1).expect("旧格已空出，应能放 b");
    }

    #[test]
    fn failed_replacement_is_transactional() {
        let mut g = grid_3x3();
        g.place("a", 0..2, 0..1).expect("a");
        g.place("b", 2..3, 0..1).expect("b");
        let before = g.placement_of("a");
        let version = g.version;

        let error = g.place("a", 2..3, 0..1).expect_err("与 b 冲突必须失败");
        assert!(matches!(
            error,
            PlacementError::Overlap {
                with: Some(ref other),
                existing: Some(existing),
                ..
            } if other == "b" && existing == GridSpan {
                col_start: 2,
                col_end: 3,
                row_start: 0,
                row_end: 1,
            }
        ));
        assert_eq!(g.placement_of("a"), before, "失败不得移除旧的定位");
        assert_eq!(g.version, version, "失败不得 bump layout_version");
        assert!(
            matches!(
                g.place("c", 0..1, 0..1),
                Err(PlacementError::Overlap {
                    with: Some(ref other),
                    ..
                }) if other == "a"
            ),
            "旧定位仍必须保留在冲突检查中"
        );

        g.place("a", 1..2, 0..1).expect("成功重定位");
        g.place("c", 0..1, 0..1).expect("成功重定位后旧格必须释放");
    }

    // ================= 跨格归因（最长路）=================

    /// 可指定内在尺寸的叶子（模拟 min-content）。
    struct SizedLeaf {
        id: String,
        size: Size,
        rect: Rect,
    }

    impl SizedLeaf {
        fn new(id: &str, w: f32, h: f32) -> Self {
            Self {
                id: id.to_string(),
                size: Size::new(w, h),
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for SizedLeaf {
        fn id(&self) -> &str {
            &self.id
        }
        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(self.size)
        }
        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }
        fn rect(&self) -> Rect {
            self.rect
        }
        fn render(&mut self, _ctx: &mut dyn crate::RenderCtx) {}
    }

    /// 同时声明 max-content 与 min-content 的叶子，用来验证窄容器压缩。
    struct CompressibleLeaf {
        id: String,
        max_width: f32,
        min_width: f32,
        min_calls: Option<std::rc::Rc<std::cell::Cell<usize>>>,
        rect: Rect,
    }

    impl CompressibleLeaf {
        fn new(id: &str, max_width: f32, min_width: f32) -> Self {
            Self {
                id: id.to_string(),
                max_width,
                min_width,
                min_calls: None,
                rect: Rect::ZERO,
            }
        }

        fn with_counter(
            id: &str,
            max_width: f32,
            min_width: f32,
            min_calls: std::rc::Rc<std::cell::Cell<usize>>,
        ) -> Self {
            Self {
                id: id.to_string(),
                max_width,
                min_width,
                min_calls: Some(min_calls),
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for CompressibleLeaf {
        fn id(&self) -> &str {
            &self.id
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(self.max_width, 10.0))
        }

        fn min_content_size(&mut self, _m: &dyn TextMetrics, _cache: &mut LayoutCache) -> Size {
            if let Some(calls) = &self.min_calls {
                calls.set(calls.get() + 1);
            }
            Size::new(self.min_width, 10.0)
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn crate::RenderCtx) {}
    }

    /// 本地等宽度量（与其他测试同构）。
    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, t: &str, _s: &crate::TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 8.0, 16.0)
        }
        fn line_height(&self, _s: &crate::TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    /// 建一个只有 Auto 轨道的网格（内容决定宽度）。
    fn auto_grid(cols: usize, rows: usize, children: Vec<Box<dyn Widget>>) -> Grid {
        Grid::new(
            "g",
            vec![GridTrack::Auto; cols],
            vec![GridTrack::Auto; rows],
        )
        .gap(0.0, 0.0)
        .with_children(children)
    }

    fn measured(mut g: Grid, w: f32, h: f32) -> Grid {
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(w, h));
        let _ = g.measure(&Mono, c, &mut cache);
        g
    }

    #[test]
    fn grid_backfills_auto_row_height_after_column_resolution() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(120.0)],
            vec![GridTrack::Auto, GridTrack::Auto],
        )
        .with_children(vec![
            Box::new(HeightByWidthLeaf {
                id: "wrapped",
                rect: Rect::ZERO,
            }) as Box<dyn Widget>,
            Box::new(TestLeaf::new("tail")) as Box<dyn Widget>,
        ]);

        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(120.0, 200.0));
        let _ = g.measure(&Mono, c, &mut cache);
        g.arrange(Rect::from_size(Size::new(120.0, 200.0)), &Mono, &mut cache);

        let rects = g.child_rects();
        assert_eq!(rects[0].h, 60.0, "自动行高应使用最终列宽回填");
        assert_eq!(rects[1].y, 60.0, "下一行必须从回填后的高度开始");
        assert!(
            rects[0].bottom() <= rects[1].y,
            "回填后行与行不得重叠：{rects:?}"
        );
    }

    #[test]
    fn grid_reflow_uses_explicit_cell_width_for_backfill() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fraction(1.0)],
            vec![GridTrack::Auto],
        )
        .with_children(vec![
            Box::new(WideHeightByWidthLeaf {
                id: "placed",
                rect: Rect::ZERO,
            }) as Box<dyn Widget>,
            Box::new(TestLeaf::new("auto")) as Box<dyn Widget>,
        ]);
        g.place("placed", 1..2, 0..1).expect("放到第二列");

        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 200.0)),
            &mut cache,
        );
        // 最终矩形比 measure 约束宽：第二列从 50 变 150，跨过回填阈值。
        g.arrange(Rect::from_size(Size::new(200.0, 200.0)), &Mono, &mut cache);

        let rects = g.child_rects();
        assert_eq!(rects[0].w, 150.0);
        assert_eq!(
            rects[0].h, 60.0,
            "arrange 必须用显式定位后的实际列宽回填：{rects:?}"
        );
        assert_eq!(rects[1].h, 60.0, "同一自动行应一起抬高：{rects:?}");
    }

    #[test]
    fn grid_reflow_can_shrink_rows_after_widening() {
        let mut g = Grid::new("g", vec![GridTrack::Fraction(1.0)], vec![GridTrack::Auto])
            .with_children(vec![Box::new(HeightByWidthLeaf {
                id: "wrapped",
                rect: Rect::ZERO,
            })]);

        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 400.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(Size::new(100.0, 400.0)), &Mono, &mut cache);
        assert_eq!(g.child_rects()[0].h, 60.0, "窄列应回填为 60");

        g.arrange(Rect::from_size(Size::new(200.0, 400.0)), &Mono, &mut cache);
        assert_eq!(
            g.child_rects()[0].h,
            20.0,
            "变宽后必须从原始尺寸重建行高，不能保留旧的 60"
        );

        g.arrange(Rect::from_size(Size::new(100.0, 400.0)), &Mono, &mut cache);
        assert_eq!(g.child_rects()[0].h, 60.0, "再次变窄应恢复为 60");
    }

    #[test]
    fn auto_columns_measure_children_at_true_content_width() {
        let g = auto_grid(
            2,
            1,
            vec![
                Box::new(SizedLeaf::new("wide", 150.0, 10.0)),
                Box::new(SizedLeaf::new("small", 30.0, 10.0)),
            ],
        );
        let g = measured(g, 200.0, 100.0);
        assert_eq!(
            g.col_widths,
            vec![150.0, 30.0],
            "Auto 列不得被平均宽 100 截断"
        );
    }

    #[test]
    fn auto_columns_compress_to_min_content_when_space_is_tight() {
        let g = measured(
            auto_grid(
                2,
                1,
                vec![
                    Box::new(CompressibleLeaf::new("wide", 80.0, 40.0)),
                    Box::new(CompressibleLeaf::new("small", 70.0, 30.0)),
                ],
            ),
            100.0,
            100.0,
        );

        let total: f32 = g.col_widths.iter().sum();
        assert!(
            (total - 100.0).abs() <= 0.01,
            "两列应恰好压进 100px，实测 {:?}",
            g.col_widths
        );
        assert!(
            (g.col_widths[0] - 55.0).abs() <= 0.01 && (g.col_widths[1] - 45.0).abs() <= 0.01,
            "应按可压缩量比例收缩，实测 {:?}",
            g.col_widths
        );
        let rects = g.child_rects();
        assert!((rects[0].w - 55.0).abs() <= 0.01, "第一列矩形 {rects:?}");
        assert!((rects[1].w - 45.0).abs() <= 0.01, "第二列矩形 {rects:?}");
    }

    #[test]
    fn auto_columns_stop_at_min_content_instead_of_collapsing_to_zero() {
        let g = measured(
            auto_grid(
                2,
                1,
                vec![
                    Box::new(CompressibleLeaf::new("a", 100.0, 80.0)),
                    Box::new(CompressibleLeaf::new("b", 100.0, 80.0)),
                ],
            ),
            100.0,
            100.0,
        );

        assert_eq!(
            g.col_widths,
            vec![80.0, 80.0],
            "空间仍不足时应停在 min-content 并允许溢出，不能把文字压成零宽"
        );
        let total: f32 = g.col_widths.iter().sum();
        assert!(total > 100.0, "容量不足时必须保留可读下限，实测 {total}");
    }

    #[test]
    fn auto_columns_keep_fixed_tracks_and_span_floors_under_compression() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(80.0), GridTrack::Auto, GridTrack::Auto],
            vec![GridTrack::Auto],
        )
        .with_children(vec![
            Box::new(CompressibleLeaf::new("span", 100.0, 80.0)),
            Box::new(CompressibleLeaf::new("tail", 20.0, 10.0)),
        ]);
        g.place("span", 1..3, 0..1).expect("跨第 2、3 列");
        g.place("tail", 0..1, 0..1).expect("固定列");

        let g = measured(g, 100.0, 100.0);
        assert_eq!(g.col_widths[0], 80.0, "Fixed 轨道不得被压缩");
        let span_width = g.col_widths[1] + g.col_widths[2];
        assert!(
            span_width >= 79.99,
            "跨格内容压到 min-content 80 后不得继续缩小：{:?}",
            g.col_widths
        );
        assert!(
            g.col_widths.iter().sum::<f32>() > 100.0,
            "固定列 + 跨格下限超容量时应保留溢出，实测 {:?}",
            g.col_widths
        );
    }

    #[test]
    fn compression_honors_single_cell_minimum_even_with_spanning_children() {
        let mut g =
            Grid::new("g", vec![GridTrack::Auto; 3], vec![GridTrack::Auto]).with_children(vec![
                Box::new(CompressibleLeaf::new("single", 80.0, 60.0)),
                Box::new(CompressibleLeaf::new("span", 120.0, 100.0)),
            ]);
        g.place("single", 0..1, 0..1).expect("第一列");
        g.place("span", 1..3, 0..1).expect("跨第二、三列");

        let g = measured(g, 120.0, 100.0);
        assert!(
            g.col_widths[0] >= 59.99,
            "跨格存在时单格 min-content 也不能被忽略：{:?}",
            g.col_widths
        );
        assert!(
            g.col_widths[1] + g.col_widths[2] >= 99.99,
            "跨格 min-content 下限必须成立：{:?}",
            g.col_widths
        );
    }

    #[test]
    fn wide_measure_skips_min_content_and_narrow_arrange_computes_it_once_per_child() {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let mut g = auto_grid(
            2,
            1,
            vec![
                Box::new(CompressibleLeaf::with_counter(
                    "wide",
                    80.0,
                    40.0,
                    calls.clone(),
                )),
                Box::new(CompressibleLeaf::with_counter(
                    "small",
                    70.0,
                    30.0,
                    calls.clone(),
                )),
            ],
        );

        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        assert_eq!(calls.get(), 0, "宽裕布局不得额外跑 min-content 测量");
        assert_eq!(g.col_widths, vec![80.0, 70.0]);

        g.arrange(Rect::from_size(Size::new(100.0, 100.0)), &Mono, &mut cache);
        assert_eq!(calls.get(), 2, "变窄后每个子项只测一次 min-content");
        assert!(
            (g.col_widths[0] - 55.0).abs() <= 0.01 && (g.col_widths[1] - 45.0).abs() <= 0.01,
            "arrange 按最终宽度重新压缩，实测 {:?}",
            g.col_widths
        );
    }

    #[test]
    fn empty_row_track_height_for_width_uses_content() {
        let mut g =
            Grid::new("g", vec![GridTrack::Fixed(100.0)], vec![]).with_children(vec![Box::new(
                HeightByWidthLeaf {
                    id: "wrapped",
                    rect: Rect::ZERO,
                },
            )]);
        let mut cache = LayoutCache::new();
        let measured = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 200.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 200.0, "有限约束下空行轨道仍应填满");
        let height = g
            .height_for_width(&Mono, 100.0, &mut cache)
            .expect("宽度相关高度应可回填");
        assert_eq!(height, 60.0, "自动高度应取内容 60，而不是空轨道的 0");
    }

    #[test]
    fn fraction_row_tracks_height_for_width_uses_content() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(100.0)],
            vec![GridTrack::Fraction(1.0)],
        )
        .with_children(vec![Box::new(HeightByWidthLeaf {
            id: "wrapped",
            rect: Rect::ZERO,
        })]);
        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 400.0)),
            &mut cache,
        );
        let height = g
            .height_for_width(&Mono, 100.0, &mut cache)
            .expect("宽度相关高度应可回填");
        assert_eq!(height, 60.0, "Auto 高度下 Fraction 行应取内容高");
    }

    #[test]
    fn grid_backfill_respects_child_min_max_height() {
        let mut g = Grid::new("g", vec![GridTrack::Fraction(1.0)], vec![GridTrack::Auto])
            .with_children(vec![Box::new(ClampedHeightLeaf {
                id: "clamped",
                max_height: crate::Dimension::Px(30.0),
                rect: Rect::ZERO,
            })]);
        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 200.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(Size::new(100.0, 200.0)), &Mono, &mut cache);
        assert_eq!(
            g.child_rects()[0].h,
            30.0,
            "height_for_width 回填值必须应用 max_height"
        );
    }

    #[test]
    fn height_for_width_uses_compressed_auto_column_width() {
        let mut g = Grid::new("g", vec![GridTrack::Auto], vec![GridTrack::Auto])
            .with_children(vec![Box::new(CompressibleHeightLeaf { rect: Rect::ZERO })]);
        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(200.0, 400.0)),
            &mut cache,
        );
        assert_eq!(g.col_widths, vec![80.0], "宽布局先按 max-content 排");

        let height = g
            .height_for_width(&Mono, 40.0, &mut cache)
            .expect("宽度相关高度应可回填");
        assert_eq!(
            height, 90.0,
            "height_for_width 必须用压缩后的 40px 列宽回填，而不是旧的 80px"
        );
    }

    #[test]
    fn height_for_width_uses_compressed_minmax_column_width() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::MinMax {
                min: 0.0,
                max: 100.0,
            }],
            vec![GridTrack::Auto],
        )
        .with_children(vec![Box::new(CompressibleHeightLeaf { rect: Rect::ZERO })]);
        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(200.0, 400.0)),
            &mut cache,
        );
        assert_eq!(g.col_widths, vec![80.0], "宽布局按 max-content 80 排");

        let height = g
            .height_for_width(&Mono, 40.0, &mut cache)
            .expect("MinMax 列下宽度相关高度应可回填");
        assert_eq!(
            height, 90.0,
            "MinMax 列在窄宽度下也必须压到 40px 再回填高度"
        );
    }

    #[test]
    fn grid_span_reflow_uses_final_width_on_arrange() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fraction(1.0), GridTrack::Fraction(1.0)],
            vec![GridTrack::Auto],
        )
        .with_children(vec![Box::new(HeightByWidthLeaf {
            id: "wrapped",
            rect: Rect::ZERO,
        })]);
        g.place("wrapped", 0..2, 0..1).expect("跨两列");

        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 400.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(Size::new(300.0, 400.0)), &Mono, &mut cache);

        let rect = g.child_rects()[0];
        assert_eq!(rect.w, 300.0, "跨格列宽必须按最终内容区重解");
        assert_eq!(rect.h, 20.0, "跨格控件也应按最终宽度回填高度");
    }

    #[test]
    fn grid_auto_span_reflow_uses_effective_span_width() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fraction(1.0), GridTrack::Fraction(1.0)],
            vec![GridTrack::Auto],
        )
        .with_children(vec![Box::new(HeightByWidthLeaf {
            id: "wrapped",
            rect: Rect::ZERO,
        })]);
        g.span("wrapped", 2, 1).expect("自动流跨两列");

        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 400.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(Size::new(300.0, 400.0)), &Mono, &mut cache);

        let rect = g.child_rects()[0];
        assert_eq!(rect.w, 300.0, "自动跨格也必须拿到完整跨度宽");
        assert_eq!(rect.h, 20.0, "自动跨格控件应按实际跨度回填高度");
    }

    #[test]
    fn spanning_columns_distribute_min_content_across_tracks() {
        // 跨 2 列，内在宽 150：两列总和必须 >= 150，且不得让第一列独吞。
        let mut g = auto_grid(2, 1, vec![Box::new(SizedLeaf::new("wide", 150.0, 10.0))]);
        g.place("wide", 0..2, 0..1).expect("跨两列");
        let g = measured(g, 400.0, 100.0);

        let total: f32 = g.col_widths.iter().sum();
        assert!(total >= 149.9, "两列总宽应 >= 150，实测 {total}");
        assert!(
            g.col_widths[0] <= 150.1 && g.col_widths[1] <= 150.1,
            "不应把 150 全塞进一列：{:?}",
            g.col_widths
        );
    }

    #[test]
    fn spanning_tracks_account_for_inner_gaps_once() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Auto, GridTrack::Auto],
            vec![GridTrack::Auto],
        )
        .gap(10.0, 0.0)
        .with_children(vec![Box::new(SizedLeaf::new("wide", 150.0, 10.0))]);
        g.place("wide", 0..2, 0..1).expect("跨两列");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(400.0, 100.0)),
            &mut cache,
        );
        assert!(
            (g.col_widths.iter().sum::<f32>() - 140.0).abs() <= 0.01,
            "跨格宽 150 含一个 10px 间距，轨道总和必须恰为 140：{:?}",
            g.col_widths
        );
        g.arrange(Rect::new(0.0, 0.0, 400.0, size.h), &Mono, &mut cache);
        let rect = rect_of(&g, "wide");
        assert!(
            (rect.w - 150.0).abs() <= 0.01,
            "跨格矩形必须含区间内间距但不重复放大：{rect:?}"
        );
    }

    #[test]
    fn spanning_tracks_distribute_growth_under_minmax_limits() {
        let mut g = Grid::new(
            "g",
            vec![
                GridTrack::MinMax {
                    min: 10.0,
                    max: 50.0,
                },
                GridTrack::Auto,
            ],
            vec![GridTrack::Auto],
        )
        .with_children(vec![Box::new(SizedLeaf::new("wide", 120.0, 10.0))]);
        g.place("wide", 0..2, 0..1).expect("跨两列");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        assert!(
            (g.col_widths[0] - 50.0).abs() <= 0.01 && (g.col_widths[1] - 70.0).abs() <= 0.01,
            "MinMax 先长到上限 50，剩余 70 必须由 Auto 轨道承接：{:?}",
            g.col_widths
        );
        g.arrange(Rect::new(0.0, 0.0, 300.0, size.h), &Mono, &mut cache);
        assert_eq!(rect_of(&g, "wide").w, 120.0);
    }

    #[test]
    fn spanning_tracks_keep_fixed_base_and_grow_free_tracks() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(80.0), GridTrack::Auto],
            vec![GridTrack::Auto],
        )
        .gap(10.0, 0.0)
        .with_children(vec![Box::new(SizedLeaf::new("wide", 150.0, 10.0))]);
        g.place("wide", 0..2, 0..1).expect("跨两列");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(400.0, 100.0)),
            &mut cache,
        );
        assert!(
            (g.col_widths[0] - 80.0).abs() <= 0.01 && (g.col_widths[1] - 60.0).abs() <= 0.01,
            "Fixed 轨道保持 80，含 10px gap 的缺口由 Auto 轨道补足：{:?}",
            g.col_widths
        );
        g.arrange(Rect::new(0.0, 0.0, 400.0, size.h), &Mono, &mut cache);
        assert_eq!(rect_of(&g, "wide").w, 150.0);
    }

    #[test]
    fn spanning_tracks_overflow_uniformly_after_all_growth_limits() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(40.0), GridTrack::Fixed(40.0)],
            vec![GridTrack::Auto],
        )
        .gap(10.0, 0.0)
        .with_children(vec![Box::new(SizedLeaf::new("wide", 100.0, 10.0))]);
        g.place("wide", 0..2, 0..1).expect("跨两列");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(400.0, 100.0)),
            &mut cache,
        );
        assert!(
            (g.col_widths[0] - 45.0).abs() <= 0.01 && (g.col_widths[1] - 45.0).abs() <= 0.01,
            "所有固定轨道触顶后，跨格缺额必须均摊而不是只挤压末轨：{:?}",
            g.col_widths
        );
        g.arrange(Rect::new(0.0, 0.0, 400.0, size.h), &Mono, &mut cache);
        assert_eq!(rect_of(&g, "wide").w, 100.0);
    }

    #[test]
    fn overlapping_spans_resolve_independently_of_child_insertion_order() {
        fn run(sorted_wide_first: bool) -> Vec<f32> {
            let wide = || Box::new(SizedLeaf::new("wide", 150.0, 10.0)) as Box<dyn Widget>;
            let pair = || Box::new(SizedLeaf::new("pair", 100.0, 10.0)) as Box<dyn Widget>;
            let children = if sorted_wide_first {
                vec![wide(), pair()]
            } else {
                vec![pair(), wide()]
            };
            let mut g = Grid::new("g", vec![GridTrack::Auto; 3], vec![GridTrack::Auto; 2])
                .with_children(children);
            g.place("wide", 0..3, 0..1).expect("跨三列");
            g.place("pair", 1..3, 1..2).expect("跨后两列");
            measured(g, 300.0, 100.0).col_widths
        }

        let first = run(true);
        let second = run(false);
        assert_eq!(
            first, second,
            "轨道分配不得随子项插入顺序改变：{first:?} vs {second:?}"
        );
        assert!(
            (first[0] - 50.0 / 3.0).abs() <= 0.01
                && (first[1] - 200.0 / 3.0).abs() <= 0.01
                && (first[2] - 200.0 / 3.0).abs() <= 0.01,
            "短跨格先满足，再均摊长跨格缺额：{first:?}"
        );
    }

    #[test]
    fn spanning_both_axes_solves_rows_and_columns_independently() {
        // 3×3：big 占左上 2×2，small 放在第三列第一行（不会冲突）
        let mut g = auto_grid(
            3,
            3,
            vec![
                Box::new(SizedLeaf::new("big", 150.0, 90.0)),
                Box::new(SizedLeaf::new("small", 40.0, 20.0)),
            ],
        );
        g.place("big", 0..2, 0..2).expect("跨 2×2");
        g.place("small", 2..3, 0..1).expect("右上格");
        let g = measured(g, 400.0, 300.0);

        let cw: f32 = g.col_widths.iter().sum();
        let rh: f32 = g.row_heights.iter().sum();
        assert!(cw >= 149.9, "列总宽应 >= 150，实测 {cw}");
        assert!(rh >= 89.9, "行总高应 >= 90，实测 {rh}");
        assert!(
            g.col_widths[2] >= 39.9,
            "单格控件的 40px 也要被满足，实测 {:?}",
            g.col_widths
        );
    }

    #[test]
    fn single_cell_children_are_not_affected_by_spans() {
        // 混合：跨格 + 单格。单格控件的内容宽不不应被跨格约束压缩。
        // 行 0 被 tall 占满，单格控件放在行 1
        let mut g = auto_grid(
            3,
            2,
            vec![
                Box::new(SizedLeaf::new("tall", 300.0, 10.0)),
                Box::new(SizedLeaf::new("one", 80.0, 10.0)),
            ],
        );
        g.place("tall", 0..3, 0..1).expect("跨三列");
        g.place("one", 0..1, 1..2).expect("单格");
        let g = measured(g, 500.0, 100.0);

        assert!(
            g.col_widths[0] >= 79.9,
            "单格控件 80px 应被满足，实测 {:?}",
            g.col_widths
        );
        let total: f32 = g.col_widths.iter().sum();
        assert!(total >= 299.9, "跨三列需 300，实测 {total}");
    }

    #[test]
    fn no_span_keeps_the_old_resolution_path() {
        // 一个都没跨格：走旧 `resolve_tracks`，Auto 就是各自内容宽。
        let g = auto_grid(
            2,
            1,
            vec![
                Box::new(SizedLeaf::new("a", 30.0, 10.0)),
                Box::new(SizedLeaf::new("b", 70.0, 10.0)),
            ],
        );
        let g = measured(g, 400.0, 100.0);
        assert_eq!(g.col_widths, vec![30.0, 70.0]);
    }

    #[test]
    fn empty_grid_does_not_panic() {
        // 0 个子控件、轨道为空：不能 panic，且尺寸退化为 0 而非 NaN
        let mut g = Grid::new("g", vec![], vec![]);
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(100.0, 100.0));
        let size = g.measure(&Mono, c, &mut cache);
        assert!(
            size.w.is_finite() && size.h.is_finite(),
            "尺寸必须有限：{size:?}"
        );
        assert!(size.w >= 0.0 && size.h >= 0.0);
        g.arrange(Rect::new(0.0, 0.0, 100.0, 100.0), &Mono, &mut cache);
        assert!(g.child_rects().is_empty());
    }

    #[test]
    fn single_cell_grid_gives_the_child_the_content_area() {
        // 1x1 网格 + 1 个子控件：子控件应占满内容区（扣除 padding）
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fraction(1.0)],
            vec![GridTrack::Fraction(1.0)],
        )
        .padding(Edges::all(10.0))
        .with_children(vec![Box::new(SizedLeaf::new("only", 10.0, 10.0))]);
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(100.0, 50.0));
        let _ = g.measure(&Mono, c, &mut cache);
        g.arrange(Rect::new(0.0, 0.0, 100.0, 50.0), &Mono, &mut cache);
        let r = g.child_rects()[0];
        assert_eq!(r, Rect::new(10.0, 10.0, 80.0, 30.0), "应占满内容区");
    }

    // ================= 自动流 + 跨格（span）=================

    #[test]
    fn span_places_auto_flow_child_in_next_free_slot() {
        // 4 列：a 显式占 0..2；b 要 2 列 → 下一个连续空位是 (2,0)
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 4],
            vec![GridTrack::Fixed(20.0); 2],
        )
        .gap(10.0, 5.0)
        .with_children(vec![
            Box::new(TestLeaf::new("a")),
            Box::new(TestLeaf::new("b")),
        ]);
        g.rect = Rect::new(0.0, 0.0, 400.0, 100.0);
        g.col_widths = vec![50.0; 4];
        g.row_heights = vec![20.0, 20.0];
        g.place("a", 0..2, 0..1).expect("a");
        g.span("b", 2, 1).expect("b 要 2 列");
        g.ensure_cells(); // 生产中由 measure 调用；单元测试需显式跑一次
        let rects = g.child_rects();
        // x = 0 + (50+10)*2 = 120
        assert_eq!(
            rects[1],
            Rect::new(120.0, 0.0, 110.0, 20.0),
            "b 应落在 (2,0)"
        );
    }

    #[test]
    fn span_wraps_to_next_row_when_no_fit() {
        // 3 列：a 占 0..2；b 要 2 列 → 行 0 剩下只有 1 列，应换到行 1 的 (0,1)
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 3],
            vec![GridTrack::Fixed(20.0); 2],
        )
        .with_children(vec![
            Box::new(TestLeaf::new("a")),
            Box::new(TestLeaf::new("b")),
        ]);
        g.rect = Rect::ZERO;
        g.col_widths = vec![50.0; 3];
        g.row_heights = vec![20.0, 20.0];
        g.place("a", 0..2, 0..1).expect("a");
        g.span("b", 2, 1).expect("b 要 2 列");
        g.ensure_cells();
        let rects = g.child_rects();
        assert_eq!(
            rects[1],
            Rect::new(0.0, 20.0, 100.0, 20.0),
            "b 应换行到 (0,1)"
        );
    }

    #[test]
    fn span_auto_flow_creates_an_implicit_row_instead_of_overlapping() {
        // 2 列 × 1 声明行：a 占满 2×1；b 也要 2×1。声明的行已满时应在底部
        // 追加隐式 Auto 行，而不是退化为 1×1 覆盖在 (0,0)。
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 2],
            vec![GridTrack::Fixed(20.0); 1],
        )
        .with_children(vec![
            Box::new(SizedLeaf::new("a", 40.0, 10.0)),
            Box::new(SizedLeaf::new("b", 40.0, 25.0)),
        ]);
        g.span("a", 2, 1).expect("a 占满两列");
        g.span("b", 2, 1).expect("b 也要两列");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(
            size,
            Size::new(100.0, 45.0),
            "行高 = 固定 20 + 隐式 Auto 25"
        );
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        let rects = g.child_rects();
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 20.0), "a 占满第 0 行");
        assert_eq!(
            rects[1],
            Rect::new(0.0, 20.0, 100.0, 25.0),
            "b 应落在隐式行 1，不与其他控件重叠"
        );
        assert!(rects[0].bottom() <= rects[1].y);
    }

    #[test]
    fn span_rows_may_exceed_declared_rows_via_implicit_tracks() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0); 1],
        )
        .with_children(vec![Box::new(SizedLeaf::new("tall", 30.0, 60.0))]);
        g.span("tall", 1, 2).expect("行数不受声明行数限制");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        assert_eq!(g.row_heights, vec![20.0, 40.0], "隐式行补足跨行约束");
        assert_eq!(
            g.child_rects()[0],
            Rect::new(0.0, 0.0, 50.0, 60.0),
            "跨两行合计 60"
        );
    }

    #[test]
    fn place_uses_implicit_rows_and_reserves_them_from_auto_flow() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0); 2],
        )
        .with_children(vec![
            Box::new(SizedLeaf::new("far", 20.0, 30.0)),
            Box::new(SizedLeaf::new("a0", 20.0, 10.0)),
            Box::new(SizedLeaf::new("a1", 20.0, 10.0)),
            Box::new(SizedLeaf::new("a2", 20.0, 10.0)),
        ]);
        g.place("far", 0..1, 2..3)
            .expect("显式定位应接受声明行之后的隐式行");

        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(g.row_count(), 4);
        assert_eq!(size, Size::new(50.0, 80.0), "固定 20+20 + 隐式 30+10");
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        assert_eq!(g.row_heights, vec![20.0, 20.0, 30.0, 10.0]);
        assert_eq!(
            g.placement_of("far"),
            Some(GridSpan {
                col_start: 0,
                col_end: 1,
                row_start: 2,
                row_end: 3,
            })
        );
        let rects = g.child_rects();
        assert_eq!(rects[0], Rect::new(0.0, 40.0, 50.0, 30.0));
        assert_eq!(rects[1], Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(rects[2], Rect::new(0.0, 20.0, 50.0, 20.0));
        assert_eq!(
            rects[3],
            Rect::new(0.0, 70.0, 50.0, 10.0),
            "自动流必须跳过显式占用的隐式行"
        );
    }

    #[test]
    fn place_spanning_implicit_rows_reports_overlaps() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 2],
            vec![GridTrack::Fixed(20.0)],
        )
        .with_children(vec![
            Box::new(SizedLeaf::new("tall", 40.0, 40.0)),
            Box::new(SizedLeaf::new("other", 40.0, 10.0)),
        ]);
        g.place("tall", 0..2, 1..3).expect("跨两条隐式行");
        let err = g
            .place("other", 1..2, 2..3)
            .expect_err("隐式行也必须检测冲突");
        match err {
            PlacementError::Overlap {
                id,
                with,
                requested,
                existing,
            } => {
                assert_eq!(id, "other");
                assert_eq!(with.as_deref(), Some("tall"));
                assert_eq!(
                    requested,
                    GridSpan {
                        col_start: 1,
                        col_end: 2,
                        row_start: 2,
                        row_end: 3,
                    }
                );
                assert_eq!(
                    existing,
                    Some(GridSpan {
                        col_start: 0,
                        col_end: 2,
                        row_start: 1,
                        row_end: 3,
                    })
                );
            }
            other => panic!("应为 Overlap，实际 {other:?}"),
        }
    }

    #[test]
    fn span_wider_than_grid_degrades_to_single_cell_and_warns_once() {
        // `span()` 入口已经拒绝列数超过网格；这里直接写 auto_spans
        // 验证内部防御路径仍然只警告一次并退化为 1×1。
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 2],
            vec![GridTrack::Fixed(20.0); 1],
        )
        .with_children(vec![Box::new(TestLeaf::new("a"))]);
        g.auto_spans.insert("a".to_string(), (3, 1));
        g.ensure_cells();
        g.ensure_cells();
        g.ensure_cells();
        assert_eq!(g.auto_effective, vec![(1, 1)], "超宽跨格退化为 1×1");
        assert_eq!(g.auto_cache, vec![(0, 0)]);
        assert_eq!(g.warned_span_ids.len(), 1, "同一 id 只警告一次");

        let mut ok = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 2],
            vec![GridTrack::Fixed(20.0); 1],
        )
        .with_children(vec![Box::new(TestLeaf::new("a"))]);
        ok.span("a", 2, 1).expect("能放下");
        ok.ensure_cells();
        assert!(ok.warned_span_ids.is_empty(), "合法跨格不应警告");
    }

    #[test]
    fn grid_auto_flow_creates_implicit_rows_with_auto_tracks() {
        // 3 列 × 2 声明行，共 8 个 1×1 子控件 → 第 3 行是隐式 Auto 行。
        let mut children: Vec<Box<dyn Widget>> = (0..6)
            .map(|i| Box::new(SizedLeaf::new(&format!("c{i}"), 20.0, 10.0)) as Box<dyn Widget>)
            .collect();
        children.push(Box::new(SizedLeaf::new("c6", 20.0, 30.0)));
        children.push(Box::new(SizedLeaf::new("c7", 20.0, 30.0)));
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0); 3],
            vec![GridTrack::Fixed(20.0); 2],
        )
        .with_children(children);
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(150.0, 70.0), "20 + 20 + 隐式 Auto 30");
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        let rects = g.child_rects();
        assert_eq!(g.row_heights, vec![20.0, 20.0, 30.0]);
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(rects[5], Rect::new(100.0, 20.0, 50.0, 20.0));
        assert_eq!(
            rects[6],
            Rect::new(0.0, 40.0, 50.0, 30.0),
            "第 7 个落进隐式行"
        );
        assert_eq!(rects[7], Rect::new(50.0, 40.0, 50.0, 30.0));
        for (i, a) in rects.iter().enumerate() {
            for (j, b) in rects.iter().enumerate().skip(i + 1) {
                assert!(
                    !(a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()),
                    "子控件 {i} 与 {j} 不得重叠：{a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn empty_row_tracks_use_elastic_first_row_and_auto_implicit_rows() {
        // 3 列、不声明行轨道：首行保持"单条弹性轨道"既有语义，多出的行是隐式 Auto。
        let mut g = Grid::new("g", vec![GridTrack::Fixed(50.0); 3], vec![]).with_children(vec![
            Box::new(SizedLeaf::new("a", 20.0, 10.0)),
            Box::new(SizedLeaf::new("b", 20.0, 10.0)),
            Box::new(SizedLeaf::new("c", 20.0, 10.0)),
            Box::new(SizedLeaf::new("d", 20.0, 25.0)),
        ]);
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(150.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(150.0, 200.0), "首行弹性吃满剩余空间");
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        assert_eq!(
            g.row_heights,
            vec![175.0, 25.0],
            "首行 Fraction(1) + 隐式 Auto 25"
        );
        assert_eq!(
            g.child_rects()[3],
            Rect::new(0.0, 175.0, 50.0, 25.0),
            "第 4 个控件落在隐式行"
        );
    }

    #[test]
    fn minmax_track_clamps_content_between_min_and_max() {
        let track = GridTrack::MinMax {
            min: 40.0,
            max: 100.0,
        };
        let resolve_one = |content: f32| Grid::resolve_tracks(&[track], 300.0, 0.0, |_| content);
        assert_eq!(resolve_one(20.0), vec![40.0], "内容低于下限时取 min");
        assert_eq!(resolve_one(70.0), vec![70.0], "内容在区间内时取内容");
        assert_eq!(resolve_one(180.0), vec![100.0], "内容高于上限时取 max");
        assert_eq!(
            Grid::resolve_tracks(
                &[GridTrack::MinMax {
                    min: 40.0,
                    max: f32::INFINITY,
                }],
                300.0,
                0.0,
                |_| 180.0,
            ),
            vec![180.0],
            "max 为 INFINITY 表示无上限"
        );
    }

    #[test]
    fn minmax_columns_measure_and_arrange_within_bounds() {
        let mut g = Grid::new(
            "g",
            vec![
                GridTrack::MinMax {
                    min: 40.0,
                    max: 100.0,
                },
                GridTrack::Fraction(1.0),
            ],
            vec![GridTrack::Auto],
        )
        .with_children(vec![
            Box::new(SizedLeaf::new("wide", 180.0, 10.0)),
            Box::new(SizedLeaf::new("rest", 30.0, 10.0)),
        ]);
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        assert_eq!(g.col_widths[0], 100.0, "单格内容被夹到 max");
        assert_eq!(g.col_widths[1], 200.0, "剩余空间给 Fraction 列");
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        let rects = g.child_rects();
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 10.0));
        assert_eq!(rects[1], Rect::new(100.0, 0.0, 200.0, 10.0));
        assert_eq!(size, Size::new(300.0, 10.0));

        // 行方向也走同一套夹取逻辑。
        let mut rows = Grid::new(
            "rows",
            vec![GridTrack::Fraction(1.0)],
            vec![GridTrack::MinMax {
                min: 30.0,
                max: 50.0,
            }],
        )
        .with_children(vec![Box::new(SizedLeaf::new("tall", 10.0, 80.0))]);
        let row_size = rows.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 200.0)),
            &mut cache,
        );
        rows.arrange(Rect::from_size(row_size), &Mono, &mut cache);
        assert_eq!(rows.row_heights, vec![50.0]);
        assert_eq!(rows.child_rects()[0].h, 50.0);
    }

    #[test]
    fn minmax_single_cell_content_is_clamped_on_span_resolution_path() {
        // 让其中一个子项跨两列，强制列轨道走 `resolve_by_spans_mode`，
        // 验证单格 MinMax 内容约束在该路径上同样不会超过 max。
        let mut g = Grid::new(
            "g",
            vec![
                GridTrack::MinMax {
                    min: 40.0,
                    max: 100.0,
                },
                GridTrack::Auto,
            ],
            vec![GridTrack::Auto, GridTrack::Auto],
        )
        .with_children(vec![
            Box::new(SizedLeaf::new("wide", 180.0, 10.0)),
            Box::new(SizedLeaf::new("sum", 50.0, 10.0)),
        ]);
        g.place("wide", 0..1, 0..1).expect("wide 在 (0,0)");
        g.place("sum", 0..2, 1..2).expect("sum 跨第 1 行两列");
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(300.0, 100.0)),
            &mut cache,
        );
        assert_eq!(
            g.col_widths,
            vec![100.0, 0.0],
            "180 被夹到 100，跨格 50 已满足"
        );
        assert_eq!(g.row_heights, vec![10.0, 10.0]);
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        let rects = g.child_rects();
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 10.0));
        assert_eq!(rects[1], Rect::new(0.0, 10.0, 100.0, 10.0));
    }

    #[test]
    fn span_unknown_id_returns_err() {
        let mut g = grid_3x3();
        assert_eq!(
            g.span("nope", 2, 1),
            Err(PlacementError::UnknownChild {
                id: "nope".to_string()
            })
        );
    }

    #[test]
    fn span_zero_returns_err() {
        let mut g = grid_3x3();
        assert!(matches!(
            g.span("a", 0, 1),
            Err(PlacementError::EmptyRange { axis: "cols", .. })
        ));
        assert!(matches!(
            g.span("a", 1, 0),
            Err(PlacementError::EmptyRange { axis: "rows", .. })
        ));
        assert!(matches!(
            g.span("a", 9, 1),
            Err(PlacementError::OutOfBounds { axis: "cols", .. })
        ));
    }

    #[test]
    fn span_with_existing_place_keeps_the_placement() {
        let mut g = grid_3x3();
        g.place("a", 1..2, 0..1).expect("a 在 (1,0)");
        g.span("a", 2, 1).expect("span 不报错，但被忽略");
        assert_eq!(g.span_of("a"), None, "place 优先，span 不生效");
        assert_eq!(
            rect_of(&g, "a"),
            Rect::new(160.0, 200.0, 50.0, 20.0),
            "a 位置不变"
        );
    }

    #[test]
    fn placing_after_span_replaces_span_with_placement() {
        let mut g = grid_3x3();
        g.span("a", 2, 2).expect("先声明自动跨度");
        assert_eq!(g.span_of("a"), Some((2, 2)));

        g.place("a", 1..2, 0..1).expect("再显式定位");
        assert_eq!(g.span_of("a"), None, "place 成功后旧 span 不得残留");
        assert_eq!(
            g.placement_of("a"),
            Some(GridSpan {
                col_start: 1,
                col_end: 2,
                row_start: 0,
                row_end: 1,
            })
        );
        assert_eq!(
            rect_of(&g, "a"),
            Rect::new(160.0, 200.0, 50.0, 20.0),
            "最终几何必须服从显式 placement"
        );
    }

    #[test]
    fn removing_placed_child_drops_placement_and_implicit_rows() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(10.0)],
        )
        .with_children(vec![
            Box::new(TestLeaf::new("a")),
            Box::new(TestLeaf::new("b")),
        ]);
        g.place("a", 0..1, 3..4).expect("放到第 4 行（隐式行）");
        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(g.row_count(), 4, "显式定位撑出隐式行");
        assert_eq!(g.row_heights.len(), 4);

        g.children_mut()
            .expect("Grid 支持直接修改子项")
            .retain(|child| child.id() != "a");

        assert_eq!(g.placement_of("a"), None, "已删除 id 不再返回旧定位");
        assert_eq!(g.row_count(), 1, "删除后不得残留幽灵隐式行");
        assert_eq!(
            g.measure(
                &Mono,
                Constraints::loose(Size::new(200.0, 200.0)),
                &mut cache
            ),
            Size::new(100.0, 10.0),
            "只剩 b：声明行 10px 高，列宽由 Fixed 决定"
        );
        assert_eq!(g.row_heights.len(), 1);
        assert_eq!(
            g.child_rects()[0],
            Rect::new(0.0, 0.0, 50.0, 10.0),
            "剩余子项应回到第一行第一列"
        );
    }

    #[test]
    fn removing_auto_span_child_clears_span_and_reflows_remaining() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(10.0)],
        )
        .with_children(vec![
            Box::new(TestLeaf::new("a")),
            Box::new(TestLeaf::new("b")),
            Box::new(TestLeaf::new("c")),
        ]);
        g.span("a", 2, 1).expect("a 跨两列");
        let mut cache = LayoutCache::new();
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(g.row_count(), 2, "第三个子项换到隐式第二行");
        let rects = g.child_rects();
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 10.0));
        assert_eq!(rects[1], Rect::new(0.0, 10.0, 50.0, 10.0));
        assert_eq!(rects[2], Rect::new(50.0, 10.0, 50.0, 10.0));

        g.children_mut()
            .expect("Grid 支持直接修改子项")
            .retain(|child| child.id() != "a");

        assert_eq!(g.span_of("a"), None, "已删除 id 不再返回旧跨度");
        assert_eq!(g.span_of("b"), None);
        let _ = g.measure(
            &Mono,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(g.row_count(), 1, "删除跨两列项后不再需要隐式行");
        let rects = g.child_rects();
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 50.0, 10.0), "b 应前移");
        assert_eq!(rects[1], Rect::new(50.0, 0.0, 50.0, 10.0), "c 应补位");
    }

    struct CountingConstraintLeaf {
        id: &'static str,
        measured: std::rc::Rc<std::cell::Cell<u32>>,
        rect: Rect,
    }

    impl CountingConstraintLeaf {
        fn new(id: &'static str, measured: std::rc::Rc<std::cell::Cell<u32>>) -> Self {
            Self {
                id,
                measured,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for CountingConstraintLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let width = if constraints.max.w.is_finite() {
                constraints.max.w.min(80.0)
            } else {
                200.0
            };
            constraints.constrain(Size::new(width, 10.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn grid_intrinsic_after_formal_measure_does_not_change_arrange() {
        let measured = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut grid = auto_grid(
            1,
            1,
            vec![Box::new(CountingConstraintLeaf::new(
                "grid-query-leaf",
                measured.clone(),
            ))],
        );
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 100.0));

        assert_eq!(
            grid.measure(&Mono, formal, &mut cache),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        let _ = grid.max_content_size(&Mono, &mut cache);
        assert_eq!(measured.get(), 2);

        grid.arrange(Rect::from_size(Size::new(100.0, 100.0)), &Mono, &mut cache);
        assert_eq!(
            grid.children()[0].rect().w,
            80.0,
            "Grid arrange 必须使用正式 child_sizes"
        );
        assert_eq!(measured.get(), 2, "arrange 不得触发额外 measure");
    }

    #[test]
    fn grid_auto_min_query_preserves_child_container_snapshot() {
        let measured = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut grid = Grid::new(
            "grid-auto-query",
            vec![GridTrack::Fixed(200.0), GridTrack::Auto],
            vec![GridTrack::Auto],
        )
        .gap(0.0, 0.0)
        .with_children(vec![Box::new(crate::layout::Flex::row("inner-flex").push(
            Box::new(CountingConstraintLeaf::new("inner-leaf", measured.clone())),
        ))]);
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 100.0));

        grid.measure(&Mono, formal, &mut cache);
        assert_eq!(grid.child_min_widths.len(), 1, "必须触发 Auto min-content");
        assert_eq!(measured.get(), 2, "正式测量 + min-content 查询各一次");

        grid.arrange(Rect::from_size(Size::new(200.0, 100.0)), &Mono, &mut cache);

        let inner = &grid.children()[0].children()[0];
        assert_eq!(inner.rect().w, 80.0);
        assert_eq!(measured.get(), 2, "arrange 不得触发额外 measure");
    }

    #[test]
    fn grid_intrinsic_sizes_follow_child_min_and_max_content() {
        let mut g = auto_grid(1, 1, vec![Box::new(CompressibleLeaf::new("c", 80.0, 30.0))]);
        let mut cache = LayoutCache::new();
        assert_eq!(
            g.max_content_size(&Mono, &mut cache),
            Size::new(80.0, 10.0),
            "max-content 必须取子项自然宽度"
        );
        assert_eq!(
            g.min_content_size(&Mono, &mut cache),
            Size::new(30.0, 10.0),
            "min-content 必须取真实子项最小宽度，而不是退化为 max-content"
        );
    }

    #[test]
    fn grid_minmax_intrinsic_sizes_clamp_child_content() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::MinMax {
                min: 40.0,
                max: 100.0,
            }],
            vec![GridTrack::Auto],
        )
        .with_children(vec![Box::new(CompressibleLeaf::new("c", 180.0, 30.0))]);
        let mut cache = LayoutCache::new();
        assert_eq!(
            g.max_content_size(&Mono, &mut cache),
            Size::new(100.0, 10.0)
        );
        assert_eq!(g.min_content_size(&Mono, &mut cache), Size::new(40.0, 10.0));
    }

    #[test]
    fn grid_intrinsic_queries_preserve_formal_layout_snapshot() {
        let measured = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut g = auto_grid(
            1,
            1,
            vec![Box::new(CountingConstraintLeaf::new(
                "leaf",
                measured.clone(),
            ))],
        );
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 100.0));
        assert_eq!(g.measure(&Mono, formal, &mut cache), Size::new(80.0, 10.0));
        assert_eq!(measured.get(), 1);
        let revision = g.placement_revision();
        let col_widths = g.col_widths.clone();
        let row_heights = g.row_heights.clone();
        let child_sizes = g.child_sizes.clone();

        assert_eq!(
            g.min_content_size(&Mono, &mut cache),
            Size::new(200.0, 10.0)
        );
        assert_eq!(
            g.max_content_size(&Mono, &mut cache),
            Size::new(200.0, 10.0)
        );
        assert_eq!(measured.get(), 3, "min/max 各触发一次子项测量");
        assert_eq!(
            g.placement_revision(),
            revision,
            "结构性落位缓存不得因 intrinsic 查询重算"
        );
        assert_eq!(g.col_widths, col_widths);
        assert_eq!(g.row_heights, row_heights);
        assert_eq!(g.child_sizes, child_sizes);

        g.arrange(Rect::from_size(Size::new(100.0, 100.0)), &Mono, &mut cache);
        assert_eq!(g.children()[0].rect().w, 80.0);
        assert_eq!(measured.get(), 3, "arrange 必须继续使用正式 child_sizes");
    }

    #[test]
    fn empty_grid_intrinsic_sizes_are_zero() {
        let mut g = Grid::new("g", Vec::new(), Vec::new());
        let mut cache = LayoutCache::new();
        assert_eq!(g.min_content_size(&Mono, &mut cache), Size::ZERO);
        assert_eq!(g.max_content_size(&Mono, &mut cache), Size::ZERO);
    }

    // ================= 绝对定位 =================

    /// 带 `FlexItem::absolute` 的叶子：尺寸固定，用于验证脱流几何。
    struct AbsoluteLeaf {
        id: &'static str,
        size: Size,
        item: crate::FlexItem,
        rect: Rect,
    }

    impl AbsoluteLeaf {
        fn new(id: &'static str, size: Size, placement: crate::AbsolutePlacement) -> Self {
            Self {
                id,
                size,
                item: crate::FlexItem {
                    absolute: Some(placement),
                    ..crate::FlexItem::NO_LIMITS
                },
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for AbsoluteLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn flex(&self) -> crate::FlexItem {
            self.item
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(self.size)
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn absolute_child_does_not_occupy_a_grid_cell() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .with_children(vec![
            Box::new(AbsoluteLeaf::new(
                "abs",
                Size::new(20.0, 10.0),
                crate::AbsolutePlacement::new().right(0.0).bottom(0.0),
            )) as Box<dyn Widget>,
            Box::new(SizedLeaf::new("a", 10.0, 10.0)) as Box<dyn Widget>,
            Box::new(SizedLeaf::new("b", 10.0, 10.0)) as Box<dyn Widget>,
        ]);
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(100.0, 20.0)),
            &mut cache,
        );
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        let rects = g.child_rects();
        assert_eq!(
            rects[1],
            Rect::new(0.0, 0.0, 50.0, 20.0),
            "第一个流内子项仍落在 (0,0)"
        );
        assert_eq!(
            rects[2],
            Rect::new(50.0, 0.0, 50.0, 20.0),
            "第二个流内子项仍落在 (1,0)：absolute 不占格"
        );
    }

    #[test]
    fn absolute_child_does_not_create_explicit_placement_conflicts() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .with_children(vec![
            Box::new(AbsoluteLeaf::new(
                "abs",
                Size::new(20.0, 10.0),
                crate::AbsolutePlacement::new().right(0.0).bottom(0.0),
            )) as Box<dyn Widget>,
            Box::new(SizedLeaf::new("flow-a", 10.0, 10.0)) as Box<dyn Widget>,
            Box::new(SizedLeaf::new("flow-b", 10.0, 10.0)) as Box<dyn Widget>,
        ]);

        g.place("abs", 0..2, 0..1).expect("absolute 可记录显式定位");
        g.place("flow-a", 0..1, 0..1)
            .expect("absolute 不得占用格子而阻塞流内子项");
        g.place("flow-b", 1..2, 0..1)
            .expect("第二个流内子项占用另一格");
        g.place("abs", 1..2, 0..1)
            .expect("重新定位 absolute 不得与流内子项冲突");
        assert!(matches!(
            g.place("flow-a", 1..2, 0..1),
            Err(PlacementError::Overlap {
                with: Some(ref other),
                ..
            }) if other == "flow-b"
        ));
    }

    #[test]
    fn absolute_child_positions_against_grid_content_box() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .padding(Edges::all(7.0))
        .with_children(vec![Box::new(AbsoluteLeaf::new(
            "abs",
            Size::new(20.0, 10.0),
            crate::AbsolutePlacement::new().right(10.0).bottom(5.0),
        )) as Box<dyn Widget>]);
        g.rect = Rect::new(100.0, 200.0, 150.0, 80.0);
        g.col_widths = vec![50.0];
        g.row_heights = vec![20.0];
        g.child_sizes = vec![Size::new(20.0, 10.0)];
        let r = g.child_rects()[0];
        // 内容盒 = (107, 207, 136, 66)
        assert_eq!(
            r,
            Rect::new(
                107.0 + 136.0 - 10.0 - 20.0,
                207.0 + 66.0 - 5.0 - 10.0,
                20.0,
                10.0
            ),
            "right/bottom 相对去掉 padding 的内容盒"
        );
    }

    #[test]
    fn absolute_child_does_not_contribute_to_auto_tracks() {
        let mut g =
            Grid::new("g", vec![GridTrack::Auto], vec![GridTrack::Auto]).with_children(vec![
                Box::new(AbsoluteLeaf::new(
                    "abs",
                    Size::new(200.0, 100.0),
                    crate::AbsolutePlacement::new().left(0.0).top(0.0),
                )) as Box<dyn Widget>,
                Box::new(SizedLeaf::new("flow", 10.0, 12.0)) as Box<dyn Widget>,
            ]);
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!(size, Size::new(10.0, 12.0), "Auto 轨道只由流内子项撑开");
        assert_eq!(g.col_widths, vec![10.0]);
        assert_eq!(g.row_heights, vec![12.0]);
    }

    #[test]
    fn absolute_stretch_fills_grid_content_box() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .padding(Edges::all(5.0))
        .with_children(vec![Box::new(AbsoluteLeaf::new(
            "abs",
            Size::new(10.0, 10.0),
            crate::AbsolutePlacement::new()
                .stretch_x(4.0)
                .top(3.0)
                .bottom(2.0),
        )) as Box<dyn Widget>]);
        g.rect = Rect::new(0.0, 0.0, 100.0, 60.0);
        g.col_widths = vec![50.0];
        g.row_heights = vec![20.0];
        g.child_sizes = vec![Size::new(10.0, 10.0)];
        assert_eq!(
            g.child_rects()[0],
            Rect::new(9.0, 8.0, 82.0, 45.0),
            "水平按 left/right 拉伸，垂直按 top/bottom 拉伸"
        );
    }

    #[test]
    fn absolute_child_is_not_clipped_to_a_cell() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .with_children(vec![Box::new(AbsoluteLeaf::new(
            "abs",
            Size::new(200.0, 100.0),
            crate::AbsolutePlacement::new().left(0.0).top(0.0),
        )) as Box<dyn Widget>]);
        let mut cache = LayoutCache::new();
        let size = g.measure(&Mono, Constraints::loose(Size::new(50.0, 20.0)), &mut cache);
        g.arrange(Rect::from_size(size), &Mono, &mut cache);
        let child_rect = g.children[0].rect();
        assert_eq!(
            g.children_clip(child_rect),
            None,
            "绝对定位允许溢出，不做格子裁剪"
        );
    }

    #[test]
    fn absolute_percent_size_resolves_against_content_box() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .padding(Edges::all(10.0))
        .with_children(vec![Box::new(AbsoluteLeaf::new(
            "abs",
            Size::new(1.0, 1.0),
            crate::AbsolutePlacement::new().left(0.0).top(0.0),
        )) as Box<dyn Widget>]);
        // 覆盖为百分比尺寸：内容盒 200×100。
        g.children[0] = Box::new({
            let mut leaf = AbsoluteLeaf::new(
                "abs",
                Size::new(1.0, 1.0),
                crate::AbsolutePlacement::new().left(0.0).top(0.0),
            );
            leaf.item.width = crate::Dimension::Percent(50.0);
            leaf.item.height = crate::Dimension::Percent(25.0);
            leaf
        });
        g.rect = Rect::new(0.0, 0.0, 220.0, 120.0);
        g.child_sizes = vec![Size::new(1.0, 1.0)];
        assert_eq!(
            g.child_rects()[0],
            Rect::new(10.0, 10.0, 100.0, 25.0),
            "Percent 相对去掉 padding 的内容盒解析"
        );
    }

    /// 绝对定位 + 宽度相关高度：`arrange` 回填后，`child_rects()` 必须返回同一矩形。
    struct AbsoluteWrappedLeaf {
        rect: Rect,
    }

    impl Widget for AbsoluteWrappedLeaf {
        fn id(&self) -> &str {
            "abs-wrapped"
        }

        fn flex(&self) -> crate::FlexItem {
            crate::FlexItem {
                absolute: Some(crate::AbsolutePlacement::new().left(0.0).right(0.0)),
                ..crate::FlexItem::NO_LIMITS
            }
        }

        fn measure(
            &mut self,
            _m: &dyn TextMetrics,
            c: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            c.constrain(Size::new(10.0, 10.0))
        }

        fn height_for_width(
            &mut self,
            _m: &dyn TextMetrics,
            width: f32,
            _cache: &mut LayoutCache,
        ) -> Option<f32> {
            Some(width * 0.5)
        }

        fn is_width_dependent_height(&self) -> bool {
            true
        }

        fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    #[test]
    fn absolute_backfilled_height_is_stable_after_arrange() {
        let mut g = Grid::new(
            "g",
            vec![GridTrack::Fixed(50.0)],
            vec![GridTrack::Fixed(20.0)],
        )
        .padding(Edges::all(5.0))
        .with_children(vec![
            Box::new(AbsoluteWrappedLeaf { rect: Rect::ZERO }) as Box<dyn Widget>
        ]);
        let mut cache = LayoutCache::new();
        let size = g.measure(
            &Mono,
            Constraints::loose(Size::new(110.0, 60.0)),
            &mut cache,
        );
        let _ = size;
        g.arrange(Rect::new(0.0, 0.0, 110.0, 60.0), &Mono, &mut cache);
        let arranged = g.children[0].rect();
        assert_eq!(
            arranged,
            Rect::new(5.0, 5.0, 100.0, 50.0),
            "拉伸宽度 100，回填高度 = 宽度 / 2"
        );
        assert_eq!(
            g.child_rects()[0],
            arranged,
            "公开几何必须与真实 arrange 结果一致"
        );
    }
}
